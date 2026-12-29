import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
	backupCreationBlockedMessage,
	cleanRecoveryCode,
	computePlan,
	deepLinkPlan,
	isClassified,
	formatPairingCode,
	formatRecoveryCode,
	groupRecoveryCode,
	hostFromMessage,
	isBlockedState,
	isChatReady,
	nextStep,
	recoveryFileName,
	recoveryFileText,
	resolveStartStep
} from '../src/lib/components/welcome/welcome-flow.ts';

const CODE = 'ABCD2345EFGH6789JKLMNPQRSTUVWXYZ23456789';

describe('welcome plan', () => {
	it('first device offers protect before done', () => {
		assert.deepEqual(computePlan({ state: 'active', protected: false }), [
			'hello',
			'people',
			'protect',
			'done'
		]);
	});
	it('protected account skips protect', () => {
		assert.deepEqual(computePlan({ state: 'active', protected: true }), [
			'hello',
			'people',
			'done'
		]);
	});
	it('needs_restore restores before finding people', () => {
		assert.deepEqual(computePlan({ state: 'needs_restore' }), [
			'hello',
			'restore',
			'people',
			'done'
		]);
	});
	it('resolves requested start step only when in plan', () => {
		const plan = computePlan({ state: 'active' });
		assert.equal(resolveStartStep(plan, 'protect'), 'protect');
		assert.equal(resolveStartStep(plan, 'restore'), 'hello');
		assert.equal(resolveStartStep(plan, null), 'hello');
	});
	it('nextStep advances and clamps', () => {
		const plan = computePlan({ state: 'active' });
		assert.equal(nextStep(plan, 'hello'), 'people');
		assert.equal(nextStep(plan, 'done'), 'done');
	});
});

describe('state predicates', () => {
	it('isChatReady', () => {
		assert.equal(isChatReady({ state: 'active' }), true);
		assert.equal(isChatReady({ state: 'record_pending' }), true);
		assert.equal(isChatReady({ state: 'needs_restore' }), false);
	});
	it('isBlockedState', () => {
		assert.equal(isBlockedState({ state: 'blocked_spaces' }), true);
		assert.equal(isBlockedState({ state: 'blocked_scopes' }), true);
		assert.equal(isBlockedState({ state: 'error' }), true);
		assert.equal(isBlockedState({ state: 'active' }), false);
	});
});

describe('recovery code formatting', () => {
	it('groups 40 characters as 10 groups of 4', () => {
		const groups = groupRecoveryCode(CODE);
		assert.equal(groups.length, 10);
		assert.ok(groups.every((g) => g.length === 4));
		assert.equal(groups.join(''), CODE);
	});
	it('ignores spaces and dashes', () => {
		assert.equal(cleanRecoveryCode('ABCD-2345 EFGH'), 'ABCD2345EFGH');
		assert.equal(formatRecoveryCode('ABCD2345EFGH'), 'ABCD 2345 EFGH');
	});
	it('strips legacy Group 1: through Group 10: prefixes with mixed case, spaces, and dashes', () => {
		const groups = groupRecoveryCode(CODE);
		const labeled = groups.map((g, i) => `Group ${i + 1}: ${g}`).join('\n');
		assert.equal(cleanRecoveryCode(labeled), CODE);

		const mixedLabeled = groups
			.map((g, i) => `${i % 2 === 0 ? 'group' : 'GROUP'}  ${i + 1} : ${g}`)
			.join(' - ');
		assert.equal(cleanRecoveryCode(mixedLabeled), CODE);

		assert.equal(cleanRecoveryCode('Group 1: ABCD-Group 2:2345\tgroup 10 : EFGH'), 'ABCD2345EFGH');
	});
	it('keeps a short tail group', () => {
		assert.deepEqual(groupRecoveryCode('ABCDEF'), ['ABCD', 'EF']);
	});
	it('file text carries the grouped code and account', () => {
		const text = recoveryFileText(CODE, 'alice.bsky.social');
		assert.ok(text.includes('@alice.bsky.social'));
		assert.ok(text.includes(formatRecoveryCode(CODE)));
		assert.ok(!/labyrinth/i.test(text));
	});
	it('file name is filesystem safe', () => {
		assert.equal(recoveryFileName('a/b c'), 'catbird-chat-recovery-code-a-b-c.txt');
	});
});

describe('misc formatting', () => {
	it('formats six-digit pairing codes', () => {
		assert.equal(formatPairingCode('123456'), '123 456');
		assert.equal(formatPairingCode('12'), '12');
	});
	it('finds a host in a message', () => {
		assert.equal(
			hostFromMessage('The server pds.example.social has no spaces'),
			'pds.example.social'
		);
		assert.equal(hostFromMessage('nothing here'), null);
		assert.equal(hostFromMessage(undefined), null);
	});
});

describe('welcome classification and guards', () => {
	it('is not classified while enrollment is still running', () => {
		for (const state of ['idle', 'checking', 'enrolling'] as const) {
			assert.equal(isClassified({ state }), false);
		}
		for (const state of [
			'active',
			'record_pending',
			'needs_restore',
			'blocked_spaces',
			'blocked_scopes',
			'error'
		] as const) {
			assert.equal(isClassified({ state }), true);
		}
	});
	it('refuses to create protection on a device that needs restore', () => {
		assert.ok(backupCreationBlockedMessage({ state: 'needs_restore' }));
		assert.equal(backupCreationBlockedMessage({ state: 'active' }), null);
	});
	it('step=protect deep link applies only to a ready, unprotected account', () => {
		assert.deepEqual(deepLinkPlan({ state: 'active', protected: false }, 'protect'), [
			'protect',
			'done'
		]);
		assert.equal(deepLinkPlan({ state: 'active', protected: true }, 'protect'), null);
		assert.equal(deepLinkPlan({ state: 'needs_restore' }, 'protect'), null);
		assert.equal(deepLinkPlan({ state: 'checking' }, 'protect'), null);
		assert.equal(deepLinkPlan({ state: 'active' }, 'restore'), null);
		assert.equal(deepLinkPlan({ state: 'active' }, null), null);
	});
});
