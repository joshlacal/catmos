import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, beforeEach, describe, it } from 'node:test';

import { get } from 'svelte/store';

import {
	DEFAULT_WINDOW_TITLE,
	NOTIFICATION_CLICK_MESSAGE_TYPE,
	clearAppBadge,
	createWindowFocusTracker,
	formatWindowTitle,
	getNotificationPermission,
	notifyIncomingMessage,
	requestNotificationPermission,
	setNotificationRuntimeForTest,
	setNotificationSelectHandler,
	updateAppBadge,
	type TauriNotificationActionEvent,
	type TauriNotificationOptions,
	type TauriNotificationRuntime,
	type TauriWindowFocusSource
} from '../src/lib/notifications.ts';
import { auth, createAuthStore } from '../src/lib/stores/auth.ts';
import {
	computeUnmutedUnreadCount,
	conversations,
	totalUnreadCount
} from '../src/lib/stores/conversations.ts';
import {
	isMuted,
	setActiveDid,
	setNotificationPreviews,
	setNotificationsEnabled,
	toggleMute
} from '../src/lib/stores/preferences.ts';
import { securityAlerts } from '../src/lib/stores/security-alerts.ts';
import {
	handleNotificationClick,
	type NotificationClickWindowClient
} from '../src/service-worker/notification-click.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');

type MockNotificationOptions = NotificationOptions & { renotify?: boolean };

function createMockDocument(hidden: boolean, focused = !hidden) {
	return {
		hidden,
		title: DEFAULT_WINDOW_TITLE,
		hasFocus() {
			return focused;
		},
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
		conversations.reset();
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
		const swShown: Array<{ title: string; options?: MockNotificationOptions }> = [];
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
							async showNotification(title: string, options?: MockNotificationOptions) {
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
		await notifyIncomingMessage('Carol', 'Follow-up PWA ping', 'convo-pwa', {
			senderDid: 'did:plc:carol',
			currentUserDid: 'did:plc:alice'
		});

		assert.equal(swShown.length, 2);
		assert.equal(swShown[0].title, 'Carol');
		assert.equal(swShown[0].options?.body, 'Background PWA ping');
		assert.equal(swShown[0].options?.tag, 'catmos-convo-pwa');
		assert.equal(swShown[0].options?.renotify, true);
		assert.deepEqual(swShown[0].options?.data, { convoId: 'convo-pwa' });
		assert.equal(swShown[1].options?.tag, 'catmos-convo-pwa');
		assert.equal(swShown[1].options?.renotify, true);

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
			options?: MockNotificationOptions;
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
			constructor(title: string, options?: MockNotificationOptions) {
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
		await notifyIncomingMessage('Dave', 'Second fallback alert', 'convo-fallback', {
			senderDid: 'did:plc:dave',
			currentUserDid: 'did:plc:alice',
			onSelectConversation: (id) => selected.push(id)
		});

		assert.equal(created.length, 2);
		assert.equal(created[0].title, 'Dave');
		assert.equal(created[0].options?.body, 'Fallback alert');
		assert.equal(created[0].options?.tag, 'catmos-convo-fallback');
		assert.equal(created[0].options?.renotify, true);
		assert.equal(created[1].options?.tag, 'catmos-convo-fallback');
		assert.equal(created[1].options?.renotify, true);

		created[0].instance.onclick?.();
		assert.equal(windowFocused, true);
		assert.equal(created[0].instance.closed, true);
		assert.deepEqual(selected, ['convo-fallback']);
	});

	it('emits browser alert when window is visible but unfocused and suppresses when visible and focused', async () => {
		const created: Array<{ title: string; options?: MockNotificationOptions }> = [];

		class FakeNotification {
			static permission: NotificationPermission = 'granted';
			static async requestPermission(): Promise<NotificationPermission> {
				return 'granted';
			}
			constructor(title: string, options?: MockNotificationOptions) {
				created.push({ title, options });
			}
			close() {}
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
		Object.defineProperty(globalThis, 'navigator', {
			value: {},
			configurable: true,
			writable: true
		});

		setNotificationRuntimeForTest({ isTauri: () => false });

		// Visible + unfocused browser window MUST emit a notification.
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(false, false),
			configurable: true,
			writable: true
		});
		await notifyIncomingMessage('Erin', 'Side-by-side window ping', 'convo-1', {
			senderDid: 'did:plc:erin',
			currentUserDid: 'did:plc:alice'
		});
		assert.equal(created.length, 1);
		assert.equal(created[0].title, 'Erin');
		assert.equal(created[0].options?.renotify, true);

		// Visible + focused browser window MUST suppress notifications.
		Object.defineProperty(globalThis, 'document', {
			value: createMockDocument(false, true),
			configurable: true,
			writable: true
		});
		await notifyIncomingMessage('Erin', 'Focused window message', 'convo-1', {
			senderDid: 'did:plc:erin',
			currentUserDid: 'did:plc:alice'
		});
		assert.equal(created.length, 1);
	});
});

