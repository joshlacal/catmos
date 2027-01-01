import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import { setMlsOptedInForDid } from '../src/lib/labyrinth-ui.ts';
import {
	buildPartridgeEpochRoot,
	buildSiblingLeafApprovalTranscript,
	clearPendingQrHandoff,
	computeDeviceKeyId,
	consumePendingQrHandoffForDid,
	deriveProvisionalDeviceIdentity,
	doesDeviceMatchRequestedJkt,
	extractApprovalSignature,
	findMatchingPendingDeviceForOffer,
	isBackupUnlockedForHandoff,
	isCompletePartridgeAppHandoff,
	peekPendingQrHandoff,
	PENDING_QR_HANDOFF_STORAGE_KEY,
	PENDING_QR_HANDOFF_TTL_MS,
	storePendingQrHandoff,
	type PartridgeAppHandoffPayload
} from '../src/lib/qr-handoff.ts';
import {
	__setWorkerFactoryForTests,
	applyPendingQrHandoff,
	cancelLogin,
	qrRendezvousAbortResponder,
	qrRendezvousCancelLogin,
	qrRendezvousConfirmHandoff,
	qrRendezvousPollLogin,
	qrRendezvousScanOffer,
	qrRendezvousStartLogin
} from '../src/lib/wasm.ts';
import {
	inspectQrHandoffEnvelope,
	inspectQrHandoffWrappingKey,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');

interface TrackingStorage extends Storage {
	readonly setItemCalls: Array<{ key: string; value: string }>;
}

function createTrackingStorage(): TrackingStorage {
	const map = new Map<string, string>();
	const setItemCalls: Array<{ key: string; value: string }> = [];
	return {
		get length() {
			return map.size;
		},
		get setItemCalls() {
			return setItemCalls;
		},
		clear() {
			map.clear();
		},
		getItem(key: string) {
			return map.get(key) ?? null;
		},
		key(index: number) {
			return Array.from(map.keys())[index] ?? null;
		},
		removeItem(key: string) {
			map.delete(key);
		},
		setItem(key: string, value: string) {
			setItemCalls.push({ key, value: String(value) });
			map.set(key, String(value));
		}
	};
}

const SAMPLE_HANDOFF: PartridgeAppHandoffPayload = {
	partridge_epoch_root: 'eyJ2IjoxLCJlcG9jaFNlcSI6NDJ9',
	sibling_approve_sig: 'c2lnbmF0dXJlLWJ5dGVzLXYx',
	sibling_leaf_cert_json: JSON.stringify({
		$type: 'blue.catbird.chat.defs#siblingLeafApproval',
		actorDid: 'did:plc:alice0000000000000000001',
		targetDeviceId: '11111111-1111-4111-8111-111111111111',
		signature: { $bytes: 'c2lnbmF0dXJlLWJ5dGVzLXYx' }
	})
};

const originalSessionStorage = globalThis.sessionStorage;
const originalLocalStorage = globalThis.localStorage;
const originalFetch = globalThis.fetch;

afterEach(async () => {
	await clearPendingQrHandoff();
	resetKeyStoreMemoryFallbackForTests();
	__setWorkerFactoryForTests(null);
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: originalSessionStorage,
		configurable: true,
		writable: true
	});
	Object.defineProperty(globalThis, 'localStorage', {
		value: originalLocalStorage,
		configurable: true,
		writable: true
	});
	globalThis.fetch = originalFetch;
});

