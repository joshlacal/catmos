/**
 * In-memory cache and in-flight coalescer for read-only service-auth tokens.
 *
 * Security invariant: NEVER cache `blue.catbird.chat.sendMessage` or any other
 * state-changing endpoint that relies on single-use `jti` replay protection.
 * Only explicitly allowlisted read-only methods (`blue.catbird.chat.getDevices`)
 * are permitted in this cache.
 */

export const GET_DEVICES_SERVICE_METHOD = 'blue.catbird.chat.getDevices';
export const READ_ONLY_SERVICE_TOKEN_TTL_MS = 40_000;

const CACHEABLE_READ_ONLY_METHODS = new Set<string>([GET_DEVICES_SERVICE_METHOD]);

interface CachedTokenEntry {
	token: string;
	expiresAt: number;
}

export interface ServiceTokenKey {
	accountDid: string;
	audience: string;
	method: string;
}

export class ReadOnlyServiceTokenCache {
	readonly #ttlMs: number;
	readonly #now: () => number;
	readonly #cache = new Map<string, CachedTokenEntry>();
	readonly #inFlight = new Map<string, Promise<string>>();
	#clearGeneration = 0;

	constructor(opts?: { ttlMs?: number; now?: () => number }) {
		this.#ttlMs = opts?.ttlMs ?? READ_ONLY_SERVICE_TOKEN_TTL_MS;
		this.#now = opts?.now ?? (() => Date.now());
	}

	static isCacheableMethod(method: string): boolean {
		return CACHEABLE_READ_ONLY_METHODS.has(method);
	}

	static cacheKey(key: ServiceTokenKey): string {
		return `${key.accountDid.trim().toLowerCase()}\0${key.audience.trim()}\0${key.method.trim()}`;
	}

	async getOrMint(key: ServiceTokenKey, mint: () => Promise<string>): Promise<string> {
		if (!ReadOnlyServiceTokenCache.isCacheableMethod(key.method)) {
			// Fail-closed: never cache or coalesce non-allowlisted endpoints.
			return mint();
		}

		const id = ReadOnlyServiceTokenCache.cacheKey(key);
		const now = this.#now();
		const cached = this.#cache.get(id);
		if (cached && cached.expiresAt > now) {
			return cached.token;
		}
		if (cached) {
			this.#cache.delete(id);
		}

		const pending = this.#inFlight.get(id);
		if (pending) {
			return pending;
		}

		const startGeneration = this.#clearGeneration;
		const promise = (async () => {
			const token = await mint();
			if (token && token.trim().length > 0 && this.#clearGeneration === startGeneration) {
				this.#cache.set(id, {
					token,
					expiresAt: this.#now() + this.#ttlMs
				});
			}
			return token;
		})().finally(() => {
			if (this.#clearGeneration === startGeneration) {
				this.#inFlight.delete(id);
			}
		});

		this.#inFlight.set(id, promise);
		return promise;
	}

	evict(key: ServiceTokenKey, expectedToken?: string): void {
		const id = ReadOnlyServiceTokenCache.cacheKey(key);
		const existing = this.#cache.get(id);
		if (existing && (expectedToken === undefined || existing.token === expectedToken)) {
			this.#cache.delete(id);
		}
	}

	clear(accountDid?: string): void {
		this.#clearGeneration += 1;
		if (!accountDid) {
			this.#cache.clear();
			this.#inFlight.clear();
			return;
		}
		const prefix = `${accountDid.trim().toLowerCase()}\0`;
		for (const k of this.#cache.keys()) {
			if (k.startsWith(prefix)) this.#cache.delete(k);
		}
		for (const k of this.#inFlight.keys()) {
			if (k.startsWith(prefix)) this.#inFlight.delete(k);
		}
	}
}
