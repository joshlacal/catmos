import type { FocusableTarget, SkipLinkDocument } from './skip-link.ts';

interface NavigationDocument extends SkipLinkDocument {
	querySelector(selector: string): FocusableTarget | null;
}

export function conversationRowId(conversationId: string): string {
	return `conversation-row-${conversationId}`;
}

/**
 * The compact layout hides one pane at a time. Use the actual rendered pane
 * after the update, since the viewport or active filter may have changed.
 */
export function focusConversationPane(
	doc: NavigationDocument,
	direction: 'forward' | 'backward',
	conversationId: string
): void {
	if (doc.querySelector('dialog[open]')) return;
	const thread = doc.getElementById('main-thread');
	const sidebar = doc.getElementById('sidebar');
	if (!thread || !sidebar) return;

	if (direction === 'forward') {
		const back = doc.getElementById('conversation-back');
		if (!sidebar.getClientRects().length && back?.getClientRects().length) {
			back.focus({ preventScroll: true });
		}
		return;
	}

	if (thread.getClientRects().length || !sidebar.getClientRects().length) return;
	const row = doc.getElementById(conversationRowId(conversationId));
	if (row?.getClientRects().length) {
		row.focus();
		return;
	}
	// Reading a conversation can remove it from the Unread filter.
	const filter = doc.querySelector('#sidebar input[name="sidebar-filter"]:checked');
	if (filter?.getClientRects().length) filter.focus();
	else sidebar.focus();
}
