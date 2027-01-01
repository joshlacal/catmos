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

	for (const width of [1280, 375]) {
		test(`jump to latest stays clear of messages during editing at ${width}px`, async ({
			page
		}) => {
			await page.setViewportSize({ width, height: 812 });
			const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');
			await page.evaluate(async () => {
				const load = (path: string) => import(/* @vite-ignore */ `/src/lib/${path}`);
				const { messages } = (await load(
					'stores/messages.ts'
				)) as typeof import('../../src/lib/stores/messages.ts');
				const { DEMO_CURRENT_USER, DEMO_CONVO_IDS } = (await load(
					'dev/fixtures.ts'
				)) as typeof import('../../src/lib/dev/fixtures.ts');
				const cid = DEMO_CONVO_IDS.eng;
				messages.setConversationMessages(
					cid,
					Array.from({ length: 42 }, (_, i) => ({
						id: 'history-row-' + i,
						conversationId: cid,
						sequenceNumber: i + 1,
						senderDid: DEMO_CURRENT_USER.did,
						senderHandle: 'You',
						isOwn: true,
						status: 'sent',
						messageType: 'text',
						content: 'Check-in ' + (i + 1) + ' at noon',
						timestamp: new Date(1700000000000 + i * 1000).toISOString()
					}))
				);
			});

			const log = page.getByRole('log', { name: 'Messages' });
			const jump = page.getByRole('button', { name: 'Jump to latest' });
			// The virtual list paints estimated rows before measuring and pinning its tail.
			const fromEnd = () =>
				log.evaluate(async (el) => {
					await new Promise(requestAnimationFrame);
					await new Promise(requestAnimationFrame);
					return el.scrollHeight - el.clientHeight - el.scrollTop;
				});
			const checkPlacement = async () => {
				await expect(jump).toBeInViewport();
				const [button, viewport] = await Promise.all([jump.boundingBox(), log.boundingBox()]);
				expect(button!.y).toBeGreaterThanOrEqual(viewport!.y + viewport!.height);
				expect(await log.evaluate((el) => el.scrollTop)).toBe(0);
			};

			await expect.poll(fromEnd).toBeLessThanOrEqual(2);
			await log.evaluate((el) => (el.scrollTop = 0));
			await checkPlacement();
			const row = log.locator('[data-message-id="history-row-2"]');
			const originalTop = (await row.boundingBox())!.y;
			await row.hover();
			await row.getByRole('button', { name: 'More message actions' }).click();
			await page.getByRole('menuitem', { name: 'Edit', exact: true }).click();
			const editor = page.getByRole('region', { name: 'Editing message' });
			await expect(editor).toBeVisible();
			const input = page.getByRole('region', { name: 'Message composer' }).locator('textarea');
			await input.fill('Check-in\nstarts\nat\nnoon.');
			await checkPlacement();
			await input.press('Escape');
			await expect(editor).toHaveCount(0);
			await checkPlacement();
			expect((await row.boundingBox())!.y).toBeCloseTo(originalTop, 0);

			await jump.press('Enter');
			await expect(log).toBeFocused();
			await expect(jump).toHaveCount(0);
			await expect.poll(fromEnd).toBeLessThanOrEqual(2);

			// Returning the button's space must not pull the remaining messages to the end.
			await log.evaluate((el) => (el.scrollTop = el.scrollHeight - el.clientHeight - 140));
			await expect(jump).toBeInViewport();
			const before = await log.evaluate(
				(el) => (el.scrollTop = el.scrollHeight - el.clientHeight - 90)
			);
			await expect(jump).toHaveCount(0);
			const after = await log.evaluate(async (el) => {
				await new Promise(requestAnimationFrame);
				await new Promise(requestAnimationFrame);
				return el.scrollTop;
			});
			expect(Math.abs(after - before)).toBeLessThanOrEqual(2);
			expect(pageErrors).toEqual([]);
			expect(consoleErrors).toEqual([]);
		});

		test(`load earlier messages survives a window of edits and a failed page at ${width}px`, async ({
			page
		}, testInfo) => {
			await page.setViewportSize({ width, height: 812 });
			const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');
			await expect(page.locator('.chat-header .chat-title')).toHaveText('Core Engineering');
			await page.evaluate(async () => {
				const load = (path: string) => import(/* @vite-ignore */ `/src/lib/${path}`);
				const api = (await load('wasm.ts')) as typeof import('../../src/lib/wasm.ts');
				const { messages } = (await load(
					'stores/messages.ts'
				)) as typeof import('../../src/lib/stores/messages.ts');
				const fixtures = (await load(
					'dev/fixtures.ts'
				)) as typeof import('../../src/lib/dev/fixtures.ts');
				const dataset = fixtures.createDemoDataset();
				const cid = fixtures.DEMO_CONVO_IDS.eng;
				const original = {
					...dataset.messagesByConvo.get(cid)![0],
					id: 'history-1',
					sequenceNumber: 1,
					content: 'Original text'
				};
				const rows = [
					original,
					...Array.from({ length: 1000 }, (_, i) => ({
						...original,
						id: 'history-' + (i + 2),
						sequenceNumber: i + 2,
						content: '',
						messageType: 'edit',
						edit: {
							messageId: original.id,
							targetSeq: 1,
							replacementText: 'Edited version ' + (i + 1)
						}
					}))
				];
				const demo = fixtures.createDemoWorkerFactory(dataset)();
				const read = demo.worker.getMessages;
				let failed = false;
				Object.assign(demo.worker, {
					getMessages: async (room: string, before?: string, mark?: boolean, limit = 50) => {
						if (room !== cid) return read(room, before, mark, limit);
						if (before === '452' && !failed) {
							failed = true;
							throw new Error('temporary fixture failure');
						}
						return rows
							.filter((row) => !before || row.sequenceNumber < Number(before))
							.slice(-limit);
					}
				});
				messages.reset();
				api.__setWorkerFactoryForTests(() => demo);
				await messages.load(cid);
			});
			const thread = page.locator('#main-thread');
			const earlier = thread.getByRole('button', { name: 'Load earlier messages' });
			await expect(earlier).toBeInViewport();
			await earlier.click();
			const failure = thread.locator('.load-older-row').getByRole('alert');
			await expect(failure).toHaveText('Couldn’t load earlier messages.');
			const retry = thread.getByRole('button', { name: 'Retry', exact: true });
			await expect(retry).toBeInViewport();
			await page.screenshot({ path: testInfo.outputPath('retry.png'), animations: 'disabled' });
			await retry.click();
			await expect(earlier).toBeInViewport();
			await earlier.click();
			await expect(thread).toContainText('Edited version 1000');
			await expect(thread).not.toContainText('Original text');
			await expect(earlier).toHaveCount(0);
			await page.screenshot({ path: testInfo.outputPath('recovered.png'), animations: 'disabled' });
			expect(pageErrors).toEqual([]);
			expect(consoleErrors).toEqual([]);
		});
	}

	test('preserves pasted edit and tombstone JSON examples as literal text in bubbles, preview, edit field, and reload', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=inbox');

		const composerRegion = page.getByRole('region', { name: 'Message composer' });
		const input = composerRegion.locator('textarea');
		const sendButton = composerRegion.getByRole('button', { name: 'Send message' });

		const editExample = JSON.stringify({
			version: 1,
			messageType: 'edit',
			edit: {
				$type: 'blue.catbird.chat.defs#editFrameBody',
				target: {
					targetSeq: 42,
					targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
				},
				replacementText: 'Fixed typo'
			}
		});
		const tombstoneExample = JSON.stringify({
			version: 1,
			messageType: 'tombstone',
			tombstone: {
				$type: 'blue.catbird.chat.defs#tombstoneFrameBody',
				target: {
					targetSeq: 42,
					targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
				}
			}
		});

		// Paste & send edit JSON example: appears literally in thread and active sidebar preview
		await input.fill(editExample);
		await sendButton.click();
		const editBubbleRow = page.locator('article.message-row', { hasText: editExample }).first();
		await expect(editBubbleRow).toBeVisible();
		const activeConvoRow = page.locator('.convo-row.selected').first();
		await expect(activeConvoRow).toContainText('"messageType":"edit"');

		// Open inline Edit on the pasted edit JSON message: both EditPreview and textarea keep the literal JSON
		const messageActionsMenu = page.getByRole('menu', { name: 'Message actions' });
		await editBubbleRow.hover();
		await editBubbleRow.getByRole('button', { name: 'More message actions' }).click();
		await messageActionsMenu.getByRole('menuitem', { name: 'Edit' }).click();

		const editBanner = composerRegion.getByRole('region', { name: 'Editing message' });
		await expect(editBanner).toBeVisible();
		await expect(editBanner).toContainText('"messageType":"edit"');
		await expect(input).toHaveValue(editExample);
		await input.press('Escape');
		await expect(editBanner).toHaveCount(0);

		// Paste & send tombstone JSON example: appears literally in thread and active sidebar preview
		await input.fill(tombstoneExample);
		await sendButton.click();
		const tombstoneBubbleRow = page
			.locator('article.message-row', { hasText: tombstoneExample })
			.first();
		await expect(tombstoneBubbleRow).toBeVisible();
		await expect(activeConvoRow).toContainText('"messageType":"tombstone"');

		// Trigger a local store reload (refreshLocal) and verify both pasted JSON bubbles & preview survive
		await page.evaluate(async () => {
			const load = (p: string) => import(/* @vite-ignore */ `/src/lib/${p}`);
			const msgStore = (await load(
				'stores/messages.ts'
			)) as typeof import('../../src/lib/stores/messages.ts');
			const convoStore = (await load(
				'stores/conversations.ts'
			)) as typeof import('../../src/lib/stores/conversations.ts');
			await msgStore.messages.refreshLocal('convo-eng');
			await convoStore.conversations.load();
		});
		await expect(
			page.locator('article.message-row', { hasText: editExample }).first()
		).toBeVisible();
		await expect(
			page.locator('article.message-row', { hasText: tombstoneExample }).first()
		).toBeVisible();
		await expect(activeConvoRow).toContainText('"messageType":"tombstone"');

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
				heading: /Welcome back, Alice Mercer|Approve this device|Unlock your chats/i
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

	test('StepRestore passkey-only backup without PRF support explains how to retry elsewhere and keeps reset secondary', async ({
		page
	}) => {
		await page.addInitScript(() => {
			Object.defineProperty(window, 'PublicKeyCredential', {
				value: {
					getClientCapabilities: async () => ({
						passkeyPlatformAuthenticator: false,
						conditionalGet: false
					})
				},
				configurable: true
			});
		});

		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=welcome-restore');
		await expect(page).toHaveURL(/\/welcome/);

		await page.evaluate(async () => {
			const load = (p: string) => import(/* @vite-ignore */ `/src/lib/${p}`);
			const mod = (await load(
				'stores/enrollment.ts'
			)) as typeof import('../../src/lib/stores/enrollment.ts');
			mod.setChatEnrollment({
				did: 'did:plc:alice0001',
				state: 'needs_restore',
				firstDevice: false,
				approverAvailable: false,
				protected: true,
				recoveryPresence: {
					local_state: false,
					mailbox_epoch: true,
					pds_head: true,
					ds_head: true,
					archive_exists: true,
					requires_recovery: true,
					has_recovery_code: false,
					has_passkey_prf: true,
					recovery_methods: ['passkey']
				}
			});
		});

		await page
			.getByRole('button', { name: /Continue|Restore|Next/i })
			.first()
			.click();

		await expect(page.locator('[data-step-heading]')).toHaveText('Unlock your chats');
		const lede = page.locator('.wl-lede');
		await expect(lede).toContainText(/cannot unlock\s+passkey backups/i);
		await expect(lede).toContainText(/compatible browser/i);
		await expect(lede).not.toContainText(/Unlock your chats using your passkey\./i);

		const unsupportedNote = page.getByTestId('passkey-unsupported-note');
		await expect(unsupportedNote).toBeVisible();
		await expect(unsupportedNote).toContainText(/compatible\s+browser or origin/i);
		await expect(unsupportedNote).not.toContainText(/recovery code|QR pairing|another device/i);

		await expect(page.getByRole('button', { name: /Use your passkey/i })).toHaveCount(0);
		await expect(page.getByRole('button', { name: /Enter recovery code/i })).toHaveCount(0);
		await expect(page.getByRole('button', { name: /Approve from another device/i })).toHaveCount(0);
		await expect(page.getByTestId('passkey-rpid-mismatch-note')).toHaveCount(0);

		const signOutBtn = page.getByTestId('restore-sign-out-btn');
		const destructiveFallback = page.getByTestId('restore-destructive-fallback');
		const startFreshBtn = page.getByTestId('restore-start-fresh-btn');
		await expect(signOutBtn).toBeVisible();
		await expect(destructiveFallback).toBeVisible();
		await expect(startFreshBtn).toBeVisible();
		await expect(startFreshBtn).not.toHaveClass(/\bwl-choice\b/);

		const signOutBox = await signOutBtn.boundingBox();
		const resetBox = await startFreshBtn.boundingBox();
		expect(signOutBox && resetBox && signOutBox.y < resetBox.y).toBe(true);

		// Clicking the secondary destructive fallback still requires explicit confirmation.
		await startFreshBtn.click();
		await expect(page.getByTestId('restore-reset-confirm')).toBeVisible();
		await page.getByTestId('restore-reset-cancel-btn').click();
		await expect(page.getByTestId('passkey-unsupported-note')).toBeVisible();

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('StepRestore passkey-only backup with RP mismatch avoids false alternatives and explains origin retry', async ({
		page
	}) => {
		await page.addInitScript(() => {
			Object.defineProperty(window, 'PublicKeyCredential', {
				value: {
					getClientCapabilities: async () => ({
						passkeyPlatformAuthenticator: true,
						conditionalGet: true
					})
				},
				configurable: true
			});
		});

		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=welcome-restore');
		await expect(page).toHaveURL(/\/welcome/);

		await page.evaluate(async () => {
			const load = (p: string) => import(/* @vite-ignore */ `/src/lib/${p}`);
			const mod = (await load(
				'stores/enrollment.ts'
			)) as typeof import('../../src/lib/stores/enrollment.ts');
			mod.setChatEnrollment({
				did: 'did:plc:alice0001',
				state: 'needs_restore',
				firstDevice: false,
				approverAvailable: false,
				protected: true,
				recoveryPresence: {
					local_state: false,
					mailbox_epoch: true,
					pds_head: true,
					ds_head: true,
					archive_exists: true,
					requires_recovery: true,
					has_recovery_code: false,
					has_passkey_prf: true,
					recovery_methods: ['passkey']
				}
			});
		});

		await page
			.getByRole('button', { name: /Continue|Restore|Next/i })
			.first()
			.click();

		await expect(page.locator('[data-step-heading]')).toHaveText('Unlock your chats');
		const mismatchNote = page.getByTestId('passkey-rpid-mismatch-note');
		await expect(mismatchNote).toBeVisible();
		await expect(mismatchNote).toContainText(/compatible browser or web address/i);
		await expect(mismatchNote).not.toContainText(/recovery code|QR pairing|another device/i);

		const lede = page.locator('.wl-lede');
		await expect(lede).toContainText(/different app or web\s+address/i);
		await expect(lede).not.toContainText(/Unlock your chats using your passkey\./i);

		await expect(page.getByRole('button', { name: /Use your passkey/i })).toHaveCount(0);
		await expect(page.getByRole('button', { name: /Enter recovery code/i })).toHaveCount(0);
		await expect(page.getByRole('button', { name: /Approve from another device/i })).toHaveCount(0);
		await expect(page.getByTestId('passkey-unsupported-note')).toHaveCount(0);

		const signOutBtn = page.getByTestId('restore-sign-out-btn');
		const startFreshBtn = page.getByTestId('restore-start-fresh-btn');
		await expect(signOutBtn).toBeVisible();
		await expect(startFreshBtn).toBeVisible();
		await expect(startFreshBtn).not.toHaveClass(/\bwl-choice\b/);

		const signOutBox = await signOutBtn.boundingBox();
		const resetBox = await startFreshBtn.boundingBox();
		expect(signOutBox && resetBox && signOutBox.y < resetBox.y).toBe(true);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('StepRestore code-only backup offers recovery code entry without passkey notices and keeps reset secondary', async ({
		page
	}) => {
		await page.addInitScript(() => {
			Object.defineProperty(window, 'PublicKeyCredential', {
				value: {
					getClientCapabilities: async () => ({
						passkeyPlatformAuthenticator: true,
						conditionalGet: true
					})
				},
				configurable: true
			});
		});

		const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=welcome-restore');
		await expect(page).toHaveURL(/\/welcome/);

		await page.evaluate(async () => {
			const load = (p: string) => import(/* @vite-ignore */ `/src/lib/${p}`);
			const mod = (await load(
				'stores/enrollment.ts'
			)) as typeof import('../../src/lib/stores/enrollment.ts');
			mod.setChatEnrollment({
				did: 'did:plc:alice0001',
				state: 'needs_restore',
				firstDevice: false,
				approverAvailable: false,
				protected: true,
				recoveryPresence: {
					local_state: false,
					mailbox_epoch: true,
					pds_head: true,
					ds_head: true,
					archive_exists: true,
					requires_recovery: true,
					has_recovery_code: true,
					has_passkey_prf: false,
					recovery_methods: ['code']
				}
			});
		});

		await page
			.getByRole('button', { name: /Continue|Restore|Next/i })
			.first()
			.click();

		await expect(page.locator('[data-step-heading]')).toHaveText('Unlock your chats');
		await expect(page.locator('.wl-lede')).toContainText(/40-character\s+recovery code/i);

		const codeBtn = page.getByRole('button', { name: /Enter recovery code/i });
		await expect(codeBtn).toBeVisible();
		await expect(page.getByRole('button', { name: /Use your passkey/i })).toHaveCount(0);
		await expect(page.getByRole('button', { name: /Approve from another device/i })).toHaveCount(0);
		await expect(page.getByTestId('passkey-rpid-mismatch-note')).toHaveCount(0);
		await expect(page.getByTestId('passkey-unsupported-note')).toHaveCount(0);

		const signOutBtn = page.getByTestId('restore-sign-out-btn');
		const startFreshBtn = page.getByTestId('restore-start-fresh-btn');
		await expect(signOutBtn).toBeVisible();
		await expect(startFreshBtn).toBeVisible();
		await expect(startFreshBtn).not.toHaveClass(/\bwl-choice\b/);

		const codeBox = await codeBtn.boundingBox();
		const resetBox = await startFreshBtn.boundingBox();
		expect(codeBox && resetBox && codeBox.y < resetBox.y).toBe(true);

		await codeBtn.click();
		await expect(page.locator('#welcome-recovery-code')).toBeVisible();
		await page.getByRole('button', { name: 'Back' }).click();
		await expect(codeBtn).toBeVisible();

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});
});
