/**
 * Viewer-aware Smart Split (`Spec §7.1`, policy `2a`) for frictionless encrypted group creation.
 *
 * Classifies selected Bluesky contacts into 4 deterministic buckets:
 * 1. `direct`: capable (`optedIn`), not blocked, and (`allowIncoming === 'all'` or
 *    (`allowIncoming === 'following'` && target follows viewer) or policy unavailable when capable).
 * 2. `scopedLink`: not blocked, not `allowIncoming === 'none'`, and either not on Catbird Chat yet
 *    OR (`allowIncoming === 'following'` && target does NOT follow viewer).
 * 3. `excludedNotAccepting`: `allowIncoming === 'none'` — strictly excluded (`2a`).
 * 4. `excludedBlocked`: any block edge (`blocking` / `blockedBy` / list blocks / own blocks).
 */

import { stripDidFragment } from './did.ts';
import type { SearchResult } from './tauri.ts';

export type AllowIncomingPolicy = 'all' | 'following' | 'none';

export type SmartSplitBucket = 'direct' | 'scopedLink' | 'excludedNotAccepting' | 'excludedBlocked';

export interface CandidateEligibilityInput {
	did: string;
	capable: boolean;
	allowIncoming: AllowIncomingPolicy | null;
	followedByViewerTarget: boolean;
	blocked: boolean;
}

export interface SmartSplitCandidate<T extends { did: string } = SearchResult> {
	user: T;
	did: string;
	bucket: SmartSplitBucket;
	reason: string;
	allowIncoming: AllowIncomingPolicy | null;
	capable: boolean;
}

export interface SmartSplitPlan<T extends { did: string } = SearchResult> {
	direct: SmartSplitCandidate<T>[];
	scopedLink: SmartSplitCandidate<T>[];
	excludedNotAccepting: SmartSplitCandidate<T>[];
	excludedBlocked: SmartSplitCandidate<T>[];
	all: SmartSplitCandidate<T>[];
}

export interface RelationshipSnapshot {
	did: string;
	following?: boolean;
	followedBy?: boolean;
	blocking?: boolean;
	blockedBy?: boolean;
	blockingByList?: boolean;
	blockedByList?: boolean;
}

export interface SmartSplitDeps {
	fetch: (url: string) => Promise<Response>;
	checkOptIn: (dids: string[]) => Promise<Array<{ did: string; optedIn: boolean }>>;
	listOwnBlocks: () => Promise<Set<string>>;
	fetchDeclarationAllowIncoming?: (did: string) => Promise<AllowIncomingPolicy | null>;
	fetchRelationships?: (
		viewerDid: string,
		others: string[]
	) => Promise<Map<string, RelationshipSnapshot>>;
}

const PUBLIC_APPVIEW = 'https://public.api.bsky.app';
const PLC_DIRECTORY = 'https://plc.directory';
const RELATIONSHIPS_BATCH_SIZE = 30;
const DECLARATION_CACHE_TTL_MS = 2 * 60 * 1000;

const declarationCache = new Map<string, { value: AllowIncomingPolicy | null; expires: number }>();

export function clearSmartSplitCache(): void {
	declarationCache.clear();
}

/** Pure deterministic `2a` classifier for one candidate. */
export function classifySmartSplitCandidate(input: CandidateEligibilityInput): {
	bucket: SmartSplitBucket;
	reason: string;
} {
	if (input.blocked) {
		return {
			bucket: 'excludedBlocked',
			reason: 'Blocked'
		};
	}
	if (input.allowIncoming === 'none') {
		return {
			bucket: 'excludedNotAccepting',
			reason: 'Not accepting encrypted group invites'
		};
	}
	if (!input.capable) {
		return {
			bucket: 'scopedLink',
			reason: 'Not on Catbird Chat yet · will join via private link'
		};
	}
	if (input.allowIncoming === 'following' && !input.followedByViewerTarget) {
		return {
			bucket: 'scopedLink',
			reason: 'Only accepts direct invites from accounts they follow · will join via private link'
		};
	}
	return {
		bucket: 'direct',
		reason: 'Added directly to encrypted group'
	};
}

/** Generate a readable optional group title from selected members (`Spec §7.1`). */
export function generateAutoGroupTitle(members: readonly SearchResult[]): string {
	const labels = members
		.map((m) => m.displayName?.trim() || (m.handle ? `@${m.handle.replace(/^@/, '')}` : m.did))
		.filter(Boolean);
	if (labels.length === 0) return 'New Group';
	if (labels.length === 1) return labels[0];
	if (labels.length === 2) return `${labels[0]} & ${labels[1]}`;
	const remaining = labels.length - 2;
	return `${labels[0]}, ${labels[1]} & ${remaining} ${remaining === 1 ? 'other' : 'others'}`;
}

