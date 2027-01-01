import type { Message } from './tauri.ts';
import { MAX_SAFE_TARGET_SEQ, unwrapStrictReplyEnvelope } from './chat-payload.ts';
import { applyReactionToMap, foldReactionsByAccount, isSameAccountDid } from './did.ts';

type ReadPage = (before: string, limit?: number) => Promise<Message[]>;

export const DEFAULT_MESSAGE_PAGE_SIZE = 50;
export const MAX_MESSAGE_WINDOW_LIMIT = 500;
// Count reads as well as distinct rows. Overlapping control pages can advance by only one row.
export const MAX_MESSAGE_PAGE_READS = Math.ceil(
	MAX_MESSAGE_WINDOW_LIMIT / DEFAULT_MESSAGE_PAGE_SIZE
);

const timestampMsCache = new Map<string, number>();

function parseTimestampMs(iso: string): number {
	const cached = timestampMsCache.get(iso);
	if (cached !== undefined) return cached;
	const parsed = Date.parse(iso);
	const ms = Number.isFinite(parsed) ? parsed : 0;
	if (timestampMsCache.size >= 4096) timestampMsCache.clear();
	timestampMsCache.set(iso, ms);
	return ms;
}

function reactionsEqual(
	a: Record<string, string[]> | undefined,
	b: Record<string, string[]> | undefined
): boolean {
	if (a === b) return true;
	const aKeys = a ? Object.keys(a) : [];
	const bKeys = b ? Object.keys(b) : [];
	if (aKeys.length !== bKeys.length) return false;
	for (let i = 0; i < aKeys.length; i += 1) {
		const k = aKeys[i];
		const av = a![k];
		const bv = b?.[k];
		if (!bv || av.length !== bv.length) return false;
		for (let j = 0; j < av.length; j += 1) {
			if (av[j] !== bv[j]) return false;
		}
	}
	return true;
}

function shallowAttachmentEqual(a: unknown, b: unknown): boolean {
	if (a === b) return true;
	if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
	const ak = Object.keys(a as Record<string, unknown>);
	const bk = Object.keys(b as Record<string, unknown>);
	if (ak.length !== bk.length) return false;
	for (let i = 0; i < ak.length; i += 1) {
		const key = ak[i];
		if ((a as Record<string, unknown>)[key] !== (b as Record<string, unknown>)[key]) {
			return false;
		}
	}
	return true;
}

function isMessageEquivalent(
	prev: Message,
	next: Message,
	foldedReactions: Record<string, string[]> | undefined
): boolean {
	return (
		prev.id === next.id &&
		prev.content === next.content &&
		prev.status === next.status &&
		prev.sequenceNumber === next.sequenceNumber &&
		prev.timestamp === next.timestamp &&
		prev.senderDid === next.senderDid &&
		prev.senderHandle === next.senderHandle &&
		prev.isOwn === next.isOwn &&
		prev.messageType === next.messageType &&
		Boolean(prev.edited) === Boolean(next.edited) &&
		prev.editedAt === next.editedAt &&
		Boolean(prev.deleted) === Boolean(next.deleted) &&
		shallowAttachmentEqual(prev.image, next.image) &&
		shallowAttachmentEqual(prev.audio, next.audio) &&
		shallowAttachmentEqual(prev.embed, next.embed) &&
		shallowAttachmentEqual(prev.reply, next.reply) &&
		reactionsEqual(prev.reactions, foldedReactions)
	);
}

/**
 * Compute a single bounded row limit large enough to refresh the currently loaded window
 * in one worker RPC while capping very deep scrollback at `MAX_MESSAGE_WINDOW_LIMIT`.
 */
