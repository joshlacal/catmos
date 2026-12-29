export interface ClipboardLike {
	writeText?: (data: string) => Promise<void>;
}

export interface CopyPayloadResult {
	ok: boolean;
	tone: 'success' | 'error';
	message: string;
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
