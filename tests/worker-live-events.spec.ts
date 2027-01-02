import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test, type TestContext } from 'node:test';
import { setImmediate as settle } from 'node:timers/promises';
import type { WorkerApi } from '../src/lib/mls-worker.ts';

function gate() {
	let release!: () => void;
	const wait = new Promise<void>((resolve) => {
		release = resolve;
	});
	return { wait, release };
}

// Only the socket and SDK are fakes. Exercise the worker's Comlink entry point and real poll timer.
async function subscribe(t: TestContext, decode?: (frame: Uint8Array) => Promise<unknown>) {
	let api!: WorkerApi;
	const ingested: Array<string | Uint8Array> = [];
	const events: unknown[] = [];
	const statuses: unknown[] = [];
	let syncs = 0;
	const sockets: Socket[] = [];
	class Socket {
		binaryType = 'blob';
		onopen?: () => void;
		onmessage?: (event: { data: unknown }) => void;
		onclose?: (event: { code: number }) => void;
		closed = 0;
		constructor() {
			sockets.push(this);
		}
		sendToWorker(data: unknown) {
			this.onmessage?.({ data });
		}
		close(code?: number) {
			if (code === 1008) throw new DOMException('Invalid close code', 'InvalidAccessError');
			this.closed++;
			this.onclose?.({ code: code ?? 1000 });
		}
	}
	const bindings = {
		capture(worker: WorkerApi) {
			api = worker;
		},
		open: (did: string) => ({
			accountDid: () => did,
			accountDidHash: () => 'test',
			setAuthToken: () => {},
			listMessages: () => [],
			listConversations: () => [],
			prepareSubscriptionTicket: async () => ({
				endpoint: 'wss://test.invalid/live',
				ticket: 'fixture'
			}),
			ingestLiveEvent: async (text: string) => {
				ingested.push(text);
				return { applied: 0 };
			},
			ingestLiveEventFrame:
				decode &&
				(async (bytes: Uint8Array) => {
					ingested.push(bytes);
					return decode(bytes);
				}),
			sync: async () => {
				syncs++;
				return 0;
			},
			close: () => {}
		})
	};
	const original = globalThis.WebSocket;
	Object.assign(globalThis, { WebSocket: Socket, catmosLiveBindings: bindings });
	const modules: Record<string, string> = {
		comlink: 'export const expose = (worker) => globalThis.catmosLiveBindings.capture(worker);',
		'catbird-mls-web':
			'export default async function init() {} export const WasmMlsClient = { openAsync: async did => globalThis.catmosLiveBindings.open(did) };'
	};
	const hooks = registerHooks({
		resolve(specifier, context, nextResolve) {
			const source = modules[specifier];
			return source
				? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
				: nextResolve(specifier, context);
		}
	});
	t.after(async () => {
		hooks.deregister();
		Reflect.deleteProperty(globalThis, 'catmosLiveBindings');
		Object.assign(globalThis, { WebSocket: original });
		await api?.closeUnifiedClient();
	});
	t.mock.timers.enable({ apis: ['setInterval'] });
	await import(`../src/lib/mls-worker.ts?live=${encodeURIComponent(t.name)}`);
	const open = (accountDid: string) =>
		api.openUnifiedClient({
			accountDid,
			deviceId: 'device',
			homeDsDid: '',
			homeDsEndpoint: '',
			pdsEndpoint: '',
			dbKeyHex: '',
			authToken: 'fixture'
		});
	await open('did:example:first');
	const connect = async () => {
		await api.subscribe(
			'*',
			() => {},
			(e) => events.push(e),
			(s) => statuses.push(s)
		);
		await settle();
		const socket = sockets.at(-1)!;
		assert.equal(socket.binaryType, 'arraybuffer');
		socket.onopen?.();
		return socket;
	};
	const socket = await connect();
	return { socket, sockets, connect, open, api, ingested, events, statuses, syncs: () => syncs };
}

test('binary and JSON frames drain in order and share storage and typing notifications', async (t) => {
	const first = gate();
	const expiresAt = '2027-01-01T00:00:08Z';
	const f = await subscribe(t, async (bytes) => {
		if (bytes[0] === 0xff) {
			await first.wait;
			return new Map<string, unknown>([
				['applied', 1],
				['conversationId', 'room']
			]);
		}
		return {
			applied: 0,
			eventType: 'blue.catbird.chat.defs#typingEvent',
			conversationId: 'room',
			typingSenderDid: 'peer',
			isTyping: true,
			expiresAt
		};
	});
	const bytes = Uint8Array.of(255, 0, 128);
	f.socket.sendToWorker(bytes.buffer);
	f.socket.sendToWorker('{}');
	f.socket.sendToWorker(Uint8Array.of(1).buffer);
	assert.deepEqual(f.ingested, [bytes]);
	first.release();
	await settle();
	assert.deepEqual(f.ingested, [bytes, '{}', Uint8Array.of(1)]);
	assert.deepEqual(f.events, [
		{ type: 'messagesChanged', conversationId: 'room' },
		{
			type: 'typing',
			data: { conversationId: 'room', senderDid: 'peer', isTyping: true, expiresAt }
		}
	]);
	assert.equal(f.syncs(), 0);
});

