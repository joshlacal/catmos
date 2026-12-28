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
		assert.match(source, /bind:this=\{gifVideoEl\}/);
		assert.match(source, /autoplay=\{!prefersReducedMotion\}/);
		assert.match(source, /onplay=\{/);
		assert.match(source, /onpause=\{/);
		assert.match(source, /<button[\s\S]*?type="button"[\s\S]*?class="gif-toggle"/);
		assert.match(source, /aria-pressed=\{gifPaused\}/);
		assert.match(source, /aria-label=\{gifPaused\s*\?/);
		assert.match(source, /<Icon name=\{gifPaused \? 'play' : 'pause'\}/);
		assert.match(
			source,
			/await video\.play\(\)[\s\S]*?catch\s*\{[\s\S]*?gifPaused = video\.paused/,
			'MessageBubble must catch rejected video.play() promises and sync gifPaused to video.paused'
		);
	});
});
