<script lang="ts">
	import { onMount } from 'svelte';
	import {
		startDevicePairing,
		completeDevicePairing,
		plainBackupMessage,
		type DevicePairingOffer
	} from '#lib/backup-actions.ts';
	import { formatPairingCode } from './welcome-flow.ts';

	let {
		did,
		onDone,
		onCancel
	}: { did: string; onDone: () => void; onCancel: () => void } = $props();

	let offer = $state<DevicePairingOffer | null>(null);
	let error = $state('');
	let waiting = $state(false);
	let copied = $state('');

	async function copySession() {
		if (!offer?.sessionIdHex) return;
		try {
			await navigator.clipboard.writeText(offer.sessionIdHex);
			copied = 'Copied to your clipboard.';
		} catch {
			copied = 'Copy did not work here. Select the ID and copy it by hand.';
		}
	}

	async function begin() {
		error = '';
		offer = null;
		copied = '';
		try {
			offer = await startDevicePairing(did);
		} catch (e) {
			error = plainBackupMessage(e);
		}
	}

	async function finish() {
		if (!offer) return;
		waiting = true;
		error = '';
		try {
			await completeDevicePairing(did, offer.code);
			onDone();
		} catch (e) {
			error = plainBackupMessage(e);
		} finally {
			waiting = false;
		}
	}

	onMount(() => {
		void begin();
	});
</script>

<div class="pair">
	{#if offer}
		<p class="pair-code" aria-label="Your pairing code: {offer.code.split('').join(' ')}">
			{formatPairingCode(offer.code)}
		</p>
		{#if offer.sessionIdHex}
			<div class="pair-session">
				<span class="wl-note" id="pair-session-label">Session ID</span>
				<code class="pair-session-id" aria-labelledby="pair-session-label">{offer.sessionIdHex}</code>
				<button type="button" class="catmos-btn-secondary" onclick={copySession}>Copy</button>
			</div>
			<div role="status" aria-live="polite">
				{#if copied}<p class="wl-note">{copied}</p>{/if}
			</div>
			<p class="wl-lede">
				On your other device open Settings → Encrypted backup → Link a device. Under "Approve a
				new device", paste this session ID, enter the 6-digit code, and choose Send code. Then
				come back here.
			</p>
		{:else}
			<p class="wl-lede">
				On your other device open Settings → Encrypted backup → Link a device and enter this code.
			</p>
		{/if}
		<p class="wl-note">
			Using the Catbird iPhone app? Approve this device from the notice it shows you.
		</p>
		<div class="wl-actions">
			<button type="button" class="catmos-btn-primary" disabled={waiting} onclick={finish}>
				{waiting ? 'Waiting for your other device…' : 'I entered the code'}
			</button>
		</div>
	{:else if !error}
		<p class="wl-note" role="status">Getting a code…</p>
	{/if}
	<div role="status" aria-live="polite">
		{#if error}<p class="wl-error"><span>{error}</span></p>{/if}
	</div>
	<div class="wl-actions">
		{#if error && !offer}
			<button type="button" class="catmos-btn-secondary" onclick={begin}>Try again</button>
		{/if}
		<button type="button" class="catmos-btn-ghost" onclick={onCancel}>Back</button>
	</div>
</div>

<style>
	.pair {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}
	.pair-session {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}
	.pair-session-id {
		flex: 1 1 12rem;
		min-width: 0;
		overflow-wrap: anywhere;
		font-size: 0.8125rem;
		user-select: all;
	}
	.pair-code {
		margin: 0;
		padding: var(--space-4);
		text-align: center;
		font-family: ui-monospace, 'SF Mono', Menlo, monospace;
		font-size: 2.5rem;
		font-weight: 700;
		letter-spacing: 0.12em;
		color: var(--text-primary);
		background: var(--bg-app);
		border: 1px solid var(--border-strong);
		border-radius: var(--radius-lg);
	}
</style>
