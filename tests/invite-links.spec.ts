import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
	CANONICAL_INVITE_URL_PREFIX,
	OAUTH_RETURN_TO_KEY,
	canonicalUuidToBytes,
	clearPendingInviteLink,
	consumePendingInviteAutoRedeem,
	decodeInviteLinkInput,
	encodeCanonicalDagCbor,
	markOAuthReturnToJoin,
	readPendingInviteLink,
	resolveOAuthCallbackDestination,
	savePendingInviteLink,
	type StorageLike
} from '#lib/invite-links.ts';
import { classifySmartSplitCandidate } from '#lib/smart-split.ts';

const inviteLinkId = '6b84df18-d3cc-4e62-9e95-ac6b11798810';
const sequencerDid = 'did:web:chat.catbird.blue';
const fragment = Buffer.from(
	encodeCanonicalDagCbor(new Map<string, string | number | Uint8Array>([
		['i', canonicalUuidToBytes(inviteLinkId)],
		['k', new Uint8Array(32).fill(7)],
		['s', sequencerDid],
		['v', 1]
	]))
).toString('base64url');
const inviteUrl = CANONICAL_INVITE_URL_PREFIX + fragment;

function memoryStorage(): StorageLike {
	const values = new Map<string, string>();
	return {
		getItem: (key) => values.get(key) ?? null,
		setItem: (key, value) => { values.set(key, value); },
		removeItem: (key) => { values.delete(key); }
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

describe('smart split', () => {
	const candidate = {
		did: 'did:plc:7iza6de2dwap2sbkpav7c6c6',
		capable: true,
		followedByViewerTarget: true,
		blocked: false
	};

	it('honors the known opt-out even when the capability signal is unavailable', () => {
		const result = classifySmartSplitCandidate({
			...candidate, capable: false, allowIncoming: 'none'
		});
		assert.equal(result.bucket, 'excludedNotAccepting');
	});

	it('honors blocks before routing and only directly adds followers under the following policy', () => {
		assert.equal(classifySmartSplitCandidate({
			...candidate, blocked: true, allowIncoming: 'all'
		}).bucket, 'excludedBlocked');
		assert.equal(classifySmartSplitCandidate({
			...candidate, followedByViewerTarget: false, allowIncoming: 'following'
		}).bucket, 'scopedLink');
		assert.equal(classifySmartSplitCandidate({
			...candidate, allowIncoming: 'following'
		}).bucket, 'direct');
	});
});
