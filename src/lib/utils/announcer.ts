import { writable } from 'svelte/store';

export type AnnouncePriority = 'polite' | 'assertive';
export type ToastTone = 'info' | 'success' | 'warning' | 'error';

export interface LiveMessagesState {
	polite: string;
	assertive: string;
	politeSeq: number;
	assertiveSeq: number;
}

export interface ToastOptions {
	message: string;
	tone?: ToastTone;
	actionLabel?: string;
	onAction?: () => void;
	durationMs?: number;
}

export interface ToastItem {
	id: string;
	message: string;
	tone: ToastTone;
	actionLabel?: string;
	onAction?: () => void;
	durationMs: number;
	createdAt: number;
}

interface AriaNotifyDocument extends Document {
	ariaNotify?: (message: string, options?: { priority?: 'normal' | 'high' }) => void;
}

export interface AnnounceStatusOptions {
	delayMs?: number;
	priority?: AnnouncePriority;
}

interface ToastTimerState {
	timer: ReturnType<typeof setTimeout> | null;
	remainingMs: number;
	startedAt: number | null;
	paused: boolean;
}

const MAX_TOASTS = 4;
const DEFAULT_STATUS_DEBOUNCE_MS = 250;
const timerStates = new Map<string, ToastTimerState>();
const statusTimers = new Map<string, ReturnType<typeof setTimeout>>();
let toastCounter = 0;

export const liveMessages = writable<LiveMessagesState>({
	polite: '',
	assertive: '',
	politeSeq: 0,
	assertiveSeq: 0
});

export const toasts = writable<ToastItem[]>([]);

function createToastId(): string {
	if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
		return crypto.randomUUID();
	}
	toastCounter += 1;
	return `toast-${Date.now()}-${toastCounter}`;
}

function clearToastTimer(id: string): void {
	const state = timerStates.get(id);
	if (!state) return;
	if (state.timer !== null) {
		clearTimeout(state.timer);
	}
	timerStates.delete(id);
}

function scheduleToastTimer(id: string, durationMs: number): void {
	clearToastTimer(id);
	if (durationMs <= 0) return;

	const state: ToastTimerState = {
		timer: null,
		remainingMs: durationMs,
		startedAt: Date.now(),
		paused: false
	};
	state.timer = setTimeout(() => {
		dismissToast(id);
	}, durationMs);
	timerStates.set(id, state);
}

/**
 * Announce a non-visual status update to assistive technology.
 * Uses `document.ariaNotify()` when supported, falling back to the single
 * pre-mounted polite/assertive live regions rendered by `LiveAnnouncer.svelte`.
 */
export function announce(text: string, priority: AnnouncePriority = 'polite'): void {
	const clean = text.trim();
	if (!clean) return;

	if (typeof document !== 'undefined') {
		const doc = document as AriaNotifyDocument;
		if (typeof doc.ariaNotify === 'function') {
			try {
				doc.ariaNotify(clean, { priority: priority === 'assertive' ? 'high' : 'normal' });
				return;
			} catch {
				// Fall through to live region store
			}
		}
	}

	liveMessages.update((current) => {
		if (priority === 'assertive') {
			return {
				...current,
				assertive: clean,
				assertiveSeq: current.assertiveSeq + 1
			};
		}
		return {
			...current,
			polite: clean,
			politeSeq: current.politeSeq + 1
		};
	});
}

/**
 * Cancel a pending debounced status announcement for `key`, or all pending
 * status announcements when `key` is omitted.
 */
export function cancelStatusAnnouncement(key?: string): void {
	if (key === undefined) {
		for (const timer of statusTimers.values()) {
			clearTimeout(timer);
		}
		statusTimers.clear();
		return;
	}
	const existing = statusTimers.get(key);
	if (existing !== undefined) {
		clearTimeout(existing);
		statusTimers.delete(key);
	}
}

/**
 * Debounce transient status updates (such as filter/search loading and empty states)
 * and route the settled message through `LiveAnnouncer.svelte`.
 */
export function announceStatus(
	key: string,
	text: string,
	options: AnnounceStatusOptions = {}
): void {
	cancelStatusAnnouncement(key);
	const clean = text.trim();
	if (!clean) return;

	const priority = options.priority ?? 'polite';
	const delayMs = options.delayMs ?? DEFAULT_STATUS_DEBOUNCE_MS;
	if (delayMs <= 0) {
		announce(clean, priority);
		return;
	}

	const timer = setTimeout(() => {
		statusTimers.delete(key);
		announce(clean, priority);
	}, delayMs);
	statusTimers.set(key, timer);
}

export function pauseToast(id: string): void {
	const state = timerStates.get(id);
	if (!state || state.paused) return;

	if (state.timer !== null) {
		clearTimeout(state.timer);
		state.timer = null;
	}
	const elapsed = state.startedAt !== null ? Math.max(0, Date.now() - state.startedAt) : 0;
	state.remainingMs = Math.max(0, state.remainingMs - elapsed);
	state.startedAt = null;
	state.paused = true;
}

export function resumeToast(id: string): void {
	const state = timerStates.get(id);
	if (!state || !state.paused) return;

	state.paused = false;
	if (state.remainingMs <= 0) {
		dismissToast(id);
		return;
	}
	state.startedAt = Date.now();
	state.timer = setTimeout(() => {
		dismissToast(id);
	}, state.remainingMs);
}

export function dismissToast(id: string): void {
	clearToastTimer(id);
	toasts.update((items) => items.filter((item) => item.id !== id));
}

export function clearToasts(): void {
	for (const state of timerStates.values()) {
		if (state.timer !== null) {
			clearTimeout(state.timer);
		}
	}
	timerStates.clear();
	toasts.set([]);
}

export function showToast(options: ToastOptions): string {
	const message = options.message.trim();
	if (!message) return '';

	const id = createToastId();
	const tone: ToastTone = options.tone ?? 'info';
	const hasAction = Boolean(options.actionLabel && options.onAction);
	const durationMs = options.durationMs !== undefined ? options.durationMs : hasAction ? 0 : 4500;

	const item: ToastItem = {
		id,
		message,
		tone,
		actionLabel: options.actionLabel,
		onAction: options.onAction,
		durationMs,
		createdAt: Date.now()
	};

	toasts.update((current) => {
		const next = [...current, item];
		if (next.length > MAX_TOASTS) {
			const dropped = next.splice(0, next.length - MAX_TOASTS);
			for (const old of dropped) {
				clearToastTimer(old.id);
			}
		}
		return next;
	});

	if (durationMs > 0) {
		scheduleToastTimer(id, durationMs);
	}

	announce(message, tone === 'error' ? 'assertive' : 'polite');
	return id;
}
