/**
 * Cross-platform voice recording and playback helpers.
 *
 * Prioritizes ATProto lexicon audio containers (`audio/mp4`, then `audio/ogg;codecs=opus`)
 * with `audio/webm;codecs=opus` retained only as a last-resort fallback. Includes pure
 * TypeScript Ogg/WebM Opus container demuxers and a 16-bit PCM WAV encoder used by the
 * lazy-loaded WASM Opus playback fallback (`voice-opus-fallback.ts`).
 */

export const DEFAULT_VOICE_MIME = 'audio/mp4';

export const VOICE_RECORDER_MIME_CANDIDATES = [
	'audio/mp4',
	'audio/ogg;codecs=opus',
	'audio/webm;codecs=opus',
	'audio/webm'
] as const;

export const VOICE_PLAYBACK_RATES = [1, 1.5, 2] as const;
export type VoicePlaybackRate = (typeof VOICE_PLAYBACK_RATES)[number];

export interface MediaRecorderSupportCheck {
	isTypeSupported?: (mimeType: string) => boolean;
}

/**
 * Pick the highest-priority supported recording MIME type.
 * Checks `audio/mp4` first (Chrome, Safari, iOS, macOS), then `audio/ogg;codecs=opus`
 * (Firefox), and falls back to WebM only when neither lexicon format is supported.
 */
export function pickSupportedVoiceMimeType(
	recorder: MediaRecorderSupportCheck | undefined = typeof MediaRecorder !== 'undefined'
		? MediaRecorder
		: undefined
): string | undefined {
	if (!recorder || typeof recorder.isTypeSupported !== 'function') {
		return undefined;
	}
	for (const candidate of VOICE_RECORDER_MIME_CANDIDATES) {
		if (recorder.isTypeSupported(candidate)) {
			return candidate;
		}
	}
	return undefined;
}

/**
 * Compute active recording duration in milliseconds, excluding paused intervals.
 */
export function computeActiveRecordingMs(
	accumulatedMs: number,
	segmentStartMs: number,
	nowMs: number,
	isPaused: boolean
): number {
	const base = Math.max(0, accumulatedMs);
	if (isPaused || segmentStartMs <= 0) {
		return base;
	}
	return base + Math.max(0, nowMs - segmentStartMs);
}

/**
 * Cycle playback speed through `1x` -> `1.5x` -> `2x` -> `1x`.
 */
export function nextVoicePlaybackRate(current: number): VoicePlaybackRate {
	const idx = VOICE_PLAYBACK_RATES.indexOf(current as VoicePlaybackRate);
	if (idx === -1) return VOICE_PLAYBACK_RATES[0];
	return VOICE_PLAYBACK_RATES[(idx + 1) % VOICE_PLAYBACK_RATES.length];
}

/**
 * Strip parameters (such as `;codecs=opus`) and lowercase an audio MIME type.
 */
export function normalizeBaseAudioMime(mime: string | undefined | null): string {
	if (!mime) return '';
	return mime.split(';', 1)[0].trim().toLowerCase();
}

/**
 * Map a voice MIME type to a standard file extension for local downloads.
 */
export function extensionForAudioMime(mime: string | undefined | null): string {
	const base = normalizeBaseAudioMime(mime);
	switch (base) {
		case 'audio/mp4':
		case 'audio/x-m4a':
		case 'audio/m4a':
			return '.m4a';
		case 'audio/ogg':
		case 'audio/opus':
			return '.ogg';
		case 'audio/webm':
			return '.webm';
		case 'audio/aac':
			return '.aac';
		case 'audio/mpeg':
			return '.mp3';
		case 'audio/wav':
		case 'audio/x-wav':
			return '.wav';
		case 'audio/flac':
			return '.flac';
		default:
			return '.m4a';
	}
}

/**
 * Build a safe download filename with an extension matching the audio MIME type.
 */
export function buildVoiceDownloadFilename(
	mime: string | undefined | null,
	blobId?: string
): string {
	const ext = extensionForAudioMime(mime);
	const rawId =
		blobId && !blobId.startsWith('blob:') && !blobId.startsWith('data:')
			? blobId.replace(/[^a-zA-Z0-9_-]/g, '').slice(0, 12)
			: '';
	return rawId ? `voice-message-${rawId}${ext}` : `voice-message${ext}`;
}

export interface AudioPlayTypeCheck {
	canPlayType?: (mimeType: string) => string;
}

