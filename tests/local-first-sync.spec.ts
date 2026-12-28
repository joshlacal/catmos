import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import type { Conversation, Message, PreparedImageUpload } from '../src/lib/tauri.ts';
import {
	computeMessageWindowLimit,
	MAX_MESSAGE_WINDOW_LIMIT,
	readMessageWindow,
	reconcileMessages
} from '../src/lib/message-window.ts';
import { conversations } from '../src/lib/stores/conversations.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { __setWorkerFactoryForTests, clearBrowserAuth } from '../src/lib/wasm.ts';

function makeMsg(seq: number, room = 'room-1', overrides: Partial<Message> = {}): Message {
	return {
		id: `msg-${room}-${seq}`,
		sequenceNumber: seq,
		conversationId: room,
		senderDid: 'did:plc:alice0001',
		senderHandle: 'alice.bsky.social',
		content: `message ${seq}`,
		timestamp: new Date(1_700_000_000_000 + seq * 1000).toISOString(),
		status: 'sent',
		isOwn: true,
		messageType: 'text',
		...overrides
	};
}

function makeConvo(id: string, name: string, lastMessage = 'hello'): Conversation {
	return {
		id,
		displayName: name,
		members: ['did:plc:alice0001', 'did:plc:bob0002'],
		lastMessage,
		lastMessageAt: new Date(1_700_000_000_000).toISOString(),
		unreadCount: 0,
		isGroup: false
	};
}

