import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, it } from 'node:test';
import { get } from 'svelte/store';
import {
	announceStatus,
	cancelStatusAnnouncement,
	liveMessages
} from '../src/lib/utils/announcer.ts';
import {
	validateLiveOtcResponseInput,
	validateOtcCompletionInput,
	validateRecoveryCodeInput,
	validateReindexConversationId
} from '../src/lib/components/settings/backup-settings-helpers.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function readSrc(relPath: string): string {
	return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

function resetLiveMessages() {
	cancelStatusAnnouncement();
	liveMessages.set({
		polite: '',
		assertive: '',
		politeSeq: 0,
		assertiveSeq: 0
	});
}

function sleep(ms: number): Promise<void> {
	return new Promise((resolve) => setTimeout(resolve, ms));
}

describe('Debounced status announcer helper (WCAG 2.2 SC 4.1.3)', () => {
	afterEach(() => {
		resetLiveMessages();
	});

	it('coalesces rapid updates on the same key and routes the settled message through liveMessages', async () => {
		resetLiveMessages();

		announceStatus('sidebar-status', 'Loading conversations...', { delayMs: 30 });
		announceStatus('sidebar-status', 'No conversations match "al"', { delayMs: 30 });
		announceStatus('sidebar-status', 'No conversations match "alice"', { delayMs: 30 });

		assert.equal(get(liveMessages).polite, '');
		assert.equal(get(liveMessages).politeSeq, 0);

		await sleep(55);

		const snap = get(liveMessages);
		assert.equal(snap.polite, 'No conversations match "alice"');
		assert.equal(snap.politeSeq, 1);
	});

	it('cancels pending announcements when cleared with empty text or cancelStatusAnnouncement()', async () => {
		resetLiveMessages();

		announceStatus('user-search:a', 'Searching accounts...', { delayMs: 30 });
		announceStatus('user-search:a', '   ', { delayMs: 30 });

		announceStatus('user-search:b', 'Searching accounts...', { delayMs: 30 });
		cancelStatusAnnouncement('user-search:b');

		await sleep(55);

		const snap = get(liveMessages);
		assert.equal(snap.polite, '');
		assert.equal(snap.politeSeq, 0);
	});

	it('isolates independent keys and supports assertive priority or immediate delivery', async () => {
		resetLiveMessages();

		announceStatus('key-a', 'First polite update', { delayMs: 0 });
		assert.equal(get(liveMessages).polite, 'First polite update');
		assert.equal(get(liveMessages).politeSeq, 1);

		announceStatus('key-b', 'Urgent validation failure', { delayMs: 20, priority: 'assertive' });
		await sleep(45);

		const snap = get(liveMessages);
		assert.equal(snap.assertive, 'Urgent validation failure');
		assert.equal(snap.assertiveSeq, 1);
	});
});

describe('Backup and device-linking empty-submission validation (WCAG 2.2 SC 3.3.1)', () => {
	it('rejects blank recovery code submissions with inline error and focus target', () => {
		const blank = validateRecoveryCodeInput('   ');
		assert.equal(blank.valid, false);
		assert.equal(blank.firstInvalidField, 'restoreCode');
		assert.ok(blank.errors.restoreCode && blank.errors.restoreCode.length > 0);
		assert.equal(blank.announcement, blank.errors.restoreCode);

		const valid = validateRecoveryCodeInput('ABCD-1234');
		assert.equal(valid.valid, true);
		assert.equal(valid.firstInvalidField, null);
		assert.deepEqual(valid.errors, {});
	});

	it('rejects blank conversation ID submissions for archive restore and re-index', () => {
		const blank = validateReindexConversationId('');
		assert.equal(blank.valid, false);
		assert.equal(blank.firstInvalidField, 'conversationId');
		assert.ok(blank.errors.conversationId && blank.errors.conversationId.length > 0);

		const valid = validateReindexConversationId('00000000-0000-4000-8000-000000000000');
		assert.equal(valid.valid, true);
		assert.equal(valid.firstInvalidField, null);
	});

	it('rejects blank 6-digit OTC completion submissions', () => {
		const blank = validateOtcCompletionInput('\t\n ');
		assert.equal(blank.valid, false);
		assert.equal(blank.firstInvalidField, 'otcCode');
		assert.ok(blank.errors.otcCode && blank.errors.otcCode.length > 0);

		const valid = validateOtcCompletionInput('123456');
		assert.equal(valid.valid, true);
		assert.equal(valid.firstInvalidField, null);
	});

	it('validates both live OTC responder fields and points focus to the first empty input', () => {
		const bothBlank = validateLiveOtcResponseInput('', '  ');
		assert.equal(bothBlank.valid, false);
		assert.equal(bothBlank.firstInvalidField, 'sessionId');
		assert.ok(bothBlank.errors.sessionId);
		assert.ok(bothBlank.errors.code);

		const codeBlank = validateLiveOtcResponseInput('deadbeef', '');
		assert.equal(codeBlank.valid, false);
		assert.equal(codeBlank.firstInvalidField, 'code');
		assert.equal(codeBlank.errors.sessionId, undefined);
		assert.ok(codeBlank.errors.code);

		const valid = validateLiveOtcResponseInput('deadbeef', '123-456');
		assert.equal(valid.valid, true);
		assert.equal(valid.firstInvalidField, null);
		assert.deepEqual(valid.errors, {});
	});
});

