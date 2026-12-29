<script lang="ts">
	import '#lib/components/welcome/welcome.css';
	import FormField from '#lib/components/FormField.svelte';
	import Icon from '#lib/components/Icon.svelte';
	import RecoveryCodePanel from '#lib/components/welcome/RecoveryCodePanel.svelte';
	import { PROTECTION_UNAVAILABLE_COPY, REPLACE_RECOVERY_CODE_CONFIRM } from '#lib/backup-copy.ts';
	import { isTauri } from '#lib/wasm.ts';
	import {
		closeWithReset,
		useDialogLightDismiss,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';

	let {
		optedIn,
		busy,
		protectionBlocked,
		isProtected,
		preferPasskey,
		canRegisterPasskeyPrf,
		hasMatchingRpPasskey,
		hasPasskeyPrf,
		passkeyReason,
		generatedRecoveryCode,
		userHandle,
		restoreCodeInput = $bindable(''),
		restoreCodeError = null,
		restoreCodeInputEl = $bindable<HTMLInputElement | null>(null),
		onClearRestoreCodeError,
		onRegisterPasskey,
		onGenerateRecoveryCode,
		onDismissRecoveryCode,
		onRestorePasskey,
		onRestoreRecoveryCode
	}: {
		optedIn: boolean;
		busy: boolean;
		protectionBlocked: boolean;
		isProtected: boolean;
		preferPasskey: boolean;
		canRegisterPasskeyPrf: boolean;
		hasMatchingRpPasskey: boolean;
		hasPasskeyPrf: boolean;
		passkeyReason: string | null;
		generatedRecoveryCode: string | null;
		userHandle: string;
		restoreCodeInput: string;
		restoreCodeError?: string | null;
		restoreCodeInputEl?: HTMLInputElement | null;
		onClearRestoreCodeError?: () => void;
		onRegisterPasskey: () => void;
		onGenerateRecoveryCode: () => void;
		onDismissRecoveryCode: () => void;
		onRestorePasskey: () => void;
		onRestoreRecoveryCode: (event: SubmitEvent) => void;
	} = $props();

	let replaceConfirmDialogEl: HTMLDialogElement | null = $state(null);

	function requestGenerateRecoveryCode() {
		if (protectionBlocked || busy) return;
		if (isProtected) {
			replaceConfirmDialogEl?.showModal();
			return;
		}
		onGenerateRecoveryCode();
	}

	function handleReplaceDialogClose() {
		if (!replaceConfirmDialogEl) return;
		const confirmed = replaceConfirmDialogEl.returnValue === 'confirm';
		replaceConfirmDialogEl.returnValue = '';
		if (confirmed) {
			onGenerateRecoveryCode();
		}
	}
</script>

<section class="settings-card" aria-labelledby="backup-protection-heading">
	<div class="card-intro">
		<h2 id="backup-protection-heading">
			{protectionBlocked ? 'Restore your backup' : 'Protect your backup'}
		</h2>
		<p class="card-desc">
			{#if protectionBlocked}
				Unlock your encrypted chat history using your recovery code or passkey.
			{:else}
				Add a passkey or save a recovery code to unlock your chat history on a new device.
			{/if}
		</p>
	</div>

	{#if protectionBlocked}
		<p class="hint">{PROTECTION_UNAVAILABLE_COPY}</p>

		<div class="restore-controls">
			{#if canRegisterPasskeyPrf && hasMatchingRpPasskey}
				<div class="button-row">
					<button
						type="button"
						class="catmos-btn-primary"
						disabled={!optedIn || busy}
						onclick={onRestorePasskey}
					>
						Restore with a passkey
					</button>
				</div>
			{/if}

			{#if !isTauri && canRegisterPasskeyPrf && !hasMatchingRpPasskey && hasPasskeyPrf}
				<p class="hint">
					Your existing passkey was created under another app's domain. Use QR linking or your
					recovery code to restore here.
				</p>
			{/if}

			<form class="inline-form" onsubmit={onRestoreRecoveryCode} novalidate>
				<FormField
					id="restore-code-input"
					label="Restore with a recovery code"
					labelClass="inline-form-label"
					error={restoreCodeError}
				>
					{#snippet children(field)}
						<div class="input-row">
							<input
								bind:this={restoreCodeInputEl}
								id={field.id}
								type="text"
								autocomplete="off"
								spellcheck="false"
								placeholder="XXXX-XXXX-XXXX-…"
								bind:value={restoreCodeInput}
								oninput={() => onClearRestoreCodeError?.()}
								aria-invalid={field.ariaInvalid}
								aria-describedby={field.describedBy}
								disabled={!optedIn || busy}
							/>
							<button type="submit" class="catmos-btn-primary" disabled={!optedIn || busy}>
								Restore history
							</button>
						</div>
					{/snippet}
				</FormField>
			</form>
		</div>
	{:else}
		{#snippet registerPasskey()}
			<button
				type="button"
				class={preferPasskey ? 'catmos-btn-primary' : 'catmos-btn-secondary'}
				disabled={!optedIn || !canRegisterPasskeyPrf || busy}
				onclick={onRegisterPasskey}
			>
				Add a passkey
			</button>
		{/snippet}

		<div class="button-row">
			{#if preferPasskey}{@render registerPasskey()}{/if}
			<button
				type="button"
				class={preferPasskey ? 'catmos-btn-secondary' : 'catmos-btn-primary'}
				disabled={!optedIn || busy}
				onclick={requestGenerateRecoveryCode}
			>
				{isProtected ? 'Create a new recovery code' : 'Create a recovery code'}
			</button>
			{#if !preferPasskey}{@render registerPasskey()}{/if}
		</div>

		{#if passkeyReason}
			<p class="hint">{passkeyReason}</p>
		{/if}

		{#if generatedRecoveryCode}
			<div class="recovery-panel-wrap">
				<RecoveryCodePanel
					code={generatedRecoveryCode}
					handle={userHandle}
					onContinue={onDismissRecoveryCode}
				/>
			</div>
		{/if}

		<details class="restore-disclosure">
			<summary class="disclosure-summary">
				<Icon name="chevron-right" size={15} class="details-chevron" />
				<span>Restore from an existing backup</span>
			</summary>
			<div class="disclosure-body">
				<div class="button-row">
					<button
						type="button"
						class="catmos-btn-secondary"
						disabled={!optedIn || !canRegisterPasskeyPrf || !hasMatchingRpPasskey || busy}
						onclick={onRestorePasskey}
					>
						Restore with a passkey
					</button>
				</div>

				{#if !isTauri && canRegisterPasskeyPrf && !hasMatchingRpPasskey && hasPasskeyPrf}
					<p class="hint">
						Your existing passkey was created under another app's domain. Use QR linking or your
						recovery code to restore here.
					</p>
				{/if}

				<form class="inline-form" onsubmit={onRestoreRecoveryCode} novalidate>
					<FormField
						id="restore-code-input"
						label="Restore with a recovery code"
						labelClass="inline-form-label"
						error={restoreCodeError}
					>
						{#snippet children(field)}
							<div class="input-row">
								<input
									bind:this={restoreCodeInputEl}
									id={field.id}
									type="text"
									autocomplete="off"
									spellcheck="false"
									placeholder="XXXX-XXXX-XXXX-…"
									bind:value={restoreCodeInput}
									oninput={() => onClearRestoreCodeError?.()}
									aria-invalid={field.ariaInvalid}
									aria-describedby={field.describedBy}
									disabled={!optedIn || busy}
								/>
								<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
									Restore history
								</button>
							</div>
						{/snippet}
					</FormField>
				</form>
			</div>
		</details>
	{/if}
</section>

<dialog
	bind:this={replaceConfirmDialogEl}
	class="catmos-dialog confirm-dialog"
	aria-labelledby="replace-recovery-code-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleReplaceDialogClose}
>
	<div class="confirm-body">
		<h2 id="replace-recovery-code-title" class="dialog-title">Create a new recovery code?</h2>
		<p class="dialog-copy">{REPLACE_RECOVERY_CODE_CONFIRM}</p>
		<div class="dialog-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				use:useDialogSafeAutofocus
				onclick={() => closeWithReset(replaceConfirmDialogEl, 'cancel')}
			>
				Cancel
			</button>
			<button
				type="button"
				class="catmos-btn-primary"
				onclick={() => closeWithReset(replaceConfirmDialogEl, 'confirm')}
			>
				Create new code
			</button>
		</div>
	</div>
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

	.card-intro {
		display: flex;
		flex-direction: column;
		gap: 4px;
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

	.hint {
		font-size: var(--text-xs);
		color: var(--text-muted);
		line-height: 1.48;
		overflow-wrap: anywhere;
	}

	.button-row,
	.input-row,
	.dialog-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.restore-controls {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.recovery-panel-wrap {
		padding: var(--space-3);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
	}

	.inline-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.inline-form :global(.inline-form-label) {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.input-row input {
		flex: 1 1 12rem;
		min-inline-size: 0;
		min-block-size: max(2.375rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-radius: var(--radius-md);
		border: 1px solid var(--border-input);
		background: var(--bg-input);
		color: var(--text-primary);
		font-family: var(--font-mono);
		font-size: var(--text-sm);
	}

	.input-row input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: none;
	}

	.restore-disclosure {
		padding-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
	}

	.disclosure-summary {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2rem, var(--touch-min));
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-secondary);
		cursor: pointer;
		list-style: none;
	}

	.disclosure-summary::-webkit-details-marker {
		display: none;
	}

	.disclosure-summary :global(.details-chevron) {
		color: var(--text-muted);
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.restore-disclosure[open] > .disclosure-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.disclosure-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding-block-start: var(--space-3);
	}

	.confirm-dialog {
		inline-size: min(27rem, calc(100vw - 2rem));
	}

	.confirm-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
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
		justify-content: flex-end;
		padding-block-start: var(--space-1);
	}
</style>
