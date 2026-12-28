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
		qrRendezvousAbortResponder,
		qrRendezvousConfirmHandoff,
		type QrRendezvousConfirmView,
		type QrRendezvousScannedView
	} from '#lib/wasm.ts';
	import FieldError from './FieldError.svelte';
	import Icon from './Icon.svelte';

	let {
		did,
		scanned,
		onApproved,
		onCancel
	}: {
		did: string;
		scanned: QrRendezvousScannedView;
		onApproved: (result: QrRendezvousConfirmView) => void;
		onCancel: () => void;
	} = $props();

	let enteredCode = $state('');
	let confirmedIdentity = $state(false);
	let busy = $state(false);
	let error = $state<string | null>(null);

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
			const res = await qrRendezvousConfirmHandoff(did, cleaned);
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
			<Icon name="shield" size={18} />
		</span>
		<div>
			<h3 id="qr-approval-heading" class="approval-title">
				Approve {scanned.deviceLabel || 'new device'}?
			</h3>
			<p class="approval-sub">
				Confirming below sends your encrypted Partridge backup handoff after the new device finishes
				standard Bluesky OAuth sign-in.
			</p>
		</div>
	</div>

	<form class="approval-form" onsubmit={handleConfirm}>
		<div class="approval-field">
			<label for="qr-check-code-input" class="approval-label">
				2-digit security check code shown on the new device
			</label>
			<input
				id="qr-check-code-input"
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
			<button
				type="submit"
				class="catmos-btn-primary"
				disabled={busy || enteredCode.replace(/[^0-9]/g, '').length !== 2 || !confirmedIdentity}
				data-testid="qr-approve-confirm-btn"
			>
				{busy ? 'Approving…' : 'Confirm & approve device'}
			</button>
			<button type="button" class="catmos-btn-ghost" disabled={busy} onclick={handleCancel}>
				Cancel
			</button>
		</div>
	</form>
</section>

<style>
	.qr-approval-sheet {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-4);
		border-radius: var(--radius-lg);
		background: var(--bg-app);
		border: 1px solid color-mix(in oklab, var(--accent) 40%, var(--border));
	}

	.approval-head {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
	}

	.approval-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 2.25rem;
		block-size: 2.25rem;
		border-radius: var(--radius-md);
		background: var(--bg-selected);
		color: var(--text-link);
		flex-shrink: 0;
	}

	.approval-title {
		margin: 0;
		font-size: var(--text-body);
		font-weight: 700;
		color: var(--text-primary);
	}

	.approval-sub {
		margin: var(--space-1) 0 0;
		font-size: var(--text-xs);
		color: var(--text-secondary);
		line-height: 1.45;
	}

	.approval-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.approval-field {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.approval-label {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-primary);
	}

	.approval-field input {
		inline-size: 6rem;
		padding: var(--space-2) var(--space-3);
		text-align: center;
		font-family: var(--font-mono);
		font-size: 1.5rem;
		font-weight: 700;
		letter-spacing: 0.2em;
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		background: var(--bg-input);
		color: var(--text-primary);
	}

	.approval-hint {
		margin: 0;
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.approval-checkbox {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-primary);
		cursor: pointer;
	}

	.approval-form :global(.approval-error) {
		margin: 0;
		font-size: var(--text-xs);
		color: var(--danger-text);
	}

	.approval-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}
</style>
