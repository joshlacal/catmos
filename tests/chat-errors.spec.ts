import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
	chatErrorCode,
	describeCreateConversationError,
	describeInspectorError,
	describeInviteLinkError
} from '../src/lib/chat-errors.ts';

const POLICY_503 =
	'Internal error: POST blue.catbird.chat.createConversation returned HTTP 503: {"error":"RelationshipPolicyUnavailable","message":"RelationshipPolicyUnavailable"}';

function captureConsoleErrors(run: () => void): unknown[][] {
	const original = console.error;
	const calls: unknown[][] = [];
	console.error = (...args: unknown[]) => {
		calls.push(args);
	};
	try {
		run();
	} finally {
		console.error = original;
	}
	return calls;
}

describe('chat delivery service refusals', () => {
	it('finds the protocol code in a refused request', () => {
		assert.equal(chatErrorCode(new Error(POLICY_503)), 'RelationshipPolicyUnavailable');
		assert.equal(chatErrorCode(POLICY_503), 'RelationshipPolicyUnavailable');
		assert.equal(chatErrorCode(new Error('network down')), null);
		assert.equal(
			chatErrorCode(new Error('POST x returned HTTP 502: <html>Bad Gateway</html>')),
			null
		);
		assert.equal(
			chatErrorCode(new Error('LastAdminCannotLeave: promote another admin before leaving')),
			'LastAdminCannotLeave'
		);
	});

	it('explains an unanswered policy check as retryable, without the raw response', () => {
		const described = describeCreateConversationError(new Error(POLICY_503), 'direct');
		assert.equal(described.code, 'RelationshipPolicyUnavailable');
		assert.equal(described.retryable, true);
		assert.match(described.message, /Nothing was sent\. Try again in a moment\./);
		assert.doesNotMatch(described.message, /HTTP|POST|Internal error|\{/);
	});

	it('explains a refusal as final and words it for the conversation kind', () => {
		const error = new Error(
			'POST blue.catbird.chat.createConversation returned HTTP 403: {"error":"NotFollowedByRecipient"}'
		);
		const direct = describeCreateConversationError(error, 'direct');
		assert.equal(direct.retryable, false);
		assert.match(direct.message, /^This person only accepts/);
		assert.match(describeCreateConversationError(error, 'group').message, /^One of these people/);
	});

	it('returns safe plain-language fallback and logs unrecognized create-conversation errors', () => {
		const logs = captureConsoleErrors(() => {
			const locked = describeCreateConversationError(
				new Error('Internal error: key store locked'),
				'group'
			);
			assert.equal(locked.message, 'Could not create conversation.');
			assert.equal(locked.retryable, false);

			assert.equal(
				describeCreateConversationError(undefined, 'group').message,
				'Could not create conversation.'
			);

			const unknown = describeCreateConversationError(
				new Error('POST x returned HTTP 400: {"error":"SomethingNew"}'),
				'direct'
			);
			assert.equal(unknown.code, 'SomethingNew');
			assert.equal(unknown.message, 'Could not create conversation.');
			assert.equal(unknown.retryable, false);
		});

		assert.equal(logs.length, 2);
		assert.equal(logs[0][0], '[catmos] Unexpected runtime error:');
	});

	it('sanitizes raw TypeError and WASM errors in describeInviteLinkError while logging them', () => {
		const typeErr = new TypeError('w.listInviteLinks is not a function');
		const logs = captureConsoleErrors(() => {
			const described = describeInviteLinkError(typeErr);
			assert.equal(described.code, null);
			assert.equal(described.message, 'Could not complete this invite link action.');
			assert.equal(described.retryable, false);
			assert.doesNotMatch(described.message, /listInviteLinks|TypeError|function/);
		});

		assert.equal(logs.length, 1);
		assert.deepEqual(
			(logs[0][1] as { context: string; error: unknown }).context,
			'invite-link'
		);
		assert.equal((logs[0][1] as { error: unknown }).error, typeErr);

		const revoked = describeInviteLinkError(new Error('InviteLinkRevoked'));
		assert.equal(revoked.code, 'InviteLinkRevoked');
		assert.match(revoked.message, /revoked by a group admin/i);
	});

	it('sanitizes inspector and quarantine runtime errors without leaking WASM or Clean-Slate internals', () => {
		const lastAdmin = describeInspectorError(
			new Error('LastAdminCannotLeave: promote another admin before leaving')
		);
		assert.equal(lastAdmin.code, 'LastAdminCannotLeave');
		assert.match(lastAdmin.message, /last admin/i);

		const wasmPanic = new Error('RuntimeError: unreachable executed at wasm-function[42]');
		const cleanSlateStub = new Error('Member role promotion is not supported in Clean-Slate v1');
		const logs = captureConsoleErrors(() => {
			const panicResult = describeInspectorError(
				wasmPanic,
				'Could not reset this conversation.',
				'quarantine-manual-reset'
			);
			assert.equal(panicResult.message, 'Could not reset this conversation.');
			assert.doesNotMatch(panicResult.message, /unreachable|wasm|RuntimeError/i);

			const stubResult = describeInspectorError(
				cleanSlateStub,
				'Action could not be completed.',
				'inspector:promote'
			);
			assert.equal(stubResult.message, 'Action could not be completed.');
			assert.doesNotMatch(stubResult.message, /Clean-Slate|promotion/i);
		});

		assert.equal(logs.length, 2);
		assert.equal((logs[0][1] as { error: unknown }).error, wasmPanic);
		assert.equal((logs[1][1] as { error: unknown }).error, cleanSlateStub);
	});
});
