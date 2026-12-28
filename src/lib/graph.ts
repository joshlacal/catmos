/**
 * Bluesky social graph for Catbird Chat: who you follow, which of them are
 * already on Catbird Chat, and how to invite the rest.
 *
 * Follows come from the public AppView (no sign-in needed). "On Catbird Chat"
 * means the account has an active chat device on the delivery service; the
 * server only answers that question 5 accounts at a time, so presence is
 * checked in small sorted chunks, a few at once, and cached for a few minutes.
 */
import { stripDidFragment } from '#lib/did.ts';

export interface FollowProfile {
	did: string;
	handle: string;
	displayName?: string;
	avatar?: string;
}

export const PUBLIC_APPVIEW = 'https://public.api.bsky.app';
export const PRESENCE_CHUNK_SIZE = 5;
export const PRESENCE_CONCURRENCY = 3;
export const PRESENCE_TTL_MS = 5 * 60 * 1000;
export const DEFAULT_FOLLOW_SAMPLE = 150;
const FOLLOWS_PAGE_LIMIT = 100;

export const INVITE_URL = 'https://catmos.catbird.blue';
export const INVITE_TEXT = `I'm on Catbird Chat \u{1F426} private, end-to-end encrypted messages for the people you follow on Bluesky. ${INVITE_URL}`;

interface GraphDeps {
	fetch: (url: string) => Promise<Response>;
	checkOptIn: (dids: string[]) => Promise<Array<{ did: string; optedIn: boolean }>>;
	openExternal: (url: string) => Promise<void>;
	now: () => number;
	sleep: (ms: number) => Promise<void>;
}

const defaultDeps: GraphDeps = {
	fetch: (url) => fetch(url),
	checkOptIn: async (dids) => {
		const mod = await import('#lib/wasm.ts');
		return mod.checkOptInStatus(dids);
	},
	openExternal: async (url) => {
		const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
		if (inTauri) {
			const { openUrl } = await import('@tauri-apps/plugin-opener');
			await openUrl(url);
			return;
		}
		// Do not pass the "noopener" feature: it makes window.open return null even
		// when the tab opened, which looks exactly like a blocked pop-up. Cut the
		// opener link by hand instead.
		const win = window.open(url, '_blank');
		if (win) {
			try {
				win.opener = null;
			} catch {
				// Cross-origin handles can refuse; the tab is open either way.
			}
		}
	},
	now: () => Date.now(),
	sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms))
};

let deps: GraphDeps = defaultDeps;
const presenceCache = new Map<string, { value: boolean; expires: number }>();
const followsCache = new Map<string, { value: FollowsOnChatResult; expires: number }>();
export const FOLLOWS_TTL_MS = PRESENCE_TTL_MS;
const PRESENCE_MAX_RETRIES = 3;
const PRESENCE_BACKOFF_MS = 500;
const PRESENCE_MAX_WAIT_MS = 10_000;

/** Test hook: swap network/clock dependencies and clear the cache. */
export function __setGraphDepsForTest(next: Partial<GraphDeps> | null): void {
	deps = next ? { ...defaultDeps, ...next } : defaultDeps;
	presenceCache.clear();
	followsCache.clear();
}

export function clearPresenceCache(): void {
	presenceCache.clear();
	followsCache.clear();
}

/** Pull an HTTP status and Retry-After (seconds) out of whatever the transport threw. */
function errorHints(err: unknown): { status?: number; retryAfterMs?: number } {
	const e = err as { status?: unknown; retryAfter?: unknown; message?: unknown } | null;
	let status = typeof e?.status === 'number' ? e.status : undefined;
	const message = typeof e?.message === 'string' ? e.message : typeof err === 'string' ? err : '';
	if (status === undefined) {
		const m = /\b(429|5\d\d)\b/.exec(message);
		if (m) status = Number(m[1]);
	}
	let retryAfterMs: number | undefined;
	const ra = e?.retryAfter;
	if (typeof ra === 'number' && ra >= 0) retryAfterMs = ra * 1000;
	else {
		const m = /retry[- ]?after\D{0,3}(\d+)/i.exec(message);
		if (m) retryAfterMs = Number(m[1]) * 1000;
	}
	return { status, retryAfterMs };
}

