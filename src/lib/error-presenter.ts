/**
 * Centralized UI error catalog and presenter for Catbird Chat.
 *
 * Every user-facing error surface (onboarding, backup settings, invite flows, conversation
 * creation, inspector actions, and connection status banners) routes errors through this module.
 *
 * Rules enforced here:
 * - Structured `WasmErrorPayload` values are classified by typed `code`, `category`, and
 *   `recoveryAction` (never by regex/substring matching on WASM diagnostic text).
 * - Legacy Tauri desktop IPC string/Error values pass through a safe adapter into the same
 *   catalog so desktop flows continue working without exposing raw internals.
 * - Raw `diagnostic` strings, SQLite codes, VFS names, OAuth scope strings, and HTTP JSON bodies
 *   are NEVER returned for UI rendering and are kept out of default production console logging
 *   (logged only in development builds or when `logDiagnostics: true` is explicitly passed).
 */

import {
	containsScopeString,
	errorText,
	isScopeRefusal,
	SCOPE_REFUSAL_MESSAGE
} from './scope-refusal.ts';
import {
	extractWasmErrorPayload,
	type WasmErrorCategory,
	type WasmErrorPayload,
	type WasmRecoveryAction
} from './wasm-error.ts';
import { isWasmTrap, WASM_TRAP_MESSAGE } from './wasm-recovery.ts';

export type ErrorContext =
	| 'general'
	| 'onboarding'
	| 'backup'
	| 'connection'
	| 'invite-link'
	| 'create-direct'
	| 'create-group'
	| 'inspector';

export interface PresentedError {
	code: string | null;
	category: WasmErrorCategory;
	recoveryAction: WasmRecoveryAction;
	retryable: boolean;
	message: string;
}

export interface PresentErrorOptions {
	context?: ErrorContext;
	fallback?: string;
	logTag?: string;
	logDiagnostics?: boolean;
	/** Allow verified, non-technical plain-English UI messages (e.g. local form validation). */
	allowSafePlainMessage?: boolean;
}

const CONTEXT_FALLBACKS: Record<ErrorContext, string> = {
	general: 'Something went wrong. Try again.',
	onboarding: 'We could not finish setting up Catbird Chat. Check your connection and try again.',
	backup: 'Something went wrong with your encrypted backup. Check your connection and try again.',
	connection: 'Connection interrupted. Try reconnecting.',
	'invite-link': 'Could not complete this invite link action.',
	'create-direct': 'Could not create conversation.',
	'create-group': 'Could not create conversation.',
	inspector: 'Action could not be completed.'
};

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
	'EpochMismatch',
	'NetworkError',
	'OpfsLockContention',
	'DuplicateWorkerOwnership',
	'OpfsPoolInitFailed',
	'ContextClosed',
	'WasmTrap'
]);

/**
 * Single centralized catalog of plain-language messages keyed by typed error code.
 * Never includes SQLite codes, VFS names, OAuth scope strings, or protocol jargon.
 */
