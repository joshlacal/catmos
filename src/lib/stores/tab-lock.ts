/**
 * Single-tab enforcement for Catmos Web.
 *
 * Uses the Web Locks API to acquire an exclusive lock named `TAB_LOCK_NAME`
 * paired with a `BroadcastChannel('catmos-tab-lock')` eviction signal.
 *
 * When another tab steals the lock:
 * - The displaced tab catches the `AbortError` from `navigator.locks.request`
 *   and also handles the `BroadcastChannel` eviction message.
 * - It immediately transitions to `'blocked'`, invokes `onEvicted` (if supplied),
 *   and terminates its local MLS worker to prevent split-brain OPFS/MLS writes.
 */

import { CLEAN_STORAGE_SUFFIX } from './cursors';
import { terminateMlsWorker } from '$lib/wasm';

/** Generation-pinned lock name so a tab on an older generation never blocks this one. */
export const TAB_LOCK_NAME = `catmos-mls-session${CLEAN_STORAGE_SUFFIX}`;
export const TAB_LOCK_CHANNEL = 'catmos-tab-lock';

export type TabLockStatus = 'acquiring' | 'granted' | 'blocked';

export type TabLockCallback = (status: TabLockStatus) => void;

export interface TabLockOptions {
	/** Called when this tab loses ownership after another tab steals the lock. */
	onEvicted?: () => void;
}

export interface TabLockHandle {
	steal: () => void;
	release: () => void;
}

interface EvictMessage {
	type: 'evict';
	ownerTabId: string;
	lockName: string;
}

function getErrorName(err: unknown): string {
	if (err && typeof err === 'object' && 'name' in err) {
		return String((err as { name: unknown }).name);
	}
	return '';
}

function createTabId(): string {
	if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
		return crypto.randomUUID();
	}
	return `tab-${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

/**
 * Attempt to acquire the exclusive tab lock.
 *
 * `onStatusChange` fires with:
 * - `'acquiring'`: initial state while requesting the lock
 * - `'granted'`: this tab owns the lock (app may proceed)
 * - `'blocked'`: another tab holds or stole the lock
 */
export function acquireTabLock(
	onStatusChange: TabLockCallback,
	options?: TabLockOptions
): TabLockHandle {
	// No Web Locks API (Tauri desktop, unsupported browser): grant immediately.
	if (typeof navigator === 'undefined' || !navigator.locks) {
		onStatusChange('granted');
		return { steal: () => {}, release: () => {} };
	}

	const tabId = createTabId();
	let currentStatus: TabLockStatus = 'acquiring';
	let holdResolver: (() => void) | null = null;
	let stealInFlight = false;
	let released = false;

	const emitStatus = (next: TabLockStatus) => {
		if (currentStatus === next && next !== 'acquiring') return;
		currentStatus = next;
		onStatusChange(next);
	};

	const handleEvicted = () => {
		if (released) return;
		const wasGranted = currentStatus === 'granted';
		if (holdResolver) {
			const resolve = holdResolver;
			holdResolver = null;
			resolve();
		}
		if (wasGranted) {
			try {
				terminateMlsWorker();
			} catch {
				// Best-effort worker shutdown
			}
			emitStatus('blocked');
			options?.onEvicted?.();
		} else {
			emitStatus('blocked');
		}
	};

	let channel: BroadcastChannel | null = null;
	if (typeof BroadcastChannel !== 'undefined') {
		try {
			channel = new BroadcastChannel(TAB_LOCK_CHANNEL);
			channel.onmessage = (event: MessageEvent<EvictMessage>) => {
				const data = event.data;
				if (
					data &&
					data.type === 'evict' &&
					data.lockName === TAB_LOCK_NAME &&
					data.ownerTabId !== tabId
				) {
					handleEvicted();
				}
			};
		} catch {
			channel = null;
		}
	}

	const broadcastEvict = () => {
		if (!channel) return;
		try {
			const msg: EvictMessage = {
				type: 'evict',
				ownerTabId: tabId,
				lockName: TAB_LOCK_NAME
			};
			channel.postMessage(msg);
		} catch {
			// Ignore closed channel errors
		}
	};

	const holdLockForever = (): Promise<void> =>
		new Promise<void>((resolve) => {
			holdResolver = resolve;
		});

	emitStatus('acquiring');

	// Non-blocking check first so a second tab sees `'blocked'` immediately.
	navigator.locks
		.request(TAB_LOCK_NAME, { ifAvailable: true }, async (lock) => {
			if (released) return undefined;
			if (lock) {
				emitStatus('granted');
				return holdLockForever();
			}
			emitStatus('blocked');
			return undefined;
		})
		.catch((err: unknown) => {
			// When another tab steals our lock, the browser rejects this promise
			// with DOMException('AbortError'). Handle it as eviction cleanly.
			const name = getErrorName(err);
			if (name === 'AbortError' || currentStatus === 'granted') {
				handleEvicted();
				return;
			}
			console.warn('[catmos] Tab lock request failed:', err);
			emitStatus('blocked');
		});

	const steal = () => {
		if (released || stealInFlight || currentStatus === 'granted') return;
		stealInFlight = true;

		// Notify existing holders over BroadcastChannel as well as stealing via Web Locks.
		broadcastEvict();

		navigator.locks
			.request(TAB_LOCK_NAME, { steal: true }, async () => {
				stealInFlight = false;
				if (released) return undefined;
				broadcastEvict();
				emitStatus('granted');
				return holdLockForever();
			})
			.catch((err: unknown) => {
				stealInFlight = false;
				const name = getErrorName(err);
				if (name === 'AbortError' || currentStatus === 'granted') {
					handleEvicted();
					return;
				}
				console.warn('[catmos] Tab lock steal failed:', err);
				emitStatus('blocked');
			});
	};

	const release = () => {
		released = true;
		stealInFlight = false;
		if (holdResolver) {
			const resolve = holdResolver;
			holdResolver = null;
			resolve();
		}
		if (channel) {
			try {
				channel.close();
			} catch {
				// Ignore
			}
			channel = null;
		}
	};

	return { steal, release };
}
