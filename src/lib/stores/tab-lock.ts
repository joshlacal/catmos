/**
 * Single-tab enforcement store adapter for Catmos Web (`Gate 9`).
 *
 * Delegates to `#lib/tab-lock.ts` (`navigator.locks.request(..., { mode: "exclusive" })`)
 * and NEVER steals an active lock. When another tab holds the lock, this tab
 * surfaces `'blocked'` (`"Chat active in another tab"`), supports cooperative
 * hand-off over `BroadcastChannel`, and transitions the displaced tab cleanly
 * into `'paused'` with a one-click `resume()` path.
 */

import {
	acquireTabLock as acquireExclusiveTabLock,
	generateTabId,
	isTabLockChannelMessage,
	openTabLockChannel,
	type BroadcastChannelLike,
	type TabLockHandle
} from '#lib/tab-lock.ts';

export type TabLockStatus = 'acquiring' | 'granted' | 'blocked' | 'paused';

type TabLockCallback = (status: TabLockStatus) => void;

export interface TabLockStoreOptions {
	onYield?: () => Promise<void> | void;
	channelFactory?: (name: string) => BroadcastChannelLike | null;
	tabId?: string;
}

export interface TabLockController {
	release: () => void;
	ready: Promise<TabLockStatus>;
	requestTakeover: () => void;
	resume: () => Promise<TabLockStatus>;
}

export function acquireTabLock(
	onStatusChange: TabLockCallback,
	didHash = 'session',
	options: TabLockStoreOptions = {}
): TabLockController {
	const normalized = didHash.trim() || 'session';
	const lockName = `catbird-mls:${normalized}`;
	const myTabId = options.tabId ?? generateTabId();

	let activeHandle: TabLockHandle | null = null;
	let currentStatus: TabLockStatus = 'acquiring';
	let disposed = false;
	let yielding = false;
	let attemptSeq = 0;
	let pendingAbort: AbortController | null = null;
	let initialSettled = false;
	let resolveReady: ((status: TabLockStatus) => void) | null = null;

	const ready = new Promise<TabLockStatus>((resolve) => {
		resolveReady = resolve;
	});

	const emit = (status: TabLockStatus) => {
		if (disposed) return;
		currentStatus = status;
		onStatusChange(status);
		if (status !== 'acquiring' && !initialSettled && resolveReady) {
			initialSettled = true;
			const r = resolveReady;
			resolveReady = null;
			r(status);
		}
	};

	const channel = openTabLockChannel(normalized, options.channelFactory);

	const postTakeoverRequest = () => {
		if (!channel || disposed) return;
		try {
			channel.postMessage({
				type: 'takeover-request',
				lockName,
				requesterTabId: myTabId
			});
		} catch {
			// Ignore BroadcastChannel post failures; passive lock wait remains active.
		}
	};

	const handleChannelMessage = (event: { data: unknown }) => {
		if (disposed || !isTabLockChannelMessage(event.data)) return;
		const msg = event.data;
		if (msg.lockName !== lockName || msg.requesterTabId === myTabId) return;

		if (msg.type === 'takeover-request' && activeHandle && !yielding) {
			yielding = true;
			const handleToRelease = activeHandle;
			activeHandle = null;
			// Cancel any in-flight re-acquire attempt and suspend cleanly before releasing the Web Lock.
			void Promise.resolve()
				.then(() => options.onYield?.())
				.catch((err) => {
					console.warn('[catmos] tab hand-off yield cleanup warning:', err);
				})
				.finally(() => {
					handleToRelease.release();
					yielding = false;
					if (!disposed) {
						try {
							channel?.postMessage({
								type: 'takeover-ack',
								lockName,
								requesterTabId: msg.requesterTabId,
								yieldedByTabId: myTabId
							});
						} catch {
							// Ignore ack send errors; Web Lock release is the source of truth.
						}
						emit('paused');
					}
				});
		}
	};

	channel?.addEventListener('message', handleChannelMessage);

	const startAcquire = (requestTakeoverOnWait: boolean): Promise<TabLockStatus> => {
		if (disposed) return Promise.resolve(currentStatus);
		if (activeHandle) {
			emit('granted');
			return Promise.resolve('granted');
		}
		pendingAbort?.abort();
		const abortController = new AbortController();
		pendingAbort = abortController;
		const seq = ++attemptSeq;

		emit('acquiring');

		return new Promise<TabLockStatus>((resolveAttempt) => {
			let settled = false;
			const settle = (status: TabLockStatus) => {
				if (settled) return;
				settled = true;
				resolveAttempt(status);
			};

			acquireExclusiveTabLock(normalized, {
				signal: abortController.signal,
				onWaiting: () => {
					if (disposed || seq !== attemptSeq) return;
					emit('blocked');
					if (requestTakeoverOnWait) {
						postTakeoverRequest();
					}
					settle('blocked');
				}
			})
				.then((handle) => {
					if (disposed || seq !== attemptSeq) {
						handle.release();
						return;
					}
					activeHandle = handle;
					if (pendingAbort === abortController) {
						pendingAbort = null;
					}
					emit('granted');
					settle('granted');
				})
				.catch(() => {
					if (disposed || seq !== attemptSeq) return;
					emit('blocked');
					settle('blocked');
				});
		});
	};

	void startAcquire(false);

	return {
		release: () => {
			disposed = true;
			pendingAbort?.abort();
			pendingAbort = null;
			channel?.removeEventListener('message', handleChannelMessage);
			try {
				channel?.close();
			} catch {
				// Ignore close error
			}
			activeHandle?.release();
			activeHandle = null;
		},
		ready,
		requestTakeover: () => {
			if (disposed || activeHandle) return;
			if (currentStatus === 'paused') {
				void startAcquire(true);
				return;
			}
			postTakeoverRequest();
		},
		resume: () => {
			if (disposed) return Promise.resolve(currentStatus);
			if (activeHandle) {
				emit('granted');
				return Promise.resolve('granted');
			}
			return startAcquire(true);
		}
	};
}
