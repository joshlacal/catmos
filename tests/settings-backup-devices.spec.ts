import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import { openSettings, resetUi, ui, type SettingsTab } from '../src/lib/stores/ui.ts';
import { plainBackupMessage } from '../src/lib/backup-actions.ts';
import { deriveBackupEnrollmentFlags } from '../src/lib/components/settings/backup-settings-helpers.ts';
import { OAUTH_RETURN_TO_KEY, resolveOAuthCallbackDestination } from '../src/lib/invite-links.ts';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SRC = path.join(ROOT, 'src');

function read(rel: string): string {
	return fs.readFileSync(path.join(SRC, rel), 'utf8');
}

describe('Unified Backup and Devices in SettingsDialog', () => {
	it('expands SettingsTab and ui.openSettings to support backup and devices tabs', () => {
		resetUi();
		const tabs: SettingsTab[] = [
			'appearance',
			'notifications',
			'backup',
			'devices',
			'account',
			'shortcuts'
		];
		for (const tab of tabs) {
			openSettings(tab);
			assert.equal(get(ui).showSettings, true);
			assert.equal(get(ui).settingsTab, tab);
		}
		resetUi();
	});

	it('routes ConnectionStatus rebind action directly to the Devices tab with a visible reconnect control', () => {
		const conn = read('lib/components/ConnectionStatus.svelte');
		assert.match(conn, /case 'rebind':\s*openSettings\('devices'\);/);
		assert.ok(!conn.includes("openSettings('account')"), 'rebind must not dead-end on account tab');

		const devicesTab = read('lib/components/settings/DevicesSettingsTab.svelte');
		assert.ok(
			devicesTab.includes('Reconnect device'),
			'Devices tab must expose Reconnect device button'
		);
		assert.ok(
			devicesTab.includes('ensureChatEnrolled'),
			'Reconnect device must run ensureChatEnrolled'
		);
	});

	it('drives Backup tab protection/restore visibility from chatEnrollment', () => {
		const needsRestore = deriveBackupEnrollmentFlags(
			{ state: 'needs_restore', protected: true },
			null,
			false,
			null
		);
		assert.equal(needsRestore.protectionBlocked, true);
		assert.equal(needsRestore.needsAttention, true);

		const activeUnprotected = deriveBackupEnrollmentFlags(
			{ state: 'active', protected: false },
			null,
			false,
			null
		);
		assert.equal(activeUnprotected.protectionBlocked, false);
		assert.equal(activeUnprotected.isProtected, false);
		assert.equal(activeUnprotected.needsAttention, false);

		const pendingApproval = deriveBackupEnrollmentFlags(
			{ state: 'active', protected: true },
			null,
			true,
			null
		);
		assert.equal(pendingApproval.protectionBlocked, true);
		assert.equal(pendingApproval.isProtected, true);
	});

	it('strips protocol jargon (ATProto Spaces, Labyrinth, Partridge, PRF) in plainBackupMessage()', () => {
		const cleaned = plainBackupMessage(
			new Error('ATProto Spaces rejected Labyrinth Partridge PRF payload')
		);
		assert.doesNotMatch(cleaned, /ATProto Spaces/i);
		assert.doesNotMatch(cleaned, /\bLabyrinth\b/i);
		assert.doesNotMatch(cleaned, /\bPartridge\b/i);
		assert.doesNotMatch(cleaned, /\bPRF\b/);
	});

	it('routes all backup and device catch handlers through plainBackupMessage()', () => {
		const files = [
			'lib/components/settings/BackupSettingsTab.svelte',
			'lib/components/settings/DevicesSettingsTab.svelte',
			'lib/components/settings/DeviceLinkingPanel.svelte',
			'lib/components/DeviceSecurityBanner.svelte'
		];
		for (const file of files) {
			const content = read(file);
			assert.ok(
				content.includes('plainBackupMessage'),
				`${file} must import and use plainBackupMessage`
			);
			assert.doesNotMatch(
				content,
				/errorBanner\s*=\s*err instanceof Error/,
				`${file} must not assign raw Error.message directly to errorBanner`
			);
			assert.doesNotMatch(
				content,
				/errorBanner\s*=\s*String\(err\)/,
				`${file} must not assign String(err) directly to errorBanner`
			);
		}
	});

	it('replaces three simultaneous pairing forms with a two-role switcher and does not pre-fill otcInput', () => {
		const panel = read('lib/components/settings/DeviceLinkingPanel.svelte');
		assert.ok(panel.includes('Link this device'));
		assert.ok(panel.includes('Approve another device'));
		assert.ok(panel.includes("role === 'link'"));
		assert.doesNotMatch(
			panel,
			/otcInput\s*=\s*(started\.six_digit_code|sixDigit|offer\.six_digit_code)/,
			'handleOfferOtc must not pre-fill otcInput'
		);
	});

	it('has a single fail-closed account deletion flow in SettingsDialog + +page.svelte', () => {
		const mainPage = read('routes/+page.svelte');
		const resetFn =
			mainPage.match(/async function handleResetLocalStorage\(\)\s*\{[^}]*\}/)?.[0] ?? '';
		assert.ok(
			resetFn.includes('auth.deleteAccountData'),
			'handleResetLocalStorage must call auth.deleteAccountData'
		);
		assert.ok(
			!resetFn.includes('auth.logout('),
			'handleResetLocalStorage must not call auth.logout()'
		);

		const backupRoute = read('routes/settings/backup/+page.svelte');
		assert.ok(
			!backupRoute.includes('deleteAccountData'),
			'backup route must not duplicate account deletion'
		);

		const backupTab = read('lib/components/settings/BackupSettingsTab.svelte');
		assert.ok(
			!backupTab.includes('deleteAccountData'),
			'BackupSettingsTab must not duplicate account deletion'
		);

		const settingsDialog = read('lib/components/SettingsDialog.svelte');
		assert.ok(settingsDialog.includes('Your Bluesky account stays intact.'));
		assert.ok(settingsDialog.includes('auth.deleteAccountData'));
	});

	it('hides raw DID, runtime, cipher suite, and manual UUID tools inside Technical details disclosures', () => {
		const settingsDialog = read('lib/components/SettingsDialog.svelte');
		assert.match(
			settingsDialog,
			/<details class="technical-details">[\s\S]*?Technical details[\s\S]*?Web \(WASM \+ OPFS\)[\s\S]*?End-to-end encrypted with MLS[\s\S]*?<\/details>/
		);

		const backupTab = read('lib/components/settings/BackupSettingsTab.svelte');
		assert.match(
			backupTab,
			/<details class="settings-card technical-details">[\s\S]*?Technical details[\s\S]*?MLS_128_MLKEM768X25519_AES128GCM[\s\S]*?reindex-convo-input[\s\S]*?<\/details>/
		);
	});

	it('redirects /settings/backup and /settings/labyrinth into openSettings("backup") and preserves OAuth allowlist', () => {
		const backupRoute = read('routes/settings/backup/+page.svelte');
		assert.ok(backupRoute.includes("openSettings('backup')"));
		assert.ok(backupRoute.includes("goto('/', { replaceState: true })"));

		const labyrinthRoute = read('routes/settings/labyrinth/+page.svelte');
		assert.ok(labyrinthRoute.includes("goto('/settings/backup', { replaceState: true })"));

		const sidebar = read('lib/components/Sidebar.svelte');
		assert.ok(!sidebar.includes('href="/settings/backup"'));
		assert.ok(sidebar.includes("onOpenSettings('backup')"));

		const map = new Map<string, string>();
		const storage = {
			getItem: (k: string) => map.get(k) ?? null,
			setItem: (k: string, v: string) => void map.set(k, v),
			removeItem: (k: string) => void map.delete(k)
		};
		storage.setItem(OAUTH_RETURN_TO_KEY, '/settings/backup');
		assert.equal(resolveOAuthCallbackDestination(storage), '/settings/backup');
	});

	it('wires web archive restore, single-conversation restore, and queue flush to WasmMlsClient without stubs', () => {
		const worker = read('lib/mls-worker.ts');
		assert.ok(
			worker.includes('restoreArchivedConversations: async () =>'),
			'mls-worker must expose restoreArchivedConversations'
		);
		assert.ok(
			worker.includes('restoreConversationFromOwnerMailbox: async (conversationId: string) =>'),
			'mls-worker must expose restoreConversationFromOwnerMailbox'
		);
		assert.ok(
			worker.includes('flushLabyrinthQueue: async () =>'),
			'mls-worker must expose flushLabyrinthQueue'
		);

		const wasmBridge = read('lib/wasm.ts');
		const restoreAllFn =
			wasmBridge.match(
				/export async function restoreArchivedLabyrinthConversations[\s\S]*?\n\}/
			)?.[0] ?? '';
		assert.ok(
			restoreAllFn.includes('w.restoreArchivedConversations()'),
			'restoreArchivedLabyrinthConversations must call worker restoreArchivedConversations'
		);
		assert.ok(
			!restoreAllFn.includes('w.syncUnified()'),
			'restoreArchivedLabyrinthConversations must not fall back to syncUnified'
		);
		assert.ok(
			!restoreAllFn.includes('conversationsDiscovered: 0'),
			'restoreArchivedLabyrinthConversations must not return hardcoded zeros'
		);

		const restoreOneFn =
			wasmBridge.match(
				/export async function restoreLabyrinthConversationHistory[\s\S]*?\n\}/
			)?.[0] ?? '';
		assert.ok(
			restoreOneFn.includes('w.restoreConversationFromOwnerMailbox('),
			'restoreLabyrinthConversationHistory must call worker restoreConversationFromOwnerMailbox'
		);
		assert.ok(
			!restoreOneFn.includes('verifyAndReindexLabyrinthHistory'),
			'restoreLabyrinthConversationHistory must not delegate to verifyAndReindexLabyrinthHistory'
		);

		const backfillFn =
			wasmBridge.match(/export async function syncLabyrinthBackfill[\s\S]*?\n\}/)?.[0] ?? '';
		assert.ok(
			backfillFn.includes('w.restoreArchivedConversations()'),
			'syncLabyrinthBackfill must restore archived conversations on web'
		);
		assert.ok(
			backfillFn.includes('w.flushLabyrinthQueue()'),
			'syncLabyrinthBackfill must flush outbound archive queue on web'
		);
		assert.ok(
			!backfillFn.includes('w.syncUnified()'),
			'syncLabyrinthBackfill must not call syncUnified directly'
		);

		const backupTab = read('lib/components/settings/BackupSettingsTab.svelte');
		const syncHandler =
			backupTab.match(/async function handleSyncBackfillNow\(\)[\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			syncHandler.includes('restoreArchivedLabyrinthConversations(did)'),
			'handleSyncBackfillNow must use unified restoreArchivedLabyrinthConversations'
		);
		assert.ok(
			syncHandler.includes('flushLabyrinthQueue(did)'),
			'handleSyncBackfillNow must flush outbound archive queue on web'
		);
		assert.ok(
			syncHandler.includes(
				'History synced. Restored ${summary.messagesRestored} message(s) across ${summary.conversationsRestored} conversation(s).'
			),
			'handleSyncBackfillNow must report restored counts on both web and desktop'
		);
		assert.ok(
			!syncHandler.includes("statusBanner = 'History synced.';"),
			'handleSyncBackfillNow must not show bare "History synced." banner on web'
		);
	});
});
