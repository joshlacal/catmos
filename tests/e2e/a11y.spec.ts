import AxeBuilder from '@axe-core/playwright';
import { expect, test, type Page } from '@playwright/test';

const WCAG_TAGS = ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'];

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
	if (query.includes('demo=welcome')) {
		await page.waitForFunction(
			() => document.documentElement.dataset.catmosWelcomeDemo === 'true',
			null,
			{ timeout: 10_000 }
		);
	}
}

async function expectNoAxeViolations(page: Page, contextLabel: string): Promise<void> {
	// Wait for CSS entrance fade-in animations (e.g. `.wl-rise` 280ms opacity transition)
	// so axe-core evaluates settled foreground/background contrast rather than mid-fade opacity.
	await page.evaluate(async () => {
		await Promise.all(
			document
				.getAnimations()
				.filter((anim) => anim.playState === 'running')
				.map((anim) => anim.finished.catch(() => undefined))
		);
	});
	const results = await new AxeBuilder({
		page: page as ConstructorParameters<typeof AxeBuilder>[0]['page']
	})
		.withTags(WCAG_TAGS)
		.analyze();
	const formatted = results.violations.map((v) => ({
		id: v.id,
		impact: v.impact,
		help: v.help,
		nodes: v.nodes.map((n) => ({
			target: n.target,
			failureSummary: n.failureSummary
		}))
	}));
	expect(formatted, `WCAG 2.2 AA violations in ${contextLabel}`).toEqual([]);
}

