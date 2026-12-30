/**
 * Bounded in-memory LRU cache for decrypted attachment `blob:` URLs.
 *
 * - Keyed by `(accountDid, blobId, sha256)` so accounts never share media URLs.
 * - Strictly volatile (never writes plaintext to disk, IndexedDB, or localStorage).
 * - Enforces a byte budget (default 128 MiB) and revokes evicted `blob:` URLs.
 * - Deduplicates concurrent in-flight fetches for the same key with per-waiter
 *   `AbortSignal` support.
 * - Immediately clears and revokes all URLs on account switch or sign-out.
 */

import { stripDidFragment } from './did.ts';

export const DEFAULT_MEDIA_CACHE_MAX_BYTES = 128 * 1024 * 1024;

export interface MediaCacheKeyInput {
	accountDid?: string;
	blobId: string;
	sha256: string;
}

export interface MediaCacheLoadResult {
	url: string;
	byteLength: number;
}

interface CacheEntry {
	url: string;
	byteLength: number;
}

interface InFlightEntry {
	generation: number;
	controller: AbortController;
	waiters: number;
	promise: Promise<MediaCacheLoadResult>;
}

export interface MediaCache {
	readonly maxBytes: number;
	get totalBytes(): number;
	get size(): number;
	getAccount(): string;
	setAccount(did: string | undefined): void;
	clear(): void;
	peek(key: MediaCacheKeyInput): string | undefined;
	get(key: MediaCacheKeyInput): string | undefined;
	ownsUrl(url: string | null | undefined): boolean;
	seedUrl(key: MediaCacheKeyInput, url: string, byteLength: number): string;
	seedBytes(key: MediaCacheKeyInput, bytes: Uint8Array, mimeType: string): string;
	getOrLoad(
		key: MediaCacheKeyInput,
		loader: (signal: AbortSignal) => Promise<MediaCacheLoadResult>,
		signal?: AbortSignal
	): Promise<string>;
}

function normalizeAccount(did: string | undefined): string {
	if (!did) return '';
	const stripped = stripDidFragment(did);
	return (stripped || did.trim()).toLowerCase();
}

function revokeIfBlobUrl(url: string): void {
	if (
		url.startsWith('blob:') &&
		typeof URL !== 'undefined' &&
		typeof URL.revokeObjectURL === 'function'
	) {
		URL.revokeObjectURL(url);
	}
}

function abortError(signal?: AbortSignal): unknown {
	return signal?.reason ?? new DOMException('Attachment fetch aborted', 'AbortError');
}

