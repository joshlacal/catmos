import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
	chatErrorCode,
	describeCreateConversationError,
	describeInviteLinkError
} from '../src/lib/chat-errors.ts';
import { WASM_TRAP_MESSAGE } from '../src/lib/wasm-recovery.ts';

const POLICY_503 =
	'Internal error: POST blue.catbird.chat.createConversation returned HTTP 503: {"error":"RelationshipPolicyUnavailable","message":"RelationshipPolicyUnavailable"}';

describe('chat delivery service refusals', () => {
	it('finds the protocol code in HTTP and direct WASM/Tauri refusals', () => {
		assert.equal(chatErrorCode(new Error(POLICY_503)), 'RelationshipPolicyUnavailable');
		assert.equal(chatErrorCode(POLICY_503), 'RelationshipPolicyUnavailable');
		assert.equal(
			chatErrorCode(new Error('Invalid state: MessagesDisabled')),
			'MessagesDisabled'
		);
		assert.equal(
			chatErrorCode(new Error('Internal error: DeviceLimitReached')),
			'DeviceLimitReached'
		);
		assert.equal(chatErrorCode(new Error('network down')), null);
		assert.equal(
			chatErrorCode(new Error('POST x returned HTTP 502: <html>Bad Gateway</html>')),
			null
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

		const deviceLimit = describeCreateConversationError(
			new Error('Invalid state: DeviceLimitReached'),
			'direct'
		);
		assert.equal(deviceLimit.code, 'DeviceLimitReached');
		assert.match(deviceLimit.message, /maximum number of active chat devices/);
		assert.match(
			describeInviteLinkError(new Error('Internal error: DeviceLimitReached')).message,
			/Backup settings/
		);
	});

	it('humanizes WASM traps and strips internal prefixes from unrecognised failures', () => {
		const trap = Object.assign(new Error('unreachable'), { name: 'RuntimeError' });
		assert.deepEqual(describeCreateConversationError(trap, 'direct'), {
			code: null,
			message: WASM_TRAP_MESSAGE,
			retryable: true
		});
		assert.deepEqual(describeInviteLinkError(new Error('panicked at src/lib.rs:42')), {
			code: null,
			message: WASM_TRAP_MESSAGE,
			retryable: true
		});

		assert.equal(
			describeCreateConversationError(new Error('Invalid state: key store locked'), 'group')
				.message,
			'key store locked'
		);
		assert.equal(
			describeCreateConversationError(undefined, 'group').message,
			'Could not create conversation.'
		);
		const unknown = describeCreateConversationError(
			new Error('POST x returned HTTP 400: {"error":"SomethingNew"}'),
			'direct'
		);
		assert.equal(unknown.code, 'SomethingNew');
		assert.equal(unknown.retryable, false);
	});
});