export function computeMessageWindowLimit(previous: Message[]): number {
	let confirmedCount = 0;
	let minSeq = Infinity;
	let maxSeq = 0;
	for (let i = 0; i < previous.length; i += 1) {
		const row = previous[i];
		if (row.id.startsWith('temp-')) continue;
		confirmedCount += 1;
		const seq = row.sequenceNumber;
		if (seq && seq > 0) {
			if (seq < minSeq) minSeq = seq;
			if (seq > maxSeq) maxSeq = seq;
		}
	}
	if (confirmedCount <= DEFAULT_MESSAGE_PAGE_SIZE) {
		return DEFAULT_MESSAGE_PAGE_SIZE;
	}
	const seqSpan = maxSeq > 0 && minSeq <= maxSeq ? maxSeq - minSeq + 1 : confirmedCount;
	const target = Math.max(confirmedCount, seqSpan) + DEFAULT_MESSAGE_PAGE_SIZE;
	return Math.max(DEFAULT_MESSAGE_PAGE_SIZE, Math.min(MAX_MESSAGE_WINDOW_LIMIT, target));
}

export interface RawPageCursor {
	cursor: string;
	seq: number | null;
}

export interface ReadMessageWindowResult {
	rows: Message[];
	lastPage: Message[];
	paged: boolean;
	cursorStalled: boolean;
	exhausted: boolean;
}

/** Extract the oldest raw sequence (or non-temp row id) cursor from a fetched page. */
export function extractRawPageCursor(rows: Message[]): RawPageCursor | null {
	let minSeq = Infinity;
	let fallbackId: string | null = null;
	for (let i = 0; i < rows.length; i += 1) {
		const row = rows[i];
		const seq = row.sequenceNumber;
		if (typeof seq === 'number' && Number.isFinite(seq) && seq > 0 && seq < minSeq) {
			minSeq = seq;
		}
		if (fallbackId === null && row.id && !row.id.startsWith('temp-')) {
			fallbackId = row.id;
		}
	}
	if (Number.isFinite(minSeq)) {
		return { cursor: String(minSeq), seq: minSeq };
	}
	if (fallbackId !== null) {
		return { cursor: fallbackId, seq: null };
	}
	return null;
}

/** Verify that a newly extracted raw page cursor strictly advances and has not been seen before. */
export function hasCursorAdvanced(
	prev: RawPageCursor | null,
	next: RawPageCursor | null,
	seenCursors: Set<string>
): next is RawPageCursor {
	if (!next) return false;
	if (seenCursors.has(next.cursor)) return false;
	if (prev !== null && prev.seq !== null && (next.seq === null || next.seq >= prev.seq)) {
		return false;
	}
	return true;
}

/**
 * Reload the full range already visible, and keep paging past all-hidden/control pages using
 * the last raw sequence cursor until at least one visible row is found or a terminal response
 * (short/empty page, repeated/non-advancing cursor, or window cap) is reached.
 */
export async function readMessageWindowWithMeta(
	previous: Message[],
	first: Message[],
	readOlder: ReadPage
): Promise<ReadMessageWindowResult> {
	let floor = Infinity;
	for (let i = 0; i < previous.length; i += 1) {
		const seq = previous[i].sequenceNumber;
		if (seq && seq > 0 && seq < floor) floor = seq;
	}
	const rows = new Map<string, Message>();
	let page = first;
	let lastPage = first;
	let hasVisible = false;
	let paged = false;
	let cursorStalled = false;
	let pageSize = DEFAULT_MESSAGE_PAGE_SIZE;
	let exhausted = first.length < pageSize;
	let prevCursor: RawPageCursor | null = null;
	const seenCursors = new Set<string>();

	while (page.length) {
		lastPage = page;
		for (let i = 0; i < page.length; i += 1) {
			const row = page[i];
			rows.set(row.id, row);
			if (!hasVisible && !isHiddenRow(row)) {
				hasVisible = true;
			}
		}
		if (page.length < pageSize) {
			exhausted = true;
			break;
		}
		const cursor = extractRawPageCursor(page);
		if (!hasCursorAdvanced(prevCursor, cursor, seenCursors)) {
			cursorStalled = true;
			break;
		}
		const reachedFloor = !Number.isFinite(floor) || (cursor.seq !== null && cursor.seq <= floor);
		if (hasVisible && reachedFloor) {
			break;
		}
		if (rows.size >= MAX_MESSAGE_WINDOW_LIMIT || seenCursors.size + 1 >= MAX_MESSAGE_PAGE_READS) {
			break;
		}
		seenCursors.add(cursor.cursor);
		prevCursor = cursor;
		const remainingBudget = MAX_MESSAGE_WINDOW_LIMIT - rows.size;
		const neededSpan =
			Number.isFinite(floor) && cursor.seq !== null
				? Math.max(DEFAULT_MESSAGE_PAGE_SIZE, cursor.seq - floor)
				: DEFAULT_MESSAGE_PAGE_SIZE;
		const nextLimit = Math.max(1, Math.min(remainingBudget, neededSpan));
		paged = true;
		// A full final request smaller than 50 is a window boundary, not the end of history.
		pageSize = Math.min(DEFAULT_MESSAGE_PAGE_SIZE, nextLimit);
		page = await readOlder(cursor.cursor, nextLimit);
		if (page.length === 0) {
			lastPage = page;
			exhausted = true;
			break;
		}
	}
	return {
		rows: Array.from(rows.values()),
		lastPage,
		paged,
		cursorStalled,
		exhausted
	};
}

