import { expect, test, type Page } from '@playwright/test';

async function bootDemo(
	page: Page,
	query: string
): Promise<{
	pageErrors: string[];
	consoleErrors: string[];
}> {
	const pageErrors: string[] = [];
	const consoleErrors: string[] = [];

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

async function settleFrames(page: Page, count = 4): Promise<void> {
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

async function measureWindowHeightAt(
	page: Page,
	targetScrollTop: number
): Promise<{
	scrollTop: number;
	maxScroll: number;
	windowHeight: number;
	paddingTop: number;
	paddingBottom: number;
	rowCount: number;
}> {
	await page.evaluate((top) => {
		const scroller = document.querySelector<HTMLElement>('.message-list');
		if (!scroller) throw new Error('Missing .message-list');
		scroller.scrollTop = top;
	}, targetScrollTop);
	await settleFrames(page, 4);

	return page.evaluate(() => {
		const scroller = document.querySelector<HTMLElement>('.message-list');
		const win = document.querySelector<HTMLElement>('.messages-window');
		if (!scroller || !win) throw new Error('Missing message list elements');
		const styles = getComputedStyle(win);
		return {
			scrollTop: scroller.scrollTop,
			maxScroll: Math.max(0, scroller.scrollHeight - scroller.clientHeight),
			windowHeight: win.getBoundingClientRect().height,
			paddingTop: Number.parseFloat(styles.paddingTop) || 0,
			paddingBottom: Number.parseFloat(styles.paddingBottom) || 0,
			rowCount: win.querySelectorAll('.virtual-row').length
		};
	});
}

test.describe('MessageList virtual window geometry & scroll anchoring', () => {
	for (const { density, expectedGap } of [
		{ density: 'comfortable', expectedGap: '3px' },
		{ density: 'compact', expectedGap: '2px' }
	] as const) {
		test(`keeps constant total height and scroll anchor at ${density} density including after loading earlier messages`, async ({
			page
		}) => {
			// Compact viewport height so the thread overflows and exercises virtual windowing
			await page.setViewportSize({ width: 1280, height: 420 });

			const { pageErrors, consoleErrors } = await bootDemo(page, `/?demo=inbox&density=${density}`);

			const messagesWindow = page.locator('.messages-window');
			await expect(messagesWindow).toBeVisible();
			await settleFrames(page, 6);

			const resolvedGap = await messagesWindow.evaluate((el) => getComputedStyle(el).rowGap);
			expect(resolvedGap).toBe(expectedGap);

			// Warm up row measurements across the full thread so every row has its actual measured height
			const initialMaxScroll = await page.evaluate(() => {
				const scroller = document.querySelector<HTMLElement>('.message-list');
				if (!scroller) return 0;
				return Math.max(0, scroller.scrollHeight - scroller.clientHeight);
			});
			expect(initialMaxScroll).toBeGreaterThan(200);

			for (const frac of [0, 0.35, 0.7, 1]) {
				await measureWindowHeightAt(page, Math.round(initialMaxScroll * frac));
			}

			// Now verify total height stays constant at top, middle, and bottom offsets
			const topBefore = await measureWindowHeightAt(page, 0);
			const midBefore = await measureWindowHeightAt(page, Math.round(topBefore.maxScroll * 0.5));
			const botBefore = await measureWindowHeightAt(page, topBefore.maxScroll);

			expect(topBefore.paddingTop).toBe(0);
			expect(topBefore.paddingBottom).toBeGreaterThan(0);
			expect(botBefore.paddingTop).toBeGreaterThan(0);
			expect(botBefore.paddingBottom).toBe(0);
			expect(Math.abs(topBefore.windowHeight - midBefore.windowHeight)).toBeLessThanOrEqual(1);
			expect(Math.abs(topBefore.windowHeight - botBefore.windowHeight)).toBeLessThanOrEqual(1);

			// Scroll to top and record the first visible message before loading earlier messages
			await measureWindowHeightAt(page, 0);
			const loadOlderBtn = page.locator('.load-older-btn');
			await expect(loadOlderBtn).toBeVisible();

			const anchorBefore = await page.evaluate(() => {
				const scroller = document.querySelector<HTMLElement>('.message-list');
				if (!scroller) throw new Error('Missing .message-list');
				const scrollerTop = scroller.getBoundingClientRect().top;
				const nodes = Array.from(scroller.querySelectorAll<HTMLElement>('[data-message-id]'));
				const firstVisible = nodes.find((el) => el.getBoundingClientRect().bottom > scrollerTop);
				if (!firstVisible) throw new Error('No visible message found');
				return {
					id: firstVisible.dataset.messageId ?? '',
					viewportTop: firstVisible.getBoundingClientRect().top - scrollerTop
				};
			});
			expect(anchorBefore.id).toBeTruthy();

			await loadOlderBtn.click();
			await expect(loadOlderBtn).toHaveCount(0);
			await settleFrames(page, 8);

			// Verify scroll anchoring kept the anchor message at the same viewport position
			const anchorAfter = await page.evaluate((anchorId) => {
				const scroller = document.querySelector<HTMLElement>('.message-list');
				if (!scroller) throw new Error('Missing .message-list');
				const el = scroller.querySelector<HTMLElement>(`[data-message-id="${anchorId}"]`);
				if (!el) return null;
				return {
					scrollTop: scroller.scrollTop,
					viewportTop: el.getBoundingClientRect().top - scroller.getBoundingClientRect().top
				};
			}, anchorBefore.id);

			expect(anchorAfter).not.toBeNull();
			expect(anchorAfter!.scrollTop).toBeGreaterThan(0);
			expect(Math.abs(anchorAfter!.viewportTop - anchorBefore.viewportTop)).toBeLessThanOrEqual(2);

			// Warm up newly prepended rows and verify total height remains constant across all scroll offsets
			const afterMaxScroll = await page.evaluate(() => {
				const scroller = document.querySelector<HTMLElement>('.message-list');
				if (!scroller) return 0;
				return Math.max(0, scroller.scrollHeight - scroller.clientHeight);
			});
			expect(afterMaxScroll).toBeGreaterThan(initialMaxScroll);

			for (const frac of [0, 0.35, 0.7, 1]) {
				await measureWindowHeightAt(page, Math.round(afterMaxScroll * frac));
			}

			const topAfter = await measureWindowHeightAt(page, 0);
			const midAfter = await measureWindowHeightAt(page, Math.round(topAfter.maxScroll * 0.5));
			const botAfter = await measureWindowHeightAt(page, topAfter.maxScroll);

			expect(topAfter.paddingTop).toBe(0);
			expect(topAfter.paddingBottom).toBeGreaterThan(0);
			expect(botAfter.paddingTop).toBeGreaterThan(0);
			expect(botAfter.paddingBottom).toBe(0);
			expect(Math.abs(topAfter.windowHeight - midAfter.windowHeight)).toBeLessThanOrEqual(1);
			expect(Math.abs(topAfter.windowHeight - botAfter.windowHeight)).toBeLessThanOrEqual(1);

			expect(pageErrors).toEqual([]);
			expect(consoleErrors).toEqual([]);
		});
	}
});
