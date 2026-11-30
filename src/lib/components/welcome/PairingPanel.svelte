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

	async function begin() {
		error = '';
		offer = null;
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
		<p class="wl-lede">
			On your other device open Settings → Encrypted backup → Link a device and enter this code.
		</p>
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