const CODE_CATALOG: Record<string, string> = {
	// Storage / OPFS / Web Locks / SQLite
	WebLocksUnavailable:
		'Encrypted local storage is blocked in this browser window. Check your browser storage and privacy settings, or try a standard (non-private) window.',
	DuplicateWorkerOwnership:
		'Catbird Chat is already open in another tab or window. Close duplicate Catbird Chat tabs, then retry.',
	OpfsLockContention:
		'Local encrypted storage is busy in another tab. Close other Catbird Chat tabs and try again.',
	OpfsPoolInitFailed:
		'Catbird Chat could not open local encrypted storage. Check that browser storage is enabled and has free space, then retry.',
	SqliteError:
		'Local encrypted storage ran into an error. Close duplicate tabs or check your browser storage settings, then try again.',
	StorageError:
		'Could not access local encrypted storage on this browser. Check your browser storage settings and try again.',
	StorageFailed:
		'Could not access local encrypted storage on this browser. Check your browser storage settings and try again.',
	StorageSerializationError:
		'Local encrypted storage could not read saved chat data. Reload and try again.',
	StorageInternalError:
		'Local encrypted storage encountered an unexpected error. Reload and try again.',
	UnsupportedDataGeneration:
		'Your saved local chat data is from an older version and needs a clean reset. Retry to finish setting up.',
	LocalStateFormatUnsupported:
		'Your saved local chat data is from an older version and needs a clean reset. Retry to finish setting up.',
	ContextClosed: 'Catbird Chat closed its local storage session. Retry to reconnect.',

	// Auth / OAuth scopes / Device binding
	InsufficientPermissions: SCOPE_REFUSAL_MESSAGE,
	MissingOAuthScopes: SCOPE_REFUSAL_MESSAGE,
	Unauthorized: 'Your session expired. Sign in again to continue.',
	Forbidden: 'You do not have permission to perform this action.',
	DevicePendingApproval:
		'Approve this device from another device or unlock your encrypted backup first.',
	DeviceBindingError: 'This chat device needs to reconnect to your account.',
	InvalidKeyPackage: 'This chat device needs to reconnect to your account.',
	NoMatchingKeyPackage: 'This chat device needs to reconnect to your account.',
	KeyPackageDesyncDetected: 'This chat device needs to reconnect to your account.',

	// Backup / Recovery / Pairing
	InvalidRecoveryCode: 'That recovery code does not look right. Check it for typos and try again.',
	BackupNotFound:
		'We could not find a backup that matches. Check that the code is from this Bluesky account.',
	PairingSessionExpired: 'That code has expired. Start again to get a new one.',
	WrongPairingCode: 'That pairing code did not match. Check the digits and try again.',
	RecoveryAttentionConfirmationPending:
		'Your backup status still needs recovery code confirmation. Save your code and try again.',
	RecoveryAttentionAckUnsupported:
		'Confirming a saved recovery code is not supported on this build yet.',

	// Network / Rate limits
	NetworkError: 'Could not reach Catbird Chat. Check your connection and try again.',
	Timeout: 'The request timed out. Check your connection and try again.',
	RateLimited: 'Too many requests in a short time. Wait a moment, then try again.',
	CapacityUnavailable: 'The chat service is temporarily busy. Try again in a moment.',
	RelationshipPolicyUnavailable: 'The chat service is temporarily busy. Try again in a moment.',
	ServiceUnavailable: 'The chat service is temporarily busy. Try again in a moment.',

	// Protocol / Conversations / Membership
	BlockedRelationship: 'This action is blocked because of a block between accounts.',
	RemovedFromConversation: 'You are no longer a member of this conversation.',
	NotMember: 'You are not a member of this conversation.',
	ConversationNotFound: 'This conversation could not be found.',
	GroupFull: 'This group has reached its maximum size of 100 members.',
	LastAdminCannotLeave: 'Promote another member to admin before leaving this group.',
	LastAdminRequired:
		'At least one active admin must remain in this group. Promote another active member before demoting the last admin.',
	PendingParticipantRoleChangeForbidden:
		'Pending members must accept their invitation before their role can be changed.',
	NotParticipant: 'This person is not a participant in this group.',
	StaleCoordinates: 'The group state changed while updating. Try again in a moment.',
	DirectParticipantMutationForbidden: 'This action is only available for group conversations.',
	MessageTooLarge: 'This message is too large to send.',
	EpochMismatch: 'The group encryption state is updating. Try again in a moment.',
	ForkDetected: 'This conversation encryption state fell out of sync. Rejoin to continue.',
	DecryptionFailed: 'Could not decrypt this conversation state. Rejoin to continue.',
	InvalidCommit: 'This conversation encryption state fell out of sync. Rejoin to continue.',
	MergeFailed: 'This conversation encryption state is updating. Try again in a moment.',
	MessagesDisabled: 'This person is not accepting new chats on Catbird.',
	GroupInvitesDisabled: 'This person is not accepting group invitations on Catbird.',
	NotFollowedByRecipient: 'This person only accepts chats from people they follow.',
	InvitationLimitReached:
		'You have reached the limit for new chat invitations for now. Try again later.',
	RecipientNotReady: "This person isn't on Catbird Chat yet.",
	ConversationAlreadyExists: 'This conversation already exists. Reload to see it.',

	// Workspace channels
	SpacesUnsupportedByPds:
		'Your account server does not support workspace channels yet. Ask its host to add support, or use a server that has it.',
	ChannelAuthorizationRequired:
		'This channel needs to check your membership again. Try again in a moment.',
	DelegationTokenRejected:
		'Your access to this channel could not be verified. Refresh your session and try again.',
	ChannelAccessDenied: 'You do not have access to this channel.',
	PublicReadSpaceForbidden:
		'This channel cannot be used because its workspace is readable by anyone. Ask a workspace admin to fix its permissions.',
	ChannelAuthRateLimited: 'Too many requests in a short time. Wait a moment, then try again.',
	RateLimitExceeded: 'Too many requests in a short time. Wait a moment, then try again.',

	// Invite links
	NotAllowedByInviteLink:
		'This invite link is restricted to specific accounts and cannot be used with your signed-in account.',
	InviteLinkRevoked: 'This invite link has been revoked by a group admin.',
	InviteLinkExpired: 'This invite link has expired. Ask a group admin for a new link.',
	InviteLinkExhausted: 'This invite link has already reached its maximum number of uses.',
	InviteLinkNotFound: 'This invite link is no longer active or could not be found.',
	InviteLinkLimitReached:
		'This group already has the maximum of 10 active invite links. Revoke an unused link first.',
	JoinRequestNotFound: 'This join request is no longer pending.',

	// WASM trap
	WasmTrap: WASM_TRAP_MESSAGE
};

