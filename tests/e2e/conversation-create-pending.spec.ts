import { expect, test, type Page } from '@playwright/test';
import type { CreateInviteLinkInput } from '#lib/tauri.ts';

type Stage = 'creation' | 'invite' | 'failure' | 'invite failure';
const createCall = ['create', 'First title', 'Original text'];
const expectedFailure = '[catmos] create group failed Error: Offline demo rejected group';

async function delayWorker(page: Page, stage: Stage) {
	// Pause the existing local worker after submit. A failed first call creates
	// nothing, so a successful retry must send the edited fields exactly once.
	return page.evaluateHandle(async (step) => {
		const load = (specifier: string) => import(/* @vite-ignore */ specifier);
		const { __setWorkerFactoryForTests } = (await load(
			'/src/lib/wasm.ts'
		)) as typeof import('#lib/wasm.ts');
		const { createDemoDataset, createDemoWorkerFactory } = (await load(
			'/src/lib/dev/fixtures.ts'
		)) as typeof import('#lib/dev/fixtures.ts');
		const { conversations } = (await load(
			'/src/lib/stores/conversations.ts'
		)) as typeof import('#lib/stores/conversations.ts');
		const { inviteLinksUi } = (await load(
			'/src/lib/stores/invite-links.ts'
		)) as typeof import('#lib/stores/invite-links.ts');
		const dataset = createDemoDataset();
		const original = [...dataset.conversations];
		const create = createDemoWorkerFactory(dataset);
		const waitForLink = step === 'invite' || step === 'invite failure';
		const release = Promise.withResolvers<void>();
		const calls: string[][] = [];
		let id = '';
		let pending = false;
		async function wait() {
			pending = true;
			await release.promise;
		}
		__setWorkerFactoryForTests(() => {
			const instance = create();
			const worker = instance.worker;
			return {
				...instance,
				worker: {
					...worker,
					async createConversation(name: string, members: string[], description?: string) {
						calls.push(['create', name, description ?? '']);
						if (!waitForLink && calls.length === 1) {
							await wait();
							if (step === 'failure') {
								throw new Error('Offline demo rejected group');
							}
						}
						const created = await worker.createConversation(name, members, description);
						id = created.id;
						return created;
					},
					async createInviteLink(input: CreateInviteLinkInput) {
						calls.push([input.conversationId === id ? 'invite' : 'wrong group']);
						if (waitForLink) await wait();
						if (step === 'invite failure') throw new Error('Offline demo rejected invite');
						return worker.createInviteLink(input);
					}
				} as unknown as typeof worker
			};
		});
		return {
			pending: () => pending,
			async release() {
				release.resolve();
				await new Promise(requestAnimationFrame);
			},
			calls: () => calls,
			reset() {
				conversations.reset();
				conversations.setItems(original, 'convo-design');
			},
			snapshot() {
				let inserted = false;
				let banner = false;
				conversations.subscribe((state) => {
					inserted = state.items.some((item) => item.id === id);
				})();
				inviteLinksUi.subscribe((state) => {
					banner = Boolean(state.soloBanners[id]);
				})();
				return { inserted, banner };
			}
		};
	}, stage);
}

