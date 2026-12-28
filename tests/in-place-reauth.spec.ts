import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';

import { createAuthStore } from '../src/lib/stores/auth.ts';
import { drafts } from '../src/lib/stores/drafts.ts';
import {
	OAUTH_RETURN_TO_KEY,
	PENDING_INVITE_LINK_KEY,
	resolveOAuthCallbackDestination
} from '../src/lib/invite-links.ts';
import { parseDesktopSignIn } from '../src/lib/wasm.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');

const ALICE_DID = 'did:plc:alice2345672345672345672';
const BOB_DID = 'did:plc:bobaa2345672345672345672';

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

describe('In-place OAuth re-authentication', () => {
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
			value: {
				location: { origin: 'https://chat.catbird.blue', href: 'https://chat.catbird.blue/' },
				localStorage: fakeLocalStorage,
				sessionStorage: fakeSessionStorage
			},
			configurable: true,
			writable: true
		});
		drafts.reset();
	});

	it('ConnectionStatus.svelte invokes auth.reauthenticate() instead of auth.logout() / resetUi() and surfaces $auth.error', () => {
		const src = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/ConnectionStatus.svelte'),
			'utf8'
		);
		assert.match(src, /case 'reauthenticate':[\s\S]*?await auth\.reauthenticate\(\);/);
		assert.equal(
			src.includes('auth.logout'),
			false,
			'ConnectionStatus.svelte must never call auth.logout() during session expiry recovery'
		);
		assert.equal(
			src.includes('resetUi'),
			false,
			'ConnectionStatus.svelte must not call resetUi() during session expiry recovery'
		);
		assert.match(
			src,
			/\$connection\.category === 'reauthenticate' && \$auth\.error/,
			'ConnectionStatus.svelte must surface $auth.error when re-authentication fails or mismatches'
		);
	});

	it('resolveOAuthCallbackDestination honors explicit "/" return path over a stale pending invite link', () => {
		fakeSessionStorage.setItem(PENDING_INVITE_LINK_KEY, 'https://catbird.blue/join#stale');
		fakeSessionStorage.setItem(OAUTH_RETURN_TO_KEY, '/');
		assert.equal(resolveOAuthCallbackDestination(fakeSessionStorage), '/');
		assert.equal(fakeSessionStorage.getItem(OAUTH_RETURN_TO_KEY), null);
	});

	it('web auth.reauthenticate() flushes pending drafts, persists catmos_oauth_return_to, and starts OAuth without logout or purge', async () => {
		let startedWith: string | null = null;
		let logoutCalls = 0;
		let purgeCalls = 0;
		let flushCalls = 0;
		const callOrder: string[] = [];

		const trackedDrafts = {
			...drafts,
			setActiveDid(did: string | null) {
				drafts.setActiveDid(did);
			},
			async flushPending() {
				flushCalls += 1;
				callOrder.push('flushPending');
				await drafts.flushPending();
			},
			purgeAccount(did?: string | null) {
				purgeCalls += 1;
				drafts.purgeAccount(did);
			}
		};

		const store = createAuthStore({
			isTauri: false,
			drafts: trackedDrafts as unknown as typeof drafts,
			startLogin: async (identifier: string) => {
				callOrder.push('startLogin');
				startedWith = identifier;
			},
			logout: async () => {
				logoutCalls += 1;
			}
		});

		store.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });
		drafts.setDraft('convo-1', 'unsent message before reauth');

		await store.reauthenticate('/');

		assert.equal(flushCalls, 1, 'pending debounced drafts must be flushed before redirect');
		assert.deepEqual(callOrder, ['flushPending', 'startLogin']);
		assert.equal(startedWith, ALICE_DID, 'reauthenticate must start OAuth for active account DID');
		assert.equal(fakeSessionStorage.getItem(OAUTH_RETURN_TO_KEY), '/');
		assert.equal(logoutCalls, 0, 'reauthenticate must never call logout()');
		assert.equal(purgeCalls, 0, 'reauthenticate must never purge drafts');
		assert.equal(drafts.getDraft('convo-1'), 'unsent message before reauth');
	});

	it('desktop auth.reauthenticate() updates user and calls connection.retryNow() when oauth-signed-in matches active DID', async () => {
		const listeners = new Map<string, (payload: unknown) => void | Promise<void>>();
		let retryNowCalls = 0;
		let logoutCalls = 0;
		let purgeCalls = 0;

		const store = createAuthStore({
			isTauri: true,
			listenForEvent: async <T>(event: string, handler: (payload: T) => void) => {
				listeners.set(event, handler as (payload: unknown) => void);
				return () => {
					listeners.delete(event);
				};
			},
			startLogin: async () => {},
			parseDesktopSignIn,
			getProfiles: async () => [],
			ensureChatEnrolled: async () => ({ did: ALICE_DID, state: 'active' }),
			logout: async () => {
				logoutCalls += 1;
			},
			drafts: {
				...drafts,
				setActiveDid: () => {},
				flushPending: async () => {},
				purgeAccount: () => {
					purgeCalls += 1;
				}
			} as unknown as typeof drafts,
			connection: {
				retryNow() {
					retryNowCalls += 1;
				},
				reset() {}
			} as unknown as typeof import('../src/lib/stores/connection.ts').connection
		});

		store.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });
		await store.reauthenticate();

		assert.equal(get(store).waitingForOAuth, true);
		assert.equal(get(store).user?.did, ALICE_DID);

		const onSignedIn = listeners.get('oauth-signed-in');
		assert.ok(onSignedIn, 'expected oauth-signed-in listener to be registered');

		await onSignedIn({
			did: `${ALICE_DID}#device-1`,
			handle: 'alice.bsky.social',
			grantedScopes: ['atproto']
		});

		assert.equal(get(store).user?.did, ALICE_DID);
		assert.equal(get(store).waitingForOAuth, false);
		assert.equal(get(store).error, null);
		assert.equal(retryNowCalls, 1, 'connection.retryNow() must run after same-DID desktop reauth');
		assert.equal(logoutCalls, 0);
		assert.equal(purgeCalls, 0);
	});

	it('desktop auth.reauthenticate() rejects mismatched DID, preserves active user, and surfaces clear mismatch error', async () => {
		const listeners = new Map<string, (payload: unknown) => void | Promise<void>>();
		let retryNowCalls = 0;
		const activeDidSyncs: (string | null)[] = [];

		const store = createAuthStore({
			isTauri: true,
			listenForEvent: async <T>(event: string, handler: (payload: T) => void) => {
				listeners.set(event, handler as (payload: unknown) => void);
				return () => {
					listeners.delete(event);
				};
			},
			startLogin: async () => {},
			parseDesktopSignIn,
			getProfiles: async () => [],
			ensureChatEnrolled: async () => ({ did: ALICE_DID, state: 'active' }),
			drafts: {
				...drafts,
				setActiveDid: (did: string | null) => {
					activeDidSyncs.push(did);
				},
				flushPending: async () => {},
				purgeAccount: () => {}
			} as unknown as typeof drafts,
			connection: {
				retryNow() {
					retryNowCalls += 1;
				},
				reset() {}
			} as unknown as typeof import('../src/lib/stores/connection.ts').connection
		});

		store.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });
		activeDidSyncs.length = 0;

		await store.reauthenticate();
		const onSignedIn = listeners.get('oauth-signed-in');
		assert.ok(onSignedIn);

		await onSignedIn({
			did: BOB_DID,
			handle: 'bob.bsky.social',
			grantedScopes: ['atproto']
		});

		const state = get(store);
		assert.equal(state.user?.did, ALICE_DID, 'active user must be preserved on DID mismatch');
		assert.equal(state.waitingForOAuth, false);
		assert.equal(state.loading, false);
		assert.match(state.error ?? '', /different.*account/i);
		assert.match(state.error ?? '', /same account/i);
		assert.match(state.error ?? '', /Settings/i);
		assert.equal(retryNowCalls, 0, 'connection.retryNow() must not run on DID mismatch');
		assert.deepEqual(activeDidSyncs, [], 'must not switch drafts/preferences scope to wrong DID');
	});

	it('desktop auth.reauthenticate() preserves active user on oauth-error, startLogin failure, and cancelLogin', async () => {
		const listeners = new Map<string, (payload: unknown) => void | Promise<void>>();
		let shouldFailStart = false;
		let cancelCalls = 0;

		const store = createAuthStore({
			isTauri: true,
			listenForEvent: async <T>(event: string, handler: (payload: T) => void) => {
				listeners.set(event, handler as (payload: unknown) => void);
				return () => {
					listeners.delete(event);
				};
			},
			startLogin: async () => {
				if (shouldFailStart) {
					throw new Error('Network unreachable');
				}
			},
			cancelLogin: async () => {
				cancelCalls += 1;
			},
			parseDesktopSignIn,
			getProfiles: async () => [],
			ensureChatEnrolled: async () => ({ did: ALICE_DID, state: 'active' }),
			drafts: {
				...drafts,
				setActiveDid: () => {},
				flushPending: async () => {},
				purgeAccount: () => {}
			} as unknown as typeof drafts
		});

		store.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });

		// 1. oauth-error (e.g. user closed browser tab or AS returned access_denied)
		await store.reauthenticate();
		const onError = listeners.get('oauth-error');
		assert.ok(onError);
		await onError('Sign-in was cancelled');
		assert.equal(get(store).user?.did, ALICE_DID);
		assert.equal(get(store).waitingForOAuth, false);
		assert.equal(get(store).error, 'Sign-in was cancelled');

		// 2. startLogin network failure
		shouldFailStart = true;
		await store.reauthenticate();
		assert.equal(get(store).user?.did, ALICE_DID);
		assert.equal(get(store).waitingForOAuth, false);
		assert.equal(get(store).error, 'Network unreachable');

		// 3. Explicit cancelLogin() while waiting for in-place desktop OAuth
		shouldFailStart = false;
		await store.reauthenticate();
		assert.equal(get(store).waitingForOAuth, true);
		await store.cancelLogin();
		assert.equal(cancelCalls, 1);
		assert.equal(get(store).user?.did, ALICE_DID);
		assert.equal(get(store).waitingForOAuth, false);
		assert.equal(get(store).loading, false);
	});
});
