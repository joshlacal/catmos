import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { connection } from '$lib/stores/connection';

describe('connection store', () => {
	beforeEach(() => {
		vi.useFakeTimers();
		connection.onReconnect(null);
		connection.reset();
	});

	afterEach(() => {
		connection.onReconnect(null);
		connection.reset();
		vi.useRealTimers();
	});

	it('preserves existing backoff timer across repeated setDisconnected calls', async () => {
		const reconnectSpy = vi.fn(async () => {});
		connection.onReconnect(reconnectSpy);

		connection.setDisconnected('Socket closed');
		expect(get(connection).state).toBe('reconnecting');

		// Repeated disconnect notifications must not restart or duplicate the pending timer
		vi.advanceTimersByTime(400);
		connection.setDisconnected('Socket closed again');
		vi.advanceTimersByTime(400);
		connection.setDisconnected('Still down');

		// Total elapsed is 800ms; first attempt (800..1200ms with jitter) should fire once after <= 500ms more
		await vi.advanceTimersByTimeAsync(500);
		expect(reconnectSpy).toHaveBeenCalledTimes(1);
		expect(get(connection).state).toBe('connected');
	});

	it('does not falsely transition to connected when onReconnect throws', async () => {
		const reconnectSpy = vi.fn(async () => {
			throw new Error('ECONNREFUSED');
		});
		connection.onReconnect(reconnectSpy);

		connection.setDisconnected('Dropped');
		await vi.advanceTimersByTimeAsync(1500);

		expect(reconnectSpy).toHaveBeenCalledTimes(1);
		const state = get(connection);
		expect(state.state).toBe('reconnecting');
		expect(state.retryCount).toBe(1);
		expect(state.lastError).toBe('ECONNREFUSED');
	});

	it('transitions directly to error on non-retryable recovery categories', async () => {
		const reconnectSpy = vi.fn(async () => {});
		connection.onReconnect(reconnectSpy);

		connection.setDisconnected('catmos-recovery:reauthenticate:Session expired');

		const state = get(connection);
		expect(state.state).toBe('error');
		expect(state.category).toBe('reauthenticate');
		expect(state.lastError).toBe('Session expired');

		await vi.advanceTimersByTimeAsync(5000);
		expect(reconnectSpy).not.toHaveBeenCalled();
	});

	it('cancels pending timers and clears error state on reset', async () => {
		const reconnectSpy = vi.fn(async () => {});
		connection.onReconnect(reconnectSpy);

		connection.setDisconnected('Temporary error');
		connection.reset();

		expect(get(connection).state).toBe('connecting');
		expect(get(connection).retryCount).toBe(0);
		expect(get(connection).lastError).toBeNull();

		await vi.advanceTimersByTimeAsync(5000);
		expect(reconnectSpy).not.toHaveBeenCalled();
	});
});
