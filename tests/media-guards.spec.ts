import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, beforeEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';
import {
	extractMessageDetails,
	isSafeAttachmentBlobId,
	MAX_IMAGE_ATTACHMENT_BYTES,
	sanitizeAttachmentBlobId,
	sanitizeAudioMime
} from '../src/lib/message-embed.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import {
	__setWorkerFactoryForTests,
	fetchAndDecryptBlob,
	getImageAttachment,
	MAX_CONCURRENT_ATTACHMENT_FETCHES,
	withAttachmentFetchSlot
} from '../src/lib/wasm.ts';

const SRC_ROOT = path.resolve(import.meta.dirname, '../src');

function readSrc(relPath: string): string {
	return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

async function until(predicate: () => boolean, label: string, timeoutMs = 2000): Promise<void> {
	const deadline = Date.now() + timeoutMs;
	while (Date.now() < deadline) {
		if (predicate()) return;
		await new Promise((r) => setTimeout(r, 10));
	}
	throw new Error(`Timed out waiting for ${label}`);
}

describe('Cross-repo media URI, MIME, and size guards', () => {
	beforeEach(() => {
		__setWorkerFactoryForTests(null);
	});

	afterEach(() => {
		__setWorkerFactoryForTests(null);
	});

	it('sanitizeAudioMime allows explicit audio allowlist with safe container codecs and normalizes active/malformed types', () => {
		assert.equal(sanitizeAudioMime('audio/webm'), 'audio/webm');
		assert.equal(sanitizeAudioMime('AUDIO/WEBM; codecs=opus'), 'audio/webm;codecs=opus');
		assert.equal(sanitizeAudioMime('audio/ogg; codecs="opus"'), 'audio/ogg;codecs=opus');
		assert.equal(sanitizeAudioMime('audio/mpeg'), 'audio/mpeg');
		assert.equal(sanitizeAudioMime('audio/mp4'), 'audio/mp4');
		assert.equal(sanitizeAudioMime('audio/mp4; codecs=mp4a.40.2'), 'audio/mp4;codecs=mp4a.40.2');
		assert.equal(sanitizeAudioMime('audio/aac'), 'audio/aac');
		assert.equal(sanitizeAudioMime('audio/wav'), 'audio/wav');
		assert.equal(sanitizeAudioMime('audio/flac'), 'audio/flac');

		// Non-container parameters or unsafe codecs strip down to safe base type
		assert.equal(sanitizeAudioMime('audio/wav; codecs=opus'), 'audio/wav');
		assert.equal(sanitizeAudioMime('audio/webm; charset=utf-8'), 'audio/webm');
		assert.equal(sanitizeAudioMime('audio/webm; codecs=evil<script>'), 'audio/webm');

		// Active / non-audio / control-char types fall back to default safe audio MIME
		for (const bad of [
			'',
			null,
			undefined,
			'text/html',
			'image/svg+xml',
			'application/javascript',
			'application/xhtml+xml',
			'image/png',
			'audio/webm\r\n',
			'audio/ogg\0'
		]) {
			assert.equal(
				sanitizeAudioMime(bad),
				'audio/webm;codecs=opus',
				`expected ${JSON.stringify(bad)} to normalize to audio/webm;codecs=opus`
			);
		}
	});

	it('extractMessageDetails drops disallowed URI schemes in blobId and normalizes active MIME types', () => {
		for (const badUri of [
			'data:image/svg+xml,<svg onload=alert(1)>',
			'DATA:text/html,<script>alert(1)</script>',
			'blob:https://catmos.catbird.blue/1234',
			'http://evil.example/payload.png',
			'https://evil.example/payload.png',
			'javascript:alert(1)',
			'vbscript:msgbox(1)',
			'file:///etc/passwd',
			'//evil.example/payload.png',
			'at://bad\r\nheader'
		]) {
			assert.equal(isSafeAttachmentBlobId(badUri), false, `expected ${badUri} to be rejected`);
			assert.equal(sanitizeAttachmentBlobId(badUri), '');

			const imgDetails = extractMessageDetails(
				JSON.stringify({
					version: 1,
					messageType: 'text',
					embed: {
						type: 'image',
						data: {
							blob_id: badUri,
							key: 'AQID',
							iv: 'BAUG',
							sha256: 'aa'.repeat(32),
							content_type: 'image/svg+xml',
							size: 128,
							width: 100,
							height: 100
						}
					}
				})
			);
			assert.equal(imgDetails.image?.blobId, '', `image blobId ${badUri} must be cleared`);
			assert.equal(imgDetails.image?.contentType, 'image/jpeg');

			const audioDetails = extractMessageDetails(
				JSON.stringify({
					version: 1,
					messageType: 'text',
					embed: {
						type: 'audio',
						data: {
							blob_id: badUri,
							key: 'AQID',
							iv: 'BAUG',
							sha256: 'bb'.repeat(32),
							content_type: 'text/html',
							size: 128,
							duration_ms: 2000,
							waveform: [0.2, 0.8]
						}
					}
				})
			);
			assert.equal(audioDetails.audio?.blobId, '', `audio blobId ${badUri} must be cleared`);
			assert.equal(audioDetails.audio?.contentType, 'audio/webm;codecs=opus');
		}

		// Valid Space locators, demo: identifiers, and opaque IDs are preserved
		for (const goodId of [
			'at://did:web:chat.catbird.blue/space/blue.catbird.partridge.conversation/abc|did:plc:alice|bafy1',
			'at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/r1|did:plc:alice|bafy2',
			'demo:voice-blob-1',
			'bafyrei12345'
		]) {
			assert.equal(isSafeAttachmentBlobId(goodId), true, `expected ${goodId} to be allowed`);
			assert.equal(sanitizeAttachmentBlobId(goodId), goodId);
		}
	});

	it('MessageImage.svelte and VoicePlayer.svelte derive directUrl only from localUrl and guard blobId/audio downloads', () => {
		const messageImage = readSrc('lib/components/MessageImage.svelte');
		const voicePlayer = readSrc('lib/components/VoicePlayer.svelte');
		const wasmTs = readSrc('lib/wasm.ts');
		const composer = readSrc('lib/components/Composer.svelte');

		// MessageImage must never treat blobId data:/blob: prefixes as directUrl
		assert.equal(
			messageImage.includes("image.blobId.startsWith('data:')") ||
				messageImage.includes("image.blobId.startsWith('blob:')"),
			false,
			'MessageImage.svelte must not treat data:/blob: prefixes on image.blobId as directUrl'
		);
		assert.match(messageImage, /if \(image\.localUrl\) return image\.localUrl/);
		assert.match(messageImage, /isSafeAttachmentBlobId\(currentImage\.blobId\)/);

		// VoicePlayer must never treat blobId data:/blob: prefixes as directUrl
		assert.equal(
			voicePlayer.includes("audio.blobId.startsWith('data:')") ||
				voicePlayer.includes("audio.blobId.startsWith('blob:')"),
			false,
			'VoicePlayer.svelte must not treat data:/blob: prefixes on audio.blobId as directUrl'
		);
		assert.match(voicePlayer, /audio\.localUrl/);
		assert.match(voicePlayer, /isSafeAttachmentBlobId\(audio\.blobId\)/);
		assert.match(voicePlayer, /getAudioAttachment\(/);
		assert.match(wasmTs, /isSafeAttachmentBlobId\(audio\.blobId\)/);
		assert.match(wasmTs, /withAttachmentFetchSlot/);
		assert.match(wasmTs, /fetchAndDecryptBlob\(/);
		assert.match(wasmTs, /MAX_IMAGE_ATTACHMENT_BYTES/);
		assert.match(wasmTs, /sanitizeAudioMime\(audio\.contentType\)/);

		// Composer must stage local voice previews via localUrl rather than blobId
		assert.match(composer, /localUrl:\s*previewUrl/);
	});

	it('getImageAttachment and fetchAndDecryptBlob reject wire data:/blob: URIs, enforce 15 MiB limit, and share concurrency slots', async () => {
		let workerCalls = 0;
		let active = 0;
		let peakActive = 0;
		const seenDeclaredSizes: Array<number | undefined> = [];
		const resolvers: Array<() => void> = [];

		__setWorkerFactoryForTests(() => ({
			worker: {
				fetchAndDecryptBlob: async (
					_blobId: string,
					_key: Uint8Array,
					_iv: Uint8Array,
					_sha: string,
					declaredSize?: number
				) => {
					workerCalls += 1;
					seenDeclaredSizes.push(declaredSize);
					active += 1;
					peakActive = Math.max(peakActive, active);
					await new Promise<void>((resolve) => resolvers.push(resolve));
					active -= 1;
					return new Uint8Array([0x52, 0x49, 0x46, 0x46]);
				}
			} as unknown as Remote<WorkerApi>
		}));

		// Crafted URIs are rejected before touching worker
		for (const badUri of [
			'data:text/html,<script>alert(1)</script>',
			'blob:https://catmos.catbird.blue/abc',
			'https://evil.example/x.ogg',
			'javascript:alert(1)'
		]) {
			await assert.rejects(
				() =>
					getImageAttachment({
						blobId: badUri,
						keyB64: 'AQID',
						ivB64: 'BAUG',
						sha256: 'aa'.repeat(32),
						contentType: 'image/png',
						size: 16,
						width: 10,
						height: 10
					}),
				/Invalid image attachment locator/
			);
			await assert.rejects(
				() =>
					fetchAndDecryptBlob(
						badUri,
						new Uint8Array([1]),
						new Uint8Array([2]),
						'aa'.repeat(32),
						16
					),
				/Invalid attachment locator/
			);
		}
		assert.equal(workerCalls, 0);

		// Oversized voice declaredSize rejects before touching worker
		await assert.rejects(
			() =>
				fetchAndDecryptBlob(
					'at://did:web:chat.catbird.blue/space/blue.catbird.partridge.conversation/r1|did:plc:alice|bafy1',
					new Uint8Array([1, 2, 3]),
					new Uint8Array([4, 5, 6]),
					'aa'.repeat(32),
					MAX_IMAGE_ATTACHMENT_BYTES + 1024
				),
			/exceeds maximum allowed size/
		);
		assert.equal(workerCalls, 0);

		// Voice downloads routed through withAttachmentFetchSlot cap concurrency to MAX_CONCURRENT_ATTACHMENT_FETCHES and pass declaredSize
		const voiceDownloads = Array.from({ length: 6 }, (_, i) =>
			withAttachmentFetchSlot(async () => {
				const bytes = await fetchAndDecryptBlob(
					`at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/r1|did:plc:alice|bafyvoice${i}`,
					new Uint8Array([1, 2, 3]),
					new Uint8Array([4, 5, 6]),
					'bb'.repeat(32),
					4096 + i
				);
				const safeMime = sanitizeAudioMime(i % 2 === 0 ? 'text/html' : 'audio/ogg; codecs=opus');
				return new Blob([bytes as BlobPart], { type: safeMime });
			})
		);

		await until(
			() =>
				workerCalls === MAX_CONCURRENT_ATTACHMENT_FETCHES &&
				resolvers.length === MAX_CONCURRENT_ATTACHMENT_FETCHES,
			'voice attachment fetches to hit concurrency cap'
		);
		assert.equal(peakActive, MAX_CONCURRENT_ATTACHMENT_FETCHES);

		for (let i = 0; i < voiceDownloads.length; i += 1) {
			await until(() => resolvers.length > 0, `voice resolver #${i + 1}`);
			resolvers.shift()!();
		}

		const blobs = await Promise.all(voiceDownloads);
		assert.equal(peakActive, MAX_CONCURRENT_ATTACHMENT_FETCHES);
		assert.deepEqual(seenDeclaredSizes, [4096, 4097, 4098, 4099, 4100, 4101]);
		assert.equal(blobs[0].type, 'audio/webm;codecs=opus');
		assert.equal(blobs[1].type, 'audio/ogg;codecs=opus');
	});
});