const CONTEXT_CODE_OVERRIDES: Partial<Record<ErrorContext, Record<string, string>>> = {
	'invite-link': {
		BlockedRelationship:
			'You cannot join this group because of a block between your account and a member.',
		RemovedFromConversation:
			'You were previously removed from this group and cannot rejoin using this invite link. Ask an admin to send a new link.',
		DevicePendingApproval:
			'Approve this device from another device or unlock your encrypted backup before joining.',
		DirectParticipantMutationForbidden: 'Invite links are only available for group conversations.',
		ChannelAuthorizationRequired:
			'This channel needs to check your membership before you can join. Try again in a moment.',
		ChannelAccessDenied: 'You do not have permission to join this channel.',
		PublicReadSpaceForbidden:
			'This channel cannot be joined because its workspace is readable by anyone.'
	},
	'create-direct': {
		RelationshipPolicyUnavailable:
			'Catbird could not check whether this person accepts new chats, because one of the services it asks did not answer. Nothing was sent. Try again in a moment.',
		CapacityUnavailable:
			'The chat service is busy right now. Nothing was sent. Try again in a moment.',
		GroupInvitesDisabled: 'One of these people is not accepting group invitations on Catbird.',
		NotFollowedByRecipient: 'This person only accepts new chats from people they follow.',
		BlockedRelationship: 'You cannot start a chat with this person.',
		RecipientNotReady: "This person isn't on Catbird Chat yet."
	},
	'create-group': {
		RelationshipPolicyUnavailable:
			'Catbird could not check whether one of these people accepts new chats, because one of the services it asks did not answer. Nothing was sent. Try again in a moment.',
		CapacityUnavailable:
			'The chat service is busy right now. Nothing was sent. Try again in a moment.',
		GroupInvitesDisabled: 'One of these people is not accepting group invitations on Catbird.',
		NotFollowedByRecipient: 'One of these people only accepts invitations from people they follow.',
		BlockedRelationship: 'You cannot start a chat with one of these people.',
		RecipientNotReady: "One of these people isn't on Catbird Chat yet."
	},
	inspector: {
		LastAdminCannotLeave:
			'You are the last admin in this group. Promote another member to admin before leaving.',
		BlockedRelationship: 'This action cannot be completed because of a block between accounts.',
		NotFollowedByRecipient: 'One of these people only accepts invitations from people they follow.',
		GroupInvitesDisabled: 'One of these people is not accepting group invitations on Catbird.',
		RecipientNotReady: "One of these people isn't on Catbird Chat yet.",
		DevicePendingApproval:
			'Approve this device from another device or unlock your encrypted backup before continuing.'
	},
	backup: {
		InsufficientPermissions:
			'Catbird Chat needs one more permission from Bluesky. Sign in again to grant it.',
		MissingOAuthScopes:
			'Catbird Chat needs one more permission from Bluesky. Sign in again to grant it.'
	},
	connection: {
		Unauthorized: 'Your session expired. Sign in again to reconnect.',
		Forbidden: 'Your chat device could not be verified. Reconnect this device in settings.',
		DeviceBindingError: 'Your chat device needs to reconnect to your account.',
		RemovedFromConversation: 'You no longer have access to this conversation.',
		NotMember: 'You are no longer a member of this conversation.',
		EpochMismatch: 'Your conversation encryption state needs to sync again.'
	}
};

