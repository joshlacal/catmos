import { expect, test, type Page } from '@playwright/test';
import { DEMO_GIF_WEBM_BASE64 } from '../../src/lib/dev/fixtures.ts';

type CspViolation = {
	violatedDirective: string;
	effectiveDirective: string;
	blockedURI: string;
};

const TINY_WEBM_BYTES = Buffer.from(DEMO_GIF_WEBM_BASE64, 'base64');

async function installCspRecorder(page: Page): Promise<void> {
	await page.addInitScript(() => {
		(window as unknown as Record<string, unknown>).__catmosCspViolations = [];
		document.addEventListener('securitypolicyviolation', (event) => {
			const list = (window as unknown as Record<string, unknown[]>).__catmosCspViolations;
			list.push({
				violatedDirective: event.violatedDirective,
				effectiveDirective: event.effectiveDirective,
				blockedURI: event.blockedURI
			});
		});
	});
}

async function getCspViolations(page: Page): Promise<CspViolation[]> {
	return page.evaluate(
		() => (window as unknown as Record<string, CspViolation[]>).__catmosCspViolations ?? []
	);
}

async function bootOfflineInbox(
	page: Page,
	query: string,
	customRoute?: (
		url: string
	) => { status: number; headers?: Record<string, string>; body: Buffer | string } | null
): Promise<{ pageErrors: string[]; consoleErrors: string[] }> {
	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];

	await installCspRecorder(page);

	page.on('pageerror', (err) => {
		pageErrors.push(err.stack || err.message);
	});
	page.on('console', (msg) => {
		if (msg.type() === 'error') {
			consoleErrors.push(msg.text());
		}
	});

	await page.route('**/*', (route) => {
		const url = route.request().url();
		if (customRoute) {
			const matched = customRoute(url);
			if (matched) {
				return route.fulfill(matched);
			}
		}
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

	return { pageErrors, consoleErrors };
}

test.describe('GIF embed CSP-compliant playback, keyboard toggle, and fallback', () => {
	test('pauses and resumes approved data:video GIF playback with the keyboard without CSP violations', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootOfflineInbox(page, '/?demo=inbox');

		const video = page.locator('video.gif-embed').first();
		const toggle = page.locator('button.gif-toggle').first();

		await expect(video).toBeVisible();
		await expect(toggle).toBeVisible();

		// Wait until the video has decoded and is actively playing
		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && !el.paused && el.readyState >= 2);
		});

		await expect(toggle).toHaveAttribute('aria-pressed', 'false');
		await expect(toggle).toHaveAttribute('aria-label', /^Pause /);

		// Focus toggle and pause playback using the keyboard (Enter)
		await toggle.focus();
		await expect(toggle).toBeFocused();
		await page.keyboard.press('Enter');

		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && el.paused);
		});
		await expect(toggle).toHaveAttribute('aria-pressed', 'true');
		await expect(toggle).toHaveAttribute('aria-label', /^Play /);

		// Resume playback using the keyboard (Space)
		await page.keyboard.press('Space');

		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && !el.paused);
		});
		await expect(toggle).toHaveAttribute('aria-pressed', 'false');
		await expect(toggle).toHaveAttribute('aria-label', /^Pause /);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('resolves a locally intercepted HTTPS mp4_url fixture to blob: under media-src and toggles playback via keyboard', async ({
		page
	}) => {
		const fixtureUrl = 'https://media.tenor.com/catmos-offline-fixture.webm';
		const { pageErrors, consoleErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(fixtureUrl)}`,
			(url) => {
				if (url === fixtureUrl) {
					return {
						status: 200,
						headers: {
							'Content-Type': 'video/webm',
							'Access-Control-Allow-Origin': '*'
						},
						body: TINY_WEBM_BYTES
					};
				}
				return null;
			}
		);

		const video = page.locator('video.gif-embed').first();
		const toggle = page.locator('button.gif-toggle').first();

		await expect(video).toBeVisible();
		await expect(toggle).toBeVisible();

		// Confirm <video src> is an approved blob: URL (never raw https://) and is actively playing
		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && el.src.startsWith('blob:') && !el.paused && el.readyState >= 2);
		});

		await expect(toggle).toHaveAttribute('aria-pressed', 'false');

		// Pause with keyboard
		await toggle.focus();
		await expect(toggle).toBeFocused();
		await page.keyboard.press('Enter');

		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && el.paused);
		});
		await expect(toggle).toHaveAttribute('aria-pressed', 'true');
		await expect(toggle).toHaveAttribute('aria-label', /^Play /);

		// Resume with keyboard
		await page.keyboard.press('Enter');

		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && !el.paused);
		});
		await expect(toggle).toHaveAttribute('aria-pressed', 'false');
		await expect(toggle).toHaveAttribute('aria-label', /^Pause /);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('shows an accessible unavailable-media fallback when GIF media cannot be loaded', async ({
		page
	}) => {
		const missingUrl = 'https://media.tenor.com/missing-fixture.mp4';
		const { pageErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(missingUrl)}`,
			(url) => {
				if (url === missingUrl) {
					return {
						status: 404,
						headers: {
							'Content-Type': 'text/plain',
							'Access-Control-Allow-Origin': '*'
						},
						body: 'Not Found'
					};
				}
				return null;
			}
		);

		const fallback = page.locator('.gif-fallback').first();
		await expect(fallback).toBeVisible();
		await expect(fallback).toContainText('GIF unavailable');
		await expect(fallback).toContainText('Epoch sync celebration');
		await expect(page.locator('video.gif-embed')).toHaveCount(0);
		await expect(page.locator('button.gif-toggle')).toHaveCount(0);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
	});

	test('shows unavailable-media fallback immediately for unsupported URL schemes without CSP violations', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent('http://insecure.example/clip.mp4')}`
		);

		const fallback = page.locator('.gif-fallback').first();
		await expect(fallback).toBeVisible();
		await expect(fallback).toContainText('GIF unavailable');
		await expect(page.locator('video.gif-embed')).toHaveCount(0);
		await expect(page.locator('button.gif-toggle')).toHaveCount(0);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('blocks automatic fetch for unrecognized public HTTPS hosts and loads only after clicking Load GIF', async ({
		page
	}) => {
		const externalUrl = 'https://cdn.example.com/catmos-external-fixture.webm';
		let fetchCount = 0;

		const { pageErrors, consoleErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(externalUrl)}`,
			(url) => {
				if (url === externalUrl) {
					fetchCount += 1;
					return {
						status: 200,
						headers: {
							'Content-Type': 'video/webm',
							'Access-Control-Allow-Origin': '*'
						},
						body: TINY_WEBM_BYTES
					};
				}
				return null;
			}
		);

		const card = page.locator('.gif-click-to-load').first();
		const loadBtn = page.locator('button.gif-load-btn').first();

		await expect(card).toBeVisible();
		await expect(card).toContainText('cdn.example.com');
		await expect(loadBtn).toBeVisible();
		await expect(page.locator('video.gif-embed')).toHaveCount(0);
		expect(fetchCount).toBe(0);

		await loadBtn.click();

		const video = page.locator('video.gif-embed').first();
		await expect(video).toBeVisible();
		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && el.src.startsWith('blob:') && !el.paused && el.readyState >= 2);
		});
		expect(fetchCount).toBe(1);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('rejects private/loopback HTTPS GIF URLs with zero requests and no load button', async ({
		page
	}) => {
		const loopbackUrl = 'https://127.0.0.1/probe.mp4';
		let fetchCount = 0;

		const { pageErrors, consoleErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(loopbackUrl)}`,
			(url) => {
				if (url === loopbackUrl) {
					fetchCount += 1;
				}
				return null;
			}
		);

		const fallback = page.locator('.gif-fallback').first();
		await expect(fallback).toBeVisible();
		await expect(fallback).toContainText('GIF unavailable');
		await expect(page.locator('.gif-click-to-load')).toHaveCount(0);
		await expect(page.locator('button.gif-load-btn')).toHaveCount(0);
		await expect(page.locator('video.gif-embed')).toHaveCount(0);
		expect(fetchCount).toBe(0);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('fails closed on HTTP 3xx redirects and non-video MIME responses', async ({ page }) => {
		const redirectUrl = 'https://media.tenor.com/redirect-fixture.webm';
		const { pageErrors: redirectPageErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(redirectUrl)}`,
			(url) => {
				if (url === redirectUrl) {
					return {
						status: 302,
						headers: {
							Location: 'https://cdn.example.com/final.webm',
							'Access-Control-Allow-Origin': '*'
						},
						body: ''
					};
				}
				return null;
			}
		);

		await expect(page.locator('.gif-fallback').first()).toBeVisible();
		await expect(page.locator('video.gif-embed')).toHaveCount(0);
		expect(redirectPageErrors).toEqual([]);

		const octetUrl = 'https://media.tenor.com/octet-fixture.webm';
		const { pageErrors: mimePageErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(octetUrl)}`,
			(url) => {
				if (url === octetUrl) {
					return {
						status: 200,
						headers: {
							'Content-Type': 'application/octet-stream',
							'Access-Control-Allow-Origin': '*'
						},
						body: TINY_WEBM_BYTES
					};
				}
				return null;
			}
		);

		await expect(page.locator('.gif-fallback').first()).toBeVisible();
		await expect(page.locator('video.gif-embed')).toHaveCount(0);
		expect(mimePageErrors).toEqual([]);
	});

	test('honors requireClickToLoadGifs preference even for allowlisted GIF CDN hosts', async ({
		page
	}) => {
		const tenorUrl = 'https://media.tenor.com/pref-click-to-load.webm';
		let fetchCount = 0;

		await page.addInitScript(() => {
			localStorage.setItem(
				'catmos-prefs',
				JSON.stringify({
					scheme: 'system',
					accent: 'catbird',
					contrast: 'system',
					density: 'comfortable',
					pinnedByDid: {},
					mutedByDid: {},
					notificationsEnabled: true,
					notificationPreviews: true,
					requireClickToLoadGifs: true
				})
			);
		});

		const { pageErrors, consoleErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(tenorUrl)}`,
			(url) => {
				if (url === tenorUrl) {
					fetchCount += 1;
					return {
						status: 200,
						headers: {
							'Content-Type': 'video/webm',
							'Access-Control-Allow-Origin': '*'
						},
						body: TINY_WEBM_BYTES
					};
				}
				return null;
			}
		);

		const card = page.locator('.gif-click-to-load').first();
		const loadBtn = page.locator('button.gif-load-btn').first();
		await expect(card).toBeVisible();
		await expect(card).toContainText('media.tenor.com');
		expect(fetchCount).toBe(0);

		await loadBtn.click();
		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && el.src.startsWith('blob:') && !el.paused && el.readyState >= 2);
		});
		expect(fetchCount).toBe(1);

		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('shows unavailable state on desktop for origins outside desktop connect-src with zero requests and no load button', async ({
		page
	}) => {
		for (const externalUrl of [
			'https://media.tenor.com/desktop-blocked-fixture.webm',
			'https://cdn.example.com/desktop-blocked-public.webm'
		]) {
			let fetchCount = 0;
			const { pageErrors, consoleErrors } = await bootOfflineInbox(
				page,
				`/?demo=inbox&runtime=desktop&gifUrl=${encodeURIComponent(externalUrl)}`,
				(url) => {
					if (url === externalUrl) {
						fetchCount += 1;
					}
					return null;
				}
			);

			const fallback = page.locator('.gif-fallback').first();
			await expect(fallback).toBeVisible();
			await expect(fallback).toContainText('GIF unavailable');
			await expect(page.locator('.gif-click-to-load')).toHaveCount(0);
			await expect(page.locator('button.gif-load-btn')).toHaveCount(0);
			await expect(page.locator('video.gif-embed')).toHaveCount(0);
			expect(fetchCount).toBe(0);

			expect(await getCspViolations(page)).toEqual([]);
			expect(pageErrors).toEqual([]);
			expect(consoleErrors).toEqual([]);
		}

		// Local data:video fixture still plays normally on desktop
		const { pageErrors, consoleErrors } = await bootOfflineInbox(
			page,
			'/?demo=inbox&runtime=desktop'
		);
		const video = page.locator('video.gif-embed').first();
		await expect(video).toBeVisible();
		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && !el.paused && el.readyState >= 2);
		});
		expect(await getCspViolations(page)).toEqual([]);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('streams bounded GIF media without Content-Length and aborts oversized streams mid-read', async ({
		page
	}) => {
		const validStreamUrl = 'https://media.tenor.com/bounded-stream-ok.webm';
		const webmBase64 = DEMO_GIF_WEBM_BASE64;

		await page.addInitScript(
			({ targetUrl, base64Data }) => {
				const origFetch = window.fetch.bind(window);
				window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
					const reqUrl =
						typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
					if (reqUrl === targetUrl) {
						const bin = atob(base64Data);
						const bytes = new Uint8Array(bin.length);
						for (let i = 0; i < bin.length; i += 1) {
							bytes[i] = bin.charCodeAt(i);
						}
						const mid = Math.floor(bytes.length / 2);
						const stream = new ReadableStream<Uint8Array>({
							start(controller) {
								controller.enqueue(bytes.slice(0, mid));
								controller.enqueue(bytes.slice(mid));
								controller.close();
							}
						});
						return new Response(stream, {
							status: 200,
							headers: { 'Content-Type': 'video/webm' }
						});
					}
					return origFetch(input, init);
				};
			},
			{ targetUrl: validStreamUrl, base64Data: webmBase64 }
		);

		const { pageErrors: okPageErrors, consoleErrors: okConsoleErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(validStreamUrl)}`
		);

		const video = page.locator('video.gif-embed').first();
		await expect(video).toBeVisible();
		await page.waitForFunction(() => {
			const el = document.querySelector<HTMLVideoElement>('video.gif-embed');
			return Boolean(el && el.src.startsWith('blob:') && !el.paused && el.readyState >= 2);
		});
		expect(await getCspViolations(page)).toEqual([]);
		expect(okPageErrors).toEqual([]);
		expect(okConsoleErrors).toEqual([]);

		// Now verify an oversized stream without Content-Length cancels mid-read and falls back
		const oversizedStreamUrl = 'https://media.tenor.com/oversized-stream.webm';
		await page.addInitScript(
			({ targetUrl }) => {
				const state = { chunksPulled: 0, cancelled: false, aborted: false };
				(window as unknown as Record<string, unknown>).__catmosOversizedStreamState = state;
				const origFetch = window.fetch.bind(window);
				window.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
					const reqUrl =
						typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
					if (reqUrl === targetUrl) {
						init?.signal?.addEventListener('abort', () => {
							state.aborted = true;
						});
						const oneMiB = new Uint8Array(1024 * 1024);
						const stream = new ReadableStream<Uint8Array>({
							pull(controller) {
								state.chunksPulled += 1;
								if (state.chunksPulled > 64) {
									controller.close();
									return;
								}
								controller.enqueue(oneMiB);
							},
							cancel() {
								state.cancelled = true;
							}
						});
						return new Response(stream, {
							status: 200,
							headers: { 'Content-Type': 'video/webm' }
						});
					}
					return origFetch(input, init);
				};
			},
			{ targetUrl: oversizedStreamUrl }
		);

		const { pageErrors: overPageErrors } = await bootOfflineInbox(
			page,
			`/?demo=inbox&gifUrl=${encodeURIComponent(oversizedStreamUrl)}`
		);

		const fallback = page.locator('.gif-fallback').first();
		await expect(fallback).toBeVisible();
		await expect(fallback).toContainText('GIF unavailable');
		await expect(page.locator('video.gif-embed')).toHaveCount(0);

		const streamState = await page.evaluate(
			() =>
				(
					window as unknown as Record<
						string,
						{ chunksPulled: number; cancelled: boolean; aborted: boolean }
					>
				).__catmosOversizedStreamState
		);
		expect(streamState.cancelled).toBe(true);
		expect(streamState.aborted).toBe(true);
		expect(streamState.chunksPulled).toBeGreaterThanOrEqual(26);
		expect(streamState.chunksPulled).toBeLessThan(64);

		expect(await getCspViolations(page)).toEqual([]);
		expect(overPageErrors).toEqual([]);
	});
});