describe('Unread window title, unmuted totals, app badges, and logout reset', () => {
	const originalDocument = globalThis.document;
	const originalNavigator = globalThis.navigator;

	beforeEach(() => {
		setActiveDid('did:plc:alice');
		conversations.reset();
		if (isMuted('convo-1')) toggleMute('convo-1');
		if (isMuted('convo-2')) toggleMute('convo-2');
		if (isMuted('convo-muted')) toggleMute('convo-muted');
	});

	afterEach(() => {
		setNotificationRuntimeForTest(null);
		conversations.reset();
		securityAlerts.reset();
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
	});

	it('formats window titles with unread prefix only when unread count is positive', () => {
		assert.equal(formatWindowTitle(0), 'Catbird Chat');
		assert.equal(formatWindowTitle(0, 'Bob'), 'Bob · Catbird Chat');
		assert.equal(formatWindowTitle(3), '(3) Catbird Chat');
		assert.equal(formatWindowTitle(4, 'Bob'), '(4) Bob · Catbird Chat');
		assert.equal(formatWindowTitle(-2, 'Bob'), 'Bob · Catbird Chat');
		assert.equal(formatWindowTitle(Number.NaN, 'Bob'), 'Bob · Catbird Chat');
		assert.equal(formatWindowTitle(2.9, '  Alice  '), '(2) Alice · Catbird Chat');
	});

	it('computes total unread count across unmuted rooms and ignores muted, own, and silent activity', () => {
		conversations.setItems(
			[
				{
					id: 'convo-1',
					displayName: 'Bob',
					members: ['did:plc:alice', 'did:plc:bob'],
					lastMessage: 'Hi',
					lastMessageAt: '2026-12-28T10:00:00Z',
					unreadCount: 0,
					isGroup: false
				},
				{
					id: 'convo-muted',
					displayName: 'Noisy Group',
					members: ['did:plc:alice', 'did:plc:carol'],
					lastMessage: 'Yo',
					lastMessageAt: '2026-12-28T09:00:00Z',
					unreadCount: 5,
					isGroup: true
				}
			],
			'convo-1'
		);

		toggleMute('convo-muted');
		assert.equal(get(totalUnreadCount), 0);

		// Selected room while window is unfocused (isSelected: false) increments unread count.
		conversations.applyMessageActivity('convo-1', {
			text: 'Hello while unfocused',
			timestamp: '2026-12-28T10:01:00Z',
			isOwn: false,
			isSelected: false
		});
		assert.equal(get(totalUnreadCount), 1);

		// Silent control payload (removed reaction / read receipt) must not increment unread count.
		conversations.applyMessageActivity('convo-1', {
			text: JSON.stringify({ type: 'readReceipt', messageId: 'm1' }),
			timestamp: '2026-12-28T10:02:00Z',
			isOwn: false,
			isSelected: false
		});
		conversations.applyMessageActivity('convo-1', {
			text: '',
			timestamp: '2026-12-28T10:03:00Z',
			isOwn: false,
			isSelected: false,
			isSilent: true
		});
		assert.equal(get(totalUnreadCount), 1);

		// Unmuting a room immediately includes its unread count in the derived total.
		toggleMute('convo-muted');
		assert.equal(get(totalUnreadCount), 6);

		// Marking read drops the count immediately.
		conversations.markConversationRead('convo-1');
		assert.equal(get(totalUnreadCount), 5);

		// Pure helper handles negative/undefined values safely.
		assert.equal(
			computeUnmutedUnreadCount(
				[
					{ id: 'a', unreadCount: 2 },
					{ id: 'b', unreadCount: 4 },
					{ id: 'c', unreadCount: -1 }
				],
				['b']
			),
			2
		);
	});

	it('updates and clears browser/PWA badges via navigator.setAppBadge and clearAppBadge', async () => {
		const calls: Array<{ op: 'set' | 'clear'; value?: number }> = [];
		Object.defineProperty(globalThis, 'navigator', {
			value: {
				async setAppBadge(count?: number) {
					calls.push({ op: 'set', value: count });
				},
				async clearAppBadge() {
					calls.push({ op: 'clear' });
				}
			},
			configurable: true,
			writable: true
		});
		setNotificationRuntimeForTest({ isTauri: () => false });

		await updateAppBadge(4);
		await clearAppBadge();
		assert.deepEqual(calls, [{ op: 'set', value: 4 }, { op: 'clear' }]);

		// Unsupported browser or rejecting Badging API must fail silently.
		Object.defineProperty(globalThis, 'navigator', {
			value: {
				async setAppBadge() {
					throw new Error('NotAllowedError');
				},
				async clearAppBadge() {
					throw new Error('NotAllowedError');
				}
			},
			configurable: true,
			writable: true
		});
		await assert.doesNotReject(() => updateAppBadge(2));
		await assert.doesNotReject(() => clearAppBadge());

		Object.defineProperty(globalThis, 'navigator', {
			value: {},
			configurable: true,
			writable: true
		});
		await assert.doesNotReject(() => updateAppBadge(2));
		await assert.doesNotReject(() => clearAppBadge());
	});

	it('is a no-op for updateAppBadge and clearAppBadge on Tauri desktop (native badge capability separated)', async () => {
		const mock = createMockTauriRuntime({ granted: true, focused: false });
		let navBadgeCalls = 0;
		Object.defineProperty(globalThis, 'navigator', {
			value: {
				async setAppBadge() {
					navBadgeCalls += 1;
				},
				async clearAppBadge() {
					navBadgeCalls += 1;
				}
			},
			configurable: true,
			writable: true
		});
		setNotificationRuntimeForTest({
			isTauri: () => true,
			tauri: mock.runtime
		});

		await assert.doesNotReject(() => updateAppBadge(7));
		await assert.doesNotReject(() => clearAppBadge());
		assert.equal(navBadgeCalls, 0);
		assert.equal('setBadgeCount' in mock.runtime, false);
	});

	it('tracks desktop focus changes via Tauri onFocusChanged/isFocused, accumulates unreads while unfocused, and marks read on focus return', async () => {
		const originalWindow = globalThis.window;
		let focusListener: ((event: { payload: boolean }) => void) | null = null;
		let unlistenCalls = 0;
		const initialFocused = false;
		let focusGainedCalls = 0;

		const mockWindow: TauriWindowFocusSource = {
			async isFocused() {
				return initialFocused;
			},
			async onFocusChanged(cb) {
				focusListener = cb;
				return () => {
					unlistenCalls += 1;
					if (focusListener === cb) {
						focusListener = null;
					}
				};
			}
		};

		const mockDoc = createMockDocument(false, true);
		Object.defineProperty(globalThis, 'document', {
			value: mockDoc,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'window', {
			value: {
				addEventListener() {},
				removeEventListener() {}
			},
			configurable: true,
			writable: true
		});

		try {
			conversations.setItems(
				[
					{
						id: 'convo-1',
						displayName: 'Bob',
						members: ['did:plc:alice', 'did:plc:bob'],
						lastMessage: 'Hi',
						lastMessageAt: '2026-12-30T10:00:00Z',
						unreadCount: 0,
						isGroup: false
					}
				],
				'convo-1'
			);

			const tracker = createWindowFocusTracker({
				isTauri: true,
				getTauriWindow: async () => mockWindow,
				onFocusGained: () => {
					focusGainedCalls += 1;
					const selectedId = get(conversations).selectedId;
					if (selectedId) {
						conversations.markConversationRead(selectedId);
					}
				}
			});

			// Wait for async Tauri window listener + initial isFocused() check.
			await new Promise((resolve) => setTimeout(resolve, 0));
			assert.equal(tracker.isActiveForRead(), false);
			assert.equal(focusGainedCalls, 0);

			// Incoming message in the selected room while desktop window is unfocused increments unread.
			conversations.applyMessageActivity('convo-1', {
				text: 'Ping while desktop unfocused',
				timestamp: '2026-12-30T10:01:00Z',
				isOwn: false,
				isSelected: get(conversations).selectedId === 'convo-1' && tracker.isActiveForRead()
			});
			assert.equal(get(totalUnreadCount), 1);

			// Focusing the desktop window triggers onFocusGained and clears unread count.
			const emitFocus = focusListener as ((event: { payload: boolean }) => void) | null;
			assert.ok(emitFocus);
			emitFocus({ payload: true });
			assert.equal(tracker.isActiveForRead(), true);
			assert.equal(focusGainedCalls, 1);
			assert.equal(get(totalUnreadCount), 0);

			// Incoming message while desktop window is focused stays read (0 unread).
			conversations.applyMessageActivity('convo-1', {
				text: 'Ping while desktop focused',
				timestamp: '2026-12-30T10:02:00Z',
				isOwn: false,
				isSelected: get(conversations).selectedId === 'convo-1' && tracker.isActiveForRead()
			});
			assert.equal(get(totalUnreadCount), 0);

			// Blurring the desktop window resumes unread counting for the selected room.
			emitFocus({ payload: false });
			assert.equal(tracker.isActiveForRead(), false);
			conversations.applyMessageActivity('convo-1', {
				text: 'Ping after desktop blur',
				timestamp: '2026-12-30T10:03:00Z',
				isOwn: false,
				isSelected: get(conversations).selectedId === 'convo-1' && tracker.isActiveForRead()
			});
			assert.equal(get(totalUnreadCount), 1);

			tracker.destroy();
			assert.equal(unlistenCalls, 1);

			// Destroying mid-initialization must still clean up the Tauri listener once resolved.
			let resolveOnFocus!: (unlisten: () => void) => void;
			let lateUnlistenCalls = 0;
			const lateTracker = createWindowFocusTracker({
				isTauri: true,
				getTauriWindow: async () => ({
					async isFocused() {
						return true;
					},
					onFocusChanged() {
						return new Promise<() => void>((resolve) => {
							resolveOnFocus = resolve;
						});
					}
				})
			});
			await new Promise((resolve) => setTimeout(resolve, 0));
			lateTracker.destroy();
			resolveOnFocus(() => {
				lateUnlistenCalls += 1;
			});
			await new Promise((resolve) => setTimeout(resolve, 0));
			assert.equal(lateUnlistenCalls, 1);
		} finally {
			Object.defineProperty(globalThis, 'window', {
				value: originalWindow,
				configurable: true,
				writable: true
			});
		}
	});

	it('tracks browser focus/blur and visibilitychange transitions for background notifications and read state', () => {
		const originalWindow = globalThis.window;
		const winListeners = new Map<string, Set<() => void>>();
		const docListeners = new Map<string, Set<() => void>>();
		let hidden = false;
		let focused = true;
		let focusGainedCalls = 0;

		Object.defineProperty(globalThis, 'window', {
			value: {
				addEventListener(type: string, fn: () => void) {
					const set = winListeners.get(type) ?? new Set();
					set.add(fn);
					winListeners.set(type, set);
				},
				removeEventListener(type: string, fn: () => void) {
					winListeners.get(type)?.delete(fn);
				}
			},
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'document', {
			value: {
				get hidden() {
					return hidden;
				},
				hasFocus() {
					return focused;
				},
				addEventListener(type: string, fn: () => void) {
					const set = docListeners.get(type) ?? new Set();
					set.add(fn);
					docListeners.set(type, set);
				},
				removeEventListener(type: string, fn: () => void) {
					docListeners.get(type)?.delete(fn);
				}
			},
			configurable: true,
			writable: true
		});

		try {
			const tracker = createWindowFocusTracker({
				isTauri: false,
				onFocusGained: () => {
					focusGainedCalls += 1;
				}
			});

			assert.equal(tracker.isActiveForRead(), true);

			// Browser tab loses focus while still visible.
			focused = false;
			for (const fn of winListeners.get('blur') ?? []) fn();
			assert.equal(tracker.isActiveForRead(), false);

			// Browser tab goes to background (hidden).
			hidden = true;
			for (const fn of docListeners.get('visibilitychange') ?? []) fn();
			assert.equal(tracker.isActiveForRead(), false);

			// Tab becomes visible again, still unfocused -> must stay inactive.
			hidden = false;
			for (const fn of docListeners.get('visibilitychange') ?? []) fn();
			assert.equal(tracker.isActiveForRead(), false);
			assert.equal(focusGainedCalls, 0);

			// Tab regains focus -> active and triggers onFocusGained.
			focused = true;
			for (const fn of winListeners.get('focus') ?? []) fn();
			assert.equal(tracker.isActiveForRead(), true);
			assert.equal(focusGainedCalls, 1);

			tracker.destroy();
			assert.equal(winListeners.get('focus')?.size ?? 0, 0);
			assert.equal(winListeners.get('blur')?.size ?? 0, 0);
			assert.equal(docListeners.get('visibilitychange')?.size ?? 0, 0);
		} finally {
			Object.defineProperty(globalThis, 'window', {
				value: originalWindow,
				configurable: true,
				writable: true
			});
		}
	});

	it('clears app badge, window title, unreads, and security alerts on logout and cross-account switches while preserving same-account reauth', async () => {
		const ALICE_DID = 'did:plc:alice';
		const BOB_DID = 'did:plc:bob';
		const mockDoc = createMockDocument(false, true);
		mockDoc.title = '(3) Bob · Catbird Chat';
		Object.defineProperty(globalThis, 'document', {
			value: mockDoc,
			configurable: true,
			writable: true
		});

		let cleared = 0;
		Object.defineProperty(globalThis, 'navigator', {
			value: {
				async clearAppBadge() {
					cleared += 1;
				}
			},
			configurable: true,
			writable: true
		});
		setNotificationRuntimeForTest({ isTauri: () => false });

		const store = createAuthStore({
			isTauri: false,
			logout: async () => {},
			unsubscribeAllEvents: async () => {}
		});

		// Sign in as Alice and populate unread state, muted preference, and PR #149 security alert snapshot.
		store.setUser({ did: ALICE_DID, handle: 'alice.bsky.social' });
		conversations.setItems(
			[
				{
					id: 'convo-1',
					displayName: 'Bob',
					members: [ALICE_DID, BOB_DID],
					lastMessage: 'Unread for Alice',
					lastMessageAt: '2026-12-30T10:00:00Z',
					unreadCount: 3,
					isGroup: false
				}
			],
			'convo-1'
		);
		await securityAlerts.refreshDevicesAndWitness(ALICE_DID, {
			currentDeviceId: 'dev-alice',
			devices: [
				{ device_id: 'dev-alice', device_name: 'Mac', status: 'active' },
				{ device_id: 'dev-ghost', device_name: 'Ghost', status: 'pds_only' }
			],
			witnessReport: null
		});
		assert.equal(get(totalUnreadCount), 3);
		assert.equal(get(securityAlerts).accountDid, ALICE_DID);
		assert.equal(get(securityAlerts).alertDevices.length, 1);

		// Same-account reauth (with fragment) must NOT wipe unreads, title, badge, or security alerts.
		store.setUser({ did: `${ALICE_DID}#device-1`, handle: 'alice.bsky.social' });
		assert.equal(get(totalUnreadCount), 3);
		assert.equal(mockDoc.title, '(3) Bob · Catbird Chat');
		assert.equal(cleared, 0);
		assert.equal(get(securityAlerts).accountDid, ALICE_DID);

		// Direct switch to Bob must clear Alice's unreads, security alerts, badge, and window title.
		store.setUser({ did: BOB_DID, handle: 'bob.bsky.social' });
		assert.equal(get(totalUnreadCount), 0);
		assert.equal(mockDoc.title, DEFAULT_WINDOW_TITLE);
		assert.equal(cleared, 1);
		assert.equal(get(securityAlerts).accountDid, null);
		assert.deepEqual(get(securityAlerts).alertDevices, []);

		// Bob's mute state is isolated from Alice's preferences.
		conversations.setItems(
			[
				{
					id: 'convo-shared-id',
					displayName: 'Room',
					members: [BOB_DID, 'did:plc:carol'],
					lastMessage: 'Hi Bob',
					lastMessageAt: '2026-12-30T10:05:00Z',
					unreadCount: 2,
					isGroup: false
				}
			],
			null
		);
		assert.equal(get(totalUnreadCount), 2);
		mockDoc.title = '(2) Catbird Chat';

		// Logout clears Bob's state as well.
		await store.logout();
		assert.equal(get(totalUnreadCount), 0);
		assert.equal(mockDoc.title, DEFAULT_WINDOW_TITLE);
		assert.equal(cleared, 2);

		// Also verify default singleton auth.logout() clears badge and title.
		mockDoc.title = '(1) Catbird Chat';
		await auth.logout().catch(() => {});
		assert.equal(mockDoc.title, DEFAULT_WINDOW_TITLE);
		assert.equal(cleared, 3);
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
		assert.ok(
			!caps.permissions.includes('core:window:allow-set-badge-count'),
			'core:window:allow-set-badge-count is separated for independent review'
		);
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
