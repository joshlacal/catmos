import type { Config } from '@sveltejs/kit/vite';
import { ALLOWED_GIF_CDN_ORIGINS } from './message-embed.ts';

type SvelteKitCspDirectives = NonNullable<NonNullable<Config['csp']>['directives']>;

/**
 * Canonical Content Security Policy directives shared across the SvelteKit
 * static bundle (`vite.config.ts`) and verified against Tauri (`tauri.conf.json`)
 * and static edge response headers (`static/_headers`).
 *
 * Security invariants:
 * - Zero `'unsafe-inline'` or `'unsafe-eval'` in `script-src`; only `'self'`
 *   and `'wasm-unsafe-eval'` (required for WebAssembly instantiation of OpenMLS),
 *   plus SvelteKit's compile-time SHA-256 bootstrap hash (`mode: 'hash'`).
 * - Web `connect-src` retains `'https:'` because browser ATProto OAuth and Personal
 *   Data Server (PDS) requests currently connect directly to arbitrary user-hosted
 *   PDS and Authorization Server origins rather than a fixed proxy origin, alongside
 *   the Petrel CAB (`https://api.catbird.blue`), DNS-over-HTTPS
 *   (`https://cloudflare-dns.com`), and our delivery service
 *   (`https://chat.catbird.blue` / `wss://chat.catbird.blue`). Until browser ATProto
 *   PDS traffic routes through a fixed proxy origin, arbitrary remote GIF fetches are
 *   blocked client-side via `ALLOWED_GIF_CDN_HOSTS`, private/loopback host rejection,
 *   and the click-to-load gate in `src/lib/message-embed.ts` and `MessageBubble.svelte`.
 * - Desktop (`CATMOS_TAURI_CONNECT_ORIGINS` and `src-tauri/tauri.conf.json`) omits
 *   wildcard `'https:'` and explicitly allows only the exact `ALLOWED_GIF_CDN_ORIGINS`
 *   for cross-platform parity.
 * - `media-src 'self' blob: data:` ensures `<video>` never loads remote origins directly.
 * - `object-src 'none'`, `base-uri 'self'`, `form-action 'self'`, and
 *   `frame-ancestors 'none'` block plugin execution, base-tag hijacking,
 *   credential-exfiltrating form posts, and clickjacking frames.
 */
export const CATMOS_WEB_CONNECT_ORIGINS = [
	'self',
	'https:',
	'https://api.catbird.blue',
	'https://chat.catbird.blue',
	'wss://chat.catbird.blue',
	'https://public.api.bsky.app',
	'https://cloudflare-dns.com',
	...ALLOWED_GIF_CDN_ORIGINS
] as const;

export const CATMOS_TAURI_CONNECT_ORIGINS = [
	'self',
	'ipc:',
	'http://ipc.localhost',
	'https://api.catbird.blue',
	'wss://api.catbird.blue',
	'https://chat.catbird.blue',
	'wss://chat.catbird.blue',
	'https://public.api.bsky.app',
	...ALLOWED_GIF_CDN_ORIGINS
] as const;

export const CATMOS_SVELTEKIT_CSP_DIRECTIVES = {
	'default-src': ['self'],
	'script-src': ['self', 'wasm-unsafe-eval'],
	'style-src': ['self', 'unsafe-inline'],
	'img-src': ['self', 'data:', 'blob:', 'https:'],
	'media-src': ['self', 'blob:', 'data:'],
	'font-src': ['self'],
	'manifest-src': ['self'],
	'worker-src': ['self'],
	'connect-src': [...CATMOS_WEB_CONNECT_ORIGINS],
	'object-src': ['none'],
	'base-uri': ['self'],
	'form-action': ['self'],
	'frame-ancestors': ['none']
} satisfies SvelteKitCspDirectives;