describe('QR backup handoff helpers and short-lived persistence', () => {
	it('derives deterministic RFC 4122 UUIDv4 provisional device identity bound to requestedJkt', async () => {
		const jktA = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
		const jktB = 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB';

		const idA1 = await deriveProvisionalDeviceIdentity(jktA);
		const idA2 = await deriveProvisionalDeviceIdentity(jktA);
		const idB = await deriveProvisionalDeviceIdentity(jktB);

		const uuidV4Re = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
		assert.match(idA1.deviceId, uuidV4Re);
		assert.equal(idA1.deviceId, idA2.deviceId);
		assert.equal(idA1.signaturePublicKey.length, 32);
		assert.notEqual(idA1.deviceId, idB.deviceId);
		assert.notDeepEqual(idA1.signaturePublicKey, idB.signaturePublicKey);
	});

	it('validates unlocked backup state and complete PartridgeAppHandoff payloads', () => {
		assert.equal(
			isBackupUnlockedForHandoff({ backup_enabled: true, archive_established: true }, false),
			true
		);
		assert.equal(
			isBackupUnlockedForHandoff({ backup_enabled: true, archive_established: false }, false),
			false
		);
		assert.equal(
			isBackupUnlockedForHandoff({ backup_enabled: false, archive_established: true }, false),
			false
		);
		assert.equal(
			isBackupUnlockedForHandoff({ backup_enabled: true, archive_established: true }, true),
			false
		);
		assert.equal(
			isBackupUnlockedForHandoff(
				{
					backup_enabled: true,
					archive_established: true,
					current_device_id: 'dev-1',
					pending_device_ids: ['dev-1']
				},
				false
			),
			false
		);

		assert.equal(isCompletePartridgeAppHandoff(SAMPLE_HANDOFF), true);
		assert.equal(
			isCompletePartridgeAppHandoff({ ...SAMPLE_HANDOFF, sibling_leaf_cert_json: '   ' }),
			false
		);
		assert.equal(isCompletePartridgeAppHandoff(null), false);
	});

	it('extracts approval signature and builds canonical partridge_epoch_root', async () => {
		const sig = await extractApprovalSignature(SAMPLE_HANDOFF.sibling_leaf_cert_json);
		assert.equal(sig, 'c2lnbmF0dXJlLWJ5dGVzLXYx');

		const root = buildPartridgeEpochRoot(
			{
				mailbox_space_uri:
					'at:space://did:plc:alice0000000000000000001/blue.catbird.partridge.mailbox/self',
				epoch_seq: 42
			},
			'jkt-provisional-123',
			'11111111-1111-4111-8111-111111111111'
		);
		assert.ok(root.length > 0);
		assert.doesNotMatch(root, /\s/);
		const decoded = JSON.parse(Buffer.from(root, 'base64url').toString('utf8')) as Record<
			string,
			unknown
		>;
		assert.equal(decoded.approverDeviceId, '11111111-1111-4111-8111-111111111111');
		assert.equal(decoded.requestedJkt, 'jkt-provisional-123');
	});

	it('seals web handoff under a non-extractable WebCrypto key (never writing sessionStorage/localStorage), enforces 10m TTL, and shreds on consume/mismatch/cancel/expiry', async () => {
		const session = createTrackingStorage();
		const local = createTrackingStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		// Seed a legacy plaintext sessionStorage entry to ensure it is actively scrubbed.
		session.setItem(PENDING_QR_HANDOFF_STORAGE_KEY, '{"legacy":"plaintext"}');
		session.setItemCalls.length = 0;

		const alice = 'did:plc:alice0000000000000000001';
		const bob = 'did:plc:bob000000000000000000002';
		const t0 = 1_700_000_000_000;

		assert.equal(PENDING_QR_HANDOFF_TTL_MS, 10 * 60 * 1000);

		const stored = await storePendingQrHandoff(alice, SAMPLE_HANDOFF, {
			isTauri: false,
			nowMs: t0
		});
		assert.ok(stored);

		// Regression invariant: browser NEVER writes decrypted handoff to sessionStorage or localStorage.
		assert.equal(session.setItemCalls.length, 0, 'must never write to sessionStorage');
		assert.equal(local.setItemCalls.length, 0, 'must never write to localStorage');
		assert.equal(session.length, 0, 'legacy sessionStorage entry must be scrubbed');
		assert.equal(local.length, 0, 'localStorage must remain empty');

		// Verify protected WebCrypto key custody: non-extractable AES-GCM key + ciphertext-only envelope.
		const kek = await inspectQrHandoffWrappingKey();
		assert.ok(kek, 'ephemeral wrapping key must exist in keystore');
		assert.equal(kek.extractable, false, 'wrapping key must be non-extractable');
		assert.equal(kek.algorithm.name, 'AES-GCM');
		await assert.rejects(
			() => crypto.subtle.exportKey('raw', kek),
			'non-extractable wrapping key must reject exportKey'
		);

		const envelope = await inspectQrHandoffEnvelope();
		assert.ok(envelope, 'encrypted envelope must exist in keystore');
		assert.equal(envelope.v, 1);
		assert.equal(envelope.iv.byteLength, 12);
		assert.ok(envelope.ciphertext.byteLength > 16);
		const envelopeText = new TextDecoder().decode(envelope.ciphertext);
		assert.ok(!envelopeText.includes(SAMPLE_HANDOFF.sibling_leaf_cert_json));
		assert.ok(!envelopeText.includes(SAMPLE_HANDOFF.partridge_epoch_root));
		assert.ok(!envelopeText.includes(SAMPLE_HANDOFF.sibling_approve_sig));
		assert.ok(!envelopeText.includes(alice));
		assert.ok(!JSON.stringify(envelope).includes(alice));

		// Matching DID consumes and shreds both envelope and wrapping key immediately
		const matched = await consumePendingQrHandoffForDid(alice, {
			isTauri: false,
			nowMs: t0 + 1000
		});
		assert.equal(matched.status, 'matched');
		if (matched.status === 'matched') {
			assert.equal(matched.handoff.did, alice);
			assert.equal(
				matched.handoff.appHandoff.sibling_leaf_cert_json,
				SAMPLE_HANDOFF.sibling_leaf_cert_json
			);
		}
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(session.setItemCalls.length, 0);
		assert.equal(local.setItemCalls.length, 0);
		assert.equal(
			(await consumePendingQrHandoffForDid(alice, { isTauri: false, nowMs: t0 + 2000 })).status,
			'none'
		);

		// Mismatched DID shreds immediately without decrypting
		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, nowMs: t0 });
		const mismatched = await consumePendingQrHandoffForDid(bob, {
			isTauri: false,
			nowMs: t0 + 1000
		});
		assert.equal(mismatched.status, 'did_mismatch');
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(session.setItemCalls.length, 0);

		// Expired handoff (>10 minutes) shreds immediately
		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, nowMs: t0 });
		assert.equal(
			await peekPendingQrHandoff({
				isTauri: false,
				nowMs: t0 + PENDING_QR_HANDOFF_TTL_MS + 1
			}),
			null
		);
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(session.setItemCalls.length, 0);
	});

	it('stores desktop (Tauri) handoff in process memory only without touching sessionStorage or localStorage', async () => {
		const session = createTrackingStorage();
		const local = createTrackingStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const t0 = 1_700_000_000_000;

		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: true, nowMs: t0 });
		assert.equal(
			session.setItemCalls.length,
			0,
			'desktop handoff must not write to sessionStorage'
		);
		assert.equal(local.setItemCalls.length, 0, 'desktop handoff must not write to localStorage');

		const res = await consumePendingQrHandoffForDid(alice, {
			isTauri: true,
			nowMs: t0 + 5_000
		});
		assert.equal(res.status, 'matched');
		assert.equal(
			(await consumePendingQrHandoffForDid(alice, { isTauri: true, nowMs: t0 + 6_000 })).status,
			'none'
		);
	});
});

