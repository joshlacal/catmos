import type { Message } from '#lib/tauri.ts';

/**
 * Bounded per-conversation sequence watermark tracker used by the Tauri
 * `mls://platform-change` handler. Keeps memory strictly O(# active conversations)
 * instead of retaining an unbounded set of message IDs, and prevents duplicate
 * OS notifications for messages that already existed in SQLCipher before startup.
 */
export class ConversationSeqWatermarkTracker {
	private watermarks = new Map<string, number>();
	private seeded = false;

	get size(): number {
		return this.watermarks.size;
	}

	get isSeeded(): boolean {
		return this.seeded;
	}

	/**
	 * On the first call after sign-in / session restore, seeds the baseline
	 * sequence watermark for every existing conversation without notifying.
	 * On subsequent calls, prunes watermarks for conversations that are no
	 * longer active while preserving existing watermarks so newly arrived
	 * messages are still detected by `observeMessages`.
	 */
	seedFromConversations(items: ReadonlyArray<{ id: string; lastMessageSeq?: number }>): void {
		const activeIds = new Set<string>();
		for (const item of items) {
			activeIds.add(item.id);
			if (!this.seeded) {
				const seq =
					typeof item.lastMessageSeq === 'number' && Number.isFinite(item.lastMessageSeq)
						? Math.max(0, item.lastMessageSeq)
						: 0;
				const prev = this.watermarks.get(item.id) ?? 0;
				this.watermarks.set(item.id, Math.max(prev, seq));
			}
		}
		if (this.seeded) {
			for (const id of this.watermarks.keys()) {
				if (!activeIds.has(id)) {
					this.watermarks.delete(id);
				}
			}
		} else {
			this.seeded = true;
		}
	}

	/**
	 * Advances the sequence watermark for `conversationId` using confirmed rows
	 * read from local SQLCipher storage, returning only newly arrived messages
	 * strictly above the previous watermark (sorted by sequence number).
	 */
	observeMessages(conversationId: string, rows: ReadonlyArray<Message>): Message[] {
		const confirmed = rows
			.filter(
				(row) =>
					Boolean(row.id) &&
					!row.id.startsWith('temp-') &&
					typeof row.sequenceNumber === 'number' &&
					Number.isFinite(row.sequenceNumber) &&
					row.sequenceNumber > 0
			)
			.sort((a, b) => (a.sequenceNumber ?? 0) - (b.sequenceNumber ?? 0));

		if (confirmed.length === 0) {
			return [];
		}

		const maxSeq = confirmed[confirmed.length - 1].sequenceNumber ?? 0;

		// Before startup seeding finishes, record the baseline silently so pre-existing
		// SQLCipher history never triggers duplicate OS notifications.
		if (!this.seeded && !this.watermarks.has(conversationId)) {
			this.watermarks.set(conversationId, maxSeq);
			return [];
		}

		const prev = this.watermarks.get(conversationId) ?? 0;
		if (maxSeq <= prev) {
			return [];
		}

		this.watermarks.set(conversationId, maxSeq);
		return confirmed.filter((row) => (row.sequenceNumber ?? 0) > prev);
	}

	/**
	 * Advances a conversation's watermark when a message is delivered through
	 * another path (such as `mls-incoming-message`), preventing duplicate alerts.
	 */
	recordMessage(conversationId: string, sequenceNumber?: number): void {
		if (
			typeof sequenceNumber !== 'number' ||
			!Number.isFinite(sequenceNumber) ||
			sequenceNumber <= 0
		) {
			return;
		}
		const prev = this.watermarks.get(conversationId) ?? 0;
		if (sequenceNumber > prev) {
			this.watermarks.set(conversationId, sequenceNumber);
		}
	}

	delete(conversationId: string): void {
		this.watermarks.delete(conversationId);
	}

	reset(): void {
		this.watermarks.clear();
		this.seeded = false;
	}
}