async function pendingForm(page: Page, mobile: boolean, stage: Stage) {
	const errors: string[] = [];
	page.on('pageerror', (error) => errors.push(error.message));
	page.on('console', (message) => {
		if (message.type() === 'error') errors.push(message.text().split('\n')[0]);
	});
	await page.route('**/*', (route) => {
		const url = new URL(route.request().url());
		if (['blob:', 'data:'].includes(url.protocol)) return route.continue();
		if (url.origin === 'http://localhost:1420' && !url.pathname.includes('/xrpc/'))
			return route.continue();
		errors.push('Unexpected request to ' + url.host);
		return route.abort('blockedbyclient');
	});
	await page.goto('/?demo=inbox', { waitUntil: 'domcontentloaded' });
	const header = page.locator('.chat-header .chat-title');
	await expect(header).toHaveText('Core Engineering');
	if (mobile) await page.getByRole('button', { name: 'Back to conversations' }).tap();
	const gate = await delayWorker(page, stage);
	await page.getByRole('button', { name: 'New conversation', exact: true }).click();
	const dialog = page.getByRole('dialog', { name: 'New conversation' });
	await dialog.getByRole('radio', { name: 'Group chat', exact: true }).check();
	const name = dialog.getByLabel('Group name (optional)');
	const description = dialog.getByLabel('Description (optional)');
	const members = dialog.getByRole('searchbox', { name: 'Members (optional)' });
	const contact = dialog.getByRole('button', { name: /Wren Alder/ });
	const direct = dialog.getByRole('radio', { name: 'Direct message' });
	const submit = dialog.getByTestId('new-convo-submit');
	const cancel = dialog.getByRole('button', { name: 'Cancel' });
	await name.fill('First title');
	await description.fill('Original text');
	if (mobile && stage === 'failure') {
		// Approximate the reduced visual space above an onscreen keyboard.
		await page.setViewportSize({ width: 390, height: 480 });
		await expect(submit).toBeInViewport();
	}
	await submit.click();
	await expect.poll(() => gate.evaluate((g) => g.pending())).toBe(true);
	await expect(submit).toBeDisabled();
	await expect(cancel).toBeDisabled();
	const hide = dialog.getByRole('button', { name: 'Hide', exact: true });
	await expect(hide).toBeInViewport();
	await expect(dialog.getByText('Hiding keeps this request running.')).toBeInViewport();
	const fields = [name, description, members, contact, direct];
	for (const control of fields) {
		await expect(control).toBeDisabled();
	}
	const hint = dialog.getByTestId('solo-group-hint');
	await hint.scrollIntoViewIfNeeded();
	const hintBounds = await hint.boundingBox();
	const footer = await dialog.locator('footer').boundingBox();
	expect(hintBounds!.y + hintBounds!.height).toBeLessThanOrEqual(footer!.y + 1);
	await name.scrollIntoViewIfNeeded();
	await page.screenshot({ path: test.info().outputPath('pending.png') });
	return { gate, errors, dialog, name, description, header, fields, submit, hide, cancel };
}

