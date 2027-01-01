import assert from 'node:assert/strict';
import { afterEach, describe, it } from 'node:test';

import {
	__setWorkerFactoryForTests,
	getAllowedQrRelayOrigins,
	QR_RELAY_MAX_RESPONSE_BYTES,
	qrRendezvousAbortResponder,
	qrRendezvousCancelLogin,
	qrRendezvousConfirmHandoff,
	qrRendezvousPollLogin,
	qrRendezvousScanOffer,
	qrRendezvousStartLogin,
	readBoundedResponseBytes,
	validateQrChannelUrl,
	validateQrRelayBaseUrl
} from '../src/lib/wasm.ts';

const originalFetch = globalThis.fetch;

afterEach(async () => {
	globalThis.fetch = originalFetch;
	__setWorkerFactoryForTests(null);
	await qrRendezvousCancelLogin().catch(() => {});
	await qrRendezvousAbortResponder().catch(() => {});
});

function createMockQrWorker() {
	return {
		async qrRendezvousStart() {
			return new Uint8Array([1, 2, 3, 4]);
		},
		async qrRendezvousQrPayloadJson(channelUrl: string) {
			return JSON.stringify({
				v: 1,
				r: channelUrl,
				k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
			});
		},
		async qrRendezvousAcceptKemReply() {
			return '42';
		},
		async qrRendezvousFinishHandoff() {
			return {
				did: 'did:plc:alice0001',
				app_handoff: null
			};
		},
		async qrRendezvousCancelInitiator() {},
		async parseQrRendezvousPayload(qrJson: string) {
			return JSON.parse(qrJson);
		},
		async qrRendezvousScanOffer() {
			return {
				kemAcceptBytes: new Uint8Array([9, 8, 7]),
				checkCode: '42',
				deviceLabel: 'Test Device',
				requestedJkt: 'test-jkt'
			};
		},
		async qrRendezvousSealHandoff() {
			return new Uint8Array([5, 6, 7, 8]);
		},
		async qrRendezvousCancelResponder() {}
	};
}

function installMockQrWorker() {
	const mockWorker = createMockQrWorker();
	__setWorkerFactoryForTests(() => ({
		rawWorker: { terminate() {} },
		worker: mockWorker as never
	}));
	return mockWorker;
}

