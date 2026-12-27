import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import {
	CANONICAL_INVITE_URL_PREFIX,
	OAUTH_RETURN_TO_KEY,
	canonicalUuidToBytes,
	clearPendingInviteLink,
	computeInviteLinkExpiresAt,
	consumePendingInviteAutoRedeem,
	decodeInviteLinkInput,
	encodeCanonicalDagCbor,
	isInviteLinkExpired,
	markOAuthReturnToJoin,
	readPendingInviteLink,
	resolveOAuthCallbackDestination,
	savePendingInviteLink,
	syncExpiryPresetFromLink,
	type StorageLike
} from '#lib/invite-links.ts';
import { classifySmartSplitCandidate } from '#lib/smart-split.ts';
import { generateQrMatrix } from '#lib/qr.ts';
import { inviteLinksUi } from '#lib/stores/invite-links.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

const inviteLinkId = '6b84df18-d3cc-4e62-9e95-ac6b11798810';
const sequencerDid = 'did:web:chat.catbird.blue';
const fragment = Buffer.from(
	encodeCanonicalDagCbor(
		new Map<string, string | number | Uint8Array>([
			['i', canonicalUuidToBytes(inviteLinkId)],
			['k', new Uint8Array(32).fill(7)],
			['s', sequencerDid],
			['v', 1]
		])
	)
).toString('base64url');
const inviteUrl = CANONICAL_INVITE_URL_PREFIX + fragment;

function memoryStorage(): StorageLike {
	const values = new Map<string, string>();
	return {
		getItem: (key) => values.get(key) ?? null,
		setItem: (key, value) => {
			values.set(key, value);
		},
		removeItem: (key) => {
			values.delete(key);
		}
	};
}

describe('group invite continuity', () => {
	it('canonicalizes the web and app forms to the same fragment-only invite', () => {
		for (const input of [fragment, '#' + fragment, inviteUrl, 'blue.catbird://join#' + fragment]) {
			const parsed = decodeInviteLinkInput(input);
			assert.equal(parsed.inviteLinkId, inviteLinkId);
			assert.equal(parsed.sequencerDid, sequencerDid);
			assert.equal(parsed.canonicalUrl, inviteUrl);
		}
	});

	it('restores the invite after OAuth and consumes the auto-join intent once', () => {
		const storage = memoryStorage();
		savePendingInviteLink(fragment, storage);
		markOAuthReturnToJoin(storage);
		assert.equal(resolveOAuthCallbackDestination(storage), '/join');
		assert.equal(readPendingInviteLink(storage), inviteUrl);
		assert.equal(consumePendingInviteAutoRedeem(storage), true);
		assert.equal(consumePendingInviteAutoRedeem(storage), false);
		clearPendingInviteLink(storage);
		assert.equal(readPendingInviteLink(storage), null);
		assert.equal(resolveOAuthCallbackDestination(storage), '/');
	});

	it('returns to backup settings after its permission upgrade', () => {
		const storage = memoryStorage();
		savePendingInviteLink(inviteUrl, storage);
		storage.setItem(OAUTH_RETURN_TO_KEY, '/settings/backup');
		assert.equal(resolveOAuthCallbackDestination(storage), '/settings/backup');
	});

	it('clears an unconsumed OAuth return when the invite is dismissed', () => {
		const storage = memoryStorage();
		savePendingInviteLink(inviteUrl, storage);
		markOAuthReturnToJoin(storage);
		clearPendingInviteLink(storage);
		assert.equal(resolveOAuthCallbackDestination(storage), '/');
		assert.equal(consumePendingInviteAutoRedeem(storage), false);
	});
});

it('keeps the solo group banner on the replacement link and removes it on revocation', () => {
	const conversationId = '6b84df18-d3cc-4e62-9e95-ac6b11798811';
	const link = {
		inviteLinkId,
		conversationId,
		sequencerDid,
		generation: 1,
		createdSeq: 1,
		createdByDid: 'did:plc:7iza6de2dwap2sbkpav7c6c6',
		createdByDeviceId: '6b84df18-d3cc-4e62-9e95-ac6b11798812',
		inviteKeyId: 'test-key',
		mode: 'open' as const,
		useCount: 0,
		status: 'active',
		createdAt: '2026-12-02T12:00:00Z',
		inviteUrl
	};
	const replacement = {
		...link,
		inviteLinkId: conversationId,
		inviteUrl: inviteUrl + '-replacement'
	};

	inviteLinksUi.setSoloBanner(conversationId, 'Trail Planning', link);
	try {
		inviteLinksUi.reconcileSoloBanner(conversationId, replacement);
		const banner = get(inviteLinksUi).soloBanners[conversationId];
		assert.equal(banner?.link.inviteUrl, replacement.inviteUrl);
		assert.equal(banner?.title, 'Trail Planning');

		inviteLinksUi.reconcileSoloBanner(conversationId, null);
		assert.equal(get(inviteLinksUi).soloBanners[conversationId], undefined);
	} finally {
		inviteLinksUi.reset();
	}
});

