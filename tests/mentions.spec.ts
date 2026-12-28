import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import {
	applyMentionSelection,
	buildLocalMentionCandidates,
	extractActiveMentionQuery,
	filterAndRankMentionCandidates,
	nextMentionIndex,
	normalizeMentionHandle,
	type MentionCandidate,
	type MentionProfileSource
} from '../src/lib/utils/mentions.ts';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');

describe('normalizeMentionHandle', () => {
	it('accepts valid handles and strips leading @ and surrounding whitespace', () => {
		assert.equal(normalizeMentionHandle('maya.catbird.blue'), 'maya.catbird.blue');
		assert.equal(normalizeMentionHandle('  @marcus.dev  '), 'marcus.dev');
		assert.equal(normalizeMentionHandle('@@alice.bsky.social'), 'alice.bsky.social');
	});

	it('rejects empty strings, unresolved raw DIDs, handle.invalid, and whitespace', () => {
		assert.equal(normalizeMentionHandle(''), null);
		assert.equal(normalizeMentionHandle('   '), null);
		assert.equal(normalizeMentionHandle('@'), null);
		assert.equal(normalizeMentionHandle(null), null);
		assert.equal(normalizeMentionHandle(undefined), null);
		assert.equal(normalizeMentionHandle('did:plc:maya0002'), null);
		assert.equal(normalizeMentionHandle('DID:WEB:example.com'), null);
		assert.equal(normalizeMentionHandle('@did:plc:abc123'), null);
		assert.equal(normalizeMentionHandle('handle.invalid'), null);
		assert.equal(normalizeMentionHandle('HANDLE.INVALID'), null);
		assert.equal(normalizeMentionHandle('maya lin'), null);
	});
});

describe('extractActiveMentionQuery', () => {
	it('triggers on bare @ and queries at start of text or after whitespace', () => {
		assert.deepEqual(extractActiveMentionQuery('@', 1), {
			query: '',
			startIndex: 0,
			endIndex: 1
		});
		assert.deepEqual(extractActiveMentionQuery('@ma', 3), {
			query: 'ma',
			startIndex: 0,
			endIndex: 3
		});
		assert.deepEqual(extractActiveMentionQuery('hello @ma', 9), {
			query: 'ma',
			startIndex: 6,
			endIndex: 9
		});
		assert.deepEqual(extractActiveMentionQuery('line1\n@soren', 12), {
			query: 'soren',
			startIndex: 6,
			endIndex: 12
		});
		assert.deepEqual(extractActiveMentionQuery('tab\t@dev', 8), {
			query: 'dev',
			startIndex: 4,
			endIndex: 8
		});
	});

	it('triggers after opening punctuation and quotes', () => {
		assert.deepEqual(extractActiveMentionQuery('(@ma)', 4), {
			query: 'ma',
			startIndex: 1,
			endIndex: 4
		});
		assert.deepEqual(extractActiveMentionQuery('[@dev', 5), {
			query: 'dev',
			startIndex: 1,
			endIndex: 5
		});
		assert.deepEqual(extractActiveMentionQuery('"@priya', 7), {
			query: 'priya',
			startIndex: 1,
			endIndex: 7
		});
		assert.deepEqual(extractActiveMentionQuery('“@maya', 6), {
			query: 'maya',
			startIndex: 1,
			endIndex: 6
		});
	});

	it('rejects mid-word, email addresses, double @@, and URL credentials', () => {
		assert.equal(extractActiveMentionQuery('a@b.com', 7), null);
		assert.equal(extractActiveMentionQuery('alice@example.com', 10), null);
		assert.equal(extractActiveMentionQuery('first.last@domain', 17), null);
		assert.equal(extractActiveMentionQuery('foo_bar@baz', 11), null);
		assert.equal(extractActiveMentionQuery('@@maya', 6), null);
		assert.equal(extractActiveMentionQuery('https://user@host', 17), null);
	});

	it('returns null after whitespace ends the mention or when cursor is before @', () => {
		assert.equal(extractActiveMentionQuery('hello @ ', 8), null);
		assert.equal(extractActiveMentionQuery('hello @maya world', 17), null);
		assert.equal(extractActiveMentionQuery('hello @maya', 6), null);
		assert.equal(extractActiveMentionQuery('', 0), null);
		assert.equal(extractActiveMentionQuery('@maya', 0), null);
		assert.equal(extractActiveMentionQuery('@maya', Number.NaN), null);
	});

	it('handles mid-string cursor positions, multiple mentions, and UTF-16 emoji/unicode safely', () => {
		assert.deepEqual(extractActiveMentionQuery('hey @ma check this', 7), {
			query: 'ma',
			startIndex: 4,
			endIndex: 7
		});
		assert.deepEqual(extractActiveMentionQuery('hi @alice.bsky.social and @bo', 29), {
			query: 'bo',
			startIndex: 26,
			endIndex: 29
		});

		// Surrogate-pair emoji takes 2 UTF-16 code units, matching textarea selectionStart
		const emojiText = '👋 @søren';
		assert.deepEqual(extractActiveMentionQuery(emojiText, emojiText.length), {
			query: 'søren',
			startIndex: 3,
			endIndex: emojiText.length
		});
		// Emoji directly adjacent without space is not a boundary
		assert.equal(extractActiveMentionQuery('👋@maya', 7), null);
	});
});

