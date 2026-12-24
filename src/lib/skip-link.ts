export interface FocusableTarget {
	getClientRects(): { length: number };
	focus(options?: FocusOptions): void;
}

export interface SkipLinkDocument {
	getElementById(id: string): FocusableTarget | null;
}

/**
 * Resolve the visible primary landmark target for the global skip link.
 * Prefers `#main-thread` when rendered and visible, and falls back to `#sidebar`
 * on narrow mobile inbox views (`<= 767px`) where `#main-thread` is hidden until
 * a conversation is selected.
 */
export function resolveSkipLinkTarget(
	doc: SkipLinkDocument | null | undefined
): FocusableTarget | null {
	if (!doc) return null;
	const main = doc.getElementById('main-thread');
	if (main && main.getClientRects().length > 0) {
		return main;
	}
	const sidebar = doc.getElementById('sidebar');
	if (sidebar && sidebar.getClientRects().length > 0) {
		return sidebar;
	}
	return main ?? sidebar ?? null;
}

export function focusSkipLinkTarget(
	doc: SkipLinkDocument | null | undefined,
	event?: { preventDefault(): void }
): boolean {
	const target = resolveSkipLinkTarget(doc);
	if (!target) return false;
	event?.preventDefault();
	target.focus();
	return true;
}
