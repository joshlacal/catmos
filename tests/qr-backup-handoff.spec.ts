import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

import { setMlsOptedInForDid } from '../src/lib/labyrinth-ui.ts';
import {
	buildPartridgeEpochRoot,
	clearPendingQrHandoff,
	consumePendingQrHandoffForDid,
	deriveProvisionalDeviceIdentity,
	extractApprovalSignature,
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
	buildQrPartridgeHandoff,
	qrRendezvousConfirmHandoff,
	qrRendezvousScanOffer
} from '../src/lib/wasm.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');

function createMemoryStorage(): Storage {
	const map = new Map<string, string>();
	return {
		get length() {
			return map.size;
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
			map.set(key, value);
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

afterEach(() => {
	clearPendingQrHandoff();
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
				epoch_seq: 42,
				current_device_id: 'dev-approver'
			},
			'jkt-provisional-123'
		);
		assert.ok(root.length > 0);
		assert.doesNotMatch(root, /\s/);
	});

	it('stores web handoff in sessionStorage (never localStorage), enforces 10m TTL, and scrubs on consume/mismatch/expiry', () => {
		const session = createMemoryStorage();
		const local = createMemoryStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const bob = 'did:plc:bob000000000000000000002';
		const t0 = 1_700_000_000_000;

		assert.equal(PENDING_QR_HANDOFF_TTL_MS, 10 * 60 * 1000);

		const stored = storePendingQrHandoff(alice, SAMPLE_HANDOFF, {
			isTauri: false,
			nowMs: t0,
			storage: session
		});
		assert.ok(stored);
		assert.ok(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY));
		assert.equal(local.length, 0, 'decrypted handoff must never be written to localStorage');

		// Matching DID consumes and scrubs immediately
		const matched = consumePendingQrHandoffForDid(alice, {
			isTauri: false,
			nowMs: t0 + 1000,
			storage: session
		});
		assert.equal(matched.status, 'matched');
		if (matched.status === 'matched') {
			assert.equal(matched.handoff.did, alice);
			assert.equal(
				matched.handoff.appHandoff.sibling_leaf_cert_json,
				SAMPLE_HANDOFF.sibling_leaf_cert_json
			);
		}
		assert.equal(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY), null);
		assert.equal(
			consumePendingQrHandoffForDid(alice, { isTauri: false, nowMs: t0 + 2000, storage: session })
				.status,
			'none'
		);

		// Mismatched DID scrubs immediately
		storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, nowMs: t0, storage: session });
		const mismatched = consumePendingQrHandoffForDid(bob, {
			isTauri: false,
			nowMs: t0 + 1000,
			storage: session
		});
		assert.equal(mismatched.status, 'did_mismatch');
		assert.equal(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY), null);

		// Expired handoff (>10 minutes) scrubs immediately
		storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, nowMs: t0, storage: session });
		assert.equal(
			peekPendingQrHandoff({
				isTauri: false,
				nowMs: t0 + PENDING_QR_HANDOFF_TTL_MS + 1,
				storage: session
			}),
			null
		);
		assert.equal(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY), null);
	});

	it('stores desktop (Tauri) handoff in process memory only without touching sessionStorage or localStorage', () => {
		const session = createMemoryStorage();
		const local = createMemoryStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		const t0 = 1_700_000_000_000;

		storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: true, nowMs: t0, storage: session });
		assert.equal(session.length, 0, 'desktop handoff must not write to sessionStorage');
		assert.equal(local.length, 0, 'desktop handoff must not write to localStorage');

		const res = consumePendingQrHandoffForDid(alice, {
			isTauri: true,
			nowMs: t0 + 5_000,
			storage: session
		});
		assert.equal(res.status, 'matched');
		assert.equal(
			consumePendingQrHandoffForDid(alice, { isTauri: true, nowMs: t0 + 6_000, storage: session })
				.status,
			'none'
		);
	});
});

