import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import type { Message } from '../src/lib/tauri.ts';
import {
	createRequestConsentGate,
	REQUEST_CONSENT_COOLDOWN_MS,
	shouldRefreshConversationMessages
} from '../src/lib/background-refresh-gate.ts';
import {
	captureRoomSnapshots,
	diffChangedRooms,
	type RawConversationRow,
	type RoomSnapshot
} from '../src/lib/worker-room-snapshot.ts';
import { conversations } from '../src/lib/stores/conversations.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { __setWorkerFactoryForTests, clearBrowserAuth } from '../src/lib/wasm.ts';

interface MockMessageRow {
	message_id: string;
	conversation_id: string;
	seq: number;
	sender_did: string;
	plaintext_json: string;
	created_at_ms: number;
	is_own: boolean;
}

describe('Scoped worker sync scans and gated background refreshes', () => {
	it('runs zero per-room listMessages queries on wildcard subscribe, scopes fetchNewMessages, and scans only dirty rooms on unscoped syncs', async (t) => {
		let workerApi!: WorkerApi;
		let listConversationsCalls = 0;
		const listMessagesCalls: Array<{ cid: string; limit: number }> = [];
		let syncConversationApplied = 1;
		let syncConversationShouldReject = false;
		let fullSyncApplied = 1;

		const roomCount = 100;
		const roomRows: Array<{
			conversation_id: string;
			updated_at_ms: number;
			unread_count: number;
			last_seq: number;
			epoch: number;
		}> = Array.from({ length: roomCount }, (_, i) => ({
			conversation_id: `room-${i}`,
			updated_at_ms: 1_700_000_000_000 + i * 1_000,
			unread_count: 0,
			last_seq: 5,
			epoch: 1
		}));

		const messagesByRoom = new Map<string, MockMessageRow[]>();
		for (let i = 0; i < roomCount; i += 1) {
			const cid = `room-${i}`;
			messagesByRoom.set(cid, [
				{
					message_id: `${cid}-m5`,
					conversation_id: cid,
					seq: 5,
					sender_did: 'did:plc:alice',
					plaintext_json: JSON.stringify({ messageType: 'text', text: `history in ${cid}` }),
					created_at_ms: 1_700_000_000_000 + i * 1_000,
					is_own: false
				}
			]);
		}
		// Include an existing zero-sequence history row in room-3 so retired-room fallback
		// reconciliation cannot mistake pre-existing seq=0 rows for newly applied messages.
		messagesByRoom.get('room-3')!.push({
			message_id: 'room-3-legacy-m0',
			conversation_id: 'room-3',
			seq: 0,
			sender_did: 'did:plc:alice',
			plaintext_json: JSON.stringify({
				messageType: 'text',
				text: 'legacy zero-seq history in room-3'
			}),
			created_at_ms: 1_699_999_000_000,
			is_own: false
		});

		const mockClient = {
			accountDid: () => 'did:plc:multiroom1',
			accountDidHash: () => 'dd'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listConversations: () => {
				listConversationsCalls += 1;
				return roomRows.map((r) => ({ ...r }));
			},
			listMessages: (cid: string, _before: unknown, limit: number) => {
				listMessagesCalls.push({ cid, limit });
				return (messagesByRoom.get(cid) ?? []).slice(0, limit);
			},
			advanceReadState: async () => ({ readThroughSeq: 0 }),
			syncConversation: async () => {
				if (syncConversationShouldReject) {
					throw new Error('targeted sync failed');
				}
				return syncConversationApplied;
			},
			sync: async () => fullSyncApplied,
			close: () => {}
		};

		Object.assign(globalThis, {
			catmosScopedSyncTestBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosScopedSyncTestBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosScopedSyncTestBindings.client };'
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
			Reflect.deleteProperty(globalThis, 'catmosScopedSyncTestBindings');
			if (workerApi) {
				workerApi.unsubscribe('*');
				await workerApi.closeUnifiedClient();
			}
		});

		await import(`../src/lib/mls-worker.ts?scoped-sync=${Date.now()}`);
		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:multiroom1',
			deviceId: '00000000-0000-4000-8000-000000000002',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'ee'.repeat(32),
			authToken: 'token-scoped'
		});

		const receivedMessages: Array<{ id: string; conversationId: string; sequenceNumber: number }> =
			[];
		const receivedEvents: unknown[] = [];

		// 1. Wildcard subscribe('*') on 100 local rooms runs 1 listConversations and 0 listMessages
		listConversationsCalls = 0;
		listMessagesCalls.length = 0;
		await workerApi.subscribe(
			'*',
			(m) =>
				receivedMessages.push(m as { id: string; conversationId: string; sequenceNumber: number }),
			(e) => receivedEvents.push(e),
			() => {}
		);
		assert.equal(
			listConversationsCalls,
			1,
			'wildcard subscribe must execute at most one listConversations query'
		);
		assert.equal(
			listMessagesCalls.length,
			0,
			'wildcard subscribe must execute zero per-room listMessages queries'
		);

		// 2. Targeted fetchNewMessages(convoId) notifies storageChanged(convoId) and scans only convoId
		listConversationsCalls = 0;
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;

		const room7Rows = messagesByRoom.get('room-7')!;
		room7Rows.unshift({
			message_id: 'room-7-m6',
			conversation_id: 'room-7',
			seq: 6,
			sender_did: 'did:plc:bob',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'targeted sync msg' }),
			created_at_ms: 1_700_009_000_000,
			is_own: false
		});
		roomRows[7] = {
			...roomRows[7],
			updated_at_ms: 1_700_009_000_000,
			unread_count: 1,
			last_seq: 6
		};

		syncConversationApplied = 1;
		await workerApi.fetchNewMessages('room-7');
		assert.equal(
			listConversationsCalls,
			0,
			'targeted fetchNewMessages must not trigger an unscoped listConversations scan'
		);
		assert.ok(
			listMessagesCalls.every((c) => c.cid === 'room-7'),
			`targeted fetchNewMessages must only read room-7; saw ${JSON.stringify(listMessagesCalls)}`
		);
		assert.deepEqual(receivedEvents, [{ type: 'messagesChanged', conversationId: 'room-7' }]);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-7-m6'],
			'only the new message above initial last_seq baseline must be emitted'
		);

		// 3. Unscoped storageChanged(undefined) after 1 room changes scans ONLY the changed room(s)
		// First run an unscoped sync with room-42 changed (and room-7 snapshot catches up once)
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;

		const room42Rows = messagesByRoom.get('room-42')!;
		room42Rows.unshift({
			message_id: 'room-42-m6',
			conversation_id: 'room-42',
			seq: 6,
			sender_did: 'did:plc:carol',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'dirty room 42 msg' }),
			created_at_ms: 1_700_010_000_000,
			is_own: false
		});
		roomRows[42] = {
			...roomRows[42],
			updated_at_ms: 1_700_010_000_000,
			unread_count: 1,
			last_seq: 6
		};

		fullSyncApplied = 1;
		await workerApi.syncUnified();
		assert.deepEqual(
			listMessagesCalls.map((c) => c.cid).sort(),
			['room-42', 'room-7'],
			'unscoped sync must scan only rooms whose snapshot changed since last snapshot'
		);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-42-m6'],
			'room-7-m6 must not be re-emitted and room-42-m6 must be emitted'
		);
		assert.deepEqual(receivedEvents, [{ type: 'messagesChanged' }]);

		// 4. Subsequent unscoped sync with only room-99 changed scans ONLY room-99 (1 of 100)
		listMessagesCalls.length = 0;
		receivedMessages.length = 0;
		const room99Rows = messagesByRoom.get('room-99')!;
		room99Rows.unshift({
			message_id: 'room-99-m6',
			conversation_id: 'room-99',
			seq: 6,
			sender_did: 'did:plc:dave',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'dirty room 99 msg' }),
			created_at_ms: 1_700_011_000_000,
			is_own: false
		});
		roomRows[99] = {
			...roomRows[99],
			updated_at_ms: 1_700_011_000_000,
			unread_count: 1,
			last_seq: 6
		};

		await workerApi.syncUnified();
		assert.deepEqual(
			listMessagesCalls.map((c) => c.cid),
			['room-99'],
			'unscoped sync with 1 changed room must call listMessages only for that 1 room'
		);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-99-m6']
		);

		// 5. Unscoped sync when no room metadata changed calls listMessages 0 times
		listMessagesCalls.length = 0;
		receivedMessages.length = 0;
		await workerApi.syncUnified();
		assert.equal(listMessagesCalls.length, 0, 'unscoped sync with 0 dirty rooms scans 0 rooms');

		// 6. Rejected targeted sync falls back to unscoped storageChanged(undefined)
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;
		const room15Rows = messagesByRoom.get('room-15')!;
		room15Rows.unshift({
			message_id: 'room-15-m6',
			conversation_id: 'room-15',
			seq: 6,
			sender_did: 'did:plc:eve',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'partial commit' }),
			created_at_ms: 1_700_012_000_000,
			is_own: false
		});
		roomRows[15] = {
			...roomRows[15],
			updated_at_ms: 1_700_012_000_000,
			unread_count: 1,
			last_seq: 6
		};
		syncConversationShouldReject = true;
		await workerApi.fetchNewMessages('room-7');
		assert.deepEqual(
			receivedEvents,
			[{ type: 'messagesChanged' }],
			'rejected targeted sync must emit unscoped messagesChanged for full-account reconciliation'
		);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-15-m6'],
			'rejected targeted sync must still surface changed rooms via unscoped diff'
		);

		// 7. Unknown target succeeding with applied=1 (WASM sync_conversation_impl fallback to sync_impl)
		// must fall back to unscoped notification and surface messages applied to other rooms.
		syncConversationShouldReject = false;
		syncConversationApplied = 1;
		listConversationsCalls = 0;
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;
		room7Rows.unshift({
			message_id: 'room-7-m7',
			conversation_id: 'room-7',
			seq: 7,
			sender_did: 'did:plc:frank',
			plaintext_json: JSON.stringify({
				messageType: 'text',
				text: 'applied via unknown-room fallback'
			}),
			created_at_ms: 1_700_013_000_000,
			is_own: false
		});
		roomRows[7] = {
			...roomRows[7],
			updated_at_ms: 1_700_013_000_000,
			unread_count: 2,
			last_seq: 7
		};
		await workerApi.fetchNewMessages('unknown-room');
		assert.equal(
			listConversationsCalls,
			1,
			'unknown-room fallback must trigger one unscoped listConversations diff'
		);
		assert.deepEqual(
			receivedEvents,
			[{ type: 'messagesChanged' }],
			'unknown-room fallback must emit unscoped messagesChanged'
		);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-7-m7'],
			'unknown-room fallback must surface newly applied messages in other rooms'
		);
		assert.deepEqual(
			listMessagesCalls.map((c) => c.cid).filter((cid) => cid !== 'unknown-room'),
			['room-7'],
			'unknown-room fallback must only scan dirty rooms rather than all 100 rooms'
		);

		// 8. Known but retired target succeeding with applied=1 (WASM sync_conversation_impl fallback
		// to sync_impl) applies a message to another room while the target room has no new messages;
		// worker must fall back to unscoped notification and surface the affected room.
		syncConversationApplied = 1;
		listConversationsCalls = 0;
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;
		const room22Rows = messagesByRoom.get('room-22')!;
		room22Rows.unshift({
			message_id: 'room-22-m6',
			conversation_id: 'room-22',
			seq: 6,
			sender_did: 'did:plc:grace',
			plaintext_json: JSON.stringify({
				messageType: 'text',
				text: 'applied via retired-room fallback'
			}),
			created_at_ms: 1_700_014_000_000,
			is_own: false
		});
		roomRows[22] = {
			...roomRows[22],
			updated_at_ms: 1_700_014_000_000,
			unread_count: 1,
			last_seq: 6
		};
		await workerApi.fetchNewMessages('room-3');
		assert.equal(
			listConversationsCalls,
			1,
			'retired-room fallback must trigger one unscoped listConversations diff'
		);
		assert.deepEqual(
			receivedEvents,
			[{ type: 'messagesChanged' }],
			'retired-room fallback must emit unscoped messagesChanged'
		);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-22-m6'],
			'retired-room fallback must surface newly applied messages in other rooms'
		);

		// 9. Known retired target rejoined alongside another room (applied=2, target gains 1 message
		// and another room gains 1 message) must also fall back to unscoped notification so both rooms surface.
		syncConversationApplied = 2;
		listConversationsCalls = 0;
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;
		const room3Rows = messagesByRoom.get('room-3')!;
		room3Rows.unshift({
			message_id: 'room-3-m6',
			conversation_id: 'room-3',
			seq: 6,
			sender_did: 'did:plc:heidi',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'rejoined target room msg' }),
			created_at_ms: 1_700_015_000_000,
			is_own: false
		});
		roomRows[3] = {
			...roomRows[3],
			updated_at_ms: 1_700_015_000_000,
			unread_count: 1,
			last_seq: 6
		};
		const room23Rows = messagesByRoom.get('room-23')!;
		room23Rows.unshift({
			message_id: 'room-23-m6',
			conversation_id: 'room-23',
			seq: 6,
			sender_did: 'did:plc:ivan',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'sibling room msg' }),
			created_at_ms: 1_700_015_000_000,
			is_own: false
		});
		roomRows[23] = {
			...roomRows[23],
			updated_at_ms: 1_700_015_000_000,
			unread_count: 1,
			last_seq: 6
		};
		await workerApi.fetchNewMessages('room-3');
		assert.equal(
			listConversationsCalls,
			1,
			'multi-room fallback with existing zero-seq history must still trigger unscoped listConversations diff'
		);
		assert.deepEqual(
			receivedEvents,
			[{ type: 'messagesChanged' }],
			'multi-room fallback where target accounts for fewer than applied entries must emit unscoped messagesChanged'
		);
		assert.deepEqual(
			receivedMessages
				.filter((m) => m.sequenceNumber > 0)
				.map((m) => m.id)
				.sort(),
			['room-23-m6', 'room-3-m6'],
			'both the target room and sibling room messages must reach the listener'
		);

		// 10. Known active room with existing zero-seq history still uses scoped fast path when
		// its newly applied sequenced messages account for `applied`.
		syncConversationApplied = 1;
		listConversationsCalls = 0;
		listMessagesCalls.length = 0;
		receivedEvents.length = 0;
		receivedMessages.length = 0;
		room3Rows.unshift({
			message_id: 'room-3-m7',
			conversation_id: 'room-3',
			seq: 7,
			sender_did: 'did:plc:judy',
			plaintext_json: JSON.stringify({ messageType: 'text', text: 'active room fast path msg' }),
			created_at_ms: 1_700_016_000_000,
			is_own: false
		});
		roomRows[3] = {
			...roomRows[3],
			updated_at_ms: 1_700_016_000_000,
			unread_count: 2,
			last_seq: 7
		};
		await workerApi.fetchNewMessages('room-3');
		assert.equal(
			listConversationsCalls,
			0,
			'known active room fast path must not trigger an unscoped listConversations scan'
		);
		assert.ok(
			listMessagesCalls.every((c) => c.cid === 'room-3'),
			`known active room fast path must only read room-3; saw ${JSON.stringify(listMessagesCalls)}`
		);
		assert.deepEqual(receivedEvents, [{ type: 'messagesChanged', conversationId: 'room-3' }]);
		assert.deepEqual(
			receivedMessages.map((m) => m.id),
			['room-3-m7'],
			'known active room fast path must emit the newly applied message'
		);
	});

	it('diffs room snapshots accurately including new rooms, removed rooms, and minimal rows', () => {
		const snapshots = new Map<string, RoomSnapshot>();
		const initialRows: RawConversationRow[] = [
			{ conversation_id: 'a', updated_at_ms: 1000, unread_count: 0, last_seq: 2, epoch: 1 },
			{ conversation_id: 'b', updated_at_ms: 2000, unread_count: 0, last_seq: 4, epoch: 1 }
		];
		const seqs = captureRoomSnapshots(initialRows, snapshots);
		assert.equal(seqs.get('a'), 2);
		assert.equal(seqs.get('b'), 4);

		// No changes -> empty diff
		assert.deepEqual(diffChangedRooms(initialRows, snapshots), []);

		// Only unread_count changed on 'b', plus new room 'c', while 'a' was removed
		const nextRows: RawConversationRow[] = [
			{ conversation_id: 'b', updated_at_ms: 2000, unread_count: 1, last_seq: 4, epoch: 1 },
			{ conversation_id: 'c', updated_at_ms: 3000, unread_count: 1, last_seq: 1, epoch: 0 }
		];
		assert.deepEqual(diffChangedRooms(nextRows, snapshots), ['b', 'c']);
		assert.equal(snapshots.has('a'), false, 'removed rooms must be pruned from snapshot map');

		// Minimal rows without comparable metadata always scan conservatively
		const minimalSnapshots = new Map<string, RoomSnapshot>();
		captureRoomSnapshots([{ conversation_id: 'min-1' }], minimalSnapshots);
		assert.deepEqual(diffChangedRooms([{ conversation_id: 'min-1' }], minimalSnapshots), ['min-1']);
	});

	it('gates background room refreshes without blocking sidebar activity or subsequent room switch load', async (t) => {
		const getMessagesCalls: Array<{ cid: string; markRead: boolean }> = [];
		const storedByRoom = new Map<string, Message[]>([
			[
				'room-active',
				[
					{
						id: 'active-1',
						conversationId: 'room-active',
						senderDid: 'did:plc:alice',
						senderHandle: 'alice',
						content: 'Active room message',
						timestamp: '2026-12-28T10:00:00.000Z',
						sequenceNumber: 1,
						status: 'delivered',
						messageType: 'text'
					}
				]
			],
			[
				'room-bg',
				[
					{
						id: 'bg-1',
						conversationId: 'room-bg',
						senderDid: 'did:plc:bob',
						senderHandle: 'bob',
						content: 'Background message while unopened',
						timestamp: '2026-12-28T10:01:00.000Z',
						sequenceNumber: 1,
						status: 'delivered',
						messageType: 'text'
					}
				]
			]
		]);

		__setWorkerFactoryForTests(() => ({
			worker: {
				getMessages: async (cid: string, _before?: string, markRead = true) => {
					getMessagesCalls.push({ cid, markRead });
					return [...(storedByRoom.get(cid) ?? [])];
				}
			} as never
		}));
		t.after(() => {
			clearBrowserAuth();
			__setWorkerFactoryForTests(null);
			conversations.reset();
			messages.reset();
		});

		messages.setAccount('did:plc:me');
		conversations.setItems(
			[
				{
					id: 'room-active',
					displayName: 'Active',
					members: ['did:plc:me', 'did:plc:alice'],
					unreadCount: 0,
					isGroup: false
				},
				{
					id: 'room-bg',
					displayName: 'Background',
					members: ['did:plc:me', 'did:plc:bob'],
					unreadCount: 0,
					isGroup: false
				}
			],
			'room-active'
		);

		// Open active room -> hydrates only room-active
		await messages.load('room-active');
		assert.deepEqual(getMessagesCalls, [{ cid: 'room-active', markRead: true }]);
		assert.equal(get(messages).byConversation.has('room-bg'), false);

		// Incoming message for unopened background room must be gated out from refreshLocal
		assert.equal(
			shouldRefreshConversationMessages(
				'room-bg',
				get(conversations).selectedId,
				get(messages).byConversation
			),
			false,
			'unopened background room must not trigger refreshLocal'
		);
		// Selected room and already-cached rooms remain eligible
		assert.equal(
			shouldRefreshConversationMessages(
				'room-active',
				get(conversations).selectedId,
				get(messages).byConversation
			),
			true
		);

		// Sidebar preview and unread badge still update for background room with 0 getMessages calls
		getMessagesCalls.length = 0;
		conversations.applyMessageActivity('room-bg', {
			text: 'Background message while unopened',
			timestamp: '2026-12-28T10:01:00.000Z',
			isOwn: false,
			isSelected: get(conversations).selectedId === 'room-bg'
		});
		const bgRoom = get(conversations).items.find((c) => c.id === 'room-bg')!;
		assert.equal(bgRoom.lastMessage, 'Background message while unopened');
		assert.equal(bgRoom.unreadCount, 1);
		assert.equal(getMessagesCalls.length, 0);
		assert.equal(get(messages).byConversation.has('room-bg'), false);

		// Switching to room-bg loads its latest messages from OPFS and marks read
		conversations.select('room-bg');
		await messages.load('room-bg');
		assert.deepEqual(getMessagesCalls, [{ cid: 'room-bg', markRead: true }]);
		const loadedBg = get(messages).byConversation.get('room-bg') ?? [];
		assert.deepEqual(
			loadedBg.map((m) => m.id),
			['bg-1']
		);
	});

	it('throttles direct request reloads for bursts in known rooms while allowing unscoped syncs, unknown rooms, and cooldown expiry', () => {
		const gate = createRequestConsentGate(REQUEST_CONSENT_COOLDOWN_MS);
		const known = new Set(['room-1', 'room-2']);

		// First event at t=100_000 passes
		assert.equal(gate.shouldRefresh('room-1', known, 100_000), true);
		// Burst of messagesChanged events for known rooms within cooldown is suppressed
		assert.equal(gate.shouldRefresh('room-1', known, 100_050), false);
		assert.equal(gate.shouldRefresh('room-2', known, 105_000), false);
		assert.equal(gate.shouldRefresh('room-1', known, 129_999), false);

		// Unknown conversation ID bypasses throttle immediately
		assert.equal(gate.shouldRefresh('room-new-dm', known, 110_000), true);
		// Cooldown resets after unknown-room refresh
		assert.equal(gate.shouldRefresh('room-1', known, 120_000), false);

		// Unscoped sync (null / undefined) bypasses throttle immediately
		assert.equal(gate.shouldRefresh(null, known, 125_000), true);
		assert.equal(gate.shouldRefresh(undefined, known, 126_000), true);

		// After cooldown expires from last refresh (126_000 + 30_000), known room refreshes again
		assert.equal(gate.shouldRefresh('room-1', known, 155_999), false);
		assert.equal(gate.shouldRefresh('room-1', known, 156_000), true);

		// Reset clears throttle state
		gate.reset();
		assert.equal(gate.shouldRefresh('room-1', known, 156_001), true);
	});

	it('wires background refresh gating and request consent throttling in +page.svelte without altering Tauri listeners', () => {
		const testsDir = path.dirname(fileURLToPath(import.meta.url));
		const pageSrc = fs.readFileSync(path.resolve(testsDir, '../src/routes/+page.svelte'), 'utf8');
		assert.match(pageSrc, /shouldRefreshConversationMessages\(/);
		assert.match(pageSrc, /createRequestConsentGate\(/);
		assert.match(
			pageSrc,
			/refreshRequestConsent\(\{\s*conversationId:\s*changedId,\s*throttle:\s*true\s*\}\)/
		);
		// Tauri native platform-change listener still calls unthrottled refreshRequestConsent()
		assert.match(
			pageSrc,
			/if \(event === 'ConversationsUpdated'\) \{\s*refreshRequestConsent\(\);/
		);
	});
});
