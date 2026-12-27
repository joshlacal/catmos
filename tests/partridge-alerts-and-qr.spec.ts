import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';

import { buildPairingUri, parsePairingUri } from '../src/lib/backup-actions.ts';
import { getSecurityAlertDevices, normalizeLabyrinthDeviceList } from '../src/lib/labyrinth-ui.ts';
import { buildQrSvgDocument, generateQrMatrix } from '../src/lib/qr.ts';
import { securityAlerts } from '../src/lib/stores/security-alerts.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');

describe('Partridge P0 S4 alerting, Passkey rpId, and P2 QR login/linking', () => {
	it('normalizes pds_only, ds_unavailable, revoked, and unrecognized device states and filters alertable devices', () => {
		const selfId = '11111111-1111-4111-8111-111111111111';
		const pdsOnlyId = '22222222-2222-4222-8222-222222222222';
		const unrecId = '33333333-3333-4333-8333-333333333333';
		const pendingId = '44444444-4444-4444-8444-444444444444';
		const dsUnavailableId = '55555555-5555-4555-8555-555555555555';
		const revokedId = '66666666-6666-4666-8666-666666666666';

		const normalized = normalizeLabyrinthDeviceList(
			{
				devices: [
					{
						device_id: selfId,
						device_name: 'This Mac',
						status: 'active',
						is_current: true,
						unrecognized: true // even if flagged, current device must never appear in revoke banner
					},
					{
						device_id: pdsOnlyId,
						device_name: 'Ghost PDS Device',
						status: 'pds_only',
						unrecognized: true,
						verification_tier: 'pds_only'
					},
					{
						device_id: unrecId,
						device_name: 'Unknown Browser',
						status: 'active',
						unrecognized: true
					},
					{
						device_id: pendingId,
						device_name: 'New iPhone',
						status: 'pending_approval',
						pending_approval: true
					},
					{
						device_id: dsUnavailableId,
						device_name: 'Offline iPad',
						status: 'ds_unavailable'
					},
					{
						device_id: revokedId,
						device_name: 'Revoked Laptop',
						status: 'revoked',
						unrecognized: true
					}
				]
			},
			selfId
		);

		assert.equal(normalized.find((d) => d.deviceId === pdsOnlyId)?.status, 'pds_only');
		assert.equal(normalized.find((d) => d.deviceId === pdsOnlyId)?.unrecognized, true);
		assert.equal(normalized.find((d) => d.deviceId === dsUnavailableId)?.status, 'ds_unavailable');
		assert.equal(normalized.find((d) => d.deviceId === revokedId)?.status, 'revoked');

		const alerts = getSecurityAlertDevices(normalized);
		const alertIds = alerts.map((d) => d.deviceId);
		assert.deepEqual(alertIds, [pdsOnlyId, unrecId, pendingId]);
		assert.ok(!alertIds.includes(selfId), 'current device must never be flagged for self-revoke');
		assert.ok(!alertIds.includes(revokedId), 'revoked devices must not trigger active alerts');
		assert.ok(
			!alertIds.includes(dsUnavailableId),
			'ds_unavailable without unrecognized is not a revoke alert'
		);
	});

	it('updates securityAlerts store for all 4 S4 PlatformChangeEvent variants without blocking messaging', () => {
		securityAlerts.reset();
		const convoId = 'convo-alpha-1';
		const peerDid = 'did:plc:peerchange001';

		securityAlerts.applyPlatformChangeEvent({
			UnrecognizedOwnDeviceDetected: {
				device_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
				status: 'pds_only'
			}
		});
		securityAlerts.applyPlatformChangeEvent({
			UnexpectedOwnLeafAdded: {
				conversation_id: convoId,
				device_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb'
			}
		});
		securityAlerts.applyPlatformChangeEvent({
			PeerDeviceAdded: {
				conversation_id: convoId,
				peer_did: peerDid,
				device_id: 'cccccccc-cccc-4ccc-8ccc-cccccccccccc'
			}
		});
		securityAlerts.applyPlatformChangeEvent({
			PeerIdentityKeyChanged: {
				peer_did: peerDid
			}
		});

		const snap = get(securityAlerts);
		assert.equal(snap.alertDevices.length, 2);
		assert.equal(snap.alertDevices[0]?.deviceId, 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb');
		assert.equal(snap.alertDevices[1]?.status, 'pds_only');
		assert.equal(snap.alertDevices[1]?.unrecognized, true);

		const notices = snap.noticesByConversation.get(convoId) ?? [];
		assert.equal(notices.length, 2);
		assert.equal(notices[0]?.kind, 'unexpected_own_leaf');
		assert.equal(notices[1]?.kind, 'peer_device_added');
		assert.equal(notices[1]?.peerDid, peerDid);
		assert.equal(snap.peerKeyChangedDids.has(peerDid), true);

		securityAlerts.recordDeviceRemoved('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa');
		securityAlerts.clearPeerRepin(peerDid);
		const after = get(securityAlerts);
		assert.equal(after.alertDevices.length, 1);
		assert.equal(after.peerKeyChangedDids.has(peerDid), false);

		securityAlerts.reset();
	});

	it('round-trips compact catbird-pair://v1 QR URIs and accepts legacy session/code parameters', () => {
		const sessionHex = '0123456789abcdef0123456789abcdef';
		const uri = buildPairingUri(sessionHex, '123-456');
		assert.equal(uri, `catbird-pair://v1?s=${sessionHex}&c=123456`);
		assert.deepEqual(parsePairingUri(uri), {
			sessionIdHex: sessionHex,
			code: '123456'
		});

		const legacy = `catbird-pair://v1?session=${sessionHex}&code=654-321`;
		assert.deepEqual(parsePairingUri(legacy), {
			sessionIdHex: sessionHex,
			code: '654321'
		});

		assert.equal(parsePairingUri('https://example.com/?s=abc&c=123456'), null);
		assert.equal(parsePairingUri('catbird-pair://v1?s=abc&c=12'), null);
	});

	it('encodes P2 QR rendezvous payloads into a valid SVG QR matrix', () => {
		const payload = JSON.stringify({
			v: 1,
			r: 'https://chat.catbird.blue/rendezvous/0123456789abcdef0123456789abcdef',
			k: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
		});
		const matrix = generateQrMatrix(payload);
		assert.ok(matrix.size >= 29, `expected QR matrix size >= 29, got ${matrix.size}`);
		const svg = buildQrSvgDocument(payload, 200);
		assert.ok(svg.startsWith('<svg '));
		assert.ok(svg.includes('<path d="'));
	});

	it('wires persistent DeviceSecurityBanner, peer repin banner, rpId filter, and P2 QR check-code confirmation in Svelte UI', () => {
		const mainPage = fs.readFileSync(path.join(CATMOS_ROOT, 'src/routes/+page.svelte'), 'utf8');
		assert.ok(
			mainPage.includes('<DeviceSecurityBanner'),
			'main view must mount DeviceSecurityBanner'
		);
		assert.ok(
			mainPage.includes('UnrecognizedOwnDeviceDetected'),
			'main view must listen for S4 UnrecognizedOwnDeviceDetected'
		);
		assert.ok(
			mainPage.includes('PeerIdentityKeyChanged'),
			'main view must listen for S4 PeerIdentityKeyChanged'
		);

		const banner = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/DeviceSecurityBanner.svelte'),
			'utf8'
		);
		assert.ok(banner.includes('role="alert"'), 'DeviceSecurityBanner must use alert landmark');
		assert.ok(banner.includes('Revoke'), 'DeviceSecurityBanner must offer one-tap Revoke');

		const threadBanners = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/GroupThreadBanners.svelte'),
			'utf8'
		);
		assert.ok(
			threadBanners.includes('proposePeerRepin'),
			'GroupThreadBanners must call proposePeerRepin'
		);
		assert.ok(threadBanners.includes('repinPeer'), 'GroupThreadBanners must call repinPeer');

		const stepRestore = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/welcome/StepRestore.svelte'),
			'utf8'
		);
		assert.ok(
			stepRestore.includes('checkMatchingPasskeyBundlesForRestore'),
			'StepRestore must filter passkey prompt by VirtualDevice.rpId'
		);

		const authScreen = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/AuthScreen.svelte'),
			'utf8'
		);
		assert.ok(authScreen.includes('Sign in with QR code'), 'AuthScreen must offer P2 QR sign-in');
		assert.ok(authScreen.includes('QrCodeSvg'), 'AuthScreen must render SVG QR code');
		assert.ok(authScreen.includes('qrCheckCode'), 'AuthScreen must display 2-digit check code');

		const approvalSheet = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/QrApprovalSheet.svelte'),
			'utf8'
		);
		assert.ok(
			approvalSheet.includes('2-digit check code'),
			'QrApprovalSheet must prompt for 2-digit check code'
		);
		assert.ok(
			approvalSheet.includes('qrRendezvousConfirmHandoff'),
			'QrApprovalSheet must confirm via qrRendezvousConfirmHandoff'
		);

		const pairingPanel = fs.readFileSync(
			path.join(CATMOS_ROOT, 'src/lib/components/welcome/PairingPanel.svelte'),
			'utf8'
		);
		assert.ok(pairingPanel.includes('QrCodeSvg'), 'PairingPanel must render scannable QR code');
		assert.ok(
			pairingPanel.includes('pollDevicePairing'),
			'PairingPanel must auto-poll OTC completion'
		);
	});
});