const CATEGORY_FALLBACKS: Record<WasmErrorCategory, string> = {
	storage:
		'Could not access local encrypted storage on this browser. Close duplicate tabs or check your browser storage settings, then try again.',
	auth: 'Your session needs attention. Sign in again to continue.',
	network: 'Could not reach Catbird Chat. Check your connection and try again.',
	backup: 'Something went wrong with your encrypted backup. Check your connection and try again.',
	protocol: 'The chat service could not complete that request. Try again.',
	validation: 'Check the information you entered and try again.',
	internal: 'Something went wrong. Try again.'
};

const KNOWN_PROTOCOL_CODES = [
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
	'ServiceUnavailable',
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

/** Returns true if `text` looks like raw technical/diagnostic text that must never be shown. */
export function containsRawTechnicalDetails(text: string): boolean {
	if (!text) return true;
	if (text.length > 220) return true;
	if (containsScopeString(text)) return true;
	return (
		/\b(?:GET|POST|PUT|DELETE|PATCH)\s+\S+/i.test(text) ||
		/\breturned\s+HTTP\b/i.test(text) ||
		/\bHTTP\s+\d{3}\b/i.test(text) ||
		/\/xrpc\//i.test(text) ||
		/[{}]/.test(text) ||
		/\b(?:blue\.catbird|com\.atproto|app\.bsky)\.[a-z0-9._-]+/i.test(text) ||
		/\b(?:MLSError|StorageError|ApiError|WasmError|WasmSqliteError|RuntimeError|TypeError|ReferenceError|SyntaxError|DOMException)\b/.test(
			text
		) ||
		/\b(?:SQLITE_[A-Z_]+|sqlite3?[a-z_]*|sqlcipher|opfs(?:-sahpool)?|multipleciphers-opfs|sahpool|vfs)\b/i.test(
			text
		) ||
		/\b(?:ATProto\s+Spaces|Labyrinth|Partridge|Clean-Slate)\b/i.test(text) ||
		/\bPRF\b/.test(text) ||
		/^(?:Internal error|Invalid state|Invalid input|SQLite error|Error|Failed):/i.test(text) ||
		/\bpanicked\b|\b0x[0-9a-f]{4,}\b|\n\s*at\s+/i.test(text) ||
		/\b(?:failed|error):\s*\d{3}\b/i.test(text)
	);
}

function extractLegacyHttpStatus(text: string): number | null {
	const match = /(?:returned\s+HTTP|HTTP|failed:)\s+(\d{3})\b/i.exec(text);
	if (!match) return null;
	const status = Number(match[1]);
	return Number.isFinite(status) ? status : null;
}

function extractLegacyProtocolCode(text: string): string | null {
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
				// Fall through to pattern match.
			}
		}
		const match = /"error"\s*:\s*"([A-Za-z]+)"/.exec(text.slice(marker));
		if (match) return match[1];
	}
	for (const code of KNOWN_PROTOCOL_CODES) {
		if (text.includes(code)) return code;
	}
	return null;
}

