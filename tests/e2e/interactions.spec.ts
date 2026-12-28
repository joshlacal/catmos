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

test.describe('Interactive chat workspace flows', () => {
	test('switches conversations in the sidebar and updates the active thread', async ({ page }) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		const chatTitle = page.locator('.chat-header .chat-title');
		await expect(chatTitle).toHaveText('Core Engineering');

		// Switch to Maya Lin DM from the sidebar
		await page
			.getByRole('button', { name: /Maya Lin/i })
			.first()
			.click();
		await expect(chatTitle).toHaveText('Maya Lin');
		await expect(page.locator('#main-thread')).toContainText(/Dim/i);

		// Switch to Design Review group
		await page
			.getByRole('button', { name: /Design Review/i })
			.first()
			.click();
		await expect(chatTitle).toHaveText('Design Review');

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('composes and sends a new message in the active conversation', async ({ page }) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		const composerRegion = page.getByRole('region', { name: 'Message composer' });
		const input = composerRegion.locator('textarea');
		const sendButton = composerRegion.getByRole('button', { name: 'Send message' });

		await expect(sendButton).toBeDisabled();

		const uniqueText = 'Playwright E2E encrypted message check';
		await input.fill(uniqueText);
		await expect(sendButton).toBeEnabled();

		await sendButton.click();

		await expect(input).toHaveValue('');
		await expect(page.locator('#main-thread')).toContainText(uniqueText);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('toggles the conversation inspector panel open and closed', async ({ page }) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		const inspectorToggle = page.getByRole('button', {
			name: 'Conversation details',
			exact: true
		});
		const inspector = page.locator('aside.inspector');

		await expect(inspectorToggle).toHaveAttribute('aria-pressed', 'false');
		await expect(inspector).toHaveCount(0);

		await inspectorToggle.click();
		await expect(inspectorToggle).toHaveAttribute('aria-pressed', 'true');
		await expect(inspector).toBeVisible();
		await expect(inspector).toContainText(/Core Engineering/i);

		await inspectorToggle.click();
		await expect(inspectorToggle).toHaveAttribute('aria-pressed', 'false');
		await expect(inspector).toHaveCount(0);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('opens settings dialog, switches tabs, and closes cleanly', async ({ page }) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		// Open settings via keyboard shortcut
		await page.keyboard.press('Control+,');

		const settingsDialog = page.locator('dialog[open][aria-labelledby="settings-dialog-title"]');
		await expect(settingsDialog).toBeVisible();

		// Switch through settings tabs
		const notificationsTab = settingsDialog.getByRole('tab', { name: /Notifications/i });
		await notificationsTab.click();
		await expect(notificationsTab).toHaveAttribute('aria-selected', 'true');

		const backupTab = settingsDialog.getByRole('tab', { name: /Backup/i });
		await backupTab.click();
		await expect(backupTab).toHaveAttribute('aria-selected', 'true');

		const devicesTab = settingsDialog.getByRole('tab', { name: /Devices/i });
		await devicesTab.click();
		await expect(devicesTab).toHaveAttribute('aria-selected', 'true');

		const accountTab = settingsDialog.getByRole('tab', { name: /^Account$/i });
		await accountTab.click();
		await expect(accountTab).toHaveAttribute('aria-selected', 'true');

		const shortcutsTab = settingsDialog.getByRole('tab', { name: /Shortcuts/i });
		await shortcutsTab.click();
		await expect(shortcutsTab).toHaveAttribute('aria-selected', 'true');

		// Close via close button
		await settingsDialog.getByRole('button', { name: 'Close settings' }).click();
		await expect(settingsDialog).toHaveCount(0);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('syncs backup history and flushes queue from Backup settings in offline demo', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=settings');

		const settingsDialog = page.locator('dialog[open][aria-labelledby="settings-dialog-title"]');
		await expect(settingsDialog).toBeVisible();

		const backupTab = settingsDialog.getByRole('tab', { name: /Backup/i });
		await backupTab.click();
		await expect(backupTab).toHaveAttribute('aria-selected', 'true');

		const syncButton = settingsDialog.getByRole('button', { name: 'Sync now', exact: true });
		await expect(syncButton).toBeVisible();
		await expect(syncButton).toBeEnabled();
		await syncButton.click();

		await expect(
			settingsDialog.getByRole('status').filter({
				hasText: 'History synced and backup queue flushed.'
			})
		).toBeVisible();
		// StatusBannerRegion keeps an empty role="alert" live container persistently mounted.
		await expect(settingsDialog.getByRole('alert').filter({ hasText: /\S/ })).toHaveCount(0);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('opens command palette, filters conversations, and jumps to selected chat', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		await page.keyboard.press('Control+k');

		const paletteDialog = page.locator('dialog[open][aria-labelledby="command-palette-title"]');
		await expect(paletteDialog).toBeVisible();

		const searchInput = paletteDialog.getByRole('searchbox', {
			name: 'Search conversations and messages'
		});
		await expect(searchInput).toBeFocused();

		await searchInput.fill('Maya');
		const mayaOption = paletteDialog.getByRole('button', { name: /Maya Lin/i }).first();
		await expect(mayaOption).toBeVisible();
		await mayaOption.click();

		await expect(paletteDialog).toHaveCount(0);
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Maya Lin');

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});
});

test.describe('/welcome onboarding flows', () => {
	test('advances through first-device welcome flow from Hello to People', async ({ page }) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=welcome');

		await expect(page).toHaveURL(/\/welcome/);
		await expect(page.locator('[data-step-heading]')).toContainText(/Hi, Alice Mercer/i);

		const continueBtn = page.getByRole('button', { name: /Continue|Get started|Next/i }).first();
		await expect(continueBtn).toBeEnabled();
		await continueBtn.click();

		// Advances to StepPeople
		await expect(page.locator('[data-step-heading]')).toBeVisible();
		await expect(page.locator('#main-thread')).toContainText(/Wren Alder|People|friends/i);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('renders welcome-restore, welcome-blocked, welcome-scopes, welcome-protect, and welcome-done states', async ({
		page
	}) => {
		const expectations: Array<{ scenario: string; heading: RegExp }> = [
			{
				scenario: 'welcome-restore',
				heading: /Hi, Alice Mercer|Approve this device|Unlock your chats/i
			},
			{
				scenario: 'welcome-blocked',
				heading: /can't store encrypted backups|Spaces|not supported/i
			},
			{ scenario: 'welcome-scopes', heading: /One more permission/i },
			{ scenario: 'welcome-protect', heading: /Never lose a conversation/i },
			{ scenario: 'welcome-done', heading: /You're all set/i }
		];

		for (const { scenario, heading } of expectations) {
			const { pageErrors, consoleErrors } = await bootDemo(page, `/?demo=${scenario}`);
			await expect(page).toHaveURL(/\/welcome/);
			await expect(page.locator('[data-step-heading]')).toContainText(heading);
			expect(pageErrors, `pageerror in ${scenario}`).toEqual([]);
			expect(consoleErrors, `console.error in ${scenario}`).toEqual([]);
		}
	});
});
