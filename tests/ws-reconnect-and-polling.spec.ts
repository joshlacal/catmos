import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import type { Message } from '../src/lib/tauri.ts';
import { connection } from '../src/lib/stores/connection.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { normalizeWasmValue } from '../src/lib/wasm-normalize.ts';
import {
	__setWorkerFactoryForTests,
	getConversations,
	setupLabyrinthRecoveryCode,
	clearBrowserAuth
} from '../src/lib/wasm.ts';

describe('WebSocket lifecycle, reconnect state, polling gates, and RPC deduplication', () => {
	it('emits real WebSocket states, ignores stale closes, emits disconnect on overflow/ticket error, and gates polling while open', async (t) => {
		class FakeWebSocket {
			url: string;
			onopen: (() => void) | null = null;
			onerror: (() => void) | null = null;
			onclose: ((ev: { code?: number; reason?: string }) => void) | null = null;
			onmessage: ((ev: { data: string }) => void) | null = null;
			closedCode: number | null = null;
			constructor(url: string) {
				this.url = url;
				sockets.push(this);
			}
			close(code = 1000) {
				this.closedCode = code;
			}
		}

		const sockets: FakeWebSocket[] = [];
		const originalWs = globalThis.WebSocket;
		Object.defineProperty(globalThis, 'WebSocket', {
			value: FakeWebSocket,
			configurable: true,
			writable: true
		});

		const scheduledIntervals: Array<{ fn: () => unknown; ms: number; cleared: boolean }> = [];
		const origSetInterval = globalThis.setInterval;
		const origClearInterval = globalThis.clearInterval;
		let nextTimerId = 10_000;
		const timersById = new Map<number, { fn: () => unknown; ms: number; cleared: boolean }>();
		Object.defineProperty(globalThis, 'setInterval', {
			value: (fn: () => unknown, ms: number) => {
				const id = ++nextTimerId;
				const entry = { fn, ms, cleared: false };
				timersById.set(id, entry);
				scheduledIntervals.push(entry);
				return id as unknown as ReturnType<typeof setInterval>;
			},
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'clearInterval', {
			value: (id: ReturnType<typeof setInterval>) => {
				const entry = timersById.get(id as unknown as number);
				if (entry) entry.cleared = true;
			},
			configurable: true,
			writable: true
		});

		let syncCalls = 0;
		let listMessagesCalls: Array<{ cid: string; limit: number }> = [];
		let failTicket = false;
		let releaseIngest!: () => void;
		let holdFirstIngest = false;
		let workerApi!: WorkerApi;

		const mockClient = {
			accountDid: () => 'did:plc:wsworker1',
			accountDidHash: () => 'aa'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listConversations: () => [],
			listConversationsDetailed: () => [],
			listMessages: (cid: string, _before: unknown, limit: number) => {
				listMessagesCalls.push({ cid, limit });
				return [];
			},
			flushLabyrinthQueue: async () => 0,
			prepareSubscriptionTicket: async () => {
				if (failTicket) throw new Error('ticket unavailable');
				return {
					endpoint: 'wss://chat.catbird.blue/xrpc/blue.catbird.chat.subscribeEvents',
					ticket: 'tok-123'
				};
			},
			ingestLiveEvent: async () => {
				if (holdFirstIngest) {
					holdFirstIngest = false;
					await new Promise<void>((resolve) => {
						releaseIngest = resolve;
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
			},
			close: () => {}
		};

		Object.assign(globalThis, {
			catmosWsTestBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosWsTestBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosWsTestBindings.client };'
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
			Reflect.deleteProperty(globalThis, 'catmosWsTestBindings');
			Object.defineProperty(globalThis, 'WebSocket', {
				value: originalWs,
				configurable: true,
				writable: true
			});
			Object.defineProperty(globalThis, 'setInterval', {
				value: origSetInterval,
				configurable: true,
				writable: true
			});
			Object.defineProperty(globalThis, 'clearInterval', {
				value: origClearInterval,
				configurable: true,
				writable: true
			});
		});

		await import(`../src/lib/mls-worker.ts?ws=${Date.now()}`);
		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:wsworker1',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'bb'.repeat(32),
			authToken: 'token-1'
		});

		// listConversations(false) skips syncMessages; default true runs it
		syncCalls = 0;
		await workerApi.listConversations(false);
		assert.equal(syncCalls, 0, 'listConversations(false) must skip network sync');
		await workerApi.listConversations(true);
		assert.equal(syncCalls, 1, 'listConversations(true) must sync');

		// 1. Subscribing emits 'connecting', never 'connected' before socket.onopen, and avoids 50-row seed read
		listMessagesCalls = [];
		const statuses: unknown[] = [];
		await workerApi.subscribe('room-1', () => {}, () => {}, (s) => statuses.push(s));
		assert.deepEqual(statuses, ['connecting']);
		assert.ok(
			listMessagesCalls.every((c) => c.limit <= 1),
			`subscribe must not run 50-row seedConvo read; saw ${JSON.stringify(listMessagesCalls)}`
		);

		await new Promise((r) => setTimeout(r, 10));
		assert.equal(sockets.length, 1);
		const sock1 = sockets[0];
		assert.deepEqual(statuses, ['connecting'], 'must stay connecting until onopen fires');

		// Start background tasks and verify polling is gated while socket is open
		await workerApi.startBackgroundTasks(5_000);
		sock1.onopen?.();
		assert.deepEqual(statuses, ['connecting', 'connected']);

		syncCalls = 0;
		for (const entry of scheduledIntervals) {
			if (!entry.cleared) await entry.fn();
		}
		assert.equal(syncCalls, 0, 'both 3s poll and background sync must skip while WebSocket is open');

		// 2. Unexpected close emits disconnected and re-enables fallback polling
		sock1.onclose?.({ code: 1006, reason: 'network drop' });
		assert.deepEqual(statuses.at(-1), { type: 'disconnected', reason: 'network drop' });

		for (const entry of scheduledIntervals) {
			if (!entry.cleared) await entry.fn();
		}
		assert.ok(syncCalls >= 1, 'fallback sync must resume once WebSocket drops');

		// 3. Re-subscribing detaches old socket so late close/error never emits a spurious disconnect
		const statuses2: unknown[] = [];
		await workerApi.subscribe('room-1', () => {}, () => {}, (s) => statuses2.push(s));
		await new Promise((r) => setTimeout(r, 10));
		const sock2 = sockets[1];
		sock2.onopen?.();
		assert.deepEqual(statuses2, ['connecting', 'connected']);

		const beforeUnsub = statuses2.length;
		workerApi.unsubscribe('room-1');
		assert.equal(sock2.onclose, null, 'unsubscribe must detach onclose handler');
		assert.equal(sock2.onerror, null, 'unsubscribe must detach onerror handler');
		assert.equal(statuses2.length, beforeUnsub, 'intentional unsubscribe must not emit disconnect');

		// 4. Buffer overflow emits disconnect + runs catch-up sync
		const overflowStatuses: unknown[] = [];
		holdFirstIngest = true;
		await workerApi.subscribe('room-1', () => {}, () => {}, (s) => overflowStatuses.push(s));
		await new Promise((r) => setTimeout(r, 10));
		const sock3 = sockets[2];
		sock3.onopen?.();
		syncCalls = 0;
		for (let i = 0; i < 270; i += 1) {
			sock3.onmessage?.({ data: JSON.stringify({ seq: i }) });
		}
		releaseIngest();
		assert.equal(sock3.closedCode, 1008);
		assert.deepEqual(overflowStatuses.at(-1), {
			type: 'disconnected',
			reason: 'Live event buffer exceeded'
		});
		assert.ok(syncCalls >= 1, 'overflow must trigger catch-up sync');
		workerApi.unsubscribe('room-1');

		// 5. Ticket request failure emits error status instead of swallowing silently
		failTicket = true;
		const failStatuses: unknown[] = [];
		await workerApi.subscribe('room-1', () => {}, () => {}, (s) => failStatuses.push(s));
		await new Promise((r) => setTimeout(r, 10));
		assert.deepEqual(failStatuses, ['connecting', { type: 'error', reason: 'ticket unavailable' }]);
		workerApi.unsubscribe('room-1');
		await workerApi.stopBackgroundTasks();
		await workerApi.closeUnifiedClient();
	});

	it('does not mark connection connected before socket.onopen after onReconnect resolves', async (t) => {
		let reconnectCalls = 0;
		connection.reset();
		connection.onReconnect(async () => {
			reconnectCalls += 1;
		});
		t.after(() => {
			connection.reset();
		});

		connection.setConnected();
		assert.equal(get(connection).state, 'connected');
		connection.setConnecting();
		assert.equal(get(connection).state, 'connecting');

		connection.setDisconnected('WebSocket closed (1006)');
		assert.equal(get(connection).state, 'reconnecting');
		// setConnecting must not hide the reconnecting banner during retries
		connection.setConnecting();
		assert.equal(get(connection).state, 'reconnecting');

		// Trigger an immediate retry and wait past the ~1s backoff window? Use retryNow + fake timer!
		const origSetTimeout = globalThis.setTimeout;
		const origClearTimeout = globalThis.clearTimeout;
		let capturedCallback: (() => Promise<void>) | null = null;
		Object.defineProperty(globalThis, 'setTimeout', {
			value: (fn: () => Promise<void>) => {
				capturedCallback = fn;
				return 12345 as unknown as ReturnType<typeof setTimeout>;
			},
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'clearTimeout', {
			value: () => {},
			configurable: true,
			writable: true
		});
		t.after(() => {
			Object.defineProperty(globalThis, 'setTimeout', {
				value: origSetTimeout,
				configurable: true,
				writable: true
			});
			Object.defineProperty(globalThis, 'clearTimeout', {
				value: origClearTimeout,
				configurable: true,
				writable: true
			});
		});

		connection.retryNow();
		assert.ok(capturedCallback, 'retryNow must schedule reconnect callback');
		await (capturedCallback as () => Promise<void>)();
		assert.equal(reconnectCalls, 1);
		assert.equal(
			get(connection).state,
			'reconnecting',
			'connection must remain reconnecting until socket.onopen calls setConnected()'
		);

		connection.setConnected();
		assert.equal(get(connection).state, 'connected');
		assert.equal(get(connection).retryCount, 0);
	});

	it('coalesces overlapping refreshLocal calls, preserves Uint8Array, caches open client, and runs getConversations in parallel', async (t) => {
		// 1. normalizeWasmValue preserves Uint8Array without copying to number[]
		const rawBytes = new Uint8Array([1, 2, 3, 4]);
		const normalized = normalizeWasmValue({ bytes: rawBytes, count: 42n });
		assert.ok(normalized.bytes instanceof Uint8Array, 'Uint8Array must be preserved');
		assert.equal(normalized.bytes, rawBytes);
		assert.equal(normalized.count, 42);

		// 2. Overlapping refreshLocal calls share one getMessages RPC
		let getMessagesCount = 0;
		const pendingRead = Promise.withResolvers<Message[]>();
		let openCalls = 0;
		const syncFlags: boolean[] = [];
		let requestsStartedBeforeConvosResolved = false;
		let convosResolved = false;

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async (params: { accountDid: string }) => {
					openCalls += 1;
					return { accountDid: params.accountDid, accountDidHash: 'cc'.repeat(32) };
				},
				setupRecoveryCode: async () => 'ABCD-EFGH',
				listConversations: async (sync = true) => {
					syncFlags.push(sync);
					await new Promise((r) => setTimeout(r, 10));
					convosResolved = true;
					return [];
				},
				listDirectRequests: async () => {
					if (!convosResolved) requestsStartedBeforeConvosResolved = true;
					return [];
				},
				getMessages: () => {
					getMessagesCount += 1;
					return pendingRead.promise;
				}
			} as never
		}));
		t.after(() => {
			clearBrowserAuth();
			__setWorkerFactoryForTests(null);
		});

		messages.setAccount('did:plc:coalesce1');
		const r1 = messages.refreshLocal('room-c');
		const r2 = messages.refreshLocal('room-c');
		const r3 = messages.refreshLocal('room-c');
		assert.equal(r1, r2);
		assert.equal(r2, r3);
		assert.equal(getMessagesCount, 1, 'overlapping refreshLocal calls must coalesce into one RPC');
		pendingRead.resolve([]);
		await Promise.all([r1, r2, r3]);

		// 3. getConversations(false) passes sync=false and runs listDirectRequests in parallel
		await getConversations(false);
		assert.deepEqual(syncFlags, [false]);
		assert.equal(
			requestsStartedBeforeConvosResolved,
			true,
			'listDirectRequests must run in parallel with listConversations'
		);

		// 4. ensureUnifiedBrowserClientOpen caches open client across repeated calls
		await setupLabyrinthRecoveryCode('did:plc:cacheuser1');
		await setupLabyrinthRecoveryCode('did:plc:cacheuser1');
		assert.equal(
			openCalls,
			1,
			'ensureUnifiedBrowserClientOpen must only call openUnifiedClient once for the same open worker + DID'
		);
	});
});
