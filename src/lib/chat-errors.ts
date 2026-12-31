/**
 * Plain-language messages for refusals from the chat delivery service.
 *
 * The WASM client reports a refused request as
 * `POST <nsid> returned HTTP <status>: {"error":"<Code>",...}`, often behind
 * an `Internal error: ` prefix. This module finds the protocol code in that
 * text and says what happened and what the person can do about it.
 */

import { isScopeRefusal, SCOPE_REFUSAL_MESSAGE } from './scope-refusal.ts';
import { isWasmTrap, WASM_TRAP_MESSAGE } from './wasm-recovery.ts';

export type ConversationKind = 'direct' | 'group';

export interface ChatErrorDescription {
	/** Protocol error code, when one was found. */
	code: string | null;
	message: string;
	/** True when the same request may succeed if sent again unchanged. */
	retryable: boolean;
}

const RETRYABLE_CODES = new Set([
	'RelationshipPolicyUnavailable',
	'CapacityUnavailable',
	'RateLimited',
	'RateLimitExceeded',
	'ChannelAuthRateLimited',
	'ChannelAuthorizationRequired',
	'DelegationTokenRejected',
	'ServiceUnavailable',
	'Timeout',
	'EpochMismatch'
]);

function rawMessage(err: unknown): string {
	if (typeof err === 'string') return err;
	if (err && typeof err === 'object' && 'message' in err) {
		const message = (err as { message?: unknown }).message;
		if (typeof message === 'string') return message;
	}
	return '';
}

function extractHttpStatus(text: string): number | null {
	const match = /(?:returned\s+HTTP|HTTP|failed:)\s+(\d{3})\b/i.exec(text);
	if (!match) return null;
	const status = Number(match[1]);
	return Number.isFinite(status) ? status : null;
}

function looksLikeRawTechnicalError(text: string): boolean {
	if (!text) return true;
	if (text.length > 200) return true;
	return (
		/\b(?:GET|POST|PUT|DELETE|PATCH)\s+\S+/i.test(text) ||
		/\breturned\s+HTTP\b/i.test(text) ||
		/\bHTTP\s+\d{3}\b/i.test(text) ||
		/\/xrpc\//i.test(text) ||
		/[{}]/.test(text) ||
		/\b(?:blue\.catbird|com\.atproto|app\.bsky)\.[a-z0-9._-]+/i.test(text) ||
		/\b(?:MLSError|StorageError|ApiError|WasmError|RuntimeError|TypeError|ReferenceError|SyntaxError|DOMException)\b/.test(
			text
		) ||
		/^(?:Internal error|Invalid state|Invalid input|Error|Failed):/i.test(text) ||
		/\bpanicked\b|\b0x[0-9a-f]{4,}\b|\n\s*at\s+/i.test(text) ||
		/\b(?:failed|error):\s*\d{3}\b/i.test(text)
	);
}

function isNetworkErrorText(text: string): boolean {
	return /\b(?:failed to fetch|load failed|network\s*error|network\s*down|err_network|econnrefused|econnreset|enotfound|offline|timed?\s*out|timeout|aborted)\b/i.test(
		text
	);
}

function isStorageErrorText(text: string): boolean {
	return /\b(?:opfs|indexeddb|idb|sqlite|sqlcipher|quotaexceeded|storage\s+unavailable|access\s+handle)\b/i.test(
		text
	);
}

