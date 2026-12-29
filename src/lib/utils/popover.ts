/**
 * Native Popover positioning fallbacks & roving keyboard navigation helpers.
 */

export type PopoverPlacement = 'top-end' | 'bottom-end' | 'bottom-start';

export type RovingMenuRole = 'menu' | 'toolbar';

export interface RovingMenuOptions {
	role: RovingMenuRole;
	orientation?: 'vertical' | 'horizontal';
	loop?: boolean;
	horizontalGroupSelector?: string;
	deferUntilOpen?: boolean;
}

export function supportsAnchorPositioning(): boolean {
	return (
		typeof CSS !== 'undefined' &&
		typeof CSS.supports === 'function' &&
		CSS.supports('position-area', 'block-end')
	);
}

/**
 * Manual viewport-clamped popover positioning for browsers without CSS Anchor Positioning.
 * Strictly gated behind `!CSS.supports('position-area', 'block-end')`.
 */
export function positionPopoverFallback(
	popover: HTMLElement,
	anchor: HTMLElement,
	placement: PopoverPlacement = 'bottom-end',
	gap = 6
): void {
	if (supportsAnchorPositioning()) return;
	if (typeof window === 'undefined') return;

	const margin = 8;
	const anchorRect = anchor.getBoundingClientRect();
	const popRect = popover.getBoundingClientRect();
	const width = popRect.width || popover.offsetWidth || 200;
	const height = popRect.height || popover.offsetHeight || 160;
	const vw = window.innerWidth;
	const vh = window.innerHeight;

	let top: number;
	let left: number;

	if (placement === 'top-end') {
		top = anchorRect.top - height - gap;
		if (top < margin) {
			top = anchorRect.bottom + gap;
		}
		left = anchorRect.right - width;
	} else if (placement === 'bottom-start') {
		top = anchorRect.bottom + gap;
		if (top + height > vh - margin) {
			top = anchorRect.top - height - gap;
		}
		left = anchorRect.left;
	} else {
		// bottom-end
		top = anchorRect.bottom + gap;
		if (top + height > vh - margin) {
			top = anchorRect.top - height - gap;
		}
		left = anchorRect.right - width;
	}

	left = Math.max(margin, Math.min(left, vw - width - margin));
	top = Math.max(margin, Math.min(top, vh - height - margin));

	popover.style.position = 'fixed';
	popover.style.inset = 'auto';
	popover.style.margin = '0';
	popover.style.left = `${Math.round(left)}px`;
	popover.style.top = `${Math.round(top)}px`;
}

/**
 * Position a popover (such as a right-click context menu) at viewport coordinates
 * with automatic edge clamping so it never clips outside the viewport.
 */
export function positionPopoverAtPoint(
	popover: HTMLElement,
	x: number,
	y: number,
	margin = 8
): void {
	if (typeof window === 'undefined') return;

	const popRect = popover.getBoundingClientRect();
	const width = popRect.width || popover.offsetWidth || 200;
	const height = popRect.height || popover.offsetHeight || 160;
	const vw = window.innerWidth;
	const vh = window.innerHeight;

	let left = x;
	let top = y;

	if (left + width > vw - margin) {
		left = Math.max(margin, x - width);
	}
	if (top + height > vh - margin) {
		top = Math.max(margin, y - height);
	}

	left = Math.max(margin, Math.min(left, vw - width - margin));
	top = Math.max(margin, Math.min(top, vh - height - margin));

	popover.style.position = 'fixed';
	popover.style.inset = 'auto';
	popover.style.margin = '0';
	popover.style.left = `${Math.round(left)}px`;
	popover.style.top = `${Math.round(top)}px`;
}

const ITEM_SELECTOR =
	'button:not([disabled]):not([aria-hidden="true"]), a[href]:not([aria-hidden="true"]), [role="menuitem"]:not([disabled]):not([aria-disabled="true"]):not([aria-hidden="true"]), [role="menuitemcheckbox"]:not([disabled]):not([aria-disabled="true"]):not([aria-hidden="true"]), [role="menuitemradio"]:not([disabled]):not([aria-disabled="true"]):not([aria-hidden="true"]), [role="option"]:not([disabled]):not([aria-disabled="true"]):not([aria-hidden="true"])';

const MENU_ACTION_SELECTOR = 'button:not([aria-hidden="true"]), a[href]:not([aria-hidden="true"])';
const PRESERVED_MENU_ITEM_ROLES = new Set(['menuitem', 'menuitemcheckbox', 'menuitemradio']);
const DEFAULT_HORIZONTAL_GROUP_SELECTOR =
	'[data-roving-orientation="horizontal"], [role="group"][aria-orientation="horizontal"]';

