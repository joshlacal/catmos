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

	for (const state of [
		'active',
		'idle',
		'cold',
		'missing scopes',
		'opted out',
		'switch account'
	] as const) {
		test(`Backup only overlaps the Spaces probe with an open, authorized client (${state})`, async ({
			page
		}) => {
			const { pageErrors, consoleErrors } = await bootDemo(page, '/?demo=settings');
			// Hold the server probe open. Check ordering without a latency threshold.
			const probe = await page.evaluateHandle(async (state) => {
				const fixturesPath = '/src/lib/dev/fixtures.ts';
				const wasmPath = '/src/lib/wasm.ts';
				const enrollmentPath = '/src/lib/stores/enrollment.ts';
				const fixtures = (await import(
					/* @vite-ignore */ fixturesPath
				)) as typeof import('../../src/lib/dev/fixtures.ts');
				const wasm = (await import(
					/* @vite-ignore */ wasmPath
				)) as typeof import('../../src/lib/wasm.ts');
				const enrollment = (await import(
					/* @vite-ignore */ enrollmentPath
				)) as typeof import('../../src/lib/stores/enrollment.ts');
				const data = fixtures.createDemoDataset();
				const instance = fixtures.createDemoWorkerFactory(data)();
				const authPath = '/src/lib/stores/auth.ts';
				const { auth } = (await import(
					/* @vite-ignore */ authPath
				)) as typeof import('../../src/lib/stores/auth.ts');
				const { oauthPdsExchange, listRegisteredDevices, openUnifiedClient } = instance.worker;
				const counts = { probes: 0, devices: 0, opens: 0 };
				let release!: () => void;
				const held = new Promise<void>((resolve) => {
					release = resolve;
				});
				Object.assign(instance.worker, {
					oauthPdsExchange: async (...args: Parameters<typeof oauthPdsExchange>) => {
						counts.probes++;
						await held;
						const response = await oauthPdsExchange(...args);
						return state === 'cold' ? { ...response, status: 501 } : response;
					},
					openUnifiedClient: async (...args: Parameters<typeof openUnifiedClient>) => {
						counts.opens++;
						return openUnifiedClient(...args);
					},
					listRegisteredDevices: async () => {
						counts.devices++;
						return listRegisteredDevices();
					}
				});
				wasm.__setWorkerFactoryForTests(() => instance);
				if (state !== 'cold') await wasm.initWasm(data.user.did);
				if (state === 'opted out') {
					const uiPath = '/src/lib/labyrinth-ui.ts';
					const { setMlsOptedInForDid } = (await import(
						/* @vite-ignore */ uiPath
					)) as typeof import('../../src/lib/labyrinth-ui.ts');
					setMlsOptedInForDid(data.user.did, false);
				}
				if (state === 'missing scopes') auth.setUser({ ...data.user, grantedScopes: [] });
				enrollment.setChatEnrollment({
					did: data.user.did,
					state: state === 'idle' ? 'idle' : 'active'
				});
				const switchDid = () =>
					auth.setUser({
						...data.user,
						did: 'did:plc:aaaaaaaaaaaaaaaaaaaaaaaa',
						grantedScopes: []
					});
				return { counts, release, switchDid };
			}, state);
			await page.getByRole('tab', { name: 'Backup', exact: true }).click();
			const readCounts = () => probe.evaluate(({ counts }) => counts);
			await expect.poll(readCounts).toEqual({
				probes: 1,
				devices: state === 'active' || state === 'switch account' ? 1 : 0,
				opens: state === 'cold' ? 0 : 1
			});
			const sync = page.getByRole('button', { name: 'Sync now', exact: true });
			await expect(sync).toBeHidden();
			if (state === 'switch account') {
				await probe.evaluate(({ switchDid }) => switchDid());
				await expect.poll(async () => (await readCounts()).probes).toBe(2);
			}
			await probe.evaluate(({ release }) => release());
			if (state === 'active' || state === 'idle') {
				await expect(sync).toBeVisible();
				expect(await readCounts()).toEqual({ probes: 1, devices: 1, opens: 1 });
			} else if (state === 'opted out') {
				await expect(page.getByText('Setting up your backup…')).toBeVisible();
				await expect(sync).toBeHidden();
				expect((await readCounts()).devices).toBe(0);
			} else {
				await expect(
					page.getByText(
						state === 'cold' ? /doesn't support ATProto Spaces/ : /needs permission to store/
					)
				).toBeVisible();
				await expect(sync).toBeHidden();
				if (state === 'switch account') {
					await expect(page.getByText('Backup is on', { exact: true })).toBeHidden();
					expect((await readCounts()).devices).toBe(1);
				}
			}
			expect(pageErrors).toEqual([]);
			expect(consoleErrors).toEqual([]);
		});
	}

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
