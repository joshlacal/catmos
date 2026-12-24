/**
 * Plain-language handling of decrypted chat payloads that are not ordinary messages.
 *
 * Mirrors Catbird iOS `MLSChatPayloadPreview` (joshlacal/Catbird#215): a reaction, edit, read
 * receipt, typing frame or unknown payload type must never reach the screen as raw JSON.
 * Pure module: no store or DOM imports, so tests and the worker can share it.
 */

export interface ReactionPayload {
	messageId: string;
	emoji: string;
	action: 'add' | 'remove';
}

/** Control payload kinds that never render as a bubble. */
const REACTION_TYPE = 'reaction';
const GROUP_SETTINGS_TYPES = new Set(['adminRoster', 'adminAction']);
const MESSAGE_TYPES = new Set(['text', 'image', 'voice', 'system', 'event']);

function asObject(value: unknown): Record<string, unknown> | null {
	return value && typeof value === 'object' && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

function nonEmptyString(value: unknown): string | undefined {
	return typeof value === 'string' && value.trim() ? value : undefined;
}

/** Parse the `reaction` object of a reaction payload; `null` when malformed. */
export function parseReactionPayload(payload: Record<string, unknown>): ReactionPayload | null {
	const reaction = asObject(payload.reaction);
	if (!reaction) return null;
	const messageId = nonEmptyString(reaction.messageId ?? reaction.message_id)?.trim();
	const emoji = nonEmptyString(reaction.emoji)?.trim();
	if (!messageId || !emoji) return null;
	const action = String(reaction.action ?? 'add').toLowerCase() === 'remove' ? 'remove' : 'add';
	return { messageId: messageId.toLowerCase(), emoji, action };
}

/** Stand-in rows the engine writes at the place of a message this device cannot show. */
const GAP_STATUS_LINES: Record<string, string> = {
	'message.undecryptable': "This message couldn't be decrypted on this device",
	'message.unavailable': 'This message is no longer available'
};

/**
 * Fixed wording for the few system rows that are a status rather than something a person wrote:
 * a history backup change and the engine's stand-ins for a missing message. The conditions match
 * the ones the engine applies before it acts on a backup change. Everything else typed as a
 * system message is its sender's own text.
 */
function systemStatusLine(payload: Record<string, unknown>): string | undefined {
	if (
		typeof payload.historyBackupChange === 'boolean' &&
		payload.backupPolicy === 1 &&
		payload.noBackup === true
	) {
		return payload.historyBackupChange ? 'History backup turned on' : 'History backup turned off';
	}
	return typeof payload.text === 'string' && Object.hasOwn(GAP_STATUS_LINES, payload.text)
		? GAP_STATUS_LINES[payload.text]
		: undefined;
}

export type PayloadKind =
	/** Ordinary content (text, attachment, embed). */
	| { kind: 'content' }
	| { kind: 'reaction'; reaction: ReactionPayload | null }
	/** A control or unknown payload with no text: hidden from the timeline. */
	| { kind: 'control' }
	/** Something that happened, in fixed wording: shown as a short line that names the sender. */
	| { kind: 'event'; line: string };

/**
 * Classify a parsed payload. Apart from the fixed event lines, payloads that carry their own
 * `text`/`content`/`embed` are always content, whatever their `messageType`.
 */
export function classifyPayload(payload: Record<string, unknown>): PayloadKind {
	const messageType =
		typeof payload.messageType === 'string'
			? payload.messageType
			: typeof payload.type === 'string'
				? payload.type
				: 'text';
	if (messageType === REACTION_TYPE) {
		return { kind: 'reaction', reaction: parseReactionPayload(payload) };
	}
	if (GROUP_SETTINGS_TYPES.has(messageType)) return { kind: 'event', line: GROUP_SETTINGS_PREVIEW };
	const statusLine = messageType === 'system' ? systemStatusLine(payload) : undefined;
	if (statusLine) return { kind: 'event', line: statusLine };
	const hasBody =
		nonEmptyString(payload.text) !== undefined ||
		nonEmptyString(payload.content) !== undefined ||
		asObject(payload.embed) !== null;
	if (hasBody) return { kind: 'content' };
	// A text/system/etc. frame with no body is empty, not unknown; unknown types are control.
	if (MESSAGE_TYPES.has(messageType)) return { kind: 'content' };
	return { kind: 'control' };
}

export const REACTED_PREVIEW = (emoji: string) => `Reacted ${emoji} to a message`;
export const GROUP_SETTINGS_PREVIEW = 'Group settings updated';

/**
 * One line a person should read for a payload JSON string, or `null` when the payload is a
 * control message to skip (removed reaction, edit, receipt, unknown type). Returns `undefined`
 * when the string is not a control payload at all (caller keeps its normal handling).
 */
export function controlPayloadPreview(plaintextJson: string): string | null | undefined {
	const trimmed = plaintextJson.trim();
	if (!trimmed.startsWith('{')) return undefined;
	let parsed: Record<string, unknown> | null;
	try {
		parsed = asObject(JSON.parse(trimmed));
	} catch {
		return undefined;
	}
	if (!parsed) return undefined;
	const kind = classifyPayload(parsed);
	switch (kind.kind) {
		case 'reaction':
			return kind.reaction?.action === 'add' ? REACTED_PREVIEW(kind.reaction.emoji) : null;
		case 'event':
			return kind.line;
		case 'control':
			return null;
		default:
			return undefined;
	}
}

/**
 * True when an incoming row has no words to announce: a removed reaction, edit, receipt or
 * unknown payload. Web (worker rows) and desktop (Tauri `mls-incoming-message`) both use it.
 */
export function isSilentIncoming(row: { messageType?: string; content?: string | null }): boolean {
	return (row.messageType === 'reaction' || row.messageType === 'control') && !row.content?.trim();
}
