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
	import {
		doesDeviceMatchRequestedJkt,
		findMatchingPendingDeviceForOffer,
		isBackupUnlockedForHandoff
	} from '#lib/qr-handoff.ts';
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
	let matchedTargetDevice = $state<QrApprovalTargetDevice | null>(null);

	const backupReady = $derived(
		probedBackupUnlocked !== null ? probedBackupUnlocked : backupUnlocked
	);

	const boundTargetDevice = $derived.by((): QrApprovalTargetDevice | null => {
		if (backupReady !== true) return null;
		return matchedTargetDevice;
	});

	$effect(() => {
		let cancelled = false;
		const currentDid = did;
		const requestedJkt = scanned.requestedJkt;
		const explicitTarget = targetDevice;
		probedBackupUnlocked = null;
		matchedTargetDevice = null;
		void (async () => {
			try {
				const [status, pendingApproval, registered] = await Promise.all([
					getLabyrinthStatus(currentDid).catch(() => null),
					isLabyrinthDevicePendingApproval(currentDid).catch(() => true),
					listRegisteredLabyrinthDevices(currentDid).catch(
						() => [] as LabyrinthDeviceMetadataView[]
					)
				]);
				const freshReady =
					isBackupUnlockedForHandoff(status, pendingApproval) &&
					Boolean(status?.mailbox_space_uri?.trim());
				let resolvedTarget: QrApprovalTargetDevice | null = null;
				if (freshReady) {
					if (explicitTarget) {
						const explicitMatches = await doesDeviceMatchRequestedJkt(
							{ signature_public_key: explicitTarget.signaturePublicKey },
							requestedJkt
						);
						if (explicitMatches) {
							const liveMatch = await findMatchingPendingDeviceForOffer(registered, requestedJkt);
							if (
								liveMatch &&
								liveMatch.deviceId.toLowerCase() === explicitTarget.deviceId.trim().toLowerCase()
							) {
								resolvedTarget = liveMatch;
							}
						}
					} else {
						resolvedTarget = await findMatchingPendingDeviceForOffer(registered, requestedJkt);
					}
				}
				if (!cancelled) {
					probedBackupUnlocked = freshReady;
					matchedTargetDevice = resolvedTarget;
				}
			} catch {
				if (!cancelled) {
					probedBackupUnlocked = false;
					matchedTargetDevice = null;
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
			// status check, device approval, or signing occurs.
			const res = await qrRendezvousConfirmHandoff(
				did,
				cleaned,
				boundTargetDevice ? { targetDevice: boundTargetDevice } : undefined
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
		{#if backupReady === true && boundTargetDevice}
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
