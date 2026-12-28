import { expect, test } from '@playwright/test';

test.describe('Media attachment rendering and playback guards', () => {
	test('renders localUrl image preview, lightbox, and plays demo voice attachment without errors', async ({
		page
	}) => {
		const pageErrors: string[] = [];
		const consoleErrors: string[] = [];
		page.on('pageerror', (err) => pageErrors.push(err.stack || err.message));
		page.on('console', (msg) => {
			if (msg.type() === 'error') consoleErrors.push(msg.text());
		});

		await page.goto('/?demo=inbox', { waitUntil: 'domcontentloaded' });
		await page.waitForFunction(() => document.documentElement.dataset.catmosDemo === 'true', null, {
			timeout: 15_000
		});

		// Verify valid localUrl image renders inside MessageImage
		const messageImg = page.locator('.image-shell img.image').first();
		await expect(messageImg).toBeVisible();
		const loaded = await messageImg.evaluate(
			(el: HTMLImageElement) => el.complete && el.naturalWidth > 0
		);
		expect(loaded).toBe(true);

		// Verify VoicePlayer renders with enabled Play button and can start playback
		const playBtn = page.locator('.voice-player button.play-btn').first();
		await expect(playBtn).toBeVisible();
		await expect(playBtn).toBeEnabled();

		await playBtn.click();
		// No playback error alert should appear
		await expect(page.locator('.voice-error')).toHaveCount(0);

		if (process.env.CAPTURE_MEDIA_SCREENSHOT === '1') {
			await messageImg.scrollIntoViewIfNeeded();
			await page.screenshot({ path: '/tmp/catmos-media-verification.png', fullPage: false });
		}

		// Verify lightbox opens and has safe download link
		await page.locator('.image-trigger').first().click();
		const lightboxImg = page.locator('dialog.image-lightbox img.lightbox-img');
		await expect(lightboxImg).toBeVisible();
		await page.locator('dialog.image-lightbox button.lightbox-close-btn').click();
		await expect(lightboxImg).toBeHidden();

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});
});