/** The protocol error code carried by a delivery service refusal, if any. */
export function chatErrorCode(err: unknown): string | null {
	const text = rawMessage(err);
	const marker = text.indexOf(' returned HTTP ');
	if (marker !== -1) {
		const bodyStart = text.indexOf('{', marker);
		if (bodyStart !== -1) {
			try {
				const body: unknown = JSON.parse(text.slice(bodyStart));
				if (body && typeof body === 'object' && 'error' in body) {
					const code = (body as { error?: unknown }).error;
					if (typeof code === 'string' && /^[A-Za-z]+$/.test(code)) return code;
				}
			} catch {
				// Not JSON: fall through to the pattern below.
			}
		}
		const match = /"error"\s*:\s*"([A-Za-z]+)"/.exec(text.slice(marker));
		if (match) return match[1];
	}
	const knownDirectCodes = [
		'SpacesUnsupportedByPds',
		'ChannelAuthorizationRequired',
		'DelegationTokenRejected',
		'ChannelAccessDenied',
		'PublicReadSpaceForbidden',
		'ChannelAuthRateLimited',
		'RateLimitExceeded',
		'NotAllowedByInviteLink',
		'BlockedRelationship',
		'RemovedFromConversation',
		'GroupFull',
		'InviteLinkRevoked',
		'InviteLinkExpired',
		'InviteLinkExhausted',
		'InviteLinkNotFound',
		'InviteLinkLimitReached',
		'DevicePendingApproval',
		'JoinRequestNotFound',
		'DirectParticipantMutationForbidden',
		'LastAdminCannotLeave',
		'LastAdminRequired',
		'PendingParticipantRoleChangeForbidden',
		'NotParticipant',
		'StaleCoordinates',
		'RateLimited',
		'CapacityUnavailable',
		'RelationshipPolicyUnavailable',
		'MessagesDisabled',
		'GroupInvitesDisabled',
		'NotFollowedByRecipient',
		'InvitationLimitReached',
		'RecipientNotReady',
		'ConversationAlreadyExists',
		'ConversationNotFound',
		'NotMember',
		'MessageTooLarge',
		'EpochMismatch',
		'Unauthorized',
		'Forbidden'
	];
	for (const code of knownDirectCodes) {
		if (text.includes(code)) return code;
	}
	return null;
}

function logUnexpectedError(context: string, err: unknown, code: string | null): void {
	if (err === undefined || err === null) return;
	console.error('[catmos] Unexpected runtime error:', { context, code, error: err });
}

function generalMessageForCode(code: string): string | null {
	switch (code) {
		case 'SpacesUnsupportedByPds':
			return 'Your Personal Data Server does not support ATProto Spaces delegation tokens required for Atmosphere Group workspace channels. Ask your PDS provider to enable com.atproto.space.getDelegationToken or use a Spaces-enabled PDS.';
		case 'ChannelAuthorizationRequired':
			return 'This workspace channel requires fresh membership verification. Try again in a moment.';
		case 'DelegationTokenRejected':
			return 'Your workspace channel authorization could not be verified. Refresh your session and try again.';
		case 'ChannelAccessDenied':
			return 'You do not have access to this workspace channel.';
		case 'PublicReadSpaceForbidden':
			return 'This channel cannot be used because its workspace Space is configured as public-read. Ask a workspace admin to fix Space permissions.';
		case 'ChannelAuthRateLimited':
		case 'RateLimitExceeded':
			return 'Too many workspace authorization requests. Wait a moment, then try again.';
		case 'RateLimited':
			return 'Too many requests in a short time. Wait a moment, then try again.';
		case 'CapacityUnavailable':
		case 'RelationshipPolicyUnavailable':
		case 'ServiceUnavailable':
			return 'The chat service is temporarily busy. Try again in a moment.';
		case 'BlockedRelationship':
			return 'This action is blocked because of a block between accounts.';
		case 'RemovedFromConversation':
			return 'You are no longer a member of this conversation.';
		case 'NotMember':
			return 'You are not a member of this conversation.';
		case 'ConversationNotFound':
			return 'This conversation could not be found.';
		case 'GroupFull':
			return 'This group has reached its maximum size of 100 members.';
		case 'LastAdminCannotLeave':
			return 'Promote another member to admin before leaving this group.';
		case 'LastAdminRequired':
			return 'At least one active admin must remain in this group. Promote another active member before demoting the last admin.';
		case 'PendingParticipantRoleChangeForbidden':
			return 'Pending members must accept their invitation before their role can be changed.';
		case 'NotParticipant':
			return 'This person is not a participant in this group.';
		case 'StaleCoordinates':
			return 'The group state changed while updating. Try again in a moment.';
		case 'DevicePendingApproval':
			return 'Approve this device from another device or unlock your encrypted backup first.';
		case 'DirectParticipantMutationForbidden':
			return 'This action is only available for group conversations.';
		case 'MessageTooLarge':
			return 'This message is too large to send.';
		case 'EpochMismatch':
			return 'The group encryption state is updating. Try again in a moment.';
		case 'MessagesDisabled':
			return 'This person is not accepting new chats on Catbird.';
		case 'GroupInvitesDisabled':
			return 'This person is not accepting group invitations on Catbird.';
		case 'NotFollowedByRecipient':
			return 'This person only accepts chats from people they follow.';
		case 'RecipientNotReady':
			return "This person isn't on Catbird Chat yet.";
		case 'Unauthorized':
			return 'Your session expired. Sign in again to continue.';
		case 'Forbidden':
			return 'You do not have permission to perform this action.';
		default:
			return null;
	}
}

