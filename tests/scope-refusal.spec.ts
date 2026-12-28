/**
 * DT-1 (desktop QA, Dec 2026): the Rust core's scope refusal reached the welcome screen as raw
 * text with the full scope list. Every shape of that refusal must become the sign-in-again state.
 */
import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
	containsScopeString,
	isScopeRefusal,
	SCOPE_REFUSAL_MESSAGE,
	userFacingError
} from '../src/lib/scope-refusal.ts';
import { enrollmentFailure, scopeRefusalAsSignInAgain } from '../src/lib/wasm.ts';

const DID = 'did:plc:abcdefghijklmnopqrstuvwx';

/** What Tauri IPC delivered on the desktop build (`MLSError::InsufficientPermissions` Display). */
const DESKTOP_REFUSAL =
	'Insufficient permissions: Re-authentication is required to grant ATProto Spaces backup permissions ' +
	'(space:blue.catbird.partridge.mailbox?action=create&action=delete&action=read&action=update, ' +
	'repo:blue.catbird.partridge.mailboxKeys?collection=blue.catbird.partridge.mailboxKeys&action=create, ' +
	'space:blue.catbird.chat.conversation?manage=true). Standard Bluesky DMs remain available.';

function assertNoScopeText(text: string | undefined): void {
	assert.ok(text, 'expected a message');
	assert.ok(!text.includes('space:'), `leaked space: in ${text}`);
	assert.ok(!text.includes('collection='), `leaked collection= in ${text}`);
	assert.ok(!containsScopeString(text), `leaked a scope string in ${text}`);
}

describe('scope refusal classification', () => {
	it('recognizes the desktop string, an Error and a message object', () => {
		assert.equal(isScopeRefusal(DESKTOP_REFUSAL), true);
		assert.equal(isScopeRefusal(new Error(DESKTOP_REFUSAL)), true);
		assert.equal(isScopeRefusal({ message: DESKTOP_REFUSAL }), true);
		assert.equal(isScopeRefusal('insufficient_permissions'), true);
	});

	it('leaves ordinary failures alone', () => {
		assert.equal(isScopeRefusal('network timeout'), false);
		assert.equal(isScopeRefusal(undefined), false);
		assert.equal(userFacingError('network timeout'), 'network timeout');
	});

	it('maps the exact desktop string to the sign-in-again state', () => {
		const result = enrollmentFailure(DID, DESKTOP_REFUSAL);
		assert.equal(result.state, 'blocked_scopes');
		assert.ok((result.missingScopes ?? []).length > 0, 're-authorize needs the scopes to ask for');
		assertNoScopeText(result.message);
	});

	it('maps a browser Error the same way', () => {
		const result = enrollmentFailure(DID, new Error(DESKTOP_REFUSAL));
		assert.equal(result.state, 'blocked_scopes');
		assertNoScopeText(result.message);
	});

	it('turns an error state carrying the refusal into blocked_scopes before it is published', () => {
		const result = scopeRefusalAsSignInAgain({
			did: DID,
			state: 'error',
			message: DESKTOP_REFUSAL
		});
		assert.equal(result.state, 'blocked_scopes');
		assert.equal(result.message, SCOPE_REFUSAL_MESSAGE);
		const other = { did: DID, state: 'error' as const, message: 'offline' };
		assert.equal(scopeRefusalAsSignInAgain(other), other);
	});

	it('never renders a scope string, even outside a refusal', () => {
		assertNoScopeText(userFacingError(DESKTOP_REFUSAL));
		assertNoScopeText(SCOPE_REFUSAL_MESSAGE);
		assertNoScopeText(
			userFacingError('grant failed for repo:x?collection=y', 'Could not load your chats.')
		);
		const generic = enrollmentFailure(DID, 'denied space:blue.catbird.x?action=read');
		assert.equal(generic.state, 'error');
		assertNoScopeText(generic.message);
	});
});
