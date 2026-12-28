import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, it } from 'node:test';

import {
	NOTIFICATION_CLICK_MESSAGE_TYPE,
	getNotificationPermission,
	notifyIncomingMessage,
	requestNotificationPermission,
	setNotificationRuntimeForTest,
	setNotificationSelectHandler,
	type TauriNotificationActionEvent,
	type TauriNotificationOptions,
	type TauriNotificationRuntime
} from '../src/lib/notifications.ts';
import {
	isMuted,
	setActiveDid,
	setNotificationPreviews,
	setNotificationsEnabled,
	toggleMute
} from '../src/lib/stores/preferences.ts';
import {
	handleNotificationClick,
	type NotificationClickWindowClient
} from '../src/service-worker/notification-click.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');

function createMockDocument(hidden: boolean) {
	return {
		hidden,
		documentElement: {
			setAttribute() {}
		},
		querySelector() {
			return null;
		}
	};
}

function createMockTauriRuntime(initial?: {
	granted?: boolean;
	requestResult?: NotificationPermission;
	focused?: boolean;
}) {
	let granted = initial?.granted ?? true;
	let requestResult: NotificationPermission = initial?.requestResult ?? 'granted';
	let focused = initial?.focused ?? false;
	let actionCallback: ((event: TauriNotificationActionEvent) => void) | null = null;
	let focusCalls = 0;
	let requestCalls = 0;
	let unregisterCalls = 0;
	const sent: TauriNotificationOptions[] = [];

	const runtime: TauriNotificationRuntime = {
		async isPermissionGranted() {
			return granted;
		},
		async requestPermission() {
			requestCalls += 1;
			if (requestResult === 'granted') {
				granted = true;
			}
			return requestResult;
		},
		sendNotification(options) {
			sent.push(options);
		},
		async onAction(cb) {
			actionCallback = cb;
			return {
				async unregister() {
					unregisterCalls += 1;
					if (actionCallback === cb) {
						actionCallback = null;
					}
				}
			};
		},
		async isWindowFocused() {
			return focused;
		},
		async focusWindow() {
			focusCalls += 1;
		}
	};

	return {
		runtime,
		sent,
		setGranted(value: boolean) {
			granted = value;
		},
		setRequestResult(value: NotificationPermission) {
			requestResult = value;
		},
		setFocused(value: boolean) {
			focused = value;
		},
		triggerAction(event: TauriNotificationActionEvent) {
			actionCallback?.(event);
		},
		get focusCalls() {
			return focusCalls;
		},
		get requestCalls() {
			return requestCalls;
		},
		get unregisterCalls() {
			return unregisterCalls;
		},
		get hasActionListener() {
			return actionCallback !== null;
		}
	};
}

