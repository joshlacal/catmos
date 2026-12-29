import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function readSrc(relPath: string): string {
	return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

describe('Accessible names, heading hierarchy, and page titles (WCAG 2.2 SC 2.5.3 / 4.1.2 / 1.3.1 / 2.4.2)', () => {
	it('preserves visible button labels without overriding aria-label (SC 2.5.3)', () => {
		const rootPage = readSrc('routes/+page.svelte');
		const expandBtn = rootPage.match(
			/<button\b[^>]*class="[^"]*expand-sidebar-btn[^"]*"[^>]*>[\s\S]*?<\/button>/
		);
		assert.ok(expandBtn, 'expected expand-sidebar-btn in src/routes/+page.svelte');
		assert.doesNotMatch(
			expandBtn[0],
			/\baria-label\s*=/,
			'expand-sidebar-btn must not override visible text with aria-label'
		);
		assert.match(expandBtn[0], /<span>Conversations<\/span>/);
		assert.match(expandBtn[0], /<span class="visually-hidden">\s+sidebar<\/span>/);

		const sidebar = readSrc('lib/components/Sidebar.svelte');
		const accountBtn = sidebar.match(/<button\b[^>]*class="account-btn"[^>]*>[\s\S]*?<\/button>/);
		assert.ok(accountBtn, 'expected account-btn in src/lib/components/Sidebar.svelte');
		assert.doesNotMatch(
			accountBtn[0],
			/\baria-label\s*=/,
			'account-btn must not override visible account name with aria-label'
		);
		assert.match(accountBtn[0], /<span class="visually-hidden">[^<]+<\/span>/);

		const messageBubble = readSrc('lib/components/MessageBubble.svelte');
		const replyQuoteBtn = messageBubble.match(
			/<button\b[^>]*class="reply-quote"[^>]*>[\s\S]*?<\/button>/
		);
		assert.ok(
			replyQuoteBtn,
			'expected reply-quote button in src/lib/components/MessageBubble.svelte'
		);
		assert.doesNotMatch(
			replyQuoteBtn[0],
			/\baria-label\s*=/,
			'reply-quote button must not override visible sender/preview with aria-label'
		);
		assert.match(replyQuoteBtn[0], /<span class="visually-hidden">[^<]+<\/span>/);
	});

	it('avoids prohibited ARIA naming attributes on generic span, p, and code elements (SC 4.1.2)', () => {
		const bskyEmbed = readSrc('lib/components/BlueskyEmbed.svelte');
		const statSpans = [...bskyEmbed.matchAll(/<span\b[^>]*class="bsky-stat[^"]*"[^>]*>/g)];
		assert.equal(statSpans.length, 3, 'expected 3 bsky-stat spans in BlueskyEmbed.svelte');
		for (const match of statSpans) {
			assert.doesNotMatch(
				match[0],
				/\baria-label(?:ledby)?\s*=/,
				`bsky-stat span must not carry prohibited ARIA naming attributes: ${match[0]}`
			);
		}
		assert.equal(
			(bskyEmbed.match(/<span aria-hidden="true">\{formatCount\(/g) ?? []).length,
			3,
			'expected formatted Bluesky stat counts to be aria-hidden="true"'
		);
		assert.equal(
			(bskyEmbed.match(/<span class="visually-hidden">/g) ?? []).length,
			3,
			'expected visually-hidden labels for all 3 Bluesky stat counts'
		);

		const convoRow = readSrc('lib/components/ConversationRow.svelte');
		const unreadBadge = convoRow.match(
			/<span\b[^>]*class="unread-badge[^"]*"[^>]*>[\s\S]*?<\/span>\s*<\/span>\s*\{\/if\}/
		);
		assert.ok(unreadBadge, 'expected unread-badge markup in ConversationRow.svelte');
		const unreadOpenTag = convoRow.match(/<span\b[^>]*class="unread-badge[^"]*"[^>]*>/);
		assert.ok(unreadOpenTag);
		assert.doesNotMatch(
			unreadOpenTag[0],
			/\baria-label(?:ledby)?\s*=/,
			'unread-badge span must not carry prohibited ARIA naming attributes'
		);
		assert.match(unreadBadge[0], /<span aria-hidden="true">/);
		assert.match(unreadBadge[0], /<span class="visually-hidden">/);

		const pairingPanel = readSrc('lib/components/welcome/PairingPanel.svelte');
		const pairCodeTag = pairingPanel.match(/<p\b[^>]*class="pair-code"[^>]*>/);
		assert.ok(pairCodeTag, 'expected <p class="pair-code"> in PairingPanel.svelte');
		assert.doesNotMatch(
			pairCodeTag[0],
			/\baria-label(?:ledby)?\s*=/,
			'pair-code paragraph must not carry prohibited ARIA naming attributes'
		);
		assert.match(
			pairingPanel,
			/<p class="pair-code">\s*<span aria-hidden="true">\{formatPairingCode\(offer\.code\)\}<\/span>\s*<span class="visually-hidden">Your pairing code: \{offer\.code\.split\(''\)\.join\(' '\)\}<\/span>\s*<\/p>/
		);

		const pairSessionCode = pairingPanel.match(/<code\b[^>]*class="pair-session-id"[^>]*>/);
		assert.ok(pairSessionCode, 'expected <code class="pair-session-id"> in PairingPanel.svelte');
		assert.doesNotMatch(
			pairSessionCode[0],
			/\baria-label(?:ledby)?\s*=/,
			'pair-session-id code element must not carry prohibited ARIA naming attributes'
		);
		assert.match(
			pairingPanel,
			/<dl\b[^>]*>[\s\S]*<dt\b[^>]*>[\s\S]*<dd\b[^>]*>[\s\S]*<code class="pair-session-id">/
		);
	});

	it('maintains sequential heading levels in FollowsOnChat and GroupInviteSettings modals (SC 1.3.1)', () => {
		const followsOnChat = readSrc('lib/components/FollowsOnChat.svelte');
		assert.match(
			followsOnChat,
			/<h2 class="picker-title">People you follow on Catbird Chat<\/h2>/,
			'FollowsOnChat picker variant must render h2 under modal h1 headings'
		);
		assert.doesNotMatch(
			followsOnChat,
			/<h3 class="picker-title">/,
			'FollowsOnChat must not skip from h1 to h3'
		);

		const groupInvite = readSrc('lib/components/GroupInviteSettings.svelte');
		assert.match(
			groupInvite,
			/\{#if isModal\}\s*<h3 class="subsection-heading">Private invite links \(\{scopedLinks\.length\}\)<\/h3>\s*\{:else\}\s*<h4 class="subsection-heading">Private invite links \(\{scopedLinks\.length\}\)<\/h4>\s*\{\/if\}/,
			'GroupInviteSettings must render h3 for subsection-heading when isModal is true and h4 otherwise'
		);
	});

	it('provides descriptive page titles on settings backup and labyrinth redirect routes (SC 2.4.2)', () => {
		const backupRoute = readSrc('routes/settings/backup/+page.svelte');
		assert.match(
			backupRoute,
			/<svelte:head>\s*<title>Encrypted backup · Catbird Chat<\/title>\s*<\/svelte:head>/
		);

		const labyrinthRoute = readSrc('routes/settings/labyrinth/+page.svelte');
		assert.match(
			labyrinthRoute,
			/<svelte:head>\s*<title>Encrypted backup · Catbird Chat<\/title>\s*<\/svelte:head>/
		);
		assert.match(
			labyrinthRoute,
			/goto\('\/settings\/backup',\s*\{\s*replaceState:\s*true\s*\}\)/,
			'settings/labyrinth route must continue redirecting to /settings/backup'
		);
	});
});
