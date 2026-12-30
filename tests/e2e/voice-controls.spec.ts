import { expect, test, type Page } from '@playwright/test';

async function bootDemo(page: Page, query: string): Promise<void> {
	await page.route('**/*', (route) => {
		const url = route.request().url();
		if (
			url.startsWith('http://localhost:') ||
			url.startsWith('http://127.0.0.1:') ||
			url.startsWith('data:') ||
			url.startsWith('blob:')
		) {
			return route.continue();
		}
		return route.abort('blockedbyclient');
	});

	await page.goto(query, { waitUntil: 'domcontentloaded' });
	await page.waitForFunction(() => document.documentElement.dataset.catmosDemo === 'true', null, {
		timeout: 15_000
	});
}

test.describe('Voice recorder pause/resume, MIME priority, player speed/download, and WASM fallback', () => {
	test('VoiceRecorder prioritizes audio/mp4, pauses and resumes without counting paused time, and stages review', async ({
		page
	}) => {
		await page.addInitScript(() => {
			const recordedMimeTypes: string[] = [];
			const recorderEvents: string[] = [];
			(window as unknown as Record<string, unknown>).__voiceTestLog = {
				recordedMimeTypes,
				recorderEvents
			};

			const fakeTrack = { stop: () => {} };
			const fakeStream = { getTracks: () => [fakeTrack] };
			Object.defineProperty(navigator, 'mediaDevices', {
				configurable: true,
				value: {
					getUserMedia: async () => fakeStream
				}
			});

			class FakeMediaRecorder {
				state: 'inactive' | 'recording' | 'paused' = 'inactive';
				mimeType: string;
				ondataavailable: ((e: { data: Blob }) => void) | null = null;
				onstop: (() => void) | null = null;

				constructor(_stream: MediaStream, options?: { mimeType?: string }) {
					this.mimeType = options?.mimeType ?? '';
					recordedMimeTypes.push(this.mimeType);
				}

				static isTypeSupported(mime: string) {
					return mime === 'audio/mp4' || mime === 'audio/webm;codecs=opus';
				}

				start() {
					this.state = 'recording';
					recorderEvents.push('start');
				}

				pause() {
					this.state = 'paused';
					recorderEvents.push('pause');
					this.ondataavailable?.({
						data: new Blob([new Uint8Array([1, 2, 3])], { type: this.mimeType })
					});
				}

				resume() {
					this.state = 'recording';
					recorderEvents.push('resume');
				}

				stop() {
					this.state = 'inactive';
					recorderEvents.push('stop');
					this.ondataavailable?.({
						data: new Blob([new Uint8Array([4, 5, 6])], { type: this.mimeType })
					});
					this.onstop?.();
				}
			}
			(window as unknown as { MediaRecorder: unknown }).MediaRecorder = FakeMediaRecorder;
		});

		await bootDemo(page, '/?demo=inbox');

		await page.getByRole('button', { name: 'Record voice message' }).click();
		await expect(page.locator('.voice-recorder')).toBeVisible();

		// Wait ~400ms of active recording, then pause
		await page.waitForTimeout(400);
		const pauseBtn = page.getByRole('button', { name: 'Pause recording' });
		await expect(pauseBtn).toBeVisible();
		await pauseBtn.click();

		await expect(page.locator('.recording-label')).toHaveText('Paused');
		const durationAtPause = await page.locator('.voice-recorder .duration').innerText();

		// Wait 1200ms while paused — duration must NOT advance
		await page.waitForTimeout(1200);
		const durationAfterPauseWait = await page.locator('.voice-recorder .duration').innerText();
		expect(durationAfterPauseWait).toBe(durationAtPause);

		// Resume recording
		const resumeBtn = page.getByRole('button', { name: 'Resume recording' });
		await expect(resumeBtn).toBeVisible();
		await resumeBtn.click();
		await expect(page.locator('.recording-label')).toHaveText('Recording');

		await page.waitForTimeout(250);
		await page.getByRole('button', { name: 'Stop recording to review' }).click();

		// Staged preview should now appear with VoicePlayer
		await expect(page.locator('.pending-voice')).toBeVisible();

		const log = await page.evaluate(
			() =>
				(
					window as unknown as Record<
						string,
						{ recordedMimeTypes: string[]; recorderEvents: string[] }
					>
				).__voiceTestLog
		);
		expect(log.recordedMimeTypes).toEqual(['audio/mp4']);
		expect(log.recorderEvents).toEqual(['start', 'pause', 'resume', 'stop']);
	});

	test('VoicePlayer cycles playback speed (1x, 1.5x, 2x) and downloads decrypted clip with matching extension', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox');

		const voicePlayer = page.locator('.voice-wrapper').first();
		for (let attempt = 0; attempt < 25; attempt += 1) {
			if ((await voicePlayer.count()) > 0) {
				await voicePlayer.scrollIntoViewIfNeeded();
				break;
			}
			const moved = await page.evaluate(() => {
				const scroller = document.querySelector<HTMLElement>('.message-list');
				if (!scroller) return false;
				const step = Math.max(180, Math.floor(scroller.clientHeight * 0.6));
				const prev = scroller.scrollTop;
				const next = Math.max(0, prev - step);
				if (next === prev) return false;
				scroller.scrollTop = next;
				return true;
			});
			await page.evaluate(
				() =>
					new Promise<void>((resolve) =>
						requestAnimationFrame(() => requestAnimationFrame(() => resolve()))
					)
			);
			if (!moved) break;
		}
		await expect(voicePlayer).toBeVisible();

		const speedBtn = voicePlayer.locator('.speed-btn');
		await expect(speedBtn).toHaveText('1x');
		await speedBtn.click();
		await expect(speedBtn).toHaveText('1.5x');
		await speedBtn.click();
		await expect(speedBtn).toHaveText('2x');
		await speedBtn.click();
		await expect(speedBtn).toHaveText('1x');

		const downloadPromise = page.waitForEvent('download');
		await voicePlayer.getByRole('button', { name: 'Download voice message' }).click();
		const download = await downloadPromise;
		expect(download.suggestedFilename()).toMatch(/^voice-message.*\.(wav|m4a|ogg|webm)$/);
	});

	test('VoicePlayer decodes unsupported WebM Opus via lazy WASM fallback when canPlayType returns empty', async ({
		page
	}) => {
		const consoleErrors: string[] = [];
		page.on('console', (msg) => {
			if (msg.type() === 'error') consoleErrors.push(msg.text());
		});
		page.on('pageerror', (err) => consoleErrors.push(err.message));
		await page.addInitScript(() => {
			// Simulate Safari / WebKit where WebM and Ogg return '' from canPlayType
			const origCanPlayType = HTMLMediaElement.prototype.canPlayType;
			HTMLMediaElement.prototype.canPlayType = function (type: string) {
				if (type.includes('webm') || type.includes('ogg')) {
					return '';
				}
				return origCanPlayType.call(this, type);
			};

			// Build a valid minimal WebM Opus payload with 4 RFC 6716 Opus silence frames
			function buildOpusHead(): Uint8Array {
				const buf = new Uint8Array(19);
				buf.set([0x4f, 0x70, 0x75, 0x73, 0x48, 0x65, 0x61, 0x64], 0);
				buf[8] = 1;
				buf[9] = 1;
				const view = new DataView(buf.buffer);
				view.setUint16(10, 312, true);
				view.setUint32(12, 48000, true);
				return buf;
			}
			function concat(parts: Uint8Array[]): Uint8Array {
				const total = parts.reduce((acc, p) => acc + p.byteLength, 0);
				const out = new Uint8Array(total);
				let off = 0;
				for (const p of parts) {
					out.set(p, off);
					off += p.byteLength;
				}
				return out;
			}
			function ebml(id: number[], payload: Uint8Array): Uint8Array {
				const out = new Uint8Array(id.length + 1 + payload.byteLength);
				out.set(id, 0);
				out[id.length] = 0x80 | payload.byteLength;
				out.set(payload, id.length + 1);
				return out;
			}
			const frame = new Uint8Array([0xf8, 0xff, 0xfe]);
			const ebmlHeader = ebml([0x1a, 0x45, 0xdf, 0xa3], new Uint8Array([0x42, 0x86, 0x81, 0x01]));
			const trackEntry = ebml(
				[0xae],
				concat([
					ebml([0xd7], new Uint8Array([1])),
					ebml([0x86], new TextEncoder().encode('A_OPUS')),
					ebml([0x63, 0xa2], buildOpusHead())
				])
			);
			const tracks = ebml([0x16, 0x54, 0xae, 0x6b], trackEntry);
			const blocks = Array.from({ length: 6 }, (_, i) => {
				const p = new Uint8Array(4 + frame.byteLength);
				p[0] = 0x81;
				p[2] = i * 20;
				p[3] = 0x80;
				p.set(frame, 4);
				return ebml([0xa3], p);
			});
			const cluster = ebml([0x1f, 0x43, 0xb6, 0x75], concat(blocks));
			const segment = ebml([0x18, 0x53, 0x80, 0x67], concat([tracks, cluster]));
			const webmBytes = concat([ebmlHeader, segment]);

			const fakeTrack = { stop: () => {} };
			const fakeStream = { getTracks: () => [fakeTrack] };
			Object.defineProperty(navigator, 'mediaDevices', {
				configurable: true,
				value: { getUserMedia: async () => fakeStream }
			});

			class LegacyWebmMediaRecorder {
				state: 'inactive' | 'recording' | 'paused' = 'inactive';
				mimeType = 'audio/webm;codecs=opus';
				ondataavailable: ((e: { data: Blob }) => void) | null = null;
				onstop: (() => void) | null = null;
				static isTypeSupported(mime: string) {
					return mime === 'audio/webm;codecs=opus';
				}
				start() {
					this.state = 'recording';
				}
				stop() {
					this.state = 'inactive';
					this.ondataavailable?.({
						data: new Blob([webmBytes as BlobPart], { type: this.mimeType })
					});
					this.onstop?.();
				}
			}
			(window as unknown as { MediaRecorder: unknown }).MediaRecorder = LegacyWebmMediaRecorder;
		});

		await bootDemo(page, '/?demo=inbox');

		// Record a legacy WebM Opus clip and stage it in Composer's VoicePlayer
		await page.getByRole('button', { name: 'Record voice message' }).click();
		await page.waitForTimeout(350);
		await page.getByRole('button', { name: 'Stop recording to review' }).click();

		const stagedPlayer = page.locator('.pending-voice .voice-wrapper');
		await expect(stagedPlayer).toBeVisible();

		// Cycle speed to 1.5x before playing through the lazy WASM fallback
		const speedBtn = stagedPlayer.locator('.speed-btn');
		await speedBtn.click();
		await expect(speedBtn).toHaveText('1.5x');

		// Play — must decode via lazy WASM fallback to WAV without surfacing an error
		await stagedPlayer.getByRole('button', { name: 'Play voice message' }).click();
		await page.waitForTimeout(400);
		expect(consoleErrors).toEqual([]);
		await expect(stagedPlayer.locator('.voice-error')).toHaveCount(0);

		// Download should preserve the .webm extension
		const downloadPromise = page.waitForEvent('download');
		await stagedPlayer.getByRole('button', { name: 'Download voice message' }).click();
		const download = await downloadPromise;
		expect(download.suggestedFilename()).toBe('voice-message.webm');
	});

	test('VoicePlayer cancels in-flight fetch, decode, and play on unmount without leaking object URLs or activating fallback', async ({
		page,
		context
	}) => {
		const pageErrors: string[] = [];
		page.on('console', (msg) => {
			if (msg.type() === 'error') pageErrors.push(msg.text());
		});
		page.on('pageerror', (err) => pageErrors.push(err.message));

		// Intercept the lazy Opus fallback module so we can deterministically pause decodeOpusToWav
		await context.route(/voice-opus-fallback/, async (route) => {
			await route.fulfill({
				status: 200,
				contentType: 'application/javascript',
				body: `
					export async function decodeOpusToWav(bytes, mime) {
						const harness = window.__voiceLifecycleHarness;
						if (harness && typeof harness.onDecodeOpus === 'function') {
							return harness.onDecodeOpus(bytes, mime);
						}
						const wav = new Uint8Array([82, 73, 70, 70, 36, 0, 0, 0, 87, 65, 86, 69]);
						return {
							wavBytes: wav,
							blob: new Blob([wav], { type: 'audio/wav' }),
							sampleRate: 48000,
							channels: 1,
							samplesDecoded: 960
						};
					}
				`
			});
		});

		await bootDemo(page, '/?demo=inbox');

		const result = await page.evaluate(async () => {
			const load = (specifier: string) => import(/* @vite-ignore */ specifier);
			const { mount, unmount, flushSync } = (await load(
				'/node_modules/.vite/deps/svelte.js'
			)) as typeof import('svelte');
			const VoicePlayerMod = (await load(
				'/src/lib/components/VoicePlayer.svelte'
			)) as typeof import('../../src/lib/components/VoicePlayer.svelte');
			const VoicePlayer = VoicePlayerMod.default;
			const { __setWorkerFactoryForTests } = (await load(
				'/src/lib/wasm.ts'
			)) as typeof import('#lib/wasm.ts');
			const { mediaCache } = (await load(
				'/src/lib/media-cache.ts'
			)) as typeof import('#lib/media-cache.ts');
			const { createDemoDataset, createDemoWorkerFactory } = (await load(
				'/src/lib/dev/fixtures.ts'
			)) as typeof import('#lib/dev/fixtures.ts');
			mediaCache.clear();

			interface Deferred<T> {
				promise: Promise<T>;
				resolve: (value: T) => void;
				reject: (reason?: unknown) => void;
			}
			function createDeferred<T>(): Deferred<T> {
				let resolve!: (value: T) => void;
				let reject!: (reason?: unknown) => void;
				const promise = new Promise<T>((res, rej) => {
					resolve = res;
					reject = rej;
				});
				return { promise, resolve, reject };
			}

			const flushAsync = async () => {
				for (let i = 0; i < 6; i += 1) {
					await Promise.resolve();
				}
				await new Promise((r) => setTimeout(r, 20));
			};

			const waitFor = async (predicate: () => boolean, label: string) => {
				const deadline = Date.now() + 2000;
				while (!predicate()) {
					if (Date.now() > deadline) {
						throw new Error(`Timed out waiting for ${label}`);
					}
					await new Promise((r) => setTimeout(r, 10));
				}
			};

			// Spy on URL.createObjectURL / URL.revokeObjectURL
			const origCreateObjectURL = URL.createObjectURL.bind(URL);
			const origRevokeObjectURL = URL.revokeObjectURL.bind(URL);
			const createdUrls: string[] = [];
			const revokedUrls: string[] = [];
			let urlSeq = 0;
			URL.createObjectURL = () => {
				urlSeq += 1;
				const u = `blob:voice-test-${urlSeq}`;
				createdUrls.push(u);
				return u;
			};
			URL.revokeObjectURL = (url: string) => {
				revokedUrls.push(url);
			};

			// Spy on window.Audio with controllable canPlayType and play() behavior
			const OrigAudio = window.Audio;
			let forceUnsupportedOpus = false;
			let nextPlayDeferred: Deferred<void> | null = null;
			const playCalls: string[] = [];
			const pauseCalls: string[] = [];

			class FakeAudio {
				src: string;
				preload = '';
				playbackRate = 1;
				duration = 2;
				currentTime = 0;
				ontimeupdate: (() => void) | null = null;
				onloadedmetadata: (() => void) | null = null;
				onended: (() => void) | null = null;
				onerror: (() => void) | null = null;

				constructor(src = '') {
					this.src = src;
				}
				canPlayType(type: string) {
					if (forceUnsupportedOpus && (type.includes('ogg') || type.includes('webm'))) {
						return '';
					}
					return 'probably';
				}
				play() {
					playCalls.push(this.src);
					if (nextPlayDeferred) {
						const d = nextPlayDeferred;
						nextPlayDeferred = null;
						return d.promise;
					}
					return Promise.resolve();
				}
				pause() {
					pauseCalls.push(this.src);
				}
			}
			(window as unknown as { Audio: unknown }).Audio = FakeAudio;

			const fetchDeferreds = new Map<string, Deferred<Uint8Array>>();
			const baseDemoFactory = createDemoWorkerFactory(createDemoDataset());
			__setWorkerFactoryForTests(() => {
				const created = baseDemoFactory();
				const baseWorker = created.worker as unknown as Record<string, unknown>;
				return {
					...created,
					worker: {
						...baseWorker,
						fetchAndDecryptBlob: (blobId: string) => {
							const d = createDeferred<Uint8Array>();
							fetchDeferreds.set(blobId, d);
							return d.promise;
						}
					} as unknown as typeof created.worker
				};
			});

			const decodeState: {
				calls: number;
				deferred: Deferred<{
					wavBytes: Uint8Array;
					blob: Blob;
					sampleRate: number;
					channels: number;
					samplesDecoded: number;
				}> | null;
			} = { calls: 0, deferred: null };

			(window as unknown as Record<string, unknown>).__voiceLifecycleHarness = {
				onDecodeOpus: () => {
					decodeState.calls += 1;
					decodeState.deferred = createDeferred();
					return decodeState.deferred.promise;
				}
			};

			const host = document.createElement('div');
			document.body.appendChild(host);

			try {
				// Case 1: Native path — unmount during slow blob fetch
				forceUnsupportedOpus = false;
				const inst1 = mount(VoicePlayer, {
					target: host,
					props: {
						audio: {
							blobId: 'blob-unmount-native',
							key: [1, 2, 3, 4],
							iv: [5, 6, 7, 8],
							sha256: 'sha-unmount-native',
							contentType: 'audio/mp4',
							size: 16,
							durationMs: 2000,
							waveform: [0.4, 0.8]
						}
					}
				});
				flushSync();
				const playBtn1 = host.querySelector('.play-btn') as HTMLButtonElement;
				playBtn1.click();
				await waitFor(
					() => fetchDeferreds.has('blob-unmount-native'),
					'deferred fetch for blob-unmount-native'
				);
				const fetch1 = fetchDeferreds.get('blob-unmount-native')!;

				await unmount(inst1);
				fetch1.resolve(new Uint8Array([1, 2, 3, 4]));
				await flushAsync();

				const case1 = {
					playCount: playCalls.length,
					createdCount: createdUrls.length,
					unrevokedCount: createdUrls.filter((u) => !revokedUrls.includes(u)).length,
					decodeCalls: decodeState.calls
				};

				// Case 2: Forced Opus fallback — unmount during slow WASM decode
				forceUnsupportedOpus = true;
				const inst2 = mount(VoicePlayer, {
					target: host,
					props: {
						audio: {
							blobId: 'blob-unmount-fallback',
							key: [1, 2, 3, 4],
							iv: [5, 6, 7, 8],
							sha256: 'sha-unmount-fallback',
							contentType: 'audio/ogg;codecs=opus',
							size: 16,
							durationMs: 2000,
							waveform: [0.4, 0.8]
						}
					}
				});
				flushSync();
				const playBtn2 = host.querySelector('.play-btn') as HTMLButtonElement;
				playBtn2.click();
				await waitFor(
					() => fetchDeferreds.has('blob-unmount-fallback'),
					'deferred fetch for blob-unmount-fallback'
				);
				const fetch2 = fetchDeferreds.get('blob-unmount-fallback')!;
				fetch2.resolve(new Uint8Array([0x4f, 0x67, 0x67, 0x53]));
				await waitFor(() => decodeState.deferred !== null, 'deferred decodeOpusToWav call');
				const pendingDecode = decodeState.deferred;
				if (!pendingDecode) throw new Error('Expected deferred decodeOpusToWav call');

				await unmount(inst2);
				const wavBytes = new Uint8Array([82, 73, 70, 70]);
				pendingDecode.resolve({
					wavBytes,
					blob: new Blob([wavBytes], { type: 'audio/wav' }),
					sampleRate: 48000,
					channels: 1,
					samplesDecoded: 960
				});
				await flushAsync();

				const case2 = {
					playCount: playCalls.length,
					createdCount: createdUrls.length,
					unrevokedCount: createdUrls.filter((u) => !revokedUrls.includes(u)).length,
					decodeCalls: decodeState.calls
				};

				// Case 3: Native play() rejects after unmount — must NOT activate fallback
				forceUnsupportedOpus = false;
				const pendingPlay = createDeferred<void>();
				nextPlayDeferred = pendingPlay;
				const inst3 = mount(VoicePlayer, {
					target: host,
					props: {
						audio: {
							blobId: 'blob-unmount-play-reject',
							key: [1, 2, 3, 4],
							iv: [5, 6, 7, 8],
							sha256: 'sha-unmount-play-reject',
							contentType: 'audio/ogg;codecs=opus',
							size: 16,
							durationMs: 2000,
							waveform: [0.4, 0.8]
						}
					}
				});
				flushSync();
				const playBtn3 = host.querySelector('.play-btn') as HTMLButtonElement;
				playBtn3.click();
				await waitFor(
					() => fetchDeferreds.has('blob-unmount-play-reject'),
					'deferred fetch for blob-unmount-play-reject'
				);
				const fetch3 = fetchDeferreds.get('blob-unmount-play-reject')!;
				fetch3.resolve(new Uint8Array([0x4f, 0x67, 0x67, 0x53]));
				await flushAsync();

				const decodeCallsBeforeUnmount = decodeState.calls;
				await unmount(inst3);
				pendingPlay.reject(new DOMException('Playback aborted', 'AbortError'));
				await flushAsync();

				const unrevokedAfterUnmount = createdUrls.filter((u) => !revokedUrls.includes(u));
				const allRetainedOwnedByCache = unrevokedAfterUnmount.every((u) => mediaCache.ownsUrl(u));
				mediaCache.clear();
				const unrevokedAfterCacheClear = createdUrls.filter((u) => !revokedUrls.includes(u)).length;

				const case3 = {
					decodeCallsDelta: decodeState.calls - decodeCallsBeforeUnmount,
					allRetainedOwnedByCache,
					unrevokedAfterCacheClear
				};

				return { case1, case2, case3 };
			} finally {
				mediaCache.clear();
				host.remove();
				URL.createObjectURL = origCreateObjectURL;
				URL.revokeObjectURL = origRevokeObjectURL;
				(window as unknown as { Audio: unknown }).Audio = OrigAudio;
				delete (window as unknown as Record<string, unknown>).__voiceLifecycleHarness;
			}
		});

		expect(pageErrors).toEqual([]);
		expect(result.case1).toEqual({
			playCount: 0,
			createdCount: 0,
			unrevokedCount: 0,
			decodeCalls: 0
		});
		expect(result.case2).toEqual({
			playCount: 0,
			createdCount: 0,
			unrevokedCount: 0,
			decodeCalls: 1
		});
		expect(result.case3).toEqual({
			decodeCallsDelta: 0,
			allRetainedOwnedByCache: true,
			unrevokedAfterCacheClear: 0
		});
	});

	test('VoicePlayer discards superseded attachment work on prop replacement and plays/downloads current attachment', async ({
		page,
		context
	}) => {
		await context.route(/voice-opus-fallback/, async (route) => {
			await route.fulfill({
				status: 200,
				contentType: 'application/javascript',
				body: `
					export async function decodeOpusToWav(bytes, mime) {
						const harness = window.__voiceReplaceHarness;
						if (harness && typeof harness.onDecodeOpus === 'function') {
							return harness.onDecodeOpus(bytes, mime);
						}
						throw new Error('Unexpected decodeOpusToWav call');
					}
				`
			});
		});

		await bootDemo(page, '/?demo=inbox');

		const result = await page.evaluate(async () => {
			const load = (specifier: string) => import(/* @vite-ignore */ specifier);
			const { mount, unmount, flushSync } = (await load(
				'/node_modules/.vite/deps/svelte.js'
			)) as typeof import('svelte');
			const { writable, fromStore } = (await load(
				'/node_modules/.vite/deps/svelte_store.js'
			)) as typeof import('svelte/store');
			const VoicePlayerMod = (await load(
				'/src/lib/components/VoicePlayer.svelte'
			)) as typeof import('../../src/lib/components/VoicePlayer.svelte');
			const VoicePlayer = VoicePlayerMod.default;
			const { __setWorkerFactoryForTests } = (await load(
				'/src/lib/wasm.ts'
			)) as typeof import('#lib/wasm.ts');
			const { mediaCache } = (await load(
				'/src/lib/media-cache.ts'
			)) as typeof import('#lib/media-cache.ts');
			const { createDemoDataset, createDemoWorkerFactory } = (await load(
				'/src/lib/dev/fixtures.ts'
			)) as typeof import('#lib/dev/fixtures.ts');
			mediaCache.clear();

			interface Deferred<T> {
				promise: Promise<T>;
				resolve: (value: T) => void;
				reject: (reason?: unknown) => void;
			}
			function createDeferred<T>(): Deferred<T> {
				let resolve!: (value: T) => void;
				let reject!: (reason?: unknown) => void;
				const promise = new Promise<T>((res, rej) => {
					resolve = res;
					reject = rej;
				});
				return { promise, resolve, reject };
			}

			const flushAsync = async () => {
				for (let i = 0; i < 6; i += 1) {
					await Promise.resolve();
				}
				await new Promise((r) => setTimeout(r, 20));
			};

			const waitFor = async (predicate: () => boolean, label: string) => {
				const deadline = Date.now() + 2000;
				while (!predicate()) {
					if (Date.now() > deadline) {
						throw new Error(`Timed out waiting for ${label}`);
					}
					await new Promise((r) => setTimeout(r, 10));
				}
			};

			const origCreateObjectURL = URL.createObjectURL.bind(URL);
			const origRevokeObjectURL = URL.revokeObjectURL.bind(URL);
			const urlToBytes = new Map<string, number[]>();
			const revokedUrls: string[] = [];
			let urlSeq = 0;

			URL.createObjectURL = (blob: Blob | MediaSource) => {
				urlSeq += 1;
				const u = `blob:replace-test-${urlSeq}`;
				if (blob instanceof Blob) {
					void blob.arrayBuffer().then((buf) => {
						urlToBytes.set(u, Array.from(new Uint8Array(buf)));
					});
				}
				return u;
			};
			URL.revokeObjectURL = (url: string) => {
				revokedUrls.push(url);
			};

			// Intercept anchor downloads to inspect exact filename and blob URL without browser download dialog
			const downloads: Array<{ filename: string; href: string }> = [];
			const origAnchorClick = HTMLAnchorElement.prototype.click;
			HTMLAnchorElement.prototype.click = function () {
				downloads.push({ filename: this.download, href: this.href });
			};

			const OrigAudio = window.Audio;
			const playCalls: string[] = [];
			class FakeAudio {
				src: string;
				preload = '';
				playbackRate = 1;
				duration = 2;
				currentTime = 0;
				ontimeupdate: (() => void) | null = null;
				onloadedmetadata: (() => void) | null = null;
				onended: (() => void) | null = null;
				onerror: (() => void) | null = null;

				constructor(src = '') {
					this.src = src;
				}
				canPlayType(type: string) {
					// Force fallback on attachment A (ogg), native on attachment B (mp4)
					return type.includes('ogg') ? '' : 'probably';
				}
				play() {
					playCalls.push(this.src);
					return Promise.resolve();
				}
				pause() {}
			}
			(window as unknown as { Audio: unknown }).Audio = FakeAudio;

			const fetchDeferreds = new Map<string, Deferred<Uint8Array>>();
			const baseDemoFactory = createDemoWorkerFactory(createDemoDataset());
			__setWorkerFactoryForTests(() => {
				const created = baseDemoFactory();
				const baseWorker = created.worker as unknown as Record<string, unknown>;
				return {
					...created,
					worker: {
						...baseWorker,
						fetchAndDecryptBlob: (blobId: string) => {
							const d = createDeferred<Uint8Array>();
							fetchDeferreds.set(blobId, d);
							return d.promise;
						}
					} as unknown as typeof created.worker
				};
			});

			const decodeState: {
				deferred: Deferred<{
					wavBytes: Uint8Array;
					blob: Blob;
					sampleRate: number;
					channels: number;
					samplesDecoded: number;
				}> | null;
			} = { deferred: null };

			(window as unknown as Record<string, unknown>).__voiceReplaceHarness = {
				onDecodeOpus: () => {
					decodeState.deferred = createDeferred();
					return decodeState.deferred.promise;
				}
			};

			const attachmentA = {
				blobId: 'blob-attachment-a',
				key: [1, 1, 1, 1],
				iv: [2, 2, 2, 2],
				sha256: 'sha-a',
				contentType: 'audio/ogg;codecs=opus',
				size: 4,
				durationMs: 2000,
				waveform: [0.3, 0.7]
			};
			const attachmentB = {
				blobId: 'blob-attachment-b',
				key: [3, 3, 3, 3],
				iv: [4, 4, 4, 4],
				sha256: 'sha-b',
				contentType: 'audio/mp4',
				size: 4,
				durationMs: 3000,
				waveform: [0.8, 0.2]
			};
			const attachmentC = {
				blobId: 'clip-c-final',
				key: [5, 5, 5, 5],
				iv: [6, 6, 6, 6],
				sha256: 'sha-c',
				contentType: 'audio/mp4',
				size: 4,
				durationMs: 4000,
				waveform: [0.6, 0.9]
			};

			const audioStore = writable(attachmentA);
			const reactiveAudio = fromStore(audioStore);

			const host = document.createElement('div');
			document.body.appendChild(host);

			const instance = mount(VoicePlayer, {
				target: host,
				props: {
					get audio() {
						return reactiveAudio.current;
					}
				}
			});
			flushSync();

			try {
				const playBtn = () => host.querySelector('.play-btn') as HTMLButtonElement;
				const downloadBtn = () => host.querySelector('.download-btn') as HTMLButtonElement;

				// Step 1: Start playback on attachment A (enters fallback decode)
				playBtn().click();
				await waitFor(() => fetchDeferreds.has('blob-attachment-a'), 'fetch for attachment A');
				const fetchA = fetchDeferreds.get('blob-attachment-a')!;
				fetchA.resolve(new Uint8Array([0xaa, 0xaa, 0xaa, 0xaa]));
				await waitFor(() => decodeState.deferred !== null, 'fallback decode for attachment A');
				const pendingDecodeA = decodeState.deferred;
				if (!pendingDecodeA) throw new Error('Expected fallback decode for attachment A');

				// Replace attachment A with attachment B while A's decode is still pending
				audioStore.set(attachmentB);
				flushSync();

				// Resolve attachment A's stale decode late — must be ignored completely
				const staleWav = new Uint8Array([0xaa, 0x01, 0x02, 0x03]);
				pendingDecodeA.resolve({
					wavBytes: staleWav,
					blob: new Blob([staleWav], { type: 'audio/wav' }),
					sampleRate: 48000,
					channels: 1,
					samplesDecoded: 960
				});
				await flushAsync();

				const playsAfterStaleDecode = playCalls.length;

				// Step 2: Start BOTH playback and download on attachment B (native slow fetch),
				// then replace with attachment C before B's fetch completes
				playBtn().click();
				downloadBtn().click();
				await waitFor(() => fetchDeferreds.has('blob-attachment-b'), 'fetch for attachment B');
				const fetchB = fetchDeferreds.get('blob-attachment-b')!;

				audioStore.set(attachmentC);
				flushSync();

				// Resolve attachment B's stale fetch late — must NOT play or download B
				fetchB.resolve(new Uint8Array([0xbb, 0xbb, 0xbb, 0xbb]));
				await flushAsync();

				const playsAfterStaleFetch = playCalls.length;
				const downloadsAfterStaleFetch = downloads.length;

				// Step 3: Play and download attachment C — must use C's bytes and filename
				playBtn().click();
				await waitFor(() => fetchDeferreds.has('clip-c-final'), 'fetch for attachment C');
				const fetchC = fetchDeferreds.get('clip-c-final')!;
				const bytesC = new Uint8Array([0xcc, 0xcc, 0xcc, 0xcc]);
				fetchC.resolve(bytesC);
				await flushAsync();

				downloadBtn().click();
				await flushAsync();

				const playedUrl = playCalls[0] ?? '';
				const playedBytes = urlToBytes.get(playedUrl) ?? [];
				const downloaded = downloads[0] ?? null;
				const downloadedBytes = downloaded ? (urlToBytes.get(downloaded.href) ?? []) : [];

				await unmount(instance);
				await flushAsync();

				const playedUrlOwnedByCache = mediaCache.ownsUrl(playedUrl);
				const playedUrlRevokedOnUnmount = revokedUrls.includes(playedUrl);
				mediaCache.clear();
				const playedUrlRevokedOnCacheClear = revokedUrls.includes(playedUrl);

				return {
					playsAfterStaleDecode,
					playsAfterStaleFetch,
					downloadsAfterStaleFetch,
					playCount: playCalls.length,
					playedBytes,
					playedUrlOwnedByCache,
					playedUrlRevokedOnUnmount,
					playedUrlRevokedOnCacheClear,
					downloadCount: downloads.length,
					downloadFilename: downloaded?.filename ?? '',
					downloadedBytes
				};
			} finally {
				mediaCache.clear();
				host.remove();
				URL.createObjectURL = origCreateObjectURL;
				URL.revokeObjectURL = origRevokeObjectURL;
				HTMLAnchorElement.prototype.click = origAnchorClick;
				(window as unknown as { Audio: unknown }).Audio = OrigAudio;
				delete (window as unknown as Record<string, unknown>).__voiceReplaceHarness;
			}
		});

		expect(result.playsAfterStaleDecode).toBe(0);
		expect(result.playsAfterStaleFetch).toBe(0);
		expect(result.downloadsAfterStaleFetch).toBe(0);
		expect(result.playCount).toBe(1);
		expect(result.playedBytes).toEqual([0xcc, 0xcc, 0xcc, 0xcc]);
		expect(result.playedUrlOwnedByCache).toBe(true);
		expect(result.playedUrlRevokedOnUnmount).toBe(false);
		expect(result.playedUrlRevokedOnCacheClear).toBe(true);
		expect(result.downloadCount).toBe(1);
		expect(result.downloadFilename).toBe('voice-message-clip-c-final.m4a');
		expect(result.downloadedBytes).toEqual([0xcc, 0xcc, 0xcc, 0xcc]);
	});
});