function messageForHttpStatus(status: number): {
	code: string;
	category: WasmErrorCategory;
	recoveryAction: WasmRecoveryAction;
	retryable: boolean;
	message: string;
} | null {
	if (status === 429) {
		return {
			code: 'RateLimited',
			category: 'network',
			recoveryAction: 'retry',
			retryable: true,
			message: CODE_CATALOG.RateLimited
		};
	}
	if (status === 401) {
		return {
			code: 'Unauthorized',
			category: 'auth',
			recoveryAction: 'reauthenticate',
			retryable: false,
			message: CODE_CATALOG.Unauthorized
		};
	}
	if (status === 403) {
		return {
			code: 'Forbidden',
			category: 'auth',
			recoveryAction: 'rebind',
			retryable: false,
			message: CODE_CATALOG.Forbidden
		};
	}
	if (status === 404) {
		return {
			code: 'NotFound',
			category: 'protocol',
			recoveryAction: 'none',
			retryable: false,
			message: 'The requested chat item could not be found.'
		};
	}
	if (status === 408 || status === 502 || status === 503 || status === 504) {
		return {
			code: 'ServiceUnavailable',
			category: 'network',
			recoveryAction: 'retry',
			retryable: true,
			message: 'The chat service is temporarily unavailable. Try again in a moment.'
		};
	}
	if (status >= 500) {
		return {
			code: 'ServiceUnavailable',
			category: 'network',
			recoveryAction: 'retry',
			retryable: true,
			message: 'The chat service ran into a temporary error. Try again in a moment.'
		};
	}
	return null;
}

/**
 * Safe adapter for legacy non-structured errors (e.g. Tauri desktop IPC strings or JS `Error`s).
 * Classifies known error patterns into a `WasmErrorPayload`-compatible structure.
 */
