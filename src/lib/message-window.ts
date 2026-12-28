import type { Message } from './tauri.ts';
import { applyReactionToMap, foldReactionsByAccount } from './did.ts';

type ReadPage = (before: string) => Promise<Message[]>;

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
		shallowAttachmentEqual(prev.image, next.image) &&
		shallowAttachmentEqual(prev.audio, next.audio) &&
		shallowAttachmentEqual(prev.embed, next.embed) &&
		shallowAttachmentEqual(prev.reply, next.reply) &&
		reactionsEqual(prev.reactions, foldedReactions)
	);
}

/** Reload the full range already visible, including rows beyond the most recent page. */
export async function readMessageWindow(
	previous: Message[],
	first: Message[],
	readOlder: ReadPage
) {
	let floor = Infinity;
	for (let i = 0; i < previous.length; i += 1) {
		const seq = previous[i].sequenceNumber;
		if (seq && seq > 0 && seq < floor) floor = seq;
	}
	const rows = new Map<string, Message>();
	let page = first;
	let before = Infinity;
	while (page.length) {
		for (let i = 0; i < page.length; i += 1) {
			rows.set(page[i].id, page[i]);
		}
		let oldest = Infinity;
		for (let i = 0; i < page.length; i += 1) {
			const seq = page[i].sequenceNumber || Infinity;
			if (seq < oldest) oldest = seq;
		}
		if (page.length < 50 || oldest <= floor || oldest >= before) break;
		before = oldest;
		page = await readOlder(String(before));
	}
	return Array.from(rows.values());
}

/** A row that carries nothing a person can read or see: control payloads and empty text. */
export function isHiddenRow(row: Message): boolean {
	if (row.messageType === 'reaction' || row.messageType === 'control') return true;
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

/**
 * Apply reaction rows to the messages they target and drop every hidden row.
 *
 * Reactions apply in sequence order, per sender and emoji (add/remove). A reaction whose target
 * is not in `rows` is ignored here and never rendered; it folds in on a later read once the
 * target is loaded.
 */
export function foldReactionRows(rows: Message[]): Message[] {
	const reactionRows = rows.filter((r) => r.messageType === 'reaction' && r.reaction);
	const visible = rows.filter((r) => !isHiddenRow(r));
	if (reactionRows.length === 0) return visible.length === rows.length ? rows : visible;
	reactionRows.sort(
		(a, b) => (a.sequenceNumber ?? 0) - (b.sequenceNumber ?? 0) || a.id.localeCompare(b.id)
	);
	const byId = new Map<string, Message>();
	for (const row of visible) byId.set(row.id.toLowerCase(), row);
	const folded = new Map<string, Record<string, string[]>>();
	for (const r of reactionRows) {
		const target = byId.get(r.reaction!.messageId.toLowerCase());
		if (!target) continue;
		const base = folded.get(target.id) ?? foldReactionsByAccount(target.reactions);
		folded.set(
			target.id,
			applyReactionToMap(base, r.senderDid, r.reaction!.emoji, r.reaction!.action)
		);
	}
	return visible.map((row) => {
		const reactions = folded.get(row.id);
		return reactions ? { ...row, reactions } : row;
	});
}

export function reconcileMessages(current: Message[], storedRows: Message[]): Message[] {
	const stored = foldReactionRows(storedRows);
	const previous = new Map<string, Message>();
	for (let i = 0; i < current.length; i += 1) {
		previous.set(current[i].id, current[i]);
	}
	const result = new Array<Message>(stored.length);
	for (let i = 0; i < stored.length; i += 1) {
		const row = stored[i];
		const prev = previous.get(row.id);
		const rawReactions = row.reactions ?? prev?.reactions;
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
	result.sort((a, b) => {
		const aHasSeq = !a.id.startsWith('temp-') && (a.sequenceNumber ?? 0) > 0;
		const bHasSeq = !b.id.startsWith('temp-') && (b.sequenceNumber ?? 0) > 0;
		if (aHasSeq && bHasSeq) {
			return a.sequenceNumber! - b.sequenceNumber! || a.id.localeCompare(b.id);
		}
		if (aHasSeq !== bHasSeq) {
			return aHasSeq ? -1 : 1;
		}
		return (
			parseTimestampMs(a.timestamp) - parseTimestampMs(b.timestamp) || a.id.localeCompare(b.id)
		);
	});
	return result;
}
