import { writable } from 'svelte/store';
import { recoveryNotice, type RecoveryCategory } from '$lib/recovery';

export type ConnectionState =
	| 'connected'
	| 'connecting'
	| 'reconnecting'
	| 'offline'
	| 'error';

export interface ConnectionStore {
	state: ConnectionState;
	retryCount: number;
	lastError: string | null;
	category: RecoveryCategory | null;
}

const MAX_RETRIES = 10;
const BASE_DELAY_MS = 1000;
const MAX_DELAY_MS = 30000;
const JITTER_FACTOR = 0.2;

function backoffDelay(retryCount: number): number {
	const base = Math.min(BASE_DELAY_MS * Math.pow(2, retryCount), MAX_DELAY_MS);
	const jitter = base * JITTER_FACTOR * (Math.random() * 2 - 1);
	return Math.max(0, Math.round(base + jitter));
}

function createConnectionStore() {
	const initial: ConnectionStore = {
		state: 'connecting',
		retryCount: 0,
		lastError: null,
		category: null
	};

	const { subscribe, set: rawSet, update: rawUpdate } = writable<ConnectionStore>(initial);

	let currentState: ConnectionStore = initial;
	const set = (next: ConnectionStore) => {
		currentState = next;
		rawSet(next);
	};
	const update = (fn: (s: ConnectionStore) => ConnectionStore) => {
		rawUpdate((prev) => {
			const next = fn(prev);
			currentState = next;
			return next;
		});
	};

	let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
	let reconnectInFlight = false;
	let disconnectObservedDuringAttempt = false;
	let lifecycleEpoch = 0;
	let onReconnectCallback: (() => Promise<void>) | null = null;
	let isOnline = typeof navigator !== 'undefined' && typeof navigator.onLine === 'boolean'
		? navigator.onLine
		: true;

	function clearTimer() {
		if (reconnectTimer !== null) {
			clearTimeout(reconnectTimer);
			reconnectTimer = null;
		}
	}

	function handleOnline() {
		isOnline = true;
		if (currentState.state === 'offline') {
			update((s) => ({ ...s, state: 'reconnecting' }));
			scheduleReconnect(currentState.retryCount);
		}
	}

	function handleOffline() {
		isOnline = false;
		clearTimer();
		reconnectInFlight = false;
		update((s) => ({ ...s, state: 'offline' }));
	}

	function scheduleReconnect(retryCount: number) {
		clearTimer();
		if (retryCount >= MAX_RETRIES) {
			set({
				state: 'error',
				retryCount,
				lastError: 'Max reconnection attempts reached',
				category: 'retry'
			});
			return;
		}
		const scheduledEpoch = lifecycleEpoch;
		const delay = backoffDelay(retryCount);
		reconnectTimer = setTimeout(async () => {
			reconnectTimer = null;
			if (scheduledEpoch !== lifecycleEpoch) return;
			if (!isOnline) {
				update((s) => ({ ...s, state: 'offline' }));
				return;
			}

			const attemptRetry = retryCount + 1;
			reconnectInFlight = true;
			disconnectObservedDuringAttempt = false;
			update((s) => ({ ...s, state: 'reconnecting', retryCount: attemptRetry }));

			try {
				if (onReconnectCallback) {
					await onReconnectCallback();
				}
				if (scheduledEpoch !== lifecycleEpoch) return;
				reconnectInFlight = false;

				// If the callback itself observed a failure and signalled disconnect
				// without throwing, do not falsely flip to connected.
				if (disconnectObservedDuringAttempt || currentState.state === 'error' || currentState.state === 'offline') {
					if (currentState.state === 'reconnecting') {
						scheduleReconnect(attemptRetry);
					}
					return;
				}
				set({ state: 'connected', retryCount: 0, lastError: null, category: null });
			} catch (e) {
				if (scheduledEpoch !== lifecycleEpoch) return;
				reconnectInFlight = false;
				const notice = recoveryNotice(e);
				if (notice.category !== 'retry') {
					set({
						state: 'error',
						retryCount: attemptRetry,
						lastError: notice.message,
						category: notice.category
					});
					return;
				}
				update((s) => ({
					...s,
					state: 'reconnecting',
					retryCount: attemptRetry,
					lastError: notice.message,
					category: notice.category
				}));
				scheduleReconnect(attemptRetry);
			}
		}, delay);
	}

	// Set up browser online/offline listeners safely
	if (typeof window !== 'undefined' && typeof window.addEventListener === 'function') {
		window.addEventListener('online', handleOnline);
		window.addEventListener('offline', handleOffline);
		if (typeof navigator !== 'undefined' && navigator.onLine === false) {
			isOnline = false;
			set({ state: 'offline', retryCount: 0, lastError: null, category: null });
		}
	}

	return {
		subscribe,

		/** Register a callback invoked on each reconnect attempt. */
		onReconnect(cb: (() => Promise<void>) | null) {
			onReconnectCallback = cb;
		},

		/** Mark the connection as successfully established and reset backoff. */
		setConnected() {
			lifecycleEpoch += 1;
			clearTimer();
			reconnectInFlight = false;
			disconnectObservedDuringAttempt = false;
			set({ state: 'connected', retryCount: 0, lastError: null, category: null });
		},

		/** Signal that the connection was lost. Starts reconnect cycle without resetting an active backoff timer. */
		setDisconnected(reason?: string) {
			const notice = recoveryNotice(reason ?? 'Connection lost');
			if (notice.category !== 'retry') {
				lifecycleEpoch += 1;
				clearTimer();
				reconnectInFlight = false;
				set({
					state: 'error',
					retryCount: currentState.retryCount,
					lastError: notice.message,
					category: notice.category
				});
				return;
			}
			if (!isOnline) {
				clearTimer();
				reconnectInFlight = false;
				set({
					state: 'offline',
					retryCount: currentState.retryCount,
					lastError: notice.message,
					category: notice.category
				});
				return;
			}
			if (reconnectInFlight) {
				disconnectObservedDuringAttempt = true;
				update((s) => ({
					...s,
					state: 'reconnecting',
					lastError: notice.message,
					category: notice.category
				}));
				return;
			}
			if (currentState.state === 'reconnecting' && reconnectTimer !== null) {
				// Keep the existing exponential backoff timer intact.
				update((s) => ({
					...s,
					lastError: notice.message,
					category: notice.category
				}));
				return;
			}
			update((s) => ({
				...s,
				state: 'reconnecting',
				lastError: notice.message,
				category: notice.category
			}));
			scheduleReconnect(currentState.retryCount);
		},

		/** User-requested retry; keeps credentials and starts one clean attempt. */
		retryNow() {
			lifecycleEpoch += 1;
			clearTimer();
			reconnectInFlight = false;
			disconnectObservedDuringAttempt = false;
			update((s) => ({ ...s, state: 'reconnecting', retryCount: 0, category: 'retry' }));
			scheduleReconnect(0);
		},

		/** Reset to initial connecting state and cancel pending timers. */
		reset() {
			lifecycleEpoch += 1;
			clearTimer();
			reconnectInFlight = false;
			disconnectObservedDuringAttempt = false;
			set({
				state: isOnline ? 'connecting' : 'offline',
				retryCount: 0,
				lastError: null,
				category: null
			});
		}
	};
}

export const connection = createConnectionStore();