for (const mobile of [false, true]) {
	test.describe(mobile ? 'mobile group form' : 'desktop group form', () => {
		test.use({
			viewport: mobile ? { width: 390, height: 844 } : { width: 1280, height: 800 },
			isMobile: mobile,
			hasTouch: mobile
		});

		for (const stage of ['creation', 'invite'] as const) {
			test('opens the new room after delayed ' + stage, async ({ page }) => {
				const { gate, errors, dialog, header } = await pendingForm(page, mobile, stage);
				await gate.evaluate((g) => g.release());
				await expect(dialog).toBeHidden();
				await expect(header).toHaveText('First title');
				expect(await gate.evaluate((g) => g.calls())).toEqual([createCall, ['invite']]);
				expect(errors).toEqual([]);
				await page.screenshot({ path: test.info().outputPath('created.png') });
			});
		}

		for (const action of ['retry', 'dismiss']) {
			test('restores the fields after failure for ' + action, async ({ page }) => {
				const { gate, errors, dialog, name, description, header, fields, submit, cancel } =
					await pendingForm(page, mobile, 'failure');
				await gate.evaluate((g) => g.release());
				await expect(dialog.locator('.submit-error')).toBeFocused();
				await expect(dialog.locator('.submit-error')).toBeInViewport();
				await page.screenshot({ path: test.info().outputPath('failure.png') });
				for (const control of [...fields, submit, cancel]) await expect(control).toBeEnabled();
				await expect(name).toHaveValue('First title');
				await expect(description).toHaveValue('Original text');
				const expected = [createCall];
				if (action === 'dismiss') {
					if (mobile) await page.touchscreen.tap(4, 4);
					else await page.keyboard.press('Escape');
				} else {
					await name.fill('Revised title');
					await description.fill('Edited text');
					await page.screenshot({ path: test.info().outputPath('retry.png') });
					await submit.click();
					expected.push(['create', 'Revised title', 'Edited text'], ['invite']);
					await expect(header).toHaveText('Revised title');
				}
				await expect(dialog).toBeHidden();
				expect(await gate.evaluate((g) => g.calls())).toEqual(expected);
				expect(errors).toEqual([expectedFailure]);
			});
		}

		for (const stage of ['creation', 'invite', 'stall', 'reset'] as const) {
			test('keeps a newer chat and draft after hiding during ' + stage, async ({ page }) => {
				const { gate, errors, dialog, hide, header } = await pendingForm(
					page,
					mobile,
					stage === 'invite' ? 'invite' : 'creation'
				);
				if (stage === 'creation') await page.keyboard.press('Escape');
				else if (stage === 'invite') {
					if (mobile) await page.touchscreen.tap(4, 4);
					else await page.mouse.click(4, 4);
				} else await hide.click();
				await expect(dialog).toBeHidden();
				await page.keyboard.press('Escape');
				await page
					.getByRole('button', { name: /Design Review/i })
					.first()
					.click();
				await expect(header).toHaveText('Design Review');
				const composer = page.getByRole('region', { name: 'Message composer' }).locator('textarea');
				if (stage === 'reset') await gate.evaluate((g) => g.reset());
				await composer.fill('Unsent text for Design');
				if (stage !== 'stall') await gate.evaluate((g) => g.release());
				const completed = stage === 'creation' || stage === 'invite';
				await expect
					.poll(() => gate.evaluate((g) => g.snapshot()))
					.toEqual({ inserted: completed, banner: completed });
				await expect(header).toHaveText('Design Review');
				await expect(composer).toHaveValue('Unsent text for Design');
				expect(await gate.evaluate((g) => g.calls())).toEqual(
					completed ? [createCall, ['invite']] : [createCall]
				);
				expect(errors).toEqual([]);
				await page.screenshot({ path: test.info().outputPath('hidden.png') });
			});
		}

		for (const stage of ['creation', 'failure', 'invite failure'] as const) {
			test(
				'reports background ' + stage + ' without closing a replacement form',
				async ({ page }) => {
					const { gate, errors, dialog, name, submit, hide, cancel, header } = await pendingForm(
						page,
						mobile,
						stage
					);
					await hide.click();
					await expect(dialog).toBeHidden();
					await page.getByRole('button', { name: 'New conversation', exact: true }).click();
					await dialog.getByRole('radio', { name: 'Group chat', exact: true }).check();
					await name.fill('Replacement draft');
					await gate.evaluate((g) => g.release());
					await expect(name).toHaveValue('Replacement draft');
					await expect(submit).toBeEnabled();
					await page.screenshot({ path: test.info().outputPath('replacement.png') });
					await cancel.click();
					const text =
						stage === 'failure'
							? 'Could not confirm group creation'
							: stage === 'invite failure'
								? 'Group created, but the invite link is unavailable'
								: 'Created "First title" with an invite link.';
					await expect(page.locator('.toast-message').filter({ hasText: text })).toBeVisible();
					await page.screenshot({ path: test.info().outputPath('outcome.png') });
					if (stage === 'invite failure') {
						await page.getByRole('button', { name: 'Open group', exact: true }).click();
						await expect(header).toHaveText('First title');
					}
					expect(await gate.evaluate((g) => g.calls())).toEqual(
						stage === 'failure' ? [createCall] : [createCall, ['invite']]
					);
					expect(errors).toEqual(stage === 'failure' ? [expectedFailure] : []);
				}
			);
		}
	});
}
