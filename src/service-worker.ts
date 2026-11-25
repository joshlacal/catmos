/// <reference types="@sveltejs/kit" />
/// <reference no-default-lib="true"/>
/// <reference lib="esnext" />
/// <reference lib="webworker" />

declare const self: ServiceWorkerGlobalScope;

import { build, files, version } from '$service-worker';

const CACHE_NAME = `catmos-v2-${version}`;

const STATIC_ASSETS = [...build, ...files].filter(
	(asset) => !asset.startsWith('/auth') && !asset.startsWith('/api')
);
const STATIC_ASSET_SET = new Set(STATIC_ASSETS);

function isSensitiveOrDynamic(url: URL): boolean {
	// Never cache OAuth callbacks, API routes, or any URL carrying query params
	// (such as session_id, code, state, or error).
	if (url.search.length > 0) return true;
	if (url.pathname === '/auth/callback' || url.pathname.startsWith('/auth/')) return true;
	if (url.pathname.startsWith('/api/')) return true;
	return false;
}

self.addEventListener('install', (event) => {
	event.waitUntil(
		caches
			.open(CACHE_NAME)
			.then((cache) => cache.addAll(STATIC_ASSETS))
			.then(() => self.skipWaiting())
	);
});

self.addEventListener('activate', (event) => {
	event.waitUntil(
		caches
			.keys()
			.then((keys) =>
				Promise.all(keys.filter((key) => key !== CACHE_NAME).map((key) => caches.delete(key)))
			)
			.then(() => self.clients.claim())
	);
});

self.addEventListener('fetch', (event) => {
	const { request } = event;

	// Only handle same-origin GET requests.
	if (request.method !== 'GET') return;

	const url = new URL(request.url);
	if (url.origin !== self.location.origin) return;

	// Bypass Cache Storage completely for OAuth callbacks, API paths, and query URLs.
	if (isSensitiveOrDynamic(url)) return;

	// Cache-first ONLY for SvelteKit content-hashed immutable assets.
	if (url.pathname.startsWith('/_app/immutable/')) {
		event.respondWith(
			caches.match(request).then((cached) => {
				if (cached) return cached;
				return fetch(request).then((response) => {
					if (response.ok && response.type === 'basic') {
						const clone = response.clone();
						caches.open(CACHE_NAME).then((cache) => cache.put(request, clone));
					}
					return response;
				});
			})
		);
		return;
	}

	// Network-first for HTML navigations with offline cached shell fallback.
	if (request.mode === 'navigate') {
		event.respondWith(
			fetch(request)
				.then((response) => {
					if (response.ok && response.type === 'basic' && url.pathname === '/') {
						const clone = response.clone();
						caches.open(CACHE_NAME).then((cache) => cache.put('/', clone));
					}
					return response;
				})
				.catch(async () => {
					const fallback =
						(await caches.match(request)) ??
						(await caches.match('/')) ??
						(await caches.match('/index.html'));
					return (
						fallback ??
						new Response('Offline. Check your network connection and try again.', {
							status: 503,
							headers: { 'Content-Type': 'text/plain; charset=utf-8' }
						})
					);
				})
		);
		return;
	}

	// Network-first for unhashed static files (icons, manifest) with offline fallback.
	if (STATIC_ASSET_SET.has(url.pathname)) {
		event.respondWith(
			fetch(request)
				.then((response) => {
					if (response.ok && response.type === 'basic') {
						const clone = response.clone();
						caches.open(CACHE_NAME).then((cache) => cache.put(request, clone));
					}
					return response;
				})
				.catch(async () => {
					const cached = await caches.match(request);
					return cached ?? new Response('', { status: 503 });
				})
		);
	}
});
