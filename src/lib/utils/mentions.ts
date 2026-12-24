/**
 * Pure local-only `@handle` mention autocomplete helpers for encrypted MLS chat.
 *
 * Strictly privacy-preserving: operates exclusively on the active conversation's
 * local member roster and cached profile metadata. Never performs network calls
 * or remote actor lookups.
 */

import { isSameAccountDid, stripDidFragment, tryNormalizeAccountDid } from '#lib/did.ts';

export interface ActiveMentionQuery {
	/** Text immediately following `@` up to the caret (empty string on bare `@`). */
	query: string;
	/** UTF-16 code-unit offset of the `@` character. */
	startIndex: number;
	/** UTF-16 code-unit offset of the caret (exclusive end of the active token). */
	endIndex: number;
}

export interface MentionProfileSource {
	did: string;
	handle?: string | null;
	displayName?: string | null;
	avatar?: string | null;
}

export interface MentionCandidate {
	did: string;
	handle: string;
	displayName?: string;
	avatar: string | null;
}

export interface MentionReplacement {
	text: string;
	cursor: number;
}

const OPENING_PUNCTUATION = new Set([
	'(',
	'[',
	'{',
	'<',
	'"',
	"'",
	'`',
	'«',
	'“',
	'‘',
	'「',
	'『',
	'（',
	'【'
]);

function isWhitespace(ch: string): boolean {
	return /\s/.test(ch);
}

function isMentionTriggerBoundary(prevChar: string | undefined): boolean {
	if (prevChar === undefined) return true;
	return isWhitespace(prevChar) || OPENING_PUNCTUATION.has(prevChar);
}

/**
 * Normalize a candidate handle for `@handle` mention insertion.
 * Returns `null` for empty strings, unresolved raw DIDs, `handle.invalid`,
 * or values containing whitespace.
 */
export function normalizeMentionHandle(raw: string | null | undefined): string | null {
	if (typeof raw !== 'string') return null;
	const cleaned = raw.trim().replace(/^@+/, '');
	if (!cleaned) return null;
	const lower = cleaned.toLowerCase();
	if (lower.startsWith('did:') || lower === 'handle.invalid') return null;
	if (/\s/.test(cleaned)) return null;
	return cleaned;
}

/**
 * Extract the active `@query` token ending at `cursor` (UTF-16 index matching
 * `HTMLTextAreaElement.selectionStart`), or `null` if the caret is not inside
 * a valid mention trigger.
 *
 * Rules:
 * - `@` must appear at start of text or immediately after whitespace or opening
 *   punctuation (never mid-word or in emails like `a@b.com`).
 * - No whitespace or second `@` may appear between `@` and `cursor`.
 */
export function extractActiveMentionQuery(
	text: string,
	cursor: number
): ActiveMentionQuery | null {
	if (!text || !Number.isFinite(cursor)) return null;
	const end = Math.max(0, Math.min(Math.trunc(cursor), text.length));
	if (end === 0) return null;

	for (let i = end - 1; i >= 0; i -= 1) {
		const ch = text[i];
		if (isWhitespace(ch)) {
			return null;
		}
		if (ch === '@') {
			const prevChar = i > 0 ? text[i - 1] : undefined;
			if (!isMentionTriggerBoundary(prevChar)) {
				return null;
			}
			return {
				query: text.slice(i + 1, end),
				startIndex: i,
				endIndex: end
			};
		}
	}

	return null;
}

/**
 * Build the deduplicated list of mentionable local group members for the active
 * encrypted conversation.
 *
 * - Strictly limited to `memberDids` (never pulls outsiders from `profilesCache`).
 * - Deduplicates multi-device MLS credentials (`did#device`) to one account.
 * - Excludes the signed-in user (`currentUserDid`).
 * - Skips members without a valid resolved handle (e.g. raw `did:` or empty).
 */
