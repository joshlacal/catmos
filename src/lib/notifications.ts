/**
 * Browser notification support for Catmos.
 * Only active in browser mode (not Tauri).
 */

import { isMuted, getNotificationPrefs } from '$lib/stores/preferences';
import { extractMessagePreview } from '$lib/stores/conversations';

export interface NotifyIncomingOptions {
	senderDid?: string;
	currentUserDid?: string | null;
	onSelectConversation?: (convoId: string) => void;
}

function isTauri(): boolean {
	return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

let permissionRequested = false;
let defaultSelectHandler: ((convoId: string) => void) | null = null;

/** Register a default callback invoked when the user clicks an incoming message notification. */
export function setNotificationSelectHandler(handler: ((convoId: string) => void) | null): void {
	defaultSelectHandler = handler;
}

/** Explicitly request browser notification permission (for example, from Settings). */
export async function requestNotificationPermission(): Promise<
	NotificationPermission | 'unsupported'
> {
	if (isTauri() || typeof window === 'undefined' || !('Notification' in window)) {
		return 'unsupported';
	}
	if (Notification.permission === 'granted' || Notification.permission === 'denied') {
		return Notification.permission;
	}
	permissionRequested = true;
	return Notification.requestPermission();
}

async function ensurePermission(): Promise<boolean> {
	if (isTauri()) return false;
	if (typeof window === 'undefined' || !('Notification' in window)) return false;

	if (Notification.permission === 'granted') return true;
	if (Notification.permission === 'denied') return false;

	if (!permissionRequested) {
		permissionRequested = true;
		const result = await Notification.requestPermission();
		return result === 'granted';
	}

	return false;
}

/**
 * Show a browser notification for an incoming message when the tab is hidden.
 * Skips Tauri, visible tabs, own echoed messages, muted conversations, and disabled prefs.
 */
export async function notifyIncomingMessage(
	sender: string,
	preview: string,
	convoId: string,
	options?: NotifyIncomingOptions
): Promise<void> {
	if (isTauri()) return;
	if (typeof document === 'undefined' || !document.hidden) return;

	// Never notify for the signed-in user's own echoed messages
	if (
		options?.senderDid &&
		options?.currentUserDid &&
		options.senderDid === options.currentUserDid
	) {
		return;
	}

	const prefs = getNotificationPrefs();
	if (!prefs.enabled) return;
	if (isMuted(convoId)) return;

	const allowed = await ensurePermission();
	if (!allowed) return;

	let body: string;
	if (!prefs.showPreview) {
		body = 'New encrypted message';
	} else {
		const cleanPreview = extractMessagePreview(preview) || 'New encrypted message';
		body = cleanPreview.length > 100 ? `${cleanPreview.slice(0, 97)}...` : cleanPreview;
	}

	const notification = new Notification(sender || 'Catmos', {
		body,
		tag: `catmos-${convoId}`,
		icon: '/favicon.png'
	});

	notification.onclick = () => {
		window.focus();
		const onSelect = options?.onSelectConversation ?? defaultSelectHandler;
		onSelect?.(convoId);
		notification.close();
	};
}