describe('buildLocalMentionCandidates', () => {
	const profilesCache = new Map<string, MentionProfileSource>([
		[
			'did:plc:alice0001',
			{
				did: 'did:plc:alice0001',
				handle: 'alice.bsky.social',
				displayName: 'Alice Mercer',
				avatar: 'https://example.invalid/alice.png'
			}
		],
		[
			'did:plc:maya0002',
			{
				did: 'did:plc:maya0002',
				handle: 'maya.catbird.blue',
				displayName: 'Maya Lin',
				avatar: 'https://example.invalid/maya.png'
			}
		],
		[
			'did:plc:marcus0003',
			{
				did: 'did:plc:marcus0003',
				handle: '@marcus.dev',
				displayName: '  Marcus Vance  ',
				avatar: null
			}
		],
		[
			'did:plc:unresolved0004',
			{
				did: 'did:plc:unresolved0004',
				handle: 'did:plc:unresolved0004',
				displayName: undefined,
				avatar: undefined
			}
		],
		[
			'did:plc:invalid0005',
			{
				did: 'did:plc:invalid0005',
				handle: 'handle.invalid',
				displayName: 'Broken Handle',
				avatar: undefined
			}
		],
		[
			'did:plc:outsider9999',
			{
				did: 'did:plc:outsider9999',
				handle: 'outsider.bsky.social',
				displayName: 'Not In Group',
				avatar: null
			}
		]
	]);

	it('restricts candidates strictly to active group members, excludes self, dedupes devices, and skips unresolved DIDs', () => {
		const candidates = buildLocalMentionCandidates({
			memberDids: [
				'did:plc:alice0001#dev-laptop',
				'did:plc:alice0001#dev-phone',
				'did:plc:maya0002#dev-1',
				'did:plc:maya0002#dev-2',
				'did:plc:marcus0003',
				'did:plc:unresolved0004',
				'did:plc:invalid0005',
				'did:plc:missing0006'
			],
			currentUserDid: 'did:plc:alice0001#dev-web',
			profilesCache
		});

		assert.deepEqual(candidates, [
			{
				did: 'did:plc:maya0002',
				handle: 'maya.catbird.blue',
				displayName: 'Maya Lin',
				avatar: 'https://example.invalid/maya.png'
			},
			{
				did: 'did:plc:marcus0003',
				handle: 'marcus.dev',
				displayName: 'Marcus Vance',
				avatar: null
			}
		]);
	});

	it('handles did:web case normalization for self-exclusion and profile lookup', () => {
		const webProfiles = new Map<string, MentionProfileSource>([
			[
				'did:web:Example.COM',
				{
					did: 'did:web:Example.COM',
					handle: 'alice.example.com',
					displayName: 'Alice Web',
					avatar: null
				}
			],
			[
				'did:web:Peer.ORG',
				{
					did: 'did:web:Peer.ORG',
					handle: 'peer.org',
					displayName: 'Peer Org',
					avatar: null
				}
			]
		]);

		const candidates = buildLocalMentionCandidates({
			memberDids: ['did:web:Example.COM#dev1', 'did:web:Peer.ORG#dev2'],
			currentUserDid: 'did:web:example.com',
			profilesCache: webProfiles
		});

		assert.deepEqual(candidates, [
			{
				did: 'did:web:peer.org',
				handle: 'peer.org',
				displayName: 'Peer Org',
				avatar: null
			}
		]);
	});

	it('uses local fallback handles only for active members when profile cache has no valid handle', () => {
		const fallbackHandlesByDid = new Map<string, string>([
			['did:plc:unresolved0004', 'priya.bsky.social'],
			['did:plc:outsider9999', 'outsider.bsky.social']
		]);

		const candidates = buildLocalMentionCandidates({
			memberDids: ['did:plc:unresolved0004'],
			currentUserDid: 'did:plc:alice0001',
			profilesCache,
			fallbackHandlesByDid
		});

		assert.deepEqual(candidates, [
			{
				did: 'did:plc:unresolved0004',
				handle: 'priya.bsky.social',
				displayName: undefined,
				avatar: null
			}
		]);
	});
});

