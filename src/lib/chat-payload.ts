/**
 * Plain-language handling of decrypted chat payloads that are not ordinary messages.
 *
 * Mirrors Catbird iOS `MLSChatPayloadPreview` (joshlacal/Catbird#215): a reaction, edit, read
 * receipt, typing frame or unknown payload type must never reach the screen as raw JSON.
 * Pure module: no store or DOM imports, so tests and the worker can share it.
 */

export const MAX_EDIT_REPLACEMENT_BYTES = 16_384;
export const MAX_SAFE_TARGET_SEQ = Number.MAX_SAFE_INTEGER; // 9_007_199_254_740_991

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function uuidToBytes(uuid: string): Uint8Array | null {
	const trimmed = uuid.trim();
	if (!UUID_RE.test(trimmed)) return null;
	const hex = trimmed.replace(/-/g, '');
	const bytes = new Uint8Array(16);
	for (let i = 0; i < 16; i += 1) {
		bytes[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
	}
	return bytes;
}

function bytesToUuid(bytes: Uint8Array): string | null {
	if (bytes.byteLength !== 16) return null;
	let hex = '';
	for (let i = 0; i < 16; i += 1) {
		hex += bytes[i].toString(16).padStart(2, '0');
	}
	return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

/** Encode a canonical UUID string as ATProto JSON `#identifierBytes` (`{ "$bytes": "<base64>" }`). */
export function encodeIdentifierBytes(uuid: string): { $bytes: string } {
	const bytes = uuidToBytes(uuid);
	if (!bytes) {
		throw new Error(`targetMessageId must be a valid UUID (16 identifier bytes): ${uuid.trim()}`);
	}
	let binary = '';
	for (let i = 0; i < bytes.length; i += 1) {
		binary += String.fromCharCode(bytes[i]);
	}
	return { $bytes: btoa(binary) };
}

/** Decode ATProto JSON `#identifierBytes` (`{ "$bytes": "<base64>" }` of exact 16 UUID bytes) into a canonical lowercase UUID string. */
export function decodeIdentifierBytes(value: unknown): string | null {
	const obj = asObject(value);
	if (!obj || Object.keys(obj).length !== 1) return null;
	const encoded = obj.$bytes;
	if (typeof encoded !== 'string' || !encoded.trim()) return null;
	try {
		const normalized = encoded.replace(/-/g, '+').replace(/_/g, '/');
		const padded = normalized.padEnd(Math.ceil(normalized.length / 4) * 4, '=');
		const binary = atob(padded);
		if (binary.length !== 16) return null;
		const bytes = new Uint8Array(16);
		for (let i = 0; i < 16; i += 1) {
			bytes[i] = binary.charCodeAt(i);
		}
		return bytesToUuid(bytes);
	} catch {
		return null;
	}
}

export function validateTargetSeq(targetSeq: number | undefined | null): number {
	if (targetSeq === undefined || targetSeq === null) {
		throw new Error(`targetSeq is required (expected 1..=${MAX_SAFE_TARGET_SEQ})`);
	}
	if (!Number.isSafeInteger(targetSeq) || targetSeq < 1 || targetSeq > MAX_SAFE_TARGET_SEQ) {
		throw new Error(`targetSeq ${targetSeq} is out of range (expected 1..=${MAX_SAFE_TARGET_SEQ})`);
	}
	return targetSeq;
}

export interface ReactionPayload {
	messageId: string;
	emoji: string;
	action: 'add' | 'remove';
}

export interface EditPayload {
	messageId: string;
	targetSeq?: number;
	replacementText: string;
}

export interface TombstonePayload {
	messageId: string;
	targetSeq?: number;
}

export interface StrictReplyEnvelope {
	text: string;
	reply: {
		messageId: string;
		senderDid: string;
		preview: string;
	};
}

/**
 * Unwrap ONLY an explicit Composer reply envelope (`{"text": string, "reply": ReplyReference}`
 * with no other keys). Pasted JSON examples (including edit/tombstone payloads or arbitrary JSON
 * objects containing a `text` key) return `null` so they survive as literal user text.
 */
export function unwrapStrictReplyEnvelope(content: string): StrictReplyEnvelope | null {
	const trimmed = content.trim();
	if (!trimmed.startsWith('{') || !trimmed.endsWith('}')) return null;
	let parsed: Record<string, unknown> | null;
	try {
		parsed = asObject(JSON.parse(trimmed));
	} catch {
		return null;
	}
	if (!parsed) return null;
	const keys = Object.keys(parsed);
	if (keys.length !== 2 || !keys.every((k) => k === 'text' || k === 'reply')) {
		return null;
	}
	if (typeof parsed.text !== 'string') return null;
	const replyObj = asObject(parsed.reply);
	if (!replyObj) return null;
	const messageId = nonEmptyString(replyObj.messageId)?.trim();
	const senderDid = nonEmptyString(replyObj.senderDid)?.trim();
	if (!messageId || !senderDid) return null;
	const preview = typeof replyObj.preview === 'string' ? replyObj.preview : '';
	return {
		text: parsed.text,
		reply: { messageId, senderDid, preview }
	};
}

/**
 * Explicitly mark user-authored text as a `messageType: "text"` payload before native/WASM
 * submission so pasted JSON examples describing edits or tombstones are never misinterpreted as
 * control frames by `canonical_labyrinth_frame_for_text`.
 */
export function encodeUserTextPayloadJson(content: string): string {
	const replyEnvelope = unwrapStrictReplyEnvelope(content);
	if (replyEnvelope) {
		return JSON.stringify({
			version: 1,
			messageType: 'text',
			text: replyEnvelope.text,
			reply: replyEnvelope.reply
		});
	}
	return JSON.stringify({
		version: 1,
		messageType: 'text',
		text: content
	});
}

/** Control payload kinds that never render as a bubble. */
const REACTION_TYPE = 'reaction';
const EDIT_TYPE = 'edit';
const TOMBSTONE_TYPES = new Set(['tombstone', 'delete']);
const GROUP_SETTINGS_TYPES = new Set(['adminRoster', 'adminAction']);
const MESSAGE_TYPES = new Set(['text', 'image', 'voice', 'system', 'event']);

const utf8Encoder = new TextEncoder();

export function utf8ByteLength(value: string): number {
	return utf8Encoder.encode(value).byteLength;
}

function asObject(value: unknown): Record<string, unknown> | null {
	return value && typeof value === 'object' && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

function nonEmptyString(value: unknown): string | undefined {
	return typeof value === 'string' && value.trim() ? value : undefined;
}

function positiveSeq(value: unknown): number | undefined {
	const n = typeof value === 'number' ? value : Number.NaN;
	return Number.isSafeInteger(n) && n >= 1 ? n : undefined;
}

function parseTargetIdValue(value: unknown): string | undefined {
	const str = nonEmptyString(value)?.trim();
	if (str) return str.toLowerCase();
	const decoded = decodeIdentifierBytes(value);
	return decoded ?? undefined;
}

function parseTargetRef(
	obj: Record<string, unknown>
): { messageId: string; targetSeq?: number } | null {
	const nested = asObject(obj.target);
	if (nested) {
		const mid = parseTargetIdValue(
			nested.targetMessageId ?? nested.target_message_id ?? nested.messageId ?? nested.message_id
		);
		if (mid) {
			const targetSeq = positiveSeq(nested.targetSeq ?? nested.target_seq ?? nested.seq);
			return { messageId: mid, ...(targetSeq ? { targetSeq } : {}) };
		}
	}
	const mid = parseTargetIdValue(
		obj.targetMessageId ?? obj.target_message_id ?? obj.messageId ?? obj.message_id
	);
	if (!mid) return null;
	const targetSeq = positiveSeq(obj.targetSeq ?? obj.target_seq);
	return { messageId: mid, ...(targetSeq ? { targetSeq } : {}) };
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

/** Parse the `edit` object of an edit payload (`editFrameBody` or legacy shorthand); `null` when malformed. */
export function parseEditPayload(payload: Record<string, unknown>): EditPayload | null {
	const edit = asObject(payload.edit);
	if (!edit) return null;
	const target = parseTargetRef(edit);
	if (!target) return null;
	const rawReplacement = edit.replacementText ?? edit.replacement_text ?? edit.text;
	if (typeof rawReplacement !== 'string' || !rawReplacement.trim()) return null;
	if (utf8ByteLength(rawReplacement) > MAX_EDIT_REPLACEMENT_BYTES) return null;
	return {
		messageId: target.messageId,
		...(target.targetSeq ? { targetSeq: target.targetSeq } : {}),
		replacementText: rawReplacement
	};
}

/** Parse the `tombstone` object of a tombstone payload (`tombstoneFrameBody`); `null` when malformed. */
export function parseTombstonePayload(payload: Record<string, unknown>): TombstonePayload | null {
	const tombstone = asObject(payload.tombstone ?? payload.delete);
	if (!tombstone) return null;
	const target = parseTargetRef(tombstone);
	if (!target) return null;
	return {
		messageId: target.messageId,
		...(target.targetSeq ? { targetSeq: target.targetSeq } : {})
	};
}

/** Build a canonical `editFrameBody`-backed payload JSON string. */
export function buildEditPayloadJson(
	targetMessageId: string,
	replacementText: string,
	targetSeq?: number,
	options?: { includeEmptyTextFallback?: boolean }
): string {
	const trimmedTarget = targetMessageId.trim();
	if (!trimmedTarget) throw new Error('targetMessageId must not be empty');
	const targetMessageIdBytes = encodeIdentifierBytes(trimmedTarget);
	const validatedSeq = validateTargetSeq(targetSeq);
	if (!replacementText.trim()) throw new Error('replacementText must not be empty');
	if (utf8ByteLength(replacementText) > MAX_EDIT_REPLACEMENT_BYTES) {
		throw new Error(
			`replacementText exceeds maximum length of ${MAX_EDIT_REPLACEMENT_BYTES} bytes`
		);
	}
	return JSON.stringify({
		version: 1,
		messageType: 'edit',
		...(options?.includeEmptyTextFallback ? { text: '' } : {}),
		edit: {
			$type: 'blue.catbird.chat.defs#editFrameBody',
			target: {
				targetSeq: validatedSeq,
				targetMessageId: targetMessageIdBytes
			},
			replacementText
		}
	});
}

/** Build a canonical `tombstoneFrameBody`-backed payload JSON string. */
export function buildTombstonePayloadJson(
	targetMessageId: string,
	targetSeq?: number,
	options?: { includeEmptyTextFallback?: boolean }
): string {
	const trimmedTarget = targetMessageId.trim();
	if (!trimmedTarget) throw new Error('targetMessageId must not be empty');
	const targetMessageIdBytes = encodeIdentifierBytes(trimmedTarget);
	const validatedSeq = validateTargetSeq(targetSeq);
	return JSON.stringify({
		version: 1,
		messageType: 'tombstone',
		...(options?.includeEmptyTextFallback ? { text: '' } : {}),
		tombstone: {
			$type: 'blue.catbird.chat.defs#tombstoneFrameBody',
			target: {
				targetSeq: validatedSeq,
				targetMessageId: targetMessageIdBytes
			}
		}
	});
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
	| { kind: 'edit'; edit: EditPayload | null }
	| { kind: 'tombstone'; tombstone: TombstonePayload | null }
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
	if (messageType === EDIT_TYPE) {
		return { kind: 'edit', edit: parseEditPayload(payload) };
	}
	if (TOMBSTONE_TYPES.has(messageType)) {
		return { kind: 'tombstone', tombstone: parseTombstonePayload(payload) };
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
 * control message to skip (removed reaction, edit, tombstone, receipt, unknown type). Returns
 * `undefined` when the string is not a control payload at all (caller keeps its normal handling).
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
		case 'edit':
		case 'tombstone':
			return null;
		case 'event':
			return kind.line;
		case 'control':
			return null;
		default:
			return undefined;
	}
}

/**
 * True when an incoming row has no words to announce: a removed reaction, edit, tombstone, receipt
 * or unknown payload. Web (worker rows) and desktop (Tauri `mls-incoming-message`) both use it.
 */
export function isSilentIncoming(row: { messageType?: string; content?: string | null }): boolean {
	return (
		(row.messageType === 'reaction' ||
			row.messageType === 'edit' ||
			row.messageType === 'tombstone' ||
			row.messageType === 'control') &&
		!row.content?.trim()
	);
}
