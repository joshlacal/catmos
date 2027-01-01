/**
 * Plain-language messages for refusals from the chat delivery service.
 *
 * Reads typed protocol codes directly from `WasmErrorPayload.code` (falling back to the safe
 * Tauri IPC adapter for legacy string errors) and routes every message through the centralized
 * catalog in `error-presenter.ts`.
 */

import { presentError } from './error-presenter.ts';
import { isScopeRefusal, SCOPE_REFUSAL_MESSAGE } from './scope-refusal.ts';
import { extractWasmErrorPayload } from './wasm-error.ts';
import { isWasmTrap, WASM_TRAP_MESSAGE } from './wasm-recovery.ts';

export type ConversationKind = 'direct' | 'group';

export interface ChatErrorDescription {
	/** Protocol error code, when one was found. */
	code: string | null;
	message: string;
	/** True when the same request may succeed if sent again unchanged. */
	retryable: boolean;
}

const KNOWN_DIRECT_CODES = [
	// Channel codes come first: matching is by substring, and some contain a general code.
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

function rawMessage(err: unknown): string {
	if (typeof err === 'string') return err;
	if (err && typeof err === 'object' && 'message' in err) {
		const message = (err as { message?: unknown }).message;
		if (typeof message === 'string') return message;
	}
	return '';
}

/** The protocol error code carried by a structured WASM payload or legacy delivery service refusal. */
export function chatErrorCode(err: unknown): string | null {
	const payload = extractWasmErrorPayload(err);
	if (payload) {
		return payload.code;
	}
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
	for (const code of KNOWN_DIRECT_CODES) {
		if (text.includes(code)) return code;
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
	const presented = presentError(err, {
		context: 'general',
		fallback,
		logDiagnostics: false
	});
	return {
		code: presented.code,
		message: presented.message,
		retryable: presented.retryable
	};
}

function logUnexpectedError(context: string, err: unknown, code: string | null): void {
	if (err === undefined || err === null) return;
	console.error('[catmos] Unexpected runtime error:', { context, code, error: err });
}

/** Plain-language description for invite-link and join-request errors. */
export function describeInviteLinkError(err: unknown): ChatErrorDescription {
	if (isWasmTrap(err)) {
		return { code: 'WasmTrap', message: WASM_TRAP_MESSAGE, retryable: true };
	}
	if (isScopeRefusal(err)) {
		return { code: 'InsufficientPermissions', message: SCOPE_REFUSAL_MESSAGE, retryable: false };
	}
	const fallback = 'Could not complete this invite link action.';
	const presented = presentError(err, {
		context: 'invite-link',
		fallback,
		logTag: 'invite-link',
		logDiagnostics: false
	});
	if (presented.message === fallback) {
		logUnexpectedError('invite-link', err, presented.code);
	}
	return {
		code: presented.code,
		message: presented.message,
		retryable: presented.retryable
	};
}

/** What to show when creating a conversation fails. */
export function describeCreateConversationError(
	err: unknown,
	kind: ConversationKind
): ChatErrorDescription {
	if (isWasmTrap(err)) {
		return { code: 'WasmTrap', message: WASM_TRAP_MESSAGE, retryable: true };
	}
	if (isScopeRefusal(err)) {
		return { code: 'InsufficientPermissions', message: SCOPE_REFUSAL_MESSAGE, retryable: false };
	}
	const fallback = 'Could not create conversation.';
	const presented = presentError(err, {
		context: kind === 'direct' ? 'create-direct' : 'create-group',
		fallback,
		logTag: `create-conversation:${kind}`,
		logDiagnostics: false
	});
	if (presented.message === fallback) {
		logUnexpectedError(`create-conversation:${kind}`, err, presented.code);
	}
	return {
		code: presented.code,
		message: presented.message,
		retryable: presented.retryable
	};
}

const INSPECTOR_CODES = new Set([
	'SpacesUnsupportedByPds',
	'ChannelAuthorizationRequired',
	'DelegationTokenRejected',
	'ChannelAccessDenied',
	'PublicReadSpaceForbidden',
	'ChannelAuthRateLimited',
	'RateLimitExceeded',
	'LastAdminCannotLeave',
	'LastAdminRequired',
	'PendingParticipantRoleChangeForbidden',
	'NotParticipant',
	'StaleCoordinates',
	'GroupFull',
	'BlockedRelationship',
	'NotFollowedByRecipient',
	'GroupInvitesDisabled',
	'RecipientNotReady',
	'DevicePendingApproval',
	'DirectParticipantMutationForbidden',
	'RateLimited',
	'CapacityUnavailable',
	'RelationshipPolicyUnavailable'
]);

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
	if (code && INSPECTOR_CODES.has(code)) {
		const presented = presentError(err, {
			context: 'inspector',
			fallback,
			logTag: context,
			logDiagnostics: false
		});
		return {
			code: presented.code,
			message: presented.message,
			retryable: presented.retryable
		};
	}
	if (err !== undefined && err !== null) {
		console.error('[catmos] Unexpected runtime error:', { context, code, error: err });
	}
	return {
		code,
		message: fallback,
		retryable: false
	};
}