/**
 * Determine whether `HTMLAudioElement` lacks native playback support for `mime`,
 * meaning the lazy WASM Opus fallback decoder should be used.
 */
export function shouldUseOpusFallback(
	audioElement: AudioPlayTypeCheck | null | undefined,
	mime: string | undefined | null
): boolean {
	const trimmed = mime?.trim() ?? '';
	if (!trimmed) return false;
	const base = normalizeBaseAudioMime(trimmed);
	// Only Ogg, WebM, and raw Opus containers are candidates for the Opus WASM decoder.
	if (base !== 'audio/ogg' && base !== 'audio/webm' && base !== 'audio/opus') {
		return false;
	}
	if (!audioElement || typeof audioElement.canPlayType !== 'function') {
		return false;
	}
	return audioElement.canPlayType(trimmed) === '';
}

export type OpusContainerKind = 'ogg' | 'webm';

/**
 * Detect whether bytes represent an Ogg (`OggS`) or WebM/Matroska (EBML) container,
 * inspecting magic bytes first and falling back to the MIME type hint.
 */
export function detectOpusContainer(
	bytes: Uint8Array,
	mime?: string | null
): OpusContainerKind | null {
	if (
		bytes.byteLength >= 4 &&
		bytes[0] === 0x4f &&
		bytes[1] === 0x67 &&
		bytes[2] === 0x67 &&
		bytes[3] === 0x53
	) {
		return 'ogg';
	}
	if (
		bytes.byteLength >= 4 &&
		bytes[0] === 0x1a &&
		bytes[1] === 0x45 &&
		bytes[2] === 0xdf &&
		bytes[3] === 0xa3
	) {
		return 'webm';
	}
	const base = normalizeBaseAudioMime(mime);
	if (base === 'audio/ogg' || base === 'audio/opus') return 'ogg';
	if (base === 'audio/webm') return 'webm';
	return null;
}

export interface OpusHeadInfo {
	channels: number;
	preSkip: number;
	inputSampleRate: number;
	streamCount?: number;
	coupledStreamCount?: number;
	channelMappingTable?: number[];
}

export interface ExtractedOpusStream {
	container: OpusContainerKind;
	head: OpusHeadInfo;
	packets: Uint8Array[];
}

const DEFAULT_OPUS_HEAD: OpusHeadInfo = {
	channels: 1,
	preSkip: 0,
	inputSampleRate: 48000
};

/**
 * Parse an RFC 7845 `OpusHead` header packet if present.
 */
export function parseOpusHead(packet: Uint8Array): OpusHeadInfo | null {
	if (packet.byteLength < 19) return null;
	if (
		packet[0] !== 0x4f || // O
		packet[1] !== 0x70 || // p
		packet[2] !== 0x75 || // u
		packet[3] !== 0x73 || // s
		packet[4] !== 0x48 || // H
		packet[5] !== 0x65 || // e
		packet[6] !== 0x61 || // a
		packet[7] !== 0x64 // d
	) {
		return null;
	}
	const view = new DataView(packet.buffer, packet.byteOffset, packet.byteLength);
	const channels = Math.max(1, packet[9]);
	const preSkip = view.getUint16(10, true);
	const inputSampleRate = view.getUint32(12, true) || 48000;
	const mappingFamily = packet[18];

	const info: OpusHeadInfo = { channels, preSkip, inputSampleRate };
	if (mappingFamily !== 0 && packet.byteLength >= 21 + channels) {
		info.streamCount = packet[19];
		info.coupledStreamCount = packet[20];
		info.channelMappingTable = Array.from(packet.subarray(21, 21 + channels));
	}
	return info;
}

function isOpusTags(packet: Uint8Array): boolean {
	return (
		packet.byteLength >= 8 &&
		packet[0] === 0x4f && // O
		packet[1] === 0x70 && // p
		packet[2] === 0x75 && // u
		packet[3] === 0x73 && // s
		packet[4] === 0x54 && // T
		packet[5] === 0x61 && // a
		packet[6] === 0x67 && // g
		packet[7] === 0x73 // s
	);
}

function concatChunks(chunks: Uint8Array[]): Uint8Array {
	if (chunks.length === 1) return chunks[0];
	let total = 0;
	for (const chunk of chunks) total += chunk.byteLength;
	const out = new Uint8Array(total);
	let offset = 0;
	for (const chunk of chunks) {
		out.set(chunk, offset);
		offset += chunk.byteLength;
	}
	return out;
}

