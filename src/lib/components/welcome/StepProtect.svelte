<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import RecoveryCodePanel from './RecoveryCodePanel.svelte';
	import {
		createRecoveryCode,
		plainBackupMessage,
		registerBackupPasskey
	} from '#lib/backup-actions.ts';
	import { acknowledgeRecoveryAttention, getRuntimeCapabilities } from '#lib/wasm.ts';

	let {
		did,
		handle,
		displayName,
		passkeyOffered,
		isDesktop,
		capabilityChecked,
		code = $bindable(''),
		onNext
	}: {
		did: string;
		handle: string;
		displayName: string;
		/** Web only, and only when this browser can make a backup passkey. */
		passkeyOffered: boolean;
		/** The desktop app, where passkeys are not offered. */
		isDesktop: boolean;
		/** False while the browser is still being checked for passkey support. */
		capabilityChecked: boolean;
		/** The new recovery code. Bound so the page keeps it on screen until it is saved. */
		code?: string;
		onNext: () => void;
	} = $props();

	let busy = $state<'' | 'passkey' | 'code'>('');
	let error = $state('');

	async function addPasskey() {
		busy = 'passkey';
		error = '';
		try {
			await registerBackupPasskey(did, displayName);
			onNext();
		} catch (e) {
			error = plainBackupMessage(e);
		} finally {
			busy = '';
		}
	}

	async function makeCode() {
		busy = 'code';
		error = '';
		try {
			code = await createRecoveryCode(did);
		} catch (e) {
			error = plainBackupMessage(e);
		} finally {
			busy = '';
		}
	}
	async function confirmSavedCode() {
		if (getRuntimeCapabilities().recoveryAttentionAcknowledgement) {
			try {
				await acknowledgeRecoveryAttention(did);
			} catch {
				// Best-effort clear; Backup settings also lets the user confirm later.
			}
		}
		onNext();
	}
</script>

<div class="wl-step wl-rise">
	<div class="wl-head">
		<h1 class="wl-title" tabindex="-1" data-step-heading>Never lose a conversation</h1>
		<p class="wl-lede">
			Your chats are backed up to your own Bluesky account, end-to-end encrypted. Only your devices
			can unlock them.
		</p>
	</div>

	{#if code}
		<RecoveryCodePanel {code} {handle} onContinue={confirmSavedCode} />
	{:else}
		<div class="wl-actions">
			{#if !isDesktop && !capabilityChecked}
				<div class="wl-progress" role="status" aria-live="polite">
					<progress class="catmos-progress" aria-label="Checking this browser"></progress>
					<span>Checking this browser…</span>
				</div>
			{:else if passkeyOffered}
				<button
					type="button"
					class="catmos-btn-primary"
					disabled={busy !== ''}
					onclick={addPasskey}
				>
					<Icon name="shield-filled" size={16} />
					{busy === 'passkey' ? 'Waiting for your device…' : 'Add a passkey'}
				</button>
				<button
					type="button"
					class="catmos-btn-secondary"
					disabled={busy !== ''}
					onclick={makeCode}
				>
					{busy === 'code' ? 'Creating…' : 'Save a recovery code'}
				</button>
			{:else}
				<button type="button" class="catmos-btn-primary" disabled={busy !== ''} onclick={makeCode}>
					<Icon name="shield-filled" size={16} />
					{busy === 'code' ? 'Creating…' : 'Save a recovery code'}
				</button>
				<p class="wl-note">
					{#if isDesktop}
						Passkey backups are available in the web version of Catbird Chat.
					{:else}
						This browser can't make a backup passkey. Use a recovery code instead.
					{/if}
				</p>
			{/if}
			<button type="button" class="catmos-btn-ghost" disabled={busy !== ''} onclick={onNext}>
				Skip for now
			</button>
		</div>
	{/if}

	<div role="status" aria-live="polite">
		{#if error}
			<p class="wl-error"><Icon name="alert-triangle" size={16} /> <span>{error}</span></p>
		{/if}
	</div>
</div>
