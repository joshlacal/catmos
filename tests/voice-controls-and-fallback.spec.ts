import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import { sanitizeAudioMime } from '../src/lib/message-embed.ts';
import {
	DEFAULT_VOICE_MIME,
	VOICE_PLAYBACK_RATES,
	VOICE_RECORDER_MIME_CANDIDATES,
	buildVoiceDownloadFilename,
	computeActiveRecordingMs,
	detectOpusContainer,
	encodePcmToWav,
	extensionForAudioMime,
	extractOggOpusPackets,
	extractWebmOpusPackets,
	nextVoicePlaybackRate,
	pickSupportedVoiceMimeType,
	shouldUseOpusFallback
} from '../src/lib/voice-audio.ts';
import { decodeOpusToWav } from '../src/lib/voice-opus-fallback.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');

function readRepoFile(relPath: string): string {
	return fs.readFileSync(path.join(REPO_ROOT, relPath), 'utf8');
}

/**
 * Build a minimal RFC 7845 OpusHead packet (19 bytes, mono 48kHz, preSkip=312).
 */
function buildOpusHead(channels = 1, preSkip = 312): Uint8Array {
	const buf = new Uint8Array(19);
	buf.set([0x4f, 0x70, 0x75, 0x73, 0x48, 0x65, 0x61, 0x64], 0); // "OpusHead"
	buf[8] = 1; // version
	buf[9] = channels;
	const view = new DataView(buf.buffer);
	view.setUint16(10, preSkip, true);
	view.setUint32(12, 48000, true);
	view.setInt16(16, 0, true);
	buf[18] = 0; // mapping family 0
	return buf;
}

/**
 * Build a minimal Ogg page wrapping one or more packets (< 255 bytes each).
 */
function buildOggPage(packets: Uint8Array[], pageSeq: number): Uint8Array {
	const headerLen = 27 + packets.length;
	let bodyLen = 0;
	for (const p of packets) bodyLen += p.byteLength;
	const page = new Uint8Array(headerLen + bodyLen);
	page.set([0x4f, 0x67, 0x67, 0x53], 0); // "OggS"
	page[4] = 0; // version
	page[5] = pageSeq === 0 ? 0x02 : 0x00; // BOS on page 0
	const view = new DataView(page.buffer);
	view.setUint32(14, 1, true); // serial
	view.setUint32(18, pageSeq, true);
	page[26] = packets.length;
	let bodyOffset = headerLen;
	for (let i = 0; i < packets.length; i += 1) {
		page[27 + i] = packets[i].byteLength;
		page.set(packets[i], bodyOffset);
		bodyOffset += packets[i].byteLength;
	}
	return page;
}

function concatBytes(parts: Uint8Array[]): Uint8Array {
	let total = 0;
	for (const p of parts) total += p.byteLength;
	const out = new Uint8Array(total);
	let offset = 0;
	for (const p of parts) {
		out.set(p, offset);
		offset += p.byteLength;
	}
	return out;
}

function ebmlElement(idBytes: number[], payload: Uint8Array): Uint8Array {
	// Single-byte VINT size (supports payloads up to 126 bytes)
	assert.ok(payload.byteLength <= 126, 'test helper expects small EBML payload');
	const out = new Uint8Array(idBytes.length + 1 + payload.byteLength);
	out.set(idBytes, 0);
	out[idBytes.length] = 0x80 | payload.byteLength;
	out.set(payload, idBytes.length + 1);
	return out;
}

/**
 * Valid RFC 6716 20ms CELT/Opus DTX silence frame (3 bytes).
 */
const OPUS_SILENCE_FRAME = new Uint8Array([0xf8, 0xff, 0xfe]);

function buildSyntheticOggOpus(frameCount = 4): Uint8Array {
	const opusHead = buildOpusHead(1, 312);
	const opusTags = new Uint8Array([
		0x4f, 0x70, 0x75, 0x73, 0x54, 0x61, 0x67, 0x73, 0, 0, 0, 0, 0, 0, 0, 0
	]);
	const frames = Array.from({ length: frameCount }, () => OPUS_SILENCE_FRAME);
	return concatBytes([
		buildOggPage([opusHead], 0),
		buildOggPage([opusTags], 1),
		buildOggPage(frames, 2)
	]);
}

