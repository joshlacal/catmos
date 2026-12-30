import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterEach, describe, it } from 'node:test';
import { get } from 'svelte/store';
import {
	clearToasts,
	dismissToast,
	pauseToast,
	resumeToast,
	showToast,
	toasts
} from '../src/lib/utils/announcer.ts';
import {
	ALLOWED_GIF_CDN_HOSTS,
	DESKTOP_CONNECT_HTTPS_ORIGINS,
	isAllowedGifHost,
	isAllowedGifMediaMime,
	isPrivateOrInvalidGifHostname,
	normalizeGifEmbed,
	readBoundedResponseBlob
} from '../src/lib/message-embed.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

describe('Pausable toast timers and persistent action defaults (WCAG 2.2 SC 2.2.1)', () => {
	afterEach(() => {
		clearToasts();
	});

	it('keeps action toasts open until dismissal by default while keeping informational toasts at 4500ms', (t) => {
		t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });

		const actionId = showToast({
			message: 'Message deleted',
			tone: 'info',
			actionLabel: 'Undo',
			onAction: () => {}
		});
		const infoId = showToast({
			message: 'Copied message text',
			tone: 'success'
		});

		const initial = get(toasts);
		assert.equal(initial.find((item) => item.id === actionId)?.durationMs, 0);
		assert.equal(initial.find((item) => item.id === infoId)?.durationMs, 4500);

		t.mock.timers.tick(4499);
		assert.equal(get(toasts).length, 2);

		t.mock.timers.tick(1);
		assert.deepEqual(
			get(toasts).map((item) => item.id),
			[actionId],
			'standard informational toast should auto-dismiss at 4500ms'
		);

		t.mock.timers.tick(60_000);
		assert.deepEqual(
			get(toasts).map((item) => item.id),
			[actionId],
			'action toast should remain open indefinitely until dismissed'
		);

		dismissToast(actionId);
		assert.equal(get(toasts).length, 0);
	});

	it('respects explicit durationMs on action toasts', (t) => {
		t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });

		const id = showToast({
			message: 'Temporary action toast',
			actionLabel: 'Retry',
			onAction: () => {},
			durationMs: 2000
		});

		assert.equal(get(toasts)[0]?.durationMs, 2000);

		t.mock.timers.tick(1999);
		assert.equal(get(toasts).length, 1);

		t.mock.timers.tick(1);
		assert.equal(get(toasts).length, 0);
		assert.ok(id);
	});

	it('pauses timed toasts and preserves remaining duration across resume cycles', (t) => {
		t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });

		const id = showToast({
			message: 'Invite link copied.',
			tone: 'success',
			durationMs: 4000
		});

		// Advance 1500ms -> 2500ms remaining
		t.mock.timers.tick(1500);
		pauseToast(id);
		// Repeated pauseToast calls should be idempotent
		pauseToast(id);

		// While paused, advancing well past the original 4000ms must not dismiss the toast
		t.mock.timers.tick(10_000);
		assert.equal(get(toasts).length, 1);

		// Resume with 2500ms remaining
		resumeToast(id);
		// Repeated resumeToast calls should be idempotent
		resumeToast(id);

		// Advance 1000ms -> 1500ms remaining, then pause again
		t.mock.timers.tick(1000);
		assert.equal(get(toasts).length, 1);
		pauseToast(id);

		t.mock.timers.tick(10_000);
		assert.equal(get(toasts).length, 1);

		// Resume with 1500ms remaining
		resumeToast(id);
		t.mock.timers.tick(1499);
		assert.equal(get(toasts).length, 1);

		t.mock.timers.tick(1);
		assert.equal(get(toasts).length, 0);
	});

	it('safely ignores pauseToast and resumeToast for persistent or unknown toast IDs', (t) => {
		t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });

		const actionId = showToast({
			message: 'Persistent toast',
			actionLabel: 'View',
			onAction: () => {}
		});

		assert.doesNotThrow(() => {
			pauseToast(actionId);
			resumeToast(actionId);
			pauseToast('missing-toast-id');
			resumeToast('missing-toast-id');
		});

		t.mock.timers.tick(10_000);
		assert.deepEqual(
			get(toasts).map((item) => item.id),
			[actionId]
		);
	});
});