export function buildLocalMentionCandidates(params: {
	memberDids: readonly string[];
	currentUserDid: string | null | undefined;
	profilesCache: ReadonlyMap<string, MentionProfileSource>;
	fallbackHandlesByDid?: ReadonlyMap<string, string>;
}): MentionCandidate[] {
	const { memberDids, currentUserDid, profilesCache, fallbackHandlesByDid } = params;
	const seen = new Set<string>();
	const candidates: MentionCandidate[] = [];

	for (const rawDid of memberDids) {
		const accountDid = tryNormalizeAccountDid(rawDid);
		if (!accountDid || seen.has(accountDid)) continue;
		seen.add(accountDid);

		if (isSameAccountDid(accountDid, currentUserDid)) continue;

		const bareDid = stripDidFragment(rawDid);
		const profile =
			profilesCache.get(accountDid) ?? (bareDid ? profilesCache.get(bareDid) : undefined);

		const handle =
			normalizeMentionHandle(profile?.handle) ??
			normalizeMentionHandle(
				fallbackHandlesByDid?.get(accountDid) ??
					(bareDid ? fallbackHandlesByDid?.get(bareDid) : undefined)
			);
		if (!handle) continue;

		const displayName = profile?.displayName?.trim() || undefined;
		const avatar = profile?.avatar?.trim() || null;

		candidates.push({
			did: accountDid,
			handle,
			displayName,
			avatar
		});
	}

	return candidates;
}

function compareCandidatesDefault(a: MentionCandidate, b: MentionCandidate): number {
	const nameA = (a.displayName || a.handle).toLowerCase();
	const nameB = (b.displayName || b.handle).toLowerCase();
	if (nameA !== nameB) return nameA.localeCompare(nameB);
	const handleCmp = a.handle.toLowerCase().localeCompare(b.handle.toLowerCase());
	if (handleCmp !== 0) return handleCmp;
	return a.did.localeCompare(b.did);
}

function scoreCandidate(candidate: MentionCandidate, lowerQuery: string): number {
	const handleLower = candidate.handle.toLowerCase();
	const nameLower = candidate.displayName?.toLowerCase() ?? '';

	if (handleLower.startsWith(lowerQuery)) return 0;
	if (nameLower && nameLower.startsWith(lowerQuery)) return 1;
	if (nameLower) {
		const words = nameLower.split(/\s+/);
		if (words.some((word) => word.startsWith(lowerQuery))) return 2;
	}
	if (handleLower.includes(lowerQuery)) return 3;
	if (nameLower && nameLower.includes(lowerQuery)) return 4;
	return -1;
}

/**
 * Filter and rank local mention candidates case-insensitively against `query`.
 *
 * - On empty/bare `@`, returns all local candidates sorted deterministically.
 * - Prefix matches (handle prefix, displayName prefix, displayName word prefix)
 *   always rank ahead of substring matches.
 */
export function filterAndRankMentionCandidates(
	candidates: readonly MentionCandidate[],
	query: string
): MentionCandidate[] {
	const lowerQuery = query.trim().toLowerCase();
	if (!lowerQuery) {
		return [...candidates].sort(compareCandidatesDefault);
	}

	const scored: Array<{ candidate: MentionCandidate; rank: number }> = [];
	for (const candidate of candidates) {
		const rank = scoreCandidate(candidate, lowerQuery);
		if (rank >= 0) {
			scored.push({ candidate, rank });
		}
	}

	scored.sort((a, b) => {
		if (a.rank !== b.rank) return a.rank - b.rank;
		const handleCmp = a.candidate.handle
			.toLowerCase()
			.localeCompare(b.candidate.handle.toLowerCase());
		if (handleCmp !== 0) return handleCmp;
		return compareCandidatesDefault(a.candidate, b.candidate);
	});

	return scored.map((entry) => entry.candidate);
}

/**
 * Replace the active `@query` span up to the caret with `@<handle> `, returning
 * the updated text and new caret position immediately after the trailing space
 * while preserving any text after `mention.endIndex`.
 */
export function applyMentionSelection(
	text: string,
	mention: ActiveMentionQuery,
	handle: string
): MentionReplacement {
	const cleanHandle = normalizeMentionHandle(handle) ?? handle.trim().replace(/^@+/, '');
	const before = text.slice(0, mention.startIndex);
	const after = text.slice(mention.endIndex);
	const inserted = `@${cleanHandle} `;
	return {
		text: `${before}${inserted}${after}`,
		cursor: before.length + inserted.length
	};
}

/**
 * Compute the next active suggestion index with wrap-around for ArrowUp / ArrowDown.
 */
export function nextMentionIndex(currentIndex: number, delta: number, count: number): number {
	if (count <= 0) return 0;
	const base = Number.isFinite(currentIndex) ? Math.trunc(currentIndex) : 0;
	return (((base + delta) % count) + count) % count;
}
