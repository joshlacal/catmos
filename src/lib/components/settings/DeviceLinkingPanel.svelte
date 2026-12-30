<script lang="ts">
	import { onDestroy } from 'svelte';
	import CopyablePayloadBar from '#lib/components/CopyablePayloadBar.svelte';
	import FieldError from '#lib/components/FieldError.svelte';
	import FormField from '#lib/components/FormField.svelte';
	import QrApprovalSheet from '#lib/components/QrApprovalSheet.svelte';
	import QrCodeSvg from '#lib/components/QrCodeSvg.svelte';
	import QrScannerPanel from '#lib/components/QrScannerPanel.svelte';
	import { announce } from '#lib/utils/announcer.ts';
	import {
		formatPendingSessionPrefix,
		getPendingSessionButtonLabel,
		getPendingSessionSelectedMessage,
		validateLiveOtcResponseInput,
		validateOtcCompletionInput
	} from './backup-settings-helpers.ts';
	import {
		buildPairingUri,
		parsePairingUri,
		plainBackupMessage,
		pollDevicePairing
	} from '#lib/backup-actions.ts';
	import {
		cancelOtcPairing,
		completeLabyrinthOtcPairing,
		initiateLabyrinthOtcPairing,
		qrRendezvousScanOffer,
		respondLiveLabyrinthOtcPairing,
		startLiveLabyrinthOtcPairing,
		startOtcPairingWithGeneratedCode,
		type LiveOtcInitiationView,
		type OtcPairingOfferView,
		type PendingOtcSessionView,
		type QrRendezvousConfirmView,
		type QrRendezvousScannedView
	} from '#lib/wasm.ts';

	export type LinkingRole = 'link' | 'approve';

	let {
		did,
		optedIn,
		backupUnlocked = null,
		devicePendingApproval,
		pendingOtcSessions,
		busy = $bindable(false),
		role = $bindable<LinkingRole>('approve'),
		onStatus,
		onError,
		onBusyLabel,
		onLinkedOrApproved
	}: {
		did: string | null;
		optedIn: boolean;
		backupUnlocked?: boolean | null;
		devicePendingApproval: boolean;
		pendingOtcSessions: PendingOtcSessionView[];
		busy: boolean;
		role: LinkingRole;
		onStatus: (msg: string | null) => void;
		onError: (msg: string | null) => void;
		onBusyLabel: (label: string | null) => void;
		onLinkedOrApproved: () => Promise<void>;
	} = $props();

	let otcOffer = $state<OtcPairingOfferView | null>(null);
	let liveOtcSession = $state<LiveOtcInitiationView | null>(null);
	let otcPairingUri = $state('');
	let otcPollTimer: ReturnType<typeof setInterval> | null = null;
	let scannedQrOffer = $state<QrRendezvousScannedView | null>(null);
	let otcInput = $state('');
	let otcInputError = $state<string | null>(null);
	let otcInputEl = $state<HTMLInputElement | null>(null);
	let otcResponderSessionId = $state('');
	let otcResponderSessionIdError = $state<string | null>(null);
	let otcResponderSessionIdEl = $state<HTMLInputElement | null>(null);
	let otcResponderCode = $state('');
	let otcResponderCodeError = $state<string | null>(null);
	let otcResponderCodeEl = $state<HTMLInputElement | null>(null);
	let lastDid = $state<string | null>(null);
	let sessionSeq = 0;

	function stopOtcPolling() {
		if (otcPollTimer !== null) {
			clearInterval(otcPollTimer);
			otcPollTimer = null;
		}
	}

	onDestroy(() => {
		stopOtcPolling();
	});

	$effect(() => {
		if (lastDid !== did) {
			lastDid = did;
			sessionSeq += 1;
			stopOtcPolling();
			otcOffer = null;
			liveOtcSession = null;
			otcPairingUri = '';
			scannedQrOffer = null;
			otcInput = '';
			otcInputError = null;
			otcResponderSessionId = '';
			otcResponderSessionIdError = null;
			otcResponderCode = '';
			otcResponderCodeError = null;
		}
	});

	function generateRandomSixDigitCode(): string {
		const buf = new Uint32Array(1);
		crypto.getRandomValues(buf);
		return String(buf[0] % 1_000_000).padStart(6, '0');
	}

	async function handleOfferOtc() {
		if (!did) {
			onError('Sign in to link a device.');
			return;
		}
		stopOtcPolling();
		busy = true;
		onBusyLabel('Getting a link code ready…');
		onError(null);
		onStatus(null);
		const currentDid = did;
		const session = sessionSeq;
		try {
			try {
				const started = await startOtcPairingWithGeneratedCode(currentDid);
				if (did !== currentDid || session !== sessionSeq) return;
				liveOtcSession = {
					session_id_hex: started.session_id_hex,
					expires_at_ms: started.expires_at_ms,
					initiator_mlkem768_ek_len: started.initiator_mlkem768_ek_len
				};
				otcOffer = {
					six_digit_code: started.six_digit_code,
					formatted_code:
						started.formatted_code ||
						`${started.six_digit_code.slice(0, 3)} ${started.six_digit_code.slice(3)}`
				};
				otcPairingUri = buildPairingUri(started.session_id_hex, started.six_digit_code);
				onStatus(
					'QR & link code ready. Scan or enter it on a device you already use — linking completes automatically.'
				);
				const codeForPoll = started.six_digit_code;
				otcPollTimer = setInterval(async () => {
					if (did !== currentDid || session !== sessionSeq) {
						stopOtcPolling();
						return;
					}
					try {
						const res = await pollDevicePairing(currentDid, codeForPoll);
						if (res.status === 'completed') {
							stopOtcPolling();
							otcOffer = null;
							liveOtcSession = null;
							otcPairingUri = '';
							await onLinkedOrApproved();
							onStatus('Device linked automatically. Your history is syncing.');
						} else if (res.status === 'expired') {
							stopOtcPolling();
							onError('That link code expired. Generate a new code to try again.');
						}
					} catch {
						// retry on next poll tick
					}
				}, 2500);
				return;
			} catch (liveErr) {
				if (devicePendingApproval) {
					throw liveErr;
				}
			}
			const sixDigit = generateRandomSixDigitCode();
			try {
				const started = await startLiveLabyrinthOtcPairing(currentDid, sixDigit);
				if (did !== currentDid || session !== sessionSeq) return;
				liveOtcSession = started;
				otcOffer = {
					six_digit_code: sixDigit,
					formatted_code: `${sixDigit.slice(0, 3)} ${sixDigit.slice(3)}`
				};
				otcPairingUri = buildPairingUri(started.session_id_hex, sixDigit);
				onStatus(
					'Link code ready. Enter it on a device you already use, then enter the code below to finish linking.'
				);
				return;
			} catch (fallbackErr) {
				if (devicePendingApproval) throw fallbackErr;
			}
			const offer = await initiateLabyrinthOtcPairing(currentDid);
			if (did !== currentDid || session !== sessionSeq) return;
			otcOffer = offer;
			liveOtcSession = null;
			otcPairingUri = '';
		} catch (err) {
			onError(
				plainBackupMessage(err, 'We could not start linking. Check your connection and try again.')
			);
		} finally {
			busy = false;
			onBusyLabel(null);
		}
	}

	async function handleCancelOtc() {
		stopOtcPolling();
		otcOffer = null;
		liveOtcSession = null;
		otcPairingUri = '';
		if (did) {
			await cancelOtcPairing(did).catch(() => {});
		}
	}

	async function handleCompleteOtc(event: SubmitEvent) {
		event.preventDefault();
		if (!did) {
			onError('Sign in to finish linking this device.');
			return;
		}
		const validation = validateOtcCompletionInput(otcInput);
		if (!validation.valid) {
			otcInputError = validation.errors.otcCode ?? null;
			if (validation.announcement) {
				announce(validation.announcement, 'assertive');
			}
			otcInputEl?.focus();
			return;
		}
		otcInputError = null;
		busy = true;
		onError(null);
		try {
			await completeLabyrinthOtcPairing(did, otcInput.trim());
			stopOtcPolling();
			otcOffer = null;
			liveOtcSession = null;
			otcPairingUri = '';
			otcInput = '';
			await onLinkedOrApproved();
			onStatus('Device linked. Your history is syncing.');
		} catch (err) {
			onError(
				plainBackupMessage(
					err,
					'Linking did not finish. Make sure your other device is open and unlocked, then try again.'
				)
			);
		} finally {
			busy = false;
		}
	}

	async function handleScannedQrPayload(raw: string) {
		if (!did) {
			onError('Sign in to approve a device.');
			return;
		}
		onError(null);
		onStatus(null);
		const parsedPair = parsePairingUri(raw);
		if (parsedPair) {
			busy = true;
			try {
				await respondLiveLabyrinthOtcPairing(did, parsedPair.sessionIdHex, parsedPair.code);
				await onLinkedOrApproved();
				onStatus('Approved pairing link. Finish linking on your new device.');
			} catch (err) {
				onError(plainBackupMessage(err));
			} finally {
				busy = false;
			}
			return;
		}
		busy = true;
		try {
			scannedQrOffer = await qrRendezvousScanOffer(raw);
		} catch (err) {
			onError(plainBackupMessage(err));
		} finally {
			busy = false;
		}
	}

	async function handleQrApproved(result: QrRendezvousConfirmView) {
		scannedQrOffer = null;
		if (result.handoffSent) {
			onStatus('New device approved. Encrypted backup handoff sent.');
		} else {
			onStatus(
				'New device approved for Bluesky sign-in. Encrypted backup was not sent — restore backup on the new device after sign-in.'
			);
		}
		await onLinkedOrApproved();
	}

	function selectPendingSession(sessionIdHex: string) {
		otcResponderSessionId = sessionIdHex;
		otcResponderSessionIdError = null;
		const message = getPendingSessionSelectedMessage(sessionIdHex);
		announce(message);
		onStatus(message);
	}

	async function handleRespondLiveOtc(event: SubmitEvent) {
		event.preventDefault();
		if (!did) {
			onError('Sign in to approve another device.');
			return;
		}
		const validation = validateLiveOtcResponseInput(otcResponderSessionId, otcResponderCode);
		if (!validation.valid) {
			otcResponderSessionIdError = validation.errors.sessionId ?? null;
			otcResponderCodeError = validation.errors.code ?? null;
			if (validation.announcement) {
				announce(validation.announcement, 'assertive');
			}
			if (validation.firstInvalidField === 'sessionId') {
				otcResponderSessionIdEl?.focus();
			} else if (validation.firstInvalidField === 'code') {
				otcResponderCodeEl?.focus();
			}
			return;
		}
		otcResponderSessionIdError = null;
		otcResponderCodeError = null;
		busy = true;
		onError(null);
		try {
			await respondLiveLabyrinthOtcPairing(
				did,
				otcResponderSessionId.trim(),
				otcResponderCode.trim()
			);
			await onLinkedOrApproved();
			otcResponderSessionId = '';
			otcResponderCode = '';
			onStatus('Link code sent. Finish linking on the new device.');
		} catch (err) {
			onError(plainBackupMessage(err));
		} finally {
			busy = false;
		}
	}