/**
 * Demux an Ogg Opus byte stream (RFC 3533 / RFC 7845) into its `OpusHead` metadata
 * and raw Opus audio frames.
 */
export function extractOggOpusPackets(bytes: Uint8Array): ExtractedOpusStream {
	let offset = 0;
	let head: OpusHeadInfo = { ...DEFAULT_OPUS_HEAD };
	const packets: Uint8Array[] = [];
	let pendingParts: Uint8Array[] = [];

	while (offset + 27 <= bytes.byteLength) {
		// Find next 'OggS' capture pattern
		if (
			bytes[offset] !== 0x4f ||
			bytes[offset + 1] !== 0x67 ||
			bytes[offset + 2] !== 0x67 ||
			bytes[offset + 3] !== 0x53
		) {
			offset += 1;
			continue;
		}
		const pageSegments = bytes[offset + 26];
		const segTableStart = offset + 27;
		const bodyStart = segTableStart + pageSegments;
		if (bodyStart > bytes.byteLength) break;

		let bodyOffset = bodyStart;
		for (let i = 0; i < pageSegments; i += 1) {
			const segLen = bytes[segTableStart + i];
			if (bodyOffset + segLen > bytes.byteLength) {
				bodyOffset = bytes.byteLength;
				break;
			}
			if (segLen > 0) {
				pendingParts.push(bytes.subarray(bodyOffset, bodyOffset + segLen));
			}
			bodyOffset += segLen;

			// Lacing value < 255 terminates the current packet
			if (segLen < 255) {
				if (pendingParts.length > 0) {
					const packet = concatChunks(pendingParts);
					pendingParts = [];
					const parsedHead = parseOpusHead(packet);
					if (parsedHead) {
						head = parsedHead;
					} else if (!isOpusTags(packet)) {
						packets.push(packet);
					}
				}
			}
		}
		offset = bodyOffset;
	}

	if (pendingParts.length > 0) {
		const packet = concatChunks(pendingParts);
		if (!parseOpusHead(packet) && !isOpusTags(packet)) {
			packets.push(packet);
		}
	}

	return { container: 'ogg', head, packets };
}

// ---------------------------------------------------------------------------
// WebM / Matroska (EBML) Opus Demuxer
// ---------------------------------------------------------------------------

interface VintResult {
	value: number;
	length: number;
	unknownSize: boolean;
}

function readEbmlElementId(
	bytes: Uint8Array,
	offset: number
): { id: number; length: number } | null {
	if (offset >= bytes.byteLength) return null;
	const first = bytes[offset];
	if (first === 0) return null;
	let mask = 0x80;
	let length = 1;
	while (length <= 4 && (first & mask) === 0) {
		mask >>= 1;
		length += 1;
	}
	if (length > 4 || offset + length > bytes.byteLength) return null;
	let id = 0;
	for (let i = 0; i < length; i += 1) {
		id = id * 256 + bytes[offset + i];
	}
	return { id, length };
}

function readEbmlVint(bytes: Uint8Array, offset: number): VintResult | null {
	if (offset >= bytes.byteLength) return null;
	const first = bytes[offset];
	if (first === 0) return null;
	let mask = 0x80;
	let length = 1;
	while (length <= 8 && (first & mask) === 0) {
		mask >>= 1;
		length += 1;
	}
	if (length > 8 || offset + length > bytes.byteLength) return null;
	const firstPayload = first & (mask - 1);
	let value = firstPayload;
	let allOnes = firstPayload === mask - 1;
	for (let i = 1; i < length; i += 1) {
		const b = bytes[offset + i];
		value = value * 256 + b;
		if (b !== 0xff) allOnes = false;
	}
	return { value, length, unknownSize: allOnes };
}

function readUintBE(bytes: Uint8Array, start: number, end: number): number {
	let value = 0;
	for (let i = start; i < end; i += 1) {
		value = value * 256 + bytes[i];
	}
	return value;
}

function readAscii(bytes: Uint8Array, start: number, end: number): string {
	let out = '';
	for (let i = start; i < end; i += 1) {
		const c = bytes[i];
		if (c === 0) break;
		out += String.fromCharCode(c);
	}
	return out;
}

