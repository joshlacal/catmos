<script module lang="ts">
	export const MAX_VOICE_DURATION_MS = 120_000;

	export interface RecordedVoicePayload {
		data: Uint8Array;
		contentType: string;
		durationMs: number;
		waveform: number[];
	}
</script>

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { announce } from '#lib/utils/announcer.ts';
	import { useAutoFocus } from '#lib/utils/focus.ts';
	import { formatDuration } from '#lib/utils/time.ts';
	import {
		DEFAULT_VOICE_MIME,
		computeActiveRecordingMs,
		pickSupportedVoiceMimeType
	} from '#lib/voice-audio.ts';
	import Icon from './Icon.svelte';

	let {
		autoStart = true,
		maxDurationMs = MAX_VOICE_DURATION_MS,
		onRecorded,
		onCancel,
		onError
	}: {
		autoStart?: boolean;
		maxDurationMs?: number;
		onRecorded?: (payload: RecordedVoicePayload) => void | Promise<void>;
		onCancel?: () => void;
		onError?: (message: string) => void;
	} = $props();

	let isRecording = $state(false);
	let isPaused = $state(false);
	let durationMs = $state(0);
	let errorMessage = $state<string | null>(null);
	let liveBars = $state<number[]>([0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2]);
	let nearLimit = $derived(maxDurationMs > 0 && maxDurationMs - durationMs <= 15_000);

	let mediaRecorder: MediaRecorder | null = null;
	let activeStream: MediaStream | null = null;
	let audioContext: AudioContext | null = null;
	let analyser: AnalyserNode | null = null;
	let chunks: Blob[] = [];
	let sampledLevels: number[] = [];
	let accumulatedDurationMs = 0;
	let segmentStartTime = 0;
	let timer: ReturnType<typeof setInterval> | null = null;
	let selectedMimeType = '';
	let cancelled = false;
	let stopping = false;
	let reachedMaxDuration = false;

	function pickSupportedMimeType(): string | undefined {
		return pickSupportedVoiceMimeType();
	}

	function stopMeterTimer() {
		if (timer !== null) {
			clearInterval(timer);
			timer = null;
		}
	}

	function startMeterTimer() {
		stopMeterTimer();
		timer = setInterval(() => {
			const elapsed = computeActiveRecordingMs(
				accumulatedDurationMs,
				segmentStartTime,
				Date.now(),
				false
			);
			if (maxDurationMs > 0 && elapsed >= maxDurationMs) {
				durationMs = maxDurationMs;
				accumulatedDurationMs = maxDurationMs;
				segmentStartTime = 0;
				reachedMaxDuration = true;
				announce('Maximum voice message duration reached. Ready to review.');
				stopRecording();
				return;
			}
			durationMs = elapsed;
			const level = sampleCurrentLevel();
			sampledLevels.push(level);
			liveBars = [...liveBars.slice(1), level];
		}, 100);
	}

	function releaseMediaResources() {
		isRecording = false;
		isPaused = false;
		accumulatedDurationMs = 0;
		segmentStartTime = 0;
		stopMeterTimer();
		if (activeStream) {
			for (const track of activeStream.getTracks()) {
				track.stop();
			}
			activeStream = null;
		}
		analyser = null;
		if (audioContext) {
			audioContext.close().catch(() => {});
			audioContext = null;
		}
	}

	function sampleCurrentLevel(): number {
		if (!analyser) return 0.35;
		const data = new Uint8Array(analyser.fftSize);
		analyser.getByteTimeDomainData(data);
		let sumSq = 0;
		for (let i = 0; i < data.length; i += 1) {
			const centered = (data[i] - 128) / 128;
			sumSq += centered * centered;
		}
		const rms = Math.sqrt(sumSq / data.length);
		return Math.min(1, Math.max(0.14, rms * 3.2));
	}

	function buildWaveform(samples: number[], targetLength = 28): number[] {
		if (samples.length === 0) {
			return Array.from({ length: targetLength }, (_, i) =>
				Number((0.25 + ((i * 7) % 10) * 0.055).toFixed(2))
			);
		}
		const result: number[] = [];
		for (let i = 0; i < targetLength; i += 1) {
			const startIdx = Math.floor((i * samples.length) / targetLength);
			const endIdx = Math.max(startIdx + 1, Math.floor(((i + 1) * samples.length) / targetLength));
			let sum = 0;
			let count = 0;
			for (let j = startIdx; j < endIdx && j < samples.length; j += 1) {
				sum += samples[j];
				count += 1;
			}
			const avg = count > 0 ? sum / count : 0.3;
			result.push(Number(Math.min(1, Math.max(0.14, avg)).toFixed(2)));
		}
		return result;
	}

	function describeMediaError(err: unknown): string {
		if (err instanceof DOMException) {
			if (err.name === 'NotAllowedError' || err.name === 'PermissionDeniedError') {
				return 'Microphone access was denied. Allow microphone permissions to record voice messages.';
			}
			if (err.name === 'NotFoundError' || err.name === 'DevicesNotFoundError') {
				return 'No microphone was found on this device.';
			}
			if (err.name === 'NotReadableError') {
				return 'Your microphone is currently in use by another application.';
			}
		}
		return 'Could not start voice recording.';
	}

	export async function startRecording(): Promise<void> {
		if (isRecording) return;
		errorMessage = null;
		cancelled = false;
		stopping = false;
		reachedMaxDuration = false;

		if (
			typeof navigator === 'undefined' ||
			!navigator.mediaDevices?.getUserMedia ||
			typeof MediaRecorder === 'undefined'
		) {
			const msg = 'Voice recording is not supported in this browser.';
			errorMessage = msg;
			onError?.(msg);
			return;
		}

		try {
			const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
			if (cancelled) {
				for (const track of stream.getTracks()) {
					track.stop();
				}
				return;
			}
			activeStream = stream;

			try {
				const AudioCtx =
					globalThis.AudioContext ??
					(globalThis as unknown as { webkitAudioContext?: typeof AudioContext })
						.webkitAudioContext;
				if (AudioCtx) {
					audioContext = new AudioCtx();
					const source = audioContext.createMediaStreamSource(stream);
					analyser = audioContext.createAnalyser();
					analyser.fftSize = 256;
					source.connect(analyser);
				}
			} catch {
				// Optional level meter; continue cleanly if AudioContext is unavailable
			}

			const mimeType = pickSupportedMimeType();
			selectedMimeType = mimeType ?? DEFAULT_VOICE_MIME;
			mediaRecorder = mimeType
				? new MediaRecorder(stream, { mimeType })
				: new MediaRecorder(stream);
			if (mediaRecorder.mimeType) {
				selectedMimeType = mediaRecorder.mimeType;
			}
			chunks = [];
			sampledLevels = [];

			mediaRecorder.ondataavailable = (event: BlobEvent) => {
				if (event.data.size > 0) {
					chunks.push(event.data);
				}
			};

			mediaRecorder.onstop = async () => {
				const activeElapsed = computeActiveRecordingMs(
					accumulatedDurationMs,
					segmentStartTime,
					Date.now(),
					isPaused
				);
				const rawDuration = Math.max(100, durationMs, activeElapsed);
				const finalDuration =
					maxDurationMs > 0 ? Math.min(maxDurationMs, rawDuration) : rawDuration;
				const resolvedType = selectedMimeType || mediaRecorder?.mimeType || DEFAULT_VOICE_MIME;
				const blob = new Blob(chunks, { type: resolvedType });
				const waveform = buildWaveform(sampledLevels);
				mediaRecorder = null;
				releaseMediaResources();
				if (cancelled) return;
				const data = new Uint8Array(await blob.arrayBuffer());
				if (!cancelled) {
					await onRecorded?.({
						data,
						contentType: resolvedType,
						durationMs: finalDuration,
						waveform
					});
				}
			};

			mediaRecorder.start();
			accumulatedDurationMs = 0;
			segmentStartTime = Date.now();
			durationMs = 0;
			isPaused = false;
			isRecording = true;
			announce('Voice recording started');

			startMeterTimer();
		} catch (err) {
			releaseMediaResources();
			// A permission prompt can outlive this recorder and its room.
			if (cancelled) return;
			const msg = describeMediaError(err);
			errorMessage = msg;
			onError?.(msg);
		}
	}

	export function pauseRecording(): void {
		if (!isRecording || isPaused || !mediaRecorder || mediaRecorder.state !== 'recording') return;
		if (typeof mediaRecorder.pause !== 'function') return;
		accumulatedDurationMs = computeActiveRecordingMs(
			accumulatedDurationMs,
			segmentStartTime,
			Date.now(),
			false
		);
		durationMs = accumulatedDurationMs;
		segmentStartTime = 0;
		stopMeterTimer();
		mediaRecorder.pause();
		isPaused = true;
		announce('Voice recording paused');
	}

	export function resumeRecording(): void {
		if (!isRecording || !isPaused || !mediaRecorder || mediaRecorder.state !== 'paused') return;
		if (typeof mediaRecorder.resume !== 'function') return;
		mediaRecorder.resume();
		segmentStartTime = Date.now();
		isPaused = false;
		announce('Voice recording resumed');
		startMeterTimer();
	}

	export function stopRecording(): void {
		if (stopping) return;
		stopping = true;
		if (!reachedMaxDuration && isRecording) {
			announce('Voice recording stopped');
		}
		accumulatedDurationMs = computeActiveRecordingMs(
			accumulatedDurationMs,
			segmentStartTime,
			Date.now(),
			isPaused
		);
		durationMs =
			maxDurationMs > 0 ? Math.min(maxDurationMs, accumulatedDurationMs) : accumulatedDurationMs;
		segmentStartTime = 0;
		stopMeterTimer();
		if (
			mediaRecorder &&
			(mediaRecorder.state === 'recording' || mediaRecorder.state === 'paused')
		) {
			mediaRecorder.stop();
		} else {
			releaseMediaResources();
		}
	}

	export function cancelRecording(silent = false): void {
		cancelled = true;
		if (mediaRecorder) {
			mediaRecorder.ondataavailable = null;
			mediaRecorder.onstop = null;
			if (mediaRecorder.state === 'recording' || mediaRecorder.state === 'paused') {
				try {
					mediaRecorder.stop();
				} catch {
					// Recorder may already be inactive
				}
			}
			mediaRecorder = null;
		}
		chunks = [];
		sampledLevels = [];
		releaseMediaResources();
		if (!silent) {
			announce('Voice recording cancelled');
			onCancel?.();
		}
	}

	onMount(() => {
		if (autoStart) {
			void startRecording();
		}
	});

	onDestroy(() => {
		cancelRecording(true);
	});
