/**
 * Runtime notification adapter for Catbird Chat.
 * - Tauri desktop: routes alerts through `@tauri-apps/plugin-notification` and checks
 *   window focus via `@tauri-apps/api/window` so unfocused desktop windows still emit alerts.
 * - Browser / PWA: routes alerts through the active Service Worker registration when
 *   available (falling back to `new Notification(...)`) and handles click messages posted
 *   back by the Service Worker.
 */
import { isSameAccountDid } from '#lib/did.ts';
import { controlPayloadPreview } from '#lib/chat-payload.ts';
import { extractMessagePreview, extractProjectedMessageText } from '#lib/stores/conversations.ts';
import { getNotificationPrefs, isMuted } from '#lib/stores/preferences.ts';

export const NOTIFICATION_CLICK_MESSAGE_TYPE = 'catmos:notification-click';
export const DEFAULT_WINDOW_TITLE = 'Catbird Chat';

export type NotificationPermissionState = NotificationPermission | 'unsupported';

type BrowserNotificationOptions = NotificationOptions & {
	renotify?: boolean;
};

type BadgingNavigator = Navigator & {
	setAppBadge?: (contents?: number) => Promise<void>;
	clearAppBadge?: () => Promise<void>;
};

export interface TauriNotificationActionEvent {
	actionId?: string;
	notification?: {
		extra?: Record<string, unknown>;
	} | null;
}

export interface TauriNotificationOptions {
	title: string;
	body: string;
	group?: string;
	autoCancel?: boolean;
	extra?: Record<string, unknown>;
}

export interface TauriNotificationRuntime {
	isPermissionGranted(): Promise<boolean>;
	requestPermission(): Promise<NotificationPermission>;
	sendNotification(options: TauriNotificationOptions): void | Promise<void>;
	onAction(
		cb: (event: TauriNotificationActionEvent) => void
	): Promise<{ unregister(): Promise<void> }>;
	isWindowFocused(): Promise<boolean>;
	focusWindow(): Promise<void>;
}

export interface TauriWindowFocusSource {
	isFocused(): Promise<boolean>;
	onFocusChanged(cb: (event: { payload: boolean }) => void): Promise<() => void>;
}

export interface WindowFocusTrackerOptions {
	isTauri: boolean;
	onFocusGained?: () => void;
	getTauriWindow?: () => Promise<TauriWindowFocusSource>;
}

export interface WindowFocusTracker {
	isActiveForRead(): boolean;
	destroy(): void;
}

interface NotificationRuntimeOverrides {
	isTauri?: () => boolean;
	tauri?: TauriNotificationRuntime;
}

let runtimeOverrides: NotificationRuntimeOverrides | null = null;
let permissionRequested = false;
let tauriDenied = false;
let selectConversationHandler: ((convoId: string) => void) | null = null;
let tauriActionUnlisten: (() => Promise<void>) | null = null;
let tauriActionAttaching: Promise<void> | null = null;
let tauriListenerGeneration = 0;
let swMessageListenerAttached = false;

