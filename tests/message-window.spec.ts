import assert from 'node:assert/strict';
import { test } from 'node:test';
import { get } from 'svelte/store';
import { readMessageWindow, readMessageWindowWithMeta } from '../src/lib/message-window.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { __setWorkerFactoryForTests, searchMessages } from '../src/lib/wasm.ts';
import type { Message } from '../src/lib/tauri.ts';

function row(seq: number, room = 'room'): Message {
	return {
		id: String(seq),
		sequenceNumber: seq,
		conversationId: room,
		senderDid: 'did:example:bob',
		senderHandle: 'bob',
		content: 'receipt-' + seq,
		timestamp: new Date(seq * 1000).toISOString(),
		status: 'sent'
	};
}

test('refresh reads past the first page through the oldest message on screen', async () => {
	const current = [row(2), row(10), row(70)];
	const stored = Array.from({ length: 120 }, (_, i) => row(i + 1)).filter(
		(m) => m.sequenceNumber !== 10
	);
	const page = (before: number) => stored.filter((m) => m.sequenceNumber! < before).slice(-50);
	const reads: string[] = [];
	const result = await readMessageWindow(current, page(Infinity), async (before) => {
		reads.push(before);
		return page(Number(before));
	});
	assert.deepEqual(reads, ['71', '21']);
	assert.equal(result.length, 119);
	assert.ok(result.some((m) => m.id === '2'));
	assert.ok(!result.some((m) => m.id === '10'));
});

test('open and background rooms, search, late reads and sends follow the committed store', async () => {
	const source = new Map([
		['a', [row(10, 'a'), row(12, 'a')]],
		['b', [row(10, 'b')]]
	]);
	let read: (room: string) => Promise<Message[]> = async (room) => source.get(room) ?? [];
	const sent = Promise.withResolvers<Message>();
	const marks: boolean[] = [];
	__setWorkerFactoryForTests(() => ({
		worker: {
			getMessages: (cid: string, _before: string, mark: boolean) => {
				marks.push(mark);
				return read(cid);
			},
			sendMessage: () => sent.promise
		} as never
	}));
	messages.setAccount('did:example:alice');
	await messages.load('a');
	await messages.load('b');
	assert.equal((await searchMessages('receipt-10')).length, 2);
	const lateRead = Promise.withResolvers<Message[]>();
	read = () => lateRead.promise;
	const loading = messages.refreshLocal('a');
	read = async (cid) => source.get(cid) ?? [];
	source.set('a', [row(12, 'a')]);
	source.set('b', []);
	await messages.refreshCached('a');
	lateRead.resolve([row(10, 'a')]);
	await loading;
	assert.deepEqual(
		get(messages)
			.byConversation.get('a')
			?.map((m) => m.id),
		['12']
	);
	// Requirement 7: inactive cached room 'b' is marked dirty and refreshes lazily on next selection.
	assert.equal(messages.isRoomDirty('b'), true);
	assert.deepEqual(
		get(messages)
			.byConversation.get('b')
			?.map((m) => m.id),
		['10']
	);
	assert.deepEqual(marks, [true, true, false, false]);
	await messages.load('b');
	assert.equal(messages.isRoomDirty('b'), false);
	assert.deepEqual(get(messages).byConversation.get('b'), []);
	assert.deepEqual(await searchMessages('receipt-10'), []);
	assert.deepEqual(marks, [true, true, false, false, true]);
	const pending = messages.send('a', 'local draft');
	await messages.refreshCached('a');
	assert.equal(
		get(messages)
			.byConversation.get('a')
			?.filter((m) => m.status === 'sending').length,
		1
	);
	messages.setAccount('did:example:other');
	sent.resolve(row(10, 'a'));
	await pending;
	assert.equal(get(messages).byConversation.size, 0);
});