async function checkWithBackoff(
	chunk: string[]
): Promise<Array<{ did: string; optedIn: boolean }>> {
	for (let attempt = 0; ; attempt++) {
		try {
			return await deps.checkOptIn(chunk);
		} catch (err) {
			const { status, retryAfterMs } = errorHints(err);
			const retryable = status === 429 || (status !== undefined && status >= 500);
			if (!retryable || attempt >= PRESENCE_MAX_RETRIES) throw err;
			const wait = Math.min(
				PRESENCE_MAX_WAIT_MS,
				retryAfterMs ?? PRESENCE_BACKOFF_MS * 2 ** attempt
			);
			await deps.sleep(wait);
		}
	}
}

interface RawFollow {
	did?: unknown;
	handle?: unknown;
	displayName?: unknown;
	avatar?: unknown;
}

function mapFollow(raw: RawFollow): FollowProfile | null {
	if (typeof raw?.did !== 'string' || !raw.did) return null;
	const profile: FollowProfile = {
		did: raw.did,
		handle: typeof raw.handle === 'string' && raw.handle ? raw.handle : raw.did
	};
	if (typeof raw.displayName === 'string' && raw.displayName.trim()) {
		profile.displayName = raw.displayName.trim();
	}
	if (typeof raw.avatar === 'string' && raw.avatar) profile.avatar = raw.avatar;
	return profile;
}

export async function getFollowsPage(
	actorDid: string,
	cursor?: string,
	limit: number = FOLLOWS_PAGE_LIMIT
): Promise<{ follows: FollowProfile[]; cursor?: string }> {
	const params = new URLSearchParams({
		actor: actorDid,
		limit: String(Math.max(1, Math.min(100, Math.floor(limit))))
	});
	if (cursor) params.set('cursor', cursor);
	let response: Response;
	try {
		response = await deps.fetch(
			`${PUBLIC_APPVIEW}/xrpc/app.bsky.graph.getFollows?${params.toString()}`
		);
	} catch {
		throw new Error('Could not load the people you follow. Check your connection and try again.');
	}
	if (!response.ok) {
		throw new Error(`Could not load the people you follow (Bluesky answered ${response.status}).`);
	}
	const body = (await response.json()) as { follows?: RawFollow[]; cursor?: unknown };
	const follows = (body.follows ?? []).map(mapFollow).filter((p): p is FollowProfile => p !== null);
	const next = typeof body.cursor === 'string' && body.cursor ? body.cursor : undefined;
	return next ? { follows, cursor: next } : { follows };
}

const PRESENCE_DID_PATTERN = /^did:[a-z]+:[A-Za-z0-9._:%-]+$/;

/**
 * Dedupe, strip device fragments, drop malformed DIDs (the server rejects a
 * whole request over one bad entry), and sort ascending by UTF-8 byte order.
 */
export function normalizePresenceDids(dids: string[]): string[] {
	const unique = new Set<string>();
	for (const did of dids) {
		const bare = stripDidFragment(did);
		if (bare && bare.length <= 261 && PRESENCE_DID_PATTERN.test(bare)) unique.add(bare);
	}
	const encoder = new TextEncoder();
	return [...unique].sort((a, b) => {
		const x = encoder.encode(a);
		const y = encoder.encode(b);
		const len = Math.min(x.length, y.length);
		for (let i = 0; i < len; i++) {
			if (x[i] !== y[i]) return x[i] - y[i];
		}
		return x.length - y.length;
	});
}

/**
 * Which of these accounts are on Catbird Chat. Accounts we could not check
 * (server error, signed out) are simply absent from the map; this never throws.
 * `onChunk` receives each batch of answers as soon as it lands.
 */
export async function getChatPresence(
	dids: string[],
	onChunk?: (partial: Map<string, boolean>) => void
): Promise<Map<string, boolean>> {
	const result = new Map<string, boolean>();
	const todo: string[] = [];
	const now = deps.now();
	for (const did of normalizePresenceDids(dids)) {
		const hit = presenceCache.get(did);
		if (hit && hit.expires > now) {
			result.set(did, hit.value);
		} else {
			todo.push(did);
		}
	}
	if (result.size > 0) onChunk?.(new Map(result));

	const chunks: string[][] = [];
	for (let i = 0; i < todo.length; i += PRESENCE_CHUNK_SIZE) {
		chunks.push(todo.slice(i, i + PRESENCE_CHUNK_SIZE));
	}

	let nextChunk = 0;
	async function worker(): Promise<void> {
		while (nextChunk < chunks.length) {
			const chunk = chunks[nextChunk++];
			let statuses: Array<{ did: string; optedIn: boolean }>;
			try {
				statuses = await checkWithBackoff(chunk);
			} catch {
				// Unknown, not "absent": leave these out and do not cache.
				continue;
			}
			const partial = new Map<string, boolean>();
			const expires = deps.now() + PRESENCE_TTL_MS;
			for (const status of statuses) {
				const did = stripDidFragment(status.did);
				if (!did || !chunk.includes(did)) continue;
				partial.set(did, status.optedIn === true);
				presenceCache.set(did, { value: status.optedIn === true, expires });
				result.set(did, status.optedIn === true);
			}
			if (partial.size > 0) onChunk?.(partial);
		}
	}
	await Promise.all(
		Array.from({ length: Math.min(PRESENCE_CONCURRENCY, chunks.length) }, () => worker())
	);
	return result;
}