describe('filterAndRankMentionCandidates', () => {
	const roster: MentionCandidate[] = [
		{
			did: 'did:plc:amaya',
			handle: 'amaya.bsky.social',
			displayName: 'Amaya Cho',
			avatar: null
		},
		{
			did: 'did:plc:maya',
			handle: 'maya.catbird.blue',
			displayName: 'Maya Lin',
			avatar: null
		},
		{
			did: 'did:plc:devon',
			handle: 'devon.studio',
			displayName: 'Devon Maya-Brooks',
			avatar: null
		},
		{
			did: 'did:plc:marcus',
			handle: 'marcus.dev',
			displayName: 'Marcus Vance',
			avatar: null
		},
		{
			did: 'did:plc:zoe',
			handle: 'zoe.social',
			displayName: 'Maya Z',
			avatar: null
		}
	];

	it('returns all eligible local candidates deterministically on bare @', () => {
		const result = filterAndRankMentionCandidates(roster, '');
		assert.equal(result.length, roster.length);
		assert.deepEqual(
			result.map((c) => c.handle),
			['amaya.bsky.social', 'devon.studio', 'marcus.dev', 'maya.catbird.blue', 'zoe.social']
		);
	});

	it('ranks prefix matches before substring matches case-insensitively', () => {
		const result = filterAndRankMentionCandidates(roster, 'MaYa');
		assert.deepEqual(
			result.map((c) => c.handle),
			[
				'maya.catbird.blue', // handle prefix
				'zoe.social', // displayName prefix ("Maya Z")
				'devon.studio', // displayName word prefix ("Devon Maya-Brooks")
				'amaya.bsky.social' // handle substring ("amaya")
			]
		);
	});

	it('matches by displayName and filters out non-matching members', () => {
		const result = filterAndRankMentionCandidates(roster, 'vance');
		assert.deepEqual(
			result.map((c) => c.handle),
			['marcus.dev']
		);

		assert.deepEqual(filterAndRankMentionCandidates(roster, 'nobody'), []);
	});
});

