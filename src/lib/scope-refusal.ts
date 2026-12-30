/**
 * Recognizes the Rust core refusing an OAuth grant that lacks the Spaces backup scopes, and keeps
 * raw scope strings out of the UI.
 *
 * catbird-mls words the refusal as `Insufficient permissions: Re-authentication is required to
 * grant ATProto Spaces backup permissions (space:…?action=…, repo:…?collection=…)`. It reaches the
 * frontend as a plain string over Tauri IPC, as an `Error` from the browser worker, or as an
 * object carrying `message`. Every shape means the same thing: sign in again to approve backups.
 */

import { extractWasmErrorPayload } from './wasm-error.ts';

/** Plain-language copy for a scope refusal. Never contains a scope string. */
export const SCOPE_REFUSAL_MESSAGE =
	'Catbird Chat needs permission to store your encrypted backup on your Bluesky account. Approve it to continue.';

const REFUSAL_PATTERN =
	/Re-authentication is required to grant ATProto Spaces|insufficient[ _]permissions|MissingOAuthScopes/i;

/** An OAuth permission string such as `space:blue.catbird.x?action=create` or `?collection=`. */
const SCOPE_STRING_PATTERN =
	/\b(?:space|repo|rpc|blob|account|identity|include):[^\s,()]+|[?&](?:action|collection|manage|aud|lxm)=/i;

/** Best-effort message text from any thrown value. */
export function errorText(err: unknown): string {
	if (err === null || err === undefined) return '';
	if (typeof err === 'string') return err;
	if (err instanceof Error) return err.message || String(err);
	if (typeof err === 'object') {
		const { message, error } = err as { message?: unknown; error?: unknown };
		if (typeof message === 'string' && message) return message;
		if (typeof error === 'string' && error) return error;
	}
	return String(err);
}

/** True when `text` carries an OAuth scope string a person should never see. */
export function containsScopeString(text: string): boolean {
	return SCOPE_STRING_PATTERN.test(text);
}

/** True when `err` is the core refusing the session's OAuth scopes (sign in again to fix). */
export function isScopeRefusal(err: unknown): boolean {
	const payload = extractWasmErrorPayload(err);
	if (payload) {
		return payload.code === 'InsufficientPermissions' || payload.code === 'MissingOAuthScopes';
	}
	return REFUSAL_PATTERN.test(errorText(err));
}

/**
 * Text safe to render for `err`: the scope-refusal copy for a refusal, `fallback` for any other
 * message that still carries a scope string, and the message itself otherwise.
 */
export function userFacingError(
	err: unknown,
	fallback = 'Something went wrong. Try again.'
): string {
	const text = errorText(err).trim();
	if (isScopeRefusal(text)) return SCOPE_REFUSAL_MESSAGE;
	if (!text || containsScopeString(text)) return fallback;
	return text;
}