describe('ToastHost and MessageBubble accessibility markup (WCAG 2.2 SC 2.2.1 / 2.2.2)', () => {
	it('wires hover and focus pause/resume handlers with focus-within guard in ToastHost.svelte', () => {
		const source = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/ToastHost.svelte'), 'utf8');

		assert.match(source, /\bpauseToast\b/);
		assert.match(source, /\bresumeToast\b/);
		assert.match(source, /onmouseenter=\{/);
		assert.match(source, /onmouseleave=\{/);
		assert.match(source, /onfocusin=\{/);
		assert.match(source, /onfocusout=\{/);
		assert.match(
			source,
			/currentTarget\.contains\(relatedTarget\)/,
			'ToastHost must guard focusout when focus moves between buttons inside the toast card'
		);
		assert.match(
			source,
			/!focusedToasts\.has\(/,
			'ToastHost must only resume on mouseleave when focus is not inside the toast card'
		);
		assert.match(
			source,
			/!hoveredToasts\.has\(/,
			'ToastHost must only resume on focusout when pointer is not hovering the toast card'
		);
	});

	it('renders a keyboard-accessible GIF pause/play toggle synced with video playback in MessageBubble.svelte', () => {
		const source = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/MessageBubble.svelte'),
			'utf8'
		);

		assert.match(source, /<div class="gif-embed-wrap">/);
		assert.match(source, /normalizeGifEmbed/);
		assert.match(source, /URL\.createObjectURL/);
		assert.match(source, /URL\.revokeObjectURL/);
		assert.match(source, /bind:this=\{gifVideoEl\}/);
		assert.match(source, /src=\{gifResolvedSrc\}/);
		assert.match(source, /autoplay=\{!prefersReducedMotion\}/);
		assert.match(source, /onplay=\{/);
		assert.match(source, /onpause=\{/);
		assert.match(source, /onerror=\{handleGifError\}/);
		assert.match(source, /class="gif-fallback"/);
		assert.match(source, /<button[\s\S]*?type="button"[\s\S]*?class="gif-toggle"/);
		assert.match(source, /aria-pressed=\{gifPaused\}/);
		assert.match(source, /aria-label=\{gifPaused\s*\?/);
		assert.match(source, /<Icon name=\{gifPaused \? 'play' : 'pause'\}/);
		assert.match(
			source,
			/await video\.play\(\)[\s\S]*?catch\s*\{[\s\S]*?gifPaused = video\.paused/,
			'MessageBubble must catch rejected video.play() promises and sync gifPaused to video.paused'
		);
		assert.match(source, /redirect:\s*'error'/);
		assert.match(source, /credentials:\s*'omit'/);
		assert.match(source, /response\.redirected/);
		assert.match(source, /readBoundedResponseBlob/);
		assert.match(source, /IntersectionObserver/);
		assert.match(source, /requireClickToLoadGifs/);
		assert.match(source, /class="gif-click-to-load"/);
		assert.match(source, /class="gif-load-btn"/);
		assert.match(source, /gifEmbed\.hostname/);
		assert.match(source, /desktop:\s*isDesktopGifPolicy/);
	});
});

describe('GIF media source classification under media-src self blob: data:', () => {
	it('classifies direct approved sources, allowlisted HTTPS fetch-blob sources, click-to-load public hosts, and unsupported URLs', () => {
		const dataGif = normalizeGifEmbed(
			{ mp4_url: 'data:video/webm;base64,AAAA', title: 'Wave', width: 320, height: 240 },
			'http://localhost:1420'
		);
		assert.deepEqual(dataGif, {
			rawUrl: 'data:video/webm;base64,AAAA',
			sourceKind: 'direct',
			directSrc: 'data:video/webm;base64,AAAA',
			title: 'Wave',
			width: 320,
			height: 240
		});

		const blobGif = normalizeGifEmbed(
			{ mp4_url: 'blob:http://localhost:1420/1234-5678' },
			'http://localhost:1420'
		);
		assert.equal(blobGif?.sourceKind, 'direct');
		assert.equal(blobGif?.directSrc, 'blob:http://localhost:1420/1234-5678');

		const relativeGif = normalizeGifEmbed(
			{ mp4_url: '/fixtures/loop.webm' },
			'http://localhost:1420'
		);
		assert.equal(relativeGif?.sourceKind, 'direct');
		assert.equal(relativeGif?.directSrc, '/fixtures/loop.webm');

		const sameOriginGif = normalizeGifEmbed(
			{ mp4_url: 'http://localhost:1420/media/loop.mp4' },
			'http://localhost:1420'
		);
		assert.equal(sameOriginGif?.sourceKind, 'direct');
		assert.equal(sameOriginGif?.directSrc, 'http://localhost:1420/media/loop.mp4');

		for (const host of ALLOWED_GIF_CDN_HOSTS) {
			assert.equal(isAllowedGifHost(host), true);
			const allowlistedGif = normalizeGifEmbed(
				{ mp4_url: `https://${host}/x.mp4`, title: 'Cat' },
				'http://localhost:1420'
			);
			assert.equal(allowlistedGif?.sourceKind, 'fetch-blob', `expected fetch-blob for ${host}`);
			assert.equal(allowlistedGif?.directSrc, null);
			assert.equal(allowlistedGif?.hostname, host);
			assert.equal(allowlistedGif?.rawUrl, `https://${host}/x.mp4`);
		}

		const nonDefaultPortAllowlisted = normalizeGifEmbed(
			{ mp4_url: 'https://media.tenor.com:8443/x.mp4', title: 'Custom Port' },
			'http://localhost:1420'
		);
		assert.equal(nonDefaultPortAllowlisted?.sourceKind, 'click-to-load');
		assert.equal(nonDefaultPortAllowlisted?.hostname, 'media.tenor.com');

		const unknownPublicHost = normalizeGifEmbed(
			{ mp4_url: 'https://cdn.example.com/clip.mp4', title: 'External' },
			'http://localhost:1420'
		);
		assert.equal(unknownPublicHost?.sourceKind, 'click-to-load');
		assert.equal(unknownPublicHost?.directSrc, null);
		assert.equal(unknownPublicHost?.hostname, 'cdn.example.com');
		assert.equal(unknownPublicHost?.rawUrl, 'https://cdn.example.com/clip.mp4');

		for (const badUrl of [
			'',
			'http://insecure.example/x.mp4',
			'//media.tenor.com/x.mp4',
			'javascript:alert(1)',
			'data:text/html,<script>alert(1)</script>',
			'https://user:pass@media.tenor.com/x.mp4',
			'https://localhost/x.mp4',
			'https://localhost./x.mp4',
			'https://sub.localhost/x.mp4',
			'https://printer.local/x.mp4',
			'https://printer.local./x.mp4',
			'https://metadata.internal/x.mp4',
			'https://router.home.arpa/x.mp4',
			'https://intranet/x.mp4',
			'https://127.0.0.1/x.mp4',
			'https://10.0.0.1/x.mp4',
			'https://172.16.0.1/x.mp4',
			'https://192.168.1.10/x.mp4',
			'https://169.254.169.254/latest/meta-data/',
			'https://8.8.8.8/x.mp4',
			'https://2130706433/x.mp4',
			'https://[::1]/x.mp4',
			'https://[fe80::1]/x.mp4',
			'https://[2001:db8::1]/x.mp4'
		]) {
			const result = normalizeGifEmbed({ mp4_url: badUrl }, 'http://localhost:1420');
			assert.equal(result?.sourceKind, 'unsupported', `expected unsupported for ${badUrl}`);
			assert.equal(result?.directSrc, null);
		}

		assert.equal(isPrivateOrInvalidGifHostname('127.0.0.1'), true);
		assert.equal(isPrivateOrInvalidGifHostname('[::1]'), true);
		assert.equal(isPrivateOrInvalidGifHostname('localhost'), true);
		assert.equal(isPrivateOrInvalidGifHostname('app.local'), true);
		assert.equal(isPrivateOrInvalidGifHostname('service.internal'), true);
		assert.equal(isPrivateOrInvalidGifHostname('media.tenor.com'), false);
		assert.equal(isPrivateOrInvalidGifHostname('cdn.example.com'), false);
	});

	it('validates fetched GIF media MIME types strictly', () => {
		assert.equal(isAllowedGifMediaMime('video/mp4'), true);
		assert.equal(isAllowedGifMediaMime('video/mp4; codecs="avc1.42E01E"'), true);
		assert.equal(isAllowedGifMediaMime('video/webm'), true);
		assert.equal(isAllowedGifMediaMime('video/webm; codecs="vp9"'), true);
		assert.equal(isAllowedGifMediaMime('application/octet-stream'), false);
		assert.equal(isAllowedGifMediaMime(null), false);
		assert.equal(isAllowedGifMediaMime(undefined), false);
		assert.equal(isAllowedGifMediaMime(''), false);
		assert.equal(isAllowedGifMediaMime('   '), false);
		assert.equal(isAllowedGifMediaMime('text/html; charset=utf-8'), false);
		assert.equal(isAllowedGifMediaMime('image/svg+xml'), false);
		assert.equal(isAllowedGifMediaMime('application/json'), false);
	});

	it('classifies uncontactable external origins as unsupported on desktop while keeping direct and existing desktop origins', () => {
		const dataGif = normalizeGifEmbed(
			{ mp4_url: 'data:video/webm;base64,AAAA', title: 'Local Wave', width: 320, height: 240 },
			'tauri://localhost',
			{ desktop: true }
		);
		assert.equal(dataGif?.sourceKind, 'direct');

		const sameOriginGif = normalizeGifEmbed(
			{ mp4_url: 'http://localhost:1420/fixtures/loop.webm' },
			'http://localhost:1420',
			{ desktop: true }
		);
		assert.equal(sameOriginGif?.sourceKind, 'direct');

		// External GIF CDNs and arbitrary public hosts are outside desktop connect-src
		for (const host of [...ALLOWED_GIF_CDN_HOSTS, 'cdn.example.com']) {
			const res = normalizeGifEmbed(
				{ mp4_url: `https://${host}/clip.webm`, title: 'External' },
				'tauri://localhost',
				{ desktop: true }
			);
			assert.equal(
				res?.sourceKind,
				'unsupported',
				`desktop policy must classify uncontactable origin https://${host} as unsupported`
			);
			assert.equal(res?.directSrc, null);
		}

		// Existing desktop HTTPS origins remain contactable (requiring click-to-load if not in CDN allowlist)
		for (const origin of DESKTOP_CONNECT_HTTPS_ORIGINS) {
			const res = normalizeGifEmbed(
				{ mp4_url: `${origin}/media/clip.webm`, title: 'Existing Desktop Origin' },
				'tauri://localhost',
				{ desktop: true }
			);
			assert.equal(
				res?.sourceKind,
				'click-to-load',
				`existing desktop origin ${origin} should remain contactable via click-to-load`
			);
		}
	});

	it('enforces maxBytes while streaming response bodies, including when Content-Length is absent or understated', async () => {
		// 1. Bounded streamed response with NO Content-Length succeeds and preserves bytes + MIME
		const chunkA = new Uint8Array([0x1a, 0x45, 0xdf, 0xa3]);
		const chunkB = new Uint8Array([0x01, 0x02, 0x03, 0x04]);
		const okStream = new ReadableStream<Uint8Array>({
			start(controller) {
				controller.enqueue(chunkA);
				controller.enqueue(chunkB);
				controller.close();
			}
		});
		const okResponse = new Response(okStream, {
			status: 200,
			headers: { 'Content-Type': 'video/webm' }
		});
		assert.equal(okResponse.headers.get('content-length'), null);
		const okBlob = await readBoundedResponseBlob(okResponse, 16, { mimeType: 'video/webm' });
		assert.equal(okBlob.size, 8);
		assert.equal(okBlob.type, 'video/webm');
		assert.deepEqual(
			new Uint8Array(await okBlob.arrayBuffer()),
			new Uint8Array([...chunkA, ...chunkB])
		);

		// 2. Oversized streamed response with NO Content-Length cancels mid-stream before remaining chunks are pulled
		let pulledChunks = 0;
		let streamCancelled = false;
		let abortCalled = false;
		const oversizedStream = new ReadableStream<Uint8Array>({
			pull(controller) {
				pulledChunks += 1;
				if (pulledChunks > 20) {
					controller.close();
					return;
				}
				controller.enqueue(new Uint8Array(1024));
			},
			cancel() {
				streamCancelled = true;
			}
		});
		const oversizedResponse = new Response(oversizedStream, {
			status: 200,
			headers: { 'Content-Type': 'video/webm' }
		});
		assert.equal(oversizedResponse.headers.get('content-length'), null);
		await assert.rejects(
			() =>
				readBoundedResponseBlob(oversizedResponse, 3000, {
					mimeType: 'video/webm',
					onAbort: () => {
						abortCalled = true;
					}
				}),
			/Media exceeds maximum size/
		);
		assert.equal(streamCancelled, true, 'oversized stream must be cancelled immediately');
		assert.equal(abortCalled, true, 'onAbort callback must fire when limit is exceeded');
		assert.ok(
			pulledChunks <= 4,
			`reader must stop pulling chunks once limit is crossed (pulled ${pulledChunks})`
		);

		// 3. Oversized Content-Length rejects before reading any chunks
		let headerRejectPulls = 0;
		let headerRejectCancelled = false;
		const headerRejectStream = new ReadableStream<Uint8Array>({
			pull(controller) {
				headerRejectPulls += 1;
				controller.enqueue(new Uint8Array(512));
			},
			cancel() {
				headerRejectCancelled = true;
			}
		});
		const headerRejectResponse = new Response(headerRejectStream, {
			status: 200,
			headers: { 'Content-Type': 'video/webm', 'Content-Length': '999999' }
		});
		await assert.rejects(
			() => readBoundedResponseBlob(headerRejectResponse, 4096),
			/Media exceeds maximum size/
		);
		assert.equal(headerRejectPulls, 0, 'oversized Content-Length must reject without reading body');
		assert.equal(headerRejectCancelled, true);

		// 4. Misleadingly small Content-Length still enforces the streaming byte ceiling
		let liedCancelled = false;
		const liedStream = new ReadableStream<Uint8Array>({
			pull(controller) {
				controller.enqueue(new Uint8Array(2048));
			},
			cancel() {
				liedCancelled = true;
			}
		});
		const liedResponse = new Response(liedStream, {
			status: 200,
			headers: { 'Content-Type': 'video/webm', 'Content-Length': '10' }
		});
		await assert.rejects(
			() => readBoundedResponseBlob(liedResponse, 3000),
			/Media exceeds maximum size/
		);
		assert.equal(liedCancelled, true);

		// 5. Empty streamed body rejects
		const emptyResponse = new Response(
			new ReadableStream<Uint8Array>({
				start(controller) {
					controller.close();
				}
			}),
			{ status: 200, headers: { 'Content-Type': 'video/webm' } }
		);
		await assert.rejects(
			() => readBoundedResponseBlob(emptyResponse, 4096),
			/Invalid media payload size/
		);
	});
});