function isTauriRuntime(): boolean {
	if (runtimeOverrides?.isTauri) {
		return runtimeOverrides.isTauri();
	}
	return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

async function getTauriRuntime(): Promise<TauriNotificationRuntime> {
	if (runtimeOverrides?.tauri) {
		return runtimeOverrides.tauri;
	}
	const [notifPlugin, windowApi] = await Promise.all([
		import('@tauri-apps/plugin-notification'),
		import('@tauri-apps/api/window')
	]);
	return {
		isPermissionGranted: () => notifPlugin.isPermissionGranted(),
		requestPermission: () => notifPlugin.requestPermission(),
		sendNotification: (options) => notifPlugin.sendNotification(options),
		onAction: (cb) => notifPlugin.onAction(cb),
		isWindowFocused: () => windowApi.getCurrentWindow().isFocused(),
		focusWindow: async () => {
			const win = windowApi.getCurrentWindow();
			await win.unminimize().catch(() => {});
			await win.show().catch(() => {});
			await win.setFocus().catch(() => {});
		}
	};
}

/**
 * Track window visibility and focus across browser/PWA and Tauri desktop runtimes.
 * Calls `onFocusGained` when the window transitions to an active, focused state.
 */
export function createWindowFocusTracker(options: WindowFocusTrackerOptions): WindowFocusTracker {
	const { isTauri, onFocusGained, getTauriWindow } = options;
	let active = true;
	let windowFocused =
		typeof document !== 'undefined'
			? !document.hidden && (typeof document.hasFocus === 'function' ? document.hasFocus() : true)
			: true;
	let unlistenTauriFocus: (() => void) | null = null;
	let receivedTauriFocusEvent = false;

	function isActiveForRead(): boolean {
		if (typeof document === 'undefined') {
			return isTauri ? windowFocused : true;
		}
		if (document.hidden) return false;
		if (isTauri) {
			return windowFocused;
		}
		return typeof document.hasFocus === 'function' ? document.hasFocus() : windowFocused;
	}

	function applyFocusChange(focused: boolean): void {
		windowFocused = focused;
		if (focused && isActiveForRead()) {
			onFocusGained?.();
		}
	}

	function handleWindowFocus(): void {
		applyFocusChange(true);
	}

	function handleWindowBlur(): void {
		windowFocused = false;
	}

	function handleVisibilityChange(): void {
		if (typeof document === 'undefined') return;
		if (document.hidden) {
			windowFocused = false;
			return;
		}
		const hasFocus = isTauri
			? windowFocused
			: typeof document.hasFocus === 'function'
				? document.hasFocus()
				: true;
		if (hasFocus) {
			applyFocusChange(true);
		}
	}

	if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
		window.addEventListener('focus', handleWindowFocus);
		window.addEventListener('blur', handleWindowBlur);
	}
	if (typeof document !== 'undefined' && typeof document.addEventListener === 'function') {
		document.addEventListener('visibilitychange', handleVisibilityChange);
	}

	if (isTauri) {
		const loadWindow =
			getTauriWindow ??
			(async () => {
				const { getCurrentWindow } = await import('@tauri-apps/api/window');
				return getCurrentWindow();
			});

		void loadWindow()
			.then(async (win) => {
				if (!active) return;
				const unlisten = await win.onFocusChanged(({ payload }) => {
					receivedTauriFocusEvent = true;
					if (!active) return;
					applyFocusChange(payload);
				});
				if (!active) {
					unlisten();
					return;
				}
				unlistenTauriFocus = unlisten;
				const focused = await win.isFocused().catch(() => windowFocused);
				if (active && !receivedTauriFocusEvent) {
					applyFocusChange(focused);
				}
			})
			.catch(() => {});
	}

	return {
		isActiveForRead,
		destroy() {
			active = false;
			if (typeof window !== 'undefined' && typeof window.removeEventListener === 'function') {
				window.removeEventListener('focus', handleWindowFocus);
				window.removeEventListener('blur', handleWindowBlur);
			}
			if (typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
				document.removeEventListener('visibilitychange', handleVisibilityChange);
			}
			if (unlistenTauriFocus) {
				unlistenTauriFocus();
				unlistenTauriFocus = null;
			}
		}
	};
}

/**
 * Format the browser/window title with an unread count prefix when unreads exist.
 */
export function formatWindowTitle(unreadCount: number, conversationName?: string | null): string {
	const trimmedName = conversationName?.trim();
	const base = trimmedName ? `${trimmedName} · ${DEFAULT_WINDOW_TITLE}` : DEFAULT_WINDOW_TITLE;
	const safeCount = Number.isFinite(unreadCount) ? Math.max(0, Math.floor(unreadCount)) : 0;
	return safeCount > 0 ? `(${safeCount}) ${base}` : base;
}

/**
 * Update the browser/PWA app icon badge via the Web Badging API.
 * No-op on Tauri desktop (native badge capability is reviewed separately) and fails
 * silently in browsers where badging is unsupported or disallowed.
 */
export async function updateAppBadge(count: number): Promise<void> {
	const safeCount = Number.isFinite(count) ? Math.max(0, Math.floor(count)) : 0;

	if (isTauriRuntime()) {
		return;
	}

	if (typeof navigator === 'undefined') return;
	const nav = navigator as BadgingNavigator;
	try {
		if (safeCount > 0) {
			if (typeof nav.setAppBadge === 'function') {
				await nav.setAppBadge(safeCount);
			}
		} else if (typeof nav.clearAppBadge === 'function') {
			await nav.clearAppBadge();
		} else if (typeof nav.setAppBadge === 'function') {
			await nav.setAppBadge(0);
		}
	} catch {
		// Badging is unsupported or disallowed in this browser context; fail silently.
	}
}

