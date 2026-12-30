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

	test('passes axe-core WCAG 2.2 AA on settings view (light theme)', async ({ page }) => {
		await bootDemo(page, '/?demo=settings&theme=light');
		await expectNoAxeViolations(page, '?demo=settings&theme=light');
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
			palette.getByRole('combobox', { name: 'Search conversations and messages' })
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

	test('CommandPalette exposes combobox, listbox, group, and option semantics with keyboard navigation', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox');

		await page.keyboard.press('Control+k');
		const palette = page.locator('dialog[open][aria-labelledby="command-palette-title"]');
		await expect(palette).toBeVisible();

		const combobox = palette.getByRole('combobox', {
			name: 'Search conversations and messages'
		});
		await expect(combobox).toBeFocused();
		await expect(combobox).toHaveAttribute('aria-autocomplete', 'list');
		await expect(combobox).toHaveAttribute('aria-expanded', 'true');
		await expect(combobox).toHaveAttribute('aria-controls', 'palette-results-list');

		const listbox = palette.locator('#palette-results-list');
		await expect(listbox).toHaveAttribute('role', 'listbox');
		await expect(listbox).toHaveAttribute('aria-label', 'Search results');

		const options = listbox.getByRole('option');
		const optionCount = await options.count();
		expect(optionCount).toBeGreaterThan(1);

		const firstId = await options.nth(0).getAttribute('id');
		const secondId = await options.nth(1).getAttribute('id');
		await expect(combobox).toHaveAttribute('aria-activedescendant', firstId!);
		await expect(options.nth(0)).toHaveAttribute('aria-selected', 'true');
		await expect(options.nth(1)).toHaveAttribute('aria-selected', 'false');

		// ArrowDown moves aria-activedescendant while keeping keyboard focus on the input
		await page.keyboard.press('ArrowDown');
		await expect(combobox).toBeFocused();
		await expect(combobox).toHaveAttribute('aria-activedescendant', secondId!);
		await expect(options.nth(0)).toHaveAttribute('aria-selected', 'false');
		await expect(options.nth(1)).toHaveAttribute('aria-selected', 'true');

		await expectNoAxeViolations(page, 'CommandPalette open');
		await page.keyboard.press('Escape');
	});

	test('SettingsDialog mounts all tabpanels with zero broken aria-controls and keyboard-focusable Shortcuts panel', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=settings&theme=dim');

		const settings = page.locator('dialog[open][aria-labelledby="settings-dialog-title"]');
		await expect(settings).toBeVisible();

		const tabs = settings.getByRole('tab');
		const tabCount = await tabs.count();
		expect(tabCount).toBeGreaterThanOrEqual(4);

		// Verify every tab's aria-controls resolves to a mounted role="tabpanel" element
		const brokenRefs = await settings.evaluate((dialog) => {
			const broken: string[] = [];
			for (const tab of dialog.querySelectorAll('[role="tab"]')) {
				const controlsId = tab.getAttribute('aria-controls');
				if (!controlsId) {
					broken.push(`missing aria-controls on ${tab.id}`);
					continue;
				}
				const panel = dialog.querySelector(`#${CSS.escape(controlsId)}`);
				if (!panel || panel.getAttribute('role') !== 'tabpanel') {
					broken.push(`broken aria-controls="${controlsId}"`);
				}
			}
			return broken;
		});
		expect(brokenRefs).toEqual([]);

		// Switch to Shortcuts tab and press Tab to focus the scrollable tabpanel
		const shortcutsTab = settings.getByRole('tab', { name: /Shortcuts/i });
		await shortcutsTab.click();
		await expect(shortcutsTab).toHaveAttribute('aria-selected', 'true');

		const shortcutsPanel = settings.locator('#settings-panel-shortcuts');
		await expect(shortcutsPanel).toBeVisible();
		await expect(shortcutsPanel).toHaveAttribute('tabindex', '0');

		await shortcutsTab.focus();
		await page.keyboard.press('Tab');
		await expect(shortcutsPanel).toBeFocused();

		await expectNoAxeViolations(page, 'SettingsDialog shortcuts tab');
	});

	test('ConversationInspector member popover transfers focus on open and restores trigger focus on Escape', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inspector&theme=dim');

		const memberTrigger = page.locator('button.member-more-btn').first();
		await expect(memberTrigger).toBeVisible();
		await expect(memberTrigger).toHaveAttribute('aria-haspopup', 'menu');
		await expect(memberTrigger).toHaveAttribute('aria-expanded', 'false');

		const popover = page.locator('.member-popover');

		await memberTrigger.click();
		await expect(popover).toBeVisible();
		await expect(popover).toHaveAttribute('role', 'menu');
		await expect(memberTrigger).toHaveAttribute('aria-expanded', 'true');

		const firstItem = popover.getByRole('menuitem').first();
		await expect(firstItem).toBeFocused();

		await expectNoAxeViolations(page, 'ConversationInspector member menu open');

		await page.keyboard.press('Escape');
		await expect(popover).toBeHidden();
		await expect(memberTrigger).toHaveAttribute('aria-expanded', 'false');
		await expect(memberTrigger).toBeFocused();
	});

	test('MessageBubble more-actions popover supports two-axis navigation and quick-react toolbar semantics', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox&theme=dim');

		const targetMessageId = await page
			.locator('[data-message-id]')
			.last()
			.getAttribute('data-message-id');
		expect(targetMessageId).toBeTruthy();
		const targetRow = page.locator(`[data-message-id="${targetMessageId}"]`);

		const firstMoreBtn = targetRow.locator('button.action-btn--more');
		await firstMoreBtn.focus();
		await firstMoreBtn.click();

		const morePopover = page.locator('.more-menu-popover');
		await expect(morePopover).toBeVisible();
		await expect(morePopover).toHaveAttribute('role', 'menu');
		await expect(firstMoreBtn).toHaveAttribute('aria-haspopup', 'menu');
		await expect(firstMoreBtn).toHaveAttribute('aria-expanded', 'true');

		const emojis = morePopover.locator('.more-quick-react button[role="menuitemcheckbox"]');
		await expect(emojis.nth(0)).toBeFocused();

		// ArrowRight moves horizontally across quick reactions
		await page.keyboard.press('ArrowRight');
		await expect(emojis.nth(1)).toBeFocused();

		// ArrowLeft moves back horizontally
		await page.keyboard.press('ArrowLeft');
		await expect(emojis.nth(0)).toBeFocused();

		// ArrowDown moves from horizontal strip to first vertical menuitem
		const firstVerticalItem = morePopover
			.locator('button.popover-menu-btn[role="menuitem"]')
			.first();
		await page.keyboard.press('ArrowDown');
		await expect(firstVerticalItem).toBeFocused();

		// ArrowUp moves back to horizontal strip
		await page.keyboard.press('ArrowUp');
		await expect(emojis.nth(0)).toBeFocused();

		await expectNoAxeViolations(page, 'MessageBubble more-actions menu open');

		await page.keyboard.press('Escape');
		await expect(morePopover).toBeHidden();
		await expect(firstMoreBtn).toBeFocused();

		// Also verify quick-react toolbar popover semantics
		const reactTrigger = targetRow.locator(
			'button.action-btn--secondary[aria-label="Add reaction"]'
		);
		await expect(reactTrigger).toHaveAttribute('aria-haspopup', 'true');
		await expect(reactTrigger).toHaveAttribute('aria-expanded', 'false');

		const reactPopover = page.locator('.quick-react-popover');
		await reactTrigger.focus();
		await reactTrigger.click();
		await expect(reactPopover).toBeVisible();
		await expect(reactPopover).toHaveAttribute('role', 'toolbar');
		await expect(reactPopover).toHaveAttribute('aria-label', 'Quick reactions');
		await expect(reactTrigger).toHaveAttribute('aria-expanded', 'true');
		await expect(reactPopover.locator('button').nth(0)).toBeFocused();
		await page.keyboard.press('ArrowRight');
		await expect(reactPopover.locator('button').nth(1)).toBeFocused();
		await page.keyboard.press('Escape');
		await expect(reactPopover).toBeHidden();
		await expect(reactTrigger).toHaveAttribute('aria-expanded', 'false');
	});

	test('ConversationRow popover exposes menu, menuitem, separator, and trigger aria-expanded semantics', async ({
		page
	}) => {
		await bootDemo(page, '/?demo=inbox&theme=dim');

		const rowTrigger = page.locator('button.convo-more-btn').first();
		await expect(rowTrigger).toHaveAttribute('aria-haspopup', 'menu');
		await expect(rowTrigger).toHaveAttribute('aria-expanded', 'false');

		const menu = page.locator('.convo-menu');

		await rowTrigger.focus();
		await rowTrigger.click();
		await expect(menu).toBeVisible();
		await expect(menu).toHaveAttribute('role', 'menu');
		await expect(rowTrigger).toHaveAttribute('aria-expanded', 'true');
		await expect(menu.locator('hr[role="separator"]')).toHaveCount(1);
		await expect(menu.getByRole('menuitem').first()).toBeFocused();

		await expectNoAxeViolations(page, 'ConversationRow menu open');

		await page.keyboard.press('Escape');
		await expect(menu).toBeHidden();
		await expect(rowTrigger).toHaveAttribute('aria-expanded', 'false');
		await expect(rowTrigger).toBeFocused();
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