function adaptLegacyError(err: unknown): {
	code: string | null;
	category: WasmErrorCategory;
	recoveryAction: WasmRecoveryAction;
	retryable: boolean;
	httpStatus: number | null;
	raw: string;
} {
	const raw = errorText(err).trim();
	const lower = raw.toLowerCase();
	const httpStatus = extractLegacyHttpStatus(raw);

	if (isScopeRefusal(raw)) {
		return {
			code: 'InsufficientPermissions',
			category: 'auth',
			recoveryAction: 'reauthenticate',
			retryable: false,
			httpStatus,
			raw
		};
	}

	const protocolCode = extractLegacyProtocolCode(raw);
	if (protocolCode) {
		let recoveryAction: WasmRecoveryAction = 'none';
		let category: WasmErrorCategory = 'protocol';
		if (protocolCode === 'Unauthorized') {
			recoveryAction = 'reauthenticate';
			category = 'auth';
		} else if (protocolCode === 'Forbidden' || protocolCode === 'DevicePendingApproval') {
			recoveryAction = 'rebind';
			category = 'auth';
		} else if (protocolCode === 'RemovedFromConversation' || protocolCode === 'NotMember') {
			recoveryAction = 'access-ended';
		} else if (protocolCode === 'EpochMismatch') {
			recoveryAction = 'rejoin';
		} else if (RETRYABLE_CODES.has(protocolCode)) {
			recoveryAction = 'retry';
			category = 'network';
		}
		return {
			code: protocolCode,
			category,
			recoveryAction,
			retryable: RETRYABLE_CODES.has(protocolCode),
			httpStatus,
			raw
		};
	}

	// Backup / recovery phrases from Tauri IPC
	if (
		lower.includes('checksum') ||
		lower.includes('invalid recovery code') ||
		lower.includes('bad recovery')
	) {
		return {
			code: 'InvalidRecoveryCode',
			category: 'backup',
			recoveryAction: 'none',
			retryable: false,
			httpStatus,
			raw
		};
	}
	if (lower.includes('no backup') || lower.includes('no archive')) {
		return {
			code: 'BackupNotFound',
			category: 'backup',
			recoveryAction: 'none',
			retryable: false,
			httpStatus,
			raw
		};
	}
	if (lower.includes('session not found') || lower.includes('pairing expired')) {
		return {
			code: 'PairingSessionExpired',
			category: 'backup',
			recoveryAction: 'retry',
			retryable: true,
			httpStatus,
			raw
		};
	}
	if (lower.includes('still needs recovery code confirmation')) {
		return {
			code: 'RecoveryAttentionConfirmationPending',
			category: 'backup',
			recoveryAction: 'retry',
			retryable: true,
			httpStatus,
			raw
		};
	}
	if (lower.includes('confirming a saved recovery code is not supported')) {
		return {
			code: 'RecoveryAttentionAckUnsupported',
			category: 'backup',
			recoveryAction: 'none',
			retryable: false,
			httpStatus,
			raw
		};
	}

	// Storage / OPFS / SQLite / Web Locks phrases
	if (lower.includes('web locks') || lower.includes('owner lock unavailable')) {
		return {
			code: 'WebLocksUnavailable',
			category: 'storage',
			recoveryAction: 'check-storage',
			retryable: false,
			httpStatus,
			raw
		};
	}
	if (lower.includes('another worker') || lower.includes('live owner')) {
		return {
			code: 'DuplicateWorkerOwnership',
			category: 'storage',
			recoveryAction: 'close-duplicate-tabs',
			retryable: true,
			httpStatus,
			raw
		};
	}
	if (lower.includes('opfs') && (lower.includes('lock') || lower.includes('busy'))) {
		return {
			code: 'OpfsLockContention',
			category: 'storage',
			recoveryAction: 'close-duplicate-tabs',
			retryable: true,
			httpStatus,
			raw
		};
	}
	if (
		/\b(?:opfs|indexeddb|idb|sqlite|sqlcipher|quotaexceeded|storage\s+unavailable|access\s+handle|sahpool)\b/i.test(
			raw
		)
	) {
		return {
			code: 'StorageError',
			category: 'storage',
			recoveryAction: 'check-storage',
			retryable: true,
			httpStatus,
			raw
		};
	}

	// Auth / connection recovery phrases from Tauri IPC
	if (lower.includes('401') || lower.includes('unauthorized') || lower.includes('expired')) {
		return {
			code: 'Unauthorized',
			category: 'auth',
			recoveryAction: 'reauthenticate',
			retryable: false,
			httpStatus,
			raw
		};
	}
	if (
		lower.includes('access ended') ||
		lower.includes('not a member') ||
		lower.includes('not_member')
	) {
		return {
			code: 'NotMember',
			category: 'protocol',
			recoveryAction: 'access-ended',
			retryable: false,
			httpStatus,
			raw
		};
	}
	if (
		lower.includes('403') ||
		lower.includes('forbidden') ||
		lower.includes('binding') ||
		lower.includes('dpop') ||
		lower.includes('signer')
	) {
		return {
			code: 'DeviceBindingError',
			category: 'auth',
			recoveryAction: 'rebind',
			retryable: false,
			httpStatus,
			raw
		};
	}
	if (lower.includes('rejoin') || lower.includes('not joined') || lower.includes('epoch')) {
		return {
			code: 'EpochMismatch',
			category: 'protocol',
			recoveryAction: 'rejoin',
			retryable: true,
			httpStatus,
			raw
		};
	}

	if (
		/\b(?:failed to fetch|load failed|network\s*error|network\s*down|err_network|econnrefused|econnreset|enotfound|offline|timed?\s*out|timeout|aborted)\b/i.test(
			raw
		)
	) {
		return {
			code: 'NetworkError',
			category: 'network',
			recoveryAction: 'retry',
			retryable: true,
			httpStatus,
			raw
		};
	}

	return {
		code: null,
		category: 'internal',
		recoveryAction: 'retry',
		retryable: false,
		httpStatus,
		raw
	};
}