export interface FollowsOnChatResult {
	follows: FollowProfile[];
	onChat: FollowProfile[];
	totalFollows?: number;
	sampled: number;
	/** Follows whose chat status we could not check (not the same as "not on chat"). */
	presenceUnknown: number;
}

async function fetchFollowsCount(actorDid: string): Promise<number | undefined> {
	try {
		const res = await deps.fetch(
			`${PUBLIC_APPVIEW}/xrpc/app.bsky.actor.getProfile?actor=${encodeURIComponent(actorDid)}`
		);
		if (!res.ok) return undefined;
		const body = (await res.json()) as { followsCount?: unknown };
		return typeof body.followsCount === 'number' ? body.followsCount : undefined;
	} catch {
		// The total is decoration only; the sample still works without it.
		return undefined;
	}
}

/**
 * Load the most recent follows (Bluesky returns newest first) and find which
 * are on Catbird Chat. Throws only if the follow list itself cannot load;
 * presence trouble just means fewer people show as "on chat".
 */
export async function loadFollowsOnChat(
	actorDid: string,
	opts: {
		sample?: number;
		onProgress?: (p: { checked: number; onChat: FollowProfile[] }) => void;
	} = {}
): Promise<FollowsOnChatResult> {
	const sample = Math.max(1, opts.sample ?? DEFAULT_FOLLOW_SAMPLE);
	const cacheKey = `${actorDid}|${sample}`;
	const cached = followsCache.get(cacheKey);
	if (cached && cached.expires > deps.now()) {
		opts.onProgress?.({
			checked: cached.value.sampled - cached.value.presenceUnknown,
			onChat: cached.value.onChat
		});
		return cached.value;
	}
	const totalPromise = fetchFollowsCount(actorDid);
	const follows: FollowProfile[] = [];
	const seen = new Set<string>();
	let cursor: string | undefined;
	do {
		let page: { follows: FollowProfile[]; cursor?: string };
		try {
			page = await getFollowsPage(
				actorDid,
				cursor,
				Math.min(FOLLOWS_PAGE_LIMIT, sample - follows.length)
			);
		} catch (err) {
			// Keep what we already have; only a failed first page is an error.
			if (follows.length === 0) throw err;
			break;
		}
		for (const f of page.follows) {
			const key = stripDidFragment(f.did) || f.did;
			if (seen.has(key)) continue;
			seen.add(key);
			follows.push(f);
		}
		cursor = page.cursor;
	} while (cursor && follows.length < sample);
	const sampled = follows.slice(0, sample);

	const byDid = new Map(sampled.map((f) => [stripDidFragment(f.did) || f.did, f]));
	const onChatSet = new Set<string>();
	let checked = 0;
	const report = (partial: Map<string, boolean>) => {
		checked += partial.size;
		for (const [did, on] of partial) if (on) onChatSet.add(did);
		opts.onProgress?.({
			checked,
			onChat: sampled.filter((f) => onChatSet.has(stripDidFragment(f.did) || f.did))
		});
	};
	const presence = await getChatPresence([...byDid.keys()], report);
	const onChat = sampled.filter((f) => presence.get(stripDidFragment(f.did) || f.did) === true);
	const presenceUnknown = [...byDid.keys()].filter((d) => !presence.has(d)).length;
	const out: FollowsOnChatResult = {
		follows: sampled,
		onChat,
		totalFollows: await totalPromise,
		sampled: sampled.length,
		presenceUnknown
	};
	// Only remember a complete answer; a partial one should be retried on remount.
	if (presenceUnknown === 0 && sampled.length > 0) {
		followsCache.set(cacheKey, { value: out, expires: deps.now() + FOLLOWS_TTL_MS });
	}
	return out;
}

export function inviteUrl(): string {
	return `https://bsky.app/intent/compose?text=${encodeURIComponent(INVITE_TEXT)}`;
}

/** Open Bluesky's compose window with the invite text filled in. */
export async function openInvite(): Promise<void> {
	await deps.openExternal(inviteUrl());
}
