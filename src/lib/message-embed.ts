/**
 * Projects a stored MLS message payload (`MessageRow.plaintext_json`) into the
 * fields the chat UI renders.
 *
 * The wire embed shape is Catbird's `{"type": kind, "data": {...}}` with
 * snake_case fields inside `data` (see catbird-mls `MLSEmbedData` and
 * CatbirdMLSCore `MLSMessagePayload.swift`). Older Catmos builds wrote a flat
 * camelCase embed, so every field read falls back to that shape too.
 */

import { classifyPayload, controlPayloadPreview, type ReactionPayload } from './chat-payload.ts';
import { CATMOS_TAURI_CONNECT_ORIGINS } from './csp.ts';

export interface ImagePayload {
	blobId: string;
	keyB64: string;
	ivB64: string;
	sha256: string;
	contentType: string;
	size: number;
	width: number;
	height: number;
	altText?: string;
	blurhash?: string;
}

export interface AudioPayload {
	blobId: string;
	key: Uint8Array;
	iv: Uint8Array;
	keyB64: string;
	ivB64: string;
	sha256: string;
	contentType: string;
	size: number;
	durationMs: number;
	waveform: number[];
	transcript?: string;
}

/** Card-rendered embed kinds, kept in the wire shape. */
export interface DisplayEmbed {
	type: 'post' | 'link' | 'gif';
	data: Record<string, unknown>;
}

export interface ReplyReference {
	messageId: string;
	senderDid: string;
	preview: string;
}

export interface MessageDetails {
	messageType: string;
	content: string;
	/** Present on `messageType: 'reaction'` rows; folded into the target message, never rendered. */
	reaction?: ReactionPayload;
	/** Optional top-level reply reference carried on structured image/media/text envelopes. */
	reply?: ReplyReference;
	image?: ImagePayload;
	audio?: AudioPayload;
	embed?: DisplayEmbed;
}

const DISPLAY_EMBED_KINDS = new Set(['post', 'link', 'gif']);

export const MAX_WAVEFORM_READ_SAMPLES = 128;
export const MAX_WAVEFORM_SEND_SAMPLES = 256;
export const MAX_IMAGE_ATTACHMENT_BYTES = 15 * 1024 * 1024;
export const MAX_GIF_EMBED_BYTES = 25 * 1024 * 1024;

const ALLOWED_RASTER_IMAGE_MIMES = new Set(['image/jpeg', 'image/png', 'image/webp', 'image/gif']);
const ALLOWED_GIF_VIDEO_MIMES = new Set(['video/mp4', 'video/webm']);
const DATA_VIDEO_URL_RE = /^data:video\/[a-z0-9.+-]+(?:;[a-z0-9=.+-]+)*(?:;base64)?,/i;
const IPV4_LITERAL_RE = /^\d{1,3}(?:\.\d{1,3}){3}$/;
const NUMERIC_HOST_RE = /^\d+$/;

const PRIVATE_OR_LOCAL_HOST_SUFFIXES = [
	'.localhost',
	'.local',
	'.internal',
	'.localdomain',
	'.home.arpa',
	'.lan',
	'.corp',
	'.intranet'
] as const;

/**
 * Exact trusted HTTPS GIF media CDN hostnames permitted for automatic viewport-gated
 * blob fetching on web builds.
 */
export const ALLOWED_GIF_CDN_HOSTS = [
	'media.tenor.com',
	'c.tenor.com',
	'media1.tenor.com',
	't.gifs.bsky.app',
	'media.giphy.com',
	'i.giphy.com'
] as const;

export const ALLOWED_GIF_CDN_ORIGINS = [
	'https://media.tenor.com',
	'https://c.tenor.com',
	'https://media1.tenor.com',
	'https://t.gifs.bsky.app',
	'https://media.giphy.com',
	'https://i.giphy.com'
] as const;

/**
 * Exact remote HTTPS origins permitted by the Tauri desktop `connect-src` CSP.
 * Origins outside this set cannot be contacted by desktop builds and must render
 * an unavailable state rather than offering a click-to-load download.
 */
export const DESKTOP_CONNECT_HTTPS_ORIGINS: ReadonlySet<string> = new Set(
	CATMOS_TAURI_CONNECT_ORIGINS.filter((origin) => origin.startsWith('https://'))
);

