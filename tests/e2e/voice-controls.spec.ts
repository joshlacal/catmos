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
});
