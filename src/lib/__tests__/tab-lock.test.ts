import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { acquireTabLock, type TabLockStatus } from '$lib/stores/tab-lock';

class MockBroadcastChannel {
	static channels = new Map<string, Set<MockBroadcastChannel>>();
	readonly name: string;
	onmessage: ((event: MessageEvent) => void) | null = null;
	closed = false;

	constructor(name: string) {
		this.name = name;
		let set = MockBroadcastChannel.channels.get(name);
		if (!set) {
			set = new Set();
			MockBroadcastChannel.channels.set(name, set);
		}
		set.add(this);
	}

	postMessage(data: unknown): void {
		const peers = MockBroadcastChannel.channels.get(this.name);
		if (!peers) return;
		for (const peer of peers) {
			if (peer !== this && !peer.closed && peer.onmessage) {
				peer.onmessage({ data } as MessageEvent);
			}
		}
	}

	close(): void {
		this.closed = true;
		MockBroadcastChannel.channels.get(this.name)?.delete(this);
	}
}

interface MockLockHolder {
	rejectRequest: (err: Error) => void;
}

function createMockLockManager() {
	let holder: MockLockHolder | null = null;
	const requestSpy = vi.fn(
		(
			_name: string,
			options: { ifAvailable?: boolean; steal?: boolean },
			callback: (lock: object | null) => Promise<void> | void
		) => {
			if (options.steal) {
				if (holder) {
					const displaced = holder;
					holder = null;
					const abortErr = new DOMException(
						'Lock broken by another request with the steal option.',
						'AbortError'
					);
					displaced.rejectRequest(abortErr);
				}
				return new Promise<void>((resolve, reject) => {
					const myHolder: MockLockHolder = { rejectRequest: reject };
					holder = myHolder;
					Promise.resolve(callback({ name: _name })).then(
						() => {
							if (holder === myHolder) holder = null;
							resolve();
						},
						(err) => {
							if (holder === myHolder) holder = null;
							reject(err);
						}
					);
				});
			}

			if (options.ifAvailable) {
				if (holder) {
					return Promise.resolve(callback(null));
				}
				return new Promise<void>((resolve, reject) => {
					const myHolder: MockLockHolder = { rejectRequest: reject };
					holder = myHolder;
					Promise.resolve(callback({ name: _name })).then(
						() => {
							if (holder === myHolder) holder = null;
							resolve();
						},
						(err) => {
							if (holder === myHolder) holder = null;
							reject(err);
						}
					);
				});
			}

			return Promise.resolve();
		}
	);
	return { request: requestSpy };
}

describe('tab-lock eviction and AbortError handling', () => {
	const originalLocks = Object.getOwnPropertyDescriptor(navigator, 'locks');
	const originalBroadcastChannel = globalThis.BroadcastChannel;

	beforeEach(() => {
		MockBroadcastChannel.channels.clear();
		Object.defineProperty(globalThis, 'BroadcastChannel', {
			value: MockBroadcastChannel,
			configurable: true,
			writable: true
		});
	});

	afterEach(() => {
		MockBroadcastChannel.channels.clear();
		if (originalLocks) {
			Object.defineProperty(navigator, 'locks', originalLocks);
		} else {
			Reflect.deleteProperty(navigator, 'locks');
		}
		Object.defineProperty(globalThis, 'BroadcastChannel', {
			value: originalBroadcastChannel,
			configurable: true,
			writable: true
		});
	});

	it('evicts the displaced tab cleanly on steal via BroadcastChannel and AbortError', async () => {
		const locks = createMockLockManager();
		Object.defineProperty(navigator, 'locks', {
			value: locks,
			configurable: true
		});

		const tabAStatuses: TabLockStatus[] = [];
		const tabAEvicted = vi.fn();
		const tabA = acquireTabLock((s) => tabAStatuses.push(s), { onEvicted: tabAEvicted });

		await Promise.resolve();
		expect(tabAStatuses).toEqual(['acquiring', 'granted']);

		const tabBStatuses: TabLockStatus[] = [];
		const tabB = acquireTabLock((s) => tabBStatuses.push(s));

		await Promise.resolve();
		expect(tabBStatuses).toEqual(['acquiring', 'blocked']);

		// Tab B steals ownership (calling steal twice verifies in-flight guard)
		tabB.steal();
		tabB.steal();

		await new Promise((r) => setTimeout(r, 0));

		expect(tabAEvicted).toHaveBeenCalledTimes(1);
		expect(tabAStatuses[tabAStatuses.length - 1]).toBe('blocked');
		expect(tabBStatuses[tabBStatuses.length - 1]).toBe('granted');
		// Only one steal lock request should have been issued
		const stealCalls = locks.request.mock.calls.filter((call) => call[1]?.steal === true);
		expect(stealCalls).toHaveLength(1);

		tabA.release();
		tabB.release();
	});
});