/** Reload the full range already visible, including rows beyond the most recent page. */
export async function readMessageWindow(
	previous: Message[],
	first: Message[],
	readOlder: ReadPage
) {
	const result = await readMessageWindowWithMeta(previous, first, readOlder);
	return result.rows;
}

/** A control mutation row that folds onto another message across pages and reloads. */
export function isControlMutationRow(row: Message): boolean {
	return (
		row.messageType === 'edit' || row.messageType === 'tombstone' || row.messageType === 'reaction'
	);
}

/** A row that carries nothing a person can read or see: control payloads and empty text. */
export function isHiddenRow(row: Message): boolean {
	if (
		row.messageType === 'reaction' ||
		row.messageType === 'control' ||
		row.messageType === 'edit' ||
		row.messageType === 'tombstone'
	) {
		return true;
	}
	if (row.deleted) return false;
	return (
		(row.messageType === undefined || row.messageType === 'text') &&
		!row.content.trim() &&
		!row.image &&
		!row.audio &&
		!row.audioAttachment &&
		!row.embed &&
		!row.id.startsWith('temp-')
	);
}

function isValidSafeSeq(seq: number | undefined): seq is number {
	return (
		typeof seq === 'number' && Number.isSafeInteger(seq) && seq >= 1 && seq <= MAX_SAFE_TARGET_SEQ
	);
}

function isSameConversation(a: string | undefined, b: string | undefined): boolean {
	const left = a?.trim().toLowerCase() ?? '';
	const right = b?.trim().toLowerCase() ?? '';
	if (!left || !right) return true;
	return left === right;
}

function matchesMutationTarget(mutationRow: Message, target: Message, targetSeq?: number): boolean {
	if (!isSameConversation(mutationRow.conversationId, target.conversationId)) return false;
	if (!isSameAccountDid(mutationRow.senderDid, target.senderDid)) return false;
	if (
		!isValidSafeSeq(targetSeq) ||
		!isValidSafeSeq(target.sequenceNumber) ||
		!isValidSafeSeq(mutationRow.sequenceNumber)
	) {
		return false;
	}
	if (targetSeq !== target.sequenceNumber || target.sequenceNumber >= mutationRow.sequenceNumber) {
		return false;
	}
	return true;
}

/**
 * Apply tombstone, edit, and reaction rows to the messages they target and drop every hidden row.
 *
 * - Incoming edits and tombstones must match both the target identifier and its positive safe
 *   `sequenceNumber` (`1..=9007199254740991`), and the target must strictly predate the mutation.
 * - Tombstones permanently dominate both earlier and later edits and reactions (author bare-DID only).
 * - Edits are author-only (bare DID), greatest conversation `sequenceNumber` wins, and never alter
 *   binary attachments.
 * - Reactions apply in sequence order, per sender and emoji (add/remove), skipping tombstoned targets.
 */
