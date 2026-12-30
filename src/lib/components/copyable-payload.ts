export interface ClipboardLike {
	writeText?: (data: string) => Promise<void>;
}

export interface CopyPayloadResult {
	ok: boolean;
	tone: 'success' | 'error';
	message: string;
}

export interface CopyPayloadCallbacks {
	/** Returns the live payload value currently rendered by the component. */
	getValue: () => string;
	/** Called only when the latest valid attempt settles for the unchanged value. */
	onSettled: (result: CopyPayloadResult) => void;
	/** Optional clipboard override for deterministic testing. */
	clipboard?: ClipboardLike | (() => ClipboardLike | undefined);
}

export interface CopyPayloadController {
	/** Starts a copy attempt for the current value; returns true if its result was applied. */
	copy: (subjectLabel: string) => Promise<boolean>;
	/** Invalidates all pending copy attempts (e.g. when the displayed value changes). */
	invalidate: () => void;
	/** Permanently invalidates pending and future copy attempts (e.g. on unmount). */
	dispose: () => void;
}

/**
 * Coordinates asynchronous clipboard writes so only the latest attempt for the
 * currently displayed, still-mounted payload can update UI status, focus/select
 * the input, or emit live-region announcements.
 */
export function createCopyPayloadController(
	callbacks: CopyPayloadCallbacks
): CopyPayloadController {
	let activeToken = 0;
	let disposed = false;

	function resolveClipboard(): ClipboardLike | undefined {
		if (typeof callbacks.clipboard === 'function') {
			return callbacks.clipboard();
		}
		if (callbacks.clipboard !== undefined) {
			return callbacks.clipboard;
		}
		return typeof navigator !== 'undefined' ? navigator.clipboard : undefined;
	}

	return {
		invalidate() {
			activeToken += 1;
		},

		dispose() {
			disposed = true;
			activeToken += 1;
		},

		async copy(subjectLabel: string): Promise<boolean> {
			if (disposed) return false;
			const targetValue = callbacks.getValue();
			if (!targetValue.trim()) return false;

			const attemptToken = ++activeToken;
			const result = await copyPayloadToClipboard(targetValue, subjectLabel, resolveClipboard());

			if (disposed || attemptToken !== activeToken || callbacks.getValue() !== targetValue) {
				return false;
			}

			callbacks.onSettled(result);
			return true;
		}
	};
}

/**
 * Copy a QR payload or pairing URI to the clipboard, returning a user-facing
 * status message and tone. Never throws when clipboard access is denied or
 * unavailable so callers can select the fallback input for keyboard copy.
 */
export async function copyPayloadToClipboard(
	value: string,
	subjectLabel: string,
	clipboard: ClipboardLike | undefined = typeof navigator !== 'undefined'
		? navigator.clipboard
		: undefined
): Promise<CopyPayloadResult> {
	const trimmed = value.trim();
	const normalizedSubject = subjectLabel.trim() || 'Payload';
	if (!trimmed) {
		return {
			ok: false,
			tone: 'error',
			message: `No ${normalizedSubject.toLowerCase()} is available to copy.`
		};
	}

	if (!clipboard || typeof clipboard.writeText !== 'function') {
		return {
			ok: false,
			tone: 'error',
			message: `Could not copy automatically. The ${normalizedSubject.toLowerCase()} is selected above — press Ctrl+C or Cmd+C to copy it.`
		};
	}

	try {
		await clipboard.writeText(trimmed);
		return {
			ok: true,
			tone: 'success',
			message: `${normalizedSubject} copied to clipboard.`
		};
	} catch {
		return {
			ok: false,
			tone: 'error',
			message: `Could not copy automatically. The ${normalizedSubject.toLowerCase()} is selected above — press Ctrl+C or Cmd+C to copy it.`
		};
	}
}
