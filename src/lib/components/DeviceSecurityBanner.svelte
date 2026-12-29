<script lang="ts">
	/**
	 * Persistent, non-dismissible top-level security banner (`P0 S4`).
	 *
	 * Renders whenever an unrecognized, `pds_only`, or `pending_approval` sibling device
	 * is detected on the signed-in account, or when the optional read-only firehose witness
	 * reports a split-view / key-divergence anomaly. Provides one-tap Revoke directly from
	 * the main chat view and cannot be dismissed until every flagged device is resolved.
	 */
	import { auth } from '#lib/stores/auth.ts';
	import { securityAlerts } from '#lib/stores/security-alerts.ts';
	import { approveLabyrinthSiblingDevice, revokeRegisteredLabyrinthDeviceLive } from '#lib/wasm.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import { openSettings } from '#lib/stores/ui.ts';
	import { plainBackupMessage } from '#lib/backup-actions.ts';
	import type { LabyrinthDeviceEntryView } from '#lib/labyrinth-ui.ts';
	import Icon from './Icon.svelte';

	let busyDeviceId = $state<string | null>(null);
	let actionError = $state<string | null>(null);

	const alertDevices = $derived($securityAlerts.alertDevices);
	const witnessReport = $derived($securityAlerts.witnessReport);
	const hasAlerts = $derived(alertDevices.length > 0 || Boolean(witnessReport?.anomalies_detected));

	function statusBadgeLabel(device: LabyrinthDeviceEntryView): string {
		if (device.status === 'pds_only') return 'PDS-only ghost record';
		if (device.status === 'pending_approval') return 'Waiting for approval';
		if (device.unrecognized) return 'Unrecognized device';
		return 'Attention needed';
	}

	async function handleRevoke(device: LabyrinthDeviceEntryView) {
		const did = $auth.user?.did;
		if (!did || busyDeviceId) return;
		busyDeviceId = device.deviceId;
		actionError = null;
		try {
			const report = await revokeRegisteredLabyrinthDeviceLive(did, device.deviceId);
			securityAlerts.recordDeviceRemoved(device.deviceId);
			void securityAlerts.refreshDevicesAndWitness(did);
			showToast({
				message: report.labyrinth_rotated
					? `Removed ${device.deviceName} and rotated your backup keys.`
					: `Removed ${device.deviceName}.`,
				tone: 'success'
			});
		} catch (err) {
			actionError = plainBackupMessage(err);
		} finally {
			busyDeviceId = null;
		}
	}

	async function handleApprove(device: LabyrinthDeviceEntryView) {
		const did = $auth.user?.did;
		if (!did || busyDeviceId) return;
		busyDeviceId = device.deviceId;
		actionError = null;
		try {
			await approveLabyrinthSiblingDevice(did, device.deviceId);
			void securityAlerts.refreshDevicesAndWitness(did);
			showToast({ message: `Approved ${device.deviceName}.`, tone: 'success' });
		} catch (err) {
			actionError = plainBackupMessage(err);
		} finally {
			busyDeviceId = null;
		}
	}
</script>

<div
	class="device-security-live-region"
	class:is-empty={!hasAlerts}
	role="alert"
	aria-live="assertive"
	aria-atomic="true"