async function makeSignedSiblingCert(params: {
	accountDid: string;
	approverDeviceId: string;
	requesterDeviceId: string;
	requesterSigningPublicKey: Uint8Array;
	requesterAuthGeneration: number;
	issuedAt?: string;
}): Promise<string> {
	const keyPair = (await crypto.subtle.generateKey({ name: 'Ed25519' }, true, [
		'sign',
		'verify'
	])) as CryptoKeyPair;
	const approverPk = new Uint8Array(await crypto.subtle.exportKey('raw', keyPair.publicKey));
	const approverKeyIdHash = new Uint8Array(await crypto.subtle.digest('SHA-256', approverPk));
	const toB64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');
	const toB64Url = (bytes: Uint8Array) =>
		Buffer.from(bytes)
			.toString('base64')
			.replace(/\+/g, '-')
			.replace(/\//g, '_')
			.replace(/=+$/, '');
	const issuedAt = params.issuedAt ?? '2026-12-29T12:00:00.000Z';
	const transcript = buildSiblingLeafApprovalTranscript({
		requesterDid: params.accountDid,
		requesterDeviceId: params.requesterDeviceId,
		requesterSigningPublicKey: params.requesterSigningPublicKey,
		requesterAuthGeneration: params.requesterAuthGeneration,
		approverDeviceId: params.approverDeviceId,
		issuedAt
	});
	const sig = new Uint8Array(
		await crypto.subtle.sign('Ed25519', keyPair.privateKey, new Uint8Array(transcript))
	);
	return JSON.stringify({
		$type: 'blue.catbird.chat.defs#siblingLeafApproval',
		approverDeviceId: params.approverDeviceId,
		approverKeyId: toB64Url(approverKeyIdHash),
		approverSigningPublicKey: { $bytes: toB64(approverPk) },
		requesterDeviceId: params.requesterDeviceId,
		requesterSigningPublicKey: { $bytes: toB64(params.requesterSigningPublicKey) },
		requesterAuthGeneration: params.requesterAuthGeneration,
		issuedAt,
		signature: { $bytes: toB64(sig) }
	});
}

describe('Web WASM QR backup handoff flow (responder + post-OAuth initiator)', () => {
	it('verifies 2-digit check code first and performs zero listDevices, approveDevice, or signing calls on mismatch', async () => {
		const session = createTrackingStorage();
		const local = createTrackingStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const targetDeviceId = '22222222-2222-4222-8222-222222222222';
		const targetPk = new Uint8Array(32).fill(0x5a);
		setMlsOptedInForDid(alice, true);

		const fetchCalls: Array<{
			url: string;
			method: string;
			redirect?: RequestRedirect;
			credentials?: RequestCredentials;
		}> = [];
		let statusCalls = 0;
		let listDevicesCalls = 0;
		let approveDeviceCalls = 0;
		let signSiblingCalls = 0;
		let issuedCertCalls = 0;
		let sealCalls = 0;

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async () => ({ accountDid: alice, accountDidHash: 'hash-alice' }),
				labyrinthStatus: async () => {
					statusCalls += 1;
					return {
						backup_enabled: true,
						archive_established: true,
						mailbox_space_uri: `at:space://${alice}/blue.catbird.partridge.mailbox/self`,
						has_recovery_code: true,
						has_passkey_prf: false,
						epoch_seq: 7,
						active_device_ids: ['11111111-1111-4111-8111-111111111111'],
						current_device_id: '11111111-1111-4111-8111-111111111111'
					};
				},
				isDevicePendingApproval: async () => false,
				listRegisteredDevices: async () => {
					listDevicesCalls += 1;
					return [];
				},
				approveSiblingDevice: async () => {
					approveDeviceCalls += 1;
					return {};
				},
				approveSiblingDeviceWithKey: async () => {
					approveDeviceCalls += 1;
					return {};
				},
				signSiblingLeafApproval: async () => {
					signSiblingCalls += 1;
					return '';
				},
				issuedSiblingLeafApproval: async () => {
					issuedCertCalls += 1;
					return null;
				},
				parseQrRendezvousPayload: async (raw: string) => JSON.parse(raw),
				qrRendezvousScanOffer: async () => ({
					kemAcceptBytes: new Uint8Array([1, 2, 3]),
					checkCode: '47',
					requestedJkt: await computeDeviceKeyId(targetPk),
					deviceLabel: 'Catbird Chat Web (macOS)'
				}),
				qrRendezvousSealHandoff: async () => {
					sealCalls += 1;
					return new Uint8Array([9, 9, 9]);
				},
				qrRendezvousCancelResponder: async () => {}
			} as never,
			rawWorker: { terminate() {} }
		}));

		globalThis.fetch = (async (url: string | URL | Request, init?: RequestInit) => {
			fetchCalls.push({
				url: String(url),
				method: init?.method ?? 'GET',
				redirect: init?.redirect,
				credentials: init?.credentials
			});
			return new Response(new Uint8Array([1, 2]), { status: 200 });
		}) as typeof fetch;

		const qrPayload = JSON.stringify({
			v: 1,
			r: 'https://chat.catbird.blue/rendezvous/chan-mismatch',
			k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
		});

		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '99', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/did not match/
		);

		assert.equal(statusCalls, 0, 'mismatch must not read labyrinthStatus');
		assert.equal(listDevicesCalls, 0, 'mismatch must not call listRegisteredDevices');
		assert.equal(approveDeviceCalls, 0, 'mismatch must not call approveSiblingDevice');
		assert.equal(signSiblingCalls, 0, 'mismatch must not call signSiblingLeafApproval');
		assert.equal(issuedCertCalls, 0, 'mismatch must not call issuedSiblingLeafApproval');
		assert.equal(sealCalls, 0, 'mismatch must not seal handoff bundle');
		const deleteCall = fetchCalls.find(
			(c) => c.method === 'DELETE' && c.url === 'https://chat.catbird.blue/rendezvous/chan-mismatch'
		);
		assert.ok(deleteCall, 'mismatch must immediately DELETE the relay channel');
		assert.equal(deleteCall.redirect, 'error', 'DELETE cleanup must enforce redirect: error');
		assert.equal(deleteCall.credentials, 'omit', 'DELETE cleanup must enforce credentials: omit');
	});

	it('cross-client parity: handles matching device, different device, stale status, missing status, cancelled flow, and isolated relay cleanup on all error paths', async () => {
		const session = createTrackingStorage();
		const local = createTrackingStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const approverDeviceId = '11111111-1111-4111-8111-111111111111';
		const targetDeviceId = '22222222-2222-4222-8222-222222222222';
		const otherDeviceId = '33333333-3333-4333-8333-333333333333';
		const targetPk = new Uint8Array(32).fill(0x3b);
		const otherPk = new Uint8Array(32).fill(0xaa);
		const rotatedPk = new Uint8Array(32).fill(0x7c);
		const targetJkt = await computeDeviceKeyId(targetPk);
		const otherJkt = await computeDeviceKeyId(otherPk);
		setMlsOptedInForDid(alice, true);

		const validCert = await makeSignedSiblingCert({
			accountDid: alice,
			approverDeviceId,
			requesterDeviceId: targetDeviceId,
			requesterSigningPublicKey: targetPk,
			requesterAuthGeneration: 2
		});

		// Helper binding checks: matching device resolves uniquely; different offer challenge returns null.
		assert.equal(
			await doesDeviceMatchRequestedJkt(
				{ signature_public_key: targetPk, key_id: targetJkt },
				targetJkt
			),
			true
		);
		assert.equal(
			await doesDeviceMatchRequestedJkt(
				{ signature_public_key: targetPk, key_id: targetJkt },
				otherJkt
			),
			false
		);
		const matchedCandidate = await findMatchingPendingDeviceForOffer(
			[
				{
					device_id: approverDeviceId,
					signature_public_key: new Uint8Array(32).fill(0x11),
					auth_generation: 1,
					status: 'active',
					is_current_device: true
				},
				{
					device_id: otherDeviceId,
					signature_public_key: otherPk,
					key_id: otherJkt,
					auth_generation: 1,
					status: 'pending_approval'
				},
				{
					device_id: targetDeviceId,
					signature_public_key: targetPk,
					key_id: targetJkt,
					auth_generation: 2,
					status: 'pending_approval'
				}
			],
			targetJkt
		);
		assert.equal(matchedCandidate?.deviceId, targetDeviceId);
		assert.equal(
			await findMatchingPendingDeviceForOffer(
				[
					{
						device_id: targetDeviceId,
						signature_public_key: targetPk,
						key_id: targetJkt,
						auth_generation: 2,
						status: 'pending_approval'
					}
				],
				'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
			),
			null,
			'ordinary random challenge must not bind to an unrelated pending device'
		);

		const sealedBundles: Array<Record<string, unknown>> = [];
		const approvedTargets: Array<{
			deviceId: string;
			signaturePublicKey: number[];
			authGeneration: number;
		}> = [];
		let legacyIdOnlyApproveCalls = 0;
		const deleteCalls: Array<{
			url: string;
			redirect?: RequestRedirect;
			credentials?: RequestCredentials;
		}> = [];
		let signSiblingCalls = 0;
		let cancelResponderCalls = 0;
		let currentOfferJkt = targetJkt;
		let liveDevices: Array<Record<string, unknown>> = [];
		let approveError: Error | null = null;
		let sealError: Error | null = null;
		let putStatus = 200;
		let issuedCert: string | null = validCert;
		let statusQueue: Array<Record<string, unknown> | null> = [];
		let pendingApprovalFlag = false;

		// Real catbird-mls-web LabyrinthBackupStatus shape: does NOT include `current_device_id`.
		const defaultStatus = (epochSeq: number) => ({
			backup_enabled: true,
			archive_established: true,
			mailbox_space_uri: `at:space://${alice}/blue.catbird.partridge.mailbox/self`,
			has_recovery_code: true,
			has_passkey_prf: false,
			recovery_needs_attention: false,
			recovery_generation: 1,
			epoch_seq: epochSeq,
			active_device_ids: [approverDeviceId],
			recovery_method_stale: false,
			rotation_exclusions: [],
			pending_directory_epoch: null,
			directory_publication_stalled: false,
			directory_publication_retry_count: 0,
			directory_publication_error: null
		});

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async () => ({ accountDid: alice, accountDidHash: 'hash-alice' }),
				currentDeviceId: async () => approverDeviceId,
				labyrinthStatus: async () => {
					if (statusQueue.length > 0) {
						return statusQueue.shift() ?? null;
					}
					return defaultStatus(7);
				},
				isDevicePendingApproval: async () => pendingApprovalFlag,
				listRegisteredDevices: async () => liveDevices,
				approveSiblingDevice: async () => {
					legacyIdOnlyApproveCalls += 1;
					return defaultStatus(8);
				},
				approveSiblingDeviceWithKey: async (id: string, pk: Uint8Array, authGeneration: number) => {
					if (approveError) throw approveError;
					approvedTargets.push({
						deviceId: id,
						signaturePublicKey: Array.from(pk),
						authGeneration
					});
					return defaultStatus(8);
				},
				signSiblingLeafApproval: async () => {
					signSiblingCalls += 1;
					return '';
				},
				issuedSiblingLeafApproval: async () => issuedCert,
				parseQrRendezvousPayload: async (raw: string) => JSON.parse(raw),
				qrRendezvousScanOffer: async () => ({
					kemAcceptBytes: new Uint8Array([1, 2, 3]),
					checkCode: '47',
					requestedJkt: currentOfferJkt,
					deviceLabel: 'Catbird Chat Web (macOS)'
				}),
				qrRendezvousSealHandoff: async (_code: string, bundle: Record<string, unknown>) => {
					if (sealError) throw sealError;
					sealedBundles.push(bundle);
					return new Uint8Array([9, 9, 9]);
				},
				qrRendezvousCancelResponder: async () => {
					cancelResponderCalls += 1;
				}
			} as never,
			rawWorker: { terminate() {} }
		}));

		globalThis.fetch = (async (url: string | URL | Request, init?: RequestInit) => {
			if (init?.method === 'DELETE') {
				deleteCalls.push({
					url: String(url),
					redirect: init.redirect,
					credentials: init.credentials
				});
				return new Response(null, { status: 204 });
			}
			if (
				init?.method === 'PUT' &&
				init.headers &&
				(init.headers as Record<string, string>)['If-Match'] === '"2"'
			) {
				return new Response(new Uint8Array([1, 2]), { status: putStatus });
			}
			return new Response(new Uint8Array([1, 2]), { status: 200 });
		}) as typeof fetch;

		const qrPayload = JSON.stringify({
			v: 1,
			r: 'https://chat.catbird.blue/rendezvous/chan-1',
			k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
		});

		// 1. Ordinary pre-OAuth QR offer (random challenge, no targetDevice) succeeds independently.
		currentOfferJkt = 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
		await qrRendezvousScanOffer(qrPayload);
		const preOauth = await qrRendezvousConfirmHandoff(alice, '47');
		assert.equal(preOauth.handoffSent, false);
		assert.equal(sealedBundles[0]?.app_handoff, null);
		assert.equal(approvedTargets.length, 0);
		assert.equal(signSiblingCalls, 0);

		// 2. Matching device: offer requestedJkt matches targetPk, fresh post-approval epoch (8) is
		//    used in partridge_epoch_root alongside the offer's requestedJkt (not target UUID).
		currentOfferJkt = targetJkt;
		statusQueue = [defaultStatus(7), defaultStatus(8)];
		liveDevices = [
			{
				device_id: targetDeviceId,
				signature_public_key: Array.from(targetPk),
				key_id: targetJkt,
				auth_generation: 2,
				status: 'pending_approval'
			}
		];
		await qrRendezvousScanOffer(qrPayload);
		const liveRes = await qrRendezvousConfirmHandoff(alice, '47', {
			targetDevice: {
				deviceId: targetDeviceId,
				signaturePublicKey: targetPk,
				authGeneration: 2
			}
		});
		assert.equal(liveRes.handoffSent, true);
		const sealedHandoff = sealedBundles[1]?.app_handoff as PartridgeAppHandoffPayload;
		assert.ok(sealedHandoff, 'sealed bundle must carry verified app_handoff');
		const decodedEpochRoot = JSON.parse(
			Buffer.from(sealedHandoff.partridge_epoch_root, 'base64url').toString('utf8')
		) as Record<string, unknown>;
		assert.equal(decodedEpochRoot.epochSeq, 8, 'must use fresh post-approval epochSeq');
		assert.equal(
			decodedEpochRoot.requestedJkt,
			targetJkt,
			'must carry the offer requestedJkt (aligned with desktop)'
		);
		assert.equal(
			decodedEpochRoot.approverDeviceId,
			approverDeviceId,
			'must populate approverDeviceId from verified identity even when real web status omits current_device_id'
		);
		assert.equal(
			legacyIdOnlyApproveCalls,
			0,
			'QR approval must carry confirmed key and generation instead of calling ID-only approveSiblingDevice'
		);
		assert.deepEqual(approvedTargets, [
			{
				deviceId: targetDeviceId,
				signaturePublicKey: Array.from(targetPk),
				authGeneration: 2
			}
		]);
		assert.equal(signSiblingCalls, 0);

		// 3. Different device: offer is for otherJkt while targetDevice is targetDeviceId -> fails
		//    closed BEFORE approveSiblingDevice and cleans up via fetchQrRelay.
		currentOfferJkt = otherJkt;
		statusQueue = [defaultStatus(8)];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/does not match the QR offer's requesting device/
		);
		assert.equal(approvedTargets.length, 1, 'must not approve a different device');

		// 4. Stale status / unready backup: post-approval epoch regresses (8 -> 7) or device is pending approval -> fails closed before sealing.
		currentOfferJkt = targetJkt;
		statusQueue = [defaultStatus(8), defaultStatus(7)];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/stale/
		);

		pendingApprovalFlag = true;
		statusQueue = [defaultStatus(8)];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/not unlocked/
		);
		pendingApprovalFlag = false;

		// 5. Missing status (pre-approval null AND post-approval null) -> fails closed.
		statusQueue = [null];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/Backup status is unavailable/
		);

		statusQueue = [defaultStatus(8), null];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/Backup status is unavailable after approving/
		);

		// 6. Missing target from inventory or already-active target -> fail closed with ZERO
		//    approveSiblingDevice calls and clean up via fetchQrRelay.
		const approvalsBeforeMissingAndActive = approvedTargets.length;
		liveDevices = [];
		statusQueue = [defaultStatus(8)];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/no longer present in the device list/
		);
		assert.equal(
			approvedTargets.length,
			approvalsBeforeMissingAndActive,
			'missing target from inventory must result in zero approveSiblingDevice calls'
		);

		liveDevices = [
			{
				device_id: targetDeviceId,
				signature_public_key: Array.from(targetPk),
				key_id: targetJkt,
				auth_generation: 2,
				status: 'active',
				pending_approval: false
			}
		];
		statusQueue = [defaultStatus(8)];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/is not pending approval/
		);
		assert.equal(
			approvedTargets.length,
			approvalsBeforeMissingAndActive,
			'already-active target must result in zero approveSiblingDevice calls'
		);

		liveDevices = [
			{
				device_id: targetDeviceId,
				signature_public_key: Array.from(targetPk),
				key_id: targetJkt,
				auth_generation: 2,
				status: 'active',
				pending_approval: true
			}
		];
		statusQueue = [defaultStatus(8)];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/is not pending approval/
		);
		assert.equal(
			approvedTargets.length,
			approvalsBeforeMissingAndActive,
			'active target with stale pending_approval flag must result in zero approveSiblingDevice calls'
		);

		// 7. Key rotation, auth_generation change, DS/PDS failure, tampered cert -> fail closed.
		liveDevices = [
			{
				device_id: targetDeviceId,
				signature_public_key: Array.from(rotatedPk),
				key_id: await computeDeviceKeyId(rotatedPk),
				auth_generation: 2,
				status: 'pending_approval'
			}
		];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/signing public key changed/
		);
		assert.equal(
			approvedTargets.length,
			approvalsBeforeMissingAndActive,
			'key rotation must result in zero approveSiblingDevice calls'
		);

		liveDevices = [
			{
				device_id: targetDeviceId,
				signature_public_key: Array.from(targetPk),
				key_id: targetJkt,
				auth_generation: 3,
				status: 'pending_approval'
			}
		];
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/authGeneration/
		);
		assert.equal(
			approvedTargets.length,
			approvalsBeforeMissingAndActive,
			'auth_generation mismatch must result in zero approveSiblingDevice calls'
		);

		liveDevices = [
			{
				device_id: targetDeviceId,
				signature_public_key: Array.from(targetPk),
				key_id: targetJkt,
				auth_generation: 2,
				status: 'pending_approval'
			}
		];
		approveError = new Error('PDS blue.catbird.chat.device verification failed');
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/PDS/
		);
		approveError = null;

		const tamperedObj = JSON.parse(validCert) as Record<string, unknown>;
		const sigBytes = Buffer.from((tamperedObj.signature as { $bytes: string }).$bytes, 'base64');
		sigBytes[0] ^= 0xff;
		tamperedObj.signature = { $bytes: sigBytes.toString('base64') };
		issuedCert = JSON.stringify(tamperedObj);

		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(
			() =>
				qrRendezvousConfirmHandoff(alice, '47', {
					targetDevice: {
						deviceId: targetDeviceId,
						signaturePublicKey: targetPk,
						authGeneration: 2
					}
				}),
			/Ed25519 signature/
		);
		issuedCert = validCert;

		// 7. Seal failure and PUT failure both clean up via fetchQrRelay.
		sealError = new Error('simulated seal failure');
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(() => qrRendezvousConfirmHandoff(alice, '47'), /simulated seal failure/);
		sealError = null;

		putStatus = 502;
		await qrRendezvousScanOffer(qrPayload);
		await assert.rejects(() => qrRendezvousConfirmHandoff(alice, '47'), /HTTP 502/);
		putStatus = 200;

		// 8. Cancelled flow: abort responder cleans up via fetchQrRelay and prevents later confirm.
		const deletesBeforeAbort = deleteCalls.length;
		const cancelsBeforeAbort = cancelResponderCalls;
		await qrRendezvousScanOffer(qrPayload);
		await qrRendezvousAbortResponder();
		assert.equal(deleteCalls.length, deletesBeforeAbort + 1, 'abort must DELETE relay channel');
		assert.equal(
			cancelResponderCalls,
			cancelsBeforeAbort + 1,
			'abort must cancel worker responder'
		);
		await assert.rejects(
			() => qrRendezvousConfirmHandoff(alice, '47'),
			/No pending QR approval session/
		);

		// Every single cleanup DELETE across all error paths & cancel must use isolated fetchQrRelay settings.
		assert.ok(
			deleteCalls.length >= 10,
			`expected >= 10 cleanup DELETEs, got ${deleteCalls.length}`
		);
		for (const del of deleteCalls) {
			assert.equal(del.url, 'https://chat.catbird.blue/rendezvous/chan-1');
			assert.equal(del.redirect, 'error', 'every cleanup DELETE must enforce redirect: error');
			assert.equal(del.credentials, 'omit', 'every cleanup DELETE must enforce credentials: omit');
		}
		assert.equal(signSiblingCalls, 0);
	});

	it('combined two-device pairing flow enforces both relay checks and device approval end-to-end', async () => {
		const session = createTrackingStorage();
		const local = createTrackingStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const approverDeviceId = '11111111-1111-4111-8111-111111111111';
		const targetDeviceId = '22222222-2222-4222-8222-222222222222';
		const approverPk = new Uint8Array(32).fill(0x11);
		const targetPk = new Uint8Array(32).fill(0x5a);
		const targetKeyId = await computeDeviceKeyId(targetPk);
		const targetAuthGen = 3;
		setMlsOptedInForDid(alice, true);

		const validCert = await makeSignedSiblingCert({
			accountDid: alice,
			approverDeviceId,
			requesterDeviceId: targetDeviceId,
			requesterSigningPublicKey: targetPk,
			requesterAuthGeneration: targetAuthGen
		});

		const status = (epochSeq: number) => ({
			backup_enabled: true,
			archive_established: true,
			mailbox_space_uri: `at:space://${alice}/blue.catbird.partridge.mailbox/self`,
			has_recovery_code: true,
			has_passkey_prf: false,
			recovery_needs_attention: false,
			recovery_generation: 1,
			epoch_seq: epochSeq,
			active_device_ids: [approverDeviceId],
			recovery_method_stale: false,
			rotation_exclusions: [],
			pending_directory_epoch: null,
			directory_publication_stalled: false,
			directory_publication_retry_count: 0,
			directory_publication_error: null
		});

		// Simulated stateless relay storing frame bytes + ETag.
		let relayFrame: Uint8Array | null = null;
		let relayEtag = '"1"';
		let sealedBundlePayload: Record<string, unknown> | null = null;
		const relayCalls: Array<{
			method: string;
			url: string;
			redirect: RequestRedirect | undefined;
			credentials: RequestCredentials | undefined;
		}> = [];
		const approvedTuples: Array<{
			deviceId: string;
			signaturePublicKey: number[];
			authGeneration: number;
		}> = [];
		let legacyApproveCalls = 0;

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async () => ({ accountDid: alice, accountDidHash: 'hash-alice' }),
				currentDeviceId: async () => approverDeviceId,
				labyrinthStatus: async () => status(approvedTuples.length > 0 ? 11 : 10),
				isDevicePendingApproval: async () => false,
				listRegisteredDevices: async () => [
					{
						device_id: approverDeviceId,
						signature_public_key: Array.from(approverPk),
						auth_generation: 1,
						status: 'active',
						pending_approval: false,
						is_current: true
					},
					{
						device_id: targetDeviceId,
						key_id: targetKeyId,
						signature_public_key: Array.from(targetPk),
						auth_generation: targetAuthGen,
						status: 'pending_approval',
						pending_approval: true,
						is_current: false
					}
				],
				approveSiblingDevice: async () => {
					legacyApproveCalls += 1;
					return status(11);
				},
				approveSiblingDeviceWithKey: async (id: string, pk: Uint8Array, gen: number) => {
					approvedTuples.push({
						deviceId: id,
						signaturePublicKey: Array.from(pk),
						authGeneration: gen
					});
					return status(11);
				},
				issuedSiblingLeafApproval: async () => validCert,
				qrRendezvousStart: async () => new Uint8Array([1, 2, 3, 4]),
				qrRendezvousQrPayloadJson: async (channelUrl: string) =>
					JSON.stringify({
						v: 1,
						r: channelUrl,
						k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
					}),
				qrRendezvousAcceptKemReply: async () => '63',
				qrRendezvousFinishHandoff: async () => sealedBundlePayload,
				qrRendezvousCancelInitiator: async () => {},
				parseQrRendezvousPayload: async (raw: string) => JSON.parse(raw),
				qrRendezvousScanOffer: async () => ({
					kemAcceptBytes: new Uint8Array([5, 6, 7]),
					checkCode: '63',
					requestedJkt: targetKeyId,
					deviceLabel: 'Second Browser'
				}),
				qrRendezvousSealHandoff: async (_code: string, bundle: Record<string, unknown>) => {
					sealedBundlePayload = bundle;
					return new Uint8Array([8, 9, 10]);
				},
				qrRendezvousCancelResponder: async () => {}
			} as never,
			rawWorker: { terminate() {} }
		}));

		globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
			const url = typeof input === 'string' ? input : input.toString();
			const method = (init?.method ?? 'GET').toUpperCase();
			relayCalls.push({
				method,
				url,
				redirect: init?.redirect,
				credentials: init?.credentials
			});

			if (method === 'POST' && url === 'https://chat.catbird.blue/rendezvous') {
				relayFrame = new Uint8Array(init?.body as Uint8Array);
				relayEtag = '"1"';
				return new Response(
					JSON.stringify({
						id: 'pair_chan_1',
						url: 'https://chat.catbird.blue/rendezvous/pair_chan_1',
						expires_in: 180,
						etag: relayEtag
					}),
					{ status: 201, headers: { 'Content-Type': 'application/json' } }
				);
			}
			if (url === 'https://chat.catbird.blue/rendezvous/pair_chan_1') {
				if (method === 'GET') {
					const ifNoneMatch = (init?.headers as Record<string, string> | undefined)?.[
						'If-None-Match'
					];
					if (ifNoneMatch && ifNoneMatch === relayEtag) {
						return new Response(null, { status: 304, headers: { etag: relayEtag } });
					}
					return new Response(relayFrame ? new Uint8Array(relayFrame) : new Uint8Array(), {
						status: 200,
						headers: { etag: relayEtag }
					});
				}
				if (method === 'PUT') {
					const ifMatch = (init?.headers as Record<string, string> | undefined)?.['If-Match'];
					relayFrame = new Uint8Array(init?.body as Uint8Array);
					relayEtag = ifMatch === '"1"' ? '"2"' : '"3"';
					return new Response(null, { status: 200, headers: { etag: relayEtag } });
				}
				if (method === 'DELETE') {
					relayFrame = null;
					return new Response(null, { status: 200 });
				}
			}
			throw new Error(`Unexpected relay request: ${method} ${url}`);
		}) as typeof fetch;

		// 1. Device A (initiator) opens an allowlisted relay channel and polls waiting (304).
		const started = await qrRendezvousStartLogin();
		assert.equal(started.channelUrl, 'https://chat.catbird.blue/rendezvous/pair_chan_1');
		const waiting = await qrRendezvousPollLogin();
		assert.equal(waiting.stage, 'waiting');

		// 2. Device B (responder) scans the QR offer over the allowlisted channel.
		const scanned = await qrRendezvousScanOffer(started.qrJson);
		assert.equal(scanned.checkCode, '63');
		assert.equal(scanned.requestedJkt, targetKeyId);

		// 3. Device A polls and derives the matching 2-digit check code.
		const checkStage = await qrRendezvousPollLogin();
		assert.equal(checkStage.stage, 'check_code');
		assert.equal(checkStage.checkCode, '63');

		// 4. Device B confirms with the matching check code and confirmed target device tuple.
		const confirmed = await qrRendezvousConfirmHandoff(alice, '63', {
			targetDevice: {
				deviceId: targetDeviceId,
				signaturePublicKey: Array.from(targetPk),
				authGeneration: targetAuthGen
			}
		});
		assert.equal(confirmed.channelUrl, 'https://chat.catbird.blue/rendezvous/pair_chan_1');
		assert.equal(confirmed.handoffSent, true);
		assert.equal(legacyApproveCalls, 0);
		assert.deepEqual(approvedTuples, [
			{
				deviceId: targetDeviceId,
				signaturePublicKey: Array.from(targetPk),
				authGeneration: targetAuthGen
			}
		]);

		// 5. Device A polls the sealed handoff, receives verified Partridge handoff, and cleans up.
		const completed = await qrRendezvousPollLogin();
		assert.equal(completed.stage, 'oauth_required');
		assert.equal(completed.did, alice);
		assert.ok(completed.appHandoff);
		assert.equal(completed.appHandoff.sibling_leaf_cert_json, validCert);
		const decodedRoot = JSON.parse(
			Buffer.from(completed.appHandoff.partridge_epoch_root, 'base64url').toString('utf8')
		) as Record<string, unknown>;
		assert.equal(decodedRoot.approverDeviceId, approverDeviceId);
		assert.equal(decodedRoot.requestedJkt, targetKeyId);
		assert.equal(decodedRoot.epochSeq, 11);

		// 6. Every single relay call (POST, GET, PUT, DELETE) enforced isolated no-redirect transport.
		assert.ok(relayCalls.length >= 7);
		assert.ok(relayCalls.some((c) => c.method === 'DELETE'));
		for (const call of relayCalls) {
			assert.equal(call.redirect, 'error', `${call.method} ${call.url} must set redirect: error`);
			assert.equal(
				call.credentials,
				'omit',
				`${call.method} ${call.url} must set credentials: omit`
			);
		}
	});

	it('regression: covers cancellation, account mismatch, and successful handoff without plaintext browser persistence', async () => {
		const session = createTrackingStorage();
		const local = createTrackingStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const bob = 'did:plc:bob000000000000000000002';

		const storedProofs: string[] = [];
		let enableCalled = 0;
		let throwOnStore = false;

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async (params: { accountDid: string }) => ({
					accountDid: params.accountDid,
					accountDidHash: 'hash'
				}),
				storeOwnAdmissionProof: async (proofJson: string) => {
					if (throwOnStore) throw new Error('simulated admission proof store failure');
					storedProofs.push(proofJson);
				},
				enableLabyrinthLive: async () => {
					enableCalled += 1;
					return { backup_enabled: true, archive_established: true };
				},
				syncUnified: async () => 1,
				qrRendezvousCancelInitiator: async () => {}
			} as never,
			rawWorker: { terminate() {} }
		}));

		// 1. Cancellation: cancelLogin() and qrRendezvousCancelLogin() shred pending handoff cleanly
		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false });
		assert.ok(await inspectQrHandoffEnvelope());
		assert.ok(await inspectQrHandoffWrappingKey());
		await cancelLogin();
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);
		const afterCancel = await applyPendingQrHandoff(alice);
		assert.deepEqual(afterCancel, { applied: false, reason: 'none' });
		assert.equal(storedProofs.length, 0);

		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false });
		await qrRendezvousCancelLogin();
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);
		const afterQrCancel = await applyPendingQrHandoff(alice);
		assert.deepEqual(afterQrCancel, { applied: false, reason: 'none' });
		assert.equal(storedProofs.length, 0);

		// 2. Account mismatch: Bob signing in discards Alice's handoff without calling storeOwnAdmissionProof
		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false });
		const mismatchRes = await applyPendingQrHandoff(bob);
		assert.deepEqual(mismatchRes, { applied: false, reason: 'did_mismatch' });
		assert.equal(storedProofs.length, 0);
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);
		// Cannot replay for Alice after mismatch shredded the handoff
		const replayAfterMismatch = await applyPendingQrHandoff(alice);
		assert.deepEqual(replayAfterMismatch, { applied: false, reason: 'none' });

		// 3. Successful handoff: Alice applies proof, unlocks backup, and shreds key + ciphertext
		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false });
		const okRes = await applyPendingQrHandoff(alice);
		assert.deepEqual(okRes, { applied: true, did: alice });
		assert.equal(storedProofs.length, 1);
		assert.equal(storedProofs[0], SAMPLE_HANDOFF.sibling_leaf_cert_json);
		assert.equal(enableCalled, 1);
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);

		// 4. Store error never throws (does not block OAuth sign-in / /welcome fallback)
		throwOnStore = true;
		await storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false });
		const errRes = await applyPendingQrHandoff(alice);
		assert.deepEqual(errRes, { applied: false, reason: 'error' });
		assert.equal(await inspectQrHandoffEnvelope(), undefined);
		assert.equal(await inspectQrHandoffWrappingKey(), undefined);

		// 5. Across every single path, zero plaintext handoff was ever written to sessionStorage or localStorage
		assert.equal(session.setItemCalls.length, 0, 'sessionStorage.setItem must never be called');
		assert.equal(session.length, 0, 'sessionStorage must remain empty');
		for (const call of local.setItemCalls) {
			assert.notEqual(
				call.key,
				PENDING_QR_HANDOFF_STORAGE_KEY,
				'localStorage must never store QR handoff key'
			);
			assert.ok(
				!call.value.includes(SAMPLE_HANDOFF.sibling_leaf_cert_json) &&
					!call.value.includes(SAMPLE_HANDOFF.partridge_epoch_root) &&
					!call.value.includes(SAMPLE_HANDOFF.sibling_approve_sig),
				'localStorage must never store plaintext QR handoff fields'
			);
		}
	});
});

