import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import {
	formatShortcut,
	getShortcutModifier,
	isApplePlatform
} from '../src/lib/utils/shortcuts.ts';
import {
	buildQuarantineDiagnosticsText,
	quarantineReasonCopy,
	resolveQuarantineParticipants
} from '../src/lib/stores/quarantine.ts';
import type { ProfileView } from '../src/lib/tauri.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function readSrc(relPath: string): string {
	return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

describe('Shared OS platform shortcut utility', () => {
	it('detects Apple platforms and returns ⌘ modifier', () => {
		assert.equal(isApplePlatform({ platform: 'MacIntel' }), true);
		assert.equal(isApplePlatform({ userAgentData: { platform: 'macOS' } }), true);
		assert.equal(isApplePlatform({ userAgent: 'Mozilla/5.0 (iPad; CPU OS 18_0)' }), true);
		assert.equal(getShortcutModifier(true), '⌘');
		assert.equal(formatShortcut('K', true), '⌘K');
	});

	it('detects Windows, Linux, and SSR environments and returns Ctrl+ modifier', () => {
		assert.equal(isApplePlatform({ platform: 'Win32' }), false);
		assert.equal(isApplePlatform({ platform: 'Linux x86_64' }), false);
		assert.equal(isApplePlatform({ userAgentData: { platform: 'Windows' } }), false);
		assert.equal(isApplePlatform(null), false);
		assert.equal(getShortcutModifier(false), 'Ctrl+');
		assert.equal(formatShortcut('K', false), 'Ctrl+K');
		assert.equal(formatShortcut('B', false), 'Ctrl+B');
	});

	it('uses the shared helper across messaging headers, sidebar, palette, settings, and empty workspace with zero hardcoded Cmd+ strings', () => {
		const targets = [
			'lib/components/ChatHeader.svelte',
			'lib/components/Sidebar.svelte',
			'lib/components/CommandPalette.svelte',
			'lib/components/SettingsDialog.svelte',
			'lib/components/EmptyWorkspace.svelte'
		];

		for (const file of targets) {
			const content = readSrc(file);
			assert.match(
				content,
				/from '#lib\/utils\/shortcuts\.ts'/,
				`${file} must import from #lib/utils/shortcuts.ts`
			);
			assert.equal(
				content.includes('Cmd+'),
				false,
				`${file} must not contain hardcoded Cmd+ strings`
			);
		}
	});
});

describe('Sidebar local filter vs. global search separation', () => {
	it('places the global search trigger in sidebar-header-actions instead of nesting <kbd> in .filter-input-wrap', () => {
		const sidebar = readSrc('lib/components/Sidebar.svelte');

		const filterWrapMatch = sidebar.match(
			/<div class="filter-input-wrap">([\s\S]*?)<\/div>/
		);
		assert.ok(filterWrapMatch, 'expected .filter-input-wrap in Sidebar.svelte');
		assert.equal(
			filterWrapMatch[1].includes('<kbd>'),
			false,
			'.filter-input-wrap must not nest a <kbd> command-palette button'
		);
		assert.equal(
			filterWrapMatch[1].includes('onOpenCommandPalette'),
			false,
			'.filter-input-wrap must not invoke onOpenCommandPalette'
		);
		assert.match(
			filterWrapMatch[1],
			/class="filter-clear-btn"/,
			'.filter-input-wrap must retain clear button for entered filter text'
		);

		const headerActionsMatch = sidebar.match(
			/<div class="sidebar-header-actions">([\s\S]*?)<\/div>/
		);
		assert.ok(headerActionsMatch, 'expected .sidebar-header-actions in Sidebar.svelte');
		assert.match(
			headerActionsMatch[1],
			/onclick=\{onOpenCommandPalette\}/,
			'sidebar-header-actions must contain a dedicated button that opens CommandPalette'
		);
		assert.match(
			headerActionsMatch[1],
			/aria-label="Search conversations and messages"/,
			'quick-search header button must have an accessible label'
		);
	});
});

describe('Offline composer guard with draft preservation', () => {
	it('passes offline state from +page.svelte to Composer and guards sends/attachments/voice while keeping textarea active', () => {
		const page = readSrc('routes/+page.svelte');
		assert.match(
			page,
			/offline=\{\$connection\.state === 'offline'\}/,
			'+page.svelte must pass offline={$connection.state === \'offline\'} to Composer'
		);

		const composer = readSrc('lib/components/Composer.svelte');
		assert.match(composer, /offline\s*=\s*false/);
		assert.match(composer, /const sendBlocked = \$derived\(disabled \|\| offline\)/);
		assert.match(composer, /id="composer-offline-hint"/);
		assert.match(composer, /disabled=\{disabled\}/, 'textarea disabled prop must remain tied only to disabled, not offline');
		assert.match(composer, /drafts\.setDraft\(conversationId, text\)/);
	});
});

