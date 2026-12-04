import assert from 'node:assert/strict';
import test from 'node:test';
import { createInventoryPoll } from '../src/lib/inventory-poll.ts';

test('frequent account polling preserves room delivery between discoveries', async () => {
	let time = 0;
	let snapshots = 0;
	let roomReads = 0;
	const poll = createInventoryPoll(() => time);
	const client = {
		sync: async () => ++snapshots,
		syncJoinedConversations: async () => ++roomReads
	};
	for (; time < 900_000; time += 3000) await poll(client, true);
	assert.equal(snapshots, 5);
	assert.equal(roomReads, 295);
	await poll(client, false);
	assert.equal(snapshots, 6);
});

test('overlapping subscriptions share discovery and a failed discovery is retried', async () => {
	const poll = createInventoryPoll(() => 1000);
	let requests = 0;
	let reject!: (reason: Error) => void;
	const client = { sync: () => {
		requests++;
		return new Promise<number>((_, fail) => { reject = fail; });
	} };
	const first = poll(client, true);
	const second = poll(client, false);
	assert.equal(first, second);
	reject(new Error('device no longer authorized'));
	await assert.rejects(first);
	const next = poll(client, true);
	reject(new Error('still unavailable'));
	await assert.rejects(next);
	assert.equal(requests, 2);
});

test('periodic room reads coalesce and an explicit discovery follows the running read', async () => {
	const poll = createInventoryPoll(() => 500);
	let snapshots = 0;
	let finish!: (count: number) => void;
	const client = {
		sync: async () => ++snapshots,
		syncJoinedConversations: () => new Promise<number>((resolve) => { finish = resolve; })
	};
	await poll(client, true);
	const first = poll(client, true);
	assert.equal(first, poll(client, true));
	const requested = poll(client, false);
	assert.equal(requested, poll(client, true));
	assert.equal(snapshots, 1);
	finish(3);
	assert.equal(await first, 3);
	assert.equal(await requested, 2);
});
