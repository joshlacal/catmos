<script lang="ts">
	import FieldError from '#lib/components/FieldError.svelte';
	import Icon from '#lib/components/Icon.svelte';
	import { focusAfterTick, useAutoFocus } from '#lib/utils/focus.ts';
	import PairingPanel from './PairingPanel.svelte';
	import {
		checkMatchingPasskeyBundlesForRestore,
		plainBackupMessage,
		restoreWithBackupPasskey,
		restoreWithRecoveryCode
	} from '#lib/backup-actions.ts';
	import type { LabyrinthRecoveryPresenceView } from '#lib/wasm.ts';

	let {
		did,
		passkeyOffered,
		approverAvailable = true,
		recoveryPresence,
		onNext,
		onSignOut,
		onResetAccount
	}: {
		did: string;
		passkeyOffered: boolean;
		/** Another device on the account can approve this one. False hides pairing. */
		approverAvailable?: boolean;
		/** Remote recovery presence discovered during enrollment classification. */
		recoveryPresence?: LabyrinthRecoveryPresenceView;
		onNext: () => void;
		onSignOut?: () => void;
		onResetAccount?: () => Promise<void> | void;
	} = $props();

	const hasRemoteMethodList = $derived(
		Boolean(
			recoveryPresence &&
			(recoveryPresence.has_recovery_code ||
				recoveryPresence.has_passkey_prf ||
				recoveryPresence.recovery_methods.length > 0)
		)
	);
	const remoteHasPasskey = $derived(
		recoveryPresence ? Boolean(recoveryPresence.has_passkey_prf) : true
	);
	const remoteHasCode = $derived(
		recoveryPresence && hasRemoteMethodList ? Boolean(recoveryPresence.has_recovery_code) : true
	);
	const noRemoteRecoveryMethods = $derived(
		Boolean(
			recoveryPresence &&
			!recoveryPresence.has_recovery_code &&
			!recoveryPresence.has_passkey_prf &&
			recoveryPresence.recovery_methods.length === 0
		)
	);

	type Mode = 'choose' | 'code' | 'pair' | 'reset';
	let mode = $state<Mode>('choose');
	let busyKind = $state<'' | 'restore' | 'reset'>('');
	const busy = $derived(busyKind !== '');
	let error = $state('');
	let code = $state('');
	let passkeyRpChecked = $state(false);
	let hasMatchingRpPasskey = $state(false);
	let pairChoiceBtn = $state<HTMLButtonElement | null>(null);
	let codeChoiceBtn = $state<HTMLButtonElement | null>(null);
	let resetChoiceBtn = $state<HTMLButtonElement | null>(null);
	let stepEl = $state<HTMLDivElement | null>(null);

	$effect(() => {
		const activeDid = did;
		if (!passkeyOffered || !remoteHasPasskey || !activeDid) {
			passkeyRpChecked = true;
			hasMatchingRpPasskey = false;
			return;
		}
		let cancelled = false;
		passkeyRpChecked = false;
		void checkMatchingPasskeyBundlesForRestore(activeDid).then((res) => {
			if (cancelled) return;
			hasMatchingRpPasskey = res.hasMatchingPasskey;
			passkeyRpChecked = true;
		});
		return () => {
			cancelled = true;
		};
	});

	async function run(fn: () => Promise<unknown>) {
		busyKind = 'restore';
		error = '';
		try {
			await fn();
			onNext();
		} catch (e) {
			error = plainBackupMessage(e);
		} finally {
			busyKind = '';
		}
	}

	async function confirmReset() {
		if (!onResetAccount || busy) return;
		busyKind = 'reset';
		error = '';
		try {
			await onResetAccount();
		} catch (e) {
			error = plainBackupMessage(
				e,
				'Could not delete your encrypted backup. Check your connection and try again.'
			);
		} finally {
			busyKind = '';
		}
	}

	function goto(next: Mode) {
		const previous = mode;
		mode = next;
		error = '';
		if (next === 'choose' && previous !== 'choose') {
			void focusAfterTick(() => {
				if (previous === 'pair')
					return pairChoiceBtn ?? stepEl?.querySelector<HTMLElement>('[data-step-heading]');
				if (previous === 'code')
					return codeChoiceBtn ?? stepEl?.querySelector<HTMLElement>('[data-step-heading]');
				if (previous === 'reset')
					return resetChoiceBtn ?? stepEl?.querySelector<HTMLElement>('[data-step-heading]');
				return stepEl?.querySelector<HTMLElement>('[data-step-heading]');
			});
		}
	}
</script>