describe('Notifications runtime adapter (Tauri desktop + Web/PWA)', () => {
	const originalWindow = globalThis.window;
	const originalDocument = globalThis.document;
	const originalNavigator = globalThis.navigator;
	const originalNotification = globalThis.Notification;

	beforeEach(() => {
		setActiveDid('did:plc:alice');
		setNotificationsEnabled(true);
		setNotificationPreviews(true);
		if (isMuted('convo-1')) {
			toggleMute('convo-1');
		}
		if (isMuted('convo-muted')) {
			toggleMute('convo-muted');
		}
	});

	afterEach(() => {
		setNotificationRuntimeForTest(null);
		Object.defineProperty(globalThis, 'window', {
			value: originalWindow,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'document', {
			value: originalDocument,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'navigator', {
			value: originalNavigator,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'Notification', {
			value: originalNotification,
			configurable: true,
			writable: true
		});
	});

	it('emits native Tauri alert when desktop window is unfocused without stealing focus', async () => {
		const mock = createMockTauriRuntime({ granted: true, focused: false });
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(false),
			configurable: true,
			writable: true
		});
		setNotificationRuntimeForTest({
			isTauri: () => true,
			tauri: mock.runtime
		});

		const selected: string[] = [];
		setNotificationSelectHandler((id) => selected.push(id));

		await notifyIncomingMessage('Bob', 'Hello from desktop', 'convo-1', {
			senderDid: 'did:plc:bob',
			currentUserDid: 'did:plc:alice'
		});

		assert.equal(mock.sent.length, 1);
		assert.deepEqual(mock.sent[0], {
			title: 'Bob',
			body: 'Hello from desktop',
			group: 'catmos-convo-1',
			autoCancel: true,
			extra: { convoId: 'convo-1' }
		});
		assert.equal(mock.focusCalls, 0, 'sending a notification must not steal window focus');
		assert.equal(mock.hasActionListener, true, 'onAction listener must be attached');

		// Clicking the native notification focuses the window and selects the conversation.
		mock.triggerAction({
			actionId: 'tap',
			notification: { extra: { convoId: 'convo-1' } }
		});
		assert.equal(mock.focusCalls, 1);
		assert.deepEqual(selected, ['convo-1']);

		setNotificationSelectHandler(null);
		assert.equal(mock.unregisterCalls, 1);
	});

	it('suppresses Tauri alert when desktop window is focused and visible', async () => {
		const mock = createMockTauriRuntime({ granted: true, focused: true });
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(false),
			configurable: true,
			writable: true
		});
		setNotificationRuntimeForTest({
			isTauri: () => true,
			tauri: mock.runtime
		});

		await notifyIncomingMessage('Bob', 'Should be suppressed', 'convo-1', {
			senderDid: 'did:plc:bob',
			currentUserDid: 'did:plc:alice'
		});

		assert.equal(mock.sent.length, 0);
	});

	it('enforces mute, self-sender, control payloads, disabled toggle, and hidden previews on Tauri', async () => {
		const mock = createMockTauriRuntime({ granted: true, focused: false });
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(false),
			configurable: true,
			writable: true
		});
		setNotificationRuntimeForTest({
			isTauri: () => true,
			tauri: mock.runtime
		});

		// 1. Self-sender (including device fragment) is suppressed
		await notifyIncomingMessage('Alice', 'My own message', 'convo-1', {
			senderDid: 'did:plc:alice#device-2',
			currentUserDid: 'did:plc:alice'
		});
		assert.equal(mock.sent.length, 0);

		// 2. Muted conversation is suppressed
		toggleMute('convo-muted');
		await notifyIncomingMessage('Bob', 'Muted chat message', 'convo-muted', {
			senderDid: 'did:plc:bob',
			currentUserDid: 'did:plc:alice'
		});
		assert.equal(mock.sent.length, 0);

		// 3. Silent control payloads (removed reaction, read receipt) are suppressed
		await notifyIncomingMessage(
			'Bob',
			JSON.stringify({ type: 'reaction', action: 'remove', emoji: '👍', messageId: 'm1' }),
			'convo-1',
			{ senderDid: 'did:plc:bob', currentUserDid: 'did:plc:alice' }
		);
		await notifyIncomingMessage(
			'Bob',
			JSON.stringify({ type: 'readReceipt', messageId: 'm1' }),
			'convo-1',
			{ senderDid: 'did:plc:bob', currentUserDid: 'did:plc:alice' }
		);
		assert.equal(mock.sent.length, 0);

		// 4. Disabled global toggle suppresses notifications
		setNotificationsEnabled(false);
		await notifyIncomingMessage('Bob', 'Global off', 'convo-1', {
			senderDid: 'did:plc:bob',
			currentUserDid: 'did:plc:alice'
		});
		assert.equal(mock.sent.length, 0);

		// 5. Hidden previews never expose decrypted message text
		setNotificationsEnabled(true);
		setNotificationPreviews(false);
		await notifyIncomingMessage('Bob', 'Top secret plaintext', 'convo-1', {
			senderDid: 'did:plc:bob',
			currentUserDid: 'did:plc:alice'
		});
		assert.equal(mock.sent.length, 1);
		assert.equal(mock.sent[0].body, 'New encrypted message');
		assert.ok(!mock.sent[0].body.includes('Top secret'));
	});

	it('queries and requests Tauri OS notification permission accurately', async () => {
		const mock = createMockTauriRuntime({ granted: false, requestResult: 'denied' });
		setNotificationRuntimeForTest({
			isTauri: () => true,
			tauri: mock.runtime
		});

		assert.equal(await getNotificationPermission(), 'default');
		assert.equal(await requestNotificationPermission(), 'denied');
		assert.equal(await getNotificationPermission(), 'denied');

		mock.setGranted(true);
		assert.equal(await getNotificationPermission(), 'granted');
	});

	it('routes web/PWA notifications through Service Worker registration and handles click messages', async () => {
		const swShown: Array<{ title: string; options?: NotificationOptions }> = [];
		const swListeners = new Set<(event: MessageEvent) => void>();

		class FakeNotification {
			static permission: NotificationPermission = 'granted';
			static async requestPermission(): Promise<NotificationPermission> {
				return 'granted';
			}
			constructor() {
				throw new Error('Should use Service Worker showNotification when active');
			}
		}

		Object.defineProperty(globalThis, 'window', {
			value: { Notification: FakeNotification, focus() {} },
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'Notification', {
			value: FakeNotification,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(true),
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'navigator', {
			value: {
				serviceWorker: {
					async getRegistration() {
						return {
							active: {},
							async showNotification(title: string, options?: NotificationOptions) {
								swShown.push({ title, options });
							}
						};
					},
					addEventListener(type: string, cb: (event: MessageEvent) => void) {
						if (type === 'message') swListeners.add(cb);
					},
					removeEventListener(type: string, cb: (event: MessageEvent) => void) {
						if (type === 'message') swListeners.delete(cb);
					}
				}
			},
			configurable: true,
			writable: true
		});

		setNotificationRuntimeForTest({ isTauri: () => false });

		const selected: string[] = [];
		setNotificationSelectHandler((id) => selected.push(id));

		await notifyIncomingMessage('Carol', 'Background PWA ping', 'convo-pwa', {
			senderDid: 'did:plc:carol',
			currentUserDid: 'did:plc:alice'
		});

		assert.equal(swShown.length, 1);
		assert.equal(swShown[0].title, 'Carol');
		assert.equal(swShown[0].options?.body, 'Background PWA ping');
		assert.equal(swShown[0].options?.tag, 'catmos-convo-pwa');
		assert.deepEqual(swShown[0].options?.data, { convoId: 'convo-pwa' });

		// Simulate the Service Worker posting a notificationclick message back to the page.
		for (const listener of swListeners) {
			listener({
				data: { type: NOTIFICATION_CLICK_MESSAGE_TYPE, convoId: 'convo-pwa' }
			} as MessageEvent);
		}
		assert.deepEqual(selected, ['convo-pwa']);

		setNotificationSelectHandler(null);
		assert.equal(swListeners.size, 0);
	});

	it('falls back to window.Notification on web when no Service Worker registration is active', async () => {
		const created: Array<{
			title: string;
			options?: NotificationOptions;
			closed: boolean;
			instance: FakeNotification;
		}> = [];
		let windowFocused = false;

		class FakeNotification {
			static permission: NotificationPermission = 'granted';
			static async requestPermission(): Promise<NotificationPermission> {
				return 'granted';
			}
			onclick: (() => void) | null = null;
			closed = false;
			constructor(title: string, options?: NotificationOptions) {
				created.push({ title, options, closed: false, instance: this });
			}
			close() {
				this.closed = true;
			}
		}

		Object.defineProperty(globalThis, 'window', {
			value: {
				Notification: FakeNotification,
				focus() {
					windowFocused = true;
				}
			},
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'Notification', {
			value: FakeNotification,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(true),
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'navigator', {
			value: {},
			configurable: true,
			writable: true
		});

		setNotificationRuntimeForTest({ isTauri: () => false });

		const selected: string[] = [];
		await notifyIncomingMessage('Dave', 'Fallback alert', 'convo-fallback', {
			senderDid: 'did:plc:dave',
			currentUserDid: 'did:plc:alice',
			onSelectConversation: (id) => selected.push(id)
		});

		assert.equal(created.length, 1);
		assert.equal(created[0].title, 'Dave');
		assert.equal(created[0].options?.body, 'Fallback alert');

		created[0].instance.onclick?.();
		assert.equal(windowFocused, true);
		assert.equal(created[0].instance.closed, true);
		assert.deepEqual(selected, ['convo-fallback']);
	});
});

describe('Service worker notificationclick handler', () => {
	it('closes notification, focuses an existing same-origin client, and posts target convoId', async () => {
		let closed = false;
		const posted: unknown[] = [];
		let focusCount = 0;

		const existingClient: NotificationClickWindowClient = {
			url: 'https://chat.catbird.blue/',
			focused: false,
			visibilityState: 'hidden',
			async focus() {
				focusCount += 1;
				return existingClient;
			},
			postMessage(msg) {
				posted.push(msg);
			}
		};

		await handleNotificationClick(
			{
				notification: {
					data: { convoId: 'convo-42' },
					close() {
						closed = true;
					}
				}
			},
			{
				async matchAll() {
					return [
						{
							url: 'https://other.example/',
							focused: true,
							async focus() {},
							postMessage() {
								throw new Error('must not message cross-origin client');
							}
						},
						existingClient
					];
				}
			},
			'https://chat.catbird.blue',
			'https://chat.catbird.blue/'
		);

		assert.equal(closed, true);
		assert.equal(focusCount, 1);
		assert.deepEqual(posted, [{ type: NOTIFICATION_CLICK_MESSAGE_TYPE, convoId: 'convo-42' }]);
	});

	it('opens app window when no client window is open', async () => {
		let openedUrl: string | null = null;
		const posted: unknown[] = [];

		await handleNotificationClick(
			{
				notification: {
					data: { convoId: 'convo-99' },
					close() {}
				}
			},
			{
				async matchAll() {
					return [];
				},
				async openWindow(url) {
					openedUrl = String(url);
					return {
						url: openedUrl,
						async focus() {},
						postMessage(msg) {
							posted.push(msg);
						}
					};
				}
			},
			'https://chat.catbird.blue',
			'https://chat.catbird.blue/'
		);

		assert.equal(openedUrl, 'https://chat.catbird.blue/?convo=convo-99');
		assert.deepEqual(posted, [{ type: NOTIFICATION_CLICK_MESSAGE_TYPE, convoId: 'convo-99' }]);
	});
});

describe('Tauri plugin wiring and SettingsDialog notification controls', () => {
	it('wires tauri-plugin-notification in Cargo.toml, lib.rs, capabilities, and package.json', () => {
		const cargoToml = fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/Cargo.toml'), 'utf8');
		assert.match(cargoToml, /tauri-plugin-notification\s*=\s*"2\./);

		const libRs = fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/src/lib.rs'), 'utf8');
		assert.match(libRs, /\.plugin\(tauri_plugin_notification::init\(\)\)/);

		const caps = JSON.parse(
			fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/capabilities/default.json'), 'utf8')
		) as { permissions: string[] };
		assert.ok(caps.permissions.includes('notification:default'));
		assert.ok(caps.permissions.includes('core:window:allow-set-focus'));
		assert.ok(caps.permissions.includes('core:window:allow-show'));
		assert.ok(caps.permissions.includes('core:window:allow-unminimize'));

		const pkg = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8')) as {
			dependencies: Record<string, string>;
		};
		assert.match(pkg.dependencies['@tauri-apps/plugin-notification'] ?? '', /^2\./);

		const sw = fs.readFileSync(path.join(REPO_ROOT, 'src/service-worker/index.ts'), 'utf8');
		assert.match(sw, /addEventListener\('notificationclick'/);
	});

	it('SettingsDialog queries real permission, allows desktop permission requests, disables switches when unavailable, and clarifies PWA scope', () => {
		const settings = fs.readFileSync(
			path.join(REPO_ROOT, 'src/lib/components/SettingsDialog.svelte'),
			'utf8'
		);
		assert.match(settings, /getNotificationPermission/);
		assert.doesNotMatch(
			settings,
			/Desktop notifications are managed by your operating system settings\./
		);
		assert.match(settings, /Enable desktop notifications/);
		assert.match(settings.replace(/\s+/g, ' '), /while Catbird Chat stays open in the background/);
		assert.match(settings, /disabled=\{notificationsUnavailable\}/);
		assert.match(
			settings,
			/disabled=\{notificationsUnavailable \|\| !\$preferences\.notificationsEnabled\}/
		);
	});
});
