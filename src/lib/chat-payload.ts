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

export type PayloadKind =
	/** Ordinary content (text, attachment, embed, system line). */
	| { kind: 'content' }
	| { kind: 'reaction'; reaction: ReactionPayload | null }
	/** A control or unknown payload with no text: hidden from the timeline. */
	| { kind: 'control' }
	/** Group settings changed: shown as a short event line. */
	| { kind: 'groupSettings' };

/**
 * Classify a parsed payload. Payloads that carry their own `text`/`content`/`embed` are always
 * content, whatever their `messageType`.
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
	if (GROUP_SETTINGS_TYPES.has(messageType)) return { kind: 'groupSettings' };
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
		case 'groupSettings':
			return GROUP_SETTINGS_PREVIEW;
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
