<script lang="ts">
	import '#lib/components/welcome/welcome.css';
	import RecoveryCodePanel from '#lib/components/welcome/RecoveryCodePanel.svelte';
	import { useDialogLightDismiss } from '#lib/utils/dialog.ts';
	import type { LabyrinthDeviceEntryView } from '#lib/labyrinth-ui.ts';
	import { formatDeviceTimestamp } from './backup-settings-helpers.ts';

	let {
		devices,
		busy,
		rekeyedRecoveryCode,
		userHandle,
		onApproveDevice,
		onConfirmRevokeDevice,
		onDismissRecoveryCode
	}: {
		devices: LabyrinthDeviceEntryView[];
		busy: boolean;
		rekeyedRecoveryCode: string | null;
		userHandle: string;
		onApproveDevice: (deviceId: string) => void;
		onConfirmRevokeDevice: (deviceId: string) => Promise<void>;
		onDismissRecoveryCode: () => void;
	} = $props();

	let pendingRevokeDeviceId = $state<string | null>(null);
	let revokeDialogEl: HTMLDialogElement | undefined = $state(undefined);

	function promptRevokeDevice(deviceId: string) {
		pendingRevokeDeviceId = deviceId;
		revokeDialogEl?.showModal();
	}

	async function handleRevokeDialogClose() {
		if (!revokeDialogEl) return;
		const confirmed = revokeDialogEl.returnValue === 'confirm';
		revokeDialogEl.returnValue = '';
		const target = pendingRevokeDeviceId;
		pendingRevokeDeviceId = null;
		if (!confirmed || !target) return;
		await onConfirmRevokeDevice(target);
	}
</script>

<section class="settings-card" aria-labelledby="devices-heading">
	<h2 id="devices-heading">Your devices</h2>
	{#if devices.length > 0}
		<ul class="device-list" role="list">
			{#each devices as device (device.deviceId)}
				<li class="device-row">
					<div class="device-details">
						<div class="device-title-row">
							<span class="device-name">{device.deviceName}</span>
							{#if device.isCurrent}
								<span class="device-pill current">This Device</span>
							{/if}
							{#if device.unrecognized}
								<span class="device-pill danger">Unrecognized</span>
							{/if}
							{#if device.status === 'pds_only'}
								<span class="device-pill danger">PDS Only</span>
							{:else if device.status === 'ds_unavailable'}
								<span class="device-pill pending">DS Unavailable</span>
							{:else if device.status === 'pending_approval'}
								<span class="device-pill pending">Pending Approval</span>
							{:else if device.status === 'dormant'}
								<span class="device-pill dormant">Inactive</span>
							{/if}
						</div>
						<div class="device-meta-row tabular-nums">
							<span>Last active {formatDeviceTimestamp(device.lastActiveAt)}</span>
							{#if device.dormantAt}
								<span>· Inactive since {formatDeviceTimestamp(device.dormantAt)}</span>
							{/if}
						</div>
					</div>
					{#if !device.isCurrent}
						<div class="device-actions">
							{#if device.status === 'pending_approval'}
								<button
									type="button"
									class="catmos-btn-primary btn-compact"
									disabled={busy}
									onclick={() => onApproveDevice(device.deviceId)}
								>
									Approve
								</button>
							{/if}
							<button
								type="button"
								class="catmos-btn-danger-soft btn-compact"
								disabled={busy}
								title="Remove this device and change your backup keys"
								onclick={() => promptRevokeDevice(device.deviceId)}
							>
								Revoke
							</button>
						</div>
					{/if}
				</li>
			{/each}
		</ul>
	{:else}
		<p class="hint">No devices yet.</p>
	{/if}

	{#if rekeyedRecoveryCode}
		<div class="recovery-panel-wrap">
			<p class="rekey-heading">New recovery code</p>
			<RecoveryCodePanel
				code={rekeyedRecoveryCode}
				handle={userHandle}
				onContinue={onDismissRecoveryCode}
			/>
		</div>
	{/if}
</section>

<dialog
	bind:this={revokeDialogEl}
	class="catmos-dialog revoke-dialog"
	aria-labelledby="revoke-dialog-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleRevokeDialogClose}
>
	<form method="dialog" class="revoke-dialog-form">
		<h3 id="revoke-dialog-title" class="dialog-title">Remove this device?</h3>
		<p class="dialog-copy">
			This device will stop reading new backups. We change your backup keys so it can't get back in.
		</p>
		<div class="dialog-actions">
			<button type="submit" value="cancel" class="catmos-btn-secondary">Cancel</button>
			<button type="submit" value="confirm" class="catmos-btn-danger">Remove device</button>
		</div>
	</form>
</dialog>

<style>
	.settings-card {
		padding: var(--space-4);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-inline-size: 0;
	}

	h2 {
		font-size: var(--text-body);
		font-weight: 650;
		color: var(--text-primary);
	}

	.hint {
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.device-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
	}

	.device-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding-block: var(--space-3);
	}

	.device-row:first-child {
		padding-block-start: 0;
	}

	.device-row:last-child {
		padding-block-end: 0;
	}

	.device-row + .device-row {
		border-block-start: 1px solid var(--border);
	}

	.device-details {
		display: flex;
		flex-direction: column;
		gap: 3px;
		min-inline-size: 0;
		flex: 1;
	}

	.device-title-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.device-name {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.device-meta-row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1);
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.device-pill {
		font-size: 0.6875rem;
		font-weight: 600;
		padding: 2px 8px;
		border-radius: var(--radius-full);
		line-height: 1.35;
	}

	.device-pill.current {
		background: var(--bg-selected);
		color: var(--text-link-on-selected);
	}

	@media (forced-colors: active) {
		.device-pill.current {
			background: Highlight;
			color: HighlightText;
			border: 1px solid Highlight;
			forced-color-adjust: none;
		}
	}

	.device-pill.pending {
		background: var(--warning-bg);
		color: var(--warning-text);
	}

	.device-pill.danger {
		background: var(--danger-bg);
		color: var(--danger-text);
	}

	.device-pill.dormant {
		background: var(--bg-hover);
		color: var(--text-secondary);
	}

	.device-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.btn-compact {
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-sm);
	}

	.recovery-panel-wrap {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-3);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
	}

	.rekey-heading {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.revoke-dialog {
		inline-size: min(27rem, calc(100vw - 2rem));
	}

	.revoke-dialog-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding: var(--space-6);
	}

	.dialog-title {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.dialog-copy {
		font-size: var(--text-body);
		line-height: 1.5;
		color: var(--text-secondary);
	}

	.dialog-actions {
		display: flex;
		justify-content: flex-end;
		flex-wrap: wrap;
		gap: var(--space-2);
		padding-block-start: var(--space-1);
	}

	@media (max-width: 600px) {
		.device-row {
			flex-direction: column;
			align-items: flex-start;
		}
	}
</style>
