// Exact production callback fence, exercised through actual Comlink messages
// against the current wasm.ts worker test hook in Chromium.
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer as createViteServer } from 'vite';
import { chromium } from '@playwright/test';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const vite = await createViteServer({
	root: repoRoot,
	plugins: [
		{
			name: 'browser-session-callbacks-comlink-bridge',
			resolveId(id) {
				if (id === '/__test_comlink.js') return '\0test-comlink';
				return null;
			},
			load(id) {
				if (id === '\0test-comlink') return "export * from 'comlink';";
				return null;
			}
		}
	],
	server: { host: '127.0.0.1', port: 0, strictPort: false },
	logLevel: 'silent'
});
await vite.listen();

const address = vite.httpServer?.address();
assert(address && typeof address === 'object', 'Vite dev server must bind a loopback port');
const baseUrl = `http://127.0.0.1:${address.port}`;

const browser = await chromium.launch({ headless: true });
try {
	const page = await browser.newPage();
	await page.route('**/*', (route) => {
		const url = route.request().url();
		if (url.startsWith(baseUrl) || url.startsWith('data:') || url.startsWith('blob:')) {
			return route.continue();
		}
		return route.abort('blockedbyclient');
	});

	await page.goto(`${baseUrl}/?demo=inbox`, { waitUntil: 'domcontentloaded' });
	await page.waitForFunction(() => document.documentElement.dataset.catmosDemo === 'true', null, {
		timeout: 15_000
	});

	const result = await page.evaluate(async () => {
		const { expose, wrap } = await import('/__test_comlink.js');
		const wasm = await import('/src/lib/wasm.ts');

		const channels = [];
		let retainedStatus = null;
		let retainedPlatformObserver = null;

		const installComlinkWorker = (did) => {
			const channel = new MessageChannel();
			channels.push(channel);
			expose(
				{
					async oauthRestoreSession() {
						return {
							did,
							handle: `${did}.example.test`,
							pds: 'https://pds.example.test',
							grantedScopes: []
						};
					},
					async openUnifiedClient(params) {
						return {
							accountDid: params.accountDid,
							accountDidHash: `hash-${params.accountDid}`
						};
					},
					async setPlatformChangeObserver(callback) {
						retainedPlatformObserver = callback;
						return { supported: true, attached: Boolean(callback) };
					},
					async subscribe(_conversationId, _onMessage, _onEvent, onStatus) {
						retainedStatus = onStatus;
					},
					async unsubscribe() {}
				},
				channel.port1
			);

			const worker = wrap(channel.port2);
			wasm.__setWorkerFactoryForTests(() => ({
				worker,
				rawWorker: {
					terminate() {
						channel.port1.close();
						channel.port2.close();
					}
				}
			}));
			wasm.persistBrowserAuth(did, 'petrel-oauth');
			return { worker, channel };
		};

		const delivered = [];
		const platformDelivered = [];
		const unlistenPlatform = await wasm.listenForEvent('mls://platform-change', (payload) => {
			platformDelivered.push(payload);
		});

		// Session 1: alice
		installComlinkWorker('did:plc:alice0001');
		await wasm.subscribeConversation('convo-callback-fence', undefined, undefined, (value) =>
			delivered.push(value)
		);
		const aliceCallback1 = retainedStatus;
		const alicePlatformObserver1 = retainedPlatformObserver;
		await aliceCallback1('current');

		// Queue callback right before switching accounts to bob.
		const postedBeforeSwitch = aliceCallback1('prior-account plaintext').catch(() => {});
		installComlinkWorker('did:plc:bob0002');
		await postedBeforeSwitch;
		await aliceCallback1('late old-account event').catch(() => {});
		if (alicePlatformObserver1) {
			await alicePlatformObserver1({
				PeerDeviceAdded: {
					conversation_id: 'convo-eng',
					peer_did: 'did:plc:maya0002',
					device_id: 'stale-alice-1'
				}
			}).catch(() => {});
		}

		// Same-DID re-login: alice (new worker/session).
		installComlinkWorker('did:plc:alice0001');
		await aliceCallback1('same-DID prior-session status').catch(() => {});

		await wasm.subscribeConversation('convo-callback-fence', undefined, undefined, (value) =>
			delivered.push(value)
		);
		const aliceCallback2 = retainedStatus;
		const alicePlatformObserver2 = retainedPlatformObserver;
		await aliceCallback2({ type: 'connected' });
		await aliceCallback2({ type: 'fetchNeeded', reason: 'canonical' });
		if (alicePlatformObserver2) {
			await alicePlatformObserver2({
				PeerDeviceAdded: {
					conversation_id: 'convo-eng',
					peer_did: 'did:plc:maya0002',
					device_id: 'current-alice-2'
				}
			});
		}

		// Superseded Worker.
		installComlinkWorker('did:plc:alice0001');
		await aliceCallback2('superseded Worker').catch(() => {});
		if (alicePlatformObserver2) {
			await alicePlatformObserver2({
				PeerDeviceAdded: {
					conversation_id: 'convo-eng',
					peer_did: 'did:plc:maya0002',
					device_id: 'superseded-alice-2'
				}
			}).catch(() => {});
		}

		unlistenPlatform();
		wasm.__setWorkerFactoryForTests(null);
		for (const ch of channels) {
			ch.port1.close();
			ch.port2.close();
		}

		return { delivered, platformDelivered };
	});

	assert.deepEqual(result.delivered, [
		'current',
		{ type: 'connected' },
		{ type: 'fetchNeeded', reason: 'canonical' }
	]);
	assert.deepEqual(result.platformDelivered, [
		{
			PeerDeviceAdded: {
				conversation_id: 'convo-eng',
				peer_did: 'did:plc:maya0002',
				device_id: 'current-alice-2'
			}
		}
	]);
	console.log(
		'PASS: actual Comlink callback queued before account switch, same-DID re-login, and Worker replacement cannot deliver prior-session content/status or platform-change events.'
	);
} finally {
	await browser.close();
	await vite.close();
}