describe('Plain-language quarantine recovery and collapsed diagnostics', () => {
	it('returns plain-language reason explanations without protocol jargon', () => {
		const tags = [
			'peer_bad_commit',
			'multi_peer_bad_commits',
			'repeated_framing_failures',
			'unknown_tag'
		];
		for (const tag of tags) {
			const copy = quarantineReasonCopy(tag);
			assert.ok(copy.length > 0);
			assert.equal(/invalid commits/i.test(copy), false, `${tag} must not mention invalid commits`);
			assert.equal(/framing failure/i.test(copy), false, `${tag} must not mention framing failure`);
			assert.equal(copy.includes('—'), false, `${tag} must not contain em-dash`);
		}
	});

	it('resolves participant display names and handles and deduplicates device DIDs', () => {
		const cache = new Map<string, ProfileView>([
			[
				'did:plc:alice123',
				{
					did: 'did:plc:alice123',
					handle: 'alice.bsky.social',
					displayName: 'Alice'
				}
			],
			[
				'did:plc:bob456',
				{
					did: 'did:plc:bob456',
					handle: 'bob.bsky.social'
				}
			]
		]);

		const resolved = resolveQuarantineParticipants(cache, [
			'did:plc:alice123#dev1',
			'did:plc:alice123#dev2',
			'did:plc:bob456#dev1'
		]);

		assert.deepEqual(resolved, [
			{ key: 'did:plc:alice123', name: 'Alice', handle: '@alice.bsky.social' },
			{ key: 'did:plc:bob456', name: '@bob.bsky.social', handle: null }
		]);
	});

	it('formats clipboard diagnostics text with conversation ID, tag, timestamp, and device IDs', () => {
		const text = buildQuarantineDiagnosticsText('convo-1', {
			reasonTag: 'peer_bad_commit',
			sinceMs: Date.UTC(2026, 11, 27, 12, 0, 0),
			suspectedDids: ['did:plc:alice123#dev1']
		});
		assert.match(text, /Conversation ID: convo-1/);
		assert.match(text, /Diagnostic tag: peer_bad_commit/);
		assert.match(text, /Paused since: 2026-12-27T12:00:00\.000Z/);
		assert.match(text, /Device IDs: did:plc:alice123#dev1/);
	});

	it('removes protocol jargon from QuarantineBanner and ConversationInspector and puts raw tags/DIDs in collapsed diagnostics', () => {
		const forbidden = ['encrypted epoch', 'invalid commits', 'framing failure burst', 'Reason code'];
		for (const file of [
			'lib/stores/quarantine.ts',
			'lib/components/QuarantineBanner.svelte',
			'lib/components/ConversationInspector.svelte'
		]) {
			const content = readSrc(file);
			for (const phrase of forbidden) {
				assert.equal(
					content.includes(phrase),
					false,
					`${file} must not contain "${phrase}"`
				);
			}
		}

		const banner = readSrc('lib/components/QuarantineBanner.svelte');
		assert.match(banner, /<details class="diagnostics-details">/);
		assert.match(banner, /Copy diagnostics/);

		const inspector = readSrc('lib/components/ConversationInspector.svelte');
		assert.match(inspector, /<details class="diagnostics-details">/);
		assert.match(inspector, /Copy diagnostics/);
	});
});

describe('Voice recorder duration cap and staged composer preview', () => {
	it('enforces a max duration cap in VoiceRecorder and stops to review instead of immediate send', () => {
		const recorder = readSrc('lib/components/VoiceRecorder.svelte');
		assert.match(recorder, /export const MAX_VOICE_DURATION_MS\s*=/);
		assert.match(recorder, /maxDurationMs\s*=\s*MAX_VOICE_DURATION_MS/);
		assert.match(recorder, /elapsed >= maxDurationMs/);
		assert.match(recorder, /aria-label="Stop recording to review"/);
		assert.equal(
			recorder.includes('aria-label="Send voice message"'),
			false,
			'VoiceRecorder stop button must not be labeled Send voice message'
		);
	});

	it('stages recorded audio in Composer with VoicePlayer playback, discard, explicit send, and object URL cleanup', () => {
		const composer = readSrc('lib/components/Composer.svelte');
		assert.match(composer, /import VoicePlayer from '\.\/VoicePlayer\.svelte'/);
		assert.match(composer, /let pendingVoice = \$state<PendingVoice \| null>\(null\)/);
		assert.match(composer, /<VoicePlayer audio=\{pendingVoice\.audio\}/);
		assert.match(composer, /aria-label="Discard voice message"/);
		assert.match(composer, /aria-label="Send voice message"/);
		assert.match(composer, /revokeTrackedObjectUrl\(pendingVoice\.previewUrl\)/);

		// handleVoiceRecorded must stage rather than immediately calling messages.sendVoice
		const onRecordedBody = composer.match(
			/function handleVoiceRecorded\([\s\S]*?\n\t\}/
		);
		assert.ok(onRecordedBody, 'expected handleVoiceRecorded function in Composer.svelte');
		assert.equal(
			onRecordedBody[0].includes('messages.sendVoice'),
			false,
			'handleVoiceRecorded must stage audio for review instead of calling messages.sendVoice immediately'
		);
	});
});
