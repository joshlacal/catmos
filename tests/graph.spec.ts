import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test, { afterEach } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
	__setGraphDepsForTest,
	getChatPresence,
	getFollowsPage,
	inviteUrl,
	loadFollowsOnChat,
	normalizePresenceDids,
	openInvite
} from '../src/lib/graph.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');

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

/**
 * Matches Rust's `glob::Pattern::matches` (default `MatchOptions`: case-sensitive,
 * `*` matches any sequence, `?` matches any single character, `[...]` matches a
 * character class), which `tauri-plugin-opener` 2.7.3 uses in `src/scope.rs`.
 */
function globPatternMatches(pattern: string, candidate: string): boolean {
	let regex = '^';
	for (let i = 0; i < pattern.length; i++) {
		const ch = pattern[i];
		if (ch === '*') {
			regex += '[\\s\\S]*';
		} else if (ch === '?') {
			regex += '[\\s\\S]';
		} else if (ch === '[') {
			const end = pattern.indexOf(']', i + 1);
			if (end === -1) {
				regex += '\\[';
			} else {
				let cls = pattern.slice(i + 1, end);
				const negated = cls.startsWith('!');
				if (negated) cls = cls.slice(1);
				const escaped = cls.replace(/[\\^$-]/g, '\\$&');
				regex += `[${negated ? '^' : ''}${escaped}]`;
				i = end;
			}
		} else {
			regex += ch.replace(/[.+^${}()|[\]\\]/g, '\\$&');
		}
	}
	regex += '$';
	return new RegExp(regex).test(candidate);
}

test('desktop capability scopes opener:allow-open-url to the generated Bluesky compose invite URL', () => {
	interface OpenerScopeEntry {
		url?: unknown;
		path?: unknown;
		app?: unknown;
	}
	interface ScopedPermission {
		identifier: string;
		allow?: OpenerScopeEntry[];
		deny?: OpenerScopeEntry[];
	}
	const caps = JSON.parse(
		fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/capabilities/default.json'), 'utf8')
	) as {
		windows: string[];
		permissions: Array<string | ScopedPermission>;
	};

	assert.ok(caps.windows.includes('main'));

	// Broad or unscoped opener permissions must stay out of the main window capability.
	for (const forbidden of [
		'opener:default',
		'opener:allow-default-urls',
		'opener:allow-open-url',
		'opener:allow-open-path',
		'opener:allow-reveal-item-in-dir'
	]) {
		assert.ok(
			!caps.permissions.includes(forbidden),
			`main capability must not grant broad/unscoped permission ${forbidden}`
		);
	}

	const openerPerms = caps.permissions.filter(
		(p): p is ScopedPermission => typeof p === 'object' && p.identifier.startsWith('opener:')
	);
	assert.equal(openerPerms.length, 1);
	const openUrlPerm = openerPerms[0];
	assert.equal(openUrlPerm.identifier, 'opener:allow-open-url');
	assert.ok(Array.isArray(openUrlPerm.allow) && openUrlPerm.allow.length > 0);

	const allowPatterns = openUrlPerm.allow.map((entry) => {
		assert.equal(typeof entry.url, 'string', 'allow entry must specify a URL pattern');
		assert.equal(entry.path, undefined, 'file path entries must stay out of scope');
		assert.equal(entry.app, undefined, 'only the default system browser handler should be allowed');
		return entry.url as string;
	});
	const denyPatterns = (openUrlPerm.deny ?? [])
		.filter((entry): entry is { url: string } => typeof entry.url === 'string')
		.map((entry) => entry.url);

	const isUrlAllowed = (url: string): boolean =>
		!denyPatterns.some((pattern) => globPatternMatches(pattern, url)) &&
		allowPatterns.some((pattern) => globPatternMatches(pattern, url));

	// Real generated invite URL must be allowed.
	const realInviteUrl = inviteUrl();
	assert.equal(
		isUrlAllowed(realInviteUrl),
		true,
		`expected configured opener scope to allow generated invite URL: ${realInviteUrl}`
	);

	// Unrelated schemes, hosts, paths, wildcard-`?` bypasses, and file paths must be rejected.
	for (const rejected of [
		'http://bsky.app/intent/compose?text=hello',
		'https://evil.example/intent/compose?text=hello',
		'https://bsky.app.evil.example/intent/compose?text=hello',
		'https://public.api.bsky.app/intent/compose?text=hello',
		'https://bsky.app/',
		'https://bsky.app/profile/alice.bsky.social',
		'https://bsky.app/intent/compose',
		'https://bsky.app/intent/compose/text=hello',
		'https://bsky.app/intent/composeXtext=hello',
		'file:///etc/passwd',
		'mailto:alice@example.com',
		'tel:+15551234567',
		'javascript:alert(1)',
		'catmos://callback',
		'/etc/passwd'
	]) {
		assert.equal(
			isUrlAllowed(rejected),
			false,
			`expected configured opener scope to reject ${rejected}`
		);
	}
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