const ALLOWED_GIF_CDN_HOST_SET = new Set<string>(ALLOWED_GIF_CDN_HOSTS);

/**
 * Returns `true` when `hostname` is an IP literal (IPv4 or IPv6), loopback host,
 * single-label host, or local/internal network hostname that must never be fetched
 * from a remote GIF embed.
 */
export function isPrivateOrInvalidGifHostname(hostname: string): boolean {
	const raw = hostname.trim().toLowerCase();
	if (!raw) return true;
	// IPv6 literals appear bracketed in WHATWG URL.hostname (e.g. "[::1]"), or may contain colons
	if (raw.startsWith('[') || raw.endsWith(']') || raw.includes(':')) {
		return true;
	}
	const bare = raw.replace(/\.+$/, '');
	if (!bare || bare.includes('..') || bare.startsWith('.')) {
		return true;
	}
	if (IPV4_LITERAL_RE.test(bare) || NUMERIC_HOST_RE.test(bare)) {
		return true;
	}
	// Single-label hostnames (e.g. "localhost", "intranet", "metadata") are never public domains
	if (!bare.includes('.')) {
		return true;
	}
	if (bare === 'localhost') {
		return true;
	}
	return PRIVATE_OR_LOCAL_HOST_SUFFIXES.some((suffix) => bare.endsWith(suffix));
}

export function isAllowedGifHost(hostname: string): boolean {
	return ALLOWED_GIF_CDN_HOST_SET.has(hostname.trim().toLowerCase());
}

/**
 * Verify a fetched GIF/video response MIME type is an explicit allowed video type
 * (`video/mp4` or `video/webm`) safe to wrap in a `blob:` URL for `<video>` playback.
 * Rejects missing headers, `application/octet-stream`, HTML, SVG, JSON, and other non-video types.
 */
export function isAllowedGifMediaMime(contentType: string | null | undefined): boolean {
	const normalized = String(contentType ?? '')
		.split(';')[0]
		.trim()
		.toLowerCase();
	if (!normalized) return false;
	return ALLOWED_GIF_VIDEO_MIMES.has(normalized);
}

/**
 * Read a `Response` body incrementally while enforcing a hard byte ceiling (`maxBytes`)
 * on both any declared `Content-Length` header and the actual streamed payload, including
 * when `Content-Length` is absent or inaccurate. Cancels the stream and invokes `onAbort`
 * as soon as the limit is exceeded so oversized responses are never fully buffered.
 */
export async function readBoundedResponseBlob(
	response: Response,
	maxBytes: number = MAX_GIF_EMBED_BYTES,
	options?: {
		mimeType?: string;
		signal?: AbortSignal;
		onAbort?: () => void;
	}
): Promise<Blob> {
	const contentLengthHeader = response.headers.get('content-length');
	if (contentLengthHeader !== null && contentLengthHeader.trim() !== '') {
		const declaredLength = Number(contentLengthHeader);
		if (Number.isFinite(declaredLength) && declaredLength > maxBytes) {
			await response.body?.cancel().catch(() => {});
			options?.onAbort?.();
			throw new Error('Media exceeds maximum size');
		}
	}

	const mimeType = options?.mimeType ?? response.headers.get('content-type') ?? '';
	const body = response.body;
	if (!body) {
		const blob = await response.blob();
		if (blob.size === 0) {
			throw new Error('Invalid media payload size');
		}
		if (blob.size > maxBytes) {
			options?.onAbort?.();
			throw new Error('Media exceeds maximum size');
		}
		return mimeType && !blob.type ? new Blob([blob], { type: mimeType }) : blob;
	}

	const reader = body.getReader();
	const chunks: Uint8Array<ArrayBuffer>[] = [];
	let totalBytes = 0;

	try {
		while (true) {
			if (options?.signal?.aborted) {
				await reader.cancel().catch(() => {});
				throw new DOMException('The operation was aborted.', 'AbortError');
			}
			const { done, value } = await reader.read();
			if (done) break;
			if (!value || value.byteLength === 0) continue;

			totalBytes += value.byteLength;
			if (totalBytes > maxBytes) {
				await reader.cancel().catch(() => {});
				options?.onAbort?.();
				throw new Error('Media exceeds maximum size');
			}
			const copy = new Uint8Array(new ArrayBuffer(value.byteLength));
			copy.set(value);
			chunks.push(copy);
		}
	} finally {
		reader.releaseLock();
	}

	if (totalBytes === 0) {
		throw new Error('Invalid media payload size');
	}

	return new Blob(chunks, mimeType ? { type: mimeType } : undefined);
}

