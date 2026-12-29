<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import { auth } from '#lib/stores/auth.ts';
	import { connection } from '#lib/stores/connection.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { chatEnrollment, getChatEnrollment } from '#lib/stores/enrollment.ts';
	import { securityAlerts } from '#lib/stores/security-alerts.ts';
	import { normalizeAccountDid, tryNormalizeAccountDid } from '#lib/did.ts';
	import { plainBackupMessage } from '#lib/backup-actions.ts';
	import { DEVICE_AWAITING_APPROVAL_COPY } from '#lib/backup-copy.ts';
	import {
		acknowledgeRecoveryAttention,
		approveLabyrinthSiblingDevice,
		ensureChatEnrolled,
		getCurrentLabyrinthDeviceId,
		getLabyrinthStatus,
		isLabyrinthDevicePendingApproval,
		isTauri,
		listPendingOtcSessions,
		listRegisteredLabyrinthDevices,
		revokeRegisteredLabyrinthDeviceLive,
		runtimeCapabilities,
		type LabyrinthBackupStatusView,
		type PendingOtcSessionView
	} from '#lib/wasm.ts';
	import {
		assertCanRevokeLabyrinthDevice,
		isMlsOptedInForDid,
		normalizeLabyrinthDeviceList,
		setMlsOptedInForDid
	} from '#lib/labyrinth-ui.ts';
	import { isBackupUnlockedForHandoff } from '#lib/qr-handoff.ts';
	import DeviceLinkingPanel, { type LinkingRole } from './DeviceLinkingPanel.svelte';
	import DeviceListSection from './DeviceListSection.svelte';
	import { executeRecoveryAttentionAcknowledgement } from './backup-settings-helpers.ts';

	const activeDid = $derived($auth.user?.did ? tryNormalizeAccountDid($auth.user.did) : null);
	const grantedScopes = $derived($auth.user?.grantedScopes ?? []);
	const userHandle = $derived(
		$auth.user?.handle && !$auth.user.handle.startsWith('did:')
			? $auth.user.handle
			: (activeDid ?? 'account')
	);

	let optedIn = $state(false);
	let status = $state<LabyrinthBackupStatusView | null>(null);
	let currentDeviceId = $state<string | null>(null);
	let devicePendingApproval = $state(false);
	let pendingOtcSessions = $state<PendingOtcSessionView[]>([]);
	let rekeyedCode = $state<{ did: string; code: string } | null>(null);
	const rekeyedRecoveryCode = $derived(rekeyedCode?.did === activeDid ? rekeyedCode.code : null);
	let linkingRole = $state<LinkingRole>('approve');
	let statusBanner = $state<string | null>(null);
	let errorBanner = $state<string | null>(null);
	let busy = $state(false);
	let busyLabel = $state<string | null>(null);
	let reconnecting = $state(false);
	let initializedForDid = $state<string | null>(null);
	let accountSession = 0;

	const effectiveCurrentDeviceId = $derived(status?.current_device_id ?? currentDeviceId);
	const devices = $derived(normalizeLabyrinthDeviceList(status, effectiveCurrentDeviceId));
	const currentDeviceEntry = $derived(devices.find((d) => d.isCurrent) ?? null);
	const canAcknowledgeRecoveryAttention = $derived(
		$runtimeCapabilities.recoveryAttentionAcknowledgement
	);
	const backupUnlocked = $derived(
		status ? isBackupUnlockedForHandoff(status, devicePendingApproval) : null
	);
	const needsRebind = $derived(
		$connection.category === 'rebind' ||
			$chatEnrollment.state === 'needs_restore' ||
			$chatEnrollment.state === 'error' ||
			devicePendingApproval ||
			currentDeviceEntry?.status === 'pending_approval'
	);

	function requireAuthenticatedDid(): string {
		if (!activeDid) {
			throw new Error('Sign in to manage your devices.');
		}
		return normalizeAccountDid(activeDid);
	}

	async function refreshDeviceState(did: string) {
		const session = accountSession;
		const nextDeviceId = await getCurrentLabyrinthDeviceId(did);
		const nextStatus = await getLabyrinthStatus(did);
		let pendingApproval = false;
		try {
			pendingApproval = await isLabyrinthDevicePendingApproval(did);
		} catch {
			pendingApproval = false;
		}
		if (nextStatus) {
			try {
				const liveDevices = await listRegisteredLabyrinthDevices(did);
				if (Array.isArray(liveDevices) && liveDevices.length > 0) {
					nextStatus.devices = liveDevices;
				}
			} catch {
				// Keep local status snapshot when offline
			}
		}
		const pendingSessions = await listPendingOtcSessions(did).catch(() => []);
		if (activeDid !== did || session !== accountSession) return;
		currentDeviceId = nextDeviceId;
		devicePendingApproval = pendingApproval;
		pendingOtcSessions = pendingSessions;
		status = nextStatus;
		if (pendingApproval || $chatEnrollment.state === 'needs_restore') {
			linkingRole = 'link';
		}
		void securityAlerts.refreshDevicesAndWitness(did);
	}

	async function loadDevicesForDid(did: string) {
		const session = accountSession;
		if (isTauri) {
			try {
				const existingStatus = await getLabyrinthStatus(did);
				if (activeDid !== did || session !== accountSession) return;
				optedIn = existingStatus !== null;
				setMlsOptedInForDid(did, optedIn);
			} catch {
				optedIn = isMlsOptedInForDid(did);
			}
		} else {
			optedIn = isMlsOptedInForDid(did);
		}
		if (optedIn) {
			try {
				await refreshDeviceState(did);
			} catch (err) {
				if (activeDid === did && session === accountSession) {
					errorBanner = plainBackupMessage(err);
				}
			}
		} else {
			status = null;
			currentDeviceId = null;
		}
	}

	$effect(() => {
		const did = activeDid;
		if (initializedForDid !== did) {
			accountSession += 1;
			rekeyedCode = null;
			currentDeviceId = null;
			devicePendingApproval = false;
			pendingOtcSessions = [];
			optedIn = false;
			status = null;
			errorBanner = null;
			statusBanner = null;
		}
		if (!did) {
			initializedForDid = null;
			return;
		}
		if (initializedForDid !== did) {
			initializedForDid = did;
			void loadDevicesForDid(did);
		}
	});

	async function handleReconnectDevice() {
		if (reconnecting || busy) return;
		const session = accountSession;
		reconnecting = true;
		busy = true;
		busyLabel = 'Reconnecting this device…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			await ensureChatEnrolled(did, grantedScopes);
			if (session !== accountSession) return;
			optedIn = true;
			await refreshDeviceState(did);
			const latestEnrollment = getChatEnrollment();
			if (latestEnrollment.state === 'needs_restore' || devicePendingApproval) {
				linkingRole = 'link';
				statusBanner =
					'This device needs approval from another device. Generate a QR or 6-digit code below to link it.';
			} else if (latestEnrollment.state === 'error') {
				errorBanner = plainBackupMessage(
					latestEnrollment.message,
					'Could not reconnect this device. Check your connection and try again.'
				);
			} else {
				connection.retryNow();
				await conversations.load();
				statusBanner = 'Device reconnected. Your encrypted chats are syncing.';
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(
				err,
				'Could not reconnect this device. Check your connection and try again.'
			);
		} finally {
			reconnecting = false;
			busy = false;
			busyLabel = null;
		}
	}

	async function handleApproveSiblingDevice(deviceId: string) {
		const session = accountSession;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const nextStatus = await approveLabyrinthSiblingDevice(did, deviceId);
			if (activeDid !== did || session !== accountSession) return;
			status = nextStatus;
			await refreshDeviceState(did);
			statusBanner = 'Device approved.';
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}

	async function handleConfirmRevokeDevice(deviceId: string) {
		const session = accountSession;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			assertCanRevokeLabyrinthDevice(deviceId, effectiveCurrentDeviceId);
			rekeyedCode = null;
			const report = await revokeRegisteredLabyrinthDeviceLive(did, deviceId);
			if (activeDid !== did || session !== accountSession) return;
			if (report.rekeyed_recovery_code) {
				rekeyedCode = { did, code: report.rekeyed_recovery_code };
			}
			await refreshDeviceState(did);
			if (activeDid === did) {
				statusBanner = report.labyrinth_rotated
					? 'Device removed and backup keys changed.'
					: 'Device removed.';
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}
</script>

<div class="panel-stack">
	{#if (busy && busyLabel) || devicePendingApproval || currentDeviceEntry?.status === 'pending_approval' || statusBanner || errorBanner}
		<div class="banner-stack">
			{#if busy && busyLabel}
				<p class="banner info" role="status">{busyLabel}</p>
			{/if}
			{#if devicePendingApproval || currentDeviceEntry?.status === 'pending_approval'}
				<p class="banner warn" role="status">{DEVICE_AWAITING_APPROVAL_COPY}</p>
			{/if}
			{#if statusBanner}
				<p class="banner ok" role="status" data-testid="devices-status-banner">
					<Icon name="check" size={16} />
					<span>{statusBanner}</span>
				</p>
			{/if}
			{#if errorBanner}
				<p class="banner err" role="alert">{errorBanner}</p>
			{/if}
		</div>
	{/if}

	<section
		class="settings-card reconnect-card"
		class:reconnect-card--attention={needsRebind}
		aria-labelledby="reconnect-device-heading"
	>
		<div class="reconnect-row">
			<div class="reconnect-copy">
				<h2 id="reconnect-device-heading">This device</h2>
				<p class="card-desc">
					{#if $connection.category === 'rebind'}
						This device lost its encrypted session binding. Reconnect it to resume sending and
						receiving messages.
					{:else if devicePendingApproval || currentDeviceEntry?.status === 'pending_approval'}
						This device is waiting for approval from another device on your account.
					{:else if $chatEnrollment.state === 'needs_restore'}
						This device needs approval from another device or a backup restore to unlock history.
					{:else}
						Reconnect this device if your encrypted session is out of sync.
					{/if}
				</p>
			</div>
			<button
				type="button"
				class={needsRebind ? 'catmos-btn-primary' : 'catmos-btn-secondary'}
				disabled={reconnecting || busy || !activeDid}
				onclick={handleReconnectDevice}
			>
				<Icon name="refresh" size={15} />
				<span>{reconnecting ? 'Reconnecting…' : 'Reconnect device'}</span>
			</button>
		</div>
	</section>

	<DeviceLinkingPanel
		did={activeDid}
		{optedIn}
		{backupUnlocked}
		{devicePendingApproval}
		{pendingOtcSessions}
		bind:busy
		bind:role={linkingRole}
		onStatus={(msg) => {
			statusBanner = msg;
		}}
		onError={(msg) => {
			errorBanner = msg;
		}}
		onBusyLabel={(label) => {
			busyLabel = label;
		}}
		onLinkedOrApproved={async () => {
			if (activeDid) {
				await refreshDeviceState(activeDid);
				await conversations.load();
			}
		}}
	/>

	<DeviceListSection
		{devices}
		{busy}
		{rekeyedRecoveryCode}
		{userHandle}
		onApproveDevice={handleApproveSiblingDevice}
		onConfirmRevokeDevice={handleConfirmRevokeDevice}
		onDismissRecoveryCode={async () => {
			if (!canAcknowledgeRecoveryAttention || !activeDid) {
				rekeyedCode = null;
				return;
			}
			if (busy) return;
			const session = accountSession;
			const did = normalizeAccountDid(activeDid);
			busy = true;
			errorBanner = null;
			statusBanner = null;
			try {
				const outcome = await executeRecoveryAttentionAcknowledgement({
					did,
					canAcknowledge: canAcknowledgeRecoveryAttention,
					acknowledge: acknowledgeRecoveryAttention
				});
				if (activeDid !== did || session !== accountSession) return;
				if (!outcome.ok) {
					errorBanner = outcome.errorBanner;
					return;
				}
				status = outcome.nextStatus;
				rekeyedCode = null;
				statusBanner = outcome.statusBanner;
			} finally {
				busy = false;
			}
		}}
	/>
</div>

<style>
	.panel-stack {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.banner-stack {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.banner {
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		font-size: var(--text-sm);
		line-height: 1.45;
		overflow-wrap: anywhere;
		word-break: break-word;
	}

	.banner.info {
		background: var(--bg-selected);
		border: 1px solid color-mix(in oklab, var(--accent-fill) 32%, transparent);
		color: var(--text-primary);
	}

	.banner.ok {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		background: color-mix(in oklab, var(--shield) 12%, var(--bg-surface));
		border: 1px solid color-mix(in oklab, var(--shield) 35%, transparent);
		color: var(--shield);
	}

	.banner.warn {
		background: var(--warning-bg);
		border: 1px solid color-mix(in oklab, var(--warning-border) 40%, transparent);
		color: var(--text-primary);
	}

	.banner.err {
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 35%, transparent);
		color: var(--danger-text);
	}

	.settings-card {
		padding: var(--space-4);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		min-inline-size: 0;
	}

	.reconnect-card--attention {
		border-color: color-mix(in oklab, var(--warning-border) 55%, var(--border));
		background: color-mix(in oklab, var(--warning-bg) 35%, var(--bg-surface));
	}

	.reconnect-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		flex-wrap: wrap;
	}

	.reconnect-copy {
		display: flex;
		flex-direction: column;
		gap: 4px;
		flex: 1 1 14rem;
		min-inline-size: 0;
	}

	h2 {
		font-size: var(--text-body);
		font-weight: 650;
		color: var(--text-primary);
	}

	.card-desc {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		line-height: 1.48;
	}
</style>