async function resolveDidPdsEndpoint(
	did: string,
	fetchFn: (url: string) => Promise<Response>
): Promise<string | null> {
	let docUrl: string;
	if (did.startsWith('did:plc:')) {
		docUrl = `${PLC_DIRECTORY}/${encodeURIComponent(did)}`;
	} else if (did.startsWith('did:web:')) {
		const host = did.slice('did:web:'.length);
		if (!host || host.includes('/') || host.includes(':')) return null;
		docUrl = `https://${host}/.well-known/did.json`;
	} else {
		return null;
	}
	try {
		const resp = await fetchFn(docUrl);
		if (!resp.ok) return null;
		const doc = (await resp.json()) as {
			service?: Array<{ id?: string; type?: string; serviceEndpoint?: string }>;
		};
		const pds = doc.service?.find(
			(s) =>
				(s.id === '#atproto_pds' ||
					s.id === `${did}#atproto_pds` ||
					s.type === 'AtprotoPersonalDataServer') &&
				typeof s.serviceEndpoint === 'string' &&
				s.serviceEndpoint.startsWith('https://')
		);
		return pds?.serviceEndpoint?.replace(/\/+$/, '') ?? null;
	} catch {
		return null;
	}
}

async function fetchDeclarationAllowIncomingDefault(
	did: string,
	fetchFn: (url: string) => Promise<Response>
): Promise<AllowIncomingPolicy | null> {
	const now = Date.now();
	const cached = declarationCache.get(did);
	if (cached && cached.expires > now) {
		return cached.value;
	}
	const platform = await import('./wasm.ts');
	if (platform.isTauri) {
		const value = await platform.getDesktopContactInvitePolicy(did);
		declarationCache.set(did, { value, expires: now + DECLARATION_CACHE_TTL_MS });
		return value;
	}
	const pds = await resolveDidPdsEndpoint(did, fetchFn);
	if (!pds) return null;
	try {
		const params = new URLSearchParams({
			repo: did,
			collection: 'blue.catbird.chat.declaration',
			rkey: 'self'
		});
		const resp = await fetchFn(`${pds}/xrpc/com.atproto.repo.getRecord?${params.toString()}`);
		if (!resp.ok) {
			if (resp.status === 400 || resp.status === 404) {
				declarationCache.set(did, { value: null, expires: now + DECLARATION_CACHE_TTL_MS });
			}
			return null;
		}
		const body = (await resp.json()) as { value?: { allowIncoming?: unknown } };
		const raw = body.value?.allowIncoming;
		const parsed: AllowIncomingPolicy | null =
			raw === 'all' || raw === 'following' || raw === 'none' ? raw : null;
		declarationCache.set(did, { value: parsed, expires: now + DECLARATION_CACHE_TTL_MS });
		return parsed;
	} catch {
		return null;
	}
}

async function fetchRelationshipsDefault(
	viewerDid: string,
	others: string[],
	fetchFn: (url: string) => Promise<Response>
): Promise<Map<string, RelationshipSnapshot>> {
	const map = new Map<string, RelationshipSnapshot>();
	if (!viewerDid || others.length === 0) return map;
	for (let i = 0; i < others.length; i += RELATIONSHIPS_BATCH_SIZE) {
		const batch = others.slice(i, i + RELATIONSHIPS_BATCH_SIZE);
		const params = new URLSearchParams({ actor: viewerDid });
		for (const did of batch) params.append('others', did);
		try {
			const resp = await fetchFn(
				`${PUBLIC_APPVIEW}/xrpc/app.bsky.graph.getRelationships?${params.toString()}`
			);
			if (!resp.ok) continue;
			const body = (await resp.json()) as {
				relationships?: Array<{
					did?: unknown;
					following?: unknown;
					followedBy?: unknown;
					blocking?: unknown;
					blockedBy?: unknown;
					blockingByList?: unknown;
					blockedByList?: unknown;
				}>;
			};
			for (const rel of body.relationships ?? []) {
				if (typeof rel.did !== 'string') continue;
				const bare = stripDidFragment(rel.did) || rel.did;
				map.set(bare, {
					did: bare,
					following: Boolean(rel.following),
					followedBy: Boolean(rel.followedBy),
					blocking: Boolean(rel.blocking),
					blockedBy: Boolean(rel.blockedBy),
					blockingByList: Boolean(rel.blockingByList),
					blockedByList: Boolean(rel.blockedByList)
				});
			}
		} catch {
			// Best-effort: fallback to own blocks + capability check
		}
	}
	return map;
}

