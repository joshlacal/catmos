import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import type { Remote } from 'comlink';

import {
	extractMessageDetails,
	MAX_IMAGE_ATTACHMENT_BYTES,
	MAX_WAVEFORM_READ_SAMPLES,
	MAX_WAVEFORM_SEND_SAMPLES,
	normalizeLinkEmbed,
	normalizeWaveform,
	sanitizeRasterImageMime
} from '../src/lib/message-embed.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { resolveWasmPkgEntry } from '../scripts/wasm-package.ts';
import { drafts } from '../src/lib/stores/drafts.ts';
import {
	OAUTH_DPOP_KEYS_STORE,
	OAUTH_IDB_NAME,
	OAUTH_SECRETS_STORE,
	purgeBrowserOAuthIdb,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';
import {
	__setWorkerFactoryForTests,
	getImageAttachment,
	logout,
	MAX_CONCURRENT_ATTACHMENT_FETCHES,
	persistBrowserAuth,
	purgeAccountOpfsDatabase,
	tryRestoreSession
} from '../src/lib/wasm.ts';
import { until } from './helpers/async.ts';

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

function createFakeIndexedDb() {
	const dbs = new Map<string, Map<string, Map<string, unknown>>>();
	const deletedDbs: string[] = [];

	const ensureDb = (name: string) => {
		let stores = dbs.get(name);
		if (!stores) {
			stores = new Map();
			dbs.set(name, stores);
		}
		return stores;
	};

	const fakeIdb = {
		open(name: string, _version?: number) {
			const req: Record<string, unknown> = {};
			queueMicrotask(() => {
				const stores = ensureDb(name);
				const db = {
					objectStoreNames: {
						contains: (storeName: string) => stores.has(storeName)
					},
					createObjectStore(storeName: string) {
						const map = new Map<string, unknown>();
						stores.set(storeName, map);
						return {};
					},
					transaction(storeNames: string | string[], _mode?: string) {
						const names = Array.isArray(storeNames) ? storeNames : [storeNames];
						const tx: Record<string, unknown> = {
							error: null,
							objectStore(storeName: string) {
								const map = stores.get(storeName) ?? new Map<string, unknown>();
								stores.set(storeName, map);
								return {
									get(key: string) {
										const r: Record<string, unknown> = {};
										queueMicrotask(() => {
											r.result = map.get(key);
											(r.onsuccess as (() => void) | undefined)?.();
										});
										return r;
									},
									put(val: unknown, key: string) {
										map.set(key, val);
										const r: Record<string, unknown> = {};
										queueMicrotask(() => (r.onsuccess as (() => void) | undefined)?.());
										return r;
									},
									delete(key: string) {
										map.delete(key);
										const r: Record<string, unknown> = {};
										queueMicrotask(() => (r.onsuccess as (() => void) | undefined)?.());
										return r;
									},
									clear() {
										map.clear();
										const r: Record<string, unknown> = {};
										queueMicrotask(() => (r.onsuccess as (() => void) | undefined)?.());
										return r;
									}
								};
							}
						};
						queueMicrotask(() => {
							queueMicrotask(() => {
								(tx.oncomplete as (() => void) | undefined)?.();
							});
						});
						return tx;
					},
					close() {}
				};
				req.result = db;
				(req.onupgradeneeded as (() => void) | undefined)?.();
				(req.onsuccess as (() => void) | undefined)?.();
			});
			return req;
		},
		deleteDatabase(name: string) {
			deletedDbs.push(name);
			dbs.delete(name);
			const req: Record<string, unknown> = {};
			queueMicrotask(() => {
				(req.onsuccess as (() => void) | undefined)?.();
			});
			return req;
		}
	};

	return { fakeIdb, dbs, deletedDbs, ensureDb };
}

describe('Defense Factory hardening regressions (catmos 11/11 + cross-repo callers)', () => {
	let fakeLocal: MemoryStorage;
	let fakeSession: MemoryStorage;

	beforeEach(() => {
		fakeLocal = new MemoryStorage();
		fakeSession = new MemoryStorage();
		Object.defineProperty(globalThis, 'localStorage', {
			value: fakeLocal,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: fakeSession,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'window', {
			value: {
				localStorage: fakeLocal,
				sessionStorage: fakeSession,
				location: { origin: 'https://catmos.catbird.blue' }
			},
			configurable: true,
			writable: true
		});
		Reflect.deleteProperty(globalThis, 'indexedDB');
		resetKeyStoreMemoryFallbackForTests();
		__setWorkerFactoryForTests(null);
		drafts.reset();
	});

	it('acf_0da40eb6 & acf_312b0d9f: fails closed on missing sibling WASM in prod, verifies deploy-web.sh, and untracks artifacts/', () => {
		assert.throws(
			() =>
				resolveWasmPkgEntry({
					strict: true,
					siblingJsExists: false,
					siblingWasmExists: false,
					standaloneJsExists: true
				}),
			/Refusing fallback to unqualified standalone WASM package/
		);
		assert.throws(
			() =>
				resolveWasmPkgEntry({
					strict: true,
					siblingJsExists: true,
					siblingWasmExists: false,
					standaloneJsExists: true
				}),
			/Refusing fallback to unqualified standalone WASM package/
		);

		const deployScript = fs.readFileSync(path.join(CATMOS_ROOT, 'deploy-web.sh'), 'utf8');
		const verifyMatches = deployScript.match(/verify-qualified-inputs\.py/g) ?? [];
		assert.ok(
			verifyMatches.length >= 2,
			'deploy-web.sh must run verify-qualified-inputs.py before and after WASM build'
		);
		assert.ok(deployScript.includes('CATMOS_PRODUCTION_BUILD=1'));
		assert.ok(deployScript.includes('deploy-provenance.json'));
		assert.ok(deployScript.includes('catbird-mls-web=${MLS_WEB_REV} wasm_sha256=${WASM_SHA256}'));

		const gitignore = fs.readFileSync(path.join(CATMOS_ROOT, '.gitignore'), 'utf8');
		assert.ok(gitignore.includes('/artifacts/'));
		assert.ok(gitignore.includes('*.log'));
		assert.equal(
			fs.existsSync(
				path.join(
					CATMOS_ROOT,
					'artifacts/team/android-diag/android/logs/physical-motog-1776590331.log'
				)
			),
			false
		);
	});

	it('acf_fdda08de: link embed normalizer ignores spoofed wire domain and rejects userinfo/non-http URLs', () => {
		const spoofed = normalizeLinkEmbed({
			url: 'https://evil-phish.example/login?next=catbird',
			domain: 'catbird.blue',
			title: 'Security Alert'
		});
		assert.ok(spoofed);
		assert.equal(spoofed.domain, 'evil-phish.example');
		assert.equal(spoofed.url, 'https://evil-phish.example/login?next=catbird');

		assert.equal(
			normalizeLinkEmbed({ url: 'https://catbird.blue@evil-phish.example/', domain: 'catbird.blue' }),
			null
		);
		assert.equal(normalizeLinkEmbed({ url: 'javascript:alert(1)', domain: 'catbird.blue' }), null);
		assert.equal(normalizeLinkEmbed({ url: 'not a valid url', domain: 'catbird.blue' }), null);
	});

	it('acf_c363d81f: waveform normalizer caps 100k-sample arrays to <= 128 on read and <= 256 on send', () => {
		const huge = Array.from({ length: 100_000 }, (_, i) =>
			i % 5 === 0 ? Number.NaN : (i % 100) / 50 - 0.25
		);
		const details = extractMessageDetails(
			JSON.stringify({
				version: 1,
				messageType: 'text',
				embed: {
					type: 'audio',
					data: {
						blob_id: 'at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/r1|did:plc:alice|bafy1',
						key: 'AQID',
						iv: 'BAUG',
						sha256: 'aa'.repeat(32),
						duration_ms: 4000,
						waveform: huge
					}
				}
			})
		);
		assert.ok(details.audio);
		assert.equal(details.audio.waveform.length, MAX_WAVEFORM_READ_SAMPLES);
		assert.ok(details.audio.waveform.every((n) => Number.isFinite(n) && n >= 0 && n <= 1));

		const sendCapped = normalizeWaveform(huge, MAX_WAVEFORM_SEND_SAMPLES);
		assert.equal(sendCapped.length, MAX_WAVEFORM_SEND_SAMPLES);
	});

	it('acf_cc8a4d01: desktop Tauri drafts encrypt at rest under WebCrypto and purge on account sign-out/delete', async () => {
		Object.defineProperty(globalThis, 'window', {
			value: {
				__TAURI_INTERNALS__: {},
				localStorage: fakeLocal,
				sessionStorage: fakeSession,
				location: { origin: 'https://catmos.catbird.blue' }
			},
			configurable: true,
			writable: true
		});

		const did = 'did:plc:alicedrafttest0001';
		const storageKey = `catmos-drafts:${did}`;
		drafts.setActiveDid(`${did}#dev-1`);
		drafts.setDraft('convo-secret-id-99', 'Top secret unsent message');
		await drafts.flushPendingForTests();

		const storedRaw = fakeLocal.getItem(storageKey);
		assert.ok(storedRaw, 'encrypted draft envelope should be written to Tauri localStorage');
		assert.ok(!storedRaw.includes('Top secret unsent message'), 'draft text must not be cleartext');
		assert.ok(!storedRaw.includes('convo-secret-id-99'), 'convoId must not be cleartext');
		const parsedEnvelope = JSON.parse(storedRaw) as { v: number; iv: string; ct: string };
		assert.equal(parsedEnvelope.v, 1);

		// Simulate app restart (clear in-memory cache while preserving encrypted localStorage + key)
		drafts.setActiveDid(null);
		drafts.reset();
		drafts.setActiveDid(did);
		await drafts.flushPendingForTests();
		assert.equal(drafts.getDraft('convo-secret-id-99'), 'Top secret unsent message');

		// Purge on logout/delete removes persistent entry and blocks post-logout writes
		drafts.purgeAccount(did);
		assert.equal(fakeLocal.getItem(storageKey), null);
		assert.equal(drafts.getDraft('convo-secret-id-99'), '');
		drafts.setDraft('convo-secret-id-99', 'Late unmount write');
		await drafts.flushPendingForTests();
		assert.equal(fakeLocal.getItem(storageKey), null);
		assert.equal(fakeLocal.getItem('catmos-drafts'), null);
	});

	it('acf_3fc0c29d: image attachment loader caps concurrency to 4, aborts queued waiters, enforces size limits, and returns raster Blob URLs', async () => {
		assert.equal(sanitizeRasterImageMime('image/svg+xml'), 'image/jpeg');
		assert.equal(sanitizeRasterImageMime('image/png'), 'image/png');

		let active = 0;
		let peakActive = 0;
		let networkCalls = 0;
		const resolvers: Array<() => void> = [];

		__setWorkerFactoryForTests(() => ({
			worker: {
				fetchAndDecryptBlob: async () => {
					networkCalls += 1;
					active += 1;
					peakActive = Math.max(peakActive, active);
					await new Promise<void>((resolve) => resolvers.push(resolve));
					active -= 1;
					return new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
				}
			} as unknown as Remote<WorkerApi>
		}));

		const makeImg = (idx: number, size = 4, contentType = 'image/svg+xml') => ({
			blobId: `at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/r1|did:plc:alice|bafy${idx}`,
			keyB64: 'AQID',
			ivB64: 'BAUG',
			sha256: 'aa'.repeat(32),
			contentType,
			size,
			width: 100,
			height: 100
		});

		// Oversized declared size rejects before touching worker
		await assert.rejects(
			() => getImageAttachment(makeImg(999, MAX_IMAGE_ATTACHMENT_BYTES + 1024)),
			/exceeds maximum allowed size/
		);
		assert.equal(networkCalls, 0);

		// Launch 8 concurrent image loads and abort #7 & #8 while queued
		const abort7 = new AbortController();
		const abort8 = new AbortController();
		const tasks = Array.from({ length: 6 }, (_, i) => getImageAttachment(makeImg(i)));
		const task7 = getImageAttachment(makeImg(7), abort7.signal);
		const task8 = getImageAttachment(makeImg(8), abort8.signal);

		await until(
			() =>
				networkCalls === MAX_CONCURRENT_ATTACHMENT_FETCHES &&
				resolvers.length === MAX_CONCURRENT_ATTACHMENT_FETCHES,
			'initial attachment fetches to reach concurrency limit'
		);
		assert.equal(peakActive, MAX_CONCURRENT_ATTACHMENT_FETCHES);
		assert.equal(networkCalls, 4);

		abort7.abort();
		abort8.abort();
		await assert.rejects(task7);
		await assert.rejects(task8);

		let released = 0;
		while (released < tasks.length) {
			await until(() => resolvers.length > 0, `attachment resolver #${released + 1}`);
			resolvers.shift()!();
			released += 1;
		}

		const urls = await Promise.all(tasks);
		assert.equal(peakActive, MAX_CONCURRENT_ATTACHMENT_FETCHES);
		assert.equal(networkCalls, 6, 'aborted queued images must never start network downloads');
		for (const url of urls) {
			assert.ok(url.startsWith('blob:'), `expected blob: URL, got ${url}`);
			URL.revokeObjectURL(url);
		}
	});

	it('acf_385072e2, acf_0664d674 & acf_f2dac9ee: timed-out retirement still runs oauthLogout, purges catmos-oauth-v1 + legacy credentials IDB, and surfaces OPFS erasure failures', async () => {
		const { fakeIdb, dbs, deletedDbs, ensureDb } = createFakeIndexedDb();
		Object.defineProperty(globalThis, 'indexedDB', {
			value: fakeIdb,
			configurable: true,
			writable: true
		});

		const oauthStores = ensureDb(OAUTH_IDB_NAME);
		oauthStores.set(OAUTH_SECRETS_STORE, new Map([['catmos-web\0current_did', new Uint8Array([1, 2, 3])]]));
		oauthStores.set(OAUTH_DPOP_KEYS_STORE, new Map([['dpop-1', { x: 'a', y: 'b' }]]));
		ensureDb('catbird-mls-credentials').set('creds', new Map([['legacy', 'secret']]));

		const did = 'did:plc:hungretireuser001';
		persistBrowserAuth(did, 'petrel-oauth');

		let oauthLogoutCalled = 0;
		let workerTerminated = false;

		__setWorkerFactoryForTests(() => ({
			worker: {
				stopBackgroundTasks: async () => {},
				retireCurrentDevice: () => new Promise<boolean>(() => {}), // hangs forever
				oauthLogout: async () => {
					oauthLogoutCalled += 1;
					// Even if worker oauthLogout also hangs or fails, main-thread finally purges IDB!
					await new Promise<void>(() => {});
				},
				oauthRestoreSession: async () => {
					const currentStores = dbs.get(OAUTH_IDB_NAME);
					const secrets = currentStores?.get(OAUTH_SECRETS_STORE);
					if (secrets && secrets.size > 0) {
						return { did, handle: 'alice.test', pds: 'https://pds.test', grantedScopes: [] };
					}
					return null;
				}
			} as unknown as Remote<WorkerApi>,
			rawWorker: {
				terminate() {
					workerTerminated = true;
				}
			}
		}));

		await logout({ retireTimeoutMs: 40 });
		assert.equal(oauthLogoutCalled, 1, 'oauthLogout must still be invoked when retireCurrentDevice times out');
		assert.equal(workerTerminated, true);
		assert.ok(deletedDbs.includes(OAUTH_IDB_NAME));
		assert.ok(deletedDbs.includes('catbird-mls-credentials'));

		// Fresh worker cannot restore session because `catmos-oauth-v1` was purged on main thread
		const restored = await tryRestoreSession();
		assert.equal(restored, null);

		// Verify `purgeAccountOpfsDatabase` surfaces real non-NotFoundError failures
		await assert.rejects(
			() =>
				purgeAccountOpfsDatabase('aa'.repeat(32), did, async () => ({
					async getDirectoryHandle() {
						throw new Error('NotFoundError');
					},
					async removeEntry() {
						throw new Error('NoModificationAllowedError: file locked');
					}
				})),
			/LocalErasureIncomplete/
		);
	});

	it('acf_2c1db7a4, acf_6f82c856 & acf_5ce94929: worker bounds live WebSocket queue, bypasses hung clientLifecycle on oauthLogout, and derives caller admin role on removeParticipants', async (t) => {
		const { fakeIdb, ensureDb } = createFakeIndexedDb();
		Object.defineProperty(globalThis, 'indexedDB', {
			value: fakeIdb,
			configurable: true,
			writable: true
		});
		const oauthStores = ensureDb(OAUTH_IDB_NAME);
		oauthStores.set(OAUTH_SECRETS_STORE, new Map([['catmos-web\0session', new Uint8Array([9])]]));
		oauthStores.set(OAUTH_DPOP_KEYS_STORE, new Map([['k1', {}]]));

		const sockets: FakeWebSocket[] = [];

		class FakeWebSocket {
			url: string;
			closedCode?: number;
			onmessage?: (ev: { data: unknown }) => void;
			constructor(url: string) {
				this.url = url;
				sockets.push(this);
			}
			close(code = 1000) {
				this.closedCode = code;
			}
		}
		Object.defineProperty(globalThis, 'WebSocket', {
			value: FakeWebSocket,
			configurable: true,
			writable: true
		});

		let releaseFirstIngest!: () => void;
		let ingestCalls = 0;
		let syncCalls = 0;
		let authLogoutCalls = 0;
		let hangRestore = false;
		let restoreStarted = false;
		const removeCalls: Array<{ isAdmin: boolean; convoId: string; targetDid: string }> = [];
		let metadataJson = JSON.stringify({
			roster: {
				'did:plc:caller': { status: 'active', role: 'member' },
				'did:plc:boss': { status: 'active', role: 'admin' }
			}
		});

		let workerApi!: WorkerApi;
		const mockClient = {
			accountDid: () => 'did:plc:caller',
			accountDidHash: () => '11'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listMessages: () => [],
			listConversations: () => [],
			getGroupMetadata: () => ({ metadata_json: metadataJson }),
			listMembers: () => [{ did: 'did:plc:caller', role: 'member' }],
			removeGroupMember: async (isAdmin: boolean, convoId: string, targetDid: string) => {
				removeCalls.push({ isAdmin, convoId, targetDid });
			},
			prepareSubscriptionTicket: async () => ({
				endpoint: 'wss://chat.catbird.blue/xrpc/blue.catbird.chat.subscribeEvents',
				ticket: 'ticket-1'
			}),
			ingestLiveEvent: async () => {
				ingestCalls += 1;
				if (ingestCalls === 1) {
					await new Promise<void>((r) => {
						releaseFirstIngest = r;
					});
				}
				return { applied: 0, conversationId: 'room-1' };
			},
			syncConversation: async () => {
				syncCalls += 1;
				return 0;
			},
			sync: async () => {
				syncCalls += 1;
				return 0;
			}
		};

		const mockAuthClient = {
			restoreSession: async () => {
				if (hangRestore) {
					restoreStarted = true;
					await new Promise<void>(() => {});
				}
				return {
					did: 'did:plc:caller',
					handle: 'caller.test',
					pds: 'https://pds.test',
					grantedScopes: []
				};
			},
			logout: async () => {
				authLogoutCalls += 1;
			},
			free: () => {}
		};

		Object.assign(globalThis, {
			catmosDfWorkerTest: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient,
				authClient: mockAuthClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosDfWorkerTest.capture;',
			'catbird-mls-web': `
				export default async function init() {}
				export const WasmMlsClient = { openAsync: async () => globalThis.catmosDfWorkerTest.client };
				export class WasmAuthClient {
					constructor() { return globalThis.catmosDfWorkerTest.authClient; }
				}
			`
		};
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				const source = modules[specifier];
				return source
					? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
					: nextResolve(specifier, context);
			}
		});
		t.after(() => {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosDfWorkerTest');
			Reflect.deleteProperty(globalThis, 'WebSocket');
		});

		await import(`../src/lib/mls-worker.ts?df=${Date.now()}`);
		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:caller',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: '22'.repeat(32),
			authToken: 'legacy-token'
		});

		// 1. acf_5ce94929: member role passes `isAdmin = false`; admin role passes `isAdmin = true`
		await workerApi.removeParticipants('room-1', 'did:plc:target');
		metadataJson = JSON.stringify({
			roster: { 'did:plc:caller': { status: 'active', role: 'admin' } }
		});
		await workerApi.removeParticipants('room-1', 'did:plc:target');
		assert.deepEqual(removeCalls, [
			{ isAdmin: false, convoId: 'room-1', targetDid: 'did:plc:target' },
			{ isAdmin: true, convoId: 'room-1', targetDid: 'did:plc:target' }
		]);

		// 2. acf_2c1db7a4: overflowing 256 queued frames while ingest #1 is pending closes socket (1008) & triggers catch-up sync
		await workerApi.subscribe('room-1', () => {}, () => {}, () => {});
		t.after(() => workerApi.unsubscribe('room-1'));
		await until(() => Boolean(sockets[0]?.onmessage), 'live WebSocket to connect');
		const activeSocket = sockets[0];
		assert.ok(activeSocket?.onmessage, 'live WebSocket should be connected');

		for (let i = 0; i < 270; i += 1) {
			activeSocket.onmessage({ data: JSON.stringify({ seq: i }) });
		}
		assert.equal(activeSocket.closedCode, 1008, 'socket must close with 1008 on queue overflow');
		releaseFirstIngest();
		await until(() => syncCalls >= 1, 'overflow fallback sync catch-up');
		assert.equal(ingestCalls, 1, 'overflowed frames must be dropped rather than retained');
		assert.ok(syncCalls >= 1, 'overflow must trigger fallback sync catch-up');

		// 3. acf_6f82c856: hung oauthRestoreSession on `clientLifecycle` must NOT block `oauthLogout`
		hangRestore = true;
		const hungRestorePromise = workerApi.oauthRestoreSession();
		void hungRestorePromise;
		await until(() => restoreStarted, 'hung oauthRestoreSession to start');
		await workerApi.oauthLogout('did:plc:caller');
		assert.equal(authLogoutCalls, 1, 'oauthLogout must execute without waiting on hung restore');
		assert.equal(oauthStores.get(OAUTH_SECRETS_STORE)?.size, 0);
		assert.equal(oauthStores.get(OAUTH_DPOP_KEYS_STORE)?.size, 0);
	});
});
