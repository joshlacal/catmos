<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { AudioAttachment } from '#lib/wasm.ts';
	import { fetchAndDecryptBlob, getAudioAttachment, withAttachmentFetchSlot } from '#lib/wasm.ts';
	import { mediaCache } from '#lib/media-cache.ts';
	import {
		decodeBase64Bytes,
		isSafeAttachmentBlobId,
		MAX_IMAGE_ATTACHMENT_BYTES,
		MAX_WAVEFORM_READ_SAMPLES,
		normalizeWaveform,
		sanitizeAudioMime
	} from '#lib/message-embed.ts';
	import { formatDuration } from '#lib/utils/time.ts';
	import {
		buildVoiceDownloadFilename,
		nextVoicePlaybackRate,
		shouldUseOpusFallback,
		type VoicePlaybackRate
	} from '#lib/voice-audio.ts';
	import Icon from './Icon.svelte';

	let {
		audio,
		isOwnMessage = false
	}: {
		audio: AudioAttachment;
		isOwnMessage?: boolean;
	} = $props();

	let isPlaying = $state(false);
	let isLoading = $state(false);
	let isDownloading = $state(false);
	let progress = $state(0);
	let currentTimeMs = $state(0);
	let measuredDurationMs = $state<number | null>(null);
	let playbackRate = $state<VoicePlaybackRate>(1);
	let playbackError = $state<string | null>(null);

	let audioElement: HTMLAudioElement | null = null;
	let decryptedBytes: Uint8Array | null = null;
	let usedFallback = false;
	let fallbackInFlight = false;
	let activeGeneration = 0;
	let destroyed = false;
	const activeAbortControllers = new Set<AbortController>();

	interface AttachmentSnapshot {
		gen: number;
		audio: AudioAttachment;
		blobId: string;
		sha256: string;
		mime: string;
		declaredSize: number;
		directUrl: string | null;
		inlineLocalBytes: Uint8Array | null;
		keyBytes: Uint8Array;
		ivBytes: Uint8Array;
	}

	const DEFAULT_WAVEFORM = [
		0.24, 0.42, 0.65, 0.52, 0.85, 0.72, 0.4, 0.58, 0.9, 0.62, 0.48, 0.76, 0.54, 0.36, 0.68, 0.82,
		0.46, 0.34, 0.6, 0.74, 0.5, 0.38, 0.28, 0.22
	];

	let bars = $derived.by(() => {
		const bounded = normalizeWaveform(audio.waveform, MAX_WAVEFORM_READ_SAMPLES);
		return bounded.length > 0 ? bounded : DEFAULT_WAVEFORM;
	});
	let totalDurationMs = $derived(measuredDurationMs ?? audio.durationMs);

	let directUrl = $derived.by(() => {
		if (typeof audio.localUrl === 'string' && audio.localUrl.length > 0) {
			return audio.localUrl;
		}
		return null;
	});

	let inlineLocalBytes = $derived.by(() => {
		const record = audio as unknown as Record<string, unknown>;
		if (record.localBytes instanceof Uint8Array && record.localBytes.byteLength > 0) {
			return record.localBytes;
		}
		return null;
	});

	function bytesSignature(raw: Uint8Array | number[] | undefined, b64?: string): string {
		if (b64) return `b64:${b64}`;
		if (raw instanceof Uint8Array && raw.byteLength > 0) {
			return `u8:${raw.byteLength}:${raw.join(',')}`;
		}
		if (Array.isArray(raw) && raw.length > 0) {
			return `arr:${raw.length}:${raw.join(',')}`;
		}
		return '';
	}

	let attachmentIdentity = $derived(
		[
			audio.blobId ?? '',
			audio.sha256 ?? '',
			audio.contentType ?? '',
			directUrl ?? '',
			bytesSignature(audio.key, audio.keyB64),
			bytesSignature(audio.iv, audio.ivB64)
		].join('\0')
	);

	let canPlay = $derived(Boolean(directUrl || isSafeAttachmentBlobId(audio.blobId)));

	function isCurrentGeneration(gen: number): boolean {
		return !destroyed && gen === activeGeneration;
	}

	function disposeAudioElement(el: HTMLAudioElement) {
		try {
			el.pause();
		} catch {
			// Ignore pause errors on partially initialized or synthetic audio elements
		}
		el.ontimeupdate = null;
		el.onloadedmetadata = null;
		el.onended = null;
		el.onerror = null;
		el.src = '';
	}

	function teardownAudio() {
		activeGeneration += 1;
		for (const controller of activeAbortControllers) {
			controller.abort();
		}
		activeAbortControllers.clear();
		if (audioElement) {
			disposeAudioElement(audioElement);
			audioElement = null;
		}
		decryptedBytes = null;
		usedFallback = false;
		fallbackInFlight = false;
		isPlaying = false;
		isLoading = false;
		isDownloading = false;
	}

	$effect(() => {
		void attachmentIdentity;
		void inlineLocalBytes;
		teardownAudio();
		progress = 0;
		currentTimeMs = 0;
		measuredDurationMs = null;
		playbackRate = 1;
		playbackError = null;

		return () => {
			teardownAudio();
		};
	});

	function resolveBytes(raw: Uint8Array | number[] | undefined, b64?: string): Uint8Array {
		if (raw instanceof Uint8Array && raw.byteLength > 0) return raw;
		if (Array.isArray(raw) && raw.length > 0) return new Uint8Array(raw);
		return b64 ? decodeBase64Bytes(b64) : new Uint8Array();
	}

	function resolvedMime(): string {
		return sanitizeAudioMime(audio.contentType);
	}

	function snapshotAttachment(gen: number): AttachmentSnapshot {
		const mime = resolvedMime();
		return {
			gen,
			audio: { ...audio, contentType: mime },
			blobId: audio.blobId,
			sha256: audio.sha256,
			mime,
			declaredSize: Number(audio.size ?? 0),
			directUrl,
			inlineLocalBytes,
			keyBytes: resolveBytes(audio.key, audio.keyB64),
			ivBytes: resolveBytes(audio.iv, audio.ivB64)
		};
	}

	async function loadCachedAudioUrl(snapshot: AttachmentSnapshot): Promise<string | null> {
		if (!isCurrentGeneration(snapshot.gen)) return null;
		if (snapshot.directUrl) {
			return snapshot.directUrl;
		}
		if (snapshot.inlineLocalBytes && snapshot.inlineLocalBytes.byteLength > 0) {
			const localKey = `inline-audio:${snapshot.gen}:${snapshot.mime}:${snapshot.inlineLocalBytes.byteLength}`;
			return mediaCache.seedBytes(
				{ blobId: localKey, sha256: snapshot.sha256 },
				snapshot.inlineLocalBytes,
				snapshot.mime
			);
		}
		if (!isSafeAttachmentBlobId(snapshot.blobId)) {
			throw new Error('Invalid audio attachment locator');
		}
		const controller = new AbortController();
		activeAbortControllers.add(controller);
		try {
			const url = await getAudioAttachment(snapshot.audio, controller.signal);
			if (controller.signal.aborted || !isCurrentGeneration(snapshot.gen)) {
				return null;
			}
			return url;
		} finally {
			activeAbortControllers.delete(controller);
		}
	}

	async function loadAudioBytes(snapshot: AttachmentSnapshot): Promise<Uint8Array | null> {
		if (!isCurrentGeneration(snapshot.gen)) return null;
		if (decryptedBytes) return decryptedBytes;
		if (snapshot.inlineLocalBytes && snapshot.inlineLocalBytes.byteLength > 0) {
			decryptedBytes = snapshot.inlineLocalBytes;
			return snapshot.inlineLocalBytes;
		}
		if (snapshot.directUrl && snapshot.directUrl.startsWith('data:')) {
			const commaIdx = snapshot.directUrl.indexOf(',');
			if (commaIdx !== -1) {
				const meta = snapshot.directUrl.slice(0, commaIdx);
				const payload = snapshot.directUrl.slice(commaIdx + 1);
				const bytes = meta.includes(';base64')
					? decodeBase64Bytes(payload)
					: new TextEncoder().encode(decodeURIComponent(payload));
				if (!isCurrentGeneration(snapshot.gen)) return null;
				decryptedBytes = bytes;
				return bytes;
			}
		}
		if (snapshot.directUrl) {
			throw new Error('Local audio bytes are unavailable for fallback decoding');
		}
		if (!isSafeAttachmentBlobId(snapshot.blobId)) {
			throw new Error('Invalid audio attachment locator');
		}
		if (
			Number.isFinite(snapshot.declaredSize) &&
			snapshot.declaredSize > MAX_IMAGE_ATTACHMENT_BYTES + 64
		) {
			throw new Error(
				`Audio attachment exceeds maximum allowed size (${snapshot.declaredSize} > ${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
			);
		}
		const controller = new AbortController();
		activeAbortControllers.add(controller);
		try {
			const bytes = await withAttachmentFetchSlot(async () => {
				return fetchAndDecryptBlob(
					snapshot.blobId,
					snapshot.keyBytes,
					snapshot.ivBytes,
					snapshot.sha256,
					Number.isFinite(snapshot.declaredSize) && snapshot.declaredSize > 0
						? snapshot.declaredSize
						: undefined
				);
			}, controller.signal);
			if (controller.signal.aborted || !isCurrentGeneration(snapshot.gen)) {
				return null;
			}
			decryptedBytes = bytes;
			return bytes;
		} finally {
			activeAbortControllers.delete(controller);
		}
	}

	function bindAudioElement(srcUrl: string, gen: number): HTMLAudioElement | null {
		if (!isCurrentGeneration(gen)) return null;
		const el = new Audio(srcUrl);
		el.preload = 'metadata';
		el.playbackRate = playbackRate;

		el.onloadedmetadata = () => {
			if (!isCurrentGeneration(gen) || audioElement !== el) return;
			if (Number.isFinite(el.duration) && el.duration > 0) {
				measuredDurationMs = Math.round(el.duration * 1000);
				if (progress > 0 && progress < 1) {
					el.currentTime = el.duration * progress;
				}
			}
		};

		el.ontimeupdate = () => {
			if (!isCurrentGeneration(gen) || audioElement !== el) return;
			if (Number.isFinite(el.duration) && el.duration > 0) {
				progress = Math.min(1, Math.max(0, el.currentTime / el.duration));
				currentTimeMs = Math.round(el.currentTime * 1000);
			}
		};

		el.onended = () => {
			if (!isCurrentGeneration(gen) || audioElement !== el) return;
			isPlaying = false;
			progress = 0;
			currentTimeMs = 0;
		};

		el.onerror = () => {
			if (!isCurrentGeneration(gen) || audioElement !== el) return;
			if (!usedFallback && !fallbackInFlight) {
				void activateFallbackAudio(snapshotAttachment(gen), true);
				return;
			}
			isPlaying = false;
			playbackError = 'Could not play voice message.';
		};

		audioElement = el;
		return el;
	}

	async function buildFallbackAudioElement(
		snapshot: AttachmentSnapshot
	): Promise<HTMLAudioElement | null> {
		if (!isCurrentGeneration(snapshot.gen)) return null;
		usedFallback = true;

		const fallbackCacheKey = snapshot.blobId
			? { blobId: `opus-fallback:${snapshot.blobId}`, sha256: snapshot.sha256 }
			: null;
		const cachedFallbackUrl = fallbackCacheKey ? mediaCache.get(fallbackCacheKey) : undefined;
		if (cachedFallbackUrl) {
			if (audioElement) {
				disposeAudioElement(audioElement);
				audioElement = null;
			}
			return bindAudioElement(cachedFallbackUrl, snapshot.gen);
		}

		const rawBytes = await loadAudioBytes(snapshot);
		if (!rawBytes || !isCurrentGeneration(snapshot.gen)) {
			return null;
		}
		const { decodeOpusToWav } = await import('#lib/voice-opus-fallback.ts');
		if (!isCurrentGeneration(snapshot.gen)) {
			return null;
		}
		const decoded = await decodeOpusToWav(rawBytes, snapshot.mime);
		if (!isCurrentGeneration(snapshot.gen)) {
			return null;
		}

		if (audioElement) {
			disposeAudioElement(audioElement);
			audioElement = null;
		}
		const seedKey = fallbackCacheKey ?? {
			blobId: `opus-fallback:local:${snapshot.directUrl ?? snapshot.gen}`,
			sha256: snapshot.sha256
		};
		const fallbackUrl = mediaCache.seedBytes(seedKey, decoded.wavBytes, 'audio/wav');
		return bindAudioElement(fallbackUrl, snapshot.gen);
	}

	async function activateFallbackAudio(
		snapshot: AttachmentSnapshot,
		autoPlay: boolean
	): Promise<HTMLAudioElement | null> {
		if (!isCurrentGeneration(snapshot.gen) || fallbackInFlight) return null;
		fallbackInFlight = true;
		isLoading = true;
		playbackError = null;
		try {
			const el = await buildFallbackAudioElement(snapshot);
			if (!el || !isCurrentGeneration(snapshot.gen)) {
				if (el) disposeAudioElement(el);
				return null;
			}
			el.playbackRate = playbackRate;
			if (progress > 0 && progress < 1 && Number.isFinite(el.duration) && el.duration > 0) {
				el.currentTime = el.duration * progress;
			}
			if (autoPlay) {
				await el.play();
				if (!isCurrentGeneration(snapshot.gen) || audioElement !== el) {
					disposeAudioElement(el);
					return null;
				}
				isPlaying = true;
			}
			return el;
		} catch (err) {
			if (!isCurrentGeneration(snapshot.gen)) {
				return null;
			}
			console.error('[catmos] Voice WASM fallback playback failed:', err);
			playbackError = 'Could not play voice message.';
			isPlaying = false;
			return null;
		} finally {
			if (isCurrentGeneration(snapshot.gen)) {
				fallbackInFlight = false;
				isLoading = false;
			}
		}
	}

	async function ensureAudioElement(
		snapshot: AttachmentSnapshot
	): Promise<HTMLAudioElement | null> {
		if (!isCurrentGeneration(snapshot.gen)) return null;
		if (audioElement) return audioElement;

		const probe = typeof Audio !== 'undefined' ? new Audio() : null;
		if (shouldUseOpusFallback(probe, snapshot.mime)) {
			return buildFallbackAudioElement(snapshot);
		}

		const srcUrl = await loadCachedAudioUrl(snapshot);
		if (!srcUrl || !isCurrentGeneration(snapshot.gen)) {
			return null;
		}

		return bindAudioElement(srcUrl, snapshot.gen);
	}

	async function togglePlayback() {
		if (!canPlay || isLoading) return;
		const gen = activeGeneration;
		const snapshot = snapshotAttachment(gen);
		playbackError = null;

		if (isPlaying && audioElement) {
			audioElement.pause();
			isPlaying = false;
			return;
		}

		isLoading = true;
		try {
			const el = await ensureAudioElement(snapshot);
			if (!el || !isCurrentGeneration(gen)) {
				if (el) disposeAudioElement(el);
				return;
			}
			el.playbackRate = playbackRate;
			if (progress > 0 && progress < 1 && Number.isFinite(el.duration) && el.duration > 0) {
				el.currentTime = el.duration * progress;
			}
			await el.play();
			if (!isCurrentGeneration(gen) || audioElement !== el) {
				disposeAudioElement(el);
				return;
			}
			isPlaying = true;
		} catch (err) {
			if (!isCurrentGeneration(gen)) {
				return;
			}
			if (!usedFallback && !fallbackInFlight) {
				const fallbackEl = await activateFallbackAudio(snapshot, true);
				if (fallbackEl) {
					return;
				}
			} else {
				console.error('[catmos] Voice playback failed:', err);
				playbackError = 'Could not play voice message.';
				isPlaying = false;
			}
		} finally {
			if (isCurrentGeneration(gen)) {
				isLoading = false;
			}
		}
	}

	function cyclePlaybackRate() {
		playbackRate = nextVoicePlaybackRate(playbackRate);
		if (audioElement) {
			audioElement.playbackRate = playbackRate;
		}
	}

	async function downloadVoice() {
		if (!canPlay || isDownloading) return;
		const gen = activeGeneration;
		const snapshot = snapshotAttachment(gen);
		playbackError = null;
		isDownloading = true;
		try {
			const downloadUrl = await loadCachedAudioUrl(snapshot);
			if (!downloadUrl || !isCurrentGeneration(gen)) {
				return;
			}
			const link = document.createElement('a');
			link.href = downloadUrl;
			link.download = buildVoiceDownloadFilename(snapshot.mime, snapshot.blobId);
			link.rel = 'noopener';
			link.style.display = 'none';
			document.body.appendChild(link);
			link.click();
			link.remove();
		} catch (err) {
			if (!isCurrentGeneration(gen)) {
				return;
			}
			console.error('[catmos] Voice download failed:', err);
			playbackError = 'Could not download voice message.';
		} finally {
			if (isCurrentGeneration(gen)) {
				isDownloading = false;
			}
		}
	}

	function handleSeek(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const ratio = Math.min(1, Math.max(0, Number(input.value) / 100));
		progress = ratio;
		currentTimeMs = Math.round(totalDurationMs * ratio);
		if (audioElement && Number.isFinite(audioElement.duration) && audioElement.duration > 0) {
			audioElement.currentTime = audioElement.duration * ratio;
		}
	}

	onDestroy(() => {
		destroyed = true;
		teardownAudio();
	});
</script>

<div class="voice-wrapper" class:own={isOwnMessage}>
	<div class="voice-player">
		<button
			type="button"
			class="play-btn"
			onclick={togglePlayback}
			disabled={isLoading || !canPlay}
			aria-label={isPlaying ? 'Pause voice message' : 'Play voice message'}
		>
			{#if isLoading}
				<progress class="catmos-progress voice-spinner" aria-label="Loading voice message"
				></progress>
			{:else if isPlaying}
				<Icon name="pause" size={16} />
			{:else}
				<Icon name="play" size={16} />
			{/if}
		</button>

		<div class="scrubber">
			<div class="waveform" aria-hidden="true">
				{#each bars as sample, i (i)}
					{@const barProgress = i / Math.max(bars.length - 1, 1)}
					{@const clamped = Math.min(1, Math.max(0.14, sample))}
					<span
						class="bar"
						class:active={barProgress <= progress}
						style={`height: ${Math.round(clamped * 100)}%;`}
					></span>
				{/each}
			</div>
			<input
				type="range"
				class="seek-input"
				min="0"
				max="100"
				step="5"
				value={Math.round(progress * 100)}
				oninput={handleSeek}
				disabled={!canPlay}
				aria-label="Seek voice message"
				aria-valuetext={`${formatDuration(currentTimeMs)} of ${formatDuration(totalDurationMs)}`}
			/>
		</div>

		<span class="duration tabular-nums">
			{formatDuration(isPlaying || currentTimeMs > 0 ? currentTimeMs : totalDurationMs)}
		</span>

		<div class="voice-actions">
			<button
				type="button"
				class="voice-action-btn speed-btn tabular-nums"
				onclick={cyclePlaybackRate}
				disabled={!canPlay}
				aria-label={`Playback speed ${playbackRate}x`}
				title="Change playback speed"
			>
				{playbackRate}x
			</button>

			<button
				type="button"
				class="voice-action-btn download-btn"
				onclick={downloadVoice}
				disabled={isDownloading || !canPlay}
				aria-label="Download voice message"
				title="Download voice message"
			>
				<Icon name="download" size={14} />
			</button>
		</div>
	</div>

	{#if playbackError}
		<p class="voice-error" role="alert">{playbackError}</p>
	{/if}

	{#if audio.transcript}
		<details class="voice-transcript">
			<summary class="transcript-summary">
				<Icon name="chevron-right" size={14} class="transcript-chevron" />
				<span>Transcript</span>
			</summary>
			<p class="transcript-body">{audio.transcript}</p>
		</details>
	{/if}
</div>

<style>
	.voice-wrapper {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		min-inline-size: min(15rem, 100%);
	}

	.voice-player {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: var(--space-1);
	}

	.play-btn {
		min-inline-size: max(2.25rem, var(--touch-min));
		min-block-size: max(2.25rem, var(--touch-min));
		border-radius: var(--radius-full);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--accent-fill);
		color: var(--text-on-accent);
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.play-btn:hover:not(:disabled) {
		background: var(--accent-fill-hover);
	}

	.play-btn:disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}

	.own .play-btn {
		background: var(--own-embed-bg);
		color: var(--text-on-bubble-own);
	}

	.own .play-btn:hover:not(:disabled) {
		background: var(--own-embed-bg-hover);
	}

	.voice-spinner {
		inline-size: 1rem;
		block-size: 1rem;
		border-width: 2px;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: var(--text-on-accent);
	}

	.scrubber {
		position: relative;
		flex: 1;
		min-inline-size: 6rem;
		block-size: 2rem;
		display: flex;
		align-items: center;
	}

	.waveform {
		display: flex;
		align-items: center;
		gap: 2px;
		inline-size: 100%;
		block-size: 1.625rem;
		pointer-events: none;
	}

	.bar {
		flex: 1;
		min-inline-size: 2px;
		border-radius: var(--radius-full);
		background: var(--track-inactive);
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.bar.active {
		background: var(--accent-fill);
	}

	.own .bar {
		background: rgba(255, 255, 255, 0.42);
	}

	.own .bar.active {
		background: var(--text-on-bubble-own);
	}

	@media (forced-colors: active) {
		.bar {
			border: 1px solid CanvasText;
		}

		.bar.active,
		.own .bar.active {
			background: Highlight;
			border-color: Highlight;
			forced-color-adjust: none;
		}
	}

	.seek-input {
		position: absolute;
		inset: 0;
		inline-size: 100%;
		block-size: 100%;
		opacity: 0;
		cursor: pointer;
		margin: 0;
	}

	.seek-input:disabled {
		cursor: not-allowed;
	}

	.scrubber:has(.seek-input:focus-visible) {
		outline: 2px solid var(--focus-ring);
		outline-offset: 2px;
		border-radius: var(--radius-xs);
	}

	.own .scrubber:has(.seek-input:focus-visible) {
		outline-color: var(--text-on-bubble-own);
	}

	.duration {
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-secondary);
		flex-shrink: 0;
	}

	.own .duration {
		color: var(--text-on-bubble-own-muted);
	}

	.voice-actions {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
	}

	.voice-action-btn {
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-2);
		border-radius: var(--radius-full);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-primary);
		font-size: var(--text-xs);
		font-weight: 600;
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.voice-action-btn:hover:not(:disabled) {
		background: var(--bg-active);
	}

	.voice-action-btn:disabled {
		opacity: 0.55;
		cursor: not-allowed;
	}

	.own .voice-action-btn {
		background: var(--own-embed-bg);
		border-color: transparent;
		color: var(--text-on-bubble-own);
	}

	.own .voice-action-btn:hover:not(:disabled) {
		background: var(--own-embed-bg-hover);
	}

	.download-btn {
		padding-inline: 0;
	}

	.voice-error {
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.own .voice-error {
		color: var(--text-on-bubble-own);
	}

	.voice-transcript {
		margin-block-start: var(--space-1);
		padding-block-start: var(--space-1);
		border-block-start: 1px solid var(--border);
		font-size: var(--text-sm);
	}

	.own .voice-transcript {
		border-block-start-color: rgba(255, 255, 255, 0.24);
	}

	.transcript-summary {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(1.75rem, var(--touch-min));
		cursor: pointer;
		font-weight: 600;
		color: var(--text-secondary);
		padding-block: 2px;
		list-style: none;
	}

	.transcript-summary::-webkit-details-marker {
		display: none;
	}

	.transcript-summary :global(.transcript-chevron) {
		flex-shrink: 0;
	}

	@media (prefers-reduced-motion: no-preference) {
		.transcript-summary :global(.transcript-chevron) {
			transition: transform var(--dur-fast) var(--ease-out);
		}
	}

	.voice-transcript[open] .transcript-summary :global(.transcript-chevron) {
		transform: rotate(90deg);
	}

	.own .transcript-summary {
		color: var(--text-on-bubble-own-muted);
	}

	@media (pointer: coarse) {
		.transcript-summary {
			min-block-size: var(--touch-min);
		}
	}

	.transcript-body {
		margin-block-start: var(--space-1);
		line-height: 1.45;
		color: var(--text-primary);
		user-select: text;
	}

	.own .transcript-body {
		color: var(--text-on-bubble-own);
	}
</style>
