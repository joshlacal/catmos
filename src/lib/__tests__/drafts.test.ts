import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { drafts } from '$lib/stores/drafts';

describe('drafts store', () => {
	beforeEach(() => {
		vi.useFakeTimers();
		localStorage.clear();
		sessionStorage.clear();
		drafts.reset();
	});

	afterEach(() => {
		drafts.reset();
		vi.useRealTimers();
	});

	it('returns newly typed drafts immediately before the 500ms storage debounce flushes', () => {
		drafts.setActiveDid('did:plc:alice');
		drafts.setDraft('convo-1', 'Quick note before switching');

		// Immediate in-memory availability (0ms elapsed)
		expect(drafts.getDraft('convo-1')).toBe('Quick note before switching');
		expect(drafts.hasDraft('convo-1')).toBe(true);

		// Not written to sessionStorage yet before 500ms
		expect(sessionStorage.getItem('catmos-drafts:did:plc:alice')).toBeNull();

		// Flushed after 500ms
		vi.advanceTimersByTime(500);
		const raw = sessionStorage.getItem('catmos-drafts:did:plc:alice');
		expect(raw).not.toBeNull();
		expect(JSON.parse(raw!)).toEqual([['convo-1', 'Quick note before switching']]);
	});

	it('isolates drafts per account DID', () => {
		drafts.setActiveDid('did:plc:alice');
		drafts.setDraft('convo-shared', 'Alice private draft');

		// Switching DID flushes Alice and loads Bob's empty bucket
		drafts.setActiveDid('did:plc:bob');
		expect(drafts.getDraft('convo-shared')).toBe('');
		expect(drafts.hasDraft('convo-shared')).toBe(false);

		drafts.setDraft('convo-shared', 'Bob draft');
		vi.advanceTimersByTime(500);

		// Switching back restores Alice's draft
		drafts.setActiveDid('did:plc:alice');
		expect(drafts.getDraft('convo-shared')).toBe('Alice private draft');
	});

	it('clears individual drafts and wipes session storage on reset', () => {
		drafts.setActiveDid('did:plc:alice');
		drafts.setDraft('c1', 'hello');
		drafts.setDraft('c2', 'world');
		vi.advanceTimersByTime(500);

		drafts.clearDraft('c1');
		expect(drafts.getDraft('c1')).toBe('');
		expect(drafts.getDraft('c2')).toBe('world');

		drafts.reset();
		expect(drafts.getDraft('c2')).toBe('');
		expect(sessionStorage.getItem('catmos-drafts:did:plc:alice')).toBeNull();
	});
});
