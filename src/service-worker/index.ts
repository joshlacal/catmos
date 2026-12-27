import { assets, immutable } from '$app/manifest';
import { version } from '$app/env';
import { self } from '$app/service-worker';
import { isUsableAsset } from './cache-policy';
import { handleNotificationClick } from './notification-click';

const CACHE_NAME = `catmos-cache-${version}`;

// Cache only content-hashed immutable bundles and static assets (never HTML documents or OAuth endpoints).
const APP_SHELL = [...immutable, ...assets]
  // $app/manifest paths have no leading slash (e.g. `auth/desktop-callback.html`).
  .filter(({ path }) => {
    const p = path.replace(/^\/+/, '');
    return (
      !p.startsWith('auth/') &&
      !p.startsWith('oauth/') &&
      p !== 'oauth-client-metadata.json' &&
      p !== '_headers'
    );
  })
  .map(({ path }) => new URL(path, self.registration.scope).href);

// Precache one file, skipping it when the host answered with something else
// (see cache-policy.ts). A skipped file is fetched on demand later, so install
// still succeeds and this version can replace an older, possibly poisoned cache.
async function precache(cache: Cache, href: string): Promise<void> {
  try {
    const response = await fetch(href, { cache: 'no-cache' });
    if (isUsableAsset(new URL(href).pathname, response)) {
      await cache.put(href, response);
    } else {
      // Release the connection: an unread body holds it and can stall the remaining downloads.
      await response.body?.cancel();
    }
  } catch {
    // Offline or a dropped request: leave it to the fetch handler.
  }
}

self.addEventListener('install', (event) => {
  event.waitUntil(
    caches
      .open(CACHE_NAME)
      .then((cache) => Promise.all(APP_SHELL.map((href) => precache(cache, href))))
  );
  self.skipWaiting();
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys().then((keys) =>
      Promise.all(
        keys.filter((key) => key !== CACHE_NAME).map((key) => caches.delete(key))
      )
    )
  );
  self.clients.claim();
});

self.addEventListener('fetch', (event) => {
  const { request } = event;
  const url = new URL(request.url);

  // Skip non-GET requests
  if (request.method !== 'GET') return;

  // Skip cross-origin requests
  if (url.origin !== self.location.origin) return;

  // Never intercept or cache OAuth callbacks, client metadata, or web manifest.
  if (
    url.pathname.startsWith('/auth/') ||
    url.pathname.startsWith('/oauth/') ||
    url.pathname === '/oauth-client-metadata.json' ||
    url.pathname === '/manifest.json'
  ) {
    return;
  }

  // Network-first for HTML navigations so deploys take effect immediately and
  // returning users never initiate OAuth from a stale cached HTML shell.
  const acceptsHtml = request.headers.get('accept')?.includes('text/html') ?? false;
  if (request.mode === 'navigate' || acceptsHtml) {
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (response.ok && !url.search) {
            const clone = response.clone();
            caches.open(CACHE_NAME).then((cache) => cache.put(request, clone));
          }
          return response;
        })
        .catch(() =>
          caches
            .match(request)
            .then((cached) => cached ?? new Response('Offline', { status: 503 }))
        )
    );
    return;
  }

  // Network-first for API routes
  if (url.pathname.startsWith('/api/')) {
    event.respondWith(
      fetch(request)
        .then((response) => {
          const clone = response.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(request, clone));
          return response;
        })
        .catch(() => caches.match(request).then((r) => r ?? new Response('Offline', { status: 503 })))
    );
    return;
  }

  // Cache-first only for content-hashed immutable bundles
  if (url.pathname.startsWith('/_app/immutable/')) {
    event.respondWith(
      caches.match(request).then((cached) => {
        // An HTML body under a bundle URL is a stored document fallback: ignore it and refetch.
        if (cached && isUsableAsset(url.pathname, cached)) return cached;
        return fetch(request).then((response) => {
          if (isUsableAsset(url.pathname, response)) {
            const clone = response.clone();
            caches.open(CACHE_NAME).then((cache) => cache.put(request, clone));
          } else if (cached) {
            caches.open(CACHE_NAME).then((cache) => cache.delete(request));
          }
          return response;
        });
      })
    );
    return;
  }

  // Network-first fallback for other same-origin static files (theme-init.js, icons, etc.)
  event.respondWith(
    fetch(request)
      .then((response) => {
        if (isUsableAsset(url.pathname, response)) {
          const clone = response.clone();
          caches.open(CACHE_NAME).then((cache) => cache.put(request, clone));
        }
        return response;
      })
      .catch(() =>
        caches
          .match(request)
          .then((r) =>
            r && isUsableAsset(url.pathname, r) ? r : new Response('Offline', { status: 503 })
          )
      )
  );
});

self.addEventListener('notificationclick', (event) => {
  event.waitUntil(
    handleNotificationClick(event, self.clients, self.location.origin, self.registration.scope)
  );
});
