import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { describe, it } from 'node:test';
import type { Remote } from 'comlink';

import { createDemoDataset, createDemoWorkerFactory, DEMO_CONVO_IDS } from '#lib/dev/fixtures.ts';
import type { WorkerApi } from '#lib/mls-worker.ts';
import { conversations } from '#lib/stores/conversations.ts';
import { messages } from '#lib/stores/messages.ts';
import type { Message } from '#lib/tauri.ts';
import { __setWorkerFactoryForTests, searchMessages } from '#lib/wasm.ts';

function loadedMessage(
	overrides: Partial<Message> & Pick<Message, 'id' | 'conversationId' | 'content'>
): Message {
	return {
		senderDid: 'did:plc:alice',
		senderHandle: 'alice.test',
		timestamp: '2026-12-20T12:00:00.000Z',
		sequenceNumber: 1,
		status: 'delivered',
		...overrides
	};
}

describe('web message search', () => {
	it('bridges unifiedClient.searchMessages in mls-worker.ts and distinguishes unsupported bundles from zero hits', async (t) => {
		let workerApi!: WorkerApi;
		const recordedQueries: string[] = [];
		let exposeSearchMethod = true;
		let rawHits: unknown[] = [];

		const mockClient: Record<string, unknown> = {
			accountDid: () => 'did:plc:searchuser1',
			accountDidHash: () => 'aa'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			close: () => {}
		};
		Object.defineProperty(mockClient, 'searchMessages', {
			configurable: true,
			get() {
				if (!exposeSearchMethod) return undefined;
				return (query: string) => {
					recordedQueries.push(query);
					return rawHits;
				};
			}
		});

		Object.assign(globalThis, {
			catmosSearchTestBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosSearchTestBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosSearchTestBindings.client };'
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
			Reflect.deleteProperty(globalThis, 'catmosSearchTestBindings');
		});

		await import(`../src/lib/mls-worker.ts?search=${Date.now()}`);

		// Signed-out / unopened client returns [] (not null) without throwing.
		assert.deepEqual(await workerApi.searchMessages('quasar'), []);
		assert.equal(recordedQueries.length, 0);

		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:searchuser1',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'cc'.repeat(32),
			authToken: 'token-search'
		});

		// Blank / whitespace query returns [] without hitting WASM.
		assert.deepEqual(await workerApi.searchMessages(''), []);
		assert.deepEqual(await workerApi.searchMessages('   \t\n '), []);
		assert.equal(recordedQueries.length, 0);

		// Maps WASM camelCase/Map hits into SearchHit[] with ISO timestamps and title fallback.
		const ts1 = Date.UTC(2026, 11, 20, 15, 30, 0);
		const ts2 = Date.UTC(2026, 11, 19, 8, 15, 0);
		rawHits = [
			new Map<string, unknown>([
				['messageId', 'msg-unopened-1'],
				['conversationId', 'convo-unopened'],
				['conversationName', 'Secret Lab'],
				['senderDid', 'did:plc:alice'],
				['content', 'Launch the QUASAR beacon'],
				['createdAtMs', ts1]
			]),
			{
				messageId: 'msg-older-page',
				conversationId: 'convo-untitled',
				conversationName: '   ',
				senderDid: 'did:plc:bob',
				content: 'Older quasar log from page 2',
				createdAtMs: ts2
			}
		];

		const hits = await workerApi.searchMessages('quasar');
		assert.deepEqual(recordedQueries, ['quasar']);
		assert.deepEqual(hits, [
			{
				messageId: 'msg-unopened-1',
				conversationId: 'convo-unopened',
				conversationName: 'Secret Lab',
				senderDid: 'did:plc:alice',
				content: 'Launch the QUASAR beacon',
				timestamp: new Date(ts1).toISOString()
			},
			{
				messageId: 'msg-older-page',
				conversationId: 'convo-untitled',
				conversationName: 'convo-untitled',
				senderDid: 'did:plc:bob',
				content: 'Older quasar log from page 2',
				timestamp: new Date(ts2).toISOString()
			}
		]);

		// Supported search with zero hits returns [] (distinct from null).
		rawHits = [];
		assert.deepEqual(await workerApi.searchMessages('no-such-term'), []);

		// Capability check: older WASM bundle without searchMessages returns null so wasm.ts falls back.
		exposeSearchMethod = false;
		assert.equal(await workerApi.searchMessages('quasar'), null);
	});

	it('falls back to loaded messages on older clients, handles blank-query and signed-out, and respects supported zero hits', async (t) => {
		let workerApi!: WorkerApi;
		let exposeSearchMethod = false;
		let workerRawHits: unknown[] = [];
		const recordedQueries: string[] = [];

		const mockClient: Record<string, unknown> = {
			accountDid: () => 'did:plc:fallbackuser',
			accountDidHash: () => 'bb'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			close: () => {}
		};
		Object.defineProperty(mockClient, 'searchMessages', {
			configurable: true,
			get() {
				if (!exposeSearchMethod) return undefined;
				return (query: string) => {
					recordedQueries.push(query);
					return workerRawHits;
				};
			}
		});

		Object.assign(globalThis, {
			catmosFallbackSearchBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosFallbackSearchBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosFallbackSearchBindings.client };'
		};
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				const source = modules[specifier];
				return source
					? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
					: nextResolve(specifier, context);
			}
		});

		const loadedRoomMessages: Message[] = [
			loadedMessage({
				id: 'loaded-older',
				conversationId: 'convo-loaded',
				senderDid: 'did:plc:alice',
				content: 'Earlier lantern note in loaded room',
				timestamp: '2026-12-20T10:00:00.000Z',
				sequenceNumber: 1
			}),
			loadedMessage({
				id: 'loaded-newer',
				conversationId: 'convo-loaded',
				senderDid: 'did:plc:bob',
				content: 'Latest LANTERN update in loaded room',
				timestamp: '2026-12-20T14:00:00.000Z',
				sequenceNumber: 2
			})
		];

		t.after(() => {
			__setWorkerFactoryForTests(null);
			messages.reset();
			conversations.reset();
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosFallbackSearchBindings');
		});

		await import(`../src/lib/mls-worker.ts?fallback=${Date.now()}`);

		__setWorkerFactoryForTests(() => ({
			worker: {
				...workerApi,
				getMessages: async (cid: string) => (cid === 'convo-loaded' ? loadedRoomMessages : [])
			} as unknown as Remote<WorkerApi>
		}));

		// Load a real message window into the store and populate conversation metadata.
		messages.reset();
		conversations.reset();
		messages.setAccount('did:plc:fallbackuser');
		await messages.load('convo-loaded');
		conversations.upsertAwaitingConversation('convo-loaded', 'Loaded Room');

		// Signed-out state (unifiedClient not opened yet): returns [] even though messages are loaded.
		assert.deepEqual(await searchMessages('lantern'), []);

		// Open an older client that does NOT export WasmMlsClient.searchMessages.
		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:fallbackuser',
			deviceId: '00000000-0000-4000-8000-000000000002',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'dd'.repeat(32),
			authToken: 'token-fallback'
		});

		// Blank / whitespace query returns [] even when loaded messages exist.
		assert.deepEqual(await searchMessages(''), []);
		assert.deepEqual(await searchMessages('   \t\n '), []);

		// Older client without searchMessages falls back to loaded messages, sorted newest first.
		const fallbackHits = await searchMessages('lantern');
		assert.deepEqual(fallbackHits, [
			{
				messageId: 'loaded-newer',
				conversationId: 'convo-loaded',
				conversationName: 'Loaded Room',
				senderDid: 'did:plc:bob',
				content: 'Latest LANTERN update in loaded room',
				timestamp: '2026-12-20T14:00:00.000Z'
			},
			{
				messageId: 'loaded-older',
				conversationId: 'convo-loaded',
				conversationName: 'Loaded Room',
				senderDid: 'did:plc:alice',
				content: 'Earlier lantern note in loaded room',
				timestamp: '2026-12-20T10:00:00.000Z'
			}
		]);

		// Supported client returning zero hits must NOT fall back to loaded messages.
		exposeSearchMethod = true;
		workerRawHits = [];
		assert.deepEqual(await searchMessages('lantern'), []);
		assert.deepEqual(recordedQueries, ['lantern']);

		// Supported client returning hits uses worker results directly (including unopened rooms).
		const hitTs = Date.UTC(2026, 11, 21, 9, 0, 0);
		workerRawHits = [
			{
				messageId: 'msg-worker-77',
				conversationId: 'convo-unopened',
				conversationName: 'Archive Room',
				senderDid: 'did:plc:peer1',
				content: 'Worker hit from unopened room',
				createdAtMs: hitTs
			}
		];
		assert.deepEqual(await searchMessages('unopened'), [
			{
				messageId: 'msg-worker-77',
				conversationId: 'convo-unopened',
				conversationName: 'Archive Room',
				senderDid: 'did:plc:peer1',
				content: 'Worker hit from unopened room',
				timestamp: new Date(hitTs).toISOString()
			}
		]);

		// Signing out closes unifiedClient; search returns [] even with loaded messages still present.
		exposeSearchMethod = false;
		await workerApi.closeUnifiedClient();
		assert.deepEqual(await searchMessages('lantern'), []);
	});

	it('supports case-insensitive, cross-room, beyond-50, newest-first, 100-hit-capped search in demo worker', async () => {
		const dataset = createDemoDataset();
		const unopenedRoomId = DEMO_CONVO_IDS.releases;
		const existing = dataset.messagesByConvo.get(unopenedRoomId) ?? [];
		const baseMs = Date.UTC(2026, 11, 1, 0, 0, 0);

		// Seed 115 matching messages in an unopened room so older entries sit well past 50.
		for (let i = 1; i <= 115; i += 1) {
			existing.push({
				id: `demo-cap-${String(i).padStart(3, '0')}`,
				conversationId: unopenedRoomId,
				senderDid: 'did:plc:maya0002',
				senderHandle: 'maya.catbird.blue',
				content: i === 5 ? 'DeepPageNeedle buried at index 5' : `CapNeedle entry #${i}`,
				timestamp: new Date(baseMs + i * 1000).toISOString(),
				sequenceNumber: 1000 + i,
				status: 'delivered',
				isOwn: false,
				messageType: 'text'
			});
		}
		dataset.messagesByConvo.set(unopenedRoomId, existing);

		const factory = createDemoWorkerFactory(dataset);
		__setWorkerFactoryForTests(factory);
		messages.reset();

		try {
			assert.deepEqual(await searchMessages('   '), []);

			// Case-insensitive match buried beyond the first 50 messages in an unopened room.
			const deepHits = await searchMessages('deeppageneedle');
			assert.equal(deepHits.length, 1);
			assert.equal(deepHits[0].messageId, 'demo-cap-005');
			assert.equal(deepHits[0].conversationId, unopenedRoomId);

			// 100-hit cap, sorted newest first.
			const capHits = await searchMessages('CAPNEEDLE');
			assert.equal(capHits.length, 100);
			assert.equal(capHits[0].messageId, 'demo-cap-115');
			assert.equal(capHits[99].messageId, 'demo-cap-016');
			assert.ok(
				new Date(capHits[0].timestamp).getTime() > new Date(capHits[99].timestamp).getTime()
			);
		} finally {
			__setWorkerFactoryForTests(null);
		}
	});
});