>
	{#if hasAlerts}
		<aside class="device-security-banner" data-testid="device-security-banner">
			{#if alertDevices.length > 0}
				<div class="security-banner-head">
					<span class="security-icon" aria-hidden="true">
						<Icon name="shield-alert" size={18} />
					</span>
					<div class="security-copy">
						<p class="security-title">
							{alertDevices.length === 1
								? 'Unrecognized or unapproved device on your account'
								: `${alertDevices.length} devices on your account need review`}
						</p>
						<p class="security-sub">
							Review each device below. Revoke any device you don't recognize immediately.
						</p>
					</div>
					<button
						type="button"
						class="catmos-btn-secondary security-manage-link"
						onclick={() => openSettings('devices')}
					>
						Manage devices
					</button>
				</div>

				<ul class="security-device-list" role="list">
					{#each alertDevices as device (device.deviceId)}
						<li class="security-device-item" data-testid="security-alert-device-row">
							<div class="security-device-meta">
								<span class="security-device-name">{device.deviceName}</span>
								<span
									class="security-pill"
									class:security-pill--danger={device.unrecognized || device.status === 'pds_only'}
									class:security-pill--warn={device.status === 'pending_approval' &&
										!device.unrecognized}
								>
									{statusBadgeLabel(device)}
								</span>
								<code class="security-device-id">{device.deviceId}</code>
							</div>
							<div class="security-device-actions">
								{#if device.status === 'pending_approval'}
									<button
										type="button"
										class="catmos-btn-secondary security-btn"
										disabled={busyDeviceId !== null}
										onclick={() => handleApprove(device)}
									>
										Approve
									</button>
								{/if}
								<button
									type="button"
									class="catmos-btn-danger security-btn"
									data-testid="security-banner-revoke-btn"
									disabled={busyDeviceId !== null}
									onclick={() => handleRevoke(device)}
								>
									{busyDeviceId === device.deviceId ? 'Revoking…' : 'Revoke'}
								</button>
							</div>
						</li>
					{/each}
				</ul>
			{/if}

			{#if witnessReport?.anomalies_detected}
				<div class="witness-anomaly-box" data-testid="witness-anomaly-banner">
					<Icon name="alert-triangle" size={16} />
					<div class="security-copy">
						<p class="security-title">Firehose witness anomaly detected</p>
						<p class="security-sub">
							{#if witnessReport.recorded_anomalies.length > 0}
								Recorded anomalies: {witnessReport.recorded_anomalies.join(', ')}.
							{/if}
							{#if witnessReport.missing_from_pds_devices.length > 0}
								PDS omitted {witnessReport.missing_from_pds_devices.length} witness-observed device(s).
							{/if}
							{#if witnessReport.divergent_device_keys.length > 0}
								Key mismatch on {witnessReport.divergent_device_keys.length} device(s).
							{/if}
							Verify your devices and PDS integrity in Backup settings.
						</p>
					</div>
					<button
						type="button"
						class="catmos-btn-secondary security-manage-link"
						onclick={() => openSettings('backup')}
					>
						Review
					</button>
				</div>
			{/if}

			{#if actionError}
				<p class="security-action-error" role="alert">{actionError}</p>
			{/if}
		</aside>
	{/if}
</div>

<style>
	.device-security-live-region {
		flex-shrink: 0;
	}

	.device-security-live-region.is-empty {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		padding: 0;
		margin: 0;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
		pointer-events: none;
	}

	.device-security-banner {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-3) var(--space-4);
		background: var(--danger-bg);
		border-block-end: 2px solid color-mix(in oklab, var(--danger) 55%, transparent);
		color: var(--text-primary);
		flex-shrink: 0;
	}

	.security-banner-head {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		flex-wrap: wrap;
	}

	.security-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 2rem;
		block-size: 2rem;
		border-radius: var(--radius-md);
		background: color-mix(in oklab, var(--danger) 20%, transparent);
		color: var(--danger-text);
		flex-shrink: 0;
	}

	.security-copy {
		flex: 1;
		min-inline-size: 14rem;
		display: flex;
		flex-direction: column;
		gap: 0.15rem;
	}

	.security-title {
		font-size: var(--text-sm);
		font-weight: 700;
		color: var(--danger-text);
		line-height: 1.3;
	}

	.security-sub {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		line-height: 1.4;
	}

	.security-manage-link {
		min-block-size: 2rem;
		padding: 0 var(--space-3);
		font-size: var(--text-xs);
		flex-shrink: 0;
	}

	.security-device-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.security-device-item {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		flex-wrap: wrap;
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid color-mix(in oklab, var(--danger) 30%, var(--border));
	}

	.security-device-meta {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		flex-wrap: wrap;
		min-inline-size: 0;
	}

	.security-device-name {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.security-pill {
		font-size: 0.6875rem;
		font-weight: 600;
		padding: 0.125rem 0.5rem;
		border-radius: var(--radius-full);
	}

	.security-pill--danger {
		background: color-mix(in oklab, var(--danger) 18%, transparent);
		color: var(--danger-text);
	}

	.security-pill--warn {
		background: color-mix(in oklab, var(--accent) 18%, transparent);
		color: var(--text-link);
	}

	.security-device-id {
		font-family: var(--font-mono);
		font-size: 0.75rem;
		color: var(--text-muted);
		overflow-wrap: anywhere;
	}

	.security-device-actions {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		flex-shrink: 0;
	}

	.security-btn {
		min-block-size: 2rem;
		padding: 0 var(--space-3);
		font-size: var(--text-xs);
	}

	.witness-anomaly-box {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		flex-wrap: wrap;
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid color-mix(in oklab, var(--danger) 40%, var(--border));
		color: var(--danger-text);
	}

	.security-action-error {
		font-size: var(--text-xs);
		color: var(--danger-text);
	}
</style>
