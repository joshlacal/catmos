import { stripDidFragment } from './did.ts';

export const BLOCK_CACHE_TTL_MS = 6 * 60 * 60 * 1000; // 6 hours
export const MAX_CACHED_BLOCKS = 10_000;

interface CachedBlockEntry {
	fetchedAt: number;
	blocks: string[];
}

export type BlockCacheReadResult =
	| { status: 'fresh'; blocks: Set<string>; fetchedAt: number }
	| { status: 'stale'; blocks: Set<string>; fetchedAt: number }
	| { status: 'miss' };

const memoryCache = new Map<string, CachedBlockEntry>();
let activeBareDid: string | null = null;
let sessionGeneration = 0;

function normalizeDid(did: string | null | undefined): string | null {
	const bare = stripDidFragment(did ?? undefined);
	return bare || null;
}

function saveEntry(bareDid: string, entry: CachedBlockEntry): void {
	if (entry.blocks.length > MAX_CACHED_BLOCKS) {
		// Do not cache oversized block lists; evict stale cache instead of truncating.
		invalidateBlockCache(bareDid);
		return;
	}
	memoryCache.set(bareDid, entry);
}

export function setBlockCacheActiveDid(did: string | null | undefined): void {
	const next = normalizeDid(did);
	if (next !== activeBareDid) {
		activeBareDid = next;
		sessionGeneration += 1;
	}
}

export function getBlockCacheActiveDid(): string | null {
	return activeBareDid;
}

export function getBlockCacheSessionGeneration(): number {
	return sessionGeneration;
}

export function readCachedBlocks(
	did: string | null | undefined,
	now: number = Date.now(),
	ttlMs: number = BLOCK_CACHE_TTL_MS
): BlockCacheReadResult {
	const bareDid = normalizeDid(did);
	if (!bareDid) return { status: 'miss' };

	const entry = memoryCache.get(bareDid);
	if (!entry) return { status: 'miss' };

	const blocks = new Set(entry.blocks);
	if (now - entry.fetchedAt < ttlMs && entry.fetchedAt <= now + 60_000) {
		return { status: 'fresh', blocks, fetchedAt: entry.fetchedAt };
	}
	return { status: 'stale', blocks, fetchedAt: entry.fetchedAt };
}

export function writeCachedBlocks(
	did: string | null | undefined,
	blocks: Iterable<string>,
	now: number = Date.now()
): void {
	const bareDid = normalizeDid(did);
	if (!bareDid) return;

	const unique = new Set<string>();
	for (const subject of blocks) {
		const bare = normalizeDid(subject);
		if (bare) unique.add(bare);
	}

	saveEntry(bareDid, {
		fetchedAt: now,
		blocks: Array.from(unique)
	});
}

export function addBlockedDidToCache(
	did: string | null | undefined,
	targetDid: string,
	now: number = Date.now()
): void {
	const bareDid = normalizeDid(did);
	const bareTarget = normalizeDid(targetDid);
	if (!bareDid || !bareTarget) return;

	const existing = memoryCache.get(bareDid);
	if (!existing) {
		// Avoid creating a partial cache when we have not yet fetched the full block list.
		return;
	}
	const next = new Set(existing.blocks);
	next.add(bareTarget);
	saveEntry(bareDid, {
		fetchedAt: existing.fetchedAt || now,
		blocks: Array.from(next)
	});
}

export function removeBlockedDidFromCache(
	did: string | null | undefined,
	targetDid: string,
	now: number = Date.now()
): void {
	const bareDid = normalizeDid(did);
	const bareTarget = normalizeDid(targetDid);
	if (!bareDid || !bareTarget) return;

	const existing = memoryCache.get(bareDid);
	if (!existing) return;

	const next = existing.blocks.filter((item) => item !== bareTarget);
	saveEntry(bareDid, {
		fetchedAt: existing.fetchedAt || now,
		blocks: next
	});
}

export function invalidateBlockCache(did: string | null | undefined): void {
	const bareDid = normalizeDid(did);
	if (!bareDid) return;
	memoryCache.delete(bareDid);
}

export function purgeAllBlockCaches(): void {
	memoryCache.clear();
	activeBareDid = null;
	sessionGeneration += 1;
}