export type GifMediaSourceKind = 'direct' | 'fetch-blob' | 'click-to-load' | 'unsupported';

export interface NormalizeGifEmbedOptions {
	/**
	 * When `true` (Tauri desktop runtime), remote cross-origin HTTPS GIFs whose origin
	 * is not permitted by `permittedConnectOrigins` (defaults to `DESKTOP_CONNECT_HTTPS_ORIGINS`)
	 * classify as `'unsupported'` so the UI renders an unavailable state without offering
	 * a download the desktop CSP cannot permit.
	 */
	desktop?: boolean;
	/**
	 * Optional explicit set/list of permitted remote HTTPS origins (`https://host`).
	 * Defaults to `DESKTOP_CONNECT_HTTPS_ORIGINS` when `desktop` is `true`, and `null`
	 * (unrestricted public HTTPS subject to allowlist / click-to-load) on web builds.
	 */
	permittedConnectOrigins?: Iterable<string> | null;
}

export interface NormalizedGifEmbed {
	rawUrl: string;
	sourceKind: GifMediaSourceKind;
	/** Approved `media-src` URL (`'self'`, `blob:`, or `data:video/...`) when `sourceKind === 'direct'`. */
	directSrc: string | null;
	/** Parsed lowercase destination hostname for remote HTTPS embeds (`'fetch-blob'` or `'click-to-load'`). */
	hostname?: string;
	title: string;
	width: number;
	height: number;
}

/**
 * Normalize a GIF embed payload and classify its media URL against the strict
 * `media-src 'self' blob: data:` Content Security Policy, desktop `connect-src`
 * origin restrictions, and trusted browser GIF CDN allowlist.
 *
 * - `'direct'`: Same-origin path/URL, `blob:`, or `data:video/...` URLs can be assigned
 *   directly to `<video src>`.
 * - `'fetch-blob'`: Allowlisted HTTPS GIF CDN origins (default port, without embedded
 *   credentials, and permitted by the active runtime's `connect-src` policy) may be
 *   fetched into an owned `blob:` URL once visible in the viewport.
 * - `'click-to-load'`: Unrecognized public HTTPS hosts permitted by the active runtime's
 *   `connect-src` policy require explicit user confirmation before issuing any network request.
 * - `'unsupported'`: Missing, malformed, non-HTTPS, IP-literal, loopback, private/internal
 *   network URLs, or remote origins outside the desktop `connect-src` policy render the
 *   unavailable fallback with no network request and no load button.
 */