function buildSyntheticWebmOpus(frameCount = 4): Uint8Array {
	const opusHead = buildOpusHead(1, 312);
	const ebmlHeader = ebmlElement(
		[0x1a, 0x45, 0xdf, 0xa3],
		new Uint8Array([0x42, 0x86, 0x81, 0x01])
	);
	const trackNumber = ebmlElement([0xd7], new Uint8Array([1]));
	const codecId = ebmlElement([0x86], new TextEncoder().encode('A_OPUS'));
	const codecPrivate = ebmlElement([0x63, 0xa2], opusHead);
	const trackEntry = ebmlElement([0xae], concatBytes([trackNumber, codecId, codecPrivate]));
	const tracks = ebmlElement([0x16, 0x54, 0xae, 0x6b], trackEntry);

	const blocks: Uint8Array[] = [];
	for (let i = 0; i < frameCount; i += 1) {
		const simpleBlockPayload = new Uint8Array(4 + OPUS_SILENCE_FRAME.byteLength);
		simpleBlockPayload[0] = 0x81; // track 1 VINT
		simpleBlockPayload[1] = 0x00;
		simpleBlockPayload[2] = i * 20;
		simpleBlockPayload[3] = 0x80; // keyframe, no lacing
		simpleBlockPayload.set(OPUS_SILENCE_FRAME, 4);
		blocks.push(ebmlElement([0xa3], simpleBlockPayload));
	}
	const cluster = ebmlElement([0x1f, 0x43, 0xb6, 0x75], concatBytes(blocks));
	const segment = ebmlElement([0x18, 0x53, 0x80, 0x67], concatBytes([tracks, cluster]));
	return concatBytes([ebmlHeader, segment]);
}

describe('Voice MIME priority selection and empty-MIME defaults', () => {
	it('prioritizes audio/mp4 first, then audio/ogg;codecs=opus, then audio/webm;codecs=opus', () => {
		assert.deepEqual(
			[...VOICE_RECORDER_MIME_CANDIDATES],
			['audio/mp4', 'audio/ogg;codecs=opus', 'audio/webm;codecs=opus', 'audio/webm']
		);

		// Chrome / Safari supporting audio/mp4 and webm -> selects audio/mp4
		const chromeMime = pickSupportedVoiceMimeType({
			isTypeSupported: (mime) =>
				mime === 'audio/mp4' || mime === 'audio/webm;codecs=opus' || mime === 'audio/webm'
		});
		assert.equal(chromeMime, 'audio/mp4');

		// Firefox supporting ogg/opus and webm/opus (not mp4) -> selects audio/ogg;codecs=opus
		const firefoxMime = pickSupportedVoiceMimeType({
			isTypeSupported: (mime) =>
				mime === 'audio/ogg;codecs=opus' || mime === 'audio/webm;codecs=opus'
		});
		assert.equal(firefoxMime, 'audio/ogg;codecs=opus');

		// Legacy browser supporting only webm/opus -> falls back to audio/webm;codecs=opus
		const legacyMime = pickSupportedVoiceMimeType({
			isTypeSupported: (mime) => mime === 'audio/webm;codecs=opus'
		});
		assert.equal(legacyMime, 'audio/webm;codecs=opus');

		// Unsupported environment -> returns undefined
		assert.equal(pickSupportedVoiceMimeType(undefined), undefined);
		assert.equal(pickSupportedVoiceMimeType({ isTypeSupported: () => false }), undefined);
	});

	it('defaults missing voice MIME types to audio/mp4 across frontend, worker, and Tauri', () => {
		assert.equal(DEFAULT_VOICE_MIME, 'audio/mp4');
		assert.equal(sanitizeAudioMime(''), 'audio/mp4');

		const worker = readRepoFile('src/lib/mls-worker.ts');
		assert.match(worker, /const mime = sanitizeAudioMime\(contentType\);/);
		assert.doesNotMatch(worker, /contentType \|\| 'audio\/webm;codecs=opus'/);

		const commands = readRepoFile('src-tauri/src/commands/messaging.rs');
		assert.match(commands, /\.unwrap_or_else\(\|\| "audio\/mp4"\.to_string\(\)\);/);

		const store = readRepoFile('src/lib/stores/messages.ts');
		assert.match(store, /contentType = 'audio\/mp4'/);

		const embed = readRepoFile('src/lib/message-embed.ts');
		assert.match(embed, /const DEFAULT_SAFE_AUDIO_MIME = 'audio\/mp4';/);
		assert.match(
			embed,
			/contentType: sanitizeAudioMime\(\s*str\(d, DEFAULT_SAFE_AUDIO_MIME, 'content_type', 'contentType'\)\s*\)/
		);
	});
});

