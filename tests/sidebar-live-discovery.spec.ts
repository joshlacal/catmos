import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import { setImmediate as settle } from 'node:timers/promises';
import { get } from 'svelte/store';
import type { Conversation } from '../src/lib/tauri.ts';
import { conversations } from '../src/lib/stores/conversations.ts';
import { __setWorkerFactoryForTests, clearBrowserAuth } from '../src/lib/wasm.ts';

const room = (id: string): Conversation => ({
	id,
	displayName: id,
	members: [],
	lastMessage: 'Existing preview',
	lastMessageAt: '2026-12-19T12:34:56Z',
	unreadCount: 2,
	isGroup: true
});

function setup(t: TestContext, list: (sync: boolean) => Promise<Conversation[]>) {
	const reads: boolean[] = [];
	let active = true;
	let declined = 'hidden';
	__setWorkerFactoryForTests(() => ({
		worker: {
			listConversations: async (sync = true) => {
				reads.push(sync);
				return list(sync);
			},
			leaveConversation: async () => {},
			listDirectRequests: async () => [{ conversation_id: declined, consent: 'declined' }]
		} as never
	}));
	conversations.reset();
	t.after(() => {
		conversations.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
	});
	const discover = conversations.createLocalDiscovery(() => active);
	return {
		discover,
		reads,
		decline: (id: string) => {
			declined = id;
			return conversations.refreshDirectRequests();
		},
		teardown: () => {
			active = false;
		}
	};
}

test('local discovery after a ticket preserves selected room activity against a late list', async (t) => {
	const startup = Promise.withResolvers<Conversation[]>();
	const active = room('selected');
	const fresh = room('new');
	let local = [active];
	const { discover, reads } = setup(t, async (sync) => (sync ? startup.promise : local));
	await conversations.load();
	conversations.select(active.id);
	conversations.markConversationRead(active.id);
	local = [active, fresh, room('hidden')];
	discover();
	await settle();
	startup.resolve([active]);
	await settle();
	const state = get(conversations);
	assert.deepEqual(
		state.items.map((c) => [c.id, c.unreadCount]),
		[
			['selected', 0],
			['new', 2]
		]
	);
	assert.equal(state.selectedId, 'selected');
	assert.deepEqual(reads, [false, true, false]);
});

test('an early empty local ticket check leaves a later background list effective', async (t) => {
	const startup = Promise.withResolvers<Conversation[]>();
	const { discover, reads } = setup(t, async (sync) => (sync ? startup.promise : []));
	await conversations.load();
	discover();
	await settle();
	startup.resolve([room('new')]);
	await settle();
	assert.deepEqual(
		get(conversations).items.map((c) => c.id),
		['new']
	);
	assert.deepEqual(reads, [false, true, false]);
});

test('unknown room hints coalesce and never synthesize hidden rooms or refresh a known room', async (t) => {
	const first = Promise.withResolvers<Conversation[]>();
	let calls = 0;
	const { discover, reads } = setup(t, async () =>
		++calls === 1 ? first.promise : [room('new'), room('new'), room('hidden')]
	);
	for (let i = 0; i < 100; i++) discover('hidden');
	await settle();
	for (let i = 0; i < 100; i++) discover('new');
	assert.deepEqual(reads, [false]);
	first.resolve([room('hidden')]);
	await settle();
	assert.deepEqual(
		get(conversations).items.map((c) => c.id),
		['new']
	);
	for (let i = 0; i < 100; i++) assert.equal(discover('new'), false);
	await settle();
	assert.deepEqual(reads, [false, false]);
});

for (const stale of ['account switch', 'teardown', 'local replacement']) {
	test('stale local discovery cannot restore prior rooms after ' + stale, async (t) => {
		const first = Promise.withResolvers<Conversation[]>();
		const { discover, teardown, reads } = setup(t, async () => first.promise);
		discover('old');
		await settle();
		if (stale === 'teardown') teardown();
		if (stale === 'account switch') conversations.reset();
		if (stale === 'local replacement') conversations.setItems([room('current')], 'current');
		first.resolve([room('old')]);
		await settle();
		assert.deepEqual(
			get(conversations).items.map((c) => c.id),
			stale === 'local replacement' ? ['current'] : []
		);
		assert.deepEqual(reads, [false]);
	});
}

test('a failed local read does not loop or prevent the next hint', async (t) => {
	t.mock.method(console, 'warn', () => {});
	let fail = true;
	const { discover, reads } = setup(t, async () => {
		if (fail) throw new Error('local read failed');
		return [room('new')];
	});
	discover('new');
	await settle();
	assert.deepEqual(reads, [false]);
	fail = false;
	discover('new');
	await settle();
	assert.deepEqual(
		get(conversations).items.map((c) => c.id),
		['new']
	);
	assert.deepEqual(reads, [false, false]);
});

