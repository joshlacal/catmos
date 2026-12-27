import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
	chatErrorCode,
	describeChatError,
	describeCreateConversationError,
	describeInviteLinkError
} from '../src/lib/chat-errors.ts';
import { WASM_TRAP_MESSAGE } from '../src/lib/wasm-recovery.ts';

const POLICY_503 =
	'Internal error: POST blue.catbird.chat.createConversation returned HTTP 503: {"error":"RelationshipPolicyUnavailable","message":"RelationshipPolicyUnavailable"}';

describe('chat delivery service refusals', () => {
	it('finds the protocol code in a refused request', () => {
		assert.equal(chatErrorCode(new Error(POLICY_503)), 'RelationshipPolicyUnavailable');
		assert.equal(chatErrorCode(POLICY_503), 'RelationshipPolicyUnavailable');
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
	});

	it('keeps an unrecognised failure readable', () => {
		assert.equal(
			describeCreateConversationError(new Error('Internal error: key store locked'), 'group')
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
		assert.doesNotMatch(unknown.message, /HTTP|POST|\{|SomethingNew/);
	});

	it('never leaks raw HTTP, JSON, or Rust error text from describeChatError or describeInviteLinkError', () => {
		const rawHttp = new Error(
			'Internal error: POST blue.catbird.chat.redeemInviteLink returned HTTP 400: {"error":"UnmappedCode","message":"raw details"}'
		);
		const inviteDesc = describeInviteLinkError(rawHttp);
		assert.equal(inviteDesc.code, 'UnmappedCode');
		assert.equal(inviteDesc.message, 'Could not complete this invite link action.');
		assert.doesNotMatch(inviteDesc.message, /HTTP|POST|Internal error|\{/);

		const createDesc = describeCreateConversationError(rawHttp, 'group');
		assert.equal(createDesc.message, 'Could not create conversation.');
		assert.doesNotMatch(createDesc.message, /HTTP|POST|Internal error|\{/);

		const rustPrefix = new Error('MLSError::StorageError: failed to read sqlite page 0xdeadbeef');
		const chatDesc = describeChatError(rustPrefix, 'Could not load messages.');
		assert.doesNotMatch(chatDesc.message, /MLSError|StorageError|0xdeadbeef/);

		const trapDesc = describeChatError(new WebAssembly.RuntimeError('unreachable'));
		assert.equal(trapDesc.code, 'WasmTrap');
		assert.equal(trapDesc.retryable, true);
		assert.equal(trapDesc.message, WASM_TRAP_MESSAGE);

		const networkDesc = describeChatError(new TypeError('Failed to fetch'));
		assert.equal(networkDesc.retryable, true);
		assert.match(networkDesc.message, /connection/i);

		const status503 = describeChatError(
			new Error('POST blue.catbird.chat.sendMessage returned HTTP 503: <html>Bad Gateway</html>')
		);
		assert.equal(status503.retryable, true);
		assert.doesNotMatch(status503.message, /HTTP|POST|<html>/);
	});
});
