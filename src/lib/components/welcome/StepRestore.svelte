<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import PairingPanel from './PairingPanel.svelte';
	import {
		checkMatchingPasskeyBundlesForRestore,
		plainBackupMessage,
		restoreWithBackupPasskey,
		restoreWithRecoveryCode
	} from '#lib/backup-actions.ts';

	let {
		did,
		passkeyOffered,
		approverAvailable = true,
		onNext,
		onSignOut
	}: {
		did: string;
		passkeyOffered: boolean;
		/** Another device on the account can approve this one. False hides pairing. */
		approverAvailable?: boolean;
		onNext: () => void;
		onSignOut?: () => void;
	} = $props();

	type Mode = 'choose' | 'code' | 'pair';
	let mode = $state<Mode>('choose');
	let busy = $state(false);
	let error = $state('');
	let code = $state('');
	let passkeyRpChecked = $state(false);
	let hasMatchingRpPasskey = $state(false);

	$effect(() => {
		const activeDid = did;
		if (!passkeyOffered || !activeDid) {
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
		busy = true;
		error = '';
		try {
			await fn();
			onNext();
		} catch (e) {
			error = plainBackupMessage(e);
		} finally {
			busy = false;
		}
	}

	function goto(next: Mode) {
		mode = next;
		error = '';
	}
</script>

<div class="wl-step wl-rise">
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
				This account used Catbird Chat on a device that is now signed out. If you saved a recovery
				code or set up a passkey, use it to unlock your backup here.
			</p>
		{/if}
	</div>

	{#if busy}
		<div class="wl-progress" role="status" aria-live="polite">
			<progress class="catmos-progress" aria-label="Restoring"></progress>
			<span>Restoring your chats…</span>
		</div>
	{/if}

	{#if mode === 'choose'}
		<div class="wl-actions">
			{#if approverAvailable}
				<button type="button" class="wl-choice" disabled={busy} onclick={() => goto('pair')}>
					<Icon name="users" size={18} />
					<span>Approve from another device<small>Pair with a device you already use</small></span>
					<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
				</button>
			{/if}
			{#if passkeyOffered && hasMatchingRpPasskey}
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
			{:else if passkeyOffered && passkeyRpChecked}
				<p class="wl-note" data-testid="passkey-rpid-mismatch-note">
					No passkey for this app (passkey.catbird.blue) was found on this backup. Use QR pairing
					from another device or your 40-character recovery code.
				</p>
			{/if}
			<button type="button" class="wl-choice" disabled={busy} onclick={() => goto('code')}>
				<Icon name="lock" size={18} />
				<span>Enter recovery code<small>The 40-character code you saved</small></span>
				<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
			</button>
			{#if onSignOut}
				{#if approverAvailable}
					<button type="button" class="catmos-btn-ghost" disabled={busy} onclick={onSignOut}>
						Sign out
					</button>
				{:else}
					<button type="button" class="wl-choice" disabled={busy} onclick={onSignOut}>
						<Icon name="refresh" size={18} />
						<span>
							Start fresh<small>Never set up a backup? Sign out, then sign back in</small>
						</span>
						<Icon name="chevron-right" size={16} class="wl-choice-chevron" />
					</button>
				{/if}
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
					bind:value={code}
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
	{:else}
		<PairingPanel {did} onDone={onNext} onCancel={() => goto('choose')} />
	{/if}

	<div role="status" aria-live="polite">
		{#if error && mode !== 'pair'}
			<p class="wl-error"><Icon name="alert-triangle" size={16} /> <span>{error}</span></p>
		{/if}
	</div>
</div>
