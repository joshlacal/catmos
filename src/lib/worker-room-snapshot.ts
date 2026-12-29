export interface RoomSnapshot {
	updatedAtMs: number | null;
	unreadCount: number | null;
	lastSeq: number | null;
	epoch: number | null;
}

export interface RawConversationRow {
	conversation_id?: unknown;
	updated_at_ms?: unknown;
	unread_count?: unknown;
	last_seq?: unknown;
	epoch?: unknown;
}

function toFiniteNumberOrNull(value: unknown): number | null {
	if (value === null || value === undefined) return null;
	const n = Number(value);
	return Number.isFinite(n) ? n : null;
}

export function snapshotConversationRow(row: RawConversationRow): RoomSnapshot {
	return {
		updatedAtMs: toFiniteNumberOrNull(row.updated_at_ms),
		unreadCount: toFiniteNumberOrNull(row.unread_count),
		lastSeq: toFiniteNumberOrNull(row.last_seq),
		epoch: toFiniteNumberOrNull(row.epoch)
	};
}

export function hasComparableMetadata(snapshot: RoomSnapshot): boolean {
	return (
		snapshot.updatedAtMs !== null ||
		snapshot.unreadCount !== null ||
		snapshot.lastSeq !== null ||
		snapshot.epoch !== null
	);
}

/**
 * Returns true when every conversation row carries at least one comparable metadata field
 * (or there are no rows), allowing wildcard snapshot diffing without per-room `listMessages` scans.
 */
export function roomsHaveComparableMetadata(rows: RawConversationRow[]): boolean {
	return rows.every((row) => hasComparableMetadata(snapshotConversationRow(row)));
}

export function hasRoomSnapshotChanged(
	prev: RoomSnapshot | undefined,
	next: RoomSnapshot
): boolean {
	if (!prev) return true;
	if (!hasComparableMetadata(next)) return true;
	return (
		prev.updatedAtMs !== next.updatedAtMs ||
		prev.unreadCount !== next.unreadCount ||
		prev.lastSeq !== next.lastSeq ||
		prev.epoch !== next.epoch
	);
}

/**
 * Capture initial lightweight room snapshots from a single `listConversations` result
 * without issuing per-room `listMessages` queries.
 */
export function captureRoomSnapshots(
	rows: RawConversationRow[],
	target: Map<string, RoomSnapshot>
): Map<string, number> {
	target.clear();
	const initialHighWaterSeqs = new Map<string, number>();
	for (const row of rows) {
		const cid = typeof row?.conversation_id === 'string' ? row.conversation_id : '';
		if (!cid) continue;
		const snapshot = snapshotConversationRow(row);
		target.set(cid, snapshot);
		if (snapshot.lastSeq !== null && snapshot.lastSeq >= 0) {
			initialHighWaterSeqs.set(cid, snapshot.lastSeq);
		}
	}
	return initialHighWaterSeqs;
}

/**
 * Compare current conversation rows against `previousSnapshots`, update `previousSnapshots`
 * in place (including pruning removed rooms), and return only conversation IDs that changed.
 */
export function diffChangedRooms(
	rows: RawConversationRow[],
	previousSnapshots: Map<string, RoomSnapshot>
): string[] {
	const changedIds: string[] = [];
	const seenIds = new Set<string>();

	for (const row of rows) {
		const cid = typeof row?.conversation_id === 'string' ? row.conversation_id : '';
		if (!cid) continue;
		seenIds.add(cid);
		const next = snapshotConversationRow(row);
		const prev = previousSnapshots.get(cid);
		if (hasRoomSnapshotChanged(prev, next)) {
			changedIds.push(cid);
		}
		previousSnapshots.set(cid, next);
	}

	for (const existingId of previousSnapshots.keys()) {
		if (!seenIds.has(existingId)) {
			previousSnapshots.delete(existingId);
		}
	}

	return changedIds;
}