function escapeAttrValue(value: string): string {
	if (typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
		return CSS.escape(value);
	}
	return value.replace(/["\\]/g, '\\$&');
}

function isPopoverOpen(node: HTMLElement): boolean {
	try {
		return typeof node.matches === 'function' && node.matches(':popover-open');
	} catch {
		return false;
	}
}

/**
 * Svelte action providing composite ARIA semantics (`menu` / `toolbar`),
 * native popover focus transfer + trigger ARIA syncing, and Arrow / Home / End
 * roving tabindex keyboard navigation (including grouped two-axis navigation
 * for horizontal strips nested inside vertical menus).
 */
export function useRovingMenu(
	node: HTMLElement,
	options: RovingMenuOptions
): { update: (next: RovingMenuOptions) => void; destroy: () => void } {
	let role: RovingMenuRole = options.role;
	let orientation: 'vertical' | 'horizontal' = options.orientation ?? 'vertical';
	let loop = options.loop ?? true;
	let horizontalGroupSelector = options.horizontalGroupSelector;
	let deferUntilOpen = options.deferUntilOpen ?? false;
	let hostRoleManaged = false;

	function syncHostRole(): void {
		if (!node.hasAttribute('role') || hostRoleManaged) {
			node.setAttribute('role', role);
			hostRoleManaged = true;
		}
	}

	function syncItemRoles(): void {
		if (role !== 'menu') return;
		const actions = node.querySelectorAll<HTMLElement>(MENU_ACTION_SELECTOR);
		for (const el of actions) {
			const existingRole = el.getAttribute('role');
			if (!existingRole || !PRESERVED_MENU_ITEM_ROLES.has(existingRole)) {
				el.setAttribute('role', 'menuitem');
			}
		}
	}

	function findTrigger(): HTMLElement | null {
		if (typeof document === 'undefined' || !node.id) return null;
		return document.querySelector<HTMLElement>(`[popovertarget="${escapeAttrValue(node.id)}"]`);
	}

	function syncTriggerAria(expanded?: boolean): void {
		if (!node.hasAttribute('popover')) return;
		const trigger = findTrigger();
		if (!trigger) return;
		const hasPopupValue = role === 'menu' ? 'menu' : 'true';
		trigger.setAttribute('aria-haspopup', hasPopupValue);
		const isExpanded = expanded ?? isPopoverOpen(node);
		trigger.setAttribute('aria-expanded', isExpanded ? 'true' : 'false');
	}

	function getItems(): HTMLElement[] {
		return Array.from(node.querySelectorAll<HTMLElement>(ITEM_SELECTOR)).filter(
			(el) =>
				!el.hasAttribute('disabled') && el.getAttribute('aria-disabled') !== 'true' && !el.hidden
		);
	}

	function getHorizontalGroup(el: HTMLElement): HTMLElement | null {
		const selector = horizontalGroupSelector
			? `${horizontalGroupSelector}, ${DEFAULT_HORIZONTAL_GROUP_SELECTOR}`
			: DEFAULT_HORIZONTAL_GROUP_SELECTOR;
		const group = typeof el.closest === 'function' ? el.closest<HTMLElement>(selector) : null;
		if (!group || group === node || !node.contains(group)) return null;
		return group;
	}

	function buildRows(
		items: HTMLElement[]
	): Array<{ group: HTMLElement | null; items: HTMLElement[] }> {
		const rows: Array<{ group: HTMLElement | null; items: HTMLElement[] }> = [];
		for (const item of items) {
			const group = getHorizontalGroup(item);
			const lastRow = rows[rows.length - 1];
			if (group && lastRow && lastRow.group === group) {
				lastRow.items.push(item);
			} else {
				rows.push({ group, items: [item] });
			}
		}
		return rows;
	}

	function syncTabIndex(activeEl?: HTMLElement): void {
		syncItemRoles();
		const items = getItems();
		if (items.length === 0) return;
		const target = activeEl && items.includes(activeEl) ? activeEl : items[0];
		for (const item of items) {
			item.tabIndex = item === target ? 0 : -1;
		}
	}

	function focusItem(target: HTMLElement): void {
		syncTabIndex(target);
		target.focus({ preventScroll: true });
	}

	function onKeyDown(event: KeyboardEvent) {
		syncItemRoles();
		const items = getItems();
		if (items.length === 0) return;

		const activeEl =
			typeof document !== 'undefined' ? (document.activeElement as HTMLElement | null) : null;

		if (event.key === 'Home') {
			event.preventDefault();
			focusItem(items[0]);
			return;
		}
		if (event.key === 'End') {
			event.preventDefault();
			focusItem(items[items.length - 1]);
			return;
		}

		if (orientation === 'horizontal') {
			const currentIndex = activeEl ? items.indexOf(activeEl) : -1;
			let nextIndex = -1;
			if (event.key === 'ArrowRight') {
				event.preventDefault();
				if (currentIndex === -1) {
					nextIndex = 0;
				} else if (currentIndex + 1 < items.length) {
					nextIndex = currentIndex + 1;
				} else if (loop) {
					nextIndex = 0;
				} else {
					nextIndex = currentIndex;
				}
			} else if (event.key === 'ArrowLeft') {
				event.preventDefault();
				if (currentIndex === -1) {
					nextIndex = items.length - 1;
				} else if (currentIndex - 1 >= 0) {
					nextIndex = currentIndex - 1;
				} else if (loop) {
					nextIndex = items.length - 1;
				} else {
					nextIndex = currentIndex;
				}
			}

			if (nextIndex >= 0 && items[nextIndex]) {
				focusItem(items[nextIndex]);
			}
			return;
		}

		// Vertical orientation (with optional nested horizontal strip rows)
		const rows = buildRows(items);
		let rowIdx = -1;
		let colIdx = 0;
		if (activeEl) {
			for (let r = 0; r < rows.length; r++) {
				const c = rows[r].items.indexOf(activeEl);
				if (c !== -1) {
					rowIdx = r;
					colIdx = c;
					break;
				}
			}
		}

		if (event.key === 'ArrowRight' || event.key === 'ArrowLeft') {
			if (rowIdx === -1) return;
			const row = rows[rowIdx];
			if (!row.group) return;
			event.preventDefault();
			const len = row.items.length;
			let nextCol = colIdx;
			if (event.key === 'ArrowRight') {
				nextCol = colIdx + 1 < len ? colIdx + 1 : loop ? 0 : colIdx;
			} else {
				nextCol = colIdx - 1 >= 0 ? colIdx - 1 : loop ? len - 1 : colIdx;
			}
			const target = row.items[nextCol];
			if (target) focusItem(target);
			return;
		}

		if (event.key === 'ArrowDown') {
			event.preventDefault();
			const nextRowIdx =
				rowIdx === -1 ? 0 : rowIdx + 1 < rows.length ? rowIdx + 1 : loop ? 0 : rowIdx;
			const nextRow = rows[nextRowIdx];
			const target = nextRow.items[Math.min(colIdx, nextRow.items.length - 1)] ?? nextRow.items[0];
			if (target) focusItem(target);
			return;
		}

		if (event.key === 'ArrowUp') {
			event.preventDefault();
			const prevRowIdx =
				rowIdx === -1
					? rows.length - 1
					: rowIdx - 1 >= 0
						? rowIdx - 1
						: loop
							? rows.length - 1
							: rowIdx;
			const prevRow = rows[prevRowIdx];
			const target = prevRow.items[Math.min(colIdx, prevRow.items.length - 1)] ?? prevRow.items[0];
			if (target) focusItem(target);
		}
	}

	function onFocusIn(event: FocusEvent) {
		const target = event.target as HTMLElement | null;
		if (target) {
			syncTabIndex(target);
		}
	}

	const isPopover = node.hasAttribute('popover');

	function shouldDeferSync(): boolean {
		return deferUntilOpen && isPopover && !isPopoverOpen(node);
	}

	function onToggle(event: Event) {
		const toggleEvent = event as ToggleEvent;
		if (toggleEvent.newState === 'open') {
			syncHostRole();
			syncItemRoles();
			syncTriggerAria(true);
			const items = getItems();
			if (items.length > 0) {
				focusItem(items[0]);
			}
		} else if (toggleEvent.newState === 'closed') {
			syncTriggerAria(false);
			const trigger = findTrigger();
			if (trigger && trigger.isConnected) {
				const activeEl =
					typeof document !== 'undefined' ? (document.activeElement as HTMLElement | null) : null;
				const shouldRestore =
					!activeEl ||
					activeEl === document.body ||
					activeEl === document.documentElement ||
					node.contains(activeEl);
				if (shouldRestore) {
					trigger.focus({ preventScroll: true });
				}
			}
		}
	}

	syncHostRole();
	if (!shouldDeferSync()) {
		syncTabIndex();
	}
	syncTriggerAria();
	node.addEventListener('keydown', onKeyDown);
	node.addEventListener('focusin', onFocusIn);
	if (isPopover) {
		node.addEventListener('toggle', onToggle);
	}

	return {
		update(next: RovingMenuOptions) {
			role = next.role;
			orientation = next.orientation ?? 'vertical';
			loop = next.loop ?? true;
			horizontalGroupSelector = next.horizontalGroupSelector;
			deferUntilOpen = next.deferUntilOpen ?? false;
			syncHostRole();
			if (!shouldDeferSync()) {
				syncTabIndex();
			}
			syncTriggerAria();
		},
		destroy() {
			node.removeEventListener('keydown', onKeyDown);
			node.removeEventListener('focusin', onFocusIn);
			if (isPopover) {
				node.removeEventListener('toggle', onToggle);
				const trigger = findTrigger();
				if (trigger && trigger.isConnected) {
					trigger.setAttribute('aria-expanded', 'false');
				}
			}
		}
	};
}
