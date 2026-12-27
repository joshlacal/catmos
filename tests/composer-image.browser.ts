// Offline SvelteKit integration check. With Playwright + Chromium installed,
// run node tests/composer-image.browser.ts (PWLIB may point to Playwright).
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { createServer } from 'vite';

interface DemoControls {
	auth: typeof import('#lib/stores/auth.ts').auth;
	user: import('#lib/tauri.ts').AuthState;
	conversations: typeof import('#lib/stores/conversations.ts').conversations;
	quarantine: typeof import('#lib/stores/quarantine.ts').quarantine;
	messages: typeof import('#lib/stores/messages.ts').messages;
	calls: unknown[][];
	revoked: string[];
	release?: () => void;
	fail?: () => void;
}

declare const testChat: DemoControls;
interface LocalRoute {
	request(): { url(): string };
	continue(): Promise<void>;
	abort(): Promise<void>;
}

const { chromium } = createRequire(import.meta.url)(process.env.PWLIB || 'playwright');
const server = await createServer({ server: { host: '127.0.0.1', port: 0, strictPort: false } });
let browser;
try {
	await server.listen();
	const origin = new URL(server.resolvedUrls!.local[0]).origin;
	browser = await chromium.launch({ executablePath: process.env.PWBIN });
	const page = await browser.newPage({ serviceWorkers: 'block', reducedMotion: 'reduce' });
	const errors: string[] = [];
	page.on('pageerror', (error: Error) => errors.push(error.message));
	await page.route('**/*', (route: LocalRoute) =>
		new URL(route.request().url()).origin === origin ? route.continue() : route.abort()
	);
	await page.goto(origin + '/?demo=inbox&theme=light', { waitUntil: 'domcontentloaded' });
	const caption = page.locator('#composer-input');
	const alt = page.locator('#composer-alt-input');
	const send = page.getByRole('button', { name: 'Send message', exact: true });
	await caption.waitFor();

	// Delay real image decoding, and fail the first actual dispatch at the
	// demo worker boundary. Exercise the real composer and message retry store.
	const [a, b, png] = await page.evaluate(async () => {
		const load = (name: string) => import('/src/lib/' + name + '.ts');
		const { auth } = await load('stores/auth') as typeof import('#lib/stores/auth.ts');
		const { conversations } = await load('stores/conversations') as typeof import('#lib/stores/conversations.ts');
		const { drafts } = await load('stores/drafts') as typeof import('#lib/stores/drafts.ts');
		const { quarantine } = await load('stores/quarantine') as typeof import('#lib/stores/quarantine.ts');
		const { createDemoWorkerFactory, createDemoDataset } = await load('dev/fixtures') as typeof import('#lib/dev/fixtures.ts');
		const { __setWorkerFactoryForTests } = await load('wasm') as typeof import('#lib/wasm.ts');
		const { messages } = await load('stores/messages') as typeof import('#lib/stores/messages.ts');
		let rooms!: import('#lib/stores/conversations.ts').ConversationsStore;
		conversations.subscribe((state) => (rooms = state))();
		const a = rooms.selectedId!;
		const b = rooms.items.find((c) => c.id !== a && !c.directRequest && !c.awaitingLeaf)!.id;
		drafts.setDraft(b, 'Room B draft');
		const demo = createDemoDataset();
		const fixture = createDemoWorkerFactory(demo)();
		const test: DemoControls = {
			auth, conversations, quarantine, messages, user: demo.user, calls: [], revoked: []
		};
		Object.assign(window, { testChat: test });
		const sendImage = fixture.worker.sendImage;
		const intercept = async (...args: Parameters<typeof sendImage>) => {
			test.calls.push([args[0], args[1], args[6]]);
			if (test.calls.length === 1) await new Promise((_, reject) => {
				test.fail = () => reject(new Error('Fixture interrupted'));
			});
			return sendImage(...args);
		};
		Object.assign(fixture.worker, { sendImage: intercept });
		__setWorkerFactoryForTests(() => fixture);
		window.createImageBitmap = new Proxy(window.createImageBitmap, {
			async apply(decode, receiver, args) {
				const image = await Reflect.apply(decode, receiver, args);
				if (args[0]?.name === 'draft.png') {
					await new Promise<void>((resolve) => (test.release = resolve));
				}
				return image;
			}
		});
		const revoke = URL.revokeObjectURL;
		URL.revokeObjectURL = (url) => { test.revoked.push(url); revoke(url); };
		const canvas = document.createElement('canvas');
		canvas.width = canvas.height = 40;
		const ctx = canvas.getContext('2d')!;
		ctx.fillStyle = '#32b6dc';
		ctx.fillRect(0, 0, 40, 40);
		return [a, b, canvas.toDataURL().split(',')[1]];
	});

	const select = (id: string) => page.evaluate((id: string) => testChat.conversations.select(id), id);
	const calls = () => page.evaluate(() => testChat.calls);
	const start = async (text = 'Room A caption') => {
		await page.evaluate(() => { testChat.release = undefined; });
		await caption.fill(text);
		await page.locator('.composer-form input[type=file]').setInputFiles({
			name: 'draft.png', mimeType: 'image/png', buffer: Buffer.from(png, 'base64')
		});
		await alt.fill('Blue square');
		await caption.press('Enter');
		await page.waitForFunction(() => testChat.release);
		assert.equal(await send.isDisabled(), true);
		return page.locator('.pending-thumb').getAttribute('src');
	};
	const cancel = async () => {
		const count = await page.evaluate(() => {
			testChat.release!();
			return testChat.revoked.length;
		});
		await page.waitForFunction((n: number) => testChat.revoked.length > n || testChat.calls.length, count);
		assert.deepEqual(await calls(), []);
	};
	const snap = async (name: string) => {
		if (process.env.QA) await page.screenshot({ path: process.env.QA + '/' + name + '.png' });
	};

	await start();
	await select(b);
	await page.getByRole('button', { name: 'Attach image' }).focus();
	await cancel();
	assert.equal(await caption.inputValue(), 'Room B draft');
	assert.equal(await page.evaluate(() => document.activeElement?.ariaLabel), 'Attach image');
	await snap('after-switch');
	await select(a);
	assert.equal(await caption.inputValue(), 'Room A caption');
	assert.equal(await alt.count(), 0);
	console.log('PASS switch keeps B draft and focus');

	await start();
	await select(b);
	await select(a);
	await cancel();
	assert.equal(await caption.inputValue(), 'Room A caption');
	console.log('PASS round trip never reactivates preparation');

	const reply = page.getByRole('button', { name: 'Reply to message' }).first();
	await reply.evaluate((button: HTMLButtonElement) => button.click());
	await start();
	await caption.fill('New caption');
	await cancel();
	assert.equal(await alt.inputValue(), 'Blue square');
	assert.equal(await caption.inputValue(), 'New caption');
	assert.equal(await send.isEnabled(), true);
	await page.setViewportSize({ width: 390, height: 640 });
	assert.equal(await page.getByRole('region', { name: 'Replying to message' }).count(), 1);
	await snap('after-edit');
	const remove = page.getByRole('button', { name: 'Remove image' });
	await remove.press('Enter');
	assert.equal(await caption.evaluate((el: Element) => el === document.activeElement), true);

	const removed = await start();
	await remove.press('Enter');
	await cancel();
	assert.equal(await alt.count(), 0);
	assert.ok(await page.evaluate((url: string) => testChat.revoked.includes(url), removed));
	console.log('PASS new caption retains attachment and reply, keyboard removal restores focus');
	await page.getByRole('button', { name: 'Cancel reply' }).click();

	await start();
	await alt.fill('Edited description');
	await cancel();
	assert.equal(await alt.inputValue(), 'Edited description');
	assert.equal(await caption.inputValue(), 'Room A caption');
	console.log('PASS description edit cancels preparation without removing the image');

	await start();
	await page.evaluate((convoId: string) => testChat.quarantine.applyEnteredEvent({
		convoId, reasonTag: 'peer_bad_commit', suspectedDids: []
	}), a);
	assert.equal(await caption.isDisabled(), true);
	assert.equal(await alt.count(), 0);
	await page.evaluate(() => testChat.quarantine.reset());
	await cancel();
	assert.equal(await caption.isEnabled(), true);
	console.log('PASS lock and unlock');

	await start('First user only');
	await page.evaluate(() => testChat.auth.setUser({ ...testChat.user, did: 'did:plc:other' }));
	assert.equal(await caption.inputValue(), '');
	assert.equal(await alt.count(), 0);
	await page.evaluate(() => testChat.auth.setUser(testChat.user));
	await cancel();
	assert.equal(await caption.inputValue(), 'First user only');
	console.log('PASS account switch and return');

	await start();
	await page.evaluate(() => testChat.release!());
	await page.waitForFunction(() => testChat.fail);
	await select(b);
	await page.evaluate(() => testChat.fail!());
	await page.waitForFunction((id: string) => {
		let found;
		testChat.messages.subscribe((s) => {
			found = s.byConversation.get(id)?.some((m) =>
				m.content === 'Room A caption' && m.status === 'failed'
			);
		})();
		return found;
	}, a);
	await select(a);
	const failed = page.getByRole('article').filter({ hasText: 'Room A caption' });
	const retry = failed.locator('.failed-action.retry');
	await retry.waitFor();
	assert.equal(await alt.count(), 0);
	assert.equal(await caption.inputValue(), '');
	await retry.scrollIntoViewIfNeeded();
	await failed.getByAltText('Blue square', { exact: true }).first().evaluate((img: HTMLImageElement) => img.decode());
	await snap('before-retry');
	await retry.press('Enter');
	await page.waitForFunction(() => testChat.calls.length === 2);
	const expected = [a, 'Room A caption', 'Blue square'];
	assert.deepEqual(await calls(), [expected, expected]);
	assert.deepEqual(errors, []);
	console.log('PASS explicit retry keeps original recipient, caption and alt');
} finally {
	await browser?.close();
	await server.close();
}