function lookupOwnString(
	record: Readonly<Record<string, string>> | undefined,
	key: string
): string | null {
	if (!record || !Object.hasOwn(record, key)) return null;
	const value = record[key];
	return typeof value === 'string' ? value : null;
}

function lookupCatalogMessage(code: string, context: ErrorContext): string | null {
	const contextOverrides = Object.hasOwn(CONTEXT_CODE_OVERRIDES, context)
		? CONTEXT_CODE_OVERRIDES[context]
		: undefined;
	const contextOverride = lookupOwnString(contextOverrides, code);
	if (contextOverride !== null) return contextOverride;
	return lookupOwnString(CODE_CATALOG, code);
}

function isDevelopmentDiagnosticsDefault(): boolean {
	return import.meta.env?.DEV === true;
}

function shouldLogDiagnostics(explicit?: boolean): boolean {
	if (typeof explicit === 'boolean') return explicit;
	return isDevelopmentDiagnosticsDefault();
}

function logDiagnostic(
	context: string,
	err: unknown,
	code: string | null,
	diagnostic?: string
): void {
	if (err === undefined || err === null) return;
	console.error('[catmos] Unexpected runtime error:', {
		context,
		code,
		...(diagnostic ? { diagnostic } : {}),
		error: err
	});
}

function presentFromPayload(
	payload: WasmErrorPayload,
	context: ErrorContext,
	fallback: string,
	logTag: string,
	shouldLog: boolean
): PresentedError {
	if (shouldLog && payload.diagnostic) {
		console.warn('[catmos] Structured WASM error:', {
			context: logTag,
			code: payload.code,
			category: payload.category,
			recoveryAction: payload.recoveryAction,
			httpStatus: payload.httpStatus,
			diagnostic: payload.diagnostic
		});
	}

	const catalogMsg = lookupCatalogMessage(payload.code, context);
	if (catalogMsg) {
		return {
			code: payload.code,
			category: payload.category,
			recoveryAction: payload.recoveryAction,
			retryable: payload.retryable || RETRYABLE_CODES.has(payload.code),
			message: catalogMsg
		};
	}

	if (payload.httpStatus !== null) {
		const byStatus = messageForHttpStatus(payload.httpStatus);
		if (byStatus) {
			return {
				code: payload.code,
				category: payload.category,
				recoveryAction: payload.recoveryAction,
				retryable: payload.retryable || byStatus.retryable,
				message: byStatus.message
			};
		}
	}

	// Never leak `payload.diagnostic` to the UI; fall back to category or context copy.
	const categoryMessage =
		context === 'general' ? lookupOwnString(CATEGORY_FALLBACKS, payload.category) : fallback;
	return {
		code: payload.code,
		category: payload.category,
		recoveryAction: payload.recoveryAction,
		retryable: payload.retryable,
		message: categoryMessage || fallback
	};
}

/**
 * Centralized error presenter. Always returns safe, plain-language UI copy and never leaks
 * `WasmErrorPayload.diagnostic`, SQLite codes, VFS names, OAuth scopes, or raw HTTP JSON.
 */
