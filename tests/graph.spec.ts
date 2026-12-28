import assert from 'node:assert/strict';
import test, { afterEach } from 'node:test';
import {
	__setGraphDepsForTest,
	getChatPresence,
	getFollowsPage,
	inviteUrl,
	loadFollowsOnChat,
	normalizePresenceDids,
	openInvite
} from '../src/lib/graph.ts';

afterEach(() => __setGraphDepsForTest(null));

const json = (body: unknown, status = 200) =>
	Promise.resolve(new Response(JSON.stringify(body), { status }));

test('normalize dedupes, strips fragments and sorts by bytes', () => {
	assert.deepEqual(
		normalizePresenceDids(['did:plc:b#dev', 'did:plc:a', 'did:plc:b', 'did:plc:B', ' ', '']),
		['did:plc:B', 'did:plc:a', 'did:plc:b']
	);
});

test('presence chunks to 5 sorted dids, max 3 concurrent', async () => {
	const dids = Array.from({ length: 23 }, (_, i) => `did:plc:u${String(22 - i).padStart(2, '0')}`);
	const calls: string[][] = [];
	let inflight = 0;
	let peak = 0;
	__setGraphDepsForTest({
		checkOptIn: async (chunk) => {
			calls.push(chunk);
			inflight++;
			peak = Math.max(peak, inflight);
			await new Promise((r) => setTimeout(r, 5));
			inflight--;
			return chunk.map((did) => ({ did, optedIn: did.endsWith('0') }));
		}
	});
	const map = await getChatPresence([...dids, dids[0]]);
	assert.equal(calls.length, 5);
	assert.ok(calls.every((c) => c.length <= 5));
	assert.deepEqual(calls.flat().sort(), [...dids].sort());
	assert.deepEqual(calls[0], [...dids].sort().slice(0, 5));
	assert.ok(peak <= 3 && peak > 1);
	assert.equal(map.size, 23);
	assert.equal(map.get('did:plc:u10'), true);
	assert.equal(map.get('did:plc:u11'), false);
});

test('presence is cached for five minutes', async () => {
	let t = 1000;
	let n = 0;
	__setGraphDepsForTest({
		now: () => t,
		checkOptIn: async (c) => {
			n++;
			return c.map((did) => ({ did, optedIn: true }));
		}
	});
	await getChatPresence(['did:plc:a']);
	await getChatPresence(['did:plc:a']);
	assert.equal(n, 1);
	t += 5 * 60 * 1000 + 1;
	await getChatPresence(['did:plc:a']);
	assert.equal(n, 2);
});

test('presence failure degrades to an empty map and is not cached', async () => {
	let fail = true;
	__setGraphDepsForTest({
		checkOptIn: async (c) => {
			if (fail) throw new Error('boom');
			return c.map((did) => ({ did, optedIn: true }));
		}
	});
	assert.equal((await getChatPresence(['did:plc:a'])).size, 0);
	fail = false;
	assert.equal((await getChatPresence(['did:plc:a'])).get('did:plc:a'), true);
});

test('getFollowsPage maps profiles and cursor', async () => {
	let url = '';
	__setGraphDepsForTest({
		fetch: (u) => {
			url = u;
			return json({
				cursor: 'c2',
				follows: [
					{ did: 'did:plc:a', handle: 'a.test', displayName: ' A ', avatar: 'https://x/a.jpg' },
					{ did: 'did:plc:b', handle: 'b.test' },
					{ handle: 'nodid' }
				]
			});
		}
	});
	const page = await getFollowsPage('did:plc:me', 'c1', 50);
	assert.match(url, /^https:\/\/public\.api\.bsky\.app\/xrpc\/app\.bsky\.graph\.getFollows\?/);
	assert.match(url, /actor=did%3Aplc%3Ame/);
	assert.match(url, /cursor=c1/);
	assert.match(url, /limit=50/);
	assert.equal(page.cursor, 'c2');
	assert.deepEqual(page.follows, [
		{ did: 'did:plc:a', handle: 'a.test', displayName: 'A', avatar: 'https://x/a.jpg' },
		{ did: 'did:plc:b', handle: 'b.test' }
	]);
});

test('getFollowsPage reports an HTTP failure in plain English', async () => {
	__setGraphDepsForTest({ fetch: () => json({}, 500) });
	await assert.rejects(getFollowsPage('did:plc:me'), /Could not load the people you follow/);
});