export async function clearAppBadge(): Promise<void> {
	await updateAppBadge(0);
}

function handleServiceWorkerMessage(event: MessageEvent): void {
	const data = event.data as { type?: unknown; convoId?: unknown } | null | undefined;
	if (!data || data.type !== NOTIFICATION_CLICK_MESSAGE_TYPE) return;
	if (typeof data.convoId === 'string' && data.convoId.trim()) {
		selectConversationHandler?.(data.convoId.trim());
	}
}

function attachServiceWorkerMessageListener(): void {
	if (swMessageListenerAttached) return;
	if (typeof navigator === 'undefined' || !navigator.serviceWorker) return;
	if (typeof navigator.serviceWorker.addEventListener !== 'function') return;
	navigator.serviceWorker.addEventListener('message', handleServiceWorkerMessage);
	swMessageListenerAttached = true;
}

function detachServiceWorkerMessageListener(): void {
	if (!swMessageListenerAttached) return;
	swMessageListenerAttached = false;
	if (typeof navigator === 'undefined' || !navigator.serviceWorker) return;
	if (typeof navigator.serviceWorker.removeEventListener !== 'function') return;
	navigator.serviceWorker.removeEventListener('message', handleServiceWorkerMessage);
}

async function ensureTauriActionListener(): Promise<void> {
	if (!isTauriRuntime()) return;
	if (tauriActionUnlisten) return;
	if (tauriActionAttaching) {
		await tauriActionAttaching;
		return;
	}

	const gen = tauriListenerGeneration;
	tauriActionAttaching = (async () => {
		try {
			const runtime = await getTauriRuntime();
			const listener = await runtime.onAction((event) => {
				const rawConvoId = event?.notification?.extra?.convoId;
				const convoId =
					typeof rawConvoId === 'string' && rawConvoId.trim() ? rawConvoId.trim() : null;
				void runtime.focusWindow().catch(() => {});
				if (convoId) {
					selectConversationHandler?.(convoId);
				}
			});
			if (gen !== tauriListenerGeneration) {
				await listener.unregister().catch(() => {});
				return;
			}
			tauriActionUnlisten = () => listener.unregister();
		} catch {
			// Notification click listener unavailable; alerts can still be dispatched.
		} finally {
			tauriActionAttaching = null;
		}
	})();

	await tauriActionAttaching;
}

function detachTauriActionListener(): void {
	tauriListenerGeneration += 1;
	const unlisten = tauriActionUnlisten;
	tauriActionUnlisten = null;
	if (unlisten) {
		void unlisten().catch(() => {});
	}
}

export function setNotificationSelectHandler(fn: ((convoId: string) => void) | null): void {
	selectConversationHandler = fn;
	if (fn) {
		if (isTauriRuntime()) {
			void ensureTauriActionListener();
		} else {
			attachServiceWorkerMessageListener();
		}
	} else {
		detachTauriActionListener();
		detachServiceWorkerMessageListener();
	}
}

export async function getNotificationPermission(): Promise<NotificationPermissionState> {
	if (isTauriRuntime()) {
		try {
			const runtime = await getTauriRuntime();
			if (await runtime.isPermissionGranted()) {
				tauriDenied = false;
				return 'granted';
			}
			if (
				tauriDenied ||
				(typeof window !== 'undefined' &&
					'Notification' in window &&
					window.Notification.permission === 'denied')
			) {
				return 'denied';
			}
			return 'default';
		} catch {
			return 'unsupported';
		}
	}

	if (typeof window === 'undefined' || !('Notification' in window)) {
		return 'unsupported';
	}
	return Notification.permission;
}

export async function requestNotificationPermission(): Promise<NotificationPermissionState> {
	if (isTauriRuntime()) {
		try {
			const runtime = await getTauriRuntime();
			if (await runtime.isPermissionGranted()) {
				tauriDenied = false;
				return 'granted';
			}
			permissionRequested = true;
			const result = await runtime.requestPermission();
			tauriDenied = result === 'denied';
			return result;
		} catch {
			return 'unsupported';
		}
	}

	if (typeof window === 'undefined' || !('Notification' in window)) {
		return 'unsupported';
	}
	if (Notification.permission === 'granted' || Notification.permission === 'denied') {
		return Notification.permission;
	}
	permissionRequested = true;
	return Notification.requestPermission();
}