export function foldReactionRows(rows: Message[]): Message[] {
	const tombstoneRows = rows.filter((r) => r.messageType === 'tombstone' && r.tombstone);
	const editRows = rows.filter((r) => r.messageType === 'edit' && r.edit);
	const reactionRows = rows.filter((r) => r.messageType === 'reaction' && r.reaction);
	const visible = rows.filter((r) => !isHiddenRow(r));
	if (tombstoneRows.length === 0 && editRows.length === 0 && reactionRows.length === 0) {
		return visible.length === rows.length ? rows : visible;
	}

	const byId = new Map<string, Message>();
	for (const row of visible) byId.set(row.id.toLowerCase(), row);

	// Pass 1: Tombstones (permanent dominance regardless of arrival order)
	const tombstonedIds = new Set<string>();
	for (const row of visible) {
		if (row.deleted) tombstonedIds.add(row.id);
	}
	for (const t of tombstoneRows) {
		const target = byId.get(t.tombstone!.messageId.toLowerCase());
		if (!target) continue;
		if (!matchesMutationTarget(t, target, t.tombstone!.targetSeq)) continue;
		tombstonedIds.add(target.id);
	}

	// Pass 2: Edits (author-only, greatest conversation seq wins, skipped if tombstoned)
	const winningEdits = new Map<string, Message>();
	for (const e of editRows) {
		const target = byId.get(e.edit!.messageId.toLowerCase());
		if (!target || tombstonedIds.has(target.id)) continue;
		if (!matchesMutationTarget(e, target, e.edit!.targetSeq)) continue;
		const prevEdit = winningEdits.get(target.id);
		const eSeq = e.sequenceNumber ?? 0;
		const prevSeq = prevEdit?.sequenceNumber ?? -1;
		if (!prevEdit || eSeq > prevSeq || (eSeq === prevSeq && e.id.localeCompare(prevEdit.id) > 0)) {
			winningEdits.set(target.id, e);
		}
	}

	// Pass 3: Reactions (in sequence order, skipped if tombstoned)
	reactionRows.sort(
		(a, b) => (a.sequenceNumber ?? 0) - (b.sequenceNumber ?? 0) || a.id.localeCompare(b.id)
	);
	const folded = new Map<string, Record<string, string[]>>();
	for (const r of reactionRows) {
		const target = byId.get(r.reaction!.messageId.toLowerCase());
		if (!target || tombstonedIds.has(target.id)) continue;
		if (!isSameConversation(r.conversationId, target.conversationId)) continue;
		const base = folded.get(target.id) ?? foldReactionsByAccount(target.reactions);
		folded.set(
			target.id,
			applyReactionToMap(base, r.senderDid, r.reaction!.emoji, r.reaction!.action)
		);
	}

	return visible.map((row) => {
		if (tombstonedIds.has(row.id)) {
			return {
				...row,
				content: '',
				deleted: true,
				edited: false,
				editedAt: undefined,
				image: undefined,
				audio: undefined,
				audioAttachment: undefined,
				embed: undefined,
				reply: undefined,
				reactions: undefined
			};
		}
		const edit = winningEdits.get(row.id);
		const reactions = folded.get(row.id);
		if (!edit && !reactions) return row;
		const next: Message = { ...row };
		if (edit?.edit) {
			if (!next.reply) {
				const envelope = unwrapStrictReplyEnvelope(row.content);
				if (envelope?.reply) {
					next.reply = envelope.reply;
				}
			}
			next.content = edit.edit.replacementText;
			next.edited = true;
			next.editedAt = edit.timestamp;
		}
		if (reactions) {
			next.reactions = reactions;
		}
		return next;
	});
}

export const foldMessageMutations = foldReactionRows;

