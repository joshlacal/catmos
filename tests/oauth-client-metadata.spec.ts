/**
 * `static/oauth-client-metadata.json` is the Catmos OAuth client document. An authorization
 * server refuses a request (`invalid_scope`) for any scope the document does not declare, and
 * it matches the declared strings exactly: a broader declared scope does not cover a narrower
 * requested one.
 *
 * Two mailbox Space scopes have to be declared while sessions created before invite links
 * still exist. The gateway re-requests the scopes a session already holds when that session
 * upgrades, so a session that holds the pre-invite-link form sends both forms in one request,
 * and a browser still running a cached older bundle sends only the older form.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '../src/lib/labyrinth-ui.ts';

const INVITE_LINK_COLLECTION = '&collection=blue.catbird.labyrinth.inviteLinkSecret';

const metadata = JSON.parse(
	readFileSync(new URL('../static/oauth-client-metadata.json', import.meta.url), 'utf8')
) as { scope: string };
const declared = metadata.scope.split(' ');

function mailboxScope(): string {
	const scope = REQUIRED_LABYRINTH_OAUTH_SCOPES.find((s) =>
		s.startsWith('space:blue.catbird.labyrinth.mailbox?')
	);
	assert.ok(scope, 'the client requires a mailbox Space scope');
	return scope;
}

describe('OAuth client metadata', () => {
	it('declares every scope the client asks for, byte for byte', () => {
		for (const scope of REQUIRED_LABYRINTH_OAUTH_SCOPES) {
			assert.ok(declared.includes(scope), `client metadata does not declare ${scope}`);
		}
	});

	it('still declares the mailbox scope that sessions from before invite links hold', () => {
		const current = mailboxScope();
		assert.ok(current.includes(INVITE_LINK_COLLECTION));
		const beforeInviteLinks = current.replace(INVITE_LINK_COLLECTION, '');
		assert.notEqual(beforeInviteLinks, current);
		assert.ok(
			declared.includes(beforeInviteLinks),
			'client metadata must keep declaring the pre-invite-link mailbox scope'
		);
	});

	it('declares no scope twice and has no empty entries', () => {
		assert.equal(new Set(declared).size, declared.length);
		assert.ok(declared.every((scope) => scope.length > 0));
	});
});