describe('Shared live-region and form-error accessibility wiring (WCAG 2.2 SC 4.1.3 / 3.3.1 / 1.3.1)', () => {
	it('removes aria-live="off" suppression in VoiceRecorder and announces lifecycle milestones', () => {
		const recorder = readSrc('lib/components/VoiceRecorder.svelte');
		assert.equal(
			recorder.includes('aria-live="off"'),
			false,
			'VoiceRecorder must not use aria-live="off" suppression'
		);
		assert.match(recorder, /announce\('Voice recording started'\)/);
		assert.match(recorder, /announce\('Voice recording stopped'\)/);
		assert.match(recorder, /announce\('Voice recording cancelled'\)/);
	});

	it('keeps polite and assertive live containers persistently mounted in StatusBannerRegion and settings tabs', () => {
		const region = readSrc('lib/components/StatusBannerRegion.svelte');
		assert.match(region, /role="status"[^>]*aria-live="polite"/);
		assert.match(region, /role="alert"[^>]*aria-live="assertive"/);

		const backupTab = readSrc('lib/components/settings/BackupSettingsTab.svelte');
		assert.match(backupTab, /<StatusBannerRegion\s+items=\{bannerItems\}\s*\/>/);
		assert.match(backupTab, /validateRecoveryCodeInput/);
		assert.match(backupTab, /validateReindexConversationId/);

		const devicesTab = readSrc('lib/components/settings/DevicesSettingsTab.svelte');
		assert.match(devicesTab, /<StatusBannerRegion\s+items=\{bannerItems\}\s*\/>/);

		const linkingPanel = readSrc('lib/components/settings/DeviceLinkingPanel.svelte');
		assert.match(linkingPanel, /validateOtcCompletionInput/);
		assert.match(linkingPanel, /validateLiveOtcResponseInput/);
		assert.match(linkingPanel, /otcResponderSessionIdEl\?\.focus\(\)/);
		assert.match(linkingPanel, /otcResponderCodeEl\?\.focus\(\)/);
	});

	it('wires polite status announcements across QuarantineBanner, Sidebar, UserSearch, CommandPalette, and NewConversationDialog', () => {
		const quarantine = readSrc('lib/components/QuarantineBanner.svelte');
		assert.match(
			quarantine,
			/announce\('Conversation paused\. Some messages could not be verified\.'\)/
		);
		assert.match(quarantine, /announce\('Resetting conversation\.\.\.'\)/);

		const sidebar = readSrc('lib/components/Sidebar.svelte');
		assert.match(sidebar, /announceStatus\('sidebar-status'/);

		const userSearch = readSrc('lib/components/UserSearch.svelte');
		assert.match(userSearch, /announceStatus\(key, message/);
		assert.match(userSearch, /invalid\s*=\s*false/);
		assert.match(userSearch, /describedBy\s*=\s*undefined/);
		assert.match(userSearch, /aria-invalid=\{isInvalid \? 'true' : 'false'\}/);
		assert.match(userSearch, /aria-describedby=\{resolvedDescribedBy\}/);

		const palette = readSrc('lib/components/CommandPalette.svelte');
		assert.match(palette, /announceStatus\('command-palette'/);

		const newConvo = readSrc('lib/components/NewConversationDialog.svelte');
		assert.match(newConvo, /announceStatus\('new-convo-smart-split'/);
		assert.match(newConvo, /describedBy=\{membersError \? 'new-convo-members-error' : undefined\}/);
	});

	it('binds aria-invalid and aria-describedby to inline errors in onboarding, join, inspector, and QR views', () => {
		const stepRestore = readSrc('lib/components/welcome/StepRestore.svelte');
		assert.match(stepRestore, /aria-invalid=\{error \? 'true' : 'false'\}/);
		assert.match(
			stepRestore,
			/aria-describedby=\{error \? 'welcome-recovery-code-error' : undefined\}/
		);
		assert.match(stepRestore, /id="welcome-recovery-code-error"/);

		const joinPage = readSrc('routes/join/+page.svelte');
		assert.match(
			joinPage,
			/aria-invalid=\{loginValidationError \|\| \$auth\.error \? 'true' : 'false'\}/
		);
		assert.match(joinPage, /id="join-login-handle-error"/);
		assert.match(joinPage, /id="join-login-auth-error"/);

		const inspector = readSrc('lib/components/ConversationInspector.svelte');
		assert.match(
			inspector,
			/aria-describedby=\{metadataError \? 'inspector-group-name-error' : undefined\}/
		);
		assert.match(inspector, /id="inspector-group-name-error"/);
		assert.match(
			inspector,
			/describedBy=\{addMembersError \? 'inspector-add-members-error' : undefined\}/
		);
		assert.match(inspector, /id="inspector-add-members-error"/);

		const qrSheet = readSrc('lib/components/QrApprovalSheet.svelte');
		assert.match(qrSheet, /aria-invalid=\{error \? 'true' : 'false'\}/);
		assert.match(qrSheet, /id="qr-check-code-error"/);

		const groupBanners = readSrc('lib/components/GroupThreadBanners.svelte');
		assert.match(groupBanners, /class="repin-error" role="alert"/);

		const securityBanner = readSrc('lib/components/DeviceSecurityBanner.svelte');
		assert.match(
			securityBanner,
			/class="device-security-live-region"[\s\S]*role="alert"[\s\S]*aria-live="assertive"/
		);
	});
});