function compareMessages(a: Message, b: Message): number {
	const aHasSeq = !a.id.startsWith('temp-') && (a.sequenceNumber ?? 0) > 0;
	const bHasSeq = !b.id.startsWith('temp-') && (b.sequenceNumber ?? 0) > 0;
	if (aHasSeq && bHasSeq) {
		return a.sequenceNumber! - b.sequenceNumber! || a.id.localeCompare(b.id);
	}
	if (aHasSeq !== bHasSeq) {
		return aHasSeq ? -1 : 1;
	}
	return parseTimestampMs(a.timestamp) - parseTimestampMs(b.timestamp) || a.id.localeCompare(b.id);
}

/**
 * Swap an optimistic row for its committed server/worker `Message` in place while preserving
 * any folded reactions already attached to that message ID and maintaining strict weak order.
 */
export function reconcileCommittedSend(
	current: Message[],
	optimisticId: string,
	committed: Message
): Message[] {
	const existingCommitted = current.find((row) => row.id === committed.id);
	const rawReactions = committed.reactions ?? existingCommitted?.reactions;
	const folded = rawReactions ? foldReactionsByAccount(rawReactions) : undefined;
	const normalized: Message =
		existingCommitted && isMessageEquivalent(existingCommitted, committed, folded)
			? existingCommitted
			: folded
				? { ...committed, reactions: folded }
				: committed;

	const result: Message[] = [];
	let placed = false;
	for (let i = 0; i < current.length; i += 1) {
		const row = current[i];
		if (row.id === optimisticId) {
			if (!placed) {
				result.push(normalized);
				placed = true;
			}
			continue;
		}
		if (row.id === committed.id) {
			if (!placed) {
				result.push(normalized);
				placed = true;
			}
			continue;
		}
		result.push(row);
	}
	if (!placed) {
		result.push(normalized);
	}
	result.sort(compareMessages);
	return result;
}

function extractRetainedPrefix(current: Message[], storedRows: Message[]): Message[] {
	if (storedRows.length < MAX_MESSAGE_WINDOW_LIMIT || current.length === 0) {
		return [];
	}
	let oldestFetchedSeq = Infinity;
	const storedIds = new Set<string>();
	for (let i = 0; i < storedRows.length; i += 1) {
		const row = storedRows[i];
		storedIds.add(row.id);
		const seq = row.sequenceNumber;
		if (seq && seq > 0 && seq < oldestFetchedSeq) {
			oldestFetchedSeq = seq;
		}
	}
	if (!Number.isFinite(oldestFetchedSeq)) {
		return [];
	}
	const prefix: Message[] = [];
	for (let i = 0; i < current.length; i += 1) {
		const row = current[i];
		if (row.id.startsWith('temp-') || storedIds.has(row.id)) continue;
		const seq = row.sequenceNumber;
		if (seq && seq > 0 && seq < oldestFetchedSeq) {
			prefix.push(row);
		}
	}
	return prefix;
}

export function reconcileMessages(current: Message[], storedRows: Message[]): Message[] {
	const retainedPrefix = extractRetainedPrefix(current, storedRows);
	const mergedStoredRows =
		retainedPrefix.length > 0 ? [...retainedPrefix, ...storedRows] : storedRows;
	const stored = foldReactionRows(mergedStoredRows);
	const previous = new Map<string, Message>();
	for (let i = 0; i < current.length; i += 1) {
		previous.set(current[i].id, current[i]);
	}
	const result = new Array<Message>(stored.length);
	for (let i = 0; i < stored.length; i += 1) {
		const row = stored[i];
		const prev = previous.get(row.id);
		const rawReactions = row.deleted ? undefined : (row.reactions ?? prev?.reactions);
		const folded = rawReactions ? foldReactionsByAccount(rawReactions) : undefined;
		if (prev && isMessageEquivalent(prev, row, folded)) {
			result[i] = prev;
		} else {
			result[i] = folded ? { ...row, reactions: folded } : row;
		}
	}
	for (let i = 0; i < current.length; i += 1) {
		const row = current[i];
		if (row.id.startsWith('temp-') && (row.status === 'sending' || row.status === 'failed')) {
			result.push(row);
		}
	}
	result.sort(compareMessages);
	return result;
}