describe('Web WASM QR backup handoff flow (responder + post-OAuth initiator)', () => {
	it('builds real PartridgeAppHandoff when backup is unlocked, seals it, and reports handoffSent accurately', async () => {
		const session = createMemoryStorage();
		const local = createMemoryStorage();
		Object.defineProperty(globalThis, 'sessionStorage', { value: session, configurable: true });
		Object.defineProperty(globalThis, 'localStorage', { value: local, configurable: true });

		const alice = 'did:plc:alice0000000000000000001';
		setMlsOptedInForDid(alice, true);

		const sealedBundles: Array<Record<string, unknown>> = [];
		let signedTargetDeviceId: string | null = null;
		let backupUnlocked = true;

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async () => ({ accountDid: alice, accountDidHash: 'hash-alice' }),
				labyrinthStatus: async () => ({
					backup_enabled: true,
					archive_established: backupUnlocked,
					mailbox_space_uri: `at:space://${alice}/blue.catbird.partridge.mailbox/self`,
					has_recovery_code: true,
					has_passkey_prf: false,
					epoch_seq: 7,
					active_device_ids: ['approver-dev-1'],
					current_device_id: 'approver-dev-1'
				}),
				isDevicePendingApproval: async () => false,
				signSiblingLeafApproval: async (
					targetDeviceId: string,
					targetPubKey: Uint8Array,
					targetAuthGen: number
				) => {
					signedTargetDeviceId = targetDeviceId;
					assert.equal(targetPubKey.length, 32);
					assert.equal(targetAuthGen, 7);
					return JSON.stringify({
						$type: 'blue.catbird.chat.defs#siblingLeafApproval',
						actorDid: alice,
						targetDeviceId,
						targetAuthGeneration: targetAuthGen,
						signature: { $bytes: 'cmVhbC1zaWJsaW5nLXNpZw' }
					});
				},
				parseQrRendezvousPayload: async (raw: string) => JSON.parse(raw),
				qrRendezvousScanOffer: async () => ({
					kemAcceptBytes: new Uint8Array([1, 2, 3]),
					checkCode: '47',
					requestedJkt: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA',
					deviceLabel: 'Catbird Chat Web (macOS)'
				}),
				qrRendezvousSealHandoff: async (_code: string, bundle: Record<string, unknown>) => {
					sealedBundles.push(bundle);
					return new Uint8Array([9, 9, 9]);
				},
				qrRendezvousCancelResponder: async () => {}
			} as never,
			rawWorker: { terminate() {} }
		}));

		globalThis.fetch = (async () =>
			new Response(new Uint8Array([1, 2]), { status: 200 })) as typeof fetch;

		const qrPayload = JSON.stringify({
			v: 1,
			r: 'https://chat.catbird.blue/rendezvous/chan-1',
			k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
		});

		// Case 1: Unlocked backup builds non-null handoff and returns handoffSent: true
		const scanned = await qrRendezvousScanOffer(qrPayload);
		const handoff = await buildQrPartridgeHandoff(alice, scanned.requestedJkt);
		assert.ok(handoff, 'unlocked backup must produce a complete PartridgeAppHandoff');
		assert.ok(signedTargetDeviceId, 'sibling leaf approval must be signed for provisional device');
		assert.equal(handoff.sibling_approve_sig, 'cmVhbC1zaWJsaW5nLXNpZw');

		const confirmed = await qrRendezvousConfirmHandoff(alice, '47', handoff);
		assert.equal(confirmed.handoffSent, true);
		assert.ok(sealedBundles[0]?.app_handoff, 'sealed bundle must include non-null app_handoff');

		// Case 2: Locked backup returns null handoff and handoffSent: false
		backupUnlocked = false;
		const scanned2 = await qrRendezvousScanOffer(qrPayload);
		const lockedHandoff = await buildQrPartridgeHandoff(alice, scanned2.requestedJkt);
		assert.equal(lockedHandoff, null);

		const confirmedLocked = await qrRendezvousConfirmHandoff(
			alice,
			'47',
			lockedHandoff ?? undefined
		);
		assert.equal(confirmedLocked.handoffSent, false);
		assert.equal(sealedBundles[1]?.app_handoff, null);
	});

	it('applies pending QR handoff after OAuth for matching DID and falls back cleanly on mismatch or error', async () => {
		const session = createMemoryStorage();
		const local = createMemoryStorage();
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
				syncUnified: async () => 1
			} as never,
			rawWorker: { terminate() {} }
		}));

		// 1. Matching DID applies proof, unlocks backup, and scrubs sessionStorage
		storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, storage: session });
		const okRes = await applyPendingQrHandoff(alice);
		assert.deepEqual(okRes, { applied: true, did: alice });
		assert.equal(storedProofs.length, 1);
		assert.equal(storedProofs[0], SAMPLE_HANDOFF.sibling_leaf_cert_json);
		assert.equal(enableCalled, 1);
		assert.equal(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY), null);

		// 2. Mismatched DID discards handoff without calling storeOwnAdmissionProof
		storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, storage: session });
		const mismatchRes = await applyPendingQrHandoff(bob);
		assert.deepEqual(mismatchRes, { applied: false, reason: 'did_mismatch' });
		assert.equal(storedProofs.length, 1);
		assert.equal(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY), null);

		// 3. Store error never throws (does not block OAuth sign-in / /welcome fallback)
		throwOnStore = true;
		storePendingQrHandoff(alice, SAMPLE_HANDOFF, { isTauri: false, storage: session });
		const errRes = await applyPendingQrHandoff(alice);
		assert.deepEqual(errRes, { applied: false, reason: 'error' });
		assert.equal(session.getItem(PENDING_QR_HANDOFF_STORAGE_KEY), null);
	});
});

describe('UI and desktop Rust parity wiring for QR backup handoff', () => {
	it('wires QrApprovalSheet, DeviceLinkingPanel, AuthScreen, auth.ts, and Tauri commands.rs', () => {
		const approvalSheet = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/QrApprovalSheet.svelte'),
			'utf8'
		);
		assert.ok(approvalSheet.includes('buildQrPartridgeHandoff'));
		assert.ok(
			approvalSheet.includes('qrRendezvousConfirmHandoff(did, cleaned, handoff ?? undefined)')
		);
		assert.ok(approvalSheet.includes('Encrypted backup ready to hand off after Bluesky sign-in.'));
		assert.ok(approvalSheet.includes('approve Bluesky sign-in'));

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

		const commandsRs = fs.readFileSync(path.join(CATMOS_ROOT, 'src-tauri/src/commands.rs'), 'utf8');
		assert.ok(commandsRs.includes('pub handoff_sent: bool'));
		assert.ok(commandsRs.includes('pub async fn sign_sibling_leaf_approval'));
		assert.ok(commandsRs.includes('let handoff_sent = app_handoff.is_some();'));
	});
});