function messageForHttpStatus(status: number): { message: string; retryable: boolean } | null {
	if (status === 429) {
		return {
			message: 'Too many requests in a short time. Wait a moment, then try again.',
			retryable: true
		};
	}
	if (status === 401) {
		return {
			message: 'Your session expired. Sign in again to continue.',
			retryable: false
		};
	}
	if (status === 403) {
		return {
			message: 'You do not have permission to perform this action.',
			retryable: false
		};
	}
	if (status === 404) {
		return {
			message: 'The requested chat item could not be found.',
			retryable: false
		};
	}
	if (status === 408 || status === 502 || status === 503 || status === 504) {
		return {
			message: 'The chat service is temporarily unavailable. Try again in a moment.',
			retryable: true
		};
	}
	if (status >= 500) {
		return {
			message: 'The chat service ran into a temporary error. Try again in a moment.',
			retryable: true
		};
	}
	return null;
}

/**
 * Unified plain-language error translator for chat operations, worker traps,
 * delivery service refusals, network failures, and startup errors.
 * Never returns raw HTTP, JSON, or Rust error text.
 */
export function describeChatError(
	err: unknown,
	fallback = 'Something went wrong. Try again.'
): ChatErrorDescription {
	if (isWasmTrap(err)) {
		return {
			code: 'WasmTrap',
			message: WASM_TRAP_MESSAGE,
			retryable: true
		};
	}
	if (isScopeRefusal(err)) {
		return {
			code: 'InsufficientPermissions',
			message: SCOPE_REFUSAL_MESSAGE,
			retryable: false
		};
	}

	const code = chatErrorCode(err);
	if (code) {
		const mapped = generalMessageForCode(code);
		if (mapped) {
			return { code, message: mapped, retryable: RETRYABLE_CODES.has(code) };
		}
	}

	const raw = rawMessage(err).trim();
	const status = extractHttpStatus(raw);
	if (status !== null) {
		const byStatus = messageForHttpStatus(status);
		if (byStatus) {
			return { code, message: byStatus.message, retryable: byStatus.retryable };
		}
	}

	if (raw && isNetworkErrorText(raw)) {
		return {
			code,
			message: 'Could not reach Catbird Chat. Check your connection and try again.',
			retryable: true
		};
	}

	if (raw && isStorageErrorText(raw)) {
		return {
			code,
			message: 'Could not access local encrypted storage on this browser.',
			retryable: true
		};
	}

	const stripped = raw.replace(/^(?:Internal error|Invalid state|Invalid input):\s*/i, '').trim();
	if (stripped && !looksLikeRawTechnicalError(stripped) && !/Clean-Slate/i.test(stripped)) {
		return {
			code,
			message: stripped,
			retryable: false
		};
	}

	return {
		code,
		message: fallback,
		retryable: false
	};
}
function inviteErrorMessageForCode(code: string): string | null {
	switch (code) {
		case 'SpacesUnsupportedByPds':
			return 'Your Personal Data Server does not support ATProto Spaces delegation tokens required to join Atmosphere Group workspace channels.';
		case 'ChannelAuthorizationRequired':
			return 'This workspace channel requires membership verification before joining. Try again in a moment.';
		case 'DelegationTokenRejected':
			return 'Your workspace authorization token was rejected. Refresh your workspace session and try again.';
		case 'ChannelAccessDenied':
			return 'You do not have permission to join this workspace channel.';
		case 'PublicReadSpaceForbidden':
			return 'This channel cannot be joined because its workspace Space is configured as public-read.';
		case 'ChannelAuthRateLimited':
		case 'RateLimitExceeded':
			return 'Too many workspace authorization requests. Wait a moment, then try again.';
		case 'NotAllowedByInviteLink':
			return 'This invite link is restricted to specific accounts and cannot be used with your signed-in account.';
		case 'BlockedRelationship':
			return 'You cannot join this group because of a block between your account and a member.';
		case 'RemovedFromConversation':
			return 'You were previously removed from this group and cannot rejoin using this invite link. Ask an admin to send a new link.';
		case 'GroupFull':
			return 'This group has reached its maximum size of 100 members.';
		case 'InviteLinkRevoked':
			return 'This invite link has been revoked by a group admin.';
		case 'InviteLinkExpired':
			return 'This invite link has expired. Ask a group admin for a new link.';
		case 'InviteLinkExhausted':
			return 'This invite link has already reached its maximum number of uses.';
		case 'InviteLinkNotFound':
			return 'This invite link is no longer active or could not be found.';
		case 'InviteLinkLimitReached':
			return 'This group already has the maximum of 10 active invite links. Revoke an unused link first.';
		case 'DevicePendingApproval':
			return 'Approve this device from another device or unlock your encrypted backup before joining.';
		case 'JoinRequestNotFound':
			return 'This join request is no longer pending.';
		case 'DirectParticipantMutationForbidden':
			return 'Invite links are only available for group conversations.';
		case 'RateLimited':
			return 'Too many requests in a short time. Wait a moment, then try again.';
		case 'CapacityUnavailable':
		case 'RelationshipPolicyUnavailable':
			return 'The chat service is temporarily busy. Try again in a moment.';
		default:
			return null;
	}
}

