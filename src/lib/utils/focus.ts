/**
 * Shared keyboard focus helpers for Svelte 5 state transitions and sub-view mounts.
 * - `useAutoFocus`: Svelte action to focus a newly mounted control without native `autofocus`
 *   (avoiding Svelte's `a11y_autofocus` lint warning).
 * - `focusAfterTick`: Awaits Svelte's DOM flush via `tick()` before focusing a target.
 * - `restoreFocus`: Returns focus to a saved trigger element after `tick()`, with a fallback.
 */

import { tick } from 'svelte';

export type FocusTarget =
	HTMLElement | string | (() => HTMLElement | null | undefined) | null | undefined;

export interface AutoFocusOptions {
	enabled?: boolean;
	preventScroll?: boolean;
}

function resolveTarget(target: FocusTarget): HTMLElement | null {
	if (!target) return null;
	if (typeof target === 'function') {
		return target() ?? null;
	}
	if (typeof target === 'string') {
		if (typeof document === 'undefined') return null;
		return document.querySelector<HTMLElement>(target);
	}
	return target;
}

function isElementFocusable(el: HTMLElement | null): el is HTMLElement {
	if (!el || !el.isConnected) return false;
	if ('disabled' in el && Boolean((el as HTMLButtonElement | HTMLInputElement).disabled)) {
		return false;
	}
	if (el.getAttribute('aria-hidden') === 'true') return false;
	if (typeof window !== 'undefined' && typeof window.getComputedStyle === 'function') {
		const style = window.getComputedStyle(el);
		if (style.display === 'none' || style.visibility === 'hidden') return false;
	}
	return true;
}

function tryFocus(el: HTMLElement | null, options?: FocusOptions): boolean {
	if (!isElementFocusable(el)) return false;
	el.focus(options);
	return true;
}

/**
 * Svelte action that focuses `node` after Svelte finishes flushing the DOM.
 * Pass `false` or `{ enabled: false }` to disable until enabled becomes `true`.
 */
export function useAutoFocus(
	node: HTMLElement,
	options: boolean | AutoFocusOptions = true
): { update: (next?: boolean | AutoFocusOptions) => void; destroy: () => void } {
	let destroyed = false;
	let enabled = typeof options === 'boolean' ? options : (options.enabled ?? true);
	let preventScroll = typeof options === 'boolean' ? false : (options.preventScroll ?? false);

	function scheduleFocus() {
		void tick().then(() => {
			if (destroyed || !enabled) return;
			tryFocus(node, { preventScroll });
		});
	}

	if (enabled) {
		scheduleFocus();
	}

	return {
		update(next: boolean | AutoFocusOptions = true) {
			const nextEnabled = typeof next === 'boolean' ? next : (next.enabled ?? true);
			preventScroll = typeof next === 'boolean' ? false : (next.preventScroll ?? false);
			if (nextEnabled && !enabled) {
				enabled = true;
				scheduleFocus();
			} else {
				enabled = nextEnabled;
			}
		},
		destroy() {
			destroyed = true;
		}
	};
}

/**
 * Wait for pending Svelte DOM updates (`tick()`) and focus `target` if it is connected and focusable.
 */
export async function focusAfterTick(
	target: FocusTarget,
	options?: FocusOptions
): Promise<boolean> {
	await tick();
	return tryFocus(resolveTarget(target), options);
}

/**
 * Wait for pending Svelte DOM updates (`tick()`) and restore focus to `target`,
 * falling back to `fallback` if `target` was unmounted, hidden, or disabled.
 */
export async function restoreFocus(
	target: FocusTarget,
	fallback?: FocusTarget,
	options?: FocusOptions
): Promise<boolean> {
	await tick();
	if (tryFocus(resolveTarget(target), options)) {
		return true;
	}
	if (fallback) {
		return tryFocus(resolveTarget(fallback), options);
	}
	return false;
}
