import { expect, test, type Page } from '@playwright/test';

const TEXT_SPACING_CSS = `
	* {
		line-height: 1.5 !important;
		letter-spacing: 0.12em !important;
		word-spacing: 0.16em !important;
	}
	p {
		margin-bottom: 2em !important;
	}
`;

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
	if (query.includes('demo=')) {
		await page.waitForFunction(() => document.documentElement.dataset.catmosDemo === 'true', null, {
			timeout: 15_000
		});
	}
	if (query.includes('demo=welcome')) {
		await page.waitForFunction(
			() => document.documentElement.dataset.catmosWelcomeDemo === 'true',
			null,
			{ timeout: 10_000 }
		);
	}
}

async function applyTextZoom200(page: Page): Promise<void> {
	await page.addStyleTag({ content: 'html { font-size: 200% !important; }' });
}

async function applyWcagTextSpacing(page: Page): Promise<void> {
	await page.addStyleTag({ content: TEXT_SPACING_CSS });
}

async function expectDocumentScrollableAndReachable(
	page: Page,
	topSelector: string,
	bottomSelector: string
): Promise<void> {
	const top = page.locator(topSelector).first();
	const bottom = page.locator(bottomSelector).first();
	await expect(top).toBeVisible();
	await expect(bottom).toBeVisible();

	const rootOverflowY = await page.evaluate(
		() => getComputedStyle(document.documentElement).overflowY
	);
	const bodyOverflowY = await page.evaluate(() => getComputedStyle(document.body).overflowY);
	expect(rootOverflowY).not.toBe('hidden');
	expect(bodyOverflowY).not.toBe('hidden');

	// Verify scrolling to top makes the top heading visible inside viewport
	await top.scrollIntoViewIfNeeded();
	const topBox = await top.boundingBox();
	expect(topBox).not.toBeNull();
	expect(topBox!.y).toBeGreaterThanOrEqual(0);

	// Verify scrolling to bottom makes the bottom action reachable inside viewport
	await bottom.scrollIntoViewIfNeeded();
	const bottomBox = await bottom.boundingBox();
	const viewport = page.viewportSize()!;
	expect(bottomBox).not.toBeNull();
	expect(bottomBox!.y + bottomBox!.height).toBeLessThanOrEqual(viewport.height + 1);
}