export function normalizeGifEmbed(
	rawData: Record<string, unknown> | null | undefined,
	currentOrigin?: string | null,
	options?: NormalizeGifEmbedOptions
): NormalizedGifEmbed | null {
	if (!rawData) return null;
	const rawCandidate = rawData.mp4_url ?? rawData.mp4URL;
	const rawUrl = typeof rawCandidate === 'string' ? rawCandidate.trim() : '';
	const title =
		typeof rawData.title === 'string' && rawData.title.trim() ? rawData.title.trim() : 'GIF';
	const widthNum = Number(rawData.width ?? 0);
	const heightNum = Number(rawData.height ?? 0);
	const width = Number.isFinite(widthNum) && widthNum > 0 ? widthNum : 1;
	const height = Number.isFinite(heightNum) && heightNum > 0 ? heightNum : 1;

	if (!rawUrl) {
		return { rawUrl: '', sourceKind: 'unsupported', directSrc: null, title, width, height };
	}

	if (DATA_VIDEO_URL_RE.test(rawUrl)) {
		return { rawUrl, sourceKind: 'direct', directSrc: rawUrl, title, width, height };
	}

	if (/^blob:/i.test(rawUrl)) {
		try {
			const parsedBlob = new URL(rawUrl);
			if (parsedBlob.protocol === 'blob:') {
				return { rawUrl, sourceKind: 'direct', directSrc: rawUrl, title, width, height };
			}
		} catch {
			return { rawUrl, sourceKind: 'unsupported', directSrc: null, title, width, height };
		}
	}

	// Relative same-origin path (e.g. `/media/demo.webm`), excluding protocol-relative `//host/...`
	if (rawUrl.startsWith('/') && !rawUrl.startsWith('//') && !/\s/.test(rawUrl)) {
		return { rawUrl, sourceKind: 'direct', directSrc: rawUrl, title, width, height };
	}

	let parsed: URL;
	try {
		parsed = new URL(rawUrl);
	} catch {
		return { rawUrl, sourceKind: 'unsupported', directSrc: null, title, width, height };
	}

	if (parsed.username || parsed.password || !parsed.hostname) {
		return { rawUrl, sourceKind: 'unsupported', directSrc: null, title, width, height };
	}

	const resolvedOrigin =
		currentOrigin !== undefined
			? currentOrigin
			: typeof window !== 'undefined'
				? window.location.origin
				: null;

	if (
		resolvedOrigin &&
		parsed.origin === resolvedOrigin &&
		(parsed.protocol === 'https:' || parsed.protocol === 'http:')
	) {
		return {
			rawUrl: parsed.href,
			sourceKind: 'direct',
			directSrc: parsed.href,
			title,
			width,
			height
		};
	}

	if (parsed.protocol !== 'https:') {
		return { rawUrl, sourceKind: 'unsupported', directSrc: null, title, width, height };
	}

	const normalizedHost = parsed.hostname.toLowerCase();
	if (isPrivateOrInvalidGifHostname(normalizedHost)) {
		return { rawUrl, sourceKind: 'unsupported', directSrc: null, title, width, height };
	}

	const isDesktop =
		options?.desktop ?? (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window);
	const permittedOrigins =
		options?.permittedConnectOrigins !== undefined
			? options.permittedConnectOrigins
				? new Set(options.permittedConnectOrigins)
				: null
			: isDesktop
				? DESKTOP_CONNECT_HTTPS_ORIGINS
				: null;

	if (permittedOrigins && !permittedOrigins.has(parsed.origin)) {
		return {
			rawUrl: parsed.href,
			sourceKind: 'unsupported',
			directSrc: null,
			title,
			width,
			height
		};
	}

	if (isAllowedGifHost(normalizedHost) && parsed.port === '') {
		return {
			rawUrl: parsed.href,
			sourceKind: 'fetch-blob',
			directSrc: null,
			hostname: normalizedHost,
			title,
			width,
			height
		};
	}

	return {
		rawUrl: parsed.href,
		sourceKind: 'click-to-load',
		directSrc: null,
		hostname: normalizedHost.replace(/\.+$/, ''),
		title,
		width,
		height
	};
}

export const ALLOWED_AUDIO_MIMES = new Set([
	'audio/webm',
	'audio/ogg',
	'audio/mpeg',
	'audio/mp4',
	'audio/aac',
	'audio/wav',
	'audio/flac'
]);

const AUDIO_CONTAINER_MIMES = new Set(['audio/webm', 'audio/ogg', 'audio/mp4']);
const ALLOWED_AUDIO_CODECS = new Set([
	'opus',
	'vorbis',
	'flac',
	'aac',
	'mp4a.40.2',
	'mp4a.40.5',
	'mp4a.40.29',
	'pcm'
]);
const DEFAULT_SAFE_AUDIO_MIME = 'audio/webm;codecs=opus';
const URI_SCHEME_PREFIX_RE = /^([a-zA-Z][a-zA-Z0-9+.-]*):/;

function hasAsciiControlChars(value: string): boolean {
	for (let i = 0; i < value.length; i += 1) {
		const code = value.charCodeAt(i);
		if (code <= 0x1f || code === 0x7f) return true;
	}
	return false;
}

/**
 * Restrict rendered attachment blobs to safe non-scriptable raster image MIME types (`acf_3fc0c29d`).
 * Blocks `image/svg+xml`, `text/html`, and arbitrary sender-supplied content types.
 */
export function sanitizeRasterImageMime(contentType: string | null | undefined): string {
	const raw = String(contentType ?? '');
	if (hasAsciiControlChars(raw)) return 'image/jpeg';
	const normalized = raw.split(';')[0].trim().toLowerCase();
	if (normalized === 'image/jpg') return 'image/jpeg';
	return ALLOWED_RASTER_IMAGE_MIMES.has(normalized) ? normalized : 'image/jpeg';
}