test('loadFollowsOnChat samples, reports progress, survives presence failure', async () => {
	const all = Array.from({ length: 12 }, (_, i) => ({ did: `did:plc:f${i}`, handle: `f${i}.t` }));
	__setGraphDepsForTest({
		fetch: (u) => (u.includes('getProfile?') ? json({ followsCount: 99 }) : json({ follows: all })),
		checkOptIn: async (c) => c.map((did) => ({ did, optedIn: did === 'did:plc:f3' }))
	});
	const progress: number[] = [];
	const r = await loadFollowsOnChat('did:plc:me', {
		sample: 10,
		onProgress: (p) => progress.push(p.checked)
	});
	assert.equal(r.sampled, 10);
	assert.equal(r.totalFollows, 99);
	assert.deepEqual(
		r.onChat.map((f) => f.did),
		['did:plc:f3']
	);
	assert.ok(progress.length >= 2);

	__setGraphDepsForTest({
		fetch: (u) => (u.includes('getProfile?') ? json({}, 500) : json({ follows: all })),
		checkOptIn: async () => {
			throw new Error('down');
		}
	});
	const degraded = await loadFollowsOnChat('did:plc:me');
	assert.equal(degraded.follows.length, 12);
	assert.equal(degraded.onChat.length, 0);
	assert.equal(degraded.totalFollows, undefined);
});

test('invite opens the Bluesky compose intent with the invite text', async () => {
	let opened = '';
	__setGraphDepsForTest({
		openExternal: async (u) => {
			opened = u;
		}
	});
	await openInvite();
	assert.equal(opened, inviteUrl());
	assert.match(opened, /^https:\/\/bsky\.app\/intent\/compose\?text=/);
	assert.match(decodeURIComponent(opened), /on Catbird Chat .* https:\/\/catmos\.catbird\.blue$/);
});

test('invite does not treat a null window handle as a blocked pop-up', async () => {
	const g = globalThis as { window?: unknown };
	const prev = g.window;
	let args: unknown[] = [];
	g.window = { open: (...a: unknown[]) => ((args = a), null) };
	try {
		__setGraphDepsForTest(null);
		await openInvite();
	} finally {
		g.window = prev;
	}
	assert.equal(args[1], '_blank');
	assert.equal(args[2], undefined);
});

test('loadFollowsOnChat reports unknown presence and keeps page 1 when page 2 fails', async () => {
	const page1 = Array.from({ length: 100 }, (_, i) => ({
		did: `did:plc:g${i}`,
		handle: `g${i}.t`
	}));
	let calls = 0;
	__setGraphDepsForTest({
		fetch: (u) => {
			if (u.includes('getProfile?')) return json({}, 500);
			calls++;
			return calls === 1 ? json({ follows: page1, cursor: 'x' }) : json({}, 429);
		},
		checkOptIn: async () => {
			throw new Error('down');
		}
	});
	const r = await loadFollowsOnChat('did:plc:me');
	assert.equal(r.sampled, 100);
	assert.equal(r.presenceUnknown, 100);
});

test('presence retries 429 honoring Retry-After, then succeeds', async () => {
	const waits: number[] = [];
	let n = 0;
	__setGraphDepsForTest({
		sleep: async (ms) => void waits.push(ms),
		checkOptIn: async (c) => {
			if (n++ < 2) throw Object.assign(new Error('rate limited'), { status: 429, retryAfter: 2 });
			return c.map((did) => ({ did, optedIn: true }));
		}
	});
	const m = await getChatPresence(['did:plc:a']);
	assert.equal(m.get('did:plc:a'), true);
	assert.deepEqual(waits, [2000, 2000]);
});

test('malformed dids are dropped before chunking', () => {
	assert.deepEqual(normalizePresenceDids(['did:plc:a', 'not a did', 'did:web:EX ample']), [
		'did:plc:a'
	]);
});

test('loadFollowsOnChat caches complete results per DID', async () => {
	let fetches = 0;
	__setGraphDepsForTest({
		fetch: (u) => {
			fetches++;
			return u.includes('getProfile?')
				? json({ followsCount: 1 })
				: json({ follows: [{ did: 'did:plc:z', handle: 'z.t' }] });
		},
		checkOptIn: async (c) => c.map((did) => ({ did, optedIn: true }))
	});
	await loadFollowsOnChat('did:plc:me');
	const first = fetches;
	const r = await loadFollowsOnChat('did:plc:me');
	assert.equal(fetches, first);
	assert.equal(r.onChat.length, 1);
});