/** Plain-language description for invite-link and join-request errors. */
export function describeInviteLinkError(err: unknown): ChatErrorDescription {
	if (isWasmTrap(err)) {
		return { code: 'WasmTrap', message: WASM_TRAP_MESSAGE, retryable: true };
	}
	const code = chatErrorCode(err);
	if (code) {
		const message = inviteErrorMessageForCode(code);
		if (message) return { code, message, retryable: RETRYABLE_CODES.has(code) };
	}
	if (isScopeRefusal(err)) {
		return { code: 'InsufficientPermissions', message: SCOPE_REFUSAL_MESSAGE, retryable: false };
	}
	logUnexpectedError('invite-link', err, code);
	return {
		code,
		message: 'Could not complete this invite link action.',
		retryable: false
	};
}

function messageForCode(code: string, kind: ConversationKind): string | null {
	const who = kind === 'direct' ? 'this person' : 'one of these people';
	switch (code) {
		case 'RelationshipPolicyUnavailable':
			return `Catbird could not check whether ${who} accepts new chats, because one of the services it asks did not answer. Nothing was sent. Try again in a moment.`;
		case 'CapacityUnavailable':
			return 'The chat service is busy right now. Nothing was sent. Try again in a moment.';
		case 'SpacesUnsupportedByPds':
			return 'Your Personal Data Server does not support ATProto Spaces delegation tokens required for Atmosphere Group workspace channels. Ask your PDS provider to enable com.atproto.space.getDelegationToken or use a Spaces-enabled PDS.';
		case 'ChannelAuthorizationRequired':
			return 'This workspace channel requires fresh membership verification. Try again in a moment.';
		case 'DelegationTokenRejected':
			return 'Your workspace channel authorization could not be verified. Refresh your session and try again.';
		case 'ChannelAccessDenied':
			return 'You do not have access to this workspace channel.';
		case 'PublicReadSpaceForbidden':
			return 'This channel cannot be used because its workspace Space is configured as public-read. Ask a workspace admin to fix Space permissions.';
		case 'ChannelAuthRateLimited':
		case 'RateLimitExceeded':
			return 'Too many workspace authorization requests. Wait a moment, then try again.';
		case 'RateLimited':
			return 'Too many requests in a short time. Wait a moment, then try again.';
		case 'MessagesDisabled':
			return 'This person is not accepting new chats on Catbird.';
		case 'GroupInvitesDisabled':
			return 'One of these people is not accepting group invitations on Catbird.';
		case 'NotFollowedByRecipient':
			return kind === 'direct'
				? 'This person only accepts new chats from people they follow.'
				: 'One of these people only accepts invitations from people they follow.';
		case 'BlockedRelationship':
			return kind === 'direct'
				? 'You cannot start a chat with this person.'
				: 'You cannot start a chat with one of these people.';
		case 'InvitationLimitReached':
			return 'You have reached the limit for new chat invitations for now. Try again later.';
		case 'RecipientNotReady':
			return kind === 'direct'
				? "This person isn't on Catbird Chat yet."
				: "One of these people isn't on Catbird Chat yet.";
		case 'ConversationAlreadyExists':
			return 'This conversation already exists. Reload to see it.';
		default:
			return null;
	}
}