/**
 * Restrict audio attachment blobs to an explicit allowlist of non-scriptable audio MIME types,
 * permitting optional safe `codecs=` parameters on container formats (`audio/webm`, `audio/ogg`,
 * `audio/mp4`). Blocks control characters, `text/html`, `image/svg+xml`, and arbitrary types.
 */
export function sanitizeAudioMime(contentType: string | null | undefined): string {
	const raw = String(contentType ?? '');
	if (!raw || hasAsciiControlChars(raw)) return DEFAULT_SAFE_AUDIO_MIME;

	const parts = raw.split(';');
	const base = parts[0].trim().toLowerCase();
	if (!ALLOWED_AUDIO_MIMES.has(base)) {
		return DEFAULT_SAFE_AUDIO_MIME;
	}
	if (parts.length === 1) {
		return base;
	}
	if (parts.length !== 2 || !AUDIO_CONTAINER_MIMES.has(base)) {
		return base;
	}

	const param = parts[1].trim();
	const eqIdx = param.indexOf('=');
	if (eqIdx <= 0) return base;
	const paramName = param.slice(0, eqIdx).trim().toLowerCase();
	if (paramName !== 'codecs') return base;

	let codecValue = param.slice(eqIdx + 1).trim();
	if (codecValue.length >= 2 && codecValue.startsWith('"') && codecValue.endsWith('"')) {
		codecValue = codecValue.slice(1, -1).trim();
	}
	if (!codecValue) return base;

	const rawCodecs = codecValue.split(',');
	const normalizedCodecs: string[] = [];
	for (const rawCodec of rawCodecs) {
		const codec = rawCodec.trim().toLowerCase();
		if (!codec || !ALLOWED_AUDIO_CODECS.has(codec)) {
			return base;
		}
		normalizedCodecs.push(codec);
	}
	return `${base};codecs=${normalizedCodecs.join(',')}`;
}

/**
 * Returns `true` when `raw` is a safe wire attachment locator (`at:...`, `demo:...`, or an opaque
 * identifier without a URI scheme) and rejects browser-resolvable URI schemes such as `data:`,
 * `blob:`, `http:`, `https:`, `javascript:`, `vbscript:`, `file:`, or protocol-relative `//`.
 */
export function isSafeAttachmentBlobId(raw: string | null | undefined): boolean {
	if (typeof raw !== 'string') return false;
	if (hasAsciiControlChars(raw)) return false;
	const trimmed = raw.trim();
	if (!trimmed || trimmed.startsWith('//')) return false;
	const schemeMatch = URI_SCHEME_PREFIX_RE.exec(trimmed);
	if (!schemeMatch) return true;
	const scheme = schemeMatch[1].toLowerCase();
	return scheme === 'at' || scheme === 'demo';
}

/**
 * Normalize a wire-supplied attachment `blobId`, returning `''` for any disallowed URI scheme or
 * malformed identifier.
 */
export function sanitizeAttachmentBlobId(raw: string | null | undefined): string {
	if (!isSafeAttachmentBlobId(raw)) return '';
	return String(raw).trim();
}

/**
 * Deterministically cap and downsample an untrusted waveform array to at most `maxSamples`
 * finite values clamped to `[0, 1]` (`acf_c363d81f`).
 */
export function normalizeWaveform(
	raw: unknown,
	maxSamples: number = MAX_WAVEFORM_READ_SAMPLES
): number[] {
	if (!Array.isArray(raw) || raw.length === 0 || maxSamples < 1) return [];
	const cap = Math.max(1, Math.trunc(maxSamples));
	const clamp01 = (v: number) => Math.min(1, Math.max(0, v));

	if (raw.length <= cap) {
		const out: number[] = [];
		for (let i = 0; i < raw.length; i += 1) {
			const n = Number(raw[i]);
			if (Number.isFinite(n)) out.push(clamp01(n));
		}
		return out;
	}

	// Bucket-downsample directly over `raw` with an upper scan ceiling so oversized arrays stay O(cap)
	// or bounded linear without allocating an intermediate百萬-element array.
	const scanLen = Math.min(raw.length, 65_536);
	const out: number[] = [];
	for (let bucket = 0; bucket < cap; bucket += 1) {
		const start = Math.floor((bucket * scanLen) / cap);
		const end = Math.max(start + 1, Math.floor(((bucket + 1) * scanLen) / cap));
		let peak = 0;
		let anyFinite = false;
		for (let idx = start; idx < end && idx < scanLen; idx += 1) {
			const n = Number(raw[idx]);
			if (Number.isFinite(n)) {
				anyFinite = true;
				const c = clamp01(n);
				if (c > peak) peak = c;
			}
		}
		if (anyFinite) {
			out.push(peak);
		}
	}
	return out;
}

