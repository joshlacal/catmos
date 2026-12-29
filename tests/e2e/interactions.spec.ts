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

	test('edits a sent message, preserves unsent draft on cancel, deletes for everyone, and deletes for me', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		const composerRegion = page.getByRole('region', { name: 'Message composer' });
		const input = composerRegion.locator('textarea');
		const sendButton = composerRegion.getByRole('button', { name: 'Send message' });

		// Send two own messages so we can exercise edit, delete for everyone, and delete for me
		const originalText = 'Original message before editing';
		await input.fill(originalText);
		await sendButton.click();
		await expect(page.locator('#main-thread')).toContainText(originalText);

		const secondText = 'Second message for local delete';
		await input.fill(secondText);
		await sendButton.click();
		await expect(page.locator('#main-thread')).toContainText(secondText);

		// Type an unsent draft before entering edit mode
		const unsentDraft = 'My unsent draft text';
		await input.fill(unsentDraft);

		// Open More actions on the first sent message and click Edit
		const messageActionsMenu = page.getByRole('menu', { name: 'Message actions' });
		const firstRow = page.locator('article.message-row', { hasText: originalText }).first();
		await firstRow.hover();
		await firstRow.getByRole('button', { name: 'More message actions' }).click();
		await messageActionsMenu.getByRole('menuitem', { name: 'Edit' }).click();

		// Editing banner appears and composer is pre-filled with original text
		const editBanner = composerRegion.getByRole('region', { name: 'Editing message' });
		await expect(editBanner).toBeVisible();
		await expect(input).toHaveValue(originalText);

		// Pressing Escape cancels editing and restores the unsent draft
		await input.press('Escape');
		await expect(editBanner).toHaveCount(0);
		await expect(input).toHaveValue(unsentDraft);

		// Re-enter edit mode, save updated text, verify (edited) indicator and draft restoration
		await firstRow.hover();
		await firstRow.getByRole('button', { name: 'More message actions' }).click();
		await messageActionsMenu.getByRole('menuitem', { name: 'Edit' }).click();
		await expect(editBanner).toBeVisible();

		const editedText = 'Updated message after editing';
		await input.fill(editedText);
		await composerRegion.getByRole('button', { name: 'Save edited message' }).click();

		await expect(editBanner).toHaveCount(0);
		await expect(input).toHaveValue(unsentDraft);
		const editedRow = page.locator('article.message-row', { hasText: editedText }).first();
		await expect(editedRow).toBeVisible();
		await expect(editedRow).toContainText('(edited)');

		// Delete for everyone via confirmation dialog -> replaced with deleted placeholder
		await editedRow.hover();
		await editedRow.getByRole('button', { name: 'More message actions' }).click();
		await messageActionsMenu.getByRole('menuitem', { name: 'Delete' }).click();

		const deleteDialog = page.locator(
			'dialog[open][aria-labelledby="delete-message-dialog-title"]'
		);
		await expect(deleteDialog).toBeVisible();
		await deleteDialog.getByRole('button', { name: 'Delete for everyone' }).click();
		await expect(deleteDialog).toHaveCount(0);
		await expect(page.locator('#main-thread')).toContainText('This message was deleted');
		await expect(page.locator('#main-thread')).not.toContainText(editedText);

		// Delete for me on the second message -> removed from timeline
		const secondRow = page.locator('article.message-row', { hasText: secondText }).first();
		await secondRow.hover();
		await secondRow.getByRole('button', { name: 'More message actions' }).click();
		await messageActionsMenu.getByRole('menuitem', { name: 'Delete' }).click();
		await expect(deleteDialog).toBeVisible();
		await deleteDialog.getByRole('button', { name: 'Delete for me' }).click();
		await expect(deleteDialog).toHaveCount(0);
		await expect(page.locator('#main-thread')).not.toContainText(secondText);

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

		const searchInput = paletteDialog.getByRole('combobox', {
			name: 'Search conversations and messages'
		});
		await expect(searchInput).toBeFocused();

		await searchInput.fill('Maya');
		const mayaOption = paletteDialog.getByRole('option', { name: /Maya Lin/i }).first();
		await expect(mayaOption).toBeVisible();
		await mayaOption.click();

		await expect(paletteDialog).toHaveCount(0);
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Maya Lin');

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('lazily mounts and opens the shared conversation row action menu on demand', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		const sharedMenu = page.locator('.convo-menu');
		await expect(sharedMenu).toHaveCount(0);

		const firstMoreBtn = page.locator('.convo-row .convo-more-btn').first();
		await expect(firstMoreBtn).toBeVisible();
		await firstMoreBtn.click();

		await expect(sharedMenu).toHaveCount(1);
		await expect(sharedMenu).toBeVisible();
		await expect(sharedMenu.locator('.convo-menu-item').first()).toBeVisible();

		await page.keyboard.press('Escape');
		await expect(sharedMenu).toHaveCount(0);
		await expect(firstMoreBtn).toBeFocused();

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('reacts when roleManagement capability switches from true to false while ConversationInspector stays mounted', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inspector');

		const inspector = page.locator('aside.inspector');
		await expect(inspector).toBeVisible();

		// Switch to Design Review (current user is sole active admin) while keeping the inspector mounted.
		await page
			.getByRole('button', { name: /Design Review/i })
			.first()
			.click();
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Design Review');
		await expect(inspector).toBeVisible();

		// Open Leave group dialog as sole admin with roleManagement initially supported.
		await inspector.getByRole('button', { name: 'Leave group' }).click();

		const confirmDialog = page.locator('dialog[open][aria-labelledby="inspector-confirm-title"]');
		await expect(confirmDialog).toBeVisible();
		await expect(confirmDialog).toContainText('Choose a new admin before leaving');

		const successorSelect = confirmDialog.getByTestId('leave-successor-select');
		await expect(successorSelect).toBeVisible();
		await successorSelect.selectOption({ index: 1 });

		const promoteAndLeaveBtn = confirmDialog.getByRole('button', { name: 'Promote and leave' });
		await expect(promoteAndLeaveBtn).toBeEnabled();

		// Cancel without changing membership.
		await confirmDialog.getByRole('button', { name: 'Cancel' }).click();
		await expect(confirmDialog).toHaveCount(0);

		// Replace the demo worker with roleManagementSupported: false and reopen it via getMessages
		// while ConversationInspector remains mounted.
		const capsAfterReplace = await page.evaluate(async () => {
			const load = (path: string) => import(/* @vite-ignore */ `/src/lib/${path}`);
			const wasm = (await load('wasm.ts')) as typeof import('../../src/lib/wasm.ts');
			const fixtures = (await load(
				'dev/fixtures.ts'
			)) as typeof import('../../src/lib/dev/fixtures.ts');
			const dataset = fixtures.createDemoDataset();
			const createUnsupported = () => {
				const created = fixtures.createDemoWorkerFactory(dataset)();
				const origOpen = created.worker.openUnifiedClient;
				Object.assign(created.worker, {
					openUnifiedClient: async (...args: Parameters<typeof origOpen>) => ({
						...(await origOpen(...args)),
						roleManagementSupported: false
					})
				});
				return created;
			};
			wasm.__setWorkerFactoryForTests(createUnsupported);
			await wasm.getMessages('convo-design');
			return wasm.getRuntimeCapabilities();
		});
		expect(capsAfterReplace.roleManagement).toBe(false);

		// Inspector is still mounted; reopen Leave group and verify unsupported-build state.
		await expect(inspector).toBeVisible();
		await inspector.getByRole('button', { name: 'Leave group' }).click();
		await expect(confirmDialog).toBeVisible();
		await expect(confirmDialog.getByTestId('leave-successor-select')).toHaveCount(0);
		await expect(confirmDialog).toContainText(
			'Role management is not available in this browser build yet'
		);
		await expect(confirmDialog.getByRole('button', { name: 'Promote and leave' })).toHaveCount(0);
		await expect(confirmDialog.getByRole('button', { name: 'Leave group' })).toBeDisabled();

		// Also verify live reactivity while the Leave group dialog stays open:
		// restore support -> picker & enabled "Promote and leave" return;
		// drop support again -> picker disappears, explanation appears, "Leave group" is disabled.
		await page.evaluate(async () => {
			const load = (path: string) => import(/* @vite-ignore */ `/src/lib/${path}`);
			const wasm = (await load('wasm.ts')) as typeof import('../../src/lib/wasm.ts');
			const fixtures = (await load(
				'dev/fixtures.ts'
			)) as typeof import('../../src/lib/dev/fixtures.ts');
			const dataset = fixtures.createDemoDataset();
			wasm.__setWorkerFactoryForTests(fixtures.createDemoWorkerFactory(dataset));
			await wasm.getMessages('convo-design');
		});
		await expect(confirmDialog.getByTestId('leave-successor-select')).toBeVisible();
		await expect(confirmDialog.getByRole('button', { name: 'Promote and leave' })).toBeEnabled();

		await page.evaluate(async () => {
			const load = (path: string) => import(/* @vite-ignore */ `/src/lib/${path}`);
			const wasm = (await load('wasm.ts')) as typeof import('../../src/lib/wasm.ts');
			const fixtures = (await load(
				'dev/fixtures.ts'
			)) as typeof import('../../src/lib/dev/fixtures.ts');
			const dataset = fixtures.createDemoDataset();
			const createUnsupported = () => {
				const created = fixtures.createDemoWorkerFactory(dataset)();
				const origOpen = created.worker.openUnifiedClient;
				Object.assign(created.worker, {
					openUnifiedClient: async (...args: Parameters<typeof origOpen>) => ({
						...(await origOpen(...args)),
						roleManagementSupported: false
					})
				});
				return created;
			};
			wasm.__setWorkerFactoryForTests(createUnsupported);
			await wasm.getMessages('convo-design');
		});
		await expect(confirmDialog.getByTestId('leave-successor-select')).toHaveCount(0);
		await expect(confirmDialog).toContainText(
			'Role management is not available in this browser build yet'
		);
		await expect(confirmDialog.getByRole('button', { name: 'Leave group' })).toBeDisabled();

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
