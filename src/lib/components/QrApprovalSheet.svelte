<script lang="ts">
	/**
	 * MSC4108-style explicit QR approval confirmation sheet (`P2`).
	 *
	 * On the existing signed-in device:
	 * - Displays the new device's OS/model label for standard Bluesky OAuth + encrypted
	 *   Partridge backup handoff.
	 * - Requires the user to enter the **2-digit check code** displayed on the new device
	 *   (derived from the hybrid ML-KEM-768 + X25519 transcript) AND explicitly confirm
	 *   before releasing Partridge handoff artifacts.
	 * - A check-code mismatch aborts immediately and deletes the rendezvous relay channel.
	 */
	import {
		getLabyrinthStatus,
		isLabyrinthDevicePendingApproval,
		listRegisteredLabyrinthDevices,
		qrRendezvousAbortResponder,
		qrRendezvousConfirmHandoff,
		type LabyrinthDeviceMetadataView,
		type QrApprovalTargetDevice,
		type QrRendezvousConfirmView,
		type QrRendezvousScannedView
	} from '#lib/wasm.ts';
	import { isBackupUnlockedForHandoff, normalizePublicKeyBytes } from '#lib/qr-handoff.ts';
	import FieldError from './FieldError.svelte';
	import Icon from './Icon.svelte';

	let {
		did,
		scanned,
		backupUnlocked = null,
		targetDevice = null,
		onApproved,
		onCancel
	}: {
		did: string;
		scanned: QrRendezvousScannedView;
		backupUnlocked?: boolean | null;
		targetDevice?: QrApprovalTargetDevice | null;
		onApproved: (result: QrRendezvousConfirmView) => void;
		onCancel: () => void;
	} = $props();

	let enteredCode = $state('');
	let confirmedIdentity = $state(false);
	let busy = $state(false);
	let error = $state<string | null>(null);
	let probedBackupUnlocked = $state<boolean | null>(null);
	let pendingDevices = $state<LabyrinthDeviceMetadataView[]>([]);
	let selectedPendingDeviceId = $state<string>('');

	const backupReady = $derived(backupUnlocked !== null ? backupUnlocked : probedBackupUnlocked);

	const selectedTargetDevice = $derived.by((): QrApprovalTargetDevice | null => {
		if (backupReady === false) return null;
		if (targetDevice) return targetDevice;
		if (!selectedPendingDeviceId) return null;
		const match = pendingDevices.find((d) => d.device_id === selectedPendingDeviceId);
		if (!match) return null;
		const pk = normalizePublicKeyBytes(match.signature_public_key);
		if (!pk || typeof match.auth_generation !== 'number' || match.auth_generation < 1) {
			return null;
		}
		return {
			deviceId: match.device_id,
			signaturePublicKey: pk,
			authGeneration: match.auth_generation
		};
	});

	$effect(() => {
		let cancelled = false;
		if (backupUnlocked !== null) {
			probedBackupUnlocked = backupUnlocked;
		} else {
			probedBackupUnlocked = null;
		}
		pendingDevices = [];
		selectedPendingDeviceId = '';
		void (async () => {
			try {
				const [status, pendingApproval, registered] = await Promise.all([
					backupUnlocked !== null
						? Promise.resolve(null)
						: getLabyrinthStatus(did).catch(() => null),
					backupUnlocked !== null
						? Promise.resolve(false)
						: isLabyrinthDevicePendingApproval(did).catch(() => false),
					listRegisteredLabyrinthDevices(did).catch(() => [] as LabyrinthDeviceMetadataView[])
				]);
				if (!cancelled) {
					if (backupUnlocked === null) {
						probedBackupUnlocked = isBackupUnlockedForHandoff(status, pendingApproval);
					}
					pendingDevices = registered.filter(
						(d) =>
							!d.is_current &&
							!d.is_current_device &&
							(d.status === 'pending_approval' || d.pending_approval === true) &&
							normalizePublicKeyBytes(d.signature_public_key) !== null &&
							typeof d.auth_generation === 'number' &&
							d.auth_generation >= 1
					);
				}
			} catch {
				if (!cancelled && backupUnlocked === null) {
					probedBackupUnlocked = false;
				}
			}
		})();
		return () => {
			cancelled = true;
		};
	});

	async function handleConfirm(event: SubmitEvent) {
		event.preventDefault();
		if (busy) return;
		const cleaned = enteredCode.replace(/[^0-9]/g, '');
		if (cleaned.length !== 2) {
			error = 'Enter the 2-digit security check code shown on your new device.';
			return;
		}
		if (!confirmedIdentity) {
			error = 'Confirm that you are signing in on this device yourself.';
			return;
		}
		busy = true;
		error = null;
		try {
			// Verify the 2-digit check code FIRST inside qrRendezvousConfirmHandoff before any
			// device approval or signing occurs.
			const res = await qrRendezvousConfirmHandoff(
				did,
				cleaned,
				selectedTargetDevice ? { targetDevice: selectedTargetDevice } : undefined
			);
			onApproved(res);
		} catch (err) {
			error = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleCancel() {
		busy = true;
		try {
			await qrRendezvousAbortResponder();
		} finally {
			busy = false;
			onCancel();
		}
	}
</script>

<section
	class="qr-approval-sheet"
	aria-labelledby="qr-approval-heading"
	data-testid="qr-approval-sheet"
>
	<div class="approval-head">
		<span class="approval-icon" aria-hidden="true">
			<Icon name="shield" size={24} />
		</span>
		<h3 id="qr-approval-heading" class="approval-title">
			Approve {scanned.deviceLabel || 'new device'}?
		</h3>
		{#if backupReady === true && selectedTargetDevice}
			<div class="readiness-pill readiness-pill--ready" data-testid="qr-backup-ready-pill">
				<Icon name="shield-filled" size={15} />
				<span>Encrypted backup ready to hand off after Bluesky sign-in.</span>
			</div>
		{:else if backupReady === true}
			<div
				class="readiness-pill readiness-pill--checking"
				role="status"
				data-testid="qr-signin-only-pill"
			>
				<Icon name="shield" size={15} />
				<span>
					Confirming will approve Bluesky sign-in only. Approve the device or restore backup after
					enrollment.
				</span>
			</div>
		{:else if backupReady === false}
			<div
				class="readiness-pill readiness-pill--warn"
				role="status"
				data-testid="qr-backup-locked-pill"
			>
				<Icon name="alert-triangle" size={15} />
				<span>
					Encrypted backup is not unlocked on this device. Confirming will approve Bluesky sign-in
					only.
				</span>
			</div>
		{:else}
			<div class="readiness-pill readiness-pill--checking" role="status">
				<span>Checking encrypted backup status…</span>
			</div>
		{/if}
	</div>

	<form class="approval-form" onsubmit={handleConfirm}>
		{#if backupReady === true && !targetDevice && pendingDevices.length > 0}
			<div class="approval-target-field">
				<label for="qr-target-device-select" class="approval-target-label">
					Optional: approve an enrolled pending device
				</label>
				<select
					id="qr-target-device-select"
					bind:value={selectedPendingDeviceId}
					disabled={busy}
					data-testid="qr-target-device-select"
				>
					<option value="">Bluesky sign-in only (approve device after enrollment)</option>
					{#each pendingDevices as dev (dev.device_id)}
						<option value={dev.device_id}>
							{dev.device_name || dev.device_id} ({dev.device_id.slice(0, 8)}…)
						</option>
					{/each}
				</select>
			</div>
		{/if}
		<div class="approval-field">
			<label for="qr-check-code-input" class="visually-hidden">
				2-digit security check code shown on the new device
			</label>
			<input
				id="qr-check-code-input"
				aria-label="2-digit security check code"
				type="text"
				inputmode="numeric"
				maxlength="2"
				autocomplete="off"
				placeholder="00"
				bind:value={enteredCode}
				oninput={() => {
					if (error) error = null;
				}}
				aria-invalid={error ? 'true' : 'false'}
				aria-describedby={['qr-check-code-hint', error ? 'qr-check-code-error' : undefined]
					.filter(Boolean)
					.join(' ')}
				disabled={busy}
				data-testid="qr-check-code-input"
			/>
			<p id="qr-check-code-hint" class="approval-hint">
				Read this 2-digit code directly from the new device screen. Never enter a code someone sent
				you remotely.
			</p>
		</div>

		<label class="approval-checkbox">
			<input type="checkbox" bind:checked={confirmedIdentity} disabled={busy} />
			<span>
				I am physically approving <strong>{scanned.deviceLabel || 'this new device'}</strong>
			</span>
		</label>

		<FieldError id="qr-check-code-error" message={error} class="approval-error" />

		<div class="approval-actions">
			<button type="button" class="catmos-btn-ghost" disabled={busy} onclick={handleCancel}>
				Cancel
			</button>
			<button
				type="submit"
				class="catmos-btn-primary"
				disabled={busy || enteredCode.replace(/[^0-9]/g, '').length !== 2 || !confirmedIdentity}
				data-testid="qr-approve-confirm-btn"
			>
				{busy ? 'Approving…' : 'Confirm & approve device'}
			</button>
		</div>
	</form>
</section>

<style>
	.qr-approval-sheet {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
		padding: var(--space-5);
		border-radius: var(--radius-lg);
		background: var(--bg-elevated, var(--bg-app));
		border: 1px solid color-mix(in oklab, var(--border) 85%, var(--accent));
	}

	.approval-head {
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		gap: var(--space-3);
	}

	.approval-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 3rem;
		block-size: 3rem;
		border-radius: var(--radius-full);
		background: color-mix(in oklab, var(--accent) 15%, transparent);
		border: 1px solid color-mix(in oklab, var(--accent) 32%, transparent);
		color: var(--text-link);
		flex-shrink: 0;
	}

	.approval-title {
		margin: 0;
		font-size: var(--text-heading, 1.125rem);
		font-weight: 650;
		color: var(--text-primary);
		letter-spacing: -0.01em;
	}

	.readiness-pill {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		padding: 6px 12px;
		border-radius: var(--radius-full);
		font-size: var(--text-xs);
		font-weight: 500;
		line-height: 1.4;
		max-inline-size: 100%;
	}

	.readiness-pill--ready {
		background: color-mix(in oklab, var(--shield) 12%, transparent);
		border: 1px solid color-mix(in oklab, var(--shield) 30%, transparent);
		color: var(--shield);
	}

	.readiness-pill--warn {
		background: var(--warning-bg);
		border: 1px solid color-mix(in oklab, var(--warning-border) 45%, transparent);
		color: var(--text-primary);
	}

	.readiness-pill--checking {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-secondary);
	}

	.approval-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.approval-target-field {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.approval-target-label {
		font-size: var(--text-xs);
		font-weight: 500;
		color: var(--text-secondary);
	}

	.approval-target-field select {
		width: 100%;
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border-input);
		border-radius: var(--radius-md);
		background: var(--bg-input);
		color: var(--text-primary);
		font-size: var(--text-sm);
	}

	.approval-field {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		padding-block: var(--space-1);
	}

	.approval-field input {
		inline-size: 7rem;
		block-size: 5rem;
		padding: var(--space-2) var(--space-3);
		text-align: center;
		font-family: var(--font-mono);
		font-size: 2rem;
		font-weight: 700;
		letter-spacing: 0.2em;
		border: 1px solid var(--border-input);
		border-radius: var(--radius-lg);
		background: var(--bg-input);
		color: var(--text-primary);
		transition:
			border-color var(--dur-fast, 120ms) ease,
			box-shadow var(--dur-fast, 120ms) ease;
	}

	.approval-field input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 16%, transparent);
		outline: none;
	}

	.approval-hint {
		margin: 0;
		font-size: var(--text-xs);
		color: var(--text-secondary);
		text-align: center;
		max-inline-size: 38ch;
		line-height: 1.45;
	}

	.approval-checkbox {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		background: color-mix(in oklab, var(--bg-app) 65%, transparent);
		border: 1px solid var(--border);
		font-size: var(--text-sm);
		color: var(--text-primary);
		cursor: pointer;
	}

	.approval-form :global(.approval-error) {
		margin: 0;
		font-size: var(--text-xs);
		color: var(--danger-text);
		text-align: center;
	}

	.approval-actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
		padding-block-start: var(--space-1);
	}
</style>
