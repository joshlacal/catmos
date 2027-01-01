import assert from 'node:assert/strict';
import { afterEach, describe, it } from 'node:test';
import { get } from 'svelte/store';
import { conversations } from '../src/lib/stores/conversations.ts';
import type { Conversation } from '../src/lib/tauri.ts';
import { __setWorkerFactoryForTests, resetGroup } from '../src/lib/wasm.ts';

function room(id: string): Conversation {
	return { id, displayName: id, members: [], lastMessage: 'Hello', unreadCount: 0, isGroup: true };
}

// Hold the worker reply after creation has already been dispatched. Resetting
// the sidebar cannot cancel that work, but the reply must stay out of the new UI.
function pendingCreation() {
	const started = Promise.withResolvers<void>();
	const reply = Promise.withResolvers<Conversation>();
	const calls: string[] = [];
	__setWorkerFactoryForTests(() => ({
		worker: {
			replenishKeyPackages: async () => 1,
			createConversation: async (name: string) => {
				calls.push(name);
				if (name === 'replacement') return room(name);
				started.resolve();
				return reply.promise;
			},
			listConversations: async () => [room('existing')],
			listDirectRequests: async () => []
		} as never
	}));
	const pending = conversations.createGroup('original', []);
	return { started: started.promise, reply, pending, calls };
}

describe('conversation creation across a sidebar reset', { timeout: 5000 }, () => {
	afterEach(() => {
		conversations.reset();
		__setWorkerFactoryForTests(null);
	});

	it('does not restore a cleared group or return it for an invite handoff', async () => {
		const { started, reply, pending, calls } = pendingCreation();
		await started;
		conversations.reset();
		reply.resolve(room('original'));
		assert.equal(await pending, null);
		assert.deepEqual(calls, ['original']);
		assert.deepEqual(get(conversations), {
			items: [],
			selectedId: null,
			loading: false,
			error: null
		});
	});

	it('never inserts or selects the old result after a fresh creation succeeds', async () => {
		const { started, reply, pending, calls } = pendingCreation();
		await started;
		conversations.reset();
		const fresh = await conversations.createGroup('replacement', []);
		assert.deepEqual(fresh, room('replacement'));
		const snapshots: Array<[string[], string | null]> = [];
		const unsubscribe = conversations.subscribe(({ items, selectedId }) => {
			snapshots.push([items.map((item) => item.id), selectedId]);
		});
		try {
			reply.resolve(room('original'));
			assert.equal(await pending, null);
			assert.deepEqual(calls, ['original', 'replacement']);
			assert.deepEqual(snapshots, [[['replacement'], 'replacement']]);
		} finally {
			unsubscribe();
		}
	});

	it('keeps an in-flight creation across an ordinary local refresh', async () => {
		const { started, reply, pending } = pendingCreation();
		await started;
		await conversations.load(false);
		assert.deepEqual(get(conversations).items, [room('existing')]);
		reply.resolve(room('original'));
		assert.deepEqual(await pending, room('original'));
		assert.deepEqual(get(conversations).items, [room('original'), room('existing')]);
		assert.equal(get(conversations).selectedId, 'original');
	});

	it('propagates an active creation failure without selecting a room', async () => {
		const { started, reply, pending } = pendingCreation();
		await started;
		const failure = new Error('Synthetic creation failure');
		reply.reject(failure);
		await assert.rejects(pending, (error) => error === failure);
		assert.equal(get(conversations).selectedId, null);
	});

	it('does not open a worker for a reset command interrupted by clearing the sidebar', async () => {
		let opens = 0;
		__setWorkerFactoryForTests(() => {
			opens += 1;
			throw new Error('Unexpected worker during group reset');
		});
		conversations.setItems([room('original')], 'original');
		const command = resetGroup('original', 'Manual encryption session reset');
		conversations.reset();
		conversations.setItems([room('replacement')], 'replacement');
		await assert.rejects(command, /Use Verify and re-index in Backup settings instead/);
		assert.equal(opens, 0);
		assert.deepEqual(get(conversations).items, [room('replacement')]);
		assert.equal(get(conversations).selectedId, 'replacement');
	});
});
