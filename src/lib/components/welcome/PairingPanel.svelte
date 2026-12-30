<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import QrCodeSvg from '#lib/components/QrCodeSvg.svelte';
	import { useAutoFocus } from '#lib/utils/focus.ts';
	import {
		cancelDevicePairing,
		completeDevicePairing,
		plainBackupMessage,
		pollDevicePairing,
		startDevicePairing,
		type DevicePairingOffer
	} from '#lib/backup-actions.ts';
	import { formatPairingCode } from './welcome-flow.ts';

	let { did, onDone, onCancel }: { did: string; onDone: () => void; onCancel: () => void } =
		$props();

	let offer = $state<DevicePairingOffer | null>(null);
	let error = $state('');
	let waiting = $state(false);
	let copied = $state('');
	let pollTimer: ReturnType<typeof setInterval> | null = null;
	let destroyed = false;

	function stopPolling() {
		if (pollTimer !== null) {
			clearInterval(pollTimer);
			pollTimer = null;
		}
	}

	async function copyText(text: string, label: string) {
		if (!text) return;
		try {
			await navigator.clipboard.writeText(text);
			copied = `${label} copied to your clipboard.`;
		} catch {
			copied = `Copy did not work here. Select the ${label.toLowerCase()} and copy it by hand.`;
		}
	}

	async function pollOnce() {
		if (!offer || waiting || destroyed) return;
		try {
			const res = await pollDevicePairing(did, offer.code);
			if (destroyed) return;
			if (res.status === 'completed') {
				stopPolling();
				onDone();
			} else if (res.status === 'expired') {
				stopPolling();
				error = 'That pairing code expired. Start again to get a new one.';
			}
		} catch {
			// Ignore transient poll errors; next interval retries.
		}
	}

	async function begin() {
		stopPolling();
		error = '';
		offer = null;
		copied = '';
		try {
			offer = await startDevicePairing(did);
			if (offer.sessionIdHex && !destroyed) {
				pollTimer = setInterval(() => {
					void pollOnce();
				}, 2500);
			}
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
			stopPolling();
			onDone();
		} catch (e) {
			error = plainBackupMessage(e);
		} finally {
			waiting = false;
		}
	}

	function handleCancel() {
		stopPolling();
		void cancelDevicePairing(did);
		onCancel();
	}

	onMount(() => {
		void begin();
	});

	onDestroy(() => {
		destroyed = true;
		stopPolling();
	});
</script>

<div class="pair">
	{#if offer}
		{#if offer.pairingUri}
			<div class="pair-qr">
				<QrCodeSvg
					value={offer.pairingUri}
					size={196}
					label="Scan with your existing Catbird device to link"
				/>
			</div>
		{/if}
		<p class="pair-code">
			<span aria-hidden="true">{formatPairingCode(offer.code)}</span>
			<span class="visually-hidden">Your pairing code: {offer.code.split('').join(' ')}</span>
		</p>
		{#if offer.sessionIdHex}
			<div class="pair-session">
				<dl class="pair-session-meta">
					<dt class="wl-note">Pairing link</dt>
					<dd class="pair-session-value">
						<code class="pair-session-id">
							{offer.pairingUri || offer.sessionIdHex}
						</code>
					</dd>
				</dl>
				<button
					type="button"
					class="catmos-btn-secondary"
					onclick={() => copyText(offer!.pairingUri || offer!.sessionIdHex, 'Pairing link')}
				>
					Copy
				</button>
			</div>
			<div role="status" aria-live="polite">
				{#if copied}<p class="wl-note">{copied}</p>{/if}
			</div>
			<p class="wl-lede">
				Scan this QR code from Settings → Devices → Approve another device on a device you already
				use, or enter the 6-digit code above. This screen finishes automatically once approved.
			</p>
		{:else}
			<p class="wl-lede">
				On your other device open Settings → Devices → Approve another device and enter this code.
			</p>
		{/if}
		<div class="wl-actions">
			<button type="button" class="catmos-btn-primary" disabled={waiting} onclick={finish}>
				{waiting ? 'Checking for approval…' : 'Check now'}
			</button>
		</div>
	{:else if !error}
		<p class="wl-note" role="status">Getting a code…</p>
	{/if}
	<div role="status" aria-live="polite">
		{#if error}<p class="wl-error"><span>{error}</span></p>{/if}
	</div>
	<div class="wl-actions">
		{#if error}
			<button type="button" class="catmos-btn-secondary" onclick={begin}>Try again</button>
		{/if}
		<button type="button" class="catmos-btn-ghost" use:useAutoFocus onclick={handleCancel}>
			Back
		</button>
	</div>
</div>

<style>
	.pair {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}
	.pair-qr {
		display: flex;
		justify-content: center;
	}
	.pair-session {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}
	.pair-session-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
		flex: 1 1 12rem;
		min-width: 0;
		margin: 0;
	}
	.pair-session-value {
		flex: 1 1 12rem;
		min-width: 0;
		margin: 0;
	}
	.pair-session-id {
		display: block;
		overflow-wrap: anywhere;
		font-size: 0.8125rem;
		user-select: all;
	}
	.pair-code {
		margin: 0;
		padding: var(--space-4);
		text-align: center;
		font-family: var(--font-mono);
		font-size: 2.25rem;
		font-weight: 700;
		letter-spacing: 0.12em;
		color: var(--text-primary);
		background: var(--bg-app);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
	}
</style>