describe('QR rendezvous relay URL validation and isolated fetch transport', () => {
	it('populates the default allowlist from HOME_DS_URL and accepts valid allowlisted URLs', () => {
		const origins = getAllowedQrRelayOrigins();
		assert.deepEqual(origins, ['https://chat.catbird.blue']);

		const base = validateQrRelayBaseUrl('https://chat.catbird.blue/');
		assert.equal(base.baseUrl, 'https://chat.catbird.blue');
		assert.equal(base.origin, 'https://chat.catbird.blue');

		const channel = validateQrChannelUrl(
			'https://chat.catbird.blue/rendezvous/0123456789abcdef_ABC-123',
			origins,
			base.origin
		);
		assert.equal(channel, 'https://chat.catbird.blue/rendezvous/0123456789abcdef_ABC-123');
	});

	it('rejects HTTP schemes, non-allowlisted origins, /xrpc/ paths, userinfo, traversal, and origin mismatches', () => {
		const origins = ['https://chat.catbird.blue', 'https://relay.alt.example'];

		for (const badBase of [
			'http://chat.catbird.blue',
			'http://127.0.0.1:8080',
			'https://evil.example.com',
			'https://user:pass@chat.catbird.blue',
			'https://@chat.catbird.blue',
			'https://chat.catbird.blue/xrpc/blue.catbird.chat.sendMessage',
			'https://chat.catbird.blue/rendezvous/abc',
			'https://chat.catbird.blue?foo=1',
			'https://chat.catbird.blue#frag'
		]) {
			assert.throws(
				() => validateQrRelayBaseUrl(badBase, origins),
				`expected relay base ${badBase} to be rejected`
			);
		}

		for (const badChannel of [
			'http://chat.catbird.blue/rendezvous/abc123',
			'http://127.0.0.1:8080/rendezvous/abc123',
			'https://evil.example.com/rendezvous/abc123',
			'https://chat.catbird.blue/xrpc/blue.catbird.chat.getMessages',
			'https://chat.catbird.blue/xrpc/com.atproto.server.getServiceAuth',
			'https://user:pass@chat.catbird.blue/rendezvous/abc123',
			'https://@chat.catbird.blue/rendezvous/abc123',
			'https://chat.catbird.blue/rendezvous/',
			'https://chat.catbird.blue/rendezvous/..',
			'https://chat.catbird.blue/rendezvous/abc/../xrpc/foo',
			'https://chat.catbird.blue/foo/../rendezvous/abc123',
			'https://chat.catbird.blue/rendezvous/%2e%2e/xrpc/foo',
			'https://chat.catbird.blue/rendezvous/abc/extra',
			'https://chat.catbird.blue/rendezvous/abc123?redirect=https://evil.example',
			'https://chat.catbird.blue/rendezvous/abc123#frag'
		]) {
			assert.throws(
				() => validateQrChannelUrl(badChannel, origins, 'https://chat.catbird.blue'),
				`expected channel URL ${badChannel} to be rejected`
			);
		}

		// Mismatched created.url origin must be rejected even if both origins are allowlisted.
		assert.throws(() =>
			validateQrChannelUrl(
				'https://relay.alt.example/rendezvous/abc123',
				origins,
				'https://chat.catbird.blue'
			)
		);
	});

	it('rejects invalid relayUrl and QR channel URLs before issuing any fetch request', async () => {
		installMockQrWorker();

		let fetchCalls = 0;
		globalThis.fetch = (async () => {
			fetchCalls += 1;
			throw new Error('fetch must not be called for invalid URLs');
		}) as typeof fetch;

		await assert.rejects(() => qrRendezvousStartLogin('http://chat.catbird.blue'));
		await assert.rejects(() => qrRendezvousStartLogin('https://evil.example.com'));
		await assert.rejects(() => qrRendezvousStartLogin('https://user@chat.catbird.blue'));
		await assert.rejects(() =>
			qrRendezvousScanOffer(
				JSON.stringify({
					v: 1,
					r: 'https://chat.catbird.blue/xrpc/com.atproto.server.getServiceAuth',
					k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
				})
			)
		);
		await assert.rejects(() =>
			qrRendezvousScanOffer(
				JSON.stringify({
					v: 1,
					r: 'https://evil.example.com/rendezvous/abc123',
					k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
				})
			)
		);
		await assert.rejects(() =>
			qrRendezvousScanOffer(
				JSON.stringify({
					v: 1,
					r: 'https://chat.catbird.blue/rendezvous/abc/../xrpc/foo',
					k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
				})
			)
		);
		assert.equal(fetchCalls, 0, 'no network request may be sent for rejected URLs');
	});

	it('rejects mismatched created.url origins and HTTP 302 redirects from the relay', async () => {
		installMockQrWorker();

		globalThis.fetch = (async () =>
			new Response(
				JSON.stringify({
					id: 'abc123',
					url: 'https://evil.example.com/rendezvous/abc123',
					expires_in: 180,
					etag: '"1"'
				}),
				{ status: 201, headers: { 'Content-Type': 'application/json' } }
			)) as typeof fetch;

		await assert.rejects(() => qrRendezvousStartLogin(), /allowlist|origin/i);

		globalThis.fetch = (async () =>
			new Response(null, {
				status: 302,
				headers: { Location: 'https://evil.example.com/xrpc/stolen' }
			})) as typeof fetch;

		await assert.rejects(() => qrRendezvousStartLogin(), /redirect/i);
	});

	it('passes redirect: error and credentials: omit on all QR fetch calls and completes full flow', async () => {
		installMockQrWorker();

		const recordedCalls: Array<{ url: string; init: RequestInit | undefined }> = [];
		let pollStep = 0;

		globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
			const url = typeof input === 'string' ? input : input.toString();
			recordedCalls.push({ url, init });
			const method = (init?.method ?? 'GET').toUpperCase();

			if (method === 'POST' && url === 'https://chat.catbird.blue/rendezvous') {
				return new Response(
					JSON.stringify({
						id: 'chan_42',
						url: 'https://chat.catbird.blue/rendezvous/chan_42',
						expires_in: 180,
						etag: '"1"'
					}),
					{ status: 201, headers: { 'Content-Type': 'application/json' } }
				);
			}
			if (method === 'GET' && url === 'https://chat.catbird.blue/rendezvous/chan_42') {
				pollStep += 1;
				if (pollStep === 1) {
					return new Response(null, { status: 304, headers: { etag: '"1"' } });
				}
				if (pollStep === 2) {
					return new Response(new Uint8Array([10, 20, 30]), {
						status: 200,
						headers: { etag: '"2"' }
					});
				}
				if (pollStep === 3) {
					return new Response(new Uint8Array([40, 50, 60]), {
						status: 200,
						headers: { etag: '"3"' }
					});
				}
				// Responder GET offer
				return new Response(new Uint8Array([1, 2, 3, 4]), {
					status: 200,
					headers: { etag: '"1"' }
				});
			}
			if (method === 'PUT' || method === 'DELETE') {
				return new Response(null, { status: 200 });
			}
			throw new Error(`Unexpected fetch: ${method} ${url}`);
		}) as typeof fetch;

		const started = await qrRendezvousStartLogin();
		assert.equal(started.channelUrl, 'https://chat.catbird.blue/rendezvous/chan_42');

		const waiting = await qrRendezvousPollLogin();
		assert.equal(waiting.stage, 'waiting');

		const checkCode = await qrRendezvousPollLogin();
		assert.equal(checkCode.stage, 'check_code');
		assert.equal(checkCode.checkCode, '42');

		const finished = await qrRendezvousPollLogin();
		assert.equal(finished.stage, 'oauth_required');
		assert.equal(finished.did, 'did:plc:alice0001');

		const scanned = await qrRendezvousScanOffer(started.qrJson);
		assert.equal(scanned.checkCode, '42');

		const confirmed = await qrRendezvousConfirmHandoff('did:plc:alice0001', '42');
		assert.equal(confirmed.channelUrl, 'https://chat.catbird.blue/rendezvous/chan_42');

		assert.ok(recordedCalls.length >= 6);
		for (const call of recordedCalls) {
			assert.equal(call.init?.redirect, 'error', `expected redirect: error on ${call.url}`);
			assert.equal(call.init?.credentials, 'omit', `expected credentials: omit on ${call.url}`);
		}
	});

	it('rejects response bodies that exceed the byte limit via Content-Length or streaming reader', async () => {
		// 1) Content-Length header over limit.
		const overContentLength = new Response(new Uint8Array(10), {
			status: 200,
			headers: { 'Content-Length': String(QR_RELAY_MAX_RESPONSE_BYTES + 1) }
		});
		await assert.rejects(() => readBoundedResponseBytes(overContentLength), /limit/i);

		// 2) Streaming ReadableStream without Content-Length exceeding a small limit.
		let canceled = false;
		const stream = new ReadableStream<Uint8Array>({
			pull(controller) {
				controller.enqueue(new Uint8Array(40));
			},
			cancel() {
				canceled = true;
			}
		});
		const streamingResp = new Response(stream, { status: 200 });
		await assert.rejects(() => readBoundedResponseBytes(streamingResp, 64), /limit/i);
		assert.equal(canceled, true, 'oversized stream must be canceled promptly');

		// 3) End-to-end rejection inside qrRendezvousScanOffer when relay returns oversized frame.
		installMockQrWorker();
		globalThis.fetch = (async () =>
			new Response(new Uint8Array(QR_RELAY_MAX_RESPONSE_BYTES + 1), {
				status: 200
			})) as typeof fetch;

		await assert.rejects(
			() =>
				qrRendezvousScanOffer(
					JSON.stringify({
						v: 1,
						r: 'https://chat.catbird.blue/rendezvous/chan_oversized',
						k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
					})
				),
			/limit/i
		);
	});
});