test('a newer local read replaces the optimistic row after a fallback send refresh is superseded', async () => {
	const committed = row(1, 'overlap');
	const sendRead = Promise.withResolvers<Message[]>();
	const pushRead = Promise.withResolvers<Message[]>();
	const sendReadStarted = Promise.withResolvers<void>();
	const pushReadStarted = Promise.withResolvers<void>();
	let reads = 0;
	__setWorkerFactoryForTests(() => ({
		worker: {
			// Incomplete committed payload (empty id) triggers the fallback local refresh path.
			sendMessage: async () => ({ ...committed, id: '' }),
			getMessages: () => {
				if (++reads === 1) {
					sendReadStarted.resolve();
					return sendRead.promise;
				}
				pushReadStarted.resolve();
				return pushRead.promise;
			}
		} as never
	}));
	messages.setAccount('did:example:overlap');
	const sent = messages.send('overlap', committed.content);
	await sendReadStarted.promise;
	const pushed = messages.refreshLocal('overlap');
	await pushReadStarted.promise;
	sendRead.resolve([committed]);
	await sent;
	assert.equal(get(messages).byConversation.get('overlap')?.[0].status, 'sending');
	pushRead.resolve([committed]);
	await pushed;
	assert.deepEqual(
		get(messages)
			.byConversation.get('overlap')
			?.map((m) => m.id),
		[committed.id]
	);
});

test('readMessageWindowWithMeta stops on 49 controls, pages past 50 and 100 controls, and guards repeated cursors', async () => {
	const makeEdit = (seq: number, targetSeq: number): Message => ({
		...row(seq),
		content: '',
		messageType: 'edit',
		edit: {
			messageId: String(targetSeq),
			targetSeq,
			replacementText: `edited-${targetSeq}-at-${seq}`
		}
	});

	// 49 recent controls + 50 visible rows: first page has 1 visible row (seq 50) so no extra fetch.
	const rows49 = [
		...Array.from({ length: 50 }, (_, i) => row(i + 1)),
		...Array.from({ length: 49 }, (_, i) => makeEdit(51 + i, i + 1))
	];
	const page49 = (before: number) => rows49.filter((m) => m.sequenceNumber! < before).slice(-50);
	const reads49: string[] = [];
	const res49 = await readMessageWindowWithMeta([], page49(Infinity), async (before) => {
		reads49.push(before);
		return page49(Number(before));
	});
	assert.deepEqual(reads49, []);
	assert.equal(res49.paged, false);
	assert.equal(res49.cursorStalled, false);
	assert.equal(res49.exhausted, false);
	assert.equal(res49.rows.length, 50);

	// 50 recent controls targeting 50 distinct visible messages: first page is all controls,
	// so readMessageWindowWithMeta fetches the next page with raw cursor '51'.
	const rows50 = [
		...Array.from({ length: 50 }, (_, i) => row(i + 1)),
		...Array.from({ length: 50 }, (_, i) => makeEdit(51 + i, i + 1))
	];
	const page50 = (before: number) => rows50.filter((m) => m.sequenceNumber! < before).slice(-50);
	const reads50: string[] = [];
	const res50 = await readMessageWindowWithMeta([], page50(Infinity), async (before) => {
		reads50.push(before);
		return page50(Number(before));
	});
	assert.deepEqual(reads50, ['51']);
	assert.equal(res50.paged, true);
	assert.equal(res50.cursorStalled, false);
	assert.equal(res50.exhausted, false);
	assert.equal(res50.rows.length, 100);

	// 100 recent controls across two full control pages before 50 visible messages.
	const rows100 = [
		...Array.from({ length: 50 }, (_, i) => row(i + 1)),
		...Array.from({ length: 100 }, (_, i) => makeEdit(51 + i, (i % 50) + 1))
	];
	const page100 = (before: number) => rows100.filter((m) => m.sequenceNumber! < before).slice(-50);
	const reads100: string[] = [];
	const res100 = await readMessageWindowWithMeta([], page100(Infinity), async (before) => {
		reads100.push(before);
		return page100(Number(before));
	});
	assert.deepEqual(reads100, ['101', '51']);
	assert.equal(res100.paged, true);
	assert.equal(res100.cursorStalled, false);
	assert.equal(res100.rows.length, 150);

	// Repeated-cursor guard: buggy backend repeats the same 50 control rows regardless of `before`.
	const stalledPage = Array.from({ length: 50 }, (_, i) => makeEdit(51 + i, i + 1));
	const stalledReads: string[] = [];
	const resStalled = await readMessageWindowWithMeta([], stalledPage, async (before) => {
		stalledReads.push(before);
		return stalledPage;
	});
	assert.deepEqual(stalledReads, ['51']);
	assert.equal(resStalled.cursorStalled, true);
	assert.equal(resStalled.rows.length, 50);
});
