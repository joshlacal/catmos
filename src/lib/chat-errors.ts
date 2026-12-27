/**
 * Plain-language messages for refusals from the chat delivery service.
 *
 * The WASM client reports a refused request as
 * `POST <nsid> returned HTTP <status>: {"error":"<Code>",...}`, often behind
 * an `Internal error: ` prefix. This module finds the protocol code in that
 * text and says what happened and what the person can do about it.
 */

export type ConversationKind = 'direct' | 'group';

export interface ChatErrorDescription {
	/** Protocol error code, when one was found. */
	code: string | null;
	message: string;
	/** True when the same request may succeed if sent again unchanged. */
	retryable: boolean;
}

const RETRYABLE_CODES = new Set(['RelationshipPolicyUnavailable', 'CapacityUnavailable', 'RateLimited']);

function rawMessage(err: unknown): string {
	if (typeof err === 'string') return err;
	if (err && typeof err === 'object' && 'message' in err) {
		const message = (err as { message?: unknown }).message;
		if (typeof message === 'string') return message;
	}
	return '';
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
		'LastAdminCannotLeave'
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

function inviteErrorMessageForCode(code: string): string | null {
	switch (code) {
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
	const code = chatErrorCode(err);
	if (code) {
		const message = inviteErrorMessageForCode(code);
		if (message) return { code, message, retryable: RETRYABLE_CODES.has(code) };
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
	const code = chatErrorCode(err);
	if (code) {
		const message = messageForCode(code, kind);
		if (message) return { code, message, retryable: RETRYABLE_CODES.has(code) };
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