function parseMatroskaBlockFrames(
	block: Uint8Array,
	opusTrackNumber: number | null,
	out: Uint8Array[]
): void {
	const trackVint = readEbmlVint(block, 0);
	if (!trackVint) return;
	if (opusTrackNumber !== null && trackVint.value !== opusTrackNumber) return;

	const headerEnd = trackVint.length + 3; // track VINT + int16 timecode + 1 byte flags
	if (headerEnd > block.byteLength) return;
	const flags = block[trackVint.length + 2];
	const lacing = (flags >> 1) & 0x03;

	if (lacing === 0) {
		if (headerEnd < block.byteLength) {
			out.push(block.subarray(headerEnd));
		}
		return;
	}

	if (headerEnd >= block.byteLength) return;
	const frameCount = block[headerEnd] + 1;
	let cursor = headerEnd + 1;

	if (lacing === 2) {
		// Fixed-size lacing
		const remaining = block.byteLength - cursor;
		if (remaining <= 0 || frameCount <= 0) return;
		const frameSize = Math.floor(remaining / frameCount);
		for (let i = 0; i < frameCount; i += 1) {
			const start = cursor + i * frameSize;
			if (start + frameSize <= block.byteLength) {
				out.push(block.subarray(start, start + frameSize));
			}
		}
		return;
	}

	const sizes: number[] = [];
	if (lacing === 1) {
		// Xiph lacing
		for (let i = 0; i < frameCount - 1; i += 1) {
			let size = 0;
			while (cursor < block.byteLength) {
				const b = block[cursor];
				cursor += 1;
				size += b;
				if (b < 255) break;
			}
			sizes.push(size);
		}
	} else if (lacing === 3) {
		// EBML lacing
		const first = readEbmlVint(block, cursor);
		if (!first) return;
		cursor += first.length;
		let prev = first.value;
		sizes.push(prev);
		for (let i = 1; i < frameCount - 1; i += 1) {
			const deltaVint = readEbmlVint(block, cursor);
			if (!deltaVint) return;
			cursor += deltaVint.length;
			const bias = Math.pow(2, 7 * deltaVint.length - 1) - 1;
			prev += deltaVint.value - bias;
			if (prev < 0) return;
			sizes.push(prev);
		}
	}

	for (const size of sizes) {
		if (cursor + size > block.byteLength) return;
		if (size > 0) {
			out.push(block.subarray(cursor, cursor + size));
		}
		cursor += size;
	}
	if (cursor < block.byteLength) {
		out.push(block.subarray(cursor));
	}
}

const EBML_SEGMENT_ID = 0x18538067;
const EBML_TRACKS_ID = 0x1654ae6b;
const EBML_TRACK_ENTRY_ID = 0xae;
const EBML_TRACK_NUMBER_ID = 0xd7;
const EBML_CODEC_ID = 0x86;
const EBML_CODEC_PRIVATE_ID = 0x63a2;
const EBML_AUDIO_ID = 0xe1;
const EBML_CHANNELS_ID = 0x9f;
const EBML_CLUSTER_ID = 0x1f43b675;
const EBML_SIMPLE_BLOCK_ID = 0xa3;
const EBML_BLOCK_GROUP_ID = 0xa0;
const EBML_BLOCK_ID = 0xa1;

/**
 * Demux a WebM / Matroska (EBML) byte stream containing an `A_OPUS` track into
 * its `OpusHead` metadata and raw Opus audio frames.
 */