describe('VoiceRecorder pause/resume timing and UI controls', () => {
	it('excludes paused intervals from active recording duration', () => {
		// Active segment 0..1500ms -> 1500ms
		const beforePause = computeActiveRecordingMs(0, 1000, 2500, false);
		assert.equal(beforePause, 1500);

		// While paused for 5000ms -> duration remains 1500ms
		const duringPause = computeActiveRecordingMs(beforePause, 0, 7500, true);
		assert.equal(duringPause, 1500);

		// Resumed at t=7500, measured at t=9200 -> 1500 + 1700 = 3200ms
		const afterResume = computeActiveRecordingMs(duringPause, 7500, 9200, false);
		assert.equal(afterResume, 3200);
	});

	it('wires pause/resume buttons, MediaRecorder.pause/resume, and accessibility announcements in VoiceRecorder', () => {
		const recorder = readRepoFile('src/lib/components/VoiceRecorder.svelte');
		assert.match(recorder, /export function pauseRecording\(\)/);
		assert.match(recorder, /export function resumeRecording\(\)/);
		assert.match(recorder, /mediaRecorder\.pause\(\)/);
		assert.match(recorder, /mediaRecorder\.resume\(\)/);
		assert.match(recorder, /announce\('Voice recording paused'\)/);
		assert.match(recorder, /announce\('Voice recording resumed'\)/);
		assert.match(recorder, /aria-label=\{isPaused \? 'Resume recording' : 'Pause recording'\}/);
		assert.match(
			recorder,
			/mediaRecorder\.state === 'recording' \|\| mediaRecorder\.state === 'paused'/
		);
	});
});

