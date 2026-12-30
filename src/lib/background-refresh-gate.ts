export const REQUEST_CONSENT_COOLDOWN_MS = 30_000;

/**
 * Decide whether a live `onMessage` or `messagesChanged` event should trigger a
 * local OPFS `api.getMessages` refresh for `conversationId`.
 *
 * Unselected, unopened background rooms are skipped so they do not issue Worker
 * IPC reads or hydrate `messages.byConversation` until the user opens them.
 * Rooms that are currently selected or already cached in `messages.byConversation`
 * still refresh to keep visible/cached threads up to date.
 */
export function shouldRefreshConversationMessages(
	conversationId: string | null | undefined,
	selectedId: string | null | undefined,
	cachedConversations: ReadonlyMap<string, unknown>
): boolean {
	if (!conversationId) return false;
	if (selectedId === conversationId) return true;
	return cachedConversations.has(conversationId);
}

export interface RequestConsentGate {
	shouldRefresh(
		changedId: string | null | undefined,
		knownConversationIds: ReadonlySet<string>,
		now?: number
	): boolean;
	reset(): void;
}

/**
 * Scope and throttle `api.listDirectRequests` reloads triggered by `messagesChanged`.
 *
 * Runs immediately on unscoped syncs (`!changedId`) or unknown conversation IDs
 * (which may represent newly arrived direct requests), and throttles repeated
 * events for known conversations behind `cooldownMs`.
 */
export function createRequestConsentGate(
	cooldownMs = REQUEST_CONSENT_COOLDOWN_MS
): RequestConsentGate {
	let lastRefreshedAt = 0;

	return {
		shouldRefresh(changedId, knownConversationIds, now = Date.now()) {
			const isUnscoped = !changedId;
			const isUnknownConversation = Boolean(changedId && !knownConversationIds.has(changedId));
			if (isUnscoped || isUnknownConversation || now - lastRefreshedAt >= cooldownMs) {
				lastRefreshedAt = now;
				return true;
			}
			return false;
		},
		reset() {
			lastRefreshedAt = 0;
		}
	};
}