for (const force of [false, true]) {
	test(
		'a slower ' + (force ? 'forced' : 'local') + ' list cannot replace a discovered room',
		async (t) => {
			const first = Promise.withResolvers<Conversation[]>();
			const background = Promise.withResolvers<Conversation[]>();
			const selected = room('selected');
			const fresh = room('new');
			let count = 0;
			const { discover, reads } = setup(t, async (sync) => {
				if (++count === 1) return first.promise;
				return sync ? background.promise : [selected, fresh];
			});
			conversations.setItems([selected], selected.id);
			const loading = conversations.load({ forceSync: force });
			await settle();
			discover('new');
			await settle();
			assert.deepEqual(
				get(conversations).items.map((c) => c.id),
				['selected', 'new']
			);
			conversations.markConversationRead(selected.id);
			first.resolve([selected]);
			await loading;
			await settle();
			const state = get(conversations);
			assert.deepEqual(
				state.items.map((c) => [c.id, c.unreadCount]),
				[
					['selected', 0],
					['new', 2]
				]
			);
			assert.equal(state.selectedId, 'selected');
			assert.equal(state.loading, false);
			assert.deepEqual(reads, force ? [true, false] : [false, false, true]);
			if (!force) {
				background.resolve([
					{ ...selected, displayName: 'Updated', unreadCount: 0 },
					fresh,
					room('remote')
				]);
				await settle();
				assert.deepEqual(
					get(conversations).items.map((c) => c.displayName),
					['Updated', 'new', 'remote']
				);
				assert.equal(get(conversations).selectedId, 'selected');
			}
		}
	);
}

test('a newer event queued during a failed local read still gets one trailing attempt', async (t) => {
	t.mock.method(console, 'warn', () => {});
	const first = Promise.withResolvers<Conversation[]>();
	let calls = 0;
	const { discover, reads } = setup(t, async () => (++calls === 1 ? first.promise : [room('new')]));
	discover('other');
	await settle();
	for (let i = 0; i < 100; i++) discover('new');
	first.reject(new Error('local read failed'));
	await settle();
	assert.deepEqual(reads, [false, false]);
	assert.deepEqual(
		get(conversations).items.map((c) => c.id),
		['new']
	);
});

for (const action of ['decline', 'leave', 'hide']) {
	test('a delayed foreground read cannot undo a local ' + action, async (t) => {
		const first = Promise.withResolvers<Conversation[]>();
		const selected = room('selected');
		const old = room('old');
		const { decline, reads } = setup(t, async () => first.promise);
		conversations.setItems([selected, old], selected.id);
		const loading = conversations.load(true);
		await settle();
		if (action === 'decline') await decline(old.id);
		if (action === 'leave') await conversations.leaveConversation(old.id);
		if (action === 'hide') conversations.setItems([selected], selected.id);
		first.resolve([selected, old]);
		await loading;
		const state = get(conversations);
		assert.deepEqual(
			state.items.map((c) => c.id),
			['selected']
		);
		assert.equal(state.selectedId, 'selected');
		assert.equal(state.loading, false);
		assert.deepEqual(reads, [true]);
	});
}

test('teardown during a failed read cancels the queued attempt', async (t) => {
	t.mock.method(console, 'warn', () => {});
	const first = Promise.withResolvers<Conversation[]>();
	const { discover, reads, teardown } = setup(t, async () => first.promise);
	discover();
	await settle();
	discover('new');
	teardown();
	first.reject(new Error('local read failed'));
	await settle();
	assert.deepEqual(reads, [false]);
	assert.deepEqual(get(conversations).items, []);
});

test('reapply newer request decisions to delayed discovery while preserving unrelated arrivals', async (t) => {
	const first = Promise.withResolvers<Conversation[]>();
	const { discover, decline, reads } = setup(t, async () => first.promise);
	discover('old');
	await settle();
	await decline('unrelated');
	await decline('old');
	first.resolve([room('old'), room('visible')]);
	await settle();
	assert.deepEqual(
		get(conversations).items.map((c) => c.id),
		['visible']
	);
	assert.deepEqual(reads, [false]);
});

test('an unrelated request refresh does not suppress the initial local list', async (t) => {
	const first = Promise.withResolvers<Conversation[]>();
	const { decline, reads } = setup(t, async () => first.promise);
	const loading = conversations.load(false);
	await settle();
	await decline('hidden');
	first.resolve([room('visible')]);
	await loading;
	assert.deepEqual(
		get(conversations).items.map((c) => c.id),
		['visible']
	);
	assert.equal(get(conversations).loading, false);
	assert.deepEqual(reads, [false]);
});