</script>

<section class="settings-card" aria-labelledby="device-linking-heading">
	<div class="card-intro">
		<h2 id="device-linking-heading">Link or approve a device</h2>
		<p class="card-desc">
			Choose whether you are pairing this device with an existing one, or approving a new device.
		</p>
	</div>

	<div class="catmos-segmented role-switcher" role="radiogroup" aria-label="Device linking role">
		<label>
			<input
				type="radio"
				name="device-linking-role"
				value="link"
				checked={role === 'link'}
				onchange={() => {
					role = 'link';
				}}
			/>
			<span>Link this device</span>
		</label>
		<label>
			<input
				type="radio"
				name="device-linking-role"
				value="approve"
				checked={role === 'approve'}
				onchange={() => {
					role = 'approve';
				}}
			/>
			<span>Approve another device</span>
		</label>
	</div>

	{#if role === 'link'}
		<div class="role-body">
			<p class="card-desc">
				Generate a QR code and 6-digit code here, then scan or enter it on a device you already use.
			</p>
			<div class="button-row">
				<button
					type="button"
					class="catmos-btn-primary"
					disabled={!optedIn || busy}
					onclick={handleOfferOtc}
				>
					Show QR &amp; 6-digit code
				</button>
				{#if otcOffer}
					<span class="otc-badge tabular-nums" aria-live="polite">{otcOffer.formatted_code}</span>
					<button type="button" class="catmos-btn-ghost btn-compact" onclick={handleCancelOtc}>
						Cancel
					</button>
				{/if}
			</div>

			{#if otcPairingUri}
				<div class="qr-wrap">
					<QrCodeSvg value={otcPairingUri} size={184} label="Scan to pair this device" />
				</div>
				<CopyablePayloadBar
					value={otcPairingUri}
					label="Pairing link (no camera)"
					subjectLabel="Pairing link"
					testId="device-linking-pairing-uri"
				/>
			{/if}

			{#if liveOtcSession}
				<p class="hint">
					Session ID: <code class="mono-inline">{liveOtcSession.session_id_hex}</code>
				</p>
			{/if}

			<form class="inline-form form-divider" onsubmit={handleCompleteOtc} novalidate>
				<FormField
					id="otc-code-input"
					label="Finish linking on this device (6-digit code)"
					labelClass="inline-form-label"
					error={otcInputError}
				>
					{#snippet children(field)}
						<div class="input-row">
							<input
								bind:this={otcInputEl}
								id={field.id}
								type="text"
								inputmode="numeric"
								maxlength="7"
								placeholder="123-456"
								bind:value={otcInput}
								oninput={() => {
									otcInputError = null;
								}}
								aria-invalid={field.ariaInvalid}
								aria-describedby={field.describedBy}
								disabled={!optedIn || busy}
							/>
							<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
								Finish linking
							</button>
						</div>
					{/snippet}
				</FormField>
			</form>
		</div>
	{:else}
		<div class="role-body">
			{#if scannedQrOffer && did}
				<QrApprovalSheet
					{did}
					scanned={scannedQrOffer}
					{backupUnlocked}
					onApproved={handleQrApproved}
					onCancel={() => {
						scannedQrOffer = null;
					}}
				/>
			{:else}
				<div class="inline-form">
					<span class="field-heading">Scan a QR code from your new device</span>
					<QrScannerPanel
						disabled={!optedIn || busy}
						onPayload={handleScannedQrPayload}
						placeholder={'Paste QR payload ({"v":1,...}) or catbird-pair://v1?s=...&c=...'}
					/>
				</div>
			{/if}

			{#if pendingOtcSessions.length > 0}
				<div class="inline-form form-divider">
					<span class="field-heading">Waiting devices discovered</span>
					<ul class="pending-list" role="list">
						{#each pendingOtcSessions as pending (pending.session_id_hex)}
							{@const shortId = formatPendingSessionPrefix(pending.session_id_hex)}
							{@const isSelected = otcResponderSessionId.trim() === pending.session_id_hex}
							<li class="pending-row" class:pending-row--selected={isSelected}>
								<div class="pending-row-main">
									<div class="pending-details">
										<span class="pending-name">Pairing request</span>
										<code class="mono-inline">{shortId}…</code>
									</div>
									<button
										type="button"
										class="catmos-btn-secondary btn-compact"
										class:pending-select-btn--selected={isSelected}
										aria-label={getPendingSessionButtonLabel(pending.session_id_hex, isSelected)}
										aria-pressed={isSelected}
										onclick={() => selectPendingSession(pending.session_id_hex)}
									>
										{isSelected ? 'Selected' : 'Select'}
									</button>
								</div>
								{#if isSelected}
									<p class="pending-selected-note">Selected pairing request {shortId}.</p>
								{/if}
							</li>
						{/each}
					</ul>
				</div>
			{/if}

			<form class="inline-form form-divider" onsubmit={handleRespondLiveOtc} novalidate>
				<label for="otc-session-id-input">Approve with a session ID and 6-digit code</label>
				<div class="input-row">
					<input
						bind:this={otcResponderSessionIdEl}
						id="otc-session-id-input"
						type="text"
						autocomplete="off"
						spellcheck="false"
						placeholder="Session ID"
						bind:value={otcResponderSessionId}
						oninput={() => {
							otcResponderSessionIdError = null;
						}}
						aria-invalid={otcResponderSessionIdError ? 'true' : 'false'}
						aria-describedby={otcResponderSessionIdError ? 'otc-session-id-input-error' : undefined}
						disabled={!optedIn || busy}
					/>
					<label class="visually-hidden" for="otc-responder-code-input">
						6-digit approval code
					</label>
					<input
						bind:this={otcResponderCodeEl}
						id="otc-responder-code-input"
						type="text"
						inputmode="numeric"
						maxlength="7"
						placeholder="123-456"
						bind:value={otcResponderCode}
						oninput={() => {
							otcResponderCodeError = null;
						}}
						aria-invalid={otcResponderCodeError ? 'true' : 'false'}
						aria-describedby={otcResponderCodeError ? 'otc-responder-code-input-error' : undefined}
						disabled={!optedIn || busy}
					/>
					<button type="submit" class="catmos-btn-primary" disabled={!optedIn || busy}>
						Send code
					</button>
				</div>
				<FieldError id="otc-session-id-input-error" message={otcResponderSessionIdError} />
				<FieldError id="otc-responder-code-input-error" message={otcResponderCodeError} />
			</form>
		</div>
	{/if}
</section>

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

	.role-switcher {
		width: 100%;
		grid-auto-flow: column;
		grid-auto-columns: 1fr;
	}

	.role-switcher label {
		padding-inline: var(--space-2);
	}

	.role-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.button-row,
	.input-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.btn-compact {
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-sm);
	}

	.otc-badge {
		font-family: var(--font-mono);
		font-size: 1.125rem;
		font-weight: 700;
		letter-spacing: 0.08em;
		padding: 6px 14px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-primary);
	}

	.qr-wrap {
		display: flex;
		justify-content: flex-start;
	}

	.hint {
		font-size: var(--text-xs);
		color: var(--text-muted);
		line-height: 1.48;
		overflow-wrap: anywhere;
	}

	.mono-inline {
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		word-break: break-all;
	}

	.inline-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.form-divider {
		padding-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
	}

	.inline-form label,
	.inline-form :global(.inline-form-label),
	.field-heading {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.input-row input {
		flex: 1 1 10rem;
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

	.pending-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.pending-row {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-app);
		transition:
			border-color var(--dur-fast) var(--ease-out),
			background-color var(--dur-fast) var(--ease-out);
	}

	.pending-row--selected {
		border-color: var(--accent);
		background: color-mix(in oklab, var(--bg-selected) 55%, var(--bg-app));
	}

	.pending-row-main {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
	}

	.pending-select-btn--selected {
		border-color: var(--accent);
		background: var(--bg-selected);
		color: var(--text-link);
	}

	.pending-selected-note {
		margin: 0;
		font-size: var(--text-xs);
		color: var(--text-link);
		line-height: 1.4;
	}

	.pending-details {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-inline-size: 0;
	}

	.pending-name {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}
</style>
