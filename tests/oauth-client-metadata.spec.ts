/**
 * `static/oauth-client-metadata.json` and `static/oauth/client-metadata.json` are the Catmos
 * OAuth client documents. An authorization server refuses a request (`invalid_scope`) for any
 * scope the document does not declare, and it matches declared strings exactly.
 *
 * After the clean-slate Partridge cutover, both metadata files must declare the exact
 * `blue.catbird.partridge.*` scopes (including `inviteLinkSecret` and full CRUD `mailboxKeys`)
 * and zero legacy `blue.catbird.labyrinth.*` scopes.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '../src/lib/labyrinth-ui.ts';

const INVITE_LINK_COLLECTION = '&collection=blue.catbird.partridge.inviteLinkSecret';

const METADATA_FILES = [
	'../static/oauth-client-metadata.json',
	'../static/oauth/client-metadata.json'
] as const;

function loadDeclaredScopes(relPath: string): string[] {
	const metadata = JSON.parse(readFileSync(new URL(relPath, import.meta.url), 'utf8')) as {
		scope: string;
	};
	return metadata.scope.split(' ');
}

function mailboxScope(): string {
	const scope = REQUIRED_LABYRINTH_OAUTH_SCOPES.find((s) =>
		s.startsWith('space:blue.catbird.partridge.mailbox?')
	);
	assert.ok(scope, 'the client requires a Partridge mailbox Space scope');
	return scope;
}

describe('OAuth client metadata (Partridge cutover)', () => {
	for (const relPath of METADATA_FILES) {
		const declared = loadDeclaredScopes(relPath);

		it(`${relPath} declares every required Partridge scope, byte for byte`, () => {
			for (const scope of REQUIRED_LABYRINTH_OAUTH_SCOPES) {
				assert.ok(declared.includes(scope), `${relPath} does not declare ${scope}`);
			}
			assert.ok(
				mailboxScope().includes(INVITE_LINK_COLLECTION),
				'mailbox scope must include blue.catbird.partridge.inviteLinkSecret'
			);
			assert.ok(
				declared.includes('repo:blue.catbird.partridge.mailboxKeys'),
				`${relPath} must declare full CRUD repo:blue.catbird.partridge.mailboxKeys`
			);
		});

		it(`${relPath} declares zero legacy blue.catbird.labyrinth.* scopes`, () => {
			const legacy = declared.filter((scope) => scope.includes('blue.catbird.labyrinth.'));
			assert.deepEqual(legacy, []);
		});

		it(`${relPath} declares no scope twice and has no empty entries`, () => {
			assert.equal(new Set(declared).size, declared.length);
			assert.ok(declared.every((scope) => scope.length > 0));
		});
	}
});
