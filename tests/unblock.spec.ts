import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import {
	BLOCK_COLLECTION,
	deleteBlockViaPdsExchange,
	extractBlockRecordKey,
	type PdsExchangeFn
} from '../src/lib/blocks.ts';

function jsonReply(body: unknown, status = 200) {
	return Promise.resolve({
		status,
		body: new TextEncoder().encode(JSON.stringify(body))
	});
}

describe('Unblock parity (ctl #212)', () => {
	it('published OAuth client metadata declares both block create and delete scopes', () => {
		const metadata = JSON.parse(
			readFileSync(new URL('../static/oauth/client-metadata.json', import.meta.url), 'utf8')
		) as { scope: string };
		const scopes = new Set(metadata.scope.split(/\s+/));
		assert.ok(scopes.has('repo:app.bsky.graph.block?action=create'));
		assert.ok(scopes.has('repo:app.bsky.graph.block?action=delete'));
		assert.ok(scopes.has('rpc:*?aud=did:web:chat.catbird.blue%23atproto_mls'));
	});

	it('extractBlockRecordKey validates AT-URIs and rejects foreign collections', () => {
		assert.equal(
			extractBlockRecordKey('at://did:plc:alice1234567890123456789/app.bsky.graph.block/3kxyz123'),
			'3kxyz123'
		);
		assert.throws(
			() => extractBlockRecordKey('at://did:plc:alice/app.bsky.feed.post/3kxyz123'),
			/Invalid block record URI/
		);
		assert.throws(
			() => extractBlockRecordKey('https://bsky.app/profile/alice'),
			/Invalid block record URI/
		);
	});

	it('deletes all matching block records across paginated listRecords pages', async () => {
		const calls: Array<{ method: string; path: string; body: unknown }> = [];
		const repoDid = 'did:plc:alice1234567890123456789';
		const bobDid = 'did:plc:bob123456789012345678901';
		const carolDid = 'did:plc:carol1234567890123456789';

		const exchange: PdsExchangeFn = async (method, path, body) => {
			const decodedBody = body ? JSON.parse(new TextDecoder().decode(body)) : null;
			calls.push({ method, path, body: decodedBody });

			if (method === 'GET' && path.startsWith('/xrpc/com.atproto.repo.listRecords?')) {
				const cursor = new URL(`https://pds.test${path}`).searchParams.get('cursor');
				if (!cursor) {
					return jsonReply({
						records: [
							{
								uri: `at://${repoDid}/${BLOCK_COLLECTION}/3kaaa111`,
								value: { subject: bobDid }
							},
							{
								uri: `at://${repoDid}/${BLOCK_COLLECTION}/3kbbb222`,
								value: { subject: carolDid }
							}
						],
						cursor: 'page-2'
					});
				}
				return jsonReply({
					records: [
						{
							uri: `at://${repoDid}/${BLOCK_COLLECTION}/3kccc333`,
							value: { subject: `${bobDid}#old-device` }
						}
					]
				});
			}

			if (method === 'POST' && path === '/xrpc/com.atproto.repo.deleteRecord') {
				return jsonReply({});
			}

			return jsonReply({ error: 'NotFound' }, 404);
		};

		const deleted = await deleteBlockViaPdsExchange(repoDid, `${bobDid}#dev-1`, exchange);
		assert.equal(deleted, 2);

		const deletes = calls.filter((c) => c.method === 'POST');
		assert.deepEqual(
			deletes.map((c) => c.body),
			[
				{ repo: repoDid, collection: BLOCK_COLLECTION, rkey: '3kaaa111' },
				{ repo: repoDid, collection: BLOCK_COLLECTION, rkey: '3kccc333' }
			]
		);
	});

	it('returns 0 without calling deleteRecord when target is not blocked', async () => {
		let deleteCalls = 0;
		const exchange: PdsExchangeFn = async (method) => {
			if (method === 'POST') deleteCalls += 1;
			return jsonReply({ records: [] });
		};
		const deleted = await deleteBlockViaPdsExchange(
			'did:plc:alice1234567890123456789',
			'did:plc:bob123456789012345678901',
			exchange
		);
		assert.equal(deleted, 0);
		assert.equal(deleteCalls, 0);
	});

	it('surfaces re-sign-in guidance on HTTP 403 insufficient delete scope', async () => {
		const repoDid = 'did:plc:alice1234567890123456789';
		const bobDid = 'did:plc:bob123456789012345678901';
		const exchange: PdsExchangeFn = async (method) => {
			if (method === 'GET') {
				return jsonReply({
					records: [
						{
							uri: `at://${repoDid}/${BLOCK_COLLECTION}/3kaaa111`,
							value: { subject: bobDid }
						}
					]
				});
			}
			return jsonReply({ error: 'Forbidden', message: 'ScopeMissing' }, 403);
		};

		await assert.rejects(
			() => deleteBlockViaPdsExchange(repoDid, bobDid, exchange),
			/sign out and sign back in/
		);
	});
});
