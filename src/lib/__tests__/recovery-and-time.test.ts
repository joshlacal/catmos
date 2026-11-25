import { describe, expect, it } from 'vitest';
import { recoveryLabel, recoveryNotice, type RecoveryCategory } from '$lib/recovery';
import { quarantineReasonCopy } from '$lib/stores/quarantine';
import { resolveProfileName } from '$lib/stores/profiles';
import {
	formatClockTime,
	formatDayDivider,
	formatDuration,
	formatSidebarTime,
	isSameCalendarDay
} from '$lib/utils/time';

describe('recovery classification and copy hygiene', () => {
	it('decodes explicit backend markers and heuristic errors across all categories', () => {
		expect(recoveryNotice('catmos-recovery:reauthenticate:Token expired')).toEqual({
			category: 'reauthenticate',
			message: 'Token expired'
		});
		expect(recoveryNotice('catmos-recovery:rebind:Device rotated')).toEqual({
			category: 'rebind',
			message: 'Device rotated'
		});
		expect(recoveryNotice('catmos-recovery:rejoin:Epoch behind')).toEqual({
			category: 'rejoin',
			message: 'Epoch behind'
		});
		expect(recoveryNotice('catmos-recovery:access-ended:Removed from group')).toEqual({
			category: 'access-ended',
			message: 'Removed from group'
		});
		expect(recoveryNotice('catmos-recovery:retry:Temporary error')).toEqual({
			category: 'retry',
			message: 'Temporary error'
		});

		expect(recoveryNotice(new Error('HTTP 401 Unauthorized')).category).toBe('reauthenticate');
		expect(recoveryNotice(new Error('HTTP 403 Forbidden')).category).toBe('rebind');
		expect(recoveryNotice(new Error('Signer binding invalid')).category).toBe('rebind');
		expect(recoveryNotice(new Error('MLS epoch mismatch')).category).toBe('rejoin');
		expect(recoveryNotice(new Error('User is not a member')).category).toBe('access-ended');
		expect(recoveryNotice(new Error('Network reset')).category).toBe('retry');
	});

	it('emits zero em-dashes or spaced en-dashes in recovery and quarantine copy', () => {
		const categories: RecoveryCategory[] = [
			'retry',
			'reauthenticate',
			'rebind',
			'rejoin',
			'access-ended'
		];
		for (const cat of categories) {
			const label = recoveryLabel(cat);
			expect(label.length).toBeGreaterThan(0);
			expect(label).not.toMatch(/—| – /);
		}

		for (const reason of [
			'peer_bad_commit',
			'multi_peer_bad_commits',
			'repeated_framing_failures',
			'unknown_tag'
		]) {
			const copy = quarantineReasonCopy(reason);
			expect(copy).not.toMatch(/—| – /);
		}
	});

	it('resolves profile names without leaking raw full DIDs as primary labels', () => {
		const cache = new Map([
			['did:plc:alice', { did: 'did:plc:alice', handle: 'alice.bsky.social', displayName: 'Alice' }],
			['did:plc:bob', { did: 'did:plc:bob', handle: 'bob.bsky.social' }],
			['did:plc:rawonly1234567890abcdef', { did: 'did:plc:rawonly1234567890abcdef', handle: 'did:plc:rawonly1234567890abcdef' }]
		]);

		expect(resolveProfileName(cache, 'did:plc:alice')).toBe('Alice');
		expect(resolveProfileName(cache, 'did:plc:bob')).toBe('@bob.bsky.social');
		expect(resolveProfileName(cache, 'did:plc:rawonly1234567890abcdef')).toBe(
			'did:plc:rawonl...abcdef'
		);
	});
});

describe('time utilities', () => {
	const now = new Date(2026, 10, 25, 14, 30, 0); // Nov 25, 2026 14:30 local

	it('compares calendar days accurately', () => {
		const morning = new Date(2026, 10, 25, 8, 0, 0);
		const evening = new Date(2026, 10, 25, 23, 59, 0);
		const yesterday = new Date(2026, 10, 24, 18, 0, 0);

		expect(isSameCalendarDay(morning, evening)).toBe(true);
		expect(isSameCalendarDay(morning, yesterday)).toBe(false);
		expect(isSameCalendarDay(null, morning)).toBe(false);
	});

	it('formats clock, sidebar, and day divider timestamps cleanly with zero em-dashes', () => {
		const todayMorning = new Date(2026, 10, 25, 9, 15, 0);
		const yesterday = new Date(2026, 10, 24, 15, 0, 0);
		const threeDaysAgo = new Date(2026, 10, 22, 12, 0, 0);
		const earlierThisYear = new Date(2026, 4, 10, 12, 0, 0);
		const lastYear = new Date(2025, 4, 10, 12, 0, 0);

		expect(formatClockTime(todayMorning).length).toBeGreaterThan(0);
		expect(formatClockTime('not-a-date')).toBe('');

		expect(formatSidebarTime(todayMorning, now)).toBe(formatClockTime(todayMorning));
		expect(formatSidebarTime(yesterday, now)).toBe('Yesterday');
		expect(formatSidebarTime(threeDaysAgo, now).length).toBeGreaterThan(0);
		expect(formatSidebarTime(earlierThisYear, now)).toContain('10');
		expect(formatSidebarTime(lastYear, now)).toContain('2025');

		expect(formatDayDivider(todayMorning, now)).toBe('Today');
		expect(formatDayDivider(yesterday, now)).toBe('Yesterday');
		expect(formatDayDivider(lastYear, now)).toContain('2025');

		for (const out of [
			formatClockTime(todayMorning),
			formatSidebarTime(yesterday, now),
			formatSidebarTime(lastYear, now),
			formatDayDivider(earlierThisYear, now)
		]) {
			expect(out).not.toMatch(/—| – /);
		}
	});

	it('formats voice durations consistently', () => {
		expect(formatDuration(0)).toBe('0:00');
		expect(formatDuration(-500)).toBe('0:00');
		expect(formatDuration(Number.NaN)).toBe('0:00');
		expect(formatDuration(2400)).toBe('0:02');
		expect(formatDuration(65000)).toBe('1:05');
		expect(formatDuration(3661000)).toBe('1:01:01');
	});
});