export interface NormalizedLinkEmbed {
	url: string;
	domain: string;
	title: string | null;
	description: string | null;
}

/**
 * Parse a link card destination once with `URL`, enforce `http:`/`https:` without embedded
 * userinfo credentials, and ALWAYS derive the displayed hostname from `parsed.hostname`
 * rather than trusting a wire-supplied `domain` string (`acf_fdda08de`).
 */
export function normalizeLinkEmbed(
	rawData: Record<string, unknown> | null | undefined
): NormalizedLinkEmbed | null {
	if (!rawData || typeof rawData.url !== 'string') return null;
	const rawUrl = rawData.url.trim();
	if (!rawUrl) return null;
	let parsed: URL;
	try {
		parsed = new URL(rawUrl);
	} catch {
		return null;
	}
	if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
		return null;
	}
	if (parsed.username || parsed.password || !parsed.hostname) {
		return null;
	}
	const title =
		typeof rawData.title === 'string' && rawData.title.trim() ? rawData.title.trim() : null;
	const description =
		typeof rawData.description === 'string' && rawData.description.trim()
			? rawData.description.trim()
			: null;
	return {
		url: parsed.href,
		domain: parsed.hostname.toLowerCase(),
		title,
		description
	};
}

export function decodeBase64Bytes(input: string): Uint8Array {
	const normalized = input.trim().replace(/-/g, '+').replace(/_/g, '/');
	if (!normalized) return new Uint8Array();
	const padded = normalized + '='.repeat((4 - (normalized.length % 4)) % 4);
	const bin = atob(padded);
	const out = new Uint8Array(bin.length);
	for (let i = 0; i < bin.length; i += 1) {
		out[i] = bin.charCodeAt(i);
	}
	return out;
}

export function encodeBase64Bytes(bytes: Uint8Array | number[]): string {
	const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
	if (view.byteLength === 0) return '';
	let bin = '';
	const chunkSize = 0x8000;
	for (let i = 0; i < view.byteLength; i += chunkSize) {
		const slice = view.subarray(i, Math.min(i + chunkSize, view.byteLength));
		bin += String.fromCharCode(...slice);
	}
	return btoa(bin);
}

function asRecord(value: unknown): Record<string, unknown> | null {
	return typeof value === 'object' && value !== null && !Array.isArray(value)
		? (value as Record<string, unknown>)
		: null;
}

/** First defined value among `snake_case` and `camelCase` spellings. */
function field(d: Record<string, unknown>, ...names: string[]): unknown {
	for (const name of names) {
		if (d[name] !== undefined && d[name] !== null) return d[name];
	}
	return undefined;
}

function str(d: Record<string, unknown>, fallback: string, ...names: string[]): string {
	const v = field(d, ...names);
	return v === undefined ? fallback : String(v);
}

function optStr(d: Record<string, unknown>, ...names: string[]): string | undefined {
	const v = field(d, ...names);
	return typeof v === 'string' ? v : undefined;
}

function num(d: Record<string, unknown>, ...names: string[]): number {
	const n = Number(field(d, ...names) ?? 0);
	return Number.isFinite(n) ? n : 0;
}

export function parseReplyReference(raw: unknown): ReplyReference | undefined {
	const obj = asRecord(raw);
	if (!obj) return undefined;
	const messageId = typeof obj.messageId === 'string' ? obj.messageId.trim() : '';
	const senderDid = typeof obj.senderDid === 'string' ? obj.senderDid.trim() : '';
	if (!messageId || !senderDid) return undefined;
	const preview = typeof obj.preview === 'string' ? obj.preview : '';
	return { messageId, senderDid, preview };
}

/**
 * Recover historical double-wrapped reaction strings that older web builds sent through
 * `client.sendMessage` (`{"text":"{\"messageType\":\"reaction\",\"reaction\":{...}}"}`).
 */
