import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';

import { auth, authRestoreSettled } from '../src/lib/stores/auth.ts';
import { __setWorkerFactoryForTests, initWasm, persistBrowserAuth } from '../src/lib/wasm.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');

class MemoryStorage implements Storage {
	#map = new Map<string, string>();
	get length(): number {
		return this.#map.size;
	}
	clear(): void {
		this.#map.clear();
	}
	getItem(key: string): string | null {
		return this.#map.get(key) ?? null;
	}
	key(index: number): string | null {
		return Array.from(this.#map.keys())[index] ?? null;
	}
	removeItem(key: string): void {
		this.#map.delete(key);
	}
	setItem(key: string, value: string): void {
		this.#map.set(key, String(value));
	}
}

describe('Auth store settlement and tryRestore deduplication', () => {
	let fakeLocalStorage: MemoryStorage;
	let fakeSessionStorage: MemoryStorage;

	beforeEach(() => {
		fakeLocalStorage = new MemoryStorage();
		fakeSessionStorage = new MemoryStorage();
		Object.defineProperty(globalThis, 'localStorage', {
			value: fakeLocalStorage,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: fakeSessionStorage,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'window', {
			value: { location: { origin: 'https://chat.catbird.blue' } },
			configurable: true,
			writable: true
		});
		__setWorkerFactoryForTests(null);
		authRestoreSettled.set(false);
	});

	it('settles authRestoreSettled on setUser', () => {
		assert.equal(get(authRestoreSettled), false);
		auth.setUser({ did: 'did:plc:alice123456789012345678', handle: 'alice.bsky.social' });
		assert.equal(get(authRestoreSettled), true);
		assert.equal(get(auth).user?.handle, 'alice.bsky.social');
	});

	it('settles authRestoreSettled on completeOAuthCallbackUrl success and failure', async () => {
		let shouldFail = false;
		__setWorkerFactoryForTests(() => ({
			worker: {
				oauthCompleteLogin: async () => {
					if (shouldFail) throw new Error('expired authorization code');
					return {
						did: 'did:plc:alice123456789012345678',
						handle: 'alice.bsky.social',
						pds: 'https://bsky.social',
						grantedScopes: ['atproto']
					};
				},
				getProfiles: async () => [],
				ensureChatEnrolled: async () => {},
				clearAuth: async () => {},
				clearContentRootKey: async () => {}
			} as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		assert.equal(get(authRestoreSettled), false);
		const user = await auth.completeOAuthCallbackUrl(
			'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
		);
		assert.equal(user.did, 'did:plc:alice123456789012345678');
		assert.equal(get(authRestoreSettled), true);

		// Reset and verify failure path also settles authRestoreSettled
		authRestoreSettled.set(false);
		shouldFail = true;
		await assert.rejects(
			() =>
				auth.completeOAuthCallbackUrl(
					'https://chat.catbird.blue/auth/callback?code=bad&state=xyz&iss=https://bsky.social'
				),
			/expired authorization code/
		);
		assert.equal(get(authRestoreSettled), true);
		assert.equal(get(auth).user, null);
	});

	it('settles authRestoreSettled on logout even if worker logout rejects', async () => {
		__setWorkerFactoryForTests(() => ({
			worker: {
				clearAuth: async () => {
					throw new Error('worker already terminated');
				},
				clearContentRootKey: async () => {},
				closeUnifiedClient: async () => {},
				oauthLogout: async () => {
					throw new Error('oauth logout failed');
				}
			} as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		auth.setUser({ did: 'did:plc:alice123456789012345678', handle: 'alice.bsky.social' });
		authRestoreSettled.set(false);

		try {
			await auth.logout();
		} catch {
			// logout may propagate worker errors while still clearing stores in finally
		}
		assert.equal(get(auth).user, null);
		assert.equal(get(authRestoreSettled), true);
	});

	it('settles authRestoreSettled on deleteAccountData success while preserving D-3 fail-closed on failure', async () => {
		const did = 'did:plc:deleteaccount01234567890';
		persistBrowserAuth(did, 'petrel-oauth');
		let remoteFails = true;
		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async () => ({ accountDid: did, accountDidHash: 'a'.repeat(64) }),
				deleteAccountData: async () => {
					if (remoteFails) throw new Error('remote 503');
					return true;
				},
				clearContentRootKey: async () => {},
				clearAuth: async () => {},
				closeUnifiedClient: async () => {}
			} as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		await initWasm(did);
		auth.setUser({ did, handle: 'alice.bsky.social' });
		authRestoreSettled.set(false);

		await assert.rejects(() => auth.deleteAccountData(did), /remote 503/);
		assert.equal(
			get(authRestoreSettled),
			false,
			'must fail closed without settling on remote error'
		);
		assert.equal(get(auth).user?.did, did);

		remoteFails = false;
		await auth.deleteAccountData(did);
		assert.equal(get(auth).user, null);
		assert.equal(get(authRestoreSettled), true);
	});

	it('deduplicates concurrent tryRestore calls into a single worker restore and allows subsequent retry', async () => {
		let restoreCalls = 0;
		let resolveRestore!: (val: null) => void;
		__setWorkerFactoryForTests(() => ({
			worker: {
				oauthRestoreSession: () => {
					restoreCalls += 1;
					return new Promise<null>((resolve) => {
						resolveRestore = resolve;
					});
				},
				clearAuth: async () => {},
				clearContentRootKey: async () => {}
			} as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		const p1 = auth.tryRestore();
		const p2 = auth.tryRestore();
		assert.strictEqual(p1, p2, 'concurrent tryRestore calls must share the same in-flight promise');
		assert.equal(
			restoreCalls,
			1,
			'oauthRestoreSession must be called only once for overlapping calls'
		);

		resolveRestore(null);
		await Promise.all([p1, p2]);
		assert.equal(get(authRestoreSettled), true);

		// A subsequent sequential retry should initiate a new restore request
		const p3 = auth.tryRestore();
		assert.notStrictEqual(p3, p1);
		assert.equal(restoreCalls, 2);
		resolveRestore(null);
		await p3;
	});
});

describe('Route-reactive bootstrap and /welcome guard invariants', () => {
	it('+layout.svelte uses reactive $effect watching tabLockStatus and page.url.pathname instead of one-shot mountedOnOAuthCallback', () => {
		const layoutSrc = fs.readFileSync(path.join(CATMOS_ROOT, 'src/routes/+layout.svelte'), 'utf8');
		assert.equal(
			layoutSrc.includes('mountedOnOAuthCallback'),
			false,
			'+layout.svelte must not use one-shot mountedOnOAuthCallback'
		);
		assert.match(
			layoutSrc,
			/\$effect\(\(\)\s*=>\s*\{[\s\S]*?tabLockStatus[\s\S]*?page\.url\.pathname[\s\S]*?bootstrapTabSession\(\)/
		);
		assert.match(layoutSrc, /\/auth\/callback/);
		assert.match(layoutSrc, /\/oauth\/permission-callback/);
		assert.match(layoutSrc, /\$authRestoreSettled/);
	});

	it('welcome/+page.svelte waits for $authRestoreSettled before scheduling redirect to /', () => {
		const welcomeSrc = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/routes/welcome/+page.svelte'),
			'utf8'
		);
		assert.match(
			welcomeSrc,
			/import\s*\{[^}]*authRestoreSettled[^}]*\}\s*from\s*'#lib\/stores\/auth\.ts'/
		);
		assert.match(
			welcomeSrc,
			/if\s*\(\s*user\s*\|\|\s*\$auth\.loading\s*\|\|\s*\$auth\.waitingForOAuth\s*\|\|\s*!\$authRestoreSettled\s*\)\s*return;/
		);
	});
});
