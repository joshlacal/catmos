// The host answers a request for a file it does not have with the app's HTML
// document and status 200 (single-page-app fallback). While a deploy is still
// spreading across the CDN, that includes files of the new build. Storing such
// an answer under a script, style or wasm URL breaks the app for that browser
// until the next release, because hashed bundles are served cache-first.
//
// Kept free of service-worker globals so it runs under `node --test`.

const DOCUMENT_EXTENSIONS = new Set(['html', 'htm']);

function isHtml(contentType: string | null | undefined): boolean {
	return (contentType ?? '').toLowerCase().includes('text/html');
}

/** The file extension of a URL path, lower-cased, or '' for a route such as `/settings/backup`. */
export function pathExtension(pathname: string): string {
	const file = pathname.slice(pathname.lastIndexOf('/') + 1);
	const dot = file.lastIndexOf('.');
	return dot <= 0 ? '' : file.slice(dot + 1).toLowerCase();
}

/**
 * True when an HTML body came back for a URL that names a non-HTML file,
 * i.e. the host's document fallback rather than the file that was asked for.
 */
export function isDocumentFallback(
	pathname: string,
	contentType: string | null | undefined
): boolean {
	if (!isHtml(contentType)) return false;
	const extension = pathExtension(pathname);
	return extension !== '' && !DOCUMENT_EXTENSIONS.has(extension);
}

/** Whether a response for a file request may be stored in, or served from, the cache. */
export function isUsableAsset(
	pathname: string,
	response: { ok: boolean; headers: { get(name: string): string | null } }
): boolean {
	return response.ok && !isDocumentFallback(pathname, response.headers.get('content-type'));
}
