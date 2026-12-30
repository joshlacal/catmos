import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import type { WorkerApi } from '../src/lib/mls-worker.ts';

// Load the worker through its Comlink entry point with a controllable WASM client.
test('subscriptions observe changes committed by full sync, including partial failures', async (t) => {
	let api!: WorkerApi;
	let applied = 0;
	let fail = false;
	let rows: { message_id: string; conversation_id: string }[] = [];
	const client = {
		accountDid: () => 'did:example:test',
		accountDidHash: () => 'test',
		setAuthToken: () => {},
		listMessages: () => rows,
		ingestLiveEvent: async () => ({ applied, conversationId: 'room' }),
		sync: async () => {
			if (fail) throw new Error('partial sync');
			return applied;
		}
	};
	const capture = (worker: WorkerApi) => {
		api = worker;
	};
	const bindings = { capture, client };
	Object.assign(globalThis, { catmosTestBindings: bindings });
	const modules: Record<string, string> = {
		comlink: 'export const expose = globalThis.catmosTestBindings.capture;',
		'catbird-mls-web':
			'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosTestBindings.client };'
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
		Reflect.deleteProperty(globalThis, 'catmosTestBindings');
	});
	await import('../src/lib/mls-worker.ts');
	await api.openUnifiedClient({
		accountDid: client.accountDid(),
		deviceId: 'device',
		homeDsDid: '',
		homeDsEndpoint: '',
		pdsEndpoint: '',
		dbKeyHex: '',
		authToken: 'test'
	});
	const seen: string[] = [];
	const events: unknown[] = [];
	await api.subscribe(
		'room',
		(m) => seen.push((m as { id: string }).id),
		(e) => events.push(e),
		() => {}
	);
	t.after(() => api.unsubscribe('room'));

	await api.syncUnified();
	assert.deepEqual(events, []);
	rows = [{ message_id: 'first', conversation_id: 'room' }];
	applied = 1;
	await api.syncUnified();
	assert.deepEqual(seen, ['first']);
	assert.deepEqual(events, [{ type: 'messagesChanged' }]);
	rows = [{ message_id: 'second', conversation_id: 'room' }];
	await api.ingestLiveEvent('{}');
	assert.deepEqual(seen, ['first', 'second']);
	rows = [];
	fail = true;
	await assert.rejects(api.syncUnified(), /partial sync/);
	assert.deepEqual(events, [
		{ type: 'messagesChanged' },
		{ type: 'messagesChanged', conversationId: 'room' },
		{ type: 'messagesChanged' }
	]);
	// Pinned WASM client builds without sendTyping must resolve cleanly via the optional capability check.
	await assert.doesNotReject(() => api.sendTyping('room', true));
	await assert.doesNotReject(() => api.sendTyping('room', false));
});

test('worker forwards sendTyping to unified client as best-effort and relays typingEvent expiresAt', async (t) => {
	let api!: WorkerApi;
	const sentTyping: Array<{ convoId: string; isTyping: boolean }> = [];
	let failTyping = false;
	const sockets: Array<{
		onmessage: ((ev: { data: string }) => void) | null;
		onopen: (() => void) | null;
		onclose: ((ev: { code: number; reason: string }) => void) | null;
		onerror: (() => void) | null;
		close: () => void;
		readyState: number;
	}> = [];
	const origWebSocket = globalThis.WebSocket;
	class FakeWebSocket {
		static OPEN = 1;
		readyState = 1;
		onmessage: ((ev: { data: string }) => void) | null = null;
		onopen: (() => void) | null = null;
		onclose: ((ev: { code: number; reason: string }) => void) | null = null;
		onerror: (() => void) | null = null;
		constructor(_url: string) {
			sockets.push(this);
		}
		close() {
			this.readyState = 3;
		}
	}
	Object.assign(globalThis, { WebSocket: FakeWebSocket });

	const client = {
		accountDid: () => 'did:example:typing',
		accountDidHash: () => 'typing',
		setAuthToken: () => {},
		listMessages: () => [],
		listConversations: () => [{ conversation_id: 'room-typing' }],
		prepareSubscriptionTicket: async () => ({
			ticket: 'ticket-1',
			endpoint: 'wss://chat.example.com/xrpc/blue.catbird.chat.subscribeEvents'
		}),
		sendTyping: async (convoId: string, isTyping: boolean) => {
			sentTyping.push({ convoId, isTyping });
			if (failTyping) throw new Error('missing coordinates');
		},
		ingestLiveEvent: async (raw: string) => {
			const parsed = JSON.parse(raw) as Record<string, unknown>;
			return {
				eventType: parsed.$type,
				conversationId: parsed.conversationId,
				applied: 0,
				usedInlineEntry: false,
				typingSenderDid: parsed.actorDid,
				isTyping: parsed.isTyping,
				expiresAt: parsed.expiresAt ?? null
			};
		},
		sync: async () => 0
	};
	const capture = (worker: WorkerApi) => {
		api = worker;
	};
	Object.assign(globalThis, { catmosTestBindings: { capture, client } });
	const modules: Record<string, string> = {
		comlink:
			'/* typing */ export const expose = (worker) => globalThis.catmosTestBindings.capture(worker);',
		'catbird-mls-web':
			'/* typing */ export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosTestBindings.client };'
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
		Object.assign(globalThis, { WebSocket: origWebSocket });
		Reflect.deleteProperty(globalThis, 'catmosTestBindings');
	});

	// Import with a distinct query string so this test gets a fresh worker module instance.
	await import(`../src/lib/mls-worker.ts?typing-test=${Date.now()}`);
	await api.openUnifiedClient({
		accountDid: client.accountDid(),
		deviceId: 'device',
		homeDsDid: '',
		homeDsEndpoint: '',
		pdsEndpoint: '',
		dbKeyHex: '',
		authToken: 'test'
	});

	await api.sendTyping('room-typing', true);
	await api.sendTyping('room-typing', false);
	failTyping = true;
	await assert.doesNotReject(() => api.sendTyping('room-typing', true));
	assert.deepEqual(sentTyping, [
		{ convoId: 'room-typing', isTyping: true },
		{ convoId: 'room-typing', isTyping: false },
		{ convoId: 'room-typing', isTyping: true }
	]);

	const events: unknown[] = [];
	await api.subscribe(
		'room-typing',
		() => {},
		(e) => events.push(e),
		() => {}
	);
	t.after(() => api.unsubscribe('room-typing'));

	// Wait a tick for connectLiveStream to open the fake WebSocket.
	for (let i = 0; i < 10 && sockets.length === 0; i += 1) {
		await new Promise((r) => setTimeout(r, 10));
	}
	assert.equal(sockets.length, 1, 'expected live WebSocket to be opened');
	const ws = sockets[0]!;
	ws.onopen?.();
	ws.onmessage?.({
		data: JSON.stringify({
			$type: 'blue.catbird.chat.defs#typingEvent',
			conversationId: 'room-typing',
			actorDid: 'did:plc:peer1',
			isTyping: true,
			expiresAt: '2026-12-28T12:00:08.000Z'
		})
	});

	for (let i = 0; i < 10 && events.length === 0; i += 1) {
		await new Promise((r) => setTimeout(r, 10));
	}
	assert.deepEqual(events, [
		{
			type: 'typing',
			data: {
				conversationId: 'room-typing',
				senderDid: 'did:plc:peer1',
				isTyping: true,
				expiresAt: '2026-12-28T12:00:08.000Z'
			}
		}
	]);
});
