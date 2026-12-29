import { expect, test, type Locator, type Page } from '@playwright/test';

async function settleFrames(page: Page, count = 3): Promise<void> {
	await page.evaluate(
		(n) =>
			new Promise<void>((resolve) => {
				let remaining = n;
				const step = () => {
					remaining -= 1;
					if (remaining <= 0) resolve();
					else requestAnimationFrame(step);
				};
				requestAnimationFrame(step);
			}),
		count
	);
}

async function scrollMessageListUntilMounted(
	page: Page,
	target: Locator,
	direction: 'up' | 'down'
): Promise<void> {
	for (let attempt = 0; attempt < 25; attempt += 1) {
		if ((await target.count()) > 0) {
			await target.scrollIntoViewIfNeeded();
			return;
		}
		const moved = await page.evaluate((dir) => {
			const scroller = document.querySelector<HTMLElement>('.message-list');
			if (!scroller) return false;
			const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
			const step = Math.max(180, Math.floor(scroller.clientHeight * 0.6));
			const prev = scroller.scrollTop;
			const next = dir === 'up' ? Math.max(0, prev - step) : Math.min(maxScroll, prev + step);
			if (next === prev) return false;
			scroller.scrollTop = next;
			return true;
		}, direction);
		await settleFrames(page, 3);
		if (!moved) break;
	}
}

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

		// Scroll upward through the virtualized MessageList until the voice message (msg-eng-204) mounts
		const playBtn = page.locator('.voice-player button.play-btn').first();
		await scrollMessageListUntilMounted(page, playBtn, 'up');

		// Verify VoicePlayer renders with enabled Play button and can start playback
		await expect(playBtn).toBeVisible();
		await expect(playBtn).toBeEnabled();

		await playBtn.click();
		// No playback error alert should appear
		await expect(page.locator('.voice-error')).toHaveCount(0);

		// Scroll back down if needed so the image trigger is mounted before lightbox checks
		const imageTrigger = page.locator('.image-trigger').first();
		await scrollMessageListUntilMounted(page, imageTrigger, 'down');

		if (process.env.CAPTURE_MEDIA_SCREENSHOT === '1') {
			await messageImg.scrollIntoViewIfNeeded();
			await page.screenshot({ path: '/tmp/catmos-media-verification.png', fullPage: false });
		}

		// Verify lightbox opens and closes cleanly
		await expect(imageTrigger).toBeVisible();
		await imageTrigger.click();
		const lightboxImg = page.locator('dialog.image-lightbox img.lightbox-img');
		await expect(lightboxImg).toBeVisible();
		await page.locator('dialog.image-lightbox button.lightbox-close-btn').click();
		await expect(lightboxImg).toBeHidden();

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});
});
