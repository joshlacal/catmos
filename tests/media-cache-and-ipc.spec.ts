import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';
import { createMediaCache, mediaCache } from '../src/lib/media-cache.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { messages } from '../src/lib/stores/messages.ts';
import type { AudioAttachment, ImageAttachment, Message } from '../src/lib/tauri.ts';
import {
	__setWorkerFactoryForTests,
	getAudioAttachment,
	getImageAttachment
} from '../src/lib/wasm.ts';

const REPO_ROOT = path.resolve(import.meta.dirname, '..');

function trackObjectUrls() {
	const origCreate = URL.createObjectURL;
	const origRevoke = URL.revokeObjectURL;
	let seq = 0;
	const created: string[] = [];
	const revoked: string[] = [];

	URL.createObjectURL = () => {
		seq += 1;
		const url = `blob:test-media-${seq}`;
		created.push(url);
		return url;
	};
	URL.revokeObjectURL = (url: string) => {
		revoked.push(url);
	};

	return {
		created,
		revoked,
		restore() {
			URL.createObjectURL = origCreate;
			URL.revokeObjectURL = origRevoke;
		}
	};
}

describe('Bounded in-memory media cache and binary IPC', () => {
	afterEach(() => {
		mediaCache.clear();
		messages.setAccount(undefined);
		__setWorkerFactoryForTests(null);
	});

	it('enforces bounded byte budget with LRU eviction and revokes evicted blob URLs', () => {
		const tracker = trackObjectUrls();
		try {
			const cache = createMediaCache(100);
			cache.setAccount('did:plc:alice001');

			const u1 = cache.seedUrl({ blobId: 'b1', sha256: 's1' }, 'blob:lru-1', 60);
			const u2 = cache.seedUrl({ blobId: 'b2', sha256: 's2' }, 'blob:lru-2', 40);
			assert.equal(cache.totalBytes, 100);
			assert.equal(cache.size, 2);

			// Touch b1 so b2 becomes least-recently-used.
			assert.equal(cache.get({ blobId: 'b1', sha256: 's1' }), u1);

			// Inserting b3 (50 bytes) must evict b2 (40 bytes) and b1? Wait: 60+50=110 > 100,
			// so insert 30 bytes to evict only b2 (40 bytes) -> remaining 60 + 30 = 90.
			const u3 = cache.seedUrl({ blobId: 'b3', sha256: 's3' }, 'blob:lru-3', 30);
			assert.equal(cache.peek({ blobId: 'b2', sha256: 's2' }), undefined);
			assert.equal(cache.peek({ blobId: 'b1', sha256: 's1' }), u1);
			assert.equal(cache.peek({ blobId: 'b3', sha256: 's3' }), u3);
			assert.equal(cache.totalBytes, 90);
			assert.deepEqual(tracker.revoked, [u2]);

			// Account switch revokes all remaining URLs immediately.
			cache.setAccount('did:plc:bob002');
			assert.equal(cache.size, 0);
			assert.equal(cache.totalBytes, 0);
			assert.deepEqual(tracker.revoked, [u2, u1, u3]);
		} finally {
			tracker.restore();
		}
	});

	it('deduplicates concurrent in-flight fetches and respects per-waiter AbortSignal', async () => {
		const tracker = trackObjectUrls();
		try {
			const cache = createMediaCache(1024);
			cache.setAccount('did:plc:alice001');

			let loaderCalls = 0;
			let underlyingAborted = false;
			let resolveLoad!: (val: { url: string; byteLength: number }) => void;

			const loader = (sig: AbortSignal) => {
				loaderCalls += 1;
				sig.addEventListener('abort', () => {
					underlyingAborted = true;
				});
				return new Promise<{ url: string; byteLength: number }>((resolve) => {
					resolveLoad = resolve;
				});
			};

			const ac1 = new AbortController();
			const ac2 = new AbortController();
			const p1 = cache.getOrLoad({ blobId: 'shared', sha256: 'abc' }, loader, ac1.signal);
			const p2 = cache.getOrLoad({ blobId: 'shared', sha256: 'abc' }, loader, ac2.signal);
			assert.equal(loaderCalls, 1);

			// Aborting waiter 1 must NOT abort the shared fetch while waiter 2 is still active.
			ac1.abort();
			await assert.rejects(p1);
			assert.equal(underlyingAborted, false);

			resolveLoad({ url: 'blob:shared-1', byteLength: 16 });
			assert.equal(await p2, 'blob:shared-1');
			assert.equal(cache.ownsUrl('blob:shared-1'), true);

			// Subsequent call is a cache hit with zero loader calls.
			const p3 = cache.getOrLoad({ blobId: 'shared', sha256: 'abc' }, loader);
			assert.equal(await p3, 'blob:shared-1');
			assert.equal(loaderCalls, 1);

			// If all waiters abort, the underlying loader signal is aborted.
			const ac3 = new AbortController();
			const p4 = cache.getOrLoad({ blobId: 'aborted-only', sha256: 'def' }, loader, ac3.signal);
			assert.equal(loaderCalls, 2);
			ac3.abort();
			await assert.rejects(p4);
			assert.equal(underlyingAborted, true);
		} finally {
			tracker.restore();
		}
	});

	it('serves cached images and voice notes across room switches with zero fetchAndDecryptBlob calls', async () => {
		const tracker = trackObjectUrls();
		try {
			let fetchCalls = 0;
			__setWorkerFactoryForTests(() => ({
				worker: {
					init: async () => {},
					fetchAndDecryptBlob: async () => {
						fetchCalls += 1;
						return new Uint8Array([1, 2, 3, 4]);
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			const did = 'did:plc:roomswitch001';
			messages.setAccount(did);

			const img: ImageAttachment = {
				blobId:
					'at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/r1|did:plc:alice|bafyimg1',
				keyB64: 'AQID',
				ivB64: 'BAUG',
				sha256: '11'.repeat(32),
				contentType: 'image/png',
				size: 4,
				width: 10,
				height: 10
			};
			const audio: AudioAttachment = {
				blobId:
					'at:space/did:web:chat.catbird.blue/blue.catbird.partridge.conversation/r1|did:plc:alice|bafyaud1',
				key: new Uint8Array(32),
				iv: new Uint8Array(12),
				sha256: '22'.repeat(32),
				contentType: 'audio/webm;codecs=opus',
				size: 4,
				durationMs: 1200,
				waveform: [0.5]
			};

			const imgUrl1 = await getImageAttachment(img);
			const audioUrl1 = await getAudioAttachment(audio);
			assert.equal(fetchCalls, 2);

			// Returning to the room hits the shared cache with zero worker calls.
			const imgUrl2 = await getImageAttachment(img);
			const audioUrl2 = await getAudioAttachment(audio);
			assert.equal(imgUrl2, imgUrl1);
			assert.equal(audioUrl2, audioUrl1);
			assert.equal(fetchCalls, 2);

			// Switching accounts revokes cached URLs and forces a new fetch.
			messages.setAccount('did:plc:otheruser002');
			assert.ok(tracker.revoked.includes(imgUrl1));
			assert.ok(tracker.revoked.includes(audioUrl1));
			const imgUrl3 = await getImageAttachment(img);
			assert.notEqual(imgUrl3, imgUrl1);
			assert.equal(fetchCalls, 3);

			// Sign-out (undefined account) and reset both clear and revoke cached URLs.
			messages.setAccount(undefined);
			assert.ok(tracker.revoked.includes(imgUrl3));
			assert.equal(mediaCache.size, 0);
			assert.equal(mediaCache.totalBytes, 0);
		} finally {
			tracker.restore();
		}
	});

	it('does not retain entries exceeding maxBytes and revokes stale in-flight loads after account switch', async () => {
		const tracker = trackObjectUrls();
		try {
			const cache = createMediaCache(64);
			cache.setAccount('did:plc:alice001');

			const kept = cache.seedUrl({ blobId: 'small', sha256: 's1' }, 'blob:small-1', 32);
			const oversized = cache.seedUrl({ blobId: 'huge', sha256: 's2' }, 'blob:huge-1', 128);
			assert.equal(oversized, 'blob:huge-1');
			assert.equal(cache.ownsUrl(oversized), false);
			assert.equal(cache.peek({ blobId: 'huge', sha256: 's2' }), undefined);
			assert.equal(cache.peek({ blobId: 'small', sha256: 's1' }), kept);
			assert.equal(cache.totalBytes, 32);

			// Start an in-flight load, switch accounts before it resolves, and verify the late blob URL is revoked.
			let resolveLate!: (val: { url: string; byteLength: number }) => void;
			let loaderAborted = false;
			const pending = cache.getOrLoad({ blobId: 'inflight', sha256: 's3' }, (sig) => {
				sig.addEventListener('abort', () => {
					loaderAborted = true;
				});
				return new Promise((resolve) => {
					resolveLate = resolve;
				});
			});

			cache.setAccount('did:plc:bob002');
			assert.equal(loaderAborted, true);
			assert.ok(tracker.revoked.includes(kept));

			resolveLate({ url: 'blob:stale-late-1', byteLength: 16 });
			await assert.rejects(pending, /Media cache reset during load/);
			assert.ok(tracker.revoked.includes('blob:stale-late-1'));
			assert.equal(cache.size, 0);
			assert.equal(cache.totalBytes, 0);
		} finally {
			tracker.restore();
		}
	});

	it('retries image and voice delivery using preserved Blob copies even if transferred buffers are detached', async () => {
		const tracker = trackObjectUrls();
		try {
			const did = 'did:plc:retry001';
			let imageAttempts = 0;
			let voiceAttempts = 0;
			const receivedImageLengths: number[] = [];
			const receivedVoiceLengths: number[] = [];
			const persisted: Message[] = [];

			__setWorkerFactoryForTests(() => ({
				worker: {
					init: async () => {},
					getMessages: async () => [...persisted],
					sendImage: async (convoId: string, content: string, data: Uint8Array) => {
						imageAttempts += 1;
						receivedImageLengths.push(data.byteLength);
						if (imageAttempts === 1) {
							throw new Error('transient upload error');
						}
						const msg: Message = {
							id: 'msg-retry-img',
							conversationId: convoId,
							senderDid: did,
							senderHandle: 'alice',
							content,
							timestamp: '2026-12-28T00:00:00.000Z',
							status: 'sent',
							isOwn: true,
							messageType: 'image',
							image: {
								blobId: 'bafy-retry-img',
								keyB64: 'AQID',
								ivB64: 'BAUG',
								sha256: 'cc'.repeat(32),
								contentType: 'image/png',
								size: data.byteLength,
								width: 10,
								height: 10
							}
						};
						persisted.push(msg);
						return msg;
					},
					sendVoice: async (convoId: string, audioData: Uint8Array) => {
						voiceAttempts += 1;
						receivedVoiceLengths.push(audioData.byteLength);
						if (voiceAttempts === 1) {
							throw new Error('transient voice error');
						}
						const audio: AudioAttachment = {
							blobId: 'bafy-retry-voice',
							key: new Uint8Array(32),
							iv: new Uint8Array(12),
							sha256: 'dd'.repeat(32),
							contentType: 'audio/webm;codecs=opus',
							size: audioData.byteLength,
							durationMs: 1000,
							waveform: [0.5]
						};
						const msg: Message = {
							id: 'msg-retry-voice',
							conversationId: convoId,
							senderDid: did,
							senderHandle: 'alice',
							content: '',
							timestamp: '2026-12-28T00:00:01.000Z',
							status: 'sent',
							isOwn: true,
							messageType: 'voice',
							audio,
							audioAttachment: audio
						};
						persisted.push(msg);
						return msg;
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			messages.setAccount(did);
			let latestRows: Message[] = [];
			const unsub = messages.subscribe((m) => {
				latestRows = m.byConversation.get('convo-retry') ?? [];
			});

			try {
				const imgPreview = URL.createObjectURL(new Blob([new Uint8Array([1, 2, 3, 4])]));
				await messages.sendImage('convo-retry', 'retry-img', {
					data: new Uint8Array([1, 2, 3, 4]),
					contentType: 'image/png',
					width: 10,
					height: 10,
					previewUrl: imgPreview
				});
				const failedImg = latestRows.find((r) => r.status === 'failed');
				assert.ok(failedImg, 'first image send should be marked failed');
				await messages.retryMessage('convo-retry', failedImg.id);
				assert.deepEqual(receivedImageLengths, [4, 4]);
				assert.equal(mediaCache.ownsUrl(imgPreview), true);

				const voicePreview = URL.createObjectURL(new Blob([new Uint8Array([5, 6, 7, 8, 9])]));
				await messages.sendVoice(
					'convo-retry',
					new Uint8Array([5, 6, 7, 8, 9]),
					1000,
					[0.5],
					'audio/webm;codecs=opus',
					undefined,
					voicePreview
				);
				const failedVoice = latestRows.find((r) => r.status === 'failed');
				assert.ok(failedVoice, 'first voice send should be marked failed');
				await messages.retryMessage('convo-retry', failedVoice.id);
				assert.deepEqual(receivedVoiceLengths, [5, 5]);
				assert.equal(mediaCache.ownsUrl(voicePreview), true);
			} finally {
				unsub();
			}
		} finally {
			tracker.restore();
		}
	});

	it('seeds mediaCache on image and voice upload commit so refresh triggers zero follow-up downloads', async () => {
		const tracker = trackObjectUrls();
		try {
			let fetchCalls = 0;
			const persisted: Message[] = [];
			const did = 'did:plc:uploadseed001';
			const imgSha = 'aa'.repeat(32);
			const voiceSha = 'bb'.repeat(32);

			__setWorkerFactoryForTests(() => ({
				worker: {
					init: async () => {},
					getMessages: async () => [...persisted],
					sendImage: async (convoId: string, content: string) => {
						const msg: Message = {
							id: 'msg-img-1',
							conversationId: convoId,
							senderDid: did,
							senderHandle: 'alice',
							content,
							timestamp: '2026-12-28T00:00:00.000Z',
							status: 'sent',
							isOwn: true,
							messageType: 'image',
							image: {
								blobId: 'bafy-uploaded-img-1',
								keyB64: 'AQID',
								ivB64: 'BAUG',
								sha256: imgSha,
								contentType: 'image/png',
								size: 4,
								width: 20,
								height: 20
							}
						};
						persisted.push(msg);
						return msg;
					},
					sendVoice: async (convoId: string) => {
						const audio: AudioAttachment = {
							blobId: 'bafy-uploaded-voice-1',
							key: new Uint8Array(32),
							iv: new Uint8Array(12),
							sha256: voiceSha,
							contentType: 'audio/webm;codecs=opus',
							size: 4,
							durationMs: 1500,
							waveform: [0.3, 0.7]
						};
						const msg: Message = {
							id: 'msg-voice-1',
							conversationId: convoId,
							senderDid: did,
							senderHandle: 'alice',
							content: '',
							timestamp: '2026-12-28T00:00:01.000Z',
							status: 'sent',
							isOwn: true,
							messageType: 'voice',
							audio,
							audioAttachment: audio
						};
						persisted.push(msg);
						return msg;
					},
					fetchAndDecryptBlob: async () => {
						fetchCalls += 1;
						return new Uint8Array([9, 9, 9, 9]);
					}
				} as unknown as Remote<WorkerApi>,
				rawWorker: { terminate() {} }
			}));

			messages.setAccount(did);

			const previewUrl = URL.createObjectURL(new Blob([new Uint8Array([1, 2, 3, 4])]));
			await messages.sendImage('convo-1', 'caption', {
				data: new Uint8Array([1, 2, 3, 4]),
				contentType: 'image/png',
				width: 20,
				height: 20,
				previewUrl
			});

			// Ownership of previewUrl transferred to mediaCache under committed blobId.
			assert.equal(mediaCache.ownsUrl(previewUrl), true);
			const committedImg = persisted[0]!.image!;
			const resolvedImgUrl = await getImageAttachment(committedImg);
			assert.equal(resolvedImgUrl, previewUrl);
			assert.equal(fetchCalls, 0);

			const voicePreviewUrl = URL.createObjectURL(new Blob([new Uint8Array([5, 6, 7, 8])]));
			await messages.sendVoice(
				'convo-1',
				new Uint8Array([5, 6, 7, 8]),
				1500,
				[0.3, 0.7],
				'audio/webm;codecs=opus',
				undefined,
				voicePreviewUrl
			);
			assert.equal(mediaCache.ownsUrl(voicePreviewUrl), true);
			const committedAudio = persisted[1]!.audio!;
			const resolvedAudioUrl = await getAudioAttachment(committedAudio);
			assert.equal(resolvedAudioUrl, voicePreviewUrl);
			assert.equal(fetchCalls, 0);
		} finally {
			tracker.restore();
		}
	});

	it('enforces Comlink.transfer, Tauri v2 raw binary IPC, and retirement of Base64 get_image_attachment', () => {
		const wasmTs = fs.readFileSync(path.join(REPO_ROOT, 'src/lib/wasm.ts'), 'utf8');
		const workerTs = fs.readFileSync(path.join(REPO_ROOT, 'src/lib/mls-worker.ts'), 'utf8');
		const commandsDir = path.join(REPO_ROOT, 'src-tauri/src/commands');
		const commandsRs = fs
			.readdirSync(commandsDir)
			.filter((name) => name.endsWith('.rs'))
			.sort()
			.map((name) => fs.readFileSync(path.join(commandsDir, name), 'utf8'))
			.join('\n');
		const libRs = fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/src/lib.rs'), 'utf8');
		const messageImage = fs.readFileSync(
			path.join(REPO_ROOT, 'src/lib/components/MessageImage.svelte'),
			'utf8'
		);
		const voicePlayer = fs.readFileSync(
			path.join(REPO_ROOT, 'src/lib/components/VoicePlayer.svelte'),
			'utf8'
		);

		assert.ok(wasmTs.includes('transfer('), 'wasm.ts must use Comlink.transfer');
		assert.ok(workerTs.includes('transfer('), 'mls-worker.ts must use Comlink.transfer');
		assert.equal(
			wasmTs.includes('Array.from(data)'),
			false,
			'wasm.ts sendImage must not JSON-box image bytes with Array.from'
		);
		assert.equal(
			wasmTs.includes('Array.from(audioData)'),
			false,
			'wasm.ts sendVoice must not JSON-box voice bytes with Array.from'
		);
		assert.ok(
			commandsRs.includes('-> Result<tauri::ipc::Response, String>'),
			'fetch_and_decrypt_blob must return tauri::ipc::Response'
		);
		assert.ok(
			commandsRs.includes('request: tauri::ipc::Request'),
			'send_image and send_voice must accept tauri::ipc::Request'
		);
		assert.equal(
			commandsRs.includes('pub async fn get_image_attachment'),
			false,
			'Base64 get_image_attachment command must be retired from commands.rs'
		);
		assert.equal(
			libRs.includes('commands::get_image_attachment'),
			false,
			'Base64 get_image_attachment must be removed from invoke_handler in lib.rs'
		);
		assert.equal(
			messageImage.includes('URL.revokeObjectURL'),
			false,
			'MessageImage.svelte must borrow cached URLs without revoking on unmount'
		);
		assert.equal(
			voicePlayer.includes('URL.revokeObjectURL'),
			false,
			'VoicePlayer.svelte must borrow cached URLs without revoking on cleanup'
		);
	});
});