/** What to show when creating a conversation fails. */
export function describeCreateConversationError(
	err: unknown,
	kind: ConversationKind
): ChatErrorDescription {
	if (isWasmTrap(err)) {
		return { code: 'WasmTrap', message: WASM_TRAP_MESSAGE, retryable: true };
	}
	const code = chatErrorCode(err);
	if (code) {
		const message = messageForCode(code, kind);
		if (message) return { code, message, retryable: RETRYABLE_CODES.has(code) };
	}
	if (isScopeRefusal(err)) {
		return { code: 'InsufficientPermissions', message: SCOPE_REFUSAL_MESSAGE, retryable: false };
	}
	logUnexpectedError(`create-conversation:${kind}`, err, code);
	return {
		code,
		message: 'Could not create conversation.',
		retryable: false
	};
}

function inspectorErrorMessageForCode(code: string): string | null {
	switch (code) {
		case 'LastAdminCannotLeave':
			return 'You are the last admin in this group. Promote another member to admin before leaving.';
		case 'GroupFull':
			return 'This group has reached its maximum size of 100 members.';
		case 'BlockedRelationship':
			return 'This action cannot be completed because of a block between accounts.';
		case 'NotFollowedByRecipient':
			return 'One of these people only accepts invitations from people they follow.';
		case 'GroupInvitesDisabled':
			return 'One of these people is not accepting group invitations on Catbird.';
		case 'RecipientNotReady':
			return "One of these people isn't on Catbird Chat yet.";
		case 'DevicePendingApproval':
			return 'Approve this device from another device or unlock your encrypted backup before continuing.';
		case 'DirectParticipantMutationForbidden':
			return 'This action is only available for group conversations.';
		case 'SpacesUnsupportedByPds':
			return 'Your Personal Data Server does not support ATProto Spaces delegation tokens required for Atmosphere Group workspace channels. Ask your PDS provider to enable com.atproto.space.getDelegationToken or use a Spaces-enabled PDS.';
		case 'ChannelAuthorizationRequired':
			return 'This workspace channel requires fresh membership verification. Try again in a moment.';
		case 'DelegationTokenRejected':
			return 'Your workspace channel authorization could not be verified. Refresh your session and try again.';
		case 'ChannelAccessDenied':
			return 'You do not have access to this workspace channel.';
		case 'PublicReadSpaceForbidden':
			return 'This channel cannot be used because its workspace Space is configured as public-read. Ask a workspace admin to fix Space permissions.';
		case 'ChannelAuthRateLimited':
		case 'RateLimitExceeded':
			return 'Too many workspace authorization requests. Wait a moment, then try again.';
		case 'RateLimited':
			return 'Too many requests in a short time. Wait a moment, then try again.';
		case 'CapacityUnavailable':
		case 'RelationshipPolicyUnavailable':
			return 'The chat service is temporarily busy. Try again in a moment.';
		default:
			return null;
	}
}

/**
 * Plain-language error formatter for ConversationInspector and QuarantineBanner actions.
 * Maps recognized protocol codes to user-friendly copy and logs unrecognized runtime,
 * WASM, or JavaScript exceptions to the console instead of leaking raw messages.
 */
export function describeInspectorError(
	err: unknown,
	fallback = 'Action could not be completed.',
	context = 'inspector'
): ChatErrorDescription {
	const code = chatErrorCode(err);
	if (code) {
		const message = inspectorErrorMessageForCode(code);
		if (message) return { code, message, retryable: RETRYABLE_CODES.has(code) };
	}
	logUnexpectedError(context, err, code);
	return {
		code,
		message: fallback,
		retryable: false
	};
}
