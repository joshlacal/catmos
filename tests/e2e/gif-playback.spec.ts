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
});
