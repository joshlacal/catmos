import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import type { Message } from '../src/lib/tauri.ts';
import { connection } from '../src/lib/stores/connection.ts';
import { conversations } from '../src/lib/stores/conversations.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { normalizeWasmValue } from '../src/lib/wasm-normalize.ts';
import {
	__setWorkerFactoryForTests,
	getConversations,
	setupLabyrinthRecoveryCode,
	subscribeAllEvents,
	unsubscribeAllEvents,
	clearBrowserAuth
} from '../src/lib/wasm.ts';
import { until } from './helpers/async.ts';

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
		const roomRows: Record<
			string,
			Array<{ message_id: string; conversation_id: string; seq: number }>
		> = {};
		let failTicket = false;
		let failNextIngest = false;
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
				const rows = roomRows[cid] ?? [];
				return rows.slice(0, limit);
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
				if (failNextIngest) {
					failNextIngest = false;
					throw new Error('rejected live hint');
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
		await workerApi.subscribe(
			'room-1',
			() => {},
			() => {},
			(s) => statuses.push(s)
		);
		assert.deepEqual(statuses, ['connecting']);
		assert.ok(
			listMessagesCalls.every((c) => c.limit <= 1),
			`subscribe must not run 50-row seedConvo read; saw ${JSON.stringify(listMessagesCalls)}`
		);

		await until(() => sockets.length === 1, 'first WebSocket to open');
		assert.equal(sockets.length, 1);
		const sock1 = sockets[0];
		assert.deepEqual(statuses, ['connecting'], 'must stay connecting until onopen fires');

		// Start background tasks and verify aggressive polling is gated while socket is open,
		// while slow 60s reconciliation sync still runs (12 x 5s ticks) for half-open sockets & pending leaves.
		await workerApi.startBackgroundTasks(5_000);
		sock1.onopen?.();
		assert.deepEqual(statuses, ['connecting', 'connected']);

		syncCalls = 0;
		for (const entry of scheduledIntervals) {
			if (!entry.cleared) await entry.fn();
		}
		assert.equal(
			syncCalls,
			0,
			'immediate 3s poll and early background tick must skip while WebSocket is open'
		);

		// Advancing 11 more background ticks reaches the 60s slow reconciliation cadence
		const bgInterval = scheduledIntervals.find((e) => !e.cleared && e.ms === 5_000);
		assert.ok(bgInterval, 'background sync interval must be scheduled');
		for (let i = 0; i < 11; i += 1) {
			await bgInterval.fn();
		}
		assert.equal(
			syncCalls,
			1,
			'slow 60s reconciliation sync must run even while WebSocket is open'
		);

		// Live ingest error must trigger catch-up sync instead of silently relying on a gated tick
		syncCalls = 0;
		failNextIngest = true;
		sock1.onmessage?.({ data: JSON.stringify({ seq: 99 }) });
		await until(() => syncCalls >= 1, 'catch-up sync after ingestLiveEvent error');
		assert.ok(syncCalls >= 1, 'ingestLiveEvent error must trigger immediate catch-up sync');

		// 2. Unexpected close emits disconnected and re-enables fallback polling
		sock1.onclose?.({ code: 1006, reason: 'network drop' });
		assert.deepEqual(statuses.at(-1), { type: 'disconnected', reason: 'network drop' });

		for (const entry of scheduledIntervals) {
			if (!entry.cleared) await entry.fn();
		}
		assert.ok(syncCalls >= 1, 'fallback sync must resume once WebSocket drops');

		// 3. Re-subscribing detaches old socket so late close/error never emits a spurious disconnect
		const statuses2: unknown[] = [];
		await workerApi.subscribe(
			'room-1',
			() => {},
			() => {},
			(s) => statuses2.push(s)
		);
		await until(() => sockets.length === 2, 'second WebSocket to open');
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
		await workerApi.subscribe(
			'room-1',
			() => {},
			() => {},
			(s) => overflowStatuses.push(s)
		);
		await until(() => sockets.length === 3, 'third WebSocket to open');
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
		await workerApi.subscribe(
			'room-1',
			() => {},
			() => {},
			(s) => failStatuses.push(s)
		);
		await until(() => failStatuses.length >= 2, 'ticket failure error status');
		assert.deepEqual(failStatuses, ['connecting', { type: 'error', reason: 'ticket unavailable' }]);
		workerApi.unsubscribe('room-1');

		// 6. Out-of-order lower seq still emits onMessage while skipping pre-seed history and duplicates
		failTicket = false;
		roomRows['room-ooo'] = [{ message_id: 'm5', conversation_id: 'room-ooo', seq: 5 }];
		const receivedIds: string[] = [];
		await workerApi.subscribe(
			'room-ooo',
			(m) => receivedIds.push((m as { id: string }).id),
			() => {},
			() => {}
		);
		await until(() => sockets.length === 4, 'room-ooo WebSocket to open');
		const sockOoo = sockets.at(-1)!;
		sockOoo.onopen?.();

		// Seq 10 arrives first
		roomRows['room-ooo'] = [
			{ message_id: 'm10', conversation_id: 'room-ooo', seq: 10 },
			{ message_id: 'm5', conversation_id: 'room-ooo', seq: 5 },
			{ message_id: 'm4', conversation_id: 'room-ooo', seq: 4 }
		];
		mockClient.sync = async () => {
			syncCalls += 1;
			return 1;
		};
		await workerApi.syncUnified();
		assert.deepEqual(receivedIds, ['m10']);

		// Seq 9 arrives out-of-order later via catch-up sync; must still be delivered
		roomRows['room-ooo'] = [
			{ message_id: 'm10', conversation_id: 'room-ooo', seq: 10 },
			{ message_id: 'm9', conversation_id: 'room-ooo', seq: 9 },
			{ message_id: 'm5', conversation_id: 'room-ooo', seq: 5 }
		];
		await workerApi.syncUnified();
		assert.deepEqual(
			receivedIds,
			['m10', 'm9'],
			'out-of-order lower seq above seed baseline must not be skipped'
		);

		workerApi.unsubscribe('room-ooo');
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
			value: (id?: ReturnType<typeof setTimeout>) => {
				if (id !== (12345 as unknown as ReturnType<typeof setTimeout>)) {
					origClearTimeout(id);
				}
			},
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

		// 2. Overlapping same-turn refreshLocal calls share one getMessages RPC,
		// while a later-turn refreshLocal during an in-flight read runs one trailing refresh
		// so a newer SQLite commit is never dropped behind a stale snapshot.
		let getMessagesCount = 0;
		const pendingReads: Array<ReturnType<typeof Promise.withResolvers<Message[]>>> = [];
		let openCalls = 0;
		const syncFlags: boolean[] = [];
		let requestsStartedBeforeConvosResolved = false;
		let convosResolved = false;
		const convosDeferred = Promise.withResolvers<void>();

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async (params: { accountDid: string }) => {
					openCalls += 1;
					return { accountDid: params.accountDid, accountDidHash: 'cc'.repeat(32) };
				},
				setupRecoveryCode: async () => 'ABCD-EFGH',
				listConversations: async (sync = true) => {
					syncFlags.push(sync);
					await convosDeferred.promise;
					convosResolved = true;
					return [];
				},
				listDirectRequests: async () => {
					if (!convosResolved) requestsStartedBeforeConvosResolved = true;
					convosDeferred.resolve();
					return [];
				},
				getMessages: () => {
					getMessagesCount += 1;
					const p = Promise.withResolvers<Message[]>();
					pendingReads.push(p);
					return p.promise;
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
		assert.equal(getMessagesCount, 1, 'same-turn refreshLocal calls must coalesce into one RPC');
		pendingReads[0].resolve([]);
		await Promise.all([r1, r2, r3]);

		// Later-turn arrival while an earlier read is still in flight schedules one trailing refresh
		getMessagesCount = 0;
		pendingReads.length = 0;
		const firstRead = messages.refreshLocal('room-c');
		assert.equal(getMessagesCount, 1);
		await Promise.resolve(); // Advance past the synchronous microtask turn
		const late1 = messages.refreshLocal('room-c');
		const late2 = messages.refreshLocal('room-c');
		assert.equal(late1, late2, 'multiple later-turn arrivals coalesce into one trailing refresh');
		assert.equal(getMessagesCount, 1, 'trailing refresh waits until in-flight RPC settles');
		pendingReads[0].resolve([
			{
				id: 'm1',
				conversationId: 'room-c',
				senderDid: 'did:plc:alice',
				senderHandle: 'alice',
				content: 'older',
				timestamp: '2026-12-11T00:00:00.000Z',
				sequenceNumber: 1
			} as Message
		]);
		await firstRead;
		await new Promise((r) => setImmediate(r));
		assert.equal(getMessagesCount, 2, 'trailing refresh must run after in-flight RPC settles');
		pendingReads[1].resolve([
			{
				id: 'm1',
				conversationId: 'room-c',
				senderDid: 'did:plc:alice',
				senderHandle: 'alice',
				content: 'older',
				timestamp: '2026-12-11T00:00:00.000Z',
				sequenceNumber: 1
			} as Message,
			{
				id: 'm2',
				conversationId: 'room-c',
				senderDid: 'did:plc:alice',
				senderHandle: 'alice',
				content: 'newer',
				timestamp: '2026-12-11T00:00:01.000Z',
				sequenceNumber: 2
			} as Message
		]);
		await Promise.all([late1, late2]);
		const finalRows = get(messages).byConversation.get('room-c') ?? [];
		assert.deepEqual(
			finalRows.map((m) => m.id),
			['m1', 'm2'],
			'trailing refresh must deliver messages committed while first RPC was in flight'
		);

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

		// 5. Layout wires both visibilitychange and online catch-up recovery; desktop reconnect clears reconnecting
		const testsDir = path.dirname(fileURLToPath(import.meta.url));
		const layoutSrc = fs.readFileSync(
			path.resolve(testsDir, '../src/routes/+layout.svelte'),
			'utf8'
		);
		assert.match(layoutSrc, /addEventListener\(['"]visibilitychange['"]/);
		assert.match(layoutSrc, /addEventListener\(['"]online['"]/);
		assert.match(layoutSrc, /removeEventListener\(['"]online['"]/);
		const pageSrc = fs.readFileSync(path.resolve(testsDir, '../src/routes/+page.svelte'), 'utf8');
		assert.match(
			pageSrc,
			/get\(connection\)\.state === ['"]connecting['"]\s*\|\|\s*get\(connection\)\.state === ['"]reconnecting['"]/
		);
	});

	it('wires subscribeAllEvents/unsubscribeAllEvents to wildcard "*" worker stream, delivers background room activity, and reconnects globally without a selected room', async (t) => {
		// 1. wasm.ts subscribeAllEvents/unsubscribeAllEvents delegate to worker "*"
		const workerCalls: Array<{ method: string; convoId: string }> = [];
		let capturedOnMessage: ((m: unknown) => void) | null = null;
		let capturedOnStatus: ((s: unknown) => void) | null = null;

		__setWorkerFactoryForTests(() => ({
			worker: {
				subscribe: async (
					convoId: string,
					onMessage: (m: unknown) => void,
					_onEvent: (e: unknown) => void,
					onStatus: (s: unknown) => void
				) => {
					workerCalls.push({ method: 'subscribe', convoId });
					capturedOnMessage = onMessage;
					capturedOnStatus = onStatus;
				},
				unsubscribe: async (convoId: string) => {
					workerCalls.push({ method: 'unsubscribe', convoId });
				}
			} as never
		}));
		t.after(() => {
			__setWorkerFactoryForTests(null);
			conversations.reset();
			connection.reset();
		});

		// Safe no-op before worker is initialized
		await unsubscribeAllEvents();
		assert.equal(workerCalls.length, 0);

		const received: Message[] = [];
		const statuses: unknown[] = [];
		await subscribeAllEvents(
			(m) => received.push(m as Message),
			() => {},
			(s) => statuses.push(s)
		);
		assert.deepEqual(workerCalls, [{ method: 'subscribe', convoId: '*' }]);
		const onMessage = capturedOnMessage as ((m: unknown) => void) | null;
		const onStatus = capturedOnStatus as ((s: unknown) => void) | null;
		assert.ok(onMessage && onStatus);

		// Seed conversations store with Room A (selected) and Room B (background)
		conversations.reset();
		conversations.upsertAwaitingConversation('room-a', 'Room A');
		conversations.upsertAwaitingConversation('room-b', 'Room B');
		conversations.select('room-a');

		// Simulate background message arriving on Room B via global subscription
		const bgMsg: Message = {
			id: 'bg-1',
			conversationId: 'room-b',
			senderDid: 'did:plc:bob',
			senderHandle: 'bob.bsky.social',
			content: 'Hello from Room B',
			timestamp: '2026-12-27T12:00:00.000Z',
			status: 'delivered',
			sequenceNumber: 2
		};
		onMessage(bgMsg);
		assert.equal(received.length, 1);
		conversations.applyMessageActivity(bgMsg.conversationId, {
			text: bgMsg.content,
			timestamp: bgMsg.timestamp,
			isOwn: false,
			isSelected: get(conversations).selectedId === bgMsg.conversationId
		});

		const roomA = get(conversations).items.find((c) => c.id === 'room-a')!;
		const roomB = get(conversations).items.find((c) => c.id === 'room-b')!;
		assert.equal(roomA.unreadCount, 0, 'selected Room A must remain at 0 unread');
		assert.equal(roomB.unreadCount, 1, 'background Room B must increment unread count');
		assert.equal(
			roomB.lastMessage,
			'Hello from Room B',
			'background Room B must update sidebar preview'
		);

		// Simulate global WS disconnect & reconnect with NO room selected
		conversations.select(null);
		let globalReconnects = 0;
		const origSetTimeout = globalThis.setTimeout;
		const origClearTimeout = globalThis.clearTimeout;
		let reconnectFn: (() => Promise<void>) | null = null;
		Object.defineProperty(globalThis, 'setTimeout', {
			value: (fn: () => Promise<void>) => {
				reconnectFn = fn;
				return 54321 as unknown as ReturnType<typeof setTimeout>;
			},
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'clearTimeout', {
			value: (id?: ReturnType<typeof setTimeout>) => {
				if (id !== (12345 as unknown as ReturnType<typeof setTimeout>)) {
					origClearTimeout(id);
				}
			},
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

		connection.reset();
		connection.onReconnect(async () => {
			globalReconnects += 1;
			await subscribeAllEvents(
				(m) => received.push(m as Message),
				() => {},
				(s) => statuses.push(s)
			);
		});
		connection.setConnected();
		connection.setDisconnected('WebSocket closed (1006)');
		assert.equal(get(connection).state, 'reconnecting');
		assert.ok(reconnectFn, 'dropping global WS with no selected room must schedule reconnect');
		await (reconnectFn as () => Promise<void>)();
		assert.equal(globalReconnects, 1);
		assert.equal(
			workerCalls.filter((c) => c.method === 'subscribe' && c.convoId === '*').length,
			2,
			'global reconnect must resubscribe wildcard "*" stream even when no room is selected'
		);
		connection.setConnected();
		assert.equal(get(connection).state, 'connected');

		await unsubscribeAllEvents();
		assert.deepEqual(workerCalls.at(-1), { method: 'unsubscribe', convoId: '*' });

		// 2. Verify +page.svelte uses global wildcard subscription on web without per-room WS churn
		const testsDir = path.dirname(fileURLToPath(import.meta.url));
		const pageSrc = fs.readFileSync(path.resolve(testsDir, '../src/routes/+page.svelte'), 'utf8');
		assert.match(pageSrc, /async function subscribeGlobalEvents\(/);
		assert.match(pageSrc, /await api\.subscribeAllEvents\(/);
		assert.match(pageSrc, /isSelected:\s*get\(conversations\)\.selectedId === convoId/);
		assert.doesNotMatch(
			pageSrc,
			/api\.subscribeConversation\(/,
			'+page.svelte must not open per-room WebSockets on web when global "*" stream is active'
		);
	});
});
