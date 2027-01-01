import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';

import {
	createAuthStore,
	IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR,
	OAUTH_REAUTH_ACCOUNT_KEY
} from '../src/lib/stores/auth.ts';
import { drafts } from '../src/lib/stores/drafts.ts';
import {
	OAUTH_RETURN_TO_KEY,
	PENDING_INVITE_LINK_KEY,
	resolveOAuthCallbackDestination
} from '../src/lib/invite-links.ts';
import {
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	completeOAuthRedirect,
	parseDesktopSignIn,
	persistBrowserAuth,
	readBrowserAuth
} from '../src/lib/wasm.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';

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
		__setWorkerFactoryForTests(null);
		clearBrowserAuth();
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
		assert.ok(
			fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY),
			'reauthenticate must persist the active account across the browser redirect'
		);
		assert.equal(logoutCalls, 0, 'reauthenticate must never call logout()');
		assert.equal(purgeCalls, 0, 'reauthenticate must never purge drafts');
		assert.equal(drafts.getDraft('convo-1'), 'unsent message before reauth');
	});

	it('group session keeps its approving member across the browser re-authentication redirect', async () => {
		const quietDrafts = {
			...drafts,
			setActiveDid: () => {},
			flushPending: async () => {},
			purgeAccount: () => {}
		} as unknown as typeof drafts;
		const initialStore = createAuthStore({
			isTauri: false,
			startLogin: async () => {},
			drafts: quietDrafts
		});
		initialStore.setUser({
			did: BOB_DID,
			handle: 'team.example.com',
			approvingMemberDid: ALICE_DID,
			approvingMemberHandle: 'alice.bsky.social',
			approvingMemberAuthenticated: true
		});
		await initialStore.reauthenticate('/');

		const enrolled: string[] = [];
		const reloadedStore = createAuthStore({
			isTauri: false,
			completeOAuthRedirect: async () => {
				throw new Error(IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
			},
			ensureChatEnrolled: async (did: string) => {
				enrolled.push(did);
				return { did, state: 'active' };
			},
			drafts: quietDrafts
		});
		await assert.rejects(() =>
			reloadedStore.completeOAuthCallbackUrl(
				'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
			)
		);

		const user = get(reloadedStore).user;
		assert.equal(user?.did, BOB_DID);
		assert.equal(user?.approvingMemberDid, ALICE_DID);
		assert.equal(user?.approvingMemberHandle, 'alice.bsky.social');
		assert.equal(user?.approvingMemberAuthenticated, true);
		assert.equal(enrolled.includes(BOB_DID), false, 'a group account must never enroll in MLS');
	});

	it('browser completeOAuthCallbackUrl rejects mismatched account across redirect before switching any state', async () => {
		persistBrowserAuth(ALICE_DID, 'petrel-oauth', {
			handle: 'alice.bsky.social',
			pds: 'https://bsky.social',
			grantedScopes: ['atproto']
		});

		const initialStore = createAuthStore({
			isTauri: false,
			startLogin: async () => {},
			drafts: {
				...drafts,
				setActiveDid: () => {},
				flushPending: async () => {},
				purgeAccount: () => {}
			} as unknown as typeof drafts
		});
		initialStore.setUser({
			did: ALICE_DID,
			handle: 'alice.bsky.social',
			displayName: 'Alice'
		});
		await initialStore.reauthenticate('/');
		assert.ok(fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY));

		let workerReceivedExpectedDid: string | undefined;
		__setWorkerFactoryForTests(() => ({
			worker: {
				oauthCompleteLogin: async (
					_callbackUrl: string,
					_config: unknown,
					expectedDid?: string
				) => {
					workerReceivedExpectedDid = expectedDid;
					return {
						did: BOB_DID,
						handle: 'bob.bsky.social',
						pds: 'https://bsky.social',
						grantedScopes: ['atproto']
					};
				},
				clearAuth: async () => {},
				clearContentRootKey: async () => {}
			} as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		// Simulate a fresh page load on /auth/callback after the OAuth redirect.
		const activeDidSyncs: (string | null)[] = [];
		let profileCalls = 0;
		let enrollCalls = 0;
		let retryNowCalls = 0;
		const reloadedStore = createAuthStore({
			isTauri: false,
			completeOAuthRedirect,
			getProfiles: async () => {
				profileCalls += 1;
				return [];
			},
			ensureChatEnrolled: async () => {
				enrollCalls += 1;
				return { did: BOB_DID, state: 'active' };
			},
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

		await assert.rejects(
			() =>
				reloadedStore.completeOAuthCallbackUrl(
					'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
				),
			(err: unknown) => {
				assert.ok(err instanceof Error);
				assert.equal(err.message, IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
				return true;
			}
		);

		assert.equal(workerReceivedExpectedDid, ALICE_DID);
		assert.equal(
			readBrowserAuth()?.did,
			ALICE_DID,
			'browser auth storage must stay on Alice and never switch to Bob'
		);
		const state = get(reloadedStore);
		assert.equal(
			state.user?.did,
			ALICE_DID,
			'active account must be preserved across the redirect on mismatch'
		);
		assert.equal(state.user?.handle, 'alice.bsky.social');
		assert.equal(state.loading, false);
		assert.equal(state.waitingForOAuth, false);
		assert.equal(state.error, IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
		assert.deepEqual(activeDidSyncs, [], 'must not switch drafts/preferences scope to Bob');
		assert.equal(profileCalls, 0, 'must not fetch profile for mismatched account');
		assert.equal(enrollCalls, 0, 'must not enroll chat for mismatched account');
		assert.equal(retryNowCalls, 0, 'must not retry connection on mismatch');
		assert.equal(
			fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY),
			null,
			'pending reauth marker should be cleared after callback settles'
		);
	});

	it('browser completeOAuthCallbackUrl also guards against a mismatched account returned by a custom completeOAuthRedirect', async () => {
		const activeDidSyncs: (string | null)[] = [];
		let retryNowCalls = 0;

		const store = createAuthStore({
			isTauri: false,
			startLogin: async () => {},
			completeOAuthRedirect: async () => ({
				did: BOB_DID,
				handle: 'bob.bsky.social',
				grantedScopes: ['atproto']
			}),
			getProfiles: async () => [],
			ensureChatEnrolled: async () => ({ did: BOB_DID, state: 'active' }),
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

		await store.reauthenticate('/');
		await assert.rejects(
			() =>
				store.completeOAuthCallbackUrl(
					'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
				),
			/different.*account/i
		);

		assert.equal(get(store).user?.did, ALICE_DID);
		assert.equal(get(store).error, IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
		assert.deepEqual(activeDidSyncs, []);
		assert.equal(retryNowCalls, 0);
	});

	it('browser completeOAuthCallbackUrl completes matching DID across redirect and triggers connection.retryNow()', async () => {
		const initialStore = createAuthStore({
			isTauri: false,
			startLogin: async () => {},
			drafts: {
				...drafts,
				setActiveDid: () => {},
				flushPending: async () => {},
				purgeAccount: () => {}
			} as unknown as typeof drafts
		});
		initialStore.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });
		await initialStore.reauthenticate('/');

		__setWorkerFactoryForTests(() => ({
			worker: {
				oauthCompleteLogin: async () => ({
					did: `${ALICE_DID}#device-1`,
					handle: 'alice.bsky.social',
					pds: 'https://bsky.social',
					grantedScopes: ['atproto']
				}),
				clearAuth: async () => {},
				clearContentRootKey: async () => {}
			} as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));

		let retryNowCalls = 0;
		const reloadedStore = createAuthStore({
			isTauri: false,
			completeOAuthRedirect,
			getProfiles: async () => [],
			ensureChatEnrolled: async () => ({ did: ALICE_DID, state: 'active' }),
			drafts: {
				...drafts,
				setActiveDid: () => {},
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

		const signedIn = await reloadedStore.completeOAuthCallbackUrl(
			'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
		);
		assert.equal(signedIn.did, ALICE_DID);
		assert.equal(get(reloadedStore).user?.did, ALICE_DID);
		assert.equal(get(reloadedStore).error, null);
		assert.equal(retryNowCalls, 1);
		assert.equal(readBrowserAuth()?.did, ALICE_DID);
		assert.equal(fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY), null);
	});

	it('browser cancelled retry preserves active account, clears pending reauth state, and ignores stale startLogin failure', async () => {
		let rejectRetryStart!: (err: Error) => void;
		let markRetryStartEntered!: () => void;
		const retryStartEntered = new Promise<void>((resolve) => {
			markRetryStartEntered = resolve;
		});
		let startCount = 0;

		const store = createAuthStore({
			isTauri: false,
			startLogin: async () => {
				startCount += 1;
				if (startCount === 2) {
					return new Promise<void>((_resolve, reject) => {
						rejectRetryStart = reject;
						markRetryStartEntered();
					});
				}
			},
			completeOAuthRedirect: async () => ({
				did: BOB_DID,
				handle: 'bob.bsky.social',
				grantedScopes: ['atproto']
			}),
			getProfiles: async () => [],
			ensureChatEnrolled: async () => ({ did: BOB_DID, state: 'active' }),
			drafts: {
				...drafts,
				setActiveDid: () => {},
				flushPending: async () => {},
				purgeAccount: () => {}
			} as unknown as typeof drafts
		});

		store.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });

		// 1. First attempt ends with a mismatched browser callback.
		await store.reauthenticate('/');
		await assert.rejects(
			() =>
				store.completeOAuthCallbackUrl(
					'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
				),
			/different.*account/i
		);
		assert.equal(get(store).user?.did, ALICE_DID);

		// 2. User retries reauthenticate() and cancels while the retry is in flight.
		const retryPromise = store.reauthenticate('/');
		await retryStartEntered;
		assert.equal(get(store).waitingForOAuth, true);
		assert.ok(fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY));

		await store.cancelLogin();
		assert.equal(get(store).user?.did, ALICE_DID, 'cancelled retry must preserve active user');
		assert.equal(get(store).waitingForOAuth, false);
		assert.equal(get(store).loading, false);
		assert.equal(fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY), null);
		assert.equal(fakeSessionStorage.getItem(OAUTH_RETURN_TO_KEY), null);

		// Late rejection from the cancelled startLogin must not overwrite state.
		rejectRetryStart(new Error('Redirect aborted'));
		await retryPromise;
		assert.equal(get(store).user?.did, ALICE_DID);
		assert.equal(get(store).error, null);

		// 3. Also verify post-redirect cancellation (e.g. ?error=access_denied on /auth/callback)
		// restores the persisted active account snapshot and clears storage.
		await store.reauthenticate('/');
		assert.ok(fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY));
		const reloadedAfterCancel = createAuthStore({
			isTauri: false,
			drafts: {
				...drafts,
				setActiveDid: () => {},
				flushPending: async () => {},
				purgeAccount: () => {}
			} as unknown as typeof drafts
		});
		await reloadedAfterCancel.cancelLogin();
		assert.equal(get(reloadedAfterCancel).user?.did, ALICE_DID);
		assert.equal(get(reloadedAfterCancel).user?.handle, 'alice.bsky.social');
		assert.equal(fakeSessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY), null);
		assert.equal(fakeSessionStorage.getItem(OAUTH_RETURN_TO_KEY), null);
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