describe('UI and desktop Rust parity wiring for QR backup handoff', () => {
	it('wires QrApprovalSheet, DeviceLinkingPanel, AuthScreen, auth.ts, qr-handoff.ts, and split Tauri command modules', () => {
		const qrHandoffSrc = fs.readFileSync(path.join(CATMOS_ROOT, 'src/lib/qr-handoff.ts'), 'utf8');
		assert.ok(
			!qrHandoffSrc.includes('sessionStorage.setItem'),
			'qr-handoff.ts must never write to sessionStorage'
		);
		assert.ok(
			!qrHandoffSrc.includes('localStorage.setItem'),
			'qr-handoff.ts must never write to localStorage'
		);
		assert.ok(qrHandoffSrc.includes('storeEncryptedQrHandoffPayload'));
		assert.ok(qrHandoffSrc.includes('takeEncryptedQrHandoffPayloadForDid'));

		const approvalSheet = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/QrApprovalSheet.svelte'),
			'utf8'
		);
		assert.ok(
			!approvalSheet.includes('buildQrPartridgeHandoff'),
			'QrApprovalSheet must not call buildQrPartridgeHandoff before check-code verification'
		);
		assert.ok(
			!approvalSheet.includes('qr-target-device-select'),
			'QrApprovalSheet must not allow selecting an arbitrary unrelated pending device'
		);
		assert.ok(approvalSheet.includes('findMatchingPendingDeviceForOffer'));
		assert.ok(approvalSheet.includes('qrRendezvousConfirmHandoff('));
		assert.ok(approvalSheet.includes('Encrypted backup ready to hand off after Bluesky sign-in.'));
		assert.ok(approvalSheet.includes('approve Bluesky sign-in'));

		const wasmSrc = fs.readFileSync(path.join(CATMOS_ROOT, 'src/lib/wasm.ts'), 'utf8');
		assert.ok(
			!wasmSrc.includes('deriveProvisionalDeviceIdentity'),
			'wasm.ts must never derive trusted sibling identities from unverified requestedJkt'
		);
		assert.ok(
			wasmSrc.includes('deleteQrRelayChannelBestEffort'),
			'wasm.ts must route QR cleanup requests through isolated fetchQrRelay'
		);

		const linkingPanel = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/settings/DeviceLinkingPanel.svelte'),
			'utf8'
		);
		assert.ok(linkingPanel.includes('if (result.handoffSent)'));
		assert.ok(linkingPanel.includes('New device approved. Encrypted backup handoff sent.'));
		assert.ok(linkingPanel.includes('New device approved for Bluesky sign-in.'));

		const authScreen = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/AuthScreen.svelte'),
			'utf8'
		);
		assert.ok(authScreen.includes('qrHandoff: res.appHandoff ?? null'));

		const authStore = fs.readFileSync(path.join(CATMOS_ROOT, 'src/lib/stores/auth.ts'), 'utf8');
		assert.ok(authStore.includes('storePendingQrHandoff'));
		assert.ok(authStore.includes('clearPendingQrHandoff'));

		const qrRendezvousRs = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src-tauri/src/commands/qr_rendezvous.rs'),
			'utf8'
		);
		const labyrinthRs = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src-tauri/src/commands/labyrinth.rs'),
			'utf8'
		);
		assert.ok(qrRendezvousRs.includes('pub handoff_sent: bool'));
		assert.ok(labyrinthRs.includes('pub async fn sign_sibling_leaf_approval'));
		assert.ok(labyrinthRs.includes('pub async fn issued_sibling_leaf_approval'));
		assert.ok(qrRendezvousRs.includes('let handoff_sent = app_handoff.is_some();'));
	});
});