</script>

<div class="voice-recorder" role="region" aria-label="Voice message recorder">
	{#if errorMessage}
		<p class="recorder-error" role="alert">{errorMessage}</p>
		<button
			type="button"
			class="recorder-btn cancel-btn"
			use:useAutoFocus
			onclick={() => cancelRecording(false)}
			aria-label="Close voice recorder"
		>
			<Icon name="x" size={16} />
		</button>
	{:else}
		<button
			type="button"
			class="recorder-btn cancel-btn"
			use:useAutoFocus
			onclick={() => cancelRecording(false)}
			aria-label="Cancel recording"
			title="Cancel recording"
		>
			<Icon name="x" size={16} />
		</button>

		<div class="recording-status">
			<span class="recording-dot" class:paused={isPaused} aria-hidden="true"></span>
			<span class="recording-label">{isPaused ? 'Paused' : 'Recording'}</span>
			<span class="duration tabular-nums" class:near-limit={nearLimit}>
				{formatDuration(durationMs)}
				{#if maxDurationMs > 0}
					<span class="duration-cap">/ {formatDuration(maxDurationMs)}</span>
				{/if}
			</span>
			<div class="live-meter" aria-hidden="true">
				{#each liveBars as level, i (i)}
					<span class="meter-bar" style={`height: ${Math.round(level * 100)}%;`}></span>
				{/each}
			</div>
		</div>

		<button
			type="button"
			class="recorder-btn pause-btn"
			onclick={isPaused ? resumeRecording : pauseRecording}
			disabled={!isRecording}
			aria-label={isPaused ? 'Resume recording' : 'Pause recording'}
			title={isPaused ? 'Resume recording' : 'Pause recording'}
		>
			<Icon name={isPaused ? 'play' : 'pause'} size={14} />
		</button>

		<button
			type="button"
			class="recorder-btn stop-btn"
			onclick={stopRecording}
			disabled={!isRecording || durationMs < 250}
			aria-label="Stop recording to review"
			title="Stop recording to review"
		>
			<Icon name="square" size={14} />
		</button>
	{/if}
</div>

<style>
	.voice-recorder {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: 5px;
		padding-inline: 6px;
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 40%, transparent);
		border-radius: 1.5rem;
		min-block-size: 3rem;
	}

	.recording-status {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		flex: 1;
		min-inline-size: 0;
	}

	.recording-dot {
		inline-size: 0.625rem;
		block-size: 0.625rem;
		border-radius: var(--radius-full);
		background: var(--danger);
		flex-shrink: 0;
	}

	@media (prefers-reduced-motion: no-preference) {
		.recording-dot:not(.paused) {
			animation: rec-pulse 0.9s ease-in-out infinite alternate;
		}
	}

	.recording-dot.paused {
		background: var(--text-secondary);
		opacity: 0.85;
	}

	@keyframes rec-pulse {
		from {
			transform: scale(1);
			opacity: 1;
		}
		to {
			transform: scale(1.25);
			opacity: 0.65;
		}
	}

	.recording-label {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--danger-text);
	}

	.duration {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
		flex-shrink: 0;
		display: inline-flex;
		align-items: baseline;
		gap: 0.25rem;
	}

	.duration.near-limit {
		color: var(--danger-text);
	}

	.duration-cap {
		font-size: var(--text-xs);
		font-weight: 500;
		color: var(--text-secondary);
	}

	.live-meter {
		display: flex;
		align-items: center;
		gap: 3px;
		block-size: 1.25rem;
		margin-inline-start: auto;
	}

	.meter-bar {
		inline-size: 3px;
		min-block-size: 4px;
		border-radius: var(--radius-full);
		background: var(--danger-text);
		transition: height var(--dur-fast) var(--ease-out);
	}

	.recorder-error {
		flex: 1;
		font-size: var(--text-sm);
		color: var(--danger-text);
		line-height: 1.4;
	}

	.recorder-btn {
		min-inline-size: max(2.25rem, var(--touch-min));
		min-block-size: max(2.25rem, var(--touch-min));
		border-radius: var(--radius-full);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.cancel-btn {
		background: var(--bg-surface);
		border: 1px solid var(--border-strong);
		color: var(--text-primary);
	}

	.cancel-btn:hover {
		background: var(--bg-active);
	}

	.pause-btn {
		background: var(--bg-surface);
		border: 1px solid var(--border-strong);
		color: var(--text-primary);
	}

	.pause-btn:hover:not(:disabled) {
		background: var(--bg-active);
	}

	.pause-btn:disabled {
		opacity: 0.55;
		cursor: not-allowed;
	}

	.stop-btn {
		background: var(--danger);
		color: var(--text-on-accent);
	}

	.stop-btn:hover:not(:disabled) {
		filter: brightness(0.92);
	}

	.stop-btn:disabled {
		opacity: 0.55;
		cursor: not-allowed;
	}
</style>