export function presentError(err: unknown, options: PresentErrorOptions = {}): PresentedError {
	const context = options.context ?? 'general';
	const fallback =
		options.fallback ?? lookupOwnString(CONTEXT_FALLBACKS, context) ?? CONTEXT_FALLBACKS.general;
	const logTag = options.logTag ?? context;
	const logDiagnostics = shouldLogDiagnostics(options.logDiagnostics);

	// 1. WASM traps always bypass Rust Result serialization as WebAssembly.RuntimeError.
	if (isWasmTrap(err)) {
		return {
			code: 'WasmTrap',
			category: 'internal',
			recoveryAction: 'retry',
			retryable: true,
			message: WASM_TRAP_MESSAGE
		};
	}

	// 2. Typed WasmErrorPayload from catbird-mls-web (preserved across Comlink).
	const payload = extractWasmErrorPayload(err);
	if (payload) {
		return presentFromPayload(payload, context, fallback, logTag, logDiagnostics);
	}

	// 3. Safe adapter for Tauri IPC strings and JS runtime Errors.
	const adapted = adaptLegacyError(err);
	if (adapted.code) {
		const catalogMsg = lookupCatalogMessage(adapted.code, context);
		if (catalogMsg) {
			if (logDiagnostics && adapted.raw && containsRawTechnicalDetails(adapted.raw)) {
				console.warn('[catmos] Mapped runtime error:', {
					context: logTag,
					code: adapted.code,
					diagnostic: adapted.raw
				});
			}
			return {
				code: adapted.code,
				category: adapted.category,
				recoveryAction: adapted.recoveryAction,
				retryable: adapted.retryable,
				message: catalogMsg
			};
		}
	}

	if (adapted.httpStatus !== null) {
		const byStatus = messageForHttpStatus(adapted.httpStatus);
		if (byStatus) {
			return {
				code: adapted.code ?? byStatus.code,
				category: byStatus.category,
				recoveryAction: byStatus.recoveryAction,
				retryable: byStatus.retryable,
				message: byStatus.message
			};
		}
	}

	if (options.allowSafePlainMessage && adapted.raw && !containsRawTechnicalDetails(adapted.raw)) {
		return {
			code: adapted.code,
			category: adapted.category,
			recoveryAction: adapted.recoveryAction,
			retryable: adapted.retryable,
			message: adapted.raw
		};
	}

	if (logDiagnostics) {
		logDiagnostic(logTag, err, adapted.code, adapted.raw || undefined);
	}

	return {
		code: adapted.code,
		category: adapted.category,
		recoveryAction: adapted.recoveryAction,
		retryable: adapted.retryable,
		message: fallback
	};
}

/** Present an onboarding / enrollment error for `BlockedCard.svelte` and `describeEnrollmentError`. */
export function presentOnboardingError(
	err: unknown,
	options: Pick<PresentErrorOptions, 'logDiagnostics'> = {}
): PresentedError {
	return presentError(err, {
		context: 'onboarding',
		fallback: CONTEXT_FALLBACKS.onboarding,
		allowSafePlainMessage: true,
		logDiagnostics: options.logDiagnostics
	});
}

/** Present a backup / passkey / recovery / device-linking error. */
export function presentBackupError(
	err: unknown,
	fallback?: string,
	options: Pick<PresentErrorOptions, 'logDiagnostics'> = {}
): PresentedError {
	return presentError(err, {
		context: 'backup',
		fallback: fallback ?? CONTEXT_FALLBACKS.backup,
		logDiagnostics: options.logDiagnostics
	});
}

/** Present a connection status error for `connection.ts` and `ConnectionStatus.svelte`. */
export function presentConnectionError(
	err: unknown,
	options: Pick<PresentErrorOptions, 'allowSafePlainMessage' | 'fallback' | 'logDiagnostics'> = {}
): PresentedError {
	return presentError(err, {
		context: 'connection',
		fallback: options.fallback ?? CONTEXT_FALLBACKS.connection,
		allowSafePlainMessage: options.allowSafePlainMessage,
		logDiagnostics: options.logDiagnostics
	});
}
