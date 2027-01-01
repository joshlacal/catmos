import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';
import { wasmPkgEntry } from '../scripts/wasm-package.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import {
	__setWorkerFactoryForTests,
	syncLabyrinthBackfill,
	type LabyrinthBackupStatusView
} from '../src/lib/wasm.ts';
import { openSettings, resetUi, ui, type SettingsTab } from '../src/lib/stores/ui.ts';
import { plainBackupMessage } from '../src/lib/backup-actions.ts';
import {
	deriveBackupEnrollmentFlags,
	deriveWebBackfillSyncBanners
} from '../src/lib/components/settings/backup-settings-helpers.ts';
import { OAUTH_RETURN_TO_KEY, resolveOAuthCallbackDestination } from '../src/lib/invite-links.ts';
import { createDemoDataset, createDemoWorkerFactory } from '../src/lib/dev/fixtures.ts';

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

	it('keeps web queue flush wired while gating unavailable archive restore actions until pinned', () => {
		const worker = read('lib/mls-worker.ts');
		assert.ok(
			worker.includes('flushLabyrinthQueue: async () =>'),
			'mls-worker must expose flushLabyrinthQueue'
		);
		assert.ok(
			!worker.includes('requireUnified().restoreArchivedConversations'),
			'mls-worker must not call absent restoreArchivedConversations on pinned WasmMlsClient'
		);
		assert.ok(
			!worker.includes('requireUnified().restoreConversationFromOwnerMailbox'),
			'mls-worker must not call absent restoreConversationFromOwnerMailbox on pinned WasmMlsClient'
		);

		const wasmBridge = read('lib/wasm.ts');
		assert.ok(
			wasmBridge.includes('export const supportsLabyrinthArchiveRestore = isTauri;'),
			'wasm.ts must export supportsLabyrinthArchiveRestore gated on isTauri until web restore is pinned'
		);

		const restoreAllFn =
			wasmBridge.match(
				/export async function restoreArchivedLabyrinthConversations[\s\S]*?\n\}/
			)?.[0] ?? '';
		assert.ok(
			restoreAllFn.includes(
				"throw new Error('Archive restore is not yet available in browser builds.')"
			),
			'restoreArchivedLabyrinthConversations must reject on web rather than returning hardcoded zeros'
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
			restoreOneFn.includes(
				"throw new Error('Conversation archive restore is not yet available in browser builds.')"
			),
			'restoreLabyrinthConversationHistory must reject on web rather than delegating to verifyAndReindexLabyrinthHistory'
		);
		assert.ok(
			!restoreOneFn.includes('verifyAndReindexLabyrinthHistory'),
			'restoreLabyrinthConversationHistory must not delegate to verifyAndReindexLabyrinthHistory'
		);

		const backfillFn =
			wasmBridge.match(/export async function syncLabyrinthBackfill[\s\S]*?\n\}/)?.[0] ?? '';
		assert.ok(
			backfillFn.includes('await w.syncUnified();'),
			'syncLabyrinthBackfill must run syncUnified on web'
		);
		assert.ok(
			backfillFn.includes("getWorkerMethod(w, 'flushLabyrinthQueue')"),
			'syncLabyrinthBackfill must flush outbound archive queue on web via getWorkerMethod'
		);
		assert.ok(
			!backfillFn.includes('w.restoreArchivedConversations()'),
			'syncLabyrinthBackfill must not call absent restoreArchivedConversations on web'
		);

		const backupTab = read('lib/components/settings/BackupSettingsTab.svelte');
		const syncHandler =
			backupTab.match(/async function handleSyncBackfillNow\(\)[\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			syncHandler.includes('if (supportsLabyrinthArchiveRestore)'),
			'handleSyncBackfillNow must gate archive restore behind supportsLabyrinthArchiveRestore'
		);
		assert.ok(
			syncHandler.includes('syncLabyrinthBackfill(did)'),
			'handleSyncBackfillNow must run syncLabyrinthBackfill (including queue flush) on web'
		);
		assert.ok(
			syncHandler.includes('deriveWebBackfillSyncBanners(result)'),
			'handleSyncBackfillNow must derive web sync/flush banners from the structured sync result'
		);
		assert.ok(
			!syncHandler.includes("statusBanner = 'History synced and backup queue flushed.';"),
			'handleSyncBackfillNow must not unconditionally report a successful queue flush'
		);
		assert.ok(
			backupTab.includes('{#if supportsLabyrinthArchiveRestore}'),
			'BackupSettingsTab must gate the Restore from archive button behind supportsLabyrinthArchiveRestore'
		);
	});

	it('verifies worker WasmMlsClient calls against the real compiled catbird-mls-web package', async (t) => {
		const pkgEntry = process.env.CATMOS_WASM_PKG_ENTRY
			? path.resolve(process.env.CATMOS_WASM_PKG_ENTRY)
			: wasmPkgEntry;
		const wasmBinaryPath = path.join(path.dirname(pkgEntry), 'catbird_mls_web_bg.wasm');
		if (!fs.existsSync(pkgEntry) || !fs.existsSync(wasmBinaryPath)) {
			t.skip(`real compiled catbird-mls-web package not present at ${pkgEntry}`);
			return;
		}

		const mod = (await import(pathToFileURL(pkgEntry).href)) as {
			initSync: (args: { module: Buffer }) => unknown;
			WasmMlsClient: { prototype: Record<string, unknown> };
		};
		mod.initSync({ module: fs.readFileSync(wasmBinaryPath) });

		const proto = mod.WasmMlsClient.prototype;
		assert.equal(
			typeof proto.flushLabyrinthQueue,
			'function',
			'WasmMlsClient.prototype.flushLabyrinthQueue must exist in the compiled browser package'
		);
		assert.equal(
			typeof proto.verifyAndReindexHistory,
			'function',
			'WasmMlsClient.prototype.verifyAndReindexHistory must exist in the compiled browser package'
		);
		assert.equal(
			typeof proto.labyrinthStatus,
			'function',
			'WasmMlsClient.prototype.labyrinthStatus must exist in the compiled browser package'
		);

		const worker = read('lib/mls-worker.ts');
		const invokedMethods = new Set<string>();
		for (const match of worker.matchAll(/requireUnified\(\)\.([A-Za-z0-9_]+)\s*\(/g)) {
			invokedMethods.add(match[1]);
		}
		assert.ok(invokedMethods.size > 0, 'expected requireUnified() method calls in mls-worker.ts');
		for (const method of invokedMethods) {
			assert.equal(
				typeof proto[method],
				'function',
				`mls-worker.ts calls requireUnified().${method}() which is missing on WasmMlsClient.prototype`
			);
		}
	});

	it('reports a partial result and never claims a flushed queue when syncUnified succeeds but flushLabyrinthQueue rejects', async () => {
		const did = 'did:plc:flushfailtest123';
		const normalStatus: LabyrinthBackupStatusView = {
			backup_enabled: true,
			mailbox_space_uri: 'at://did:plc:flushfailtest123/blue.catbird.mlsChat.labyrinth/self',
			epoch_seq: 4,
			has_recovery_code: true,
			has_passkey_prf: false,
			current_device_id: 'dev-web-1',
			active_device_ids: ['dev-web-1'],
			devices: []
		};
		let syncCalls = 0;
		let flushCalls = 0;
		let statusCalls = 0;

		__setWorkerFactoryForTests(() => ({
			worker: {
				ping: () => 'pong',
				openUnifiedClient: async () => ({ accountDid: did, accountDidHash: 'hash-flush' }),
				syncUnified: async () => {
					syncCalls += 1;
					return 1;
				},
				flushLabyrinthQueue: async () => {
					flushCalls += 1;
					throw new Error('ATProto Spaces 503 service unavailable');
				},
				labyrinthStatus: async () => {
					statusCalls += 1;
					return normalStatus;
				}
			} as unknown as Remote<WorkerApi>
		}));

		try {
			const partial = await syncLabyrinthBackfill(did);
			assert.equal(syncCalls, 1);
			assert.equal(flushCalls, 1);
			assert.equal(statusCalls, 1);
			assert.deepEqual(partial.status, normalStatus);
			assert.equal(partial.queueFlushed, false);
			assert.equal(partial.flushError, 'ATProto Spaces 503 service unavailable');

			const banners = deriveWebBackfillSyncBanners(partial);
			assert.equal(
				banners.statusBanner,
				null,
				'partial flush failure must never display a success status banner'
			);
			assert.ok(
				banners.errorBanner && banners.errorBanner.includes('backup is still pending'),
				'partial flush failure must inform the user that their backup is still pending'
			);
			assert.doesNotMatch(
				banners.errorBanner ?? '',
				/backup queue flushed/i,
				'partial flush failure must never report a successful flush'
			);
			assert.doesNotMatch(
				banners.errorBanner ?? '',
				/ATProto Spaces/i,
				'flush failure banner must strip protocol jargon via plainBackupMessage'
			);
		} finally {
			__setWorkerFactoryForTests(null);
		}

		// Verify the full success path still reports a flushed queue.
		__setWorkerFactoryForTests(() => ({
			worker: {
				ping: () => 'pong',
				openUnifiedClient: async () => ({ accountDid: did, accountDidHash: 'hash-flush' }),
				syncUnified: async () => 1,
				flushLabyrinthQueue: async () => 2,
				labyrinthStatus: async () => normalStatus
			} as unknown as Remote<WorkerApi>
		}));

		try {
			const ok = await syncLabyrinthBackfill(did);
			assert.deepEqual(ok, {
				status: normalStatus,
				queueFlushed: true,
				flushError: null
			});
			const banners = deriveWebBackfillSyncBanners(ok);
			assert.equal(banners.statusBanner, 'History synced and backup queue flushed.');
			assert.equal(banners.errorBanner, null);
		} finally {
			__setWorkerFactoryForTests(null);
		}
	});

	it('implements empty-queue flushLabyrinthQueue in the offline demo worker', async () => {
		const dataset = createDemoDataset();
		__setWorkerFactoryForTests(createDemoWorkerFactory(dataset));

		try {
			const result = await syncLabyrinthBackfill(dataset.user.did);
			assert.equal(result.queueFlushed, true);
			assert.equal(result.flushError, null);
			assert.ok(result.status, 'demo syncLabyrinthBackfill should return backup status');

			const banners = deriveWebBackfillSyncBanners(result);
			assert.equal(banners.statusBanner, 'History synced and backup queue flushed.');
			assert.equal(banners.errorBanner, null);
		} finally {
			__setWorkerFactoryForTests(null);
		}
	});

	it('avoids leaking JavaScript implementation errors in the backup notice when flushLabyrinthQueue is missing', async () => {
		const did = 'did:plc:missingflush123';
		const normalStatus: LabyrinthBackupStatusView = {
			backup_enabled: true,
			mailbox_space_uri: 'at://did:plc:missingflush123/blue.catbird.mlsChat.labyrinth/self',
			epoch_seq: 2,
			has_recovery_code: true,
			has_passkey_prf: false,
			current_device_id: 'dev-web-1',
			active_device_ids: ['dev-web-1'],
			devices: []
		};

		// Worker omits flushLabyrinthQueue completely.
		__setWorkerFactoryForTests(() => ({
			worker: {
				ping: () => 'pong',
				openUnifiedClient: async () => ({ accountDid: did, accountDidHash: 'hash-missing' }),
				syncUnified: async () => 1,
				labyrinthStatus: async () => normalStatus
			} as unknown as Remote<WorkerApi>
		}));

		try {
			const missing = await syncLabyrinthBackfill(did);
			assert.deepEqual(missing.status, normalStatus);
			assert.equal(missing.queueFlushed, false);
			assert.equal(missing.flushError, null);

			const banners = deriveWebBackfillSyncBanners(missing);
			assert.equal(banners.statusBanner, null);
			assert.equal(
				banners.errorBanner,
				'History synced, but your backup is still pending. Try syncing again in a moment.'
			);
			assert.doesNotMatch(banners.errorBanner ?? '', /is not a function|TypeError|flushLabyrinth/i);
		} finally {
			__setWorkerFactoryForTests(null);
		}

		// Even if a remote Comlink proxy rejects with a raw JS TypeError string, never show it to users.
		const comlinkFallback = deriveWebBackfillSyncBanners({
			status: normalStatus,
			queueFlushed: false,
			flushError: 'w.flushLabyrinthQueue is not a function'
		});
		assert.equal(comlinkFallback.statusBanner, null);
		assert.equal(
			comlinkFallback.errorBanner,
			'History synced, but your backup is still pending. Try syncing again in a moment.'
		);
		assert.doesNotMatch(
			comlinkFallback.errorBanner ?? '',
			/is not a function|TypeError|flushLabyrinth/i
		);

		assert.equal(
			plainBackupMessage(new TypeError('w.flushLabyrinthQueue is not a function'), ''),
			''
		);
		assert.equal(
			plainBackupMessage(
				'Worker method "flushLabyrinthQueue" is not available in this runtime',
				''
			),
			''
		);
	});

	it('parallelizes independent settings RPCs, reuses prefetched status, and passes snapshots to securityAlerts', () => {
		const backupTab = read('lib/components/settings/BackupSettingsTab.svelte');
		const refreshBackupFn =
			backupTab.match(/async function refreshDeviceIdentityAndStatus\([\s\S]*?\n\t\}/)?.[0] ?? '';

		assert.ok(
			refreshBackupFn.includes('prefetchedStatus?: LabyrinthBackupStatusView | null'),
			'refreshDeviceIdentityAndStatus must accept optional prefetchedStatus'
		);
		assert.ok(
			refreshBackupFn.includes('await Promise.all(['),
			'refreshDeviceIdentityAndStatus must run independent RPCs in parallel via Promise.all'
		);
		for (const rpc of [
			'getCurrentLabyrinthDeviceId(did)',
			'getLabyrinthStatus(did)',
			'isLabyrinthDevicePendingApproval(did).catch(() => false)',
			'listRegisteredLabyrinthDevices(did).catch(() => null)',
			'checkMatchingPasskeyBundlesForRestore(did).catch(',
			'crossCheckWitness(did).catch(() => null)'
		]) {
			assert.ok(
				refreshBackupFn.includes(rpc),
				`refreshDeviceIdentityAndStatus must include ${rpc} inside Promise.all`
			);
		}
		assert.ok(
			refreshBackupFn.includes('if (activeDid !== did || session !== accountSession) return;'),
			'refreshDeviceIdentityAndStatus must guard against stale account sessions after Promise.all'
		);
		assert.match(
			refreshBackupFn,
			/securityAlerts\.refreshDevicesAndWitness\(did,\s*\{[\s\S]*?currentDeviceId:[\s\S]*?devices:[\s\S]*?witnessReport:/,
			'refreshDeviceIdentityAndStatus must pass currentDeviceId, devices, and witnessReport snapshot to securityAlerts'
		);

		// Verify prefetched status reuse in BackupSettingsTab callers.
		const loadBackupFn =
			backupTab.match(/async function loadAccountLabyrinthState\([\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			loadBackupFn.includes(
				'await refreshDeviceIdentityAndStatus(did, prefetchedStatus, deviceList);'
			),
			'loadAccountLabyrinthState must reuse prefetched Tauri status'
		);

		const syncHandler =
			backupTab.match(/async function handleSyncBackfillNow\(\)[\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			!syncHandler.includes('applyAccountStatus('),
			'handleSyncBackfillNow must not duplicate getCurrentLabyrinthDeviceId via applyAccountStatus'
		);
		assert.ok(
			!syncHandler.includes('getLabyrinthStatus(did)'),
			'handleSyncBackfillNow must not repeat getLabyrinthStatus before refreshDeviceIdentityAndStatus'
		);
		assert.ok(
			syncHandler.includes('await refreshDeviceIdentityAndStatus(did, result.status);'),
			'handleSyncBackfillNow must pass syncLabyrinthBackfill result.status into refreshDeviceIdentityAndStatus'
		);

		const restoreCodeFn =
			backupTab.match(/async function handleRestoreRecoveryCode\([\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			!restoreCodeFn.includes('applyAccountStatus(') &&
				restoreCodeFn.includes('await refreshDeviceIdentityAndStatus(did, nextStatus);'),
			'handleRestoreRecoveryCode must reuse nextStatus without duplicate applyAccountStatus'
		);

		const restorePasskeyFn =
			backupTab.match(/async function handleRestorePasskeyPrf\(\)[\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			!restorePasskeyFn.includes('applyAccountStatus(') &&
				restorePasskeyFn.includes(
					'await refreshDeviceIdentityAndStatus(canonicalDid, nextStatus);'
				),
			'handleRestorePasskeyPrf must reuse nextStatus without duplicate applyAccountStatus'
		);

		const saveWitnessFn =
			backupTab.match(/async function handleSaveWitnessEndpoint\([\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.match(
			saveWitnessFn,
			/securityAlerts\.refreshDevicesAndWitness\(activeDid,\s*\{[\s\S]*?witnessReport[\s\S]*?\}\)/,
			'handleSaveWitnessEndpoint must pass fetched witnessReport snapshot to securityAlerts'
		);

		// Verify DevicesSettingsTab parallelization and partial snapshot reuse.
		const devicesTab = read('lib/components/settings/DevicesSettingsTab.svelte');
		const refreshDevicesFn =
			devicesTab.match(/async function refreshDeviceState\([\s\S]*?\n\t\}/)?.[0] ?? '';

		assert.ok(
			refreshDevicesFn.includes('prefetchedStatus?: LabyrinthBackupStatusView | null'),
			'refreshDeviceState must accept optional prefetchedStatus'
		);
		assert.ok(
			refreshDevicesFn.includes('await Promise.all(['),
			'refreshDeviceState must run independent RPCs in parallel via Promise.all'
		);
		for (const rpc of [
			'getCurrentLabyrinthDeviceId(did)',
			'getLabyrinthStatus(did)',
			'isLabyrinthDevicePendingApproval(did).catch(() => false)',
			'listRegisteredLabyrinthDevices(did).catch(() => null)',
			'listPendingOtcSessions(did).catch(() => [])'
		]) {
			assert.ok(
				refreshDevicesFn.includes(rpc),
				`refreshDeviceState must include ${rpc} inside Promise.all`
			);
		}
		assert.ok(
			refreshDevicesFn.includes('if (activeDid !== did || session !== accountSession) return;'),
			'refreshDeviceState must guard against stale account sessions after Promise.all'
		);
		assert.match(
			refreshDevicesFn,
			/securityAlerts\.refreshDevicesAndWitness\(did,\s*\{[\s\S]*?currentDeviceId:[\s\S]*?devices:/,
			'refreshDeviceState must pass currentDeviceId and devices snapshot to securityAlerts'
		);
		assert.ok(
			!refreshDevicesFn.includes('witnessReport'),
			'refreshDeviceState must omit witnessReport so securityAlerts still runs crossCheckWitness'
		);

		const loadDevicesFn =
			devicesTab.match(/async function loadDevicesForDid\([\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			loadDevicesFn.includes('await refreshDeviceState(did, prefetchedStatus);'),
			'loadDevicesForDid must reuse prefetched Tauri status'
		);

		const approveDeviceFn =
			devicesTab.match(/async function handleApproveSiblingDevice\([\s\S]*?\n\t\}/)?.[0] ?? '';
		assert.ok(
			approveDeviceFn.includes('await refreshDeviceState(did, nextStatus);'),
			'handleApproveSiblingDevice must reuse nextStatus'
		);
	});
});
