import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
	buildInvitePreviewAad,
	clearPendingInviteLink,
	consumePendingInviteAutoRedeem,
	decodeInviteLinkFragment,
	decodeInviteLinkInput,
	decodeInviteLinkUrl,
	decryptInvitePreviewCiphertext,
	deriveInvitePreviewKeyBytes,
	markOAuthReturnToJoin,
	OAUTH_RETURN_TO_KEY,
	PENDING_INVITE_AUTO_REDEEM_KEY,
	PENDING_INVITE_LINK_KEY,
	readPendingInviteLink,
	resolveOAuthCallbackDestination,
	savePendingInviteLink,
	type StorageLike
} from '../src/lib/invite-links.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '../src/lib/labyrinth-ui.ts';
import {
	__setSmartSplitDepsForTest,
	classifySmartSplitCandidate,
	clearSmartSplitCache,
	generateAutoGroupTitle,
	resolveSmartSplitPlan
} from '../src/lib/smart-split.ts';
import { buildQrSvgDocument, generateQrMatrix, qrMatrixToSvgPath } from '../src/lib/qr.ts';
import { describeInviteLinkError } from '../src/lib/chat-errors.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');
const MANIFEST_PATH = path.resolve(
	CATMOS_ROOT,
	'../docs/generated-artifacts/chat-invite-link-v1/manifest.json'
);

function hexToBytes(hex: string): Uint8Array {
	assert.equal(hex.length % 2, 0);
	const out = new Uint8Array(hex.length / 2);
	for (let i = 0; i < out.length; i += 1) {
		out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
	}
	return out;
}