async function ensurePermission(): Promise<boolean> {
	const current = await getNotificationPermission();
	if (current === 'granted') return true;
	if (current === 'denied' || current === 'unsupported') return false;
	if (!permissionRequested) {
		const result = await requestNotificationPermission();
		return result === 'granted';
	}
	return false;
}

async function shouldSuppressNotification(): Promise<boolean> {
	if (isTauriRuntime()) {
		if (typeof document !== 'undefined' && document.hidden) {
			return false;
		}
		try {
			const runtime = await getTauriRuntime();
			return await runtime.isWindowFocused();
		} catch {
			if (typeof document === 'undefined') return false;
			const hasFocus = typeof document.hasFocus === 'function' ? document.hasFocus() : true;
			return !document.hidden && hasFocus;
		}
	}

	if (typeof document === 'undefined') return true;
	const hasFocus = typeof document.hasFocus === 'function' ? document.hasFocus() : true;
	return !document.hidden && hasFocus;
}

async function getActiveServiceWorkerRegistration(): Promise<ServiceWorkerRegistration | null> {
	if (typeof navigator === 'undefined' || !navigator.serviceWorker) return null;
	if (typeof navigator.serviceWorker.getRegistration !== 'function') return null;
	try {
		const registration = await navigator.serviceWorker.getRegistration();
		if (
			registration &&
			registration.active &&
			typeof registration.showNotification === 'function'
		) {
			return registration;
		}
	} catch {
		// Fall back to the window Notification constructor below.
	}
	return null;
}

export interface NotifyOptions {
	senderDid?: string;
	currentUserDid?: string;
	onSelectConversation?: (convoId: string) => void;
	/** True when `preview` has already been projected from a wire payload (e.g. `Message.content`). */
	isProjected?: boolean;
}

export async function notifyIncomingMessage(
	sender: string,
	preview: string,
	convoId: string,
	options?: NotifyOptions
): Promise<void> {
	if (
		options?.senderDid &&
		options?.currentUserDid &&
		isSameAccountDid(options.senderDid, options.currentUserDid)
	) {
		return;
	}
	if (isMuted(convoId)) return;
	// Raw control payloads (removed reaction, edit, receipt, unknown type) are never announced.
	if (!options?.isProjected && controlPayloadPreview(preview) === null) return;

	const prefs = getNotificationPrefs();
	if (!prefs.enabled) return;

	if (await shouldSuppressNotification()) return;

	const allowed = await ensurePermission();
	if (!allowed) return;

	const title = sender || 'Catbird Chat';
	const cleanPreview = prefs.showPreview
		? options?.isProjected
			? extractProjectedMessageText(preview)
			: extractMessagePreview(preview)
		: '';
	const body = prefs.showPreview
		? cleanPreview.length > 100
			? `${cleanPreview.slice(0, 97)}...`
			: cleanPreview || 'New encrypted message'
		: 'New encrypted message';

	if (isTauriRuntime()) {
		if (options?.onSelectConversation && !selectConversationHandler) {
			selectConversationHandler = options.onSelectConversation;
		}
		await ensureTauriActionListener();
		try {
			const runtime = await getTauriRuntime();
			await runtime.sendNotification({
				title,
				body,
				group: `catmos-${convoId}`,
				autoCancel: true,
				extra: { convoId }
			});
		} catch {
			// Best-effort OS notification dispatch.
		}
		return;
	}

	const browserOptions: BrowserNotificationOptions = {
		body,
		tag: `catmos-${convoId}`,
		renotify: true,
		icon: '/favicon.png',
		data: { convoId }
	};

	const registration = await getActiveServiceWorkerRegistration();
	if (registration) {
		try {
			await registration.showNotification(title, browserOptions);
			return;
		} catch {
			// Fall back to direct Notification if the service worker rejects.
		}
	}

	if (typeof window === 'undefined' || !('Notification' in window)) return;

	const notification = new Notification(title, browserOptions);

	notification.onclick = () => {
		window.focus();
		(options?.onSelectConversation ?? selectConversationHandler)?.(convoId);
		notification.close();
	};
}

/** Test-only hook for injecting Tauri/browser runtime adapters and resetting module state. */
export function setNotificationRuntimeForTest(
	overrides: NotificationRuntimeOverrides | null
): void {
	detachTauriActionListener();
	detachServiceWorkerMessageListener();
	runtimeOverrides = overrides;
	permissionRequested = false;
	tauriDenied = false;
	selectConversationHandler = null;
}