test('older JSON-only SDK switches to polling once without a reconnect cycle', async (t) => {
	const f = await subscribe(t);
	f.socket.sendToWorker('{}');
	await settle();
	f.socket.sendToWorker(new ArrayBuffer(10));
	f.socket.sendToWorker('stale');
	await settle();
	assert.equal(f.socket.closed, 1);
	assert.deepEqual(f.ingested, ['{}']);
	assert.equal(f.syncs(), 1);
	t.mock.timers.tick(3000);
	await settle();
	assert.equal(f.syncs(), 2);
	assert.deepEqual(f.statuses, ['connecting', 'connected']);
	assert.equal(f.sockets.length, 1);
});

test('malformed binary recovers inline and stream rejection ends the queue without exposing errors', async (t) => {
	const warn = t.mock.method(console, 'warn', () => {});
	const f = await subscribe(t, async (bytes) => {
		if (bytes.length === 0) throw new Error('hidden detail');
		throw Object.assign(new Error('hidden detail'), { code: 'SubscriptionStreamError' });
	});
	f.socket.sendToWorker(new ArrayBuffer(0));
	f.socket.sendToWorker('{}');
	await settle();
	assert.equal(f.syncs(), 1);
	assert.equal(f.socket.closed, 0);
	assert.equal(warn.mock.calls.length, 1);
	assert.equal(warn.mock.calls[0].arguments.length, 1);
	assert.doesNotMatch(String(warn.mock.calls[0].arguments[0]), /hidden detail/);
	f.socket.sendToWorker(new ArrayBuffer(1));
	f.socket.sendToWorker('queued');
	await settle();
	assert.equal(f.syncs(), 2);
	assert.equal(f.socket.closed, 1);
	assert.deepEqual(f.ingested, [new Uint8Array(0), '{}', new Uint8Array(1)]);
	assert.deepEqual(f.statuses, [
		'connecting',
		'connected',
		{ type: 'disconnected', reason: 'Live event stream interrupted' }
	]);
});

test('stream error still clears pending frames after the server has closed', async (t) => {
	const f = await subscribe(t, async () => {
		throw { code: 'SubscriptionStreamError' };
	});
	f.socket.sendToWorker(new ArrayBuffer(1));
	f.socket.sendToWorker('queued');
	f.socket.onclose?.({ code: 1006 });
	await settle();
	assert.equal(f.syncs(), 1);
	assert.equal(f.ingested.length, 1);
	assert.equal(f.statuses.length, 3);
});

test('binary cap includes exactly 64 KiB and rejects a larger frame before SDK ingest', async (t) => {
	const f = await subscribe(t, async () => ({ applied: 0 }));
	f.socket.sendToWorker(new ArrayBuffer(65536));
	await settle();
	assert.equal(f.socket.closed, 0);
	f.socket.sendToWorker(new ArrayBuffer(65537));
	await settle();
	assert.equal(f.ingested.length, 1);
	assert.equal(f.socket.closed, 1);
	assert.equal(f.syncs(), 1);
	assert.deepEqual(f.statuses.at(-1), {
		type: 'disconnected',
		reason: 'Live event buffer exceeded'
	});
});

test('mixed queue counts exact binary and UTF-8 bytes before the frame-count limit', async (t) => {
	const first = gate();
	const f = await subscribe(t, async () => {
		await first.wait;
		return { applied: 0 };
	});
	f.socket.sendToWorker(new ArrayBuffer(1));
	const chunk = new ArrayBuffer(65536);
	for (let i = 0; i < 254; i++) f.socket.sendToWorker(chunk);
	f.socket.sendToWorker('é'.repeat(65536));
	assert.equal(f.socket.closed, 0);
	f.socket.sendToWorker('x');
	assert.equal(f.socket.closed, 1);
	first.release();
	await settle();
	assert.equal(f.ingested.length, 1);
	assert.equal(f.syncs(), 1);
});

for (const mode of ['unsubscribe', 'account switch']) {
	test(`${mode} drops queued frames and late binary results`, async (t) => {
		const first = gate();
		const f = await subscribe(t, async () => {
			await first.wait;
			return { applied: 1, conversationId: 'room', eventType: 'conversationChangedEvent' };
		});
		f.socket.sendToWorker(new ArrayBuffer(2));
		f.socket.sendToWorker('queued');
		if (mode === 'unsubscribe') f.api.unsubscribe('*');
		else await f.open('did:example:second');
		f.socket.sendToWorker('stale');
		await f.connect();
		first.release();
		await settle();
		assert.equal(f.ingested.length, 1);
		assert.deepEqual(f.events, []);
		assert.deepEqual(f.statuses, ['connecting', 'connected', 'connecting', 'connected']);
		assert.equal(f.syncs(), 0);
	});
}
