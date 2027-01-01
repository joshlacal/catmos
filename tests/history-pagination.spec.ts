import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import { get } from 'svelte/store';
import { buildEditPayloadJson } from '../src/lib/chat-payload.ts';
import { extractMessageDetails } from '../src/lib/message-embed.ts';
import { readMessageWindowWithMeta } from '../src/lib/message-window.ts';
import { messages } from '../src/lib/stores/messages.ts';
import type { Message } from '../src/lib/tauri.ts';
import { __setWorkerFactoryForTests } from '../src/lib/wasm.ts';

const room = 'history';
const author = 'did:example:alice';
const id = (seq: number) => '00000000-0000-4000-8000-' + String(seq).padStart(12, '0');

function row(seq: number): Message {
	const target = ((seq - 1) % 50) + 1;
	const edit =
		seq > 50
			? extractMessageDetails(buildEditPayloadJson(id(target), 'version ' + seq, target)).edit
			: undefined;
	if (seq > 50) assert.ok(edit);
	return {
		id: id(seq),
		conversationId: room,
		sequenceNumber: seq,
		senderDid: author,
		senderHandle: 'alice',
		timestamp: new Date(seq * 1000).toISOString(),
		status: 'sent',
		isOwn: true,
		content: edit ? '' : 'original ' + seq,
		messageType: edit ? 'edit' : 'text',
		edit
	};
}

function useHistory(read: (before: number, limit: number) => Message[] | Promise<Message[]>) {
	__setWorkerFactoryForTests(() => ({
		worker: {
			getMessages: async (_room: string, before?: string, _mark?: boolean, limit = 50) =>
				read(before ? Number(before) : Infinity, limit)
		} as never
	}));
	messages.setAccount(author);
}

afterEach(() => {
	messages.reset();
	__setWorkerFactoryForTests(null);
});

test('a full window of edits keeps earlier messages reachable, with at most ten reads per action', async () => {
	for (const count of [0, 49, 50, 100, 499, 500, 501, 1000]) {
		messages.reset();
		const data = Array.from({ length: 50 + count }, (_, i) => row(i + 1));
		const reads: number[] = [];
		useHistory((before, limit) => {
			assert.ok(reads.length < 32);
			reads.push(before);
			return data.filter((m) => m.sequenceNumber! < before).slice(-limit);
		});
		await messages.load(room);
		assert.equal(reads.length, Math.min(10, Math.floor(count / 50) + 1));
		const visible = () => get(messages).byConversation.get(room) ?? [];
		if (count >= 500) {
			assert.equal(visible().length, 0);
			assert.equal(get(messages).hasMoreByConversation.get(room), true);
		}
		for (let action = 0; action < 2 && visible().length < 50; action++) {
			const before = reads.length;
			await messages.loadOlder(room);
			assert.ok(reads.length - before <= 10);
			if (count === 1000 && action === 0) {
				assert.equal(visible().length, 0);
				assert.equal(get(messages).hasMoreByConversation.get(room), true);
			}
		}
		assert.ok(reads.every((value, i) => i === 0 || value < reads[i - 1]));
		assert.deepEqual(
			visible().map((m) => m.id),
			data.slice(0, 50).map((m) => m.id)
		);
		for (const m of visible()) {
			const seq = m.sequenceNumber!;
			const last = seq + 50 * Math.floor((50 + count - seq) / 50);
			assert.equal(m.content, last === seq ? 'original ' + seq : 'version ' + last);
		}
		const recovered = visible();
		await messages.refreshLocal(room);
		assert.deepEqual(visible(), recovered);
	}
});

test('failed intermediate page retries from the last committed cursor', async () => {
	const reads: number[] = [];
	useHistory((before) => {
		reads.push(before);
		if (reads.length === 2) throw new Error('temporary fixture failure');
		return before === 101 ? Array.from({ length: 50 }, (_, i) => row(i + 51)) : [row(1)];
	});
	messages.setConversationMessages(room, [{ ...row(50), id: id(101), sequenceNumber: 101 }], true);
	await messages.loadOlder(room);
	assert.ok(get(messages).failedOlderByConversation.has(room));
	assert.equal(get(messages).loadingOlderByConversation.get(room), false);
	assert.equal(get(messages).hasMoreByConversation.get(room), true);
	await messages.loadOlder(room);
	assert.deepEqual(reads, [101, 51, 101, 51]);
	assert.equal(get(messages).failedOlderByConversation.has(room), false);
	assert.equal(get(messages).byConversation.get(room)?.[0].content, 'version 51');
});

test('cancelled reads and late failures cannot release another account or room request', async () => {
	const reads = Array.from({ length: 3 }, () => Promise.withResolvers<Message[]>());
	const started = Array.from({ length: 3 }, () => Promise.withResolvers<void>());
	let i = 0;
	useHistory(() => {
		started[i].resolve();
		return reads[i++].promise;
	});
	messages.setConversationMessages(room, [row(2)], true);
	const cancel = new AbortController();
	const first = messages.loadOlder(room, cancel.signal);
	await started[0].promise;
	cancel.abort();
	assert.equal(get(messages).loadingOlderByConversation.get(room), false);
	const second = messages.loadOlder(room);
	await started[1].promise;
	messages.setAccount('did:example:bob');
	messages.setConversationMessages(room, [row(2)], true);
	const third = messages.loadOlder(room);
	await started[2].promise;
	reads[0].resolve([row(1)]);
	reads[1].reject(new Error('late response'));
	await Promise.all([first, second]);
	assert.equal(get(messages).loadingOlderByConversation.get(room), true);
	assert.equal(get(messages).failedOlderByConversation.has(room), false);
	assert.deepEqual(
		get(messages)
			.byConversation.get(room)
			?.map((m) => m.id),
		[id(2)]
	);
	reads[2].resolve([row(1)]);
	assert.equal(await third, 1);
	assert.equal(get(messages).loadingOlderByConversation.get(room), false);
});

test('overlapping pages stop within budget and a full final short request leaves history available', async () => {
	const page = (end: number, count: number) =>
		Array.from({ length: count }, (_, i) => row(end - count + 1 + i));
	let reads = 1;
	const overlap = await readMessageWindowWithMeta([], page(700, 50), async (before) => {
		if (++reads > 10) throw new Error('unbounded requests');
		return page(Number(before) + 48, 50);
	});
	assert.equal(reads, 10);
	assert.equal(overlap.exhausted, false);
	const final = await readMessageWindowWithMeta([], page(601, 475), async (before, limit) => {
		assert.equal(limit, 25);
		return page(Number(before) - 1, 25);
	});
	assert.equal(final.rows.length, 500);
	assert.equal(final.exhausted, false);
});