describe('VoicePlayer speed cycling, download filenames, and lazy WASM Opus fallback', () => {
	it('cycles playback speed across 1x, 1.5x, and 2x', () => {
		assert.deepEqual([...VOICE_PLAYBACK_RATES], [1, 1.5, 2]);
		assert.equal(nextVoicePlaybackRate(1), 1.5);
		assert.equal(nextVoicePlaybackRate(1.5), 2);
		assert.equal(nextVoicePlaybackRate(2), 1);
		assert.equal(nextVoicePlaybackRate(99), 1);
	});

	it('maps audio MIME types to matching download file extensions', () => {
		assert.equal(extensionForAudioMime('audio/mp4'), '.m4a');
		assert.equal(extensionForAudioMime('audio/mp4;codecs=mp4a.40.2'), '.m4a');
		assert.equal(extensionForAudioMime('audio/ogg;codecs=opus'), '.ogg');
		assert.equal(extensionForAudioMime('audio/opus'), '.ogg');
		assert.equal(extensionForAudioMime('audio/webm;codecs=opus'), '.webm');
		assert.equal(extensionForAudioMime('audio/webm'), '.webm');
		assert.equal(extensionForAudioMime('audio/wav'), '.wav');
		assert.equal(extensionForAudioMime(''), '.m4a');

		assert.equal(
			buildVoiceDownloadFilename('audio/mp4', 'blob12345'),
			'voice-message-blob12345.m4a'
		);
		assert.equal(
			buildVoiceDownloadFilename('audio/ogg;codecs=opus', 'blob:http://localhost/1'),
			'voice-message.ogg'
		);
		assert.equal(buildVoiceDownloadFilename('audio/webm;codecs=opus'), 'voice-message.webm');
	});

	it('triggers WASM Opus fallback when HTMLAudioElement.canPlayType reports empty', () => {
		const safariAudio = {
			canPlayType: (mime: string) => (mime.startsWith('audio/mp4') ? 'probably' : '')
		};
		const chromeAudio = {
			canPlayType: () => 'probably'
		};

		assert.equal(shouldUseOpusFallback(safariAudio, 'audio/ogg;codecs=opus'), true);
		assert.equal(shouldUseOpusFallback(safariAudio, 'audio/webm;codecs=opus'), true);
		assert.equal(shouldUseOpusFallback(safariAudio, 'audio/mp4'), false);
		assert.equal(shouldUseOpusFallback(chromeAudio, 'audio/ogg;codecs=opus'), false);
		assert.equal(shouldUseOpusFallback(chromeAudio, 'audio/webm;codecs=opus'), false);
	});

	it('demuxes and decodes Ogg Opus and WebM Opus payloads to valid 16-bit PCM WAV via WASM', async () => {
		const oggBytes = buildSyntheticOggOpus(4);
		assert.equal(detectOpusContainer(oggBytes, 'audio/ogg;codecs=opus'), 'ogg');
		const oggStream = extractOggOpusPackets(oggBytes);
		assert.equal(oggStream.head.channels, 1);
		assert.equal(oggStream.head.preSkip, 312);
		assert.equal(oggStream.packets.length, 4);

		const oggDecoded = await decodeOpusToWav(oggBytes, 'audio/ogg;codecs=opus');
		assert.equal(oggDecoded.sampleRate, 48000);
		assert.equal(oggDecoded.channels, 1);
		assert.ok(oggDecoded.samplesDecoded > 0);
		assert.equal(new TextDecoder().decode(oggDecoded.wavBytes.subarray(0, 4)), 'RIFF');
		assert.equal(new TextDecoder().decode(oggDecoded.wavBytes.subarray(8, 12)), 'WAVE');

		const webmBytes = buildSyntheticWebmOpus(4);
		assert.equal(detectOpusContainer(webmBytes, 'audio/webm;codecs=opus'), 'webm');
		const webmStream = extractWebmOpusPackets(webmBytes);
		assert.equal(webmStream.head.channels, 1);
		assert.equal(webmStream.packets.length, 4);

		const webmDecoded = await decodeOpusToWav(webmBytes, 'audio/webm;codecs=opus');
		assert.equal(webmDecoded.sampleRate, 48000);
		assert.equal(webmDecoded.channels, 1);
		assert.ok(webmDecoded.samplesDecoded > 0);
		assert.equal(new TextDecoder().decode(webmDecoded.wavBytes.subarray(0, 4)), 'RIFF');
		assert.equal(new TextDecoder().decode(webmDecoded.wavBytes.subarray(8, 12)), 'WAVE');

		// Direct WAV encoder sanity check
		const wav = encodePcmToWav([new Float32Array([0, 0.5, -0.5, 1])], 48000);
		assert.equal(wav.byteLength, 44 + 8);
	});

	it('lazy-loads voice-opus-fallback.ts via dynamic import and renders speed & download controls in VoicePlayer', () => {
		const player = readRepoFile('src/lib/components/VoicePlayer.svelte');
		assert.match(player, /import\('#lib\/voice-opus-fallback\.ts'\)/);
		assert.doesNotMatch(player, /from\s+['"]#lib\/voice-opus-fallback\.ts['"]/);
		assert.doesNotMatch(player, /from\s+['"]opus-decoder['"]/);
		assert.match(player, /aria-label=\{`Playback speed \$\{playbackRate\}x`\}/);
		assert.match(player, /aria-label="Download voice message"/);
	});
});
