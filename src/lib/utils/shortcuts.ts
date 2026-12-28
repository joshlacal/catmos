export interface PlatformNavigator {
	platform?: string;
	userAgent?: string;
	userAgentData?: {
		platform?: string;
	};
}

const APPLE_PLATFORM_RE = /Mac|iPhone|iPad|iPod|macOS|iOS/i;

/**
 * Detects whether the current environment is an Apple platform (macOS / iOS / iPadOS)
 * so keyboard shortcuts render with `⌘` on Apple OSes and `Ctrl+` on Windows/Linux.
 */
export function isApplePlatform(nav?: PlatformNavigator | null): boolean {
	const target =
		nav !== undefined
			? nav
			: typeof navigator !== 'undefined'
				? (navigator as Navigator & { userAgentData?: { platform?: string } })
				: null;
	if (!target) return false;
	const candidate = target.userAgentData?.platform || target.platform || target.userAgent || '';
	return APPLE_PLATFORM_RE.test(candidate);
}

/** Returns the primary command modifier label for the current or specified platform. */
export function getShortcutModifier(isApple: boolean = isApplePlatform()): string {
	return isApple ? '⌘' : 'Ctrl+';
}

/** Formats a primary shortcut combination such as `⌘K` or `Ctrl+K`. */
export function formatShortcut(key: string, isApple: boolean = isApplePlatform()): string {
	return `${getShortcutModifier(isApple)}${key}`;
}

export const SHORTCUT_MOD = getShortcutModifier();