export function extractWebmOpusPackets(bytes: Uint8Array): ExtractedOpusStream {
	let head: OpusHeadInfo = { ...DEFAULT_OPUS_HEAD };
	let opusTrackNumber: number | null = null;
	const packets: Uint8Array[] = [];

	function walkTrackEntry(start: number, end: number): void {
		let pos = start;
		let trackNum: number | null = null;
		let codecId = '';
		let codecPrivate: Uint8Array | null = null;
		let channels = 0;

		while (pos < end) {
			const elId = readEbmlElementId(bytes, pos);
			if (!elId) break;
			const elSize = readEbmlVint(bytes, pos + elId.length);
			if (!elSize) break;
			const dataStart = pos + elId.length + elSize.length;
			const dataEnd = elSize.unknownSize ? end : Math.min(end, dataStart + elSize.value);

			if (elId.id === EBML_TRACK_NUMBER_ID) {
				trackNum = readUintBE(bytes, dataStart, dataEnd);
			} else if (elId.id === EBML_CODEC_ID) {
				codecId = readAscii(bytes, dataStart, dataEnd);
			} else if (elId.id === EBML_CODEC_PRIVATE_ID) {
				codecPrivate = bytes.subarray(dataStart, dataEnd);
			} else if (elId.id === EBML_AUDIO_ID) {
				let aPos = dataStart;
				while (aPos < dataEnd) {
					const aId = readEbmlElementId(bytes, aPos);
					if (!aId) break;
					const aSize = readEbmlVint(bytes, aPos + aId.length);
					if (!aSize) break;
					const aStart = aPos + aId.length + aSize.length;
					const aEnd = aSize.unknownSize ? dataEnd : Math.min(dataEnd, aStart + aSize.value);
					if (aId.id === EBML_CHANNELS_ID) {
						channels = readUintBE(bytes, aStart, aEnd);
					}
					aPos = aEnd;
				}
			}

			pos = dataEnd;
		}

		if (codecId === 'A_OPUS') {
			if (trackNum !== null) opusTrackNumber = trackNum;
			if (codecPrivate) {
				const parsed = parseOpusHead(codecPrivate);
				if (parsed) {
					head = parsed;
				}
			}
			if (channels > 0 && head.channels !== channels) {
				head = { ...head, channels };
			}
		}
	}

	function walkContainer(start: number, end: number, depth = 0): void {
		if (depth > 6) return;
		let pos = start;
		while (pos < end) {
			const elId = readEbmlElementId(bytes, pos);
			if (!elId) break;
			const elSize = readEbmlVint(bytes, pos + elId.length);
			if (!elSize) break;
			const dataStart = pos + elId.length + elSize.length;
			const dataEnd = elSize.unknownSize ? end : Math.min(end, dataStart + elSize.value);

			switch (elId.id) {
				case EBML_SEGMENT_ID:
				case EBML_TRACKS_ID:
				case EBML_CLUSTER_ID:
				case EBML_BLOCK_GROUP_ID:
					walkContainer(dataStart, dataEnd, depth + 1);
					break;
				case EBML_TRACK_ENTRY_ID:
					walkTrackEntry(dataStart, dataEnd);
					break;
				case EBML_SIMPLE_BLOCK_ID:
				case EBML_BLOCK_ID:
					parseMatroskaBlockFrames(bytes.subarray(dataStart, dataEnd), opusTrackNumber, packets);
					break;
				default:
					break;
			}

			if (elSize.unknownSize) break;
			pos = dataEnd;
		}
	}

	walkContainer(0, bytes.byteLength);
	return { container: 'webm', head, packets };
}

/**
 * Encode decoded planar Float32 PCM channel data into a standard 16-bit signed PCM WAV buffer.
 */
export function encodePcmToWav(channelData: Float32Array[], sampleRate: number): Uint8Array {
	const numChannels = Math.max(1, channelData.length);
	const numFrames = channelData[0]?.length ?? 0;
	const bytesPerSample = 2;
	const blockAlign = numChannels * bytesPerSample;
	const byteRate = sampleRate * blockAlign;
	const dataSize = numFrames * blockAlign;
	const buffer = new ArrayBuffer(44 + dataSize);
	const view = new DataView(buffer);

	const writeAscii = (offset: number, text: string) => {
		for (let i = 0; i < text.length; i += 1) {
			view.setUint8(offset + i, text.charCodeAt(i));
		}
	};

	writeAscii(0, 'RIFF');
	view.setUint32(4, 36 + dataSize, true);
	writeAscii(8, 'WAVE');
	writeAscii(12, 'fmt ');
	view.setUint32(16, 16, true); // PCM fmt chunk size
	view.setUint16(20, 1, true); // PCM format
	view.setUint16(22, numChannels, true);
	view.setUint32(24, sampleRate, true);
	view.setUint32(28, byteRate, true);
	view.setUint16(32, blockAlign, true);
	view.setUint16(34, 16, true); // bits per sample
	writeAscii(36, 'data');
	view.setUint32(40, dataSize, true);

	let outOffset = 44;
	for (let frame = 0; frame < numFrames; frame += 1) {
		for (let ch = 0; ch < numChannels; ch += 1) {
			const sample = channelData[ch]?.[frame] ?? 0;
			const clamped = Math.max(-1, Math.min(1, sample));
			const int16 = clamped < 0 ? Math.round(clamped * 32768) : Math.round(clamped * 32767);
			view.setInt16(outOffset, int16, true);
			outOffset += 2;
		}
	}

	return new Uint8Array(buffer);
}