test.describe('WCAG 2.2 Resize Text (1.4.4), Reflow (1.4.10), and Text Spacing (1.4.12)', () => {
	test('chat workspace keeps single-viewport layout with zero body scrollbars at 1280x800 (100%)', async ({
		page
	}) => {
		await page.setViewportSize({ width: 1280, height: 800 });
		await bootDemo(page, '/?demo=inbox');
		await expect(page.locator('.app-shell')).toBeVisible();

		const metrics = await page.evaluate(() => ({
			docScrollHeight: document.documentElement.scrollHeight,
			docClientHeight: document.documentElement.clientHeight,
			docScrollWidth: document.documentElement.scrollWidth,
			docClientWidth: document.documentElement.clientWidth
		}));

		expect(metrics.docScrollHeight).toBeLessThanOrEqual(metrics.docClientHeight);
		expect(metrics.docScrollWidth).toBeLessThanOrEqual(metrics.docClientWidth);
	});

	test('full-screen routes scroll vertically at 1280x800 with 200% text resize', async ({
		page
	}) => {
		await page.setViewportSize({ width: 1280, height: 800 });

		// AuthScreen
		await bootDemo(page, '/?demo=auth');
		await applyTextZoom200(page);
		await expectDocumentScrollableAndReachable(page, '#auth-heading', '.auth-footnote');

		// WelcomeShell
		await bootDemo(page, '/?demo=welcome');
		await applyTextZoom200(page);
		await expectDocumentScrollableAndReachable(page, 'h1', 'button, a.catmos-btn-primary');

		// TabBlockedMessage
		await bootDemo(page, '/?demo=tab-blocked');
		await applyTextZoom200(page);
		await expectDocumentScrollableAndReachable(page, '#tab-blocked-heading', '.takeover-tab-btn');

		// Status shell (init error)
		await bootDemo(page, '/?demo=init-error');
		await applyTextZoom200(page);
		await expectDocumentScrollableAndReachable(page, '#init-error-heading', '.reset-btn');

		// OAuth auth callback error view
		await bootDemo(page, '/auth/callback');
		await applyTextZoom200(page);
		await expectDocumentScrollableAndReachable(page, '.callback-heading', '.callback-link');
	});

	test('sidebar filter controls wrap with zero horizontal overflow at 1280x800 (200% text resize)', async ({
		page
	}) => {
		await page.setViewportSize({ width: 1280, height: 800 });
		await bootDemo(page, '/?demo=inbox');
		await applyTextZoom200(page);

		const sidebar = page.locator('aside#sidebar');
		await expect(sidebar).toBeVisible();

		const sidebarMetrics = await sidebar.evaluate((el) => ({
			scrollWidth: el.scrollWidth,
			clientWidth: el.clientWidth
		}));
		expect(sidebarMetrics.scrollWidth).toBeLessThanOrEqual(sidebarMetrics.clientWidth);

		const sidebarBox = await sidebar.boundingBox();
		expect(sidebarBox).not.toBeNull();
		// Main conversation thread remains usable alongside the fluid sidebar
		expect(1280 - sidebarBox!.width).toBeGreaterThanOrEqual(700);

		const filterLabels = ['All', 'Unread', 'Direct', 'Requests', 'Groups'] as const;
		for (const label of filterLabels) {
			const option = sidebar.locator('.filter-segmented label', { hasText: label });
			await expect(option).toBeVisible();
			const box = await option.boundingBox();
			expect(box).not.toBeNull();
			expect(box!.x + box!.width).toBeLessThanOrEqual(sidebarBox!.x + sidebarBox!.width + 1);
			await option.click();
			await expect(option.locator('input[type="radio"]')).toBeChecked();
		}
	});

	test('SettingsDialog tabs wrap with zero horizontal scrollbars at 320x568', async ({ page }) => {
		await page.setViewportSize({ width: 320, height: 568 });
		await bootDemo(page, '/?demo=settings');

		const dialog = page.locator('dialog[open][aria-labelledby="settings-dialog-title"]');
		await expect(dialog).toBeVisible();

		const tabsContainer = dialog.locator('.settings-tabs');
		const tabMetrics = await tabsContainer.evaluate((el) => ({
			scrollWidth: el.scrollWidth,
			clientWidth: el.clientWidth,
			overflowX: getComputedStyle(el).overflowX
		}));
		expect(tabMetrics.scrollWidth).toBeLessThanOrEqual(tabMetrics.clientWidth);
		expect(tabMetrics.overflowX).not.toBe('auto');

		const tabs = tabsContainer.getByRole('tab');
		const tabCount = await tabs.count();
		expect(tabCount).toBeGreaterThanOrEqual(3);

		for (let i = 0; i < tabCount; i++) {
			const tab = tabs.nth(i);
			await expect(tab).toBeVisible();
			await tab.click();
			await expect(tab).toHaveAttribute('aria-selected', 'true');
		}

		for (const tabName of ['Appearance', 'Account', 'Shortcuts'] as const) {
			const tab = tabsContainer.getByRole('tab', { name: new RegExp(tabName, 'i') });
			await expect(tab).toBeVisible();
			await tab.click();
			await expect(tab).toHaveAttribute('aria-selected', 'true');
		}
	});

	test('WCAG 2.2 SC 1.4.12 text spacing overrides cause zero horizontal overflow or clipped controls', async ({
		page
	}) => {
		await page.setViewportSize({ width: 1280, height: 800 });

		// AuthScreen with text spacing
		await bootDemo(page, '/?demo=auth');
		await applyWcagTextSpacing(page);
		await expectDocumentScrollableAndReachable(page, '#auth-heading', '.submit-btn');

		// Sidebar with text spacing
		await bootDemo(page, '/?demo=inbox');
		await applyWcagTextSpacing(page);
		const sidebarOverflow = await page.locator('aside#sidebar').evaluate((el) => ({
			scrollWidth: el.scrollWidth,
			clientWidth: el.clientWidth
		}));
		expect(sidebarOverflow.scrollWidth).toBeLessThanOrEqual(sidebarOverflow.clientWidth);

		// SettingsDialog at 320x568 with text spacing
		await page.setViewportSize({ width: 320, height: 568 });
		await bootDemo(page, '/?demo=settings');
		await applyWcagTextSpacing(page);
		const tabsOverflow = await page.locator('.settings-tabs').evaluate((el) => ({
			scrollWidth: el.scrollWidth,
			clientWidth: el.clientWidth
		}));
		expect(tabsOverflow.scrollWidth).toBeLessThanOrEqual(tabsOverflow.clientWidth);
	});
});
