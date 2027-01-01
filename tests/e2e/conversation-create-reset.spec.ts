import { expect, test } from '@playwright/test';
import type { Conversation, CreateInviteLinkInput } from '#lib/tauri.ts';

for (const stage of ['creation', 'failure', 'invite'] as const) {
	test(`a late group ${stage} reply leaves the replacement list and invite banner alone`, async ({
		page
	}) => {
		const errors: string[] = [];
		page.on('pageerror', (error) => errors.push(error.message));
		page.on('console', (message) => {
			if (message.type() === 'error') errors.push(message.text());
		});
		await page.route('**/*', (route) => {
			const url = new URL(route.request().url());
			if (['blob:', 'data:'].includes(url.protocol)) return route.continue();
			if (url.origin === 'http://localhost:1420') return route.continue();
			errors.push('Unexpected request to ' + url.host);
			return route.abort('blockedbyclient');
		});
		await page.goto('/?demo=inbox', { waitUntil: 'domcontentloaded' });
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Core Engineering');

		// Keep the normal dialog, stores and browser bridge. Delay one result
		// from the existing demo worker without touching the signed-in profile.
		const gate = await page.evaluateHandle(async (pauseAt) => {
			const load = (specifier: string) => import(/* @vite-ignore */ specifier);
			const { __setWorkerFactoryForTests } = (await load(
				'/src/lib/wasm.ts'
			)) as typeof import('#lib/wasm.ts');
			const { conversations } = (await load(
				'/src/lib/stores/conversations.ts'
			)) as typeof import('#lib/stores/conversations.ts');
			const { inviteLinksUi } = (await load(
				'/src/lib/stores/invite-links.ts'
			)) as typeof import('#lib/stores/invite-links.ts');
			const { createDemoDataset, createDemoWorkerFactory, DEMO_CONVO_IDS } = (await load(
				'/src/lib/dev/fixtures.ts'
			)) as typeof import('#lib/dev/fixtures.ts');
			const dataset = createDemoDataset();
			const original = [...dataset.conversations];
			const factory = createDemoWorkerFactory(dataset);
			const actions: string[] = [];
			const release = Promise.withResolvers<void>();
			let waiting = false;
			let createdId = '';
			const pause = async (action: string) => {
				actions.push(action);
				const failedCreation = pauseAt === 'failure' && action === 'creation';
				if (!failedCreation && pauseAt !== action) return;
				waiting = true;
				await release.promise;
				if (failedCreation) throw new Error('Previous group creation failed');
			};

			__setWorkerFactoryForTests(() => {
				const instance = factory();
				const worker = instance.worker;
				return {
					...instance,
					worker: {
						...worker,
						async createConversation(name: string, members: string[], description?: string) {
							const row = (await worker.createConversation(
								name,
								members,
								description
							)) as Conversation;
							createdId = row.id;
							await pause('creation');
							return row;
						},
						async createInviteLink(input: CreateInviteLinkInput) {
							const link = await worker.createInviteLink(input);
							await pause('invite');
							return link;
						}
					} as unknown as typeof worker
				};
			});
			return {
				isWaiting: () => waiting,
				reset() {
					conversations.reset();
					dataset.conversations = original;
					conversations.setItems(original, DEMO_CONVO_IDS.design);
				},
				async releaseReply() {
					release.resolve();
					// Let the worker's promise chain and Svelte update settle before
					// checking that the new form is still untouched.
					await new Promise(requestAnimationFrame);
				},
				snapshot() {
					let selectedId: string | null = null;
					let inserted = false;
					let banner = false;
					const stopList = conversations.subscribe((state) => {
						selectedId = state.selectedId;
						inserted = state.items.some((item) => item.id === createdId);
					});
					const stopBanner = inviteLinksUi.subscribe((state) => {
						banner = Boolean(state.soloBanners[createdId]);
					});
					stopList();
					stopBanner();
					return { actions, selectedId, inserted, banner };
				}
			};
		}, stage);

		const open = page.getByRole('button', { name: 'New conversation', exact: true });
		await open.click();
		const dialog = page.getByRole('dialog', { name: 'New conversation' });
		const group = dialog.getByRole('radio', { name: 'Group chat', exact: true });
		const title = dialog.getByLabel('Group name (optional)');
		await group.check();
		await title.fill('Earlier group');
		const submit = dialog.getByTestId('new-convo-submit');
		await submit.click();
		await expect.poll(() => gate.evaluate((g) => g.isWaiting())).toBe(true);
		await expect(submit).toBeDisabled();
		await page.screenshot({ path: test.info().outputPath('waiting.png') });
		await gate.evaluate((g) => g.reset());
		await expect(page.locator('dialog.new-convo-dialog')).toBeHidden();
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Design Review');
		await page.screenshot({ path: test.info().outputPath('replacement.png') });

		await open.click();
		await group.check();
		await expect(title).toHaveValue('');
		await title.fill('Replacement draft');
		await gate.evaluate((g) => g.releaseReply());
		await expect(title).toHaveValue('Replacement draft');
		await expect(submit).toBeEnabled();
		expect(await gate.evaluate((g) => g.snapshot())).toEqual({
			actions: stage === 'invite' ? ['creation', 'invite'] : ['creation'],
			selectedId: 'convo-design',
			inserted: false,
			banner: false
		});
		await page.screenshot({ path: test.info().outputPath('reopened.png') });
		await dialog.getByRole('button', { name: 'Cancel' }).click();
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Design Review');
		expect(errors).toEqual([]);
	});
}
