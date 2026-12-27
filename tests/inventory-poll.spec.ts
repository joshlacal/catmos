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
	const client = {
		sync: () => {
			requests++;
			return new Promise<number>((_, fail) => {
				reject = fail;
			});
		}
	};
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
		syncJoinedConversations: () =>
			new Promise<number>((resolve) => {
				finish = resolve;
			})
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

test('an inventory read followed by a room error is paced and the exact error is propagated', async () => {
	let time = 0;
	let snapshots = 0;
	let joined = 0;
	const failure = Object.assign(new Error('Room sync incomplete'), { inventoryRead: true });
	const poll = createInventoryPoll(() => time);
	const client = {
		sync: async () => {
			throw Error('expected per-call inventory outcome');
		},
		syncForPoll: async () => {
			snapshots++;
			throw failure;
		},
		syncJoinedConversations: async () => ++joined
	};
	await assert.rejects(poll(client, true), (e: unknown) => e === failure);
	for (time = 3000; time < 180000; time += 3000) await poll(client, true);
	assert.equal(joined, 59);
	assert.equal(snapshots, 1);
	await assert.rejects(poll(client, false), (e: unknown) => e === failure);
	assert.equal(snapshots, 2);
	time += 180000;
	await assert.rejects(poll(client, true), (e: unknown) => e === failure);
	assert.equal(snapshots, 3);
});

test('failed account authorization remains immediately retryable on a periodic poll', async () => {
	let tries = 0;
	const failure = Object.assign(new Error('Unauthorized'), { inventoryRead: false });
	const poll = createInventoryPoll(() => 1);
	const client = {
		sync: async () => 0,
		syncForPoll: async () => {
			tries++;
			throw failure;
		},
		syncJoinedConversations: async () => {
			throw Error('unexpected joined poll');
		}
	};
	for (let i = 0; i < 2; i++)
		await assert.rejects(poll(client, true), (e: unknown) => e === failure);
	assert.equal(tries, 2);
});