export function createMediaCache(maxBytes: number = DEFAULT_MEDIA_CACHE_MAX_BYTES): MediaCache {
	const budget = Math.max(0, Math.trunc(maxBytes));
	const entries = new Map<string, CacheEntry>();
	const urlRefCounts = new Map<string, number>();
	const inFlight = new Map<string, InFlightEntry>();
	let activeAccount = '';
	let totalBytes = 0;
	let generation = 0;

	function makeKey(input: MediaCacheKeyInput): string {
		const acct =
			input.accountDid !== undefined ? normalizeAccount(input.accountDid) : activeAccount;
		return `${acct}\0${input.blobId}\0${input.sha256}`;
	}

	function incrementUrlRef(url: string): void {
		urlRefCounts.set(url, (urlRefCounts.get(url) ?? 0) + 1);
	}

	function decrementUrlRef(url: string): void {
		const prev = urlRefCounts.get(url) ?? 0;
		if (prev <= 1) {
			urlRefCounts.delete(url);
			revokeIfBlobUrl(url);
		} else {
			urlRefCounts.set(url, prev - 1);
		}
	}

	function deleteEntry(cacheKey: string): void {
		const existing = entries.get(cacheKey);
		if (!existing) return;
		entries.delete(cacheKey);
		totalBytes = Math.max(0, totalBytes - existing.byteLength);
		decrementUrlRef(existing.url);
	}

	function evictToFit(incomingBytes: number): void {
		while (entries.size > 0 && totalBytes + incomingBytes > budget) {
			const oldestKey = entries.keys().next().value;
			if (oldestKey === undefined) break;
			deleteEntry(oldestKey);
		}
	}

	function storeEntry(cacheKey: string, url: string, rawByteLength: number): string {
		const byteLength =
			Number.isFinite(rawByteLength) && rawByteLength > 0 ? Math.trunc(rawByteLength) : 0;

		const existing = entries.get(cacheKey);
		if (existing) {
			if (existing.url === url) {
				// Refresh LRU position and update byte accounting without revoking the URL.
				entries.delete(cacheKey);
				totalBytes = Math.max(0, totalBytes - existing.byteLength);
				evictToFit(byteLength);
				entries.set(cacheKey, { url, byteLength });
				totalBytes += byteLength;
				return url;
			}
			deleteEntry(cacheKey);
		}

		if (byteLength > budget) {
			// Entry alone exceeds the cache budget; evict stale entries and do not retain it.
			return url;
		}

		evictToFit(byteLength);
		entries.set(cacheKey, { url, byteLength });
		totalBytes += byteLength;
		incrementUrlRef(url);
		return url;
	}

	function clearAll(): void {
		generation += 1;
		for (const inflight of inFlight.values()) {
			inflight.controller.abort();
		}
		inFlight.clear();
		for (const url of urlRefCounts.keys()) {
			revokeIfBlobUrl(url);
		}
		entries.clear();
		urlRefCounts.clear();
		totalBytes = 0;
	}

	return {
		maxBytes: budget,
		get totalBytes() {
			return totalBytes;
		},
		get size() {
			return entries.size;
		},
		getAccount() {
			return activeAccount;
		},
		setAccount(did: string | undefined) {
			const normalized = normalizeAccount(did);
			if (normalized === activeAccount) return;
			activeAccount = normalized;
			clearAll();
		},
		clear() {
			clearAll();
		},
		peek(key: MediaCacheKeyInput): string | undefined {
			if (!key.blobId) return undefined;
			const entry = entries.get(makeKey(key));
			return entry?.url;
		},
		get(key: MediaCacheKeyInput): string | undefined {
			if (!key.blobId) return undefined;
			const cacheKey = makeKey(key);
			const entry = entries.get(cacheKey);
			if (!entry) return undefined;
			// Refresh LRU recency.
			entries.delete(cacheKey);
			entries.set(cacheKey, entry);
			return entry.url;
		},
		ownsUrl(url: string | null | undefined): boolean {
			if (!url) return false;
			return (urlRefCounts.get(url) ?? 0) > 0;
		},
		seedUrl(key: MediaCacheKeyInput, url: string, byteLength: number): string {
			if (!key.blobId || !url) return url;
			return storeEntry(makeKey(key), url, byteLength);
		},
		seedBytes(key: MediaCacheKeyInput, bytes: Uint8Array, mimeType: string): string {
			const blob = new Blob([bytes as BlobPart], { type: mimeType });
			const url = URL.createObjectURL(blob);
			if (!key.blobId) return url;
			return storeEntry(makeKey(key), url, bytes.byteLength);
		},
		async getOrLoad(
			key: MediaCacheKeyInput,
			loader: (signal: AbortSignal) => Promise<MediaCacheLoadResult>,
			signal?: AbortSignal
		): Promise<string> {
			if (signal?.aborted) {
				throw abortError(signal);
			}
			const cacheKey = makeKey(key);
			const cached = entries.get(cacheKey);
			if (cached) {
				entries.delete(cacheKey);
				entries.set(cacheKey, cached);
				return cached.url;
			}

			const startGeneration = generation;
			let shared = inFlight.get(cacheKey);
			if (!shared) {
				const controller = new AbortController();
				const promise = loader(controller.signal).then(
					(result) => {
						if (inFlight.get(cacheKey)?.promise === promise) {
							inFlight.delete(cacheKey);
						}
						if (generation !== startGeneration) {
							// Account switched or cache cleared while load was in flight.
							revokeIfBlobUrl(result.url);
							throw new DOMException('Media cache reset during load', 'AbortError');
						}
						storeEntry(cacheKey, result.url, result.byteLength);
						return result;
					},
					(err) => {
						if (inFlight.get(cacheKey)?.promise === promise) {
							inFlight.delete(cacheKey);
						}
						throw err;
					}
				);
				shared = {
					generation: startGeneration,
					controller,
					waiters: 0,
					promise
				};
				inFlight.set(cacheKey, shared);
			}

			shared.waiters += 1;
			if (!signal) {
				try {
					const result = await shared.promise;
					return result.url;
				} finally {
					shared.waiters = Math.max(0, shared.waiters - 1);
				}
			}

			return new Promise<string>((resolve, reject) => {
				let settled = false;
				const onAbort = () => {
					if (settled) return;
					settled = true;
					shared!.waiters = Math.max(0, shared!.waiters - 1);
					if (shared!.waiters === 0) {
						shared!.controller.abort();
						if (inFlight.get(cacheKey) === shared) {
							inFlight.delete(cacheKey);
						}
					}
					reject(abortError(signal));
				};

				if (signal.aborted) {
					onAbort();
					return;
				}
				signal.addEventListener('abort', onAbort, { once: true });

				shared!.promise.then(
					(result) => {
						if (settled) return;
						settled = true;
						signal.removeEventListener('abort', onAbort);
						shared!.waiters = Math.max(0, shared!.waiters - 1);
						resolve(result.url);
					},
					(err) => {
						if (settled) return;
						settled = true;
						signal.removeEventListener('abort', onAbort);
						shared!.waiters = Math.max(0, shared!.waiters - 1);
						reject(err);
					}
				);
			});
		}
	};
}

export const mediaCache: MediaCache = createMediaCache();