describe('applyMentionSelection', () => {
	it('replaces bare @ and partial @query with @<handle> + trailing space and positions cursor', () => {
		const bare = extractActiveMentionQuery('@', 1);
		assert.ok(bare);
		assert.deepEqual(applyMentionSelection('@', bare, 'maya.catbird.blue'), {
			text: '@maya.catbird.blue ',
			cursor: '@maya.catbird.blue '.length
		});

		const partial = extractActiveMentionQuery('Hey @ma', 7);
		assert.ok(partial);
		assert.deepEqual(applyMentionSelection('Hey @ma', partial, 'maya.catbird.blue'), {
			text: 'Hey @maya.catbird.blue ',
			cursor: 'Hey @maya.catbird.blue '.length
		});
	});

	it('preserves trailing text and earlier mentions when replacing mid-message', () => {
		const input = 'Hi @marcus.dev, can @ma review this?';
		const cursor = 'Hi @marcus.dev, can @ma'.length;
		const mention = extractActiveMentionQuery(input, cursor);
		assert.ok(mention);

		const replaced = applyMentionSelection(input, mention, 'maya.catbird.blue');
		assert.equal(replaced.text, 'Hi @marcus.dev, can @maya.catbird.blue  review this?');
		assert.equal(replaced.cursor, 'Hi @marcus.dev, can @maya.catbird.blue '.length);
		assert.equal(replaced.text.slice(replaced.cursor), ' review this?');
	});

	it('preserves closing punctuation and surrounding emoji safely', () => {
		const input = '🎉 (@ma)';
		const cursor = '🎉 (@ma'.length;
		const mention = extractActiveMentionQuery(input, cursor);
		assert.ok(mention);

		const replaced = applyMentionSelection(input, mention, 'maya.catbird.blue');
		assert.equal(replaced.text, '🎉 (@maya.catbird.blue )');
		assert.equal(replaced.cursor, '🎉 (@maya.catbird.blue '.length);
	});
});

describe('nextMentionIndex', () => {
	it('wraps cleanly on ArrowDown and ArrowUp and handles empty lists', () => {
		assert.equal(nextMentionIndex(0, 1, 3), 1);
		assert.equal(nextMentionIndex(2, 1, 3), 0);
		assert.equal(nextMentionIndex(0, -1, 3), 2);
		assert.equal(nextMentionIndex(1, -1, 3), 0);
		assert.equal(nextMentionIndex(0, 1, 0), 0);
	});
});

describe('Composer encrypted-MLS mention privacy & ARIA contract', () => {
	it('makes zero network typeahead calls in Composer.svelte and mentions.ts', () => {
		const composerSrc = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/Composer.svelte'),
			'utf8'
		);
		const mentionsSrc = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/utils/mentions.ts'),
			'utf8'
		);

		for (const [name, src] of [
			['Composer.svelte', composerSrc],
			['mentions.ts', mentionsSrc]
		]) {
			assert.ok(
				!src.includes('searchActorsTypeahead'),
				`${name} must never call searchActorsTypeahead`
			);
			assert.ok(!src.includes('searchUsers'), `${name} must never call searchUsers`);
			assert.ok(!src.includes('searchActors'), `${name} must never call searchActors`);
		}
		assert.ok(!mentionsSrc.includes('fetch('), 'mentions.ts must never invoke fetch');
	});

	it('wires ARIA listbox/option attributes and intercepts Enter/Tab/Arrow/Escape in Composer.svelte', () => {
		const composerSrc = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/Composer.svelte'),
			'utf8'
		);

		assert.ok(composerSrc.includes('role="listbox"'), 'Popup must declare role="listbox"');
		assert.ok(composerSrc.includes('role="option"'), 'Items must declare role="option"');
		assert.ok(
			composerSrc.includes('aria-selected={isSelected}'),
			'Items must declare aria-selected'
		);
		assert.ok(
			composerSrc.includes('aria-activedescendant={activeMentionOptionId}'),
			'Textarea must bind aria-activedescendant'
		);
		assert.ok(
			composerSrc.includes("event.key === 'ArrowDown'") &&
				composerSrc.includes("event.key === 'ArrowUp'") &&
				composerSrc.includes("event.key === 'Tab'") &&
				composerSrc.includes("event.key === 'Escape'"),
			'Composer keydown handler must support ArrowDown, ArrowUp, Tab, and Escape'
		);
		assert.ok(composerSrc.includes('<Avatar'), 'Popup rows must render Avatar');
	});
});
