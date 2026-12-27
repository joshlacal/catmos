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
});
