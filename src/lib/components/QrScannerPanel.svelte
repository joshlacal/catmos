<script lang="ts">
	/**
	 * Unified QR scanner & paste input (`P2`).
	 *
	 * Uses the browser's `BarcodeDetector` + camera stream when available, and always offers
	 * a direct paste box accepting either P2 QR rendezvous JSON (`{"v":1,"r":"...","k":"..."}`)
	 * or a 6-digit pairing URI (`catbird-pair://v1?s=...&c=...`).
	 */
	import { onDestroy } from 'svelte';
	import { announce } from '#lib/utils/announcer.ts';
	import Icon from './Icon.svelte';

	let {
		disabled = false,
		onPayload,
		placeholder = 'Paste QR code payload or catbird-pair:// link…'
	}: {
		disabled?: boolean;
		onPayload: (raw: string) => void | Promise<void>;
		placeholder?: string;
	} = $props();

	interface BarcodeDetectorLike {
		detect(source: ImageBitmapSource): Promise<Array<{ rawValue?: string }>>;
	}
	type BarcodeDetectorCtor = new (options?: { formats?: string[] }) => BarcodeDetectorLike;

	let manualInput = $state('');
	let cameraActive = $state(false);
	let cameraError = $state<string | null>(null);
	let videoEl = $state<HTMLVideoElement | null>(null);

	let mediaStream: MediaStream | null = null;
	let scanTimer: ReturnType<typeof setInterval> | null = null;

	const cameraSupported = $derived.by(() => {
		if (typeof window === 'undefined' || typeof navigator === 'undefined') return false;
		const hasDetector =
			typeof (window as unknown as { BarcodeDetector?: unknown }).BarcodeDetector === 'function';
		return hasDetector && Boolean(navigator.mediaDevices?.getUserMedia);
	});

	function stopCamera(announceStop = false) {
		const wasActive = cameraActive;
		if (scanTimer !== null) {
			clearInterval(scanTimer);
			scanTimer = null;
		}
		if (mediaStream) {
			for (const track of mediaStream.getTracks()) {
				track.stop();
			}
			mediaStream = null;
		}
		if (videoEl) {
			videoEl.srcObject = null;
		}
		cameraActive = false;
		if (announceStop && wasActive) {
			announce('Camera stopped.');
		}
	}

	async function startCamera() {
		cameraError = null;
		if (!cameraSupported) {
			cameraError =
				'Camera QR scanning is not available in this browser. Paste the QR payload below instead.';
			return;
		}
		try {
			const Ctor = (window as unknown as { BarcodeDetector: BarcodeDetectorCtor }).BarcodeDetector;
			const detector = new Ctor({ formats: ['qr_code'] });
			mediaStream = await navigator.mediaDevices.getUserMedia({
				video: { facingMode: 'environment' }
			});
			cameraActive = true;
			announce('Camera started. Point your camera at a QR code.');
			await new Promise((r) => setTimeout(r, 0));
			if (videoEl) {
				videoEl.srcObject = mediaStream;
				await videoEl.play().catch(() => {});
			}
			scanTimer = setInterval(async () => {
				if (!videoEl || videoEl.readyState < 2) return;
				try {
					const codes = await detector.detect(videoEl);
					const raw = codes.find((c) => c.rawValue?.trim())?.rawValue?.trim();
					if (raw) {
						stopCamera(false);
						announce('QR code detected.');
						await onPayload(raw);
					}
				} catch {
					// Ignore single-frame detection errors
				}
			}, 350);
		} catch (err) {
			stopCamera(false);
			cameraError =
				err instanceof Error
					? `Could not open camera: ${err.message}`
					: 'Could not open camera. Paste the QR payload below instead.';
		}
	}

	async function handleManualSubmit(event: SubmitEvent) {
		event.preventDefault();
		const trimmed = manualInput.trim();
		if (!trimmed || disabled) return;
		await onPayload(trimmed);
		manualInput = '';
	}

	onDestroy(() => {
		stopCamera(false);
	});
</script>

<div class="qr-scanner" data-testid="qr-scanner-panel">
	{#if cameraActive}
		<div class="camera-box">
			<video
				bind:this={videoEl}
				class="camera-video"
				aria-label="Live camera preview for scanning QR codes"
				playsinline
				muted
			></video>
			<button type="button" class="catmos-btn-secondary" onclick={() => stopCamera(true)}>
				Stop camera
			</button>
		</div>
	{:else if cameraSupported}
		<button type="button" class="catmos-btn-secondary scan-btn" {disabled} onclick={startCamera}>
			<Icon name="qr-code" size={16} />
			<span>Scan QR with camera</span>
		</button>
	{/if}

	{#if cameraError}
		<p class="scanner-error" role="alert">{cameraError}</p>
	{/if}

	<form class="scanner-form" onsubmit={handleManualSubmit}>
		<label class="visually-hidden" for="qr-manual-payload">QR payload or pairing link</label>
		<input
			id="qr-manual-payload"
			type="text"
			autocomplete="off"
			spellcheck="false"
			{placeholder}
			bind:value={manualInput}
			{disabled}
		/>
		<button type="submit" class="catmos-btn-primary" disabled={disabled || !manualInput.trim()}>
			Continue
		</button>
	</form>
</div>

<style>
	.qr-scanner {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.scan-btn {
		inline-size: fit-content;
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
	}

	.camera-box {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-2);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-app);
	}

	.camera-video {
		inline-size: 100%;
		max-inline-size: 20rem;
		border-radius: var(--radius-sm);
		background: #000000;
	}

	.scanner-form {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.scanner-form input {
		flex: 1 1 14rem;
		min-block-size: 2.35rem;
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border-input);
		border-radius: var(--radius-md);
		background: var(--bg-input);
		color: var(--text-primary);
		font-size: var(--text-sm);
	}

	.scanner-error {
		font-size: var(--text-xs);
		color: var(--danger-text);
	}
</style>
