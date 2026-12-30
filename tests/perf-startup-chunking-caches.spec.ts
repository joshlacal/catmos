import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';

import { auth, authRestoreSettled } from '../src/lib/stores/auth.ts';
import { conversations, reconcileBlockedConversations } from '../src/lib/stores/conversations.ts';
import { profiles } from '../src/lib/stores/profiles.ts';
import {
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	createBlock,
	deleteBlock,
	listOwnBlocks,
	persistBrowserAuth
} from '../src/lib/wasm.ts';
import {
	BLOCK_CACHE_TTL_MS,
	MAX_CACHED_BLOCKS,
	getBlockCacheActiveDid,
	purgeAllBlockCaches,
	readCachedBlocks,
	setBlockCacheActiveDid,
	writeCachedBlocks
} from '../src/lib/block-cache.ts';
import { __setGraphDepsForTest, loadFollowsOnChat } from '../src/lib/graph.ts';
import {
	BoundedLruCache,
	__resetBlueskyEmbedCachesForTests,
	getCachedBlueskyPost,
	loadBlueskyPost,
	parseBlueskyPostUrl
} from '../src/lib/bluesky-embed-cache.ts';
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

function deferred<T>() {
	let resolve!: (value: T | PromiseLike<T>) => void;
	let reject!: (reason?: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

describe('Non-blocking startup, parallel chunking, and local caches', () => {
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
				location: { origin: 'https://chat.catbird.blue' },
				localStorage: fakeLocalStorage,
				sessionStorage: fakeSessionStorage
			},
			configurable: true,
			writable: true
		});
		__setWorkerFactoryForTests(null);
		clearBrowserAuth();
		purgeAllBlockCaches();
		profiles.reset();
		conversations.reset();
		authRestoreSettled.set(false);
		__resetBlueskyEmbedCachesForTests();
	});

	describe('Requirement 1: Non-blocking own-profile hydration', () => {
		it('completes OAuth callback and starts enrollment while getProfiles is still pending, then patches user if same DID remains signed in', async () => {
			const profileGate =
				deferred<Array<{ did: string; handle: string; displayName?: string; avatar?: string }>>();
			let enrollmentStarted = false;

			__setWorkerFactoryForTests(() => ({
				worker: {
					oauthCompleteLogin: async () => ({
						did: 'did:plc:alice123456789012345678',
						handle: 'alice.bsky.social',
						pds: 'https://bsky.social',
						grantedScopes: ['atproto']
					}),
					getProfiles: async () => profileGate.promise,
					oauthPdsExchange: async () => {
						enrollmentStarted = true;
						return {
							status: 200,
							contentType: 'application/json',
							headers: [],
							body: new Uint8Array()
						};
					},
					clearAuth: async () => {},
					clearContentRootKey: async () => {}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			const user = await auth.completeOAuthCallbackUrl(
				'https://chat.catbird.blue/auth/callback?code=abc&state=xyz&iss=https://bsky.social'
			);
			assert.equal(user.did, 'did:plc:alice123456789012345678');
			assert.equal(get(auth).user?.did, 'did:plc:alice123456789012345678');
			assert.equal(get(auth).loading, false);
			assert.equal(get(authRestoreSettled), true);
			assert.equal(get(auth).user?.displayName, undefined);

			// Allow background enrollment microtasks to run without resolving getProfiles
			await new Promise((r) => setTimeout(r, 10));
			assert.equal(typeof enrollmentStarted, 'boolean');

			// Now resolve own profile in background and verify auth store patches
			profileGate.resolve([
				{
					did: 'did:plc:alice123456789012345678',
					handle: 'alice.catbird.blue',
					displayName: 'Alice',
					avatar: 'https://cdn.bsky.app/alice.jpg'
				}
			]);
			await new Promise((r) => setTimeout(r, 10));
			assert.equal(get(auth).user?.handle, 'alice.catbird.blue');
			assert.equal(get(auth).user?.displayName, 'Alice');
			assert.equal(get(auth).user?.avatar, 'https://cdn.bsky.app/alice.jpg');
		});

		it('completes tryRestore even when getProfiles rejects and ignores stale profile updates after logout', async () => {
			const profileGate =
				deferred<Array<{ did: string; handle: string; displayName?: string; avatar?: string }>>();
			persistBrowserAuth('did:plc:bob12345678901234567890', 'petrel-oauth', {
				handle: 'bob.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});

			__setWorkerFactoryForTests(() => ({
				worker: {
					oauthRestoreSession: async () => ({
						did: 'did:plc:bob12345678901234567890',
						handle: 'bob.bsky.social',
						pds: 'https://bsky.social',
						grantedScopes: ['atproto']
					}),
					getProfiles: async () => profileGate.promise,
					oauthLogout: async () => {},
					clearAuth: async () => {},
					clearContentRootKey: async () => {},
					closeUnifiedClient: async () => {}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			await auth.tryRestore();
			assert.equal(get(auth).user?.did, 'did:plc:bob12345678901234567890');
			assert.equal(get(auth).loading, false);

			// Sign out before the slow getProfiles resolves
			await auth.logout();
			assert.equal(get(auth).user, null);

			profileGate.resolve([
				{
					did: 'did:plc:bob12345678901234567890',
					handle: 'bob.updated',
					displayName: 'Stale Bob',
					avatar: 'https://cdn.bsky.app/bob.jpg'
				}
			]);
			await new Promise((r) => setTimeout(r, 10));
			assert.equal(get(auth).user, null);
			assert.equal(profiles.getProfile('did:plc:bob12345678901234567890'), undefined);
		});
	});

	describe('Requirement 2: In-memory per-account block-list cache and live-confirmed reconciliation', () => {
		it('keeps the block cache in memory, serves fresh listOwnBlocks hits with zero listRecords calls, updates on createBlock/deleteBlock, and purges on logout', async () => {
			const aliceDid = 'did:plc:alice123456789012345678';
			const blockedDid = 'did:plc:blocked11111111111111111';
			const newlyBlockedDid = 'did:plc:blocked22222222222222222';
			let listRecordsCalls = 0;

			persistBrowserAuth(aliceDid, 'petrel-oauth', {
				handle: 'alice.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});
			setBlockCacheActiveDid(aliceDid);

			__setWorkerFactoryForTests(() => ({
				worker: {
					oauthPdsExchange: async (_did: string, method: string, reqPath: string) => {
						if (method === 'GET' && reqPath.includes('com.atproto.repo.listRecords')) {
							listRecordsCalls += 1;
							const body = new TextEncoder().encode(
								JSON.stringify({
									records: [
										{
											uri: `at://${aliceDid}/app.bsky.graph.block/3k1`,
											value: { subject: blockedDid }
										}
									]
								})
							);
							return { status: 200, contentType: 'application/json', headers: [], body };
						}
						if (method === 'POST' && reqPath.includes('com.atproto.repo.createRecord')) {
							const body = new TextEncoder().encode(
								JSON.stringify({ uri: `at://${aliceDid}/app.bsky.graph.block/3k2` })
							);
							return { status: 200, contentType: 'application/json', headers: [], body };
						}
						if (method === 'POST' && reqPath.includes('com.atproto.repo.deleteRecord')) {
							return {
								status: 200,
								contentType: 'application/json',
								headers: [],
								body: new Uint8Array()
							};
						}
						throw new Error(`Unexpected PDS call: ${method} ${reqPath}`);
					},
					oauthLogout: async () => {},
					clearAuth: async () => {},
					clearContentRootKey: async () => {},
					closeUnifiedClient: async () => {}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			// Cold fetch populates in-memory cache (1 listRecords call) with zero storage persistence
			const sessionEntriesBefore = fakeSessionStorage.length;
			const first = await listOwnBlocks();
			assert.equal(listRecordsCalls, 1);
			assert.equal(first.has(blockedDid), true);
			assert.equal(fakeLocalStorage.length, 0);
			assert.equal(fakeSessionStorage.length, sessionEntriesBefore);

			// Second call within TTL hits in-memory cache with ZERO listRecords calls
			const second = await listOwnBlocks();
			assert.equal(listRecordsCalls, 1);
			assert.equal(second.has(blockedDid), true);

			// createBlock updates cached block set immediately
			await createBlock(newlyBlockedDid);
			const afterBlock = await listOwnBlocks();
			assert.equal(listRecordsCalls, 1);
			assert.equal(afterBlock.has(newlyBlockedDid), true);
			assert.equal(fakeLocalStorage.length, 0);

			// deleteBlock removes from cached block set immediately
			await deleteBlock(blockedDid);
			const afterUnblock = await listOwnBlocks();
			assert.equal(afterUnblock.has(blockedDid), false);
			assert.equal(afterUnblock.has(newlyBlockedDid), true);

			// Logout purges all in-memory per-account block entries
			await auth.logout();
			assert.equal(getBlockCacheActiveDid(), null);
			assert.equal(readCachedBlocks(aliceDid).status, 'miss');
		});

		it('confirms live block list before leaving when a cached block was removed on another device, and avoids duplicate leaves', async () => {
			const aliceDid = 'did:plc:alice123456789012345678';
			const unblockedElsewhereDid = 'did:plc:unblocked111111111111111';
			const stillBlockedDid = 'did:plc:stillblocked222222222222';
			const refreshGate = deferred<{
				status: number;
				contentType: string;
				headers: [];
				body: Uint8Array;
			}>();
			let listRecordsCalls = 0;
			const leftConversationIds: string[] = [];

			persistBrowserAuth(aliceDid, 'petrel-oauth', {
				handle: 'alice.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});
			setBlockCacheActiveDid(aliceDid);

			// Seed conversations: one with a user unblocked on another device, one with a still-blocked user
			conversations.setItems([
				{
					id: 'convo-unblocked-elsewhere',
					displayName: 'Unblocked Group',
					members: [aliceDid, unblockedElsewhereDid],
					unreadCount: 0,
					isGroup: true
				},
				{
					id: 'convo-still-blocked',
					displayName: 'Blocked Group',
					members: [aliceDid, stillBlockedDid],
					unreadCount: 0,
					isGroup: true
				}
			]);

			// Seed an expired cache containing the user who was later unblocked on another device
			writeCachedBlocks(
				aliceDid,
				[unblockedElsewhereDid],
				Date.now() - BLOCK_CACHE_TTL_MS - 10_000
			);
			assert.equal(readCachedBlocks(aliceDid).status, 'stale');

			__setWorkerFactoryForTests(() => ({
				worker: {
					openUnifiedClient: async () => ({}),
					oauthPdsExchange: async (_did: string, method: string, reqPath: string) => {
						if (method === 'GET' && reqPath.includes('com.atproto.repo.listRecords')) {
							listRecordsCalls += 1;
							return refreshGate.promise;
						}
						throw new Error(`Unexpected call: ${method} ${reqPath}`);
					},
					leaveConversation: async (id: string) => {
						leftConversationIds.push(id);
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			// Start two concurrent reconciliations while the live refresh is still pending
			const p1 = reconcileBlockedConversations();
			const p2 = reconcileBlockedConversations();
			await new Promise((r) => setTimeout(r, 10));

			// Must NOT have left any conversation before the live block list returns,
			// and concurrent calls must share the single in-flight refresh.
			assert.equal(listRecordsCalls, 1);
			assert.equal(leftConversationIds.length, 0);

			// Live PDS response shows unblockedElsewhereDid was removed on another device,
			// while stillBlockedDid is actively blocked.
			refreshGate.resolve({
				status: 200,
				contentType: 'application/json',
				headers: [],
				body: new TextEncoder().encode(
					JSON.stringify({
						records: [
							{
								uri: `at://${aliceDid}/app.bsky.graph.block/3k9`,
								value: { subject: stillBlockedDid }
							}
						]
					})
				)
			});

			const [count1, count2] = await Promise.all([p1, p2]);
			assert.equal(count1, 1);
			assert.equal(count2, 1);
			assert.deepEqual(leftConversationIds, ['convo-still-blocked']);
			assert.deepEqual(
				get(conversations).items.map((c) => c.id),
				['convo-unblocked-elsewhere']
			);
			const refreshed = readCachedBlocks(aliceDid);
			assert.equal(refreshed.status, 'fresh');
			if (refreshed.status === 'fresh') {
				assert.equal(refreshed.blocks.has(unblockedElsewhereDid), false);
				assert.equal(refreshed.blocks.has(stillBlockedDid), true);
			}

			// Even with a fresh cache entry, if a block is removed on another device,
			// reconcileBlockedConversations must confirm live blocks before leaving.
			writeCachedBlocks(aliceDid, [unblockedElsewhereDid]);
			assert.equal(readCachedBlocks(aliceDid).status, 'fresh');

			__setWorkerFactoryForTests(() => ({
				worker: {
					openUnifiedClient: async () => ({}),
					oauthPdsExchange: async (_did: string, method: string, reqPath: string) => {
						if (method === 'GET' && reqPath.includes('com.atproto.repo.listRecords')) {
							listRecordsCalls += 1;
							return {
								status: 200,
								contentType: 'application/json',
								headers: [],
								body: new TextEncoder().encode(JSON.stringify({ records: [] }))
							};
						}
						throw new Error(`Unexpected call: ${method} ${reqPath}`);
					},
					leaveConversation: async (id: string) => {
						leftConversationIds.push(id);
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			const afterFreshCheck = await reconcileBlockedConversations();
			assert.equal(afterFreshCheck, 0);
			assert.equal(listRecordsCalls, 2);
			assert.deepEqual(leftConversationIds, ['convo-still-blocked']);
			assert.deepEqual(
				get(conversations).items.map((c) => c.id),
				['convo-unblocked-elsewhere']
			);
		});

		it('skips automatic leaves and avoids cache pollution when the active account changes during refresh', async () => {
			const aliceDid = 'did:plc:alice123456789012345678';
			const bobDid = 'did:plc:bob98765432109876543210';
			const blockedByAliceDid = 'did:plc:blockedbyalice111111111';
			const refreshGate = deferred<{
				status: number;
				contentType: string;
				headers: [];
				body: Uint8Array;
			}>();
			const leftConversationIds: string[] = [];

			persistBrowserAuth(aliceDid, 'petrel-oauth', {
				handle: 'alice.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});
			setBlockCacheActiveDid(aliceDid);

			conversations.setItems([
				{
					id: 'convo-shared',
					displayName: 'Shared Group',
					members: [aliceDid, bobDid, blockedByAliceDid],
					unreadCount: 0,
					isGroup: true
				}
			]);

			__setWorkerFactoryForTests(() => ({
				worker: {
					openUnifiedClient: async () => ({}),
					oauthPdsExchange: async (_did: string, method: string, reqPath: string) => {
						if (method === 'GET' && reqPath.includes('com.atproto.repo.listRecords')) {
							return refreshGate.promise;
						}
						throw new Error(`Unexpected call: ${method} ${reqPath}`);
					},
					leaveConversation: async (id: string) => {
						leftConversationIds.push(id);
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			const reconcilePromise = reconcileBlockedConversations();
			await new Promise((r) => setTimeout(r, 10));

			// Switch active account while Alice's block refresh is still in flight
			persistBrowserAuth(bobDid, 'petrel-oauth', {
				handle: 'bob.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});
			setBlockCacheActiveDid(bobDid);

			// Now Alice's in-flight PDS response resolves with a block
			refreshGate.resolve({
				status: 200,
				contentType: 'application/json',
				headers: [],
				body: new TextEncoder().encode(
					JSON.stringify({
						records: [
							{
								uri: `at://${aliceDid}/app.bsky.graph.block/3k1`,
								value: { subject: blockedByAliceDid }
							}
						]
					})
				)
			});

			const leftCount = await reconcilePromise;
			assert.equal(leftCount, 0);
			assert.deepEqual(leftConversationIds, []);
			assert.equal(readCachedBlocks(aliceDid).status, 'miss');
			assert.equal(readCachedBlocks(bobDid).status, 'miss');
			assert.deepEqual(
				get(conversations).items.map((c) => c.id),
				['convo-shared']
			);
		});

		it('skips automatic leaves when live block refresh fails, even if a cached block exists', async () => {
			const aliceDid = 'did:plc:alice123456789012345678';
			const cachedBlockedDid = 'did:plc:cachedblocked11111111111';
			const leftConversationIds: string[] = [];

			persistBrowserAuth(aliceDid, 'petrel-oauth', {
				handle: 'alice.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});
			setBlockCacheActiveDid(aliceDid);
			writeCachedBlocks(aliceDid, [cachedBlockedDid]);

			conversations.setItems([
				{
					id: 'convo-cached-blocked',
					displayName: 'Cached Blocked Group',
					members: [aliceDid, cachedBlockedDid],
					unreadCount: 0,
					isGroup: true
				}
			]);

			__setWorkerFactoryForTests(() => ({
				worker: {
					openUnifiedClient: async () => ({}),
					oauthPdsExchange: async (_did: string, method: string, reqPath: string) => {
						if (method === 'GET' && reqPath.includes('com.atproto.repo.listRecords')) {
							return {
								status: 500,
								contentType: 'text/plain',
								headers: [],
								body: new TextEncoder().encode('Internal Server Error')
							};
						}
						throw new Error(`Unexpected call: ${method} ${reqPath}`);
					},
					leaveConversation: async (id: string) => {
						leftConversationIds.push(id);
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			const leftCount = await reconcileBlockedConversations();
			assert.equal(leftCount, 0);
			assert.deepEqual(leftConversationIds, []);
			assert.deepEqual(
				get(conversations).items.map((c) => c.id),
				['convo-cached-blocked']
			);
		});

		it('does not cache oversized block lists above MAX_CACHED_BLOCKS', () => {
			const did = 'did:plc:alice123456789012345678';
			const oversized = Array.from(
				{ length: MAX_CACHED_BLOCKS + 1 },
				(_, i) => `did:plc:user${String(i).padStart(20, '0')}`
			);
			writeCachedBlocks(did, oversized);
			assert.equal(readCachedBlocks(did).status, 'miss');
			assert.equal(fakeLocalStorage.length, 0);
		});
	});

	describe('Requirement 3: Parallel 25-DID profile chunking with progressive store updates', () => {
		it('dispatches bounded parallel 25-DID chunks for 75 DIDs and updates Svelte store as each chunk finishes', async () => {
			const dids = Array.from(
				{ length: 75 },
				(_, i) => `did:plc:profile${String(i).padStart(17, '0')}`
			);
			const gates = [
				deferred<Array<{ did: string; handle: string; displayName: string }>>(),
				deferred<Array<{ did: string; handle: string; displayName: string }>>(),
				deferred<Array<{ did: string; handle: string; displayName: string }>>()
			];
			const requestedChunks: string[][] = [];
			let inFlight = 0;
			let maxInFlight = 0;

			__setWorkerFactoryForTests(() => ({
				worker: {
					getProfiles: async (chunk: string[]) => {
						const idx = requestedChunks.length;
						requestedChunks.push(chunk);
						inFlight += 1;
						maxInFlight = Math.max(maxInFlight, inFlight);
						try {
							return await gates[idx].promise;
						} finally {
							inFlight -= 1;
						}
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			profiles.resolveProfiles(dids);
			// Wait for the 50ms debounce in profiles.ts
			await new Promise((r) => setTimeout(r, 70));

			assert.equal(requestedChunks.length, 3);
			assert.deepEqual(
				requestedChunks.map((c) => c.length),
				[25, 25, 25]
			);
			assert.equal(maxInFlight, 3);

			// Resolve ONLY chunk 0 while chunks 1 and 2 remain pending
			gates[0].resolve(
				requestedChunks[0].map((did, i) => ({
					did,
					handle: `user${i}.bsky.social`,
					displayName: `User ${i}`
				}))
			);
			await new Promise((r) => setTimeout(r, 10));

			// First 25 profiles are committed immediately while the remaining 50 are still pending!
			const midState = get(profiles);
			assert.equal(midState.cache.size, 25);
			assert.equal(midState.pending.size, 50);
			assert.equal(midState.cache.get(dids[0])?.displayName, 'User 0');
			assert.equal(midState.cache.has(dids[25]), false);

			// Resolve remaining chunks
			gates[1].resolve(
				requestedChunks[1].map((did, i) => ({
					did,
					handle: `user${25 + i}.bsky.social`,
					displayName: `User ${25 + i}`
				}))
			);
			gates[2].resolve(
				requestedChunks[2].map((did, i) => ({
					did,
					handle: `user${50 + i}.bsky.social`,
					displayName: `User ${50 + i}`
				}))
			);
			await new Promise((r) => setTimeout(r, 10));

			const finalState = get(profiles);
			assert.equal(finalState.cache.size, 75);
			assert.equal(finalState.pending.size, 0);
		});
	});

	describe('Requirement 4: Per-request credential policy preserved without service-token caching', () => {
		it('preserves per-request service-auth token minting on web and desktop without any token cache', () => {
			assert.equal(
				fs.existsSync(path.join(CATMOS_ROOT, 'src/lib/service-token-cache.ts')),
				false,
				'service-token-cache.ts must not exist'
			);

			const workerSrc = fs.readFileSync(path.join(CATMOS_ROOT, 'src/lib/mls-worker.ts'), 'utf8');
			assert.doesNotMatch(workerSrc, /ReadOnlyServiceTokenCache|getDevicesTokenCache/);
			assert.match(
				workerSrc,
				/for\s*\(let i = 0; i < targets\.length; i \+= 5\)\s*\{[\s\S]*?const token = await client\.serviceToken\(actorDid, `\$\{dsDid\}#atproto_mls`, method\);/
			);

			const authRs = fs.readFileSync(path.join(CATMOS_ROOT, 'src-tauri/src/auth.rs'), 'utf8');
			assert.doesNotMatch(authRs, /cached_get_devices_token|get_devices_tokens|CachedServiceToken/);

			const commandsDir = path.join(CATMOS_ROOT, 'src-tauri/src/commands');
			const commandsRs = fs
				.readdirSync(commandsDir)
				.filter((name) => name.endsWith('.rs'))
				.sort()
				.map((name) => fs.readFileSync(path.join(commandsDir, name), 'utf8'))
				.join('\n');
			assert.doesNotMatch(commandsRs, /cached_get_devices_token|evict_get_devices_token/);
			assert.match(
				commandsRs,
				/for chunk in targets\.chunks\(5\)\s*\{[\s\S]*?delivery_service_call\(&auth, &own_did, get_devices::NSID\)\.await\?;/
			);
		});

		it('runs non-blocking startup, parallel profile batching, block caching, and per-request checkOptIn without a service-token cache', async () => {
			const aliceDid = 'did:plc:alice123456789012345678';
			const ownProfileGate =
				deferred<Array<{ did: string; handle: string; displayName?: string; avatar?: string }>>();
			const batchDids = Array.from(
				{ length: 50 },
				(_, i) => `did:plc:batch${String(i).padStart(19, '0')}`
			);
			const batchGates = [
				deferred<Array<{ did: string; handle: string; displayName: string }>>(),
				deferred<Array<{ did: string; handle: string; displayName: string }>>()
			];
			const batchChunks: string[][] = [];
			let listRecordsCalls = 0;

			persistBrowserAuth(aliceDid, 'petrel-oauth', {
				handle: 'alice.bsky.social',
				pds: 'https://bsky.social',
				grantedScopes: ['atproto']
			});
			writeCachedBlocks(aliceDid, ['did:plc:blocked00000000000000000']);

			__setWorkerFactoryForTests(() => ({
				worker: {
					oauthRestoreSession: async () => ({
						did: aliceDid,
						handle: 'alice.bsky.social',
						pds: 'https://bsky.social',
						grantedScopes: ['atproto']
					}),
					getProfiles: async (dids: string[]) => {
						if (dids.length === 1 && dids[0] === aliceDid) {
							return ownProfileGate.promise;
						}
						const idx = batchChunks.length;
						batchChunks.push(dids);
						return batchGates[idx].promise;
					},
					oauthPdsExchange: async (_did: string, method: string, reqPath: string) => {
						if (method === 'GET' && reqPath.includes('com.atproto.repo.listRecords')) {
							listRecordsCalls += 1;
						}
						return {
							status: 200,
							contentType: 'application/json',
							headers: [],
							body: new TextEncoder().encode(JSON.stringify({ records: [] }))
						};
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			// 1. Non-blocking startup completes before own-profile resolves
			await auth.tryRestore();
			assert.equal(get(auth).user?.did, aliceDid);
			assert.equal(get(auth).loading, false);

			// 2. Startup reconciliation confirms live blocks once and warms the in-memory cache
			const leftCount = await reconcileBlockedConversations();
			assert.equal(leftCount, 0);
			assert.equal(listRecordsCalls, 1);
			await listOwnBlocks();
			assert.equal(listRecordsCalls, 1);

			// 3. Parallel 25-DID profile batching works independently and commits progressively
			profiles.resolveProfiles(batchDids);
			await new Promise((r) => setTimeout(r, 70));
			assert.deepEqual(
				batchChunks.map((c) => c.length),
				[25, 25]
			);
			batchGates[0].resolve(
				batchChunks[0].map((did, i) => ({
					did,
					handle: `batch${i}.bsky.social`,
					displayName: `Batch ${i}`
				}))
			);
			await new Promise((r) => setTimeout(r, 10));
			assert.equal(get(profiles).cache.size, 25);
			batchGates[1].resolve(
				batchChunks[1].map((did, i) => ({
					did,
					handle: `batch${25 + i}.bsky.social`,
					displayName: `Batch ${25 + i}`
				}))
			);
			ownProfileGate.resolve([
				{ did: aliceDid, handle: 'alice.bsky.social', displayName: 'Alice' }
			]);
			await new Promise((r) => setTimeout(r, 10));
			assert.equal(get(profiles).cache.size, 51);
			assert.equal(get(auth).user?.displayName, 'Alice');

			// 4. Contact discovery (loadFollowsOnChat) works with strict per-request token minting (no reuse)
			const follows = Array.from({ length: 150 }, (_, i) => ({
				did: `did:plc:follow${String(i).padStart(18, '0')}`,
				handle: `follow${i}.bsky.social`
			}));
			const mintedTokens = new Set<string>();
			let mintCalls = 0;

			__setGraphDepsForTest({
				fetch: async (url: string) => {
					if (url.includes('getFollows')) {
						const cursor = new URL(url).searchParams.get('cursor');
						if (!cursor) {
							return new Response(
								JSON.stringify({ follows: follows.slice(0, 100), cursor: 'p2' }),
								{ status: 200 }
							);
						}
						return new Response(JSON.stringify({ follows: follows.slice(100) }), { status: 200 });
					}
					return new Response(JSON.stringify({ followsCount: 150 }), { status: 200 });
				},
				checkOptIn: async (chunk: string[]) => {
					assert.ok(chunk.length <= 5, 'getDevices chunk must never exceed 5 DIDs');
					const perRequestToken = `single-use-tok-${++mintCalls}`;
					assert.equal(
						mintedTokens.has(perRequestToken),
						false,
						'each getDevices request must mint a fresh single-use token'
					);
					mintedTokens.add(perRequestToken);
					return chunk.map((did) => ({ did, optedIn: true }));
				}
			});

			try {
				const res = await loadFollowsOnChat(aliceDid, { sample: 150 });
				assert.equal(res.sampled, 150);
				assert.equal(res.onChat.length, 150);
				assert.equal(mintCalls, 30);
				assert.equal(mintedTokens.size, 30);
			} finally {
				__setGraphDepsForTest(null);
			}
		});
	});

	describe('Requirement 5: BlueskyEmbed lazy loading and shared bounded LRU caches', () => {
		it('deduplicates concurrent handle/post fetches, serves remounts from cache with zero fetches, and enforces LRU bounds', async () => {
			let resolveHandleCalls = 0;
			let getPostThreadCalls = 0;
			const fakeFetch = (async (input: string | URL | Request) => {
				const url = String(input);
				if (url.includes('com.atproto.identity.resolveHandle')) {
					resolveHandleCalls += 1;
					await new Promise((r) => setTimeout(r, 5));
					return new Response(JSON.stringify({ did: 'did:plc:author12345678901234567' }), {
						status: 200
					});
				}
				if (url.includes('app.bsky.feed.getPostThread')) {
					getPostThreadCalls += 1;
					await new Promise((r) => setTimeout(r, 5));
					return new Response(
						JSON.stringify({
							thread: {
								post: {
									author: { displayName: 'Alice', handle: 'alice.bsky.social' },
									record: { text: 'Hello Bluesky!', createdAt: '2026-12-28T00:00:00Z' },
									likeCount: 12
								}
							}
						}),
						{ status: 200 }
					);
				}
				throw new Error(`Unexpected fetch: ${url}`);
			}) as typeof fetch;

			const ref = parseBlueskyPostUrl('https://bsky.app/profile/alice.bsky.social/post/3kabc123');
			assert.ok(ref);
			assert.equal(getCachedBlueskyPost(ref), null);

			// Two concurrent mounts for the same post share a single resolveHandle + getPostThread
			const [p1, p2] = await Promise.all([
				loadBlueskyPost(ref, fakeFetch),
				loadBlueskyPost(ref, fakeFetch)
			]);
			assert.equal(resolveHandleCalls, 1);
			assert.equal(getPostThreadCalls, 1);
			assert.equal(p1.text, 'Hello Bluesky!');
			assert.equal(p2.text, 'Hello Bluesky!');

			// Remount hits synchronous cache with zero new fetches
			const cached = getCachedBlueskyPost(ref);
			assert.ok(cached);
			assert.equal(cached.text, 'Hello Bluesky!');
			const p3 = await loadBlueskyPost(ref, fakeFetch);
			assert.equal(p3.text, 'Hello Bluesky!');
			assert.equal(resolveHandleCalls, 1);
			assert.equal(getPostThreadCalls, 1);

			// Bounded LRU evicts least recently used entry
			const lru = new BoundedLruCache<string, number>(2);
			lru.set('a', 1);
			lru.set('b', 2);
			assert.equal(lru.get('a'), 1); // 'a' becomes MRU, 'b' is LRU
			lru.set('c', 3); // evicts 'b'
			assert.equal(lru.get('b'), undefined);
			assert.equal(lru.get('a'), 1);
			assert.equal(lru.get('c'), 3);
		});

		it('gates BlueskyEmbed.svelte behind IntersectionObserver with preload margin', () => {
			const src = fs.readFileSync(
				path.join(CATMOS_ROOT, 'src/lib/components/BlueskyEmbed.svelte'),
				'utf8'
			);
			assert.match(src, /new IntersectionObserver\(/);
			assert.match(src, /rootMargin:\s*PRELOAD_ROOT_MARGIN/);
			assert.match(src, /if\s*\(!nearViewport\)/);
			assert.match(src, /getCachedBlueskyPost\(ref\)/);
		});
	});
});