describe('smart split', () => {
	const candidate = {
		did: 'did:plc:7iza6de2dwap2sbkpav7c6c6',
		capable: true,
		followedByViewerTarget: true,
		blocked: false
	};

	it('honors the known opt-out even when the capability signal is unavailable', () => {
		const result = classifySmartSplitCandidate({
			...candidate,
			capable: false,
			allowIncoming: 'none'
		});
		assert.equal(result.bucket, 'excludedNotAccepting');
	});

	it('honors blocks before routing and only directly adds followers under the following policy', () => {
		assert.equal(
			classifySmartSplitCandidate({
				...candidate,
				blocked: true,
				allowIncoming: 'all'
			}).bucket,
			'excludedBlocked'
		);
		assert.equal(
			classifySmartSplitCandidate({
				...candidate,
				followedByViewerTarget: false,
				allowIncoming: 'following'
			}).bucket,
			'scopedLink'
		);
		assert.equal(
			classifySmartSplitCandidate({
				...candidate,
				allowIncoming: 'following'
			}).bucket,
			'direct'
		);
	});
});

function expectedFormatBitsForMask(mask: number): number {
	const data = (0b00 << 3) | mask; // ECC Level M = 00
	let rem = data << 10;
	for (let i = 14; i >= 10; i -= 1) {
		if ((rem >>> i) & 1) rem ^= 0x537 << (i - 10);
	}
	return ((data << 10) | rem) ^ 0x5412;
}

const VALID_LEVEL_M_FORMATS = new Set(
	Array.from({ length: 8 }, (_, mask) => expectedFormatBitsForMask(mask))
);

describe('QR code ISO/IEC 18004 Fig. 25 format placement', () => {
	// Representative payloads hitting every supported Version 1..14 under Byte mode, ECC Level M.
	const payloadsByVersion: [number, string][] = [
		[1, 'https://a.co'],
		[2, 'https://catbird.blue/j#12'],
		[3, 'https://chat.catbird.blue/join#' + 'a'.repeat(10)],
		[4, 'https://chat.catbird.blue/join#' + 'b'.repeat(28)],
		[5, 'https://chat.catbird.blue/join#' + 'c'.repeat(50)],
		[6, 'https://chat.catbird.blue/join#' + 'd'.repeat(70)],
		[7, 'https://chat.catbird.blue/join#' + 'x'.repeat(85)],
		[8, inviteUrl],
		[9, 'https://chat.catbird.blue/join#' + 'f'.repeat(145)],
		[10, 'https://chat.catbird.blue/join#' + 'g'.repeat(175)],
		[11, 'https://chat.catbird.blue/join#' + 'h'.repeat(215)],
		[12, 'https://chat.catbird.blue/join#' + 'i'.repeat(255)],
		[13, 'https://chat.catbird.blue/join#' + 'j'.repeat(295)],
		[14, 'https://chat.catbird.blue/join#' + 'k'.repeat(330)]
	];

	it('places identical MSB-first BCH(15,5) format strings in both copies without overwriting the dark module across v1..v14', () => {
		for (const [expectedVersion, payload] of payloadsByVersion) {
			const matrix = generateQrMatrix(payload);
			assert.equal(
				matrix.version,
				expectedVersion,
				`payload length ${payload.length} should select v${expectedVersion}`
			);
			const { size, modules } = matrix;

			// Fixed dark module at (size - 8, 8)
			assert.equal(
				modules[size - 8][8],
				true,
				`v${expectedVersion}: dark module at (size-8, 8) must be dark`
			);

			// Copy 1 (MSB bit 14 -> LSB bit 0 around top-left finder):
			// (8,0..5) = bits 14..9, (8,7) = bit 8, (8,8) = bit 7, (7,8) = bit 6, (5..0,8) = bits 5..0
			const copy1Coords: [number, number][] = [
				[8, 0],
				[8, 1],
				[8, 2],
				[8, 3],
				[8, 4],
				[8, 5],
				[8, 7],
				[8, 8],
				[7, 8],
				[5, 8],
				[4, 8],
				[3, 8],
				[2, 8],
				[1, 8],
				[0, 8]
			];
			let copy1 = 0;
			for (const [r, c] of copy1Coords) {
				copy1 = (copy1 << 1) | (modules[r][c] ? 1 : 0);
			}

			// Copy 2 (MSB bit 14 -> LSB bit 0):
			// Bottom-left 7 bits (size-1..size-7, 8) = bits 14..8,
			// Top-right 8 bits (8, size-8..size-1) = bits 7..0
			const copy2Coords: [number, number][] = [];
			for (let i = 0; i < 7; i += 1) copy2Coords.push([size - 1 - i, 8]);
			for (let i = 0; i < 8; i += 1) copy2Coords.push([8, size - 8 + i]);
			let copy2 = 0;
			for (const [r, c] of copy2Coords) {
				copy2 = (copy2 << 1) | (modules[r][c] ? 1 : 0);
			}

			assert.equal(
				copy1,
				copy2,
				`v${expectedVersion}: format copy 1 (0b${copy1.toString(2).padStart(15, '0')}) must equal copy 2 (0b${copy2.toString(2).padStart(15, '0')})`
			);
			assert.ok(
				VALID_LEVEL_M_FORMATS.has(copy1),
				`v${expectedVersion}: format bits 0b${copy1.toString(2).padStart(15, '0')} must be a valid ECC Level M BCH(15,5) string`
			);
		}
	});
});