test.describe('Accessibility (WCAG 2.2 AA, focus management, dialogs, landmarks, contrast)', () => {
	const appearanceMatrix = [
		{ name: 'light theme', query: '/?demo=inbox&theme=light' },
		{ name: 'dim theme', query: '/?demo=inbox&theme=dim' },
		{ name: 'black theme', query: '/?demo=inbox&theme=black' },
		{ name: 'light theme + high contrast', query: '/?demo=inbox&theme=light&contrast=more' },
		{ name: 'dim theme + high contrast', query: '/?demo=inbox&theme=dim&contrast=more' },
		{ name: 'black theme + high contrast', query: '/?demo=inbox&theme=black&contrast=more' }
	] as const;

	for (const entry of appearanceMatrix) {
		test(`passes axe-core WCAG 2.2 AA on inbox (${entry.name})`, async ({ page }) => {
			await bootDemo(page, entry.query);
			await expectNoAxeViolations(page, `inbox (${entry.name})`);
		});
	}

	test('passes axe-core WCAG 2.2 AA on auth, settings, inspector, and welcome views', async ({
		page
	}) => {
		for (const scenario of ['auth', 'settings', 'inspector', 'welcome'] as const) {
			await bootDemo(page, `/?demo=${scenario}&theme=dim`);
			await expectNoAxeViolations(page, `?demo=${scenario}`);
		}
	});

	test('skip-link is keyboard focusable and moves focus to #main-thread landmark', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox');

		const skipLink = page.locator('a.skip-link');
		await expect(skipLink).toHaveAttribute('href', '#main-thread');

		await skipLink.focus();
		await expect(skipLink).toBeFocused();

		await page.keyboard.press('Enter');
		await expect(page.locator('#main-thread')).toBeFocused();
	});

	test('open <dialog> elements have valid accessible names and handle Escape + focus', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox');

		// 1. Command Palette
		await page.keyboard.press('Control+k');
		const palette = page.locator('dialog[open][aria-labelledby="command-palette-title"]');
		await expect(palette).toBeVisible();
		const paletteLabelText = await page.locator('#command-palette-title').innerText();
		expect(paletteLabelText.trim().length).toBeGreaterThan(0);
		await expect(
			palette.getByRole('searchbox', { name: 'Search conversations and messages' })
		).toBeFocused();
		await page.keyboard.press('Escape');
		await expect(palette).toHaveCount(0);

		// 2. Settings Dialog
		await page.keyboard.press('Control+,');
		const settings = page.locator('dialog[open][aria-labelledby="settings-dialog-title"]');
		await expect(settings).toBeVisible();
		const settingsLabelText = await page.locator('#settings-dialog-title').innerText();
		expect(settingsLabelText.trim().length).toBeGreaterThan(0);
		await expect(settings).toBeFocused();
		await page.keyboard.press('Escape');
		await expect(settings).toHaveCount(0);

		// 3. New Conversation Dialog
		await page.keyboard.press('Control+n');
		const newConvo = page.locator('dialog[open]').first();
		await expect(newConvo).toBeVisible();
		const labelledBy = await newConvo.getAttribute('aria-labelledby');
		const ariaLabel = await newConvo.getAttribute('aria-label');
		expect(Boolean(labelledBy || ariaLabel)).toBe(true);
		if (labelledBy) {
			const titleText = await page.locator(`#${labelledBy}`).innerText();
			expect(titleText.trim().length).toBeGreaterThan(0);
		}
		await page.keyboard.press('Escape');
		await expect(page.locator('dialog[open]')).toHaveCount(0);
	});

	test('keeps conversation row action button in flex flow with zero overlap over metadata on hover and focus', async ({
		page
	}) => {
		await page.setViewportSize({ width: 1280, height: 800 });
		await bootDemo(page, '/?demo=inbox');

		const rows = page.locator('.convo-row');
		const rowCount = await rows.count();
		expect(rowCount).toBeGreaterThan(0);

		const assertNoOverlap = async (rowIndex: number, stateLabel: string) => {
			const result = await rows.nth(rowIndex).evaluate((row) => {
				const moreBtn = row.querySelector<HTMLElement>('.convo-more-btn');
				const timeEl = row.querySelector<HTMLElement>('.convo-time');
				const badgeEl = row.querySelector<HTMLElement>('.unread-badge');
				if (!moreBtn) return { error: 'missing .convo-more-btn' };

				const intersects = (a: DOMRect, b: DOMRect) =>
					a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;

				const moreRect = moreBtn.getBoundingClientRect();
				const moreStyle = getComputedStyle(moreBtn);
				const timeRect = timeEl?.getBoundingClientRect() ?? null;
				const timeStyle = timeEl ? getComputedStyle(timeEl) : null;
				const badgeRect = badgeEl?.getBoundingClientRect() ?? null;

				return {
					error: null,
					morePosition: moreStyle.position,
					morePointerEvents: moreStyle.pointerEvents,
					timeOpacity: timeStyle?.opacity ?? null,
					overlapsTime: timeRect ? intersects(moreRect, timeRect) : false,
					overlapsBadge: badgeRect ? intersects(moreRect, badgeRect) : false
				};
			});

			expect(result.error, `row ${rowIndex} (${stateLabel})`).toBeNull();
			expect(result.morePosition, `row ${rowIndex} (${stateLabel})`).not.toBe('absolute');
			expect(result.morePointerEvents, `row ${rowIndex} (${stateLabel})`).toBe('auto');
			if (result.timeOpacity !== null) {
				expect(Number(result.timeOpacity), `row ${rowIndex} (${stateLabel})`).toBe(1);
			}
			expect(result.overlapsTime, `row ${rowIndex} (${stateLabel}) overlaps .convo-time`).toBe(
				false
			);
			expect(result.overlapsBadge, `row ${rowIndex} (${stateLabel}) overlaps .unread-badge`).toBe(
				false
			);
		};

		for (let i = 0; i < rowCount; i++) {
			await assertNoOverlap(i, 'rest');

			await rows.nth(i).hover();
			await assertNoOverlap(i, 'hover');

			await rows.nth(i).locator('.convo-main-btn').focus();
			await assertNoOverlap(i, 'focus-main');

			await rows.nth(i).locator('.convo-more-btn').focus();
			await assertNoOverlap(i, 'focus-more');
		}
	});
});
