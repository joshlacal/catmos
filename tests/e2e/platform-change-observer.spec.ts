import { expect, test, type Page } from '@playwright/test';

async function bootOfflineInbox(page: Page): Promise<{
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

	await page.goto('/?demo=inbox', { waitUntil: 'domcontentloaded' });
	await page.waitForFunction(() => document.documentElement.dataset.catmosDemo === 'true', null, {
		timeout: 15_000
	});

	return { pageErrors, consoleErrors };
}

test.describe('Browser platform-change observer worker binding', () => {
	test('shows rooms committed after startup without reloading the active chat or syncing again', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootOfflineInbox(page);
		const title = page.locator('.chat-header .chat-title');
		await expect(title).toHaveText('Core Engineering');
		type Probe = { arrive: (via: 'ticket' | 'event' | 'poll') => void; networkLists: () => number };
		await page.evaluate(async () => {
			const load = <T>(path: string): Promise<T> => import(/* @vite-ignore */ path);
			const api = await load<typeof import('../../src/lib/wasm.ts')>('/src/lib/wasm.ts');
			const fixtures = await load<typeof import('../../src/lib/dev/fixtures.ts')>(
				'/src/lib/dev/fixtures.ts'
			);
			const { auth } =
				await load<typeof import('../../src/lib/stores/auth.ts')>('/src/lib/stores/auth.ts');
			const { setChatEnrollment } = await load<typeof import('../../src/lib/stores/enrollment.ts')>(
				'/src/lib/stores/enrollment.ts'
			);
			const { setWelcomeDone } =
				await load<typeof import('../../src/lib/onboarding.ts')>('/src/lib/onboarding.ts');
			const data = fixtures.createDemoDataset();
			const fake = fixtures.createDemoWorkerFactory(data)();
			const registered = Promise.withResolvers<void>();
			const listed = Promise.withResolvers<void>();
			let networkLists = 0;
			type Callback = (value: unknown) => void;
			Object.assign(fake.worker, {
				subscribe: async (id: string, _message: Callback, event: Callback, status: Callback) => {
					if (id !== '*') throw new Error('Unexpected room subscription');
					status('connecting');
					const probe: Probe = {
						networkLists: () => networkLists,
						arrive(via) {
							const conversationId = crypto.randomUUID();
							data.conversations.push({
								id: conversationId,
								displayName: 'New group via ' + via,
								isGroup: true,
								members: [],
								unreadCount: 0,
								lastMessageAt: new Date().toISOString()
							});
							if (via === 'ticket') status('connected');
							else if (via === 'poll') event({ type: 'messagesChanged' });
							else event({ type: 'inviteLinksUpdated', data: { conversationId } });
						}
					};
					Object.assign(window, { roomProbe: probe });
					registered.resolve();
				},
				listConversations: async (sync = true) => {
					const rows = data.conversations.map((c) => ({ ...c }));
					if (sync) {
						networkLists++;
						listed.resolve();
					}
					return rows;
				}
			});
			api.__setWorkerFactoryForTests(() => fake);
			await api.initWasm(data.user.did);
			setWelcomeDone(data.user.did, true);
			// The demo short-circuits subscription startup. Exercise the normal page effect
			// with the same offline user and deterministic worker results.
			delete document.documentElement.dataset.catmosDemo;
			setChatEnrollment({ did: data.user.did, state: 'active' });
			auth.setUser({ ...data.user });
			await Promise.all([registered.promise, listed.promise]);
		});
		for (const via of ['ticket', 'event', 'poll'] as const) {
			await page.evaluate(
				(via) => (window as unknown as { roomProbe: Probe }).roomProbe.arrive(via),
				via
			);
			await expect(
				page.locator('#sidebar').getByText('New group via ' + via, { exact: true })
			).toBeVisible();
			await expect(title).toHaveText('Core Engineering');
		}
		expect(
			await page.evaluate(() =>
				(window as unknown as { roomProbe: Probe }).roomProbe.networkLists()
			)
		).toBe(1);
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('ignores delayed callbacks from a replaced worker and shows one dismissible notice for the current worker', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootOfflineInbox(page);

		await expect(page.locator('.chat-header .chat-title')).toHaveText('Core Engineering');
		const notices = page.locator('[data-testid="peer-security-notice"]');
		await expect(notices).toHaveCount(0);

		const setupSummary = await page.evaluate(async () => {
			const wasmModulePath = '/src/lib/wasm.ts';
			const wasm = (await import(/* @vite-ignore */ wasmModulePath)) as {
				getPlatformChangeObservationStatus: () => string;
				__setWorkerFactoryForTests: (factory: unknown) => void;
				getMessages: (conversationId: string) => Promise<unknown>;
			};
			const initialStatus = wasm.getPlatformChangeObservationStatus();

			type ObserverFn = (payload: unknown) => void;
			interface SyntheticWorkerRecord {
				terminated: boolean;
				observer: ObserverFn | null;
				registrations: number;
			}

			const records: SyntheticWorkerRecord[] = [];
			const createSyntheticFactory = () => {
				return () => {
					const record: SyntheticWorkerRecord = {
						terminated: false,
						observer: null,
						registrations: 0
					};
					records.push(record);

					const worker = {
						oauthRestoreSession: async () => ({
							did: 'did:plc:alice0001',
							handle: 'alice.bsky.social',
							pds: 'https://pds.example.test',
							grantedScopes: []
						}),
						openUnifiedClient: async (params: { accountDid: string }) => ({
							accountDid: params.accountDid,
							accountDidHash: 'alice-demo-hash'
						}),
						setPlatformChangeObserver: async (handler: ObserverFn | null) => {
							record.observer = handler;
							if (handler) record.registrations += 1;
							return { supported: true, attached: Boolean(handler) };
						},
						getMessages: async () => [],
						listRegisteredLabyrinthDevices: async () => [],
						getCurrentLabyrinthDeviceId: async () => null,
						crossCheckWitness: async () => null
					};

					return {
						worker,
						rawWorker: {
							terminate() {
								record.terminated = true;
							}
						}
					};
				};
			};

			// Attach synthetic worker #1 and open it via getMessages('convo-eng').
			wasm.__setWorkerFactoryForTests(createSyntheticFactory() as never);
			await wasm.getMessages('convo-eng');
			const statusAfterFirst = wasm.getPlatformChangeObservationStatus();

			// Replace with synthetic worker #2 and open it via getMessages('convo-eng').
			wasm.__setWorkerFactoryForTests(createSyntheticFactory() as never);
			await wasm.getMessages('convo-eng');
			const statusAfterSecond = wasm.getPlatformChangeObservationStatus();

			(
				window as unknown as { __platformObserverRecords?: SyntheticWorkerRecord[] }
			).__platformObserverRecords = records;

			return {
				initialStatus,
				statusAfterFirst,
				statusAfterSecond,
				workerCount: records.length,
				firstTerminated: records[0]?.terminated ?? false,
				secondTerminated: records[1]?.terminated ?? false,
				totalRegistrations: records.reduce((sum, r) => sum + r.registrations, 0)
			};
		});

		expect(setupSummary.initialStatus).toBe('unsupported');
		expect(setupSummary.statusAfterFirst).toBe('attached');
		expect(setupSummary.statusAfterSecond).toBe('attached');
		expect(setupSummary.workerCount).toBe(2);
		expect(setupSummary.firstTerminated).toBe(true);
		expect(setupSummary.secondTerminated).toBe(false);
		expect(setupSummary.totalRegistrations).toBe(2);

		// Deliver a delayed PeerDeviceAdded callback from the terminated first worker alone.
		await page.evaluate(async () => {
			const records = (
				window as unknown as {
					__platformObserverRecords?: Array<{ observer: ((payload: unknown) => void) | null }>;
				}
			).__platformObserverRecords;
			records?.[0]?.observer?.({
				PeerDeviceAdded: {
					conversation_id: 'convo-eng',
					peer_did: 'did:plc:maya0002',
					device_id: 'stale-worker-device-001'
				}
			});
			await new Promise((resolve) => setTimeout(resolve, 50));
		});

		await expect(notices).toHaveCount(0);

		// Deliver PeerDeviceAdded from the current second worker; expect exactly one dismissible notice.
		await page.evaluate(async () => {
			const records = (
				window as unknown as {
					__platformObserverRecords?: Array<{ observer: ((payload: unknown) => void) | null }>;
				}
			).__platformObserverRecords;
			records?.[1]?.observer?.({
				PeerDeviceAdded: {
					conversation_id: 'convo-eng',
					peer_did: 'did:plc:maya0002',
					device_id: 'current-worker-device-002'
				}
			});
		});

		await expect(notices).toHaveCount(1);
		await expect(notices.first()).toBeVisible();
		await expect(notices.first()).toContainText(/Maya Lin/i);

		await notices.first().getByRole('button', { name: 'Dismiss notice' }).click();
		await expect(notices).toHaveCount(0);

		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});

	test('a platform message clears only its visible sender from the typing indicator', async ({
		page
	}) => {
		const { pageErrors, consoleErrors } = await bootOfflineInbox(page);
		await expect(page.locator('.chat-header .chat-title')).toHaveText('Core Engineering');
		await page.evaluate(async () => {
			const workerPath = '/src/lib/wasm.ts';
			const storePath = '/src/lib/stores/messages.ts';
			const wasm = (await import(/* @vite-ignore */ workerPath)) as {
				__setWorkerFactoryForTests: (factory: unknown) => void;
				getMessages: (id: string) => Promise<unknown>;
			};
			const { messages } = (await import(
				/* @vite-ignore */ storePath
			)) as typeof import('../../src/lib/stores/messages.ts');
			const conversationId = 'convo-eng';
			const visible = 'did:plc:maya0002';
			const silent = 'did:plc:marcus0003';
			let emit: ((event: unknown) => void) | undefined;
			const row = { conversationId, timestamp: new Date().toISOString(), status: 'delivered' };
			// The offline inbox doesn't run the initial server sync. Seed the platform
			// watermark with an existing message before delivering new activity.
			const baseline = {
				...row,
				id: 'typing-90000',
				sequenceNumber: 90000,
				senderDid: visible,
				messageType: 'text',
				content: 'Earlier message'
			};
			let fresh = false;
			const rows = [
				{
					...row,
					id: 'typing-90001',
					sequenceNumber: 90001,
					senderDid: silent,
					messageType: 'control',
					content: ''
				},
				{
					...row,
					id: 'typing-90002',
					sequenceNumber: 90002,
					senderDid: visible,
					messageType: 'text',
					content: 'Just finished typing'
				}
			];
			wasm.__setWorkerFactoryForTests(() => ({
				worker: {
					oauthRestoreSession: async () => ({
						did: 'did:plc:alice0001',
						handle: 'alice.bsky.social',
						pds: 'https://pds.example.test',
						grantedScopes: []
					}),
					openUnifiedClient: async ({ accountDid }: { accountDid: string }) => ({
						accountDid,
						accountDidHash: 'alice-demo-hash'
					}),
					setPlatformChangeObserver: async (handler: (event: unknown) => void) => {
						emit = handler;
						return { supported: true, attached: true };
					},
					getMessages: async () => (fresh ? [baseline, ...rows] : [baseline]),
					listRegisteredLabyrinthDevices: async () => [],
					getCurrentLabyrinthDeviceId: async () => null,
					crossCheckWitness: async () => null,
					listDirectRequests: async () => []
				},
				rawWorker: { terminate() {} }
			}));
			await wasm.getMessages(conversationId);
			if (!emit) throw new Error('Missing platform-change observer');
			for (const senderDid of [visible, silent]) {
				messages.applyTyping({ conversationId, senderDid: senderDid + '#device', isTyping: true });
			}
			const notify = emit;
			notify({ MessagesUpdated: { conversation_id: conversationId } });
			(window as unknown as { deliverTypingBatch: () => void }).deliverTypingBatch = () => {
				fresh = true;
				notify({ MessagesUpdated: { conversation_id: conversationId } });
			};
		});
		await expect(page.getByText('Earlier message', { exact: true })).toBeVisible();
		const label = page.locator('.typing-indicator .typing-text');
		await expect(label).toHaveText('Maya Lin and Marcus Vance are typing');
		await page.evaluate(() =>
			(window as unknown as { deliverTypingBatch: () => void }).deliverTypingBatch()
		);
		await expect(page.getByText('Just finished typing', { exact: true })).toBeVisible();
		await expect(label).toHaveText('Marcus Vance is typing', { timeout: 2500 });
		expect(pageErrors).toEqual([]);
		expect(consoleErrors).toEqual([]);
	});
});