function extractDoubleWrappedReaction(text: string): MessageDetails | null {
	const trimmed = text.trim();
	if (!trimmed.startsWith('{')) return null;
	let inner: Record<string, unknown> | null;
	try {
		inner = asRecord(JSON.parse(trimmed));
	} catch {
		return null;
	}
	if (!inner) return null;
	const innerKind = classifyPayload(inner);
	if (innerKind.kind !== 'reaction' || !innerKind.reaction) return null;
	const preview = controlPayloadPreview(trimmed);
	return {
		messageType: 'reaction',
		content: preview ?? '',
		reaction: innerKind.reaction
	};
}

export function extractMessageDetails(plaintextJson: string): MessageDetails {
	try {
		const parsed = JSON.parse(plaintextJson) as Record<string, unknown>;
		const rawType =
			typeof parsed.messageType === 'string'
				? parsed.messageType
				: typeof parsed.type === 'string'
					? parsed.type
					: 'text';
		// Only the fixed lines below are events; any other text belongs to the person who sent it.
		const messageType = rawType === 'system' || rawType === 'event' ? 'text' : rawType;
		const kind = classifyPayload(parsed);
		if (kind.kind === 'reaction') {
			const preview = controlPayloadPreview(plaintextJson);
			return {
				messageType: 'reaction',
				content: preview ?? '',
				...(kind.reaction ? { reaction: kind.reaction } : {})
			};
		}
		if (kind.kind === 'control') return { messageType: 'control', content: '' };
		if (kind.kind === 'event') return { messageType: 'event', content: kind.line };
		const embed = asRecord(parsed.embed);
		if (!embed && typeof parsed.text === 'string') {
			const recovered = extractDoubleWrappedReaction(parsed.text);
			if (recovered) return recovered;
		}
		const reply = parseReplyReference(parsed.reply);
		const content =
			typeof parsed.text === 'string'
				? parsed.text
				: typeof parsed.content === 'string'
					? parsed.content
					: embed || parsed.messageType !== undefined
						? ''
						: plaintextJson;

		if (!embed || typeof embed.type !== 'string') {
			return { messageType, content, ...(reply ? { reply } : {}) };
		}
		// Wire shape nests fields under `data`; legacy Catmos wrote them flat.
		const d = asRecord(embed.data) ?? embed;

		if (embed.type === 'image') {
			return {
				messageType: 'image',
				content,
				...(reply ? { reply } : {}),
				image: {
					blobId: sanitizeAttachmentBlobId(str(d, '', 'blob_id', 'blobId')),
					keyB64: str(d, '', 'key', 'keyB64'),
					ivB64: str(d, '', 'iv', 'ivB64'),
					sha256: str(d, '', 'sha256'),
					contentType: sanitizeRasterImageMime(str(d, 'image/jpeg', 'content_type', 'contentType')),
					size: num(d, 'size'),
					width: num(d, 'width'),
					height: num(d, 'height'),
					altText: optStr(d, 'alt_text', 'altText'),
					blurhash: optStr(d, 'blurhash')
				}
			};
		}
		if (embed.type === 'audio') {
			const keyB64 = str(d, '', 'key', 'keyB64');
			const ivB64 = str(d, '', 'iv', 'ivB64');
			const waveformRaw = field(d, 'waveform');
			return {
				messageType: 'voice',
				content,
				...(reply ? { reply } : {}),
				audio: {
					blobId: sanitizeAttachmentBlobId(str(d, '', 'blob_id', 'blobId')),
					key: decodeBase64Bytes(keyB64),
					iv: decodeBase64Bytes(ivB64),
					keyB64,
					ivB64,
					sha256: str(d, '', 'sha256'),
					contentType: sanitizeAudioMime(
						str(d, DEFAULT_SAFE_AUDIO_MIME, 'content_type', 'contentType')
					),
					size: num(d, 'size'),
					durationMs: num(d, 'duration_ms', 'durationMs'),
					waveform: normalizeWaveform(waveformRaw, MAX_WAVEFORM_READ_SAMPLES),
					transcript: optStr(d, 'transcript')
				}
			};
		}
		if (DISPLAY_EMBED_KINDS.has(embed.type) && asRecord(embed.data)) {
			return {
				messageType,
				content,
				...(reply ? { reply } : {}),
				embed: { type: embed.type as DisplayEmbed['type'], data: d }
			};
		}
		return { messageType, content, ...(reply ? { reply } : {}) };
	} catch {
		return { messageType: 'text', content: plaintextJson };
	}
}
