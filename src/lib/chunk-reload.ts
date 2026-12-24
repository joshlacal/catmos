// A failed lazy import of a route chunk (stale cache, a deploy landing
// mid-session, a dropped request) is fixed by loading the document again.
// Reload at most once per minute so a real, persistent failure still reaches
// the error page instead of looping.

const RELOAD_KEY = 'catmos_chunk_reload_at';
const RELOAD_WINDOW_MS = 60_000;

const CHUNK_LOAD_PATTERNS = [
	/Importing a module script failed/i, // Safari
	/Failed to fetch dynamically imported module/i, // Chrome
	/error loading dynamically imported module/i, // Firefox
	/disallowed MIME type|is not a valid JavaScript MIME type/i,
];

export function isChunkLoadError(message: string | undefined | null): boolean {
	if (!message) return false;
	return CHUNK_LOAD_PATTERNS.some((pattern) => pattern.test(message));
}

/**
 * Records a reload attempt for a chunk-load error. Returns true when the
 * caller should reload now, false when it is not a chunk error, storage is
 * unavailable, or a reload already happened inside the window.
 */
export function claimChunkReload(
	message: string | undefined | null,
	storage: Pick<Storage, 'getItem' | 'setItem'> | undefined,
	now: number = Date.now(),
): boolean {
	if (!isChunkLoadError(message) || !storage) return false;
	try {
		const last = Number(storage.getItem(RELOAD_KEY) ?? '0');
		if (Number.isFinite(last) && now - last < RELOAD_WINDOW_MS) return false;
		storage.setItem(RELOAD_KEY, String(now));
	} catch {
		return false;
	}
	return true;
}

/**
 * Where a reload should land. The OAuth callback URL carries (or carried) a
 * one-time code, so reloading it would replay a consumed code; go home instead.
 */
export function reloadTarget(pathname: string): 'reload' | '/' {
	return pathname.startsWith('/auth/') || pathname.startsWith('/oauth/') ? '/' : 'reload';
}
