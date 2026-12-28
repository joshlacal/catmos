import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { describe, it } from 'node:test';
import type { Remote } from 'comlink';

import { createDemoDataset, createDemoWorkerFactory, DEMO_CONVO_IDS } from '#lib/dev/fixtures.ts';
import type { WorkerApi } from '#lib/mls-worker.ts';
import { messages } from '#lib/stores/messages.ts';
import type { SearchHit } from '#lib/tauri.ts';
import { __setWorkerFactoryForTests, searchMessages } from '#lib/wasm.ts';

describe('OPFS web message search', () => {
	it('bridges unifiedClient.searchMessages in mls-worker.ts and handles blank/signed-out/unsupported states', async (t) => {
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

		// Signed-out / unopened client returns [] without throwing.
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

		// Capability check: older WASM bundle without searchMessages returns [] instead of throwing.
		exposeSearchMethod = false;
		assert.deepEqual(await workerApi.searchMessages('quasar'), []);
	});

	it('routes web searchMessages in wasm.ts through the worker instead of in-memory messages store', async () => {
		messages.reset();

		const workerQueries: string[] = [];
		const expectedHits: SearchHit[] = [
			{
				messageId: 'msg-opfs-77',
				conversationId: 'convo-never-opened',
				conversationName: 'Archive Room',
				senderDid: 'did:plc:peer1',
				content: 'Found deep in OPFS history',
				timestamp: '2026-12-20T12:00:00.000Z'
			}
		];

		__setWorkerFactoryForTests(() => ({
			worker: {
				searchMessages: async (query: string) => {
					workerQueries.push(query);
					return expectedHits;
				}
			} as unknown as Remote<WorkerApi>
		}));

		try {
			// Blank query short-circuits without calling the worker.
			assert.deepEqual(await searchMessages('   '), []);
			assert.equal(workerQueries.length, 0);

			// Returns OPFS worker hits even though messages.byConversation is completely empty.
			const hits = await searchMessages('OPFS history');
			assert.deepEqual(workerQueries, ['OPFS history']);
			assert.deepEqual(hits, expectedHits);
		} finally {
			__setWorkerFactoryForTests(null);
		}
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
