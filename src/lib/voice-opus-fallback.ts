/**
 * Lazy-loaded client-side WASM Opus fallback decoder.
 *
 * Dynamically imported by `VoicePlayer.svelte` ONLY when `HTMLAudioElement` reports
 * no native support (`canPlayType() === ''`) or raises a playback error on `audio/ogg`
 * or `audio/webm` Opus payloads. All decoding happens strictly in-memory on the client
 * and produces a standard `audio/wav` `Blob` so native seeking, progress, and playback
 * speed (`1x`, `1.5x`, `2x`) stay identical across native and fallback playback paths.
 */

import { OpusDecoder } from 'opus-decoder';
import {
	detectOpusContainer,
	encodePcmToWav,
	extractOggOpusPackets,
	extractWebmOpusPackets
} from './voice-audio.ts';

export interface DecodedFallbackAudio {
	wavBytes: Uint8Array;
	blob: Blob;
	sampleRate: number;
	channels: number;
	samplesDecoded: number;
}

/**
 * Decode an Ogg Opus or WebM Opus payload into 16-bit PCM WAV bytes entirely in-memory.
 */
export async function decodeOpusToWav(
	bytes: Uint8Array,
	mime?: string | null
): Promise<DecodedFallbackAudio> {
	const container = detectOpusContainer(bytes, mime);
	if (!container) {
		throw new Error(`Unsupported audio container for WASM Opus fallback: ${mime || 'unknown'}`);
	}

	const extracted =
		container === 'ogg' ? extractOggOpusPackets(bytes) : extractWebmOpusPackets(bytes);

	if (extracted.packets.length === 0) {
		throw new Error(`No Opus audio frames found in ${container} payload`);
	}

	const { head } = extracted;
	const decoder = new OpusDecoder({
		channels: head.channels,
		preSkip: head.preSkip,
		sampleRate: 48000,
		...(head.streamCount !== undefined ? { streamCount: head.streamCount } : {}),
		...(head.coupledStreamCount !== undefined
			? { coupledStreamCount: head.coupledStreamCount }
			: {}),
		...(head.channelMappingTable !== undefined
			? { channelMappingTable: head.channelMappingTable }
			: {})
	});

	try {
		await decoder.ready;
		const decoded = decoder.decodeFrames(extracted.packets);
		if (decoded.samplesDecoded <= 0 || decoded.channelData.length === 0) {
			throw new Error(`WASM Opus decoder produced no audio samples for ${container} payload`);
		}

		const wavBytes = encodePcmToWav(decoded.channelData, decoded.sampleRate);
		const blob = new Blob([wavBytes as BlobPart], { type: 'audio/wav' });
		return {
			wavBytes,
			blob,
			sampleRate: decoded.sampleRate,
			channels: decoded.channelData.length,
			samplesDecoded: decoded.samplesDecoded
		};
	} finally {
		decoder.free();
	}
}
