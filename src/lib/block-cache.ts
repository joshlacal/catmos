import { stripDidFragment } from './did.ts';

export const BLOCK_CACHE_STORAGE_PREFIX = 'catmos-blocks-v1:';
export const BLOCK_CACHE_TTL_MS = 6 * 60 * 60 * 1000; // 6 hours
export const MAX_CACHED_BLOCKS = 10_000;

interface StoredBlockCacheEntry {
	version: 1;
	fetchedAt: number;
	blocks: string[];
}

export type BlockCacheReadResult =
	| { status: 'fresh'; blocks: Set<string>; fetchedAt: number }
	| { status: 'stale'; blocks: Set<string>; fetchedAt: number }
	| { status: 'miss' };

const memoryCache = new Map<string, StoredBlockCacheEntry>();
let activeBareDid: string | null = null;

function normalizeDid(did: string | null | undefined): string | null {
	const bare = stripDidFragment(did ?? undefined);
	return bare || null;
}

function storageKeyForDid(bareDid: string): string {
	return `${BLOCK_CACHE_STORAGE_PREFIX}${bareDid}`;
}

function getPrimaryStorage(): Storage | null {
	if (typeof window !== 'undefined') {
		try {
			if (window.localStorage) return window.localStorage;
		} catch {
			// Ignore restricted storage
		}
	}
	if (typeof localStorage !== 'undefined') {
		try {
			return localStorage;
		} catch {
			// Ignore restricted storage
		}
	}
	return null;
}

function getAllStorages(): Storage[] {
	const found = new Set<Storage>();
	if (typeof window !== 'undefined') {
		try {
			if (window.localStorage) found.add(window.localStorage);
		} catch {
			// Ignore unavailable storage
		}
		try {
			if (window.sessionStorage) found.add(window.sessionStorage);
		} catch {
			// Ignore unavailable storage
		}
	}
	if (typeof localStorage !== 'undefined') {
		try {
			found.add(localStorage);
		} catch {
			// Ignore unavailable storage
		}
	}
	if (typeof sessionStorage !== 'undefined') {
		try {
			found.add(sessionStorage);
		} catch {
			// Ignore unavailable storage
		}
	}
	return Array.from(found);
}

function parseStoredEntry(raw: string | null): StoredBlockCacheEntry | null {
	if (!raw) return null;
	try {
		const parsed = JSON.parse(raw) as Partial<StoredBlockCacheEntry>;
		if (
			parsed?.version !== 1 ||
			typeof parsed.fetchedAt !== 'number' ||
			!Number.isFinite(parsed.fetchedAt) ||
			!Array.isArray(parsed.blocks)
		) {
			return null;
		}
		if (parsed.blocks.length > MAX_CACHED_BLOCKS) {
			return null;
		}
		const normalized: string[] = [];
		for (const item of parsed.blocks) {
			if (typeof item !== 'string') continue;
			const bare = normalizeDid(item);
			if (bare) normalized.push(bare);
		}
		return {
			version: 1,
			fetchedAt: parsed.fetchedAt,
			blocks: normalized
		};
	} catch {
		return null;
	}
}

function loadEntry(bareDid: string): StoredBlockCacheEntry | null {
	const fromMemory = memoryCache.get(bareDid);
	if (fromMemory) return fromMemory;

	const storage = getPrimaryStorage();
	if (!storage) return null;

	const key = storageKeyForDid(bareDid);
	let raw: string | null = null;
	try {
		raw = storage.getItem(key);
	} catch {
		return null;
	}
	if (!raw) return null;

	const parsed = parseStoredEntry(raw);
	if (!parsed) {
		try {
			storage.removeItem(key);
		} catch {
			// Ignore storage errors
		}
		return null;
	}
	memoryCache.set(bareDid, parsed);
	return parsed;
}

function saveEntry(bareDid: string, entry: StoredBlockCacheEntry): void {
	if (entry.blocks.length > MAX_CACHED_BLOCKS) {
		// Do not persist oversized block lists; evict stale cache instead of truncating.
		invalidateBlockCache(bareDid);
		return;
	}
	memoryCache.set(bareDid, entry);
	const storage = getPrimaryStorage();
	if (!storage) return;
	try {
		storage.setItem(storageKeyForDid(bareDid), JSON.stringify(entry));
	} catch {
		// Ignore storage quota or private-mode failures; in-memory entry remains valid.
	}
}

export function setBlockCacheActiveDid(did: string | null | undefined): void {
	activeBareDid = normalizeDid(did);
}

export function getBlockCacheActiveDid(): string | null {
	return activeBareDid;
}

export function readCachedBlocks(
	did: string | null | undefined,
	now: number = Date.now(),
	ttlMs: number = BLOCK_CACHE_TTL_MS
): BlockCacheReadResult {
	const bareDid = normalizeDid(did);
	if (!bareDid) return { status: 'miss' };

	const entry = loadEntry(bareDid);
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
		version: 1,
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

	const existing = loadEntry(bareDid);
	if (!existing) {
		// Avoid creating a partial cache when we have not yet fetched the full block list.
		return;
	}
	const next = new Set(existing.blocks);
	next.add(bareTarget);
	saveEntry(bareDid, {
		version: 1,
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

	const existing = loadEntry(bareDid);
	if (!existing) return;

	const next = existing.blocks.filter((item) => item !== bareTarget);
	saveEntry(bareDid, {
		version: 1,
		fetchedAt: existing.fetchedAt || now,
		blocks: next
	});
}

export function invalidateBlockCache(did: string | null | undefined): void {
	const bareDid = normalizeDid(did);
	if (!bareDid) return;
	memoryCache.delete(bareDid);
	const key = storageKeyForDid(bareDid);
	for (const storage of getAllStorages()) {
		try {
			storage.removeItem(key);
		} catch {
			// Ignore storage errors
		}
	}
}

export function purgeAllBlockCaches(): void {
	memoryCache.clear();
	activeBareDid = null;
	for (const storage of getAllStorages()) {
		try {
			const keysToRemove: string[] = [];
			for (let i = 0; i < storage.length; i += 1) {
				const k = storage.key(i);
				if (k && k.startsWith(BLOCK_CACHE_STORAGE_PREFIX)) {
					keysToRemove.push(k);
				}
			}
			for (const k of keysToRemove) {
				storage.removeItem(k);
			}
		} catch {
			// Ignore storage errors
		}
	}
}