describe('invite link expiry preset helpers', () => {
	const baseNow = Date.parse('2026-12-27T12:00:00.000Z');

	it('selects keep whenever a link has expiresAt and never when unset', () => {
		assert.equal(syncExpiryPresetFromLink(undefined), 'never');
		assert.equal(syncExpiryPresetFromLink(null), 'never');
		assert.equal(syncExpiryPresetFromLink(''), 'never');
		assert.equal(syncExpiryPresetFromLink('2027-01-01T00:00:00.000Z'), 'keep');
		assert.equal(syncExpiryPresetFromLink('2026-12-27T18:00:00.000Z'), 'keep');
	});

	it('preserves existing expiresAt unchanged when reopening options with keep active', () => {
		// Previously, a 30d link reopened with 5 days remaining would bucket into 7d or 24h on save.
		const originalExpiresAt = '2027-01-01T12:00:00.000Z';
		const preset = syncExpiryPresetFromLink(originalExpiresAt);
		assert.equal(preset, 'keep');
		assert.equal(computeInviteLinkExpiresAt(preset, originalExpiresAt, baseNow), originalExpiresAt);
		assert.equal(isInviteLinkExpired(originalExpiresAt, baseNow), false);
	});

	it('refuses to submit an already-expired or invalid timestamp when keep is selected', () => {
		const pastExpiresAt = '2026-12-27T11:59:59.000Z';
		const exactNowExpiresAt = '2026-12-27T12:00:00.000Z';

		assert.equal(isInviteLinkExpired(pastExpiresAt, baseNow), true);
		assert.equal(isInviteLinkExpired(exactNowExpiresAt, baseNow), true);
		assert.equal(isInviteLinkExpired('not-a-date', baseNow), true);
		assert.equal(isInviteLinkExpired(null, baseNow), false);

		assert.throws(
			() => computeInviteLinkExpiresAt('keep', pastExpiresAt, baseNow),
			/already passed/i
		);
		assert.throws(
			() => computeInviteLinkExpiresAt('keep', exactNowExpiresAt, baseNow),
			/already passed/i
		);
		assert.throws(
			() => computeInviteLinkExpiresAt('keep', 'not-a-date', baseNow),
			/already passed/i
		);
		assert.throws(
			() => computeInviteLinkExpiresAt('keep', undefined, baseNow),
			/new expiry duration/i
		);
	});

	it('applies explicit presets relative to now and clears expiry on never', () => {
		const existing = '2027-01-05T00:00:00.000Z';
		assert.equal(computeInviteLinkExpiresAt('never', existing, baseNow), undefined);
		assert.equal(
			computeInviteLinkExpiresAt('24h', existing, baseNow),
			new Date(baseNow + 24 * 3_600_000).toISOString()
		);
		assert.equal(
			computeInviteLinkExpiresAt('7d', existing, baseNow),
			new Date(baseNow + 7 * 24 * 3_600_000).toISOString()
		);
		assert.equal(
			computeInviteLinkExpiresAt('30d', existing, baseNow),
			new Date(baseNow + 30 * 24 * 3_600_000).toISOString()
		);
	});
});

describe('invite link confirmation and unified private invite link labels', () => {
	it('gates co-admin replacement and approval toggle behind inline confirmation and keeps unified labels', () => {
		const settingsSrc = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/GroupInviteSettings.svelte'),
			'utf8'
		);
		const joinSrc = fs.readFileSync(path.join(SRC_ROOT, 'routes/join/+page.svelte'), 'utf8');

		// Typed pending confirmation state replaces boolean confirmingReset
		assert.doesNotMatch(settingsSrc, /\bconfirmingReset\b/);
		assert.match(
			settingsSrc,
			/'reset'\s*\|\s*'replace-coadmin'\s*\|\s*'toggle-approval'\s*\|\s*null/
		);
		assert.match(settingsSrc, /data-testid="confirm-reset-invite-link-btn"/);
		assert.match(settingsSrc, /data-testid="confirm-replace-coadmin-invite-link-btn"/);
		assert.match(settingsSrc, /data-testid="confirm-toggle-approval-btn"/);

		// Keep current expiry option
		assert.match(settingsSrc, /<option value="keep">/);
		assert.match(settingsSrc, /Keep current/);

		// Unified allowlisted link terminology across admin settings and join preview
		assert.match(settingsSrc, /Private invite links \(\{scopedLinks\.length\}\)/);
		assert.match(settingsSrc, /Private invite link revoked\./);
		assert.match(settingsSrc, /aria-label="Copy private invite link"/);
		assert.match(settingsSrc, /aria-label="Show QR code for private invite link"/);
		assert.doesNotMatch(settingsSrc, /Restricted link|Scoped invites|Scoped invite link/);

		assert.match(joinSrc, /<span>Private invite link<\/span>/);
		assert.doesNotMatch(joinSrc, /Private invite list/);
	});
});
