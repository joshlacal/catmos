export interface BlueskyPostData {
	author: {
		displayName?: string;
		handle: string;
		avatar?: string;
	};
	text: string;
	createdAt: string;
	likeCount?: number;
	repostCount?: number;
	replyCount?: number;
}

export interface ParsedPostRef {
	handle: string;
	rkey: string;
}

export const MAX_HANDLE_CACHE_ENTRIES = 200;
export const MAX_POST_CACHE_ENTRIES = 200;

export class BoundedLruCache<K, V> {
	readonly #maxEntries: number;
	readonly #map = new Map<K, V>();

	constructor(maxEntries: number) {
		this.#maxEntries = Math.max(1, maxEntries);
	}

	get size(): number {
		return this.#map.size;
	}

	get(key: K): V | undefined {
		const value = this.#map.get(key);
		if (value === undefined) return undefined;
		// Refresh MRU order
		this.#map.delete(key);
		this.#map.set(key, value);
		return value;
	}

	set(key: K, value: V): void {
		if (this.#map.has(key)) {
			this.#map.delete(key);
		} else if (this.#map.size >= this.#maxEntries) {
			const oldestKey = this.#map.keys().next().value;
			if (oldestKey !== undefined) {
				this.#map.delete(oldestKey);
			}
		}
		this.#map.set(key, value);
	}

	clear(): void {
		this.#map.clear();
	}
}

const handleCache = new BoundedLruCache<string, string>(MAX_HANDLE_CACHE_ENTRIES);
const postCache = new BoundedLruCache<string, BlueskyPostData>(MAX_POST_CACHE_ENTRIES);
const inFlightHandles = new Map<string, Promise<string>>();
const inFlightPosts = new Map<string, Promise<BlueskyPostData>>();

export function parseBlueskyPostUrl(input: string): ParsedPostRef | null {
	const bskyMatch = input.match(/https:\/\/bsky\.app\/profile\/([^/\s?#]+)\/post\/([a-zA-Z0-9]+)/);
	if (bskyMatch) {
		return { handle: bskyMatch[1], rkey: bskyMatch[2] };
	}

	const atMatch = input.match(/at:\/\/(did:[^/\s?#]+)\/app\.bsky\.feed\.post\/([a-zA-Z0-9]+)/);
	if (atMatch) {
		return { handle: atMatch[1], rkey: atMatch[2] };
	}

	return null;
}

function normalizeHandleKey(handle: string): string {
	return handle.trim().toLowerCase();
}

export function getCachedBlueskyPost(ref: ParsedPostRef): BlueskyPostData | null {
	let did: string | undefined;
	if (ref.handle.startsWith('did:')) {
		did = ref.handle;
	} else {
		did = handleCache.get(normalizeHandleKey(ref.handle));
	}
	if (!did) return null;
	const atUri = `at://${did}/app.bsky.feed.post/${ref.rkey}`;
	return postCache.get(atUri) ?? null;
}

async function resolveHandleCached(handle: string, fetchImpl: typeof fetch): Promise<string> {
	if (handle.startsWith('did:')) {
		return handle;
	}
	const key = normalizeHandleKey(handle);
	const cached = handleCache.get(key);
	if (cached) return cached;

	const pending = inFlightHandles.get(key);
	if (pending) return pending;

	const promise = (async () => {
		const resolveRes = await fetchImpl(
			`https://public.api.bsky.app/xrpc/com.atproto.identity.resolveHandle?handle=${encodeURIComponent(handle)}`
		);
		if (!resolveRes.ok) throw new Error('Handle lookup failed');
		const resolved = (await resolveRes.json()) as { did?: string };
		if (!resolved.did) throw new Error('Missing DID');
		handleCache.set(key, resolved.did);
		return resolved.did;
	})().finally(() => {
		if (inFlightHandles.get(key) === promise) {
			inFlightHandles.delete(key);
		}
	});

	inFlightHandles.set(key, promise);
	return promise;
}

async function fetchPostThreadCached(
	atUri: string,
	fallbackHandle: string,
	fetchImpl: typeof fetch
): Promise<BlueskyPostData> {
	const cached = postCache.get(atUri);
	if (cached) return cached;

	const pending = inFlightPosts.get(atUri);
	if (pending) return pending;

	const promise = (async () => {
		const threadRes = await fetchImpl(
			`https://public.api.bsky.app/xrpc/app.bsky.feed.getPostThread?uri=${encodeURIComponent(atUri)}&depth=0`
		);
		if (!threadRes.ok) throw new Error('Post lookup failed');
		const data = (await threadRes.json()) as {
			thread?: {
				post?: {
					author?: { displayName?: string; handle?: string; avatar?: string };
					record?: { text?: string; createdAt?: string };
					indexedAt?: string;
					likeCount?: number;
					repostCount?: number;
					replyCount?: number;
				};
			};
		};

		const p = data.thread?.post;
		if (!p) throw new Error('Post missing from thread');

		const postData: BlueskyPostData = {
			author: {
				displayName: p.author?.displayName,
				handle: p.author?.handle ?? fallbackHandle,
				avatar: p.author?.avatar
			},
			text: p.record?.text ?? '',
			createdAt: p.record?.createdAt ?? p.indexedAt ?? '',
			likeCount: p.likeCount,
			repostCount: p.repostCount,
			replyCount: p.replyCount
		};
		postCache.set(atUri, postData);
		return postData;
	})().finally(() => {
		if (inFlightPosts.get(atUri) === promise) {
			inFlightPosts.delete(atUri);
		}
	});

	inFlightPosts.set(atUri, promise);
	return promise;
}

export async function loadBlueskyPost(
	ref: ParsedPostRef,
	fetchImpl: typeof fetch = fetch
): Promise<BlueskyPostData> {
	const immediate = getCachedBlueskyPost(ref);
	if (immediate) return immediate;

	const did = await resolveHandleCached(ref.handle, fetchImpl);
	const atUri = `at://${did}/app.bsky.feed.post/${ref.rkey}`;
	return fetchPostThreadCached(atUri, ref.handle, fetchImpl);
}

export function __resetBlueskyEmbedCachesForTests(): void {
	handleCache.clear();
	postCache.clear();
	inFlightHandles.clear();
	inFlightPosts.clear();
}
