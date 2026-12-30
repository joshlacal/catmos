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
		capabilityChecked = true,
		approverAvailable = true,
		recoveryPresence,
		onNext,
		onSignOut,
		onResetAccount
	}: {
		did: string;
		passkeyOffered: boolean;
		/** Whether browser passkey capability detection has finished. */
		capabilityChecked?: boolean;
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
	const passkeyOnlyRemote = $derived(
		Boolean(recoveryPresence?.has_passkey_prf && !recoveryPresence?.has_recovery_code)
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
	let checkedRpId = $state('passkey.catbird.blue');
	let pairChoiceBtn = $state<HTMLButtonElement | null>(null);
	let codeChoiceBtn = $state<HTMLButtonElement | null>(null);
	let resetChoiceBtn = $state<HTMLButtonElement | null>(null);
	let stepEl = $state<HTMLDivElement | null>(null);

	const passkeyUnsupportedHere = $derived(
		Boolean(remoteHasPasskey && capabilityChecked && !passkeyOffered)
	);
	const passkeyRpMismatch = $derived(
		Boolean(passkeyOffered && remoteHasPasskey && passkeyRpChecked && !hasMatchingRpPasskey)
	);
	const passkeyReadyHere = $derived(
		Boolean(passkeyOffered && remoteHasPasskey && hasMatchingRpPasskey)
	);
	const checkingPasskeyHere = $derived(
		Boolean(remoteHasPasskey && (!capabilityChecked || (passkeyOffered && !passkeyRpChecked)))
	);
	const canRestoreHere = $derived(Boolean(approverAvailable || passkeyReadyHere || remoteHasCode));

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
			checkedRpId = res.rpId || 'passkey.catbird.blue';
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
					{#if passkeyUnsupportedHere}
						We found an encrypted backup for your account. This browser cannot unlock passkey
						backups, so unlock your chats with your 40-character recovery code or retry from a
						compatible browser with your saved passkey.
					{:else if passkeyRpMismatch}
						We found an encrypted backup for your account. Your saved passkey belongs to a different
						app or web address, so unlock your chats with your 40-character recovery code or retry
						from the origin where you created it.
					{:else}
						We found an encrypted backup for your account. Unlock your chats using your passkey or
						40-character recovery code.
					{/if}
				{:else if passkeyOnlyRemote}
					{#if passkeyUnsupportedHere}
						We found an encrypted backup protected by a passkey, but this browser cannot unlock
						passkey backups. Retry from a compatible browser or device that has your saved passkey
						to restore your chats.
					{:else if passkeyRpMismatch}
						We found an encrypted backup protected by a passkey created on a different app or web
						address. Retry from the compatible browser or origin where you created that passkey to
						restore your chats.
					{:else if checkingPasskeyHere}
						We found an encrypted backup for your account. Checking whether your saved passkey can
						be used in this browser…
					{:else}
						We found an encrypted backup for your account. Unlock your chats using your passkey.
					{/if}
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
			{#if passkeyReadyHere}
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
			{:else if passkeyRpMismatch}
				<div class="wl-notice" data-testid="passkey-rpid-mismatch-note">
					<Icon name="shield-filled" size={16} />
					<div class="wl-notice-body">
						<strong>Passkey created on another app or origin</strong>
						<span>
							{#if approverAvailable && remoteHasCode}
								No passkey for this site ({checkedRpId}) was found on this backup. Approve from
								another device, enter your 40-character recovery code, or retry from the app or web
								address where you created the passkey.
							{:else if approverAvailable}
								No passkey for this site ({checkedRpId}) was found on this backup. Approve from
								another device, or retry from the app or web address where you created the passkey.
							{:else if remoteHasCode}
								No passkey for this site ({checkedRpId}) was found on this backup. Enter your
								40-character recovery code below, or retry from the app or web address where you
								created the passkey.
							{:else}
								No passkey for this site ({checkedRpId}) was found on this backup. Sign out here and
								open Catbird Chat from the compatible browser or web address where you originally
								created your saved passkey to restore your chats without losing history.
							{/if}
						</span>
					</div>
				</div>
			{:else if passkeyOnlyRemote && passkeyUnsupportedHere}
				<div class="wl-notice" data-testid="passkey-unsupported-note">
					<Icon name="shield-filled" size={16} />
					<div class="wl-notice-body">
						<strong>Passkey unlock isn't available in this browser</strong>
						<span>
							Your backup can only be unlocked with your saved passkey, which needs a browser that
							supports passkey encryption. Sign out here and open Catbird Chat in a compatible
							browser or origin on a device with your saved passkey to keep your chat history.
						</span>
					</div>
				</div>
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
			{#if onSignOut}
				<button
					type="button"
					class={!canRestoreHere && !checkingPasskeyHere
						? 'catmos-btn-secondary'
						: 'catmos-btn-ghost'}
					disabled={busy}
					data-testid="restore-sign-out-btn"
					onclick={onSignOut}
				>
					Sign out
				</button>
			{/if}
			{#if !approverAvailable && onResetAccount}
				<div class="wl-destructive-fallback" data-testid="restore-destructive-fallback">
					<p class="wl-note">
						{#if passkeyOnlyRemote && (passkeyUnsupportedHere || passkeyRpMismatch)}
							Only use this if you no longer have access to your saved passkey anywhere.
						{:else}
							Lost access to your backup? You can delete your encrypted chat history and set up this
							device again.
						{/if}
					</p>
					<button
						bind:this={resetChoiceBtn}
						type="button"
						class="wl-destructive-btn"
						disabled={busy}
						data-testid="restore-start-fresh-btn"
						onclick={() => goto('reset')}
					>
						<Icon name="refresh" size={15} />
						<span>Start fresh (delete encrypted history)</span>
					</button>
				</div>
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