describe('Local-first store orchestration and incremental window sync', () => {
	it('hydrates sidebar from local SQLite first via getConversations(false) and runs background sync silently, while forceSync awaits network sync', async (t) => {
		const syncCalls: boolean[] = [];
		const bgSyncDeferred = Promise.withResolvers<Conversation[]>();
		const localItems = [makeConvo('c1', 'Local Room', 'cached preview')];
		const syncedItems = [
			makeConvo('c1', 'Local Room', 'synced preview'),
			makeConvo('c2', 'New Room', 'fresh arrival')
		];

		__setWorkerFactoryForTests(() => ({
			worker: {
				listConversations: async (sync = true) => {
					syncCalls.push(sync);
					if (!sync) return localItems;
					return bgSyncDeferred.promise;
				},
				listDirectRequests: async () => []
			} as never
		}));
		t.after(() => {
			conversations.reset();
			clearBrowserAuth();
			__setWorkerFactoryForTests(null);
		});

		conversations.reset();
		await conversations.load();

		// Local SQLite paint completes BEFORE network sync resolves.
		assert.equal(get(conversations).loading, false);
		assert.deepEqual(
			get(conversations).items.map((c) => [c.id, c.lastMessage]),
			[['c1', 'cached preview']]
		);
		assert.equal(syncCalls[0], false, 'initial load must call getConversations(false) first');

		// Background network sync updates changed rows silently when it completes.
		bgSyncDeferred.resolve(syncedItems);
		await new Promise((r) => setImmediate(r));
		assert.deepEqual(syncCalls, [false, true]);
		assert.deepEqual(
			get(conversations).items.map((c) => [c.id, c.lastMessage]),
			[
				['c1', 'synced preview'],
				['c2', 'fresh arrival']
			]
		);

		// Explicit forceSync awaits network sync directly.
		syncCalls.length = 0;
		const forcedDeferred = Promise.withResolvers<Conversation[]>();
		__setWorkerFactoryForTests(() => ({
			worker: {
				listConversations: async (sync = true) => {
					syncCalls.push(sync);
					return forcedDeferred.promise;
				},
				listDirectRequests: async () => []
			} as never
		}));
		const forcedPromise = conversations.load({ forceSync: true });
		assert.equal(get(conversations).loading, true);
		forcedDeferred.resolve([makeConvo('c3', 'Forced Room', 'manual refresh')]);
		await forcedPromise;
		assert.deepEqual(syncCalls, [true]);
		assert.deepEqual(
			get(conversations).items.map((c) => c.id),
			['c3']
		);

		// Boolean sync argument compatibility with #117 (e.g. conversations.load(false) local-only).
		syncCalls.length = 0;
		__setWorkerFactoryForTests(() => ({
			worker: {
				listConversations: async (sync = true) => {
					syncCalls.push(sync);
					return [makeConvo('c4', 'Local Only Room', 'no bg sync')];
				},
				listDirectRequests: async () => []
			} as never
		}));
		await conversations.load(false);
		await new Promise((r) => setImmediate(r));
		assert.deepEqual(
			syncCalls,
			[false],
			'conversations.load(false) must perform local-only read without background sync'
		);
		assert.deepEqual(
			get(conversations).items.map((c) => c.id),
			['c4']
		);
	});

	it('skips redundant fetchFromServer on room switches when WS is connected and room sync is fresh', async (t) => {
		const fetchedRooms: string[] = [];
		__setWorkerFactoryForTests(() => ({
			worker: {
				getMessages: async (cid: string) => [makeMsg(1, cid)],
				fetchNewMessages: async (cid: string) => {
					fetchedRooms.push(cid);
					return [makeMsg(1, cid), makeMsg(2, cid)];
				}
			} as never
		}));
		t.after(() => {
			messages.reset();
			__setWorkerFactoryForTests(null);
		});

		messages.setAccount('did:plc:switchuser');

		// First visit to Room A and Room B: not yet synced -> shouldFetchFromServer is true.
		assert.equal(messages.shouldFetchFromServer('room-a', true), true);
		await messages.load('room-a');
		await messages.fetchFromServer('room-a');

		assert.equal(messages.shouldFetchFromServer('room-b', true), true);
		await messages.load('room-b');
		await messages.fetchFromServer('room-b');

		assert.deepEqual(fetchedRooms, ['room-a', 'room-b']);

		// Switching between Room A and Room B while WS is connected -> 0 additional fetchNewMessages calls.
		fetchedRooms.length = 0;
		for (const cid of ['room-a', 'room-b', 'room-a', 'room-b']) {
			await messages.load(cid);
			if (messages.shouldFetchFromServer(cid, true)) {
				await messages.fetchFromServer(cid);
			}
		}
		assert.deepEqual(
			fetchedRooms,
			[],
			'switching between synced rooms with open WS must skip fetchNewMessages'
		);

		// When WS is disconnected, recovery fetch is still required.
		assert.equal(messages.shouldFetchFromServer('room-a', false), true);

		// When staleness window expires, fetch is required again.
		messages.markRoomSynced('room-a', Date.now() - 120_000);
		assert.equal(messages.shouldFetchFromServer('room-a', true), true);
	});

	it('refreshes a 5-page-deep scrolled room in a single bounded worker getMessages RPC and enforces MAX_MESSAGE_WINDOW_LIMIT', async (t) => {
		const totalRows = Array.from({ length: 250 }, (_, i) => makeMsg(i + 1, 'deep-room'));
		const rpcCalls: Array<{ before?: string; limit?: number }> = [];

		__setWorkerFactoryForTests(() => ({
			worker: {
				getMessages: async (_cid: string, before?: string, _markRead?: boolean, limit = 50) => {
					rpcCalls.push({ before, limit });
					const beforeSeq = before ? Number(before) : Infinity;
					return totalRows.filter((m) => m.sequenceNumber! < beforeSeq).slice(-limit);
				}
			} as never
		}));
		t.after(() => {
			messages.reset();
			__setWorkerFactoryForTests(null);
		});

		messages.setAccount('did:plc:deepuser');
		// Seed 5 pages (250 messages) into the room cache.
		messages.setConversationMessages('deep-room', totalRows, true);

		// Add 2 new messages in storage and refresh the scrolled room.
		totalRows.push(makeMsg(251, 'deep-room'), makeMsg(252, 'deep-room'));
		rpcCalls.length = 0;
		await messages.refreshLocal('deep-room');

		assert.equal(
			rpcCalls.length,
			1,
			`expected 1 bounded getMessages RPC for 5-page-deep room, saw ${rpcCalls.length}: ${JSON.stringify(rpcCalls)}`
		);
		assert.equal(rpcCalls[0].before, undefined);
		assert.ok(
			(rpcCalls[0].limit ?? 0) >= 252 && (rpcCalls[0].limit ?? 0) <= MAX_MESSAGE_WINDOW_LIMIT
		);
		assert.equal(get(messages).byConversation.get('deep-room')?.length, 252);

		// Very deep scrollback (e.g. 1200 rows) must be capped at MAX_MESSAGE_WINDOW_LIMIT.
		const huge = Array.from({ length: 1200 }, (_, i) => makeMsg(i + 1, 'huge-room'));
		assert.equal(computeMessageWindowLimit(huge), MAX_MESSAGE_WINDOW_LIMIT);

		let olderCalls = 0;
		const firstPage = huge.slice(-MAX_MESSAGE_WINDOW_LIMIT);
		const capped = await readMessageWindow(huge, firstPage, async () => {
			olderCalls += 1;
			return [];
		});
		assert.equal(
			olderCalls,
			0,
			'window already at MAX_MESSAGE_WINDOW_LIMIT must not call readOlder'
		);
		assert.equal(capped.length, MAX_MESSAGE_WINDOW_LIMIT);
	});

	it('retains loaded prefix outside the 500-row fetched range and preserves scroll anchor and pagination state (600 -> 602 regression)', async (t) => {
		const initial600 = Array.from({ length: 600 }, (_, i) => makeMsg(i + 1, 'scrollback-room'));
		const storage = [
			...initial600,
			makeMsg(601, 'scrollback-room'),
			makeMsg(602, 'scrollback-room')
		];

		// 1. Direct helper flow: computeMessageWindowLimit -> readMessageWindow -> reconcileMessages
		const limit = computeMessageWindowLimit(initial600);
		assert.equal(limit, MAX_MESSAGE_WINDOW_LIMIT);

		let olderCalls = 0;
		const firstPage = storage.slice(-limit);
		const stored = await readMessageWindow(initial600, firstPage, async () => {
			olderCalls += 1;
			return [];
		});
		assert.equal(olderCalls, 0, 'worker read must stay bounded at MAX_MESSAGE_WINDOW_LIMIT');
		assert.equal(stored.length, MAX_MESSAGE_WINDOW_LIMIT);
		assert.equal(stored[0].sequenceNumber, 103);

		const reconciled = reconcileMessages(initial600, stored);
		assert.equal(reconciled.length, 602, 'must retain all 602 rows instead of dropping 1..102');
		assert.equal(reconciled[0].sequenceNumber, 1);
		assert.equal(reconciled[101].sequenceNumber, 102);
		assert.equal(reconciled[102].sequenceNumber, 103);
		assert.equal(reconciled[601].sequenceNumber, 602);
		// Scroll anchor stability: object identity is preserved for the retained prefix (1..102).
		for (let i = 0; i < 102; i += 1) {
			assert.strictEqual(reconciled[i], initial600[i]);
		}

		// Rows deleted *inside* the fetched range are still removed while the older prefix is retained.
		const storageWithDeletion = storage.filter((m) => m.sequenceNumber !== 150);
		const storedWithDeletion = storageWithDeletion.slice(-MAX_MESSAGE_WINDOW_LIMIT);
		const reconciledAfterDelete = reconcileMessages(initial600, storedWithDeletion);
		assert.equal(reconciledAfterDelete[0].sequenceNumber, 1);
		assert.equal(
			reconciledAfterDelete.some((m) => m.sequenceNumber === 150),
			false,
			'deleted row inside the fetched window must not be resurrected'
		);

		// 2. Full store flow: refreshLocal + load + loadOlder preserve prefix and pagination state.
		const rpcCalls: Array<{ before?: string; limit?: number }> = [];
		__setWorkerFactoryForTests(() => ({
			worker: {
				getMessages: async (_cid: string, before?: string, _markRead?: boolean, reqLimit = 50) => {
					rpcCalls.push({ before, limit: reqLimit });
					const beforeSeq = before ? Number(before) : Infinity;
					return storage.filter((m) => m.sequenceNumber! < beforeSeq).slice(-reqLimit);
				}
			} as never
		}));
		t.after(() => {
			messages.reset();
			__setWorkerFactoryForTests(null);
		});

		messages.setAccount('did:plc:scrollbackuser');
		// Case A: hasMore = false (user already paginated all the way to seq 1).
		messages.setConversationMessages('scrollback-room', initial600, false);
		await messages.refreshLocal('scrollback-room');
		assert.equal(rpcCalls.length, 1);
		assert.equal(rpcCalls[0].limit, MAX_MESSAGE_WINDOW_LIMIT);
		const afterRefresh = get(messages).byConversation.get('scrollback-room') ?? [];
		assert.equal(afterRefresh.length, 602);
		assert.equal(afterRefresh[0].sequenceNumber, 1);
		assert.equal(afterRefresh[601].sequenceNumber, 602);
		assert.strictEqual(afterRefresh[0], initial600[0]);
		assert.equal(
			get(messages).hasMoreByConversation.get('scrollback-room'),
			false,
			'refreshLocal must preserve hasMore=false pagination state'
		);

		// Re-opening the room (messages.load) must also retain prefix and preserve hasMore=false.
		await messages.load('scrollback-room');
		assert.equal(get(messages).byConversation.get('scrollback-room')?.length, 602);
		assert.equal(
			get(messages).hasMoreByConversation.get('scrollback-room'),
			false,
			'messages.load must preserve hasMore=false when prefix is retained'
		);

		// Case B: hasMore = true (older history still exists before the loaded prefix).
		messages.setConversationMessages('scrollback-room', initial600, true);
		await messages.refreshLocal('scrollback-room');
		assert.equal(get(messages).byConversation.get('scrollback-room')?.length, 602);
		assert.equal(get(messages).byConversation.get('scrollback-room')?.[0].sequenceNumber, 1);
		assert.equal(get(messages).hasMoreByConversation.get('scrollback-room'), true);

		// loadOlder must paginate from before seq 1 (the retained prefix head), not seq 103.
		rpcCalls.length = 0;
		await messages.loadOlder('scrollback-room');
		assert.equal(rpcCalls.length, 1);
		assert.equal(rpcCalls[0].before, '1');
	});

	it('reconciles text, image, and voice sends in place without uncoalesced local refresh and preserves image localUrl', async (t) => {
		let getMessagesCalls = 0;
		__setWorkerFactoryForTests(() => ({
			worker: {
				getMessages: async () => {
					getMessagesCalls += 1;
					return [];
				},
				sendMessage: async (cid: string, content: string) =>
					makeMsg(10, cid, { id: 'committed-text-10', content, status: 'sent' }),
				sendImage: async (cid: string, content: string) =>
					makeMsg(11, cid, {
						id: 'committed-image-11',
						content,
						messageType: 'image',
						image: {
							blobId: 'blob-img-1',
							keyB64: 'k',
							ivB64: 'i',
							sha256: 's',
							contentType: 'image/jpeg',
							size: 123,
							width: 100,
							height: 100
						}
					}),
				sendVoice: async (cid: string) =>
					makeMsg(12, cid, {
						id: 'committed-voice-12',
						content: '',
						messageType: 'voice',
						audio: {
							blobId: 'blob-voice-1',
							key: new Uint8Array([1]),
							iv: new Uint8Array([2]),
							sha256: 's',
							contentType: 'audio/webm;codecs=opus',
							size: 456,
							durationMs: 2500,
							waveform: [0.1, 0.5]
						}
					})
			} as never
		}));
		t.after(() => {
			messages.reset();
			__setWorkerFactoryForTests(null);
		});

		messages.setAccount('did:plc:sender');
		messages.setConversationMessages('room-send', [makeMsg(9, 'room-send')], false);

		await messages.send('room-send', 'hello in place');
		const upload: PreparedImageUpload = {
			data: new Uint8Array([1, 2, 3]),
			contentType: 'image/jpeg',
			width: 100,
			height: 100,
			altText: 'cat',
			previewUrl: 'blob:local-preview-url'
		};
		await messages.sendImage('room-send', 'look at this', upload);
		await messages.sendVoice('room-send', new Uint8Array([4, 5, 6]), 2500, [0.1, 0.5]);

		assert.equal(getMessagesCalls, 0, 'normal text/image/voice sends must emit 0 getMessages RPCs');
		const rows = get(messages).byConversation.get('room-send') ?? [];
		assert.deepEqual(
			rows.map((r) => r.id),
			['msg-room-send-9', 'committed-text-10', 'committed-image-11', 'committed-voice-12']
		);
		assert.equal(rows[2].image?.localUrl, 'blob:local-preview-url');
	});

	it('emits scoped conversationId on worker syncMessages when only one room changed', async (t) => {
		const roomRows: Record<
			string,
			Array<{ message_id: string; conversation_id: string; seq: number }>
		> = {
			'room-a': [{ message_id: 'a-1', conversation_id: 'room-a', seq: 1 }],
			'room-b': [{ message_id: 'b-1', conversation_id: 'room-b', seq: 1 }]
		};
		let workerApi!: WorkerApi;
		const mockClient = {
			accountDid: () => 'did:plc:scoped1',
			accountDidHash: () => 'aa'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listConversations: () => [{ conversation_id: 'room-a' }, { conversation_id: 'room-b' }],
			listMessages: (cid: string, _before: unknown, limit: number) =>
				(roomRows[cid] ?? []).slice(0, limit),
			flushLabyrinthQueue: async () => 0,
			sync: async () => {
				// Only room-a advances from seq 1 -> 2; room-b is unchanged.
				roomRows['room-a'] = [
					{ message_id: 'a-2', conversation_id: 'room-a', seq: 2 },
					{ message_id: 'a-1', conversation_id: 'room-a', seq: 1 }
				];
				return 1;
			},
			close: () => {}
		};

		Object.assign(globalThis, {
			catmosScopedTestBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient
			}
		});
		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosScopedTestBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosScopedTestBindings.client };'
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
			Reflect.deleteProperty(globalThis, 'catmosScopedTestBindings');
		});

		await import(`../src/lib/mls-worker.ts?scoped=${Date.now()}`);
		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:scoped1',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'bb'.repeat(32),
			authToken: 'token-1'
		});

		const events: Array<{ type: string; conversationId?: string }> = [];
		const incomingIds: string[] = [];
		await workerApi.subscribe(
			'*',
			(m) => incomingIds.push((m as { id: string }).id),
			(e) => events.push(e as { type: string; conversationId?: string }),
			() => {}
		);

		await workerApi.syncUnified();

		assert.deepEqual(incomingIds, ['a-2']);
		assert.deepEqual(events, [{ type: 'messagesChanged', conversationId: 'room-a' }]);

		workerApi.unsubscribe('*');
		await workerApi.closeUnifiedClient();
	});

	it('wires scoped subscribeGlobalEvents and WS-freshness gating in +page.svelte', () => {
		const testsDir = path.dirname(fileURLToPath(import.meta.url));
		const pageSrc = fs.readFileSync(path.resolve(testsDir, '../src/routes/+page.svelte'), 'utf8');
		assert.match(pageSrc, /const isCached = get\(messages\)\.byConversation\.has\(convoId\);/);
		assert.match(pageSrc, /if \(isSelected \|\| isCached\)/);
		assert.match(pageSrc, /messages\.markRoomDirty\(changedId\)/);
		assert.match(pageSrc, /messages\.shouldFetchFromServer\(selectedId, wsConnected\)/);
	});
});