const defaultDeps: SmartSplitDeps = {
	fetch: (url) => fetch(url),
	checkOptIn: async (dids) => {
		const mod = await import('./wasm.ts');
		return mod.checkOptInStatus(dids);
	},
	listOwnBlocks: async () => {
		const mod = await import('./wasm.ts');
		return mod.listOwnBlocks();
	}
};

let activeDeps: SmartSplitDeps = defaultDeps;

export function __setSmartSplitDepsForTest(next: Partial<SmartSplitDeps> | null): void {
	activeDeps = next ? { ...defaultDeps, ...next } : defaultDeps;
	clearSmartSplitCache();
}

export async function resolveSmartSplitPlan<T extends { did: string } = SearchResult>(
	viewerDid: string | null | undefined,
	selected: readonly T[],
	overrideDeps?: Partial<SmartSplitDeps>
): Promise<SmartSplitPlan<T>> {
	const d: SmartSplitDeps = overrideDeps ? { ...activeDeps, ...overrideDeps } : activeDeps;
	const normalizedViewer = stripDidFragment(viewerDid ?? '');
	const deduped: Array<{ user: T; did: string }> = [];
	const seen = new Set<string>();
	for (const user of selected) {
		const did = stripDidFragment(user.did) || user.did;
		if (!did || did === normalizedViewer || seen.has(did)) continue;
		seen.add(did);
		deduped.push({ user, did });
	}

	if (deduped.length === 0) {
		return {
			direct: [],
			scopedLink: [],
			excludedNotAccepting: [],
			excludedBlocked: [],
			all: []
		};
	}

	const dids = deduped.map((item) => item.did);

	const [optInRows, ownBlocks, relationships, declarationEntries] = await Promise.all([
		d.checkOptIn(dids).catch(() => [] as Array<{ did: string; optedIn: boolean }>),
		d.listOwnBlocks().catch(() => new Set<string>()),
		normalizedViewer
			? (d.fetchRelationships
					? d.fetchRelationships(normalizedViewer, dids)
					: fetchRelationshipsDefault(normalizedViewer, dids, d.fetch)
				).catch(() => new Map<string, RelationshipSnapshot>())
			: Promise.resolve(new Map<string, RelationshipSnapshot>()),
		Promise.all(
			dids.map(async (did): Promise<[string, AllowIncomingPolicy | null]> => {
				const fn =
					d.fetchDeclarationAllowIncoming ??
					((target: string) => fetchDeclarationAllowIncomingDefault(target, d.fetch));
				const policy = await fn(did).catch(() => null);
				return [did, policy];
			})
		)
	]);

	const optInMap = new Map<string, boolean>();
	for (const row of optInRows) {
		const bare = stripDidFragment(row.did) || row.did;
		optInMap.set(bare, row.optedIn === true);
	}
	const declMap = new Map<string, AllowIncomingPolicy | null>(declarationEntries);

	const plan: SmartSplitPlan<T> = {
		direct: [],
		scopedLink: [],
		excludedNotAccepting: [],
		excludedBlocked: [],
		all: []
	};

	for (const { user, did } of deduped) {
		const rel = relationships.get(did);
		const blocked = Boolean(
			ownBlocks.has(did) ||
			rel?.blocking ||
			rel?.blockedBy ||
			rel?.blockingByList ||
			rel?.blockedByList
		);
		const capable = optInMap.get(did) === true;
		const allowIncoming = declMap.get(did) ?? null;
		const followedByViewerTarget = Boolean(rel?.followedBy);

		const { bucket, reason } = classifySmartSplitCandidate({
			did,
			capable,
			allowIncoming,
			followedByViewerTarget,
			blocked
		});

		const entry: SmartSplitCandidate<T> = {
			user,
			did,
			bucket,
			reason,
			allowIncoming,
			capable
		};
		plan.all.push(entry);
		if (bucket === 'direct') plan.direct.push(entry);
		else if (bucket === 'scopedLink') plan.scopedLink.push(entry);
		else if (bucket === 'excludedNotAccepting') plan.excludedNotAccepting.push(entry);
		else plan.excludedBlocked.push(entry);
	}

	return plan;
}