function bytesToHex(bytes: Uint8Array): string {
	return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

function createMemoryStorage(): StorageLike {
	const map = new Map<string, string>();
	return {
		getItem(key: string) {
			return map.has(key) ? (map.get(key) ?? null) : null;
		},
		setItem(key: string, value: string) {
			map.set(key, value);
		},
		removeItem(key: string) {
			map.delete(key);
		}
	};
}

describe('chat-invite-link-v1 golden manifest vectors', () => {
	const manifest = JSON.parse(fs.readFileSync(MANIFEST_PATH, 'utf8'));

	it('derives exact invitePreviewKey bytes for all HKDF vectors', async () => {
		for (const vec of manifest.hkdfVectors) {
			const secret = hexToBytes(vec.inviteSecretHex);
			const key = await deriveInvitePreviewKeyBytes(secret);
			assert.equal(bytesToHex(key), vec.invitePreviewKeyHex, `HKDF mismatch for ${vec.id}`);
		}
	});

	it('decodes all valid fragment vectors and accepted URL aliases', () => {
		for (const vec of manifest.fragmentVectors) {
			const parsed = decodeInviteLinkFragment(vec.fragmentBase64Url);
			assert.equal(parsed.version, vec.v);
			assert.equal(parsed.inviteLinkId, vec.inviteLinkId);
			assert.equal(bytesToHex(parsed.inviteSecret), vec.inviteSecretHex);
			assert.equal(parsed.sequencerDid, vec.sequencerDid);
			assert.equal(parsed.canonicalUrl, vec.canonicalUrl);

			for (const alias of vec.acceptedAliases) {
				const fromUrl = decodeInviteLinkUrl(alias);
				assert.equal(fromUrl.canonicalUrl, vec.canonicalUrl);
				const fromInput = decodeInviteLinkInput(alias);
				assert.equal(fromInput.inviteLinkId, vec.inviteLinkId);
			}
		}
	});

	it('rejects every malformed fragment rejection vector strictly', () => {
		assert.ok(manifest.fragmentRejectionVectors.length >= 9);
		for (const vec of manifest.fragmentRejectionVectors) {
			assert.throws(
				() => decodeInviteLinkFragment(vec.fragmentBase64Url),
				`Expected rejection for ${vec.id} (${vec.reason})`
			);
		}
	});

	it('rejects non-allowlisted URL schemes/hosts', () => {
		const validFrag = manifest.fragmentVectors[0].fragmentBase64Url;
		assert.throws(() => decodeInviteLinkUrl(`https://evil.example/join#${validFrag}`));
		assert.throws(() => decodeInviteLinkUrl(`http://catbird.blue/join#${validFrag}`));
		assert.throws(() => decodeInviteLinkUrl(`https://catbird.blue/join##${validFrag}`));
	});

	it('matches preview AAD and decrypts every encryptedPreview golden vector byte-for-byte', async () => {
		for (const vec of manifest.previewVectors) {
			const aad = buildInvitePreviewAad(vec.inviteLinkId, vec.sequencerDid);
			assert.equal(bytesToHex(aad), vec.aadBytesHex, `AAD mismatch for ${vec.id}`);

			const plain = await decryptInvitePreviewCiphertext({
				inviteSecret: hexToBytes(vec.inviteSecretHex),
				inviteLinkId: vec.inviteLinkId,
				sequencerDid: vec.sequencerDid,
				nonce: hexToBytes(vec.previewNonceHex),
				ciphertext: hexToBytes(vec.encryptedPreviewHex)
			});
			assert.equal(plain.conversationId, vec.plaintextFields.conversationId);
			assert.equal(plain.title, vec.plaintextFields.title);
			assert.equal(plain.description, vec.plaintextFields.description);
			assert.equal(plain.inviterHandle, vec.plaintextFields.inviterHandle);
		}
	});

	it('rejects tampered encryptedPreview ciphertext (AEAD auth tag check)', async () => {
		const vec = manifest.previewVectors[0];
		const tampered = hexToBytes(vec.encryptedPreviewHex);
		tampered[0] ^= 0x01;
		await assert.rejects(() =>
			decryptInvitePreviewCiphertext({
				inviteSecret: hexToBytes(vec.inviteSecretHex),
				inviteLinkId: vec.inviteLinkId,
				sequencerDid: vec.sequencerDid,
				nonce: hexToBytes(vec.previewNonceHex),
				ciphertext: tampered
			})
		);
	});
});

describe('OAuth scope 3a parity across static metadata and labyrinth-ui.ts', () => {
	const EXPECTED_MAILBOX_SCOPE =
		'space:blue.catbird.labyrinth.mailbox?action=create&action=delete&action=read&action=update&collection=blue.catbird.labyrinth.attachmentManifest&collection=blue.catbird.labyrinth.circleOwnerState&collection=blue.catbird.labyrinth.device&collection=blue.catbird.labyrinth.epoch&collection=blue.catbird.labyrinth.epochMember&collection=blue.catbird.labyrinth.inviteLinkSecret&collection=blue.catbird.labyrinth.otcSession&collection=blue.catbird.labyrinth.ownerBatch&collection=blue.catbird.labyrinth.readState&collection=blue.catbird.labyrinth.virtualDevice&manage=create&manage=delete';

	it('includes inviteLinkSecret in REQUIRED_LABYRINTH_OAUTH_SCOPES', () => {
		assert.ok(REQUIRED_LABYRINTH_OAUTH_SCOPES.includes(EXPECTED_MAILBOX_SCOPE));
	});

	it('matches both static OAuth client-metadata.json files exactly', () => {
		const metaPaths = [
			path.join(CATMOS_ROOT, 'static/oauth/client-metadata.json'),
			path.join(CATMOS_ROOT, 'static/oauth-client-metadata.json')
		];
		for (const metaPath of metaPaths) {
			const json = JSON.parse(fs.readFileSync(metaPath, 'utf8'));
			const scopes = String(json.scope).split(/\s+/);
			for (const required of REQUIRED_LABYRINTH_OAUTH_SCOPES) {
				assert.ok(
					scopes.includes(required),
					`${path.relative(CATMOS_ROOT, metaPath)} missing required scope: ${required}`
				);
			}
			assert.ok(
				scopes.includes(EXPECTED_MAILBOX_SCOPE),
				`${path.relative(CATMOS_ROOT, metaPath)} missing exact 3a mailbox scope`
			);
		}
	});
});

describe('/join sessionStorage and OAuth callback continuity', () => {
	const manifest = JSON.parse(fs.readFileSync(MANIFEST_PATH, 'utf8'));
	const canonicalUrl = manifest.fragmentVectors[0].canonicalUrl as string;

	it('preserves pending invite link and routes OAuth callback back to /join', () => {
		const storage = createMemoryStorage();
		savePendingInviteLink(canonicalUrl, storage);
		assert.equal(storage.getItem(PENDING_INVITE_LINK_KEY), canonicalUrl);
		assert.equal(readPendingInviteLink(storage), canonicalUrl);

		markOAuthReturnToJoin(storage);
		assert.equal(storage.getItem(OAUTH_RETURN_TO_KEY), '/join');
		assert.equal(storage.getItem(PENDING_INVITE_AUTO_REDEEM_KEY), '1');

		const dest = resolveOAuthCallbackDestination(storage);
		assert.equal(dest, '/join');
		// OAuth return marker is consumed, while pending invite link remains intact for /join!
		assert.equal(storage.getItem(OAUTH_RETURN_TO_KEY), null);
		assert.equal(readPendingInviteLink(storage), canonicalUrl);
		assert.equal(consumePendingInviteAutoRedeem(storage), true);
		assert.equal(consumePendingInviteAutoRedeem(storage), false);

		clearPendingInviteLink(storage);
		assert.equal(readPendingInviteLink(storage), null);
		assert.equal(resolveOAuthCallbackDestination(storage), '/');
	});

	it('falls back to /join when pending invite exists even if return marker is absent', () => {
		const storage = createMemoryStorage();
		savePendingInviteLink(canonicalUrl, storage);
		assert.equal(resolveOAuthCallbackDestination(storage), '/join');
	});
});

describe('Viewer-aware Smart Split 2a classifier and title generator', () => {
	it('classifies all 4 deterministic buckets strictly', () => {
		// 1. Direct native invite: capable + allowIncoming=all
		assert.equal(
			classifySmartSplitCandidate({
				did: 'did:plc:a',
				capable: true,
				allowIncoming: 'all',
				followedByViewerTarget: false,
				blocked: false
			}).bucket,
			'direct'
		);

		// 1b. Direct native invite: capable + allowIncoming=following + target follows viewer
		assert.equal(
			classifySmartSplitCandidate({
				did: 'did:plc:b',
				capable: true,
				allowIncoming: 'following',
				followedByViewerTarget: true,
				blocked: false
			}).bucket,
			'direct'
		);

		// 2a. Scoped link: not on Catbird Chat yet
		assert.equal(
			classifySmartSplitCandidate({
				did: 'did:plc:c',
				capable: false,
				allowIncoming: null,
				followedByViewerTarget: false,
				blocked: false
			}).bucket,
			'scopedLink'
		);

		// 2b. Scoped link: capable + allowIncoming=following + target does NOT follow viewer
		assert.equal(
			classifySmartSplitCandidate({
				did: 'did:plc:d',
				capable: true,
				allowIncoming: 'following',
				followedByViewerTarget: false,
				blocked: false
			}).bucket,
			'scopedLink'
		);

		// 3. Strictly excluded: capable + allowIncoming=none (`2a`)
		assert.equal(
			classifySmartSplitCandidate({
				did: 'did:plc:e',
				capable: true,
				allowIncoming: 'none',
				followedByViewerTarget: true,
				blocked: false
			}).bucket,
			'excludedNotAccepting'
		);

		// 4. Strictly excluded: blocked edge wins over everything
		assert.equal(
			classifySmartSplitCandidate({
				did: 'did:plc:f',
				capable: true,
				allowIncoming: 'all',
				followedByViewerTarget: true,
				blocked: true
			}).bucket,
			'excludedBlocked'
		);
	});

	it('resolves mixed-capability plan via injected deps', async () => {
		clearSmartSplitCache();
		__setSmartSplitDepsForTest({
			fetch: async () => new Response('{}', { status: 404 }),
			checkOptIn: async (dids) =>
				dids.map((did) => ({
					did,
					optedIn: did !== 'did:plc:notonchat'
				})),
			listOwnBlocks: async () => new Set(['did:plc:blocked']),
			fetchDeclarationAllowIncoming: async (did) => {
				if (did === 'did:plc:none') return 'none';
				if (did === 'did:plc:followonly') return 'following';
				if (did === 'did:plc:mutual') return 'following';
				return 'all';
			},
			fetchRelationships: async (_viewer, others) =>
				new Map(
					others.map((did) => [
						did,
						{
							did,
							followedBy: did === 'did:plc:mutual',
							blockedBy: did === 'did:plc:blockedby'
						}
					])
				)
		});

		try {
			const plan = await resolveSmartSplitPlan('did:plc:viewer', [
				{ did: 'did:plc:directall', handle: 'direct.bsky.social', displayName: 'Direct' },
				{ did: 'did:plc:mutual', handle: 'mutual.bsky.social', displayName: 'Mutual' },
				{ did: 'did:plc:notonchat', handle: 'newuser.bsky.social', displayName: 'New User' },
				{ did: 'did:plc:followonly', handle: 'follow.bsky.social', displayName: 'Follow Only' },
				{ did: 'did:plc:none', handle: 'closed.bsky.social', displayName: 'Closed' },
				{ did: 'did:plc:blocked', handle: 'blocked.bsky.social', displayName: 'Blocked' },
				{ did: 'did:plc:blockedby', handle: 'blockedby.bsky.social', displayName: 'Blocked By' }
			]);

			assert.deepEqual(
				plan.direct.map((c) => c.did),
				['did:plc:directall', 'did:plc:mutual']
			);
			assert.deepEqual(
				plan.scopedLink.map((c) => c.did),
				['did:plc:notonchat', 'did:plc:followonly']
			);
			assert.deepEqual(
				plan.excludedNotAccepting.map((c) => c.did),
				['did:plc:none']
			);
			assert.deepEqual(
				plan.excludedBlocked.map((c) => c.did),
				['did:plc:blocked', 'did:plc:blockedby']
			);
		} finally {
			__setSmartSplitDepsForTest(null);
		}
	});

	it('generates optional auto group titles cleanly', () => {
		assert.equal(generateAutoGroupTitle([]), 'New Group');
		assert.equal(
			generateAutoGroupTitle([{ did: 'did:plc:a', handle: 'alice.bsky.social', displayName: 'Alice' }]),
			'Alice'
		);
		assert.equal(
			generateAutoGroupTitle([
				{ did: 'did:plc:a', handle: 'alice.bsky.social', displayName: 'Alice' },
				{ did: 'did:plc:b', handle: 'bob.bsky.social', displayName: 'Bob' }
			]),
			'Alice & Bob'
		);
		assert.equal(
			generateAutoGroupTitle([
				{ did: 'did:plc:a', handle: 'alice.bsky.social', displayName: 'Alice' },
				{ did: 'did:plc:b', handle: 'bob.bsky.social', displayName: 'Bob' },
				{ did: 'did:plc:c', handle: 'carol.bsky.social', displayName: 'Carol' },
				{ did: 'did:plc:d', handle: 'dan.bsky.social', displayName: 'Dan' }
			]),
			'Alice, Bob & 2 others'
		);
	});
});

describe('QR code generator and invite error copy', () => {
	const manifest = JSON.parse(fs.readFileSync(MANIFEST_PATH, 'utf8'));

	it('encodes canonical invite URLs into valid ISO/IEC 18004 QR matrices & SVGs', () => {
		const url = manifest.fragmentVectors[0].canonicalUrl as string;
		const qr = generateQrMatrix(url);
		assert.ok(qr.version >= 6 && qr.version <= 14);
		assert.equal(qr.size, qr.version * 4 + 17);
		// Verify top-left finder pattern outer dark border + inner dark 3x3 square
		assert.equal(qr.modules[0][0], true);
		assert.equal(qr.modules[0][6], true);
		assert.equal(qr.modules[1][1], false);
		assert.equal(qr.modules[3][3], true);

		const rendered = qrMatrixToSvgPath(qr, 4);
		assert.equal(rendered.viewBoxSize, qr.size + 8);
		assert.ok(rendered.pathData.startsWith('M'));
		const svg = buildQrSvgDocument(url, 4);
		assert.ok(svg.includes('<svg') && svg.includes('viewBox='));
	});

	it('maps all invite-link protocol error codes to clear human copy', () => {
		for (const [code, expectedSubstring] of [
			['NotAllowedByInviteLink', 'specific accounts'],
			['BlockedRelationship', 'block'],
			['RemovedFromConversation', 'removed'],
			['GroupFull', 'maximum'],
			['DevicePendingApproval', 'approve'],
			['InviteLinkRevoked', 'revoked']
		] as const) {
			const desc = describeInviteLinkError(new Error(`${code}: server rejected`));
			assert.equal(desc.code, code);
			assert.ok(
				desc.message.toLowerCase().includes(expectedSubstring),
				`Expected "${expectedSubstring}" in "${desc.message}"`
			);
		}
	});
});
