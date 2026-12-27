/**
 * Exclusive per-account Web Worker / OPFS tab mutex (`Spec §6.5`, `Gate 9`).
 *
 * Uses `navigator.locks.request("catbird-mls:" + didHash, { mode: "exclusive" }, ...)`
 * and NEVER steals an active Web Lock. Stealing a Web Lock while another tab's Dedicated
 * Worker still holds an open OPFS `SyncAccessHandle` causes an unrecoverable VFS
 * crash instead of a clean wait.
 *
 * Cooperative hand-off uses `BroadcastChannel` carrying ONLY non-sensitive lock
 * coordination messages and tab IDs (never keys, tokens, or message plaintext).
 */

export const TAB_WAITING_MESSAGE = 'Chat active in another tab';
export const TAB_LOCK_CHANNEL_PREFIX = 'catbird-mls-tab-lock:';

export type TabLockChannelMessage =
	| {
			type: 'takeover-request';
			lockName: string;
			requesterTabId: string;
	  }
	| {
			type: 'takeover-ack';
			lockName: string;
			requesterTabId: string;
			yieldedByTabId: string;
	  };

export interface BroadcastChannelLike {
	postMessage(message: TabLockChannelMessage): void;
	addEventListener(
		type: 'message',
		listener: (event: { data: unknown }) => void
	): void;
	removeEventListener(
		type: 'message',
		listener: (event: { data: unknown }) => void
	): void;
	close(): void;
}

export interface TabLockHandle {
	readonly status: 'acquired';
	readonly lockName: string;
	release(): void;
}

export interface AcquireTabLockOptions {
	onWaiting?: (message: string) => void;
	signal?: AbortSignal;
}

/** Normalize a pathname for route matching (strip trailing slash except root). */
function normalizeRoutePathname(pathname: string): string {
	const trimmed = pathname.trim();
	if (!trimmed || trimmed === '/') return '/';
	return trimmed.replace(/\/+$/, '');
}

/** True when `pathname` is an OAuth callback route that completes auth before entering chat. */
export function isOAuthCallbackRoute(pathname: string): boolean {
	const normalized = normalizeRoutePathname(pathname);
	return normalized === '/auth/callback' || normalized === '/oauth/permission-callback';
}

/**
 * True when `pathname` should render immediately without waiting on the global
 * OPFS tab lock:
 * - `/auth/callback` and `/oauth/permission-callback` always render lock-free.
 * - `/join` renders lock-free for unauthenticated invite previews (Web Crypto
 *   only, no OPFS access required).
 */
export function isLockFreeUtilityRoute(pathname: string, isAuthenticated = false): boolean {
	if (isOAuthCallbackRoute(pathname)) return true;
	const normalized = normalizeRoutePathname(pathname);
	if (normalized === '/join' && !isAuthenticated) return true;
	return false;
}

export function generateTabId(): string {
	if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
		return crypto.randomUUID();
	}
	return `tab-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

export function openTabLockChannel(
	didHash: string,
	factory?: (name: string) => BroadcastChannelLike | null
): BroadcastChannelLike | null {
	const normalized = didHash.trim();
	if (!normalized) return null;
	const channelName = `${TAB_LOCK_CHANNEL_PREFIX}${normalized}`;
	if (factory) {
		return factory(channelName);
	}
	if (typeof BroadcastChannel === 'undefined') {
		return null;
	}
	try {
		return new BroadcastChannel(channelName) as unknown as BroadcastChannelLike;
	} catch {
		return null;
	}
}

export function isTabLockChannelMessage(value: unknown): value is TabLockChannelMessage {
	if (!value || typeof value !== 'object') return false;
	const msg = value as Record<string, unknown>;
	if (typeof msg.lockName !== 'string' || typeof msg.requesterTabId !== 'string') {
		return false;
	}
	if (msg.type === 'takeover-request') return true;
	if (msg.type === 'takeover-ack' && typeof msg.yieldedByTabId === 'string') return true;
	return false;
}

function holdExclusiveLock(
	lockName: string,
	onAcquired: (handle: TabLockHandle) => void,
	onError: (err: unknown) => void,
	signal?: AbortSignal
): void {
	const requestOptions: LockOptions = signal
		? { mode: 'exclusive', signal }
		: { mode: 'exclusive' };
	navigator.locks
		.request(lockName, requestOptions, async () => {
			let releaseFn: (() => void) | null = null;
			const holdPromise = new Promise<void>((resolve) => {
				releaseFn = resolve;
			});
			let released = false;
			onAcquired({
				status: 'acquired',
				lockName,
				release() {
					if (released) return;
					released = true;
					releaseFn?.();
				}
			});
			await holdPromise;
		})
		.catch(onError);
}

/**
 * Acquire the exclusive `"catbird-mls:<didHash>"` Web Lock for this tab.
 *
 * If another tab currently holds the lock, `options.onWaiting` fires immediately
 * with `"Chat active in another tab"`, and the returned Promise remains pending
 * until the active tab closes or cooperatively yields its lock (never stealing).
 */
export function acquireTabLock(
	didHash: string,
	options: AcquireTabLockOptions = {}
): Promise<TabLockHandle> {
	const normalized = didHash.trim();
	if (!normalized) {
		return Promise.reject(new Error('acquireTabLock requires a non-empty didHash'));
	}
	const lockName = `catbird-mls:${normalized}`;

	if (
		typeof navigator === 'undefined' ||
		!navigator.locks ||
		typeof navigator.locks.request !== 'function'
	) {
		return Promise.resolve({
			status: 'acquired',
			lockName,
			release() {}
		});
	}

	return new Promise<TabLockHandle>((resolve, reject) => {
		navigator.locks
			.request(lockName, { mode: 'exclusive', ifAvailable: true }, async (lock) => {
				if (lock) {
					let releaseFn: (() => void) | null = null;
					const holdPromise = new Promise<void>((res) => {
						releaseFn = res;
					});
					let released = false;
					resolve({
						status: 'acquired',
						lockName,
						release() {
							if (released) return;
							released = true;
							releaseFn?.();
						}
					});
					await holdPromise;
					return true;
				}
				return false;
			})
			.then((acquiredImmediately) => {
				if (acquiredImmediately) return;
				if (options.signal?.aborted) {
					reject(options.signal.reason ?? new Error('Tab lock acquisition aborted'));
					return;
				}
				options.onWaiting?.(TAB_WAITING_MESSAGE);
				holdExclusiveLock(lockName, resolve, reject, options.signal);
			})
			.catch(reject);
	});
}