<div bind:this={stepEl} class="wl-step wl-rise">
	<div class="wl-head">
		{#if approverAvailable}
			<h1 class="wl-title" tabindex="-1" data-step-heading>Approve this device</h1>
			<p class="wl-lede">
				Catbird Chat is set up on another of your devices. Approve this one from there, or unlock
				your backup with your recovery code.
			</p>
		{:else}
			<h1 class="wl-title" tabindex="-1" data-step-heading>Unlock your chats</h1>
			<p class="wl-lede">
				{#if recoveryPresence?.has_recovery_code && recoveryPresence?.has_passkey_prf}
					We found an encrypted backup for your account. Unlock your chats using your passkey or
					40-character recovery code.
				{:else if recoveryPresence?.has_passkey_prf}
					We found an encrypted backup for your account. Unlock your chats using your passkey.
				{:else if recoveryPresence?.has_recovery_code}
					We found an encrypted backup for your account. Unlock your chats using your 40-character
					recovery code.
				{:else if noRemoteRecoveryMethods}
					We found an encrypted backup for your account, but no recovery code or passkey is
					registered on it. If you saved a code earlier you can try it below, or start fresh to set
					up this device again.
				{:else}
					This account used Catbird Chat on a device that is now signed out. If you saved a recovery
					code or set up a passkey, use it to unlock your backup here.
				{/if}
			</p>
		{/if}
	</div>

	{#if busy}
		<div class="wl-progress" role="status" aria-live="polite">
			<progress
				class="catmos-progress"
				aria-label={busyKind === 'reset' ? 'Deleting account data' : 'Restoring'}
			></progress>
			<span>
				{busyKind === 'reset' ? 'Deleting encrypted account data…' : 'Restoring your chats…'}
			</span>
		</div>
	{/if}

	{#if mode === 'choose'}
		<div class="wl-actions">
			{#if approverAvailable}
				<button
					bind:this={pairChoiceBtn}
					type="button"
					class="wl-choice"
					disabled={busy}
					onclick={() => goto('pair')}
				>
					<Icon name="users" size={18} />
					<span>Approve from another device<small>Pair with a device you already use</small></span>
					<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
				</button>
			{/if}
			{#if passkeyOffered && remoteHasPasskey && hasMatchingRpPasskey}
				<button
					type="button"
					class="wl-choice"
					disabled={busy}
					onclick={() => run(() => restoreWithBackupPasskey(did))}
				>
					<Icon name="shield-filled" size={18} />
					<span>Use your passkey<small>Unlock with this device</small></span>
					<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
				</button>
			{:else if passkeyOffered && remoteHasPasskey && passkeyRpChecked}
				<p class="wl-note" data-testid="passkey-rpid-mismatch-note">
					No passkey for this app (passkey.catbird.blue) was found on this backup. Use QR pairing
					from another device or your 40-character recovery code.
				</p>
			{/if}
			{#if remoteHasCode}
				<button
					bind:this={codeChoiceBtn}
					type="button"
					class="wl-choice"
					disabled={busy}
					onclick={() => goto('code')}
				>
					<Icon name="lock" size={18} />
					<span>Enter recovery code<small>The 40-character code you saved</small></span>
					<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
				</button>
			{/if}
			{#if !approverAvailable && onResetAccount}
				<button
					bind:this={resetChoiceBtn}
					type="button"
					class="wl-choice"
					disabled={busy}
					data-testid="restore-start-fresh-btn"
					onclick={() => goto('reset')}
				>
					<Icon name="refresh" size={18} />
					<span>
						Start fresh
						<small>Delete encrypted chat history and backups to set up again</small>
					</span>
					<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
				</button>
			{/if}
			{#if onSignOut}
				<button
					type="button"
					class="catmos-btn-ghost"
					disabled={busy}
					data-testid="restore-sign-out-btn"
					onclick={onSignOut}
				>
					Sign out
				</button>
			{/if}
		</div>
	{:else if mode === 'code'}
		<form
			class="wl-step"
			onsubmit={(e) => {
				e.preventDefault();
				void run(() => restoreWithRecoveryCode(did, code));
			}}
		>
			<div class="wl-field">
				<label class="wl-label" for="welcome-recovery-code">Recovery code</label>
				<input
					id="welcome-recovery-code"
					class="wl-input"
					use:useAutoFocus
					bind:value={code}
					oninput={() => {
						if (error) error = '';
					}}
					aria-invalid={error ? 'true' : 'false'}
					aria-describedby={error ? 'welcome-recovery-code-error' : undefined}
					autocomplete="off"
					autocapitalize="characters"
					spellcheck="false"
					placeholder="XXXX XXXX XXXX …"
				/>
			</div>
			<div class="wl-actions">
				<button type="submit" class="catmos-btn-primary" disabled={busy || !code.trim()}>
					Restore
				</button>
				<button
					type="button"
					class="catmos-btn-ghost"
					disabled={busy}
					onclick={() => goto('choose')}
				>
					Back
				</button>
			</div>
		</form>
	{:else if mode === 'reset'}
		<div
			class="wl-step"
			role="region"
			aria-labelledby="restore-reset-title"
			data-testid="restore-reset-confirm"
		>
			<div class="wl-head">
				<h2 id="restore-reset-title" class="wl-reset-title">
					Delete encrypted chat data and start fresh?
				</h2>
				<p class="wl-lede">
					This permanently deletes your encrypted chat history, backups, and keys on this device,
					then signs you out. Your Bluesky account stays intact.
				</p>
			</div>
			<div class="wl-actions">
				<button
					type="button"
					class="catmos-btn-danger"
					disabled={busy}
					data-testid="restore-reset-confirm-btn"
					onclick={confirmReset}
				>
					{busyKind === 'reset' ? 'Deleting…' : 'Delete data and start fresh'}
				</button>
				<button
					type="button"
					class="catmos-btn-secondary"
					use:useAutoFocus
					disabled={busy}
					data-testid="restore-reset-cancel-btn"
					onclick={() => goto('choose')}
				>
					Cancel
				</button>
			</div>
		</div>
	{:else}
		<PairingPanel {did} onDone={onNext} onCancel={() => goto('choose')} />
	{/if}

	<div role="status" aria-live="polite">
		{#if mode !== 'pair'}
			<FieldError
				id="welcome-recovery-code-error"
				message={error || null}
				class="wl-error"
				showIcon={true}
			/>
		{/if}
	</div>
</div>

<style>
	.wl-reset-title {
		font-family: var(--font-display);
		font-size: 1.125rem;
		font-weight: 700;
		line-height: 1.25;
		color: var(--text-primary);
		margin: 0;
	}
</style>
