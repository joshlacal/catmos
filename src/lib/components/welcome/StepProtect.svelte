<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import RecoveryCodePanel from './RecoveryCodePanel.svelte';
	import {
		createRecoveryCode,
		plainBackupMessage,
		registerBackupPasskey
	} from '#lib/backup-actions.ts';

	let {
		did,
		handle,
		displayName,
		passkeyOffered,
		onNext
	}: {
		did: string;
		handle: string;
		displayName: string;
		/** Web only, and only when this browser can make a backup passkey. */
		passkeyOffered: boolean;
		onNext: () => void;
	} = $props();

	let busy = $state<'' | 'passkey' | 'code'>('');
	let error = $state('');
	let code = $state('');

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
</script>

<div class="wl-step wl-rise">
	<div class="wl-head">
		<h1 class="wl-title" tabindex="-1" data-step-heading>Never lose a conversation</h1>
		<p class="wl-lede">
			Your chats are backed up to your own Bluesky account with ATProto Spaces, end-to-end
			encrypted. Only your devices can unlock them.
		</p>
	</div>

	{#if code}
		<RecoveryCodePanel {code} {handle} onContinue={onNext} />
	{:else}
		<div class="wl-actions">
			{#if passkeyOffered}
				<button
					type="button"
					class="catmos-btn-primary"
					disabled={busy !== ''}
					onclick={addPasskey}
				>
					<Icon name="shield" size={18} />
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
				<button
					type="button"
					class="catmos-btn-primary"
					disabled={busy !== ''}
					onclick={makeCode}
				>
					<Icon name="shield" size={18} />
					{busy === 'code' ? 'Creating…' : 'Save a recovery code'}
				</button>
				<p class="wl-note">Passkeys work in the web app at catmos.catbird.blue.</p>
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
