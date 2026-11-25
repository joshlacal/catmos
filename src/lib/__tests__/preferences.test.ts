import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

function createMockMatchMedia(initialDark: boolean) {
	let matches = initialDark;
	const listeners = new Set<(event: MediaQueryListEvent) => void>();
	const mql = {
		get matches() {
			return matches;
		},
		media: '(prefers-color-scheme: dark)',
		onchange: null,
		addEventListener: vi.fn((type: string, cb: (e: MediaQueryListEvent) => void) => {
			if (type === 'change') listeners.add(cb);
		}),
		removeEventListener: vi.fn((type: string, cb: (e: MediaQueryListEvent) => void) => {
			if (type === 'change') listeners.delete(cb);
		}),
		addListener: vi.fn(),
		removeListener: vi.fn(),
		dispatchEvent: vi.fn()
	};

	const setDark = (next: boolean) => {
		matches = next;
		const event = { matches: next, media: mql.media } as MediaQueryListEvent;
		for (const listener of listeners) {
			listener(event);
		}
	};

	return {
		matchMedia: vi.fn(() => mql as unknown as MediaQueryList),
		setDark
	};
}

describe('preferences store', () => {
	const originalMatchMedia = window.matchMedia;

	beforeEach(() => {
		localStorage.clear();
		vi.resetModules();
	});

	afterEach(() => {
		Object.defineProperty(window, 'matchMedia', {
			value: originalMatchMedia,
			configurable: true,
			writable: true
		});
	});

	it('persists scheme, accent, contrast, and density and updates DOM attributes', async () => {
		const mm = createMockMatchMedia(true);
		Object.defineProperty(window, 'matchMedia', {
			value: mm.matchMedia,
			configurable: true,
			writable: true
		});

		const prefs = await import('$lib/stores/preferences');

		prefs.setScheme('black');
		prefs.setAccent('lavender');
		prefs.setContrast('more');
		prefs.setDensity('compact');

		const stored = JSON.parse(localStorage.getItem('catmos-prefs')!);
		expect(stored.scheme).toBe('black');
		expect(stored.accent).toBe('lavender');
		expect(stored.contrast).toBe('more');
		expect(stored.density).toBe('compact');

		expect(document.documentElement.getAttribute('data-theme')).toBe('black');
		expect(document.documentElement.getAttribute('data-accent')).toBe('lavender');
		expect(document.documentElement.getAttribute('data-contrast')).toBe('more');
		expect(document.documentElement.getAttribute('data-density')).toBe('compact');
	});

	it('scopes pin and mute toggles per active DID', async () => {
		const mm = createMockMatchMedia(true);
		Object.defineProperty(window, 'matchMedia', {
			value: mm.matchMedia,
			configurable: true,
			writable: true
		});

		const prefs = await import('$lib/stores/preferences');

		prefs.setActiveDid('did:plc:alice');
		expect(prefs.togglePin('convo-1')).toBe(true);
		expect(prefs.toggleMute('convo-2')).toBe(true);
		expect(prefs.isPinned('convo-1')).toBe(true);
		expect(prefs.isMuted('convo-2')).toBe(true);

		prefs.setActiveDid('did:plc:bob');
		expect(prefs.isPinned('convo-1')).toBe(false);
		expect(prefs.isMuted('convo-2')).toBe(false);

		prefs.setActiveDid('did:plc:alice');
		expect(prefs.isPinned('convo-1')).toBe(true);
		expect(prefs.togglePin('convo-1')).toBe(false);
		expect(prefs.isPinned('convo-1')).toBe(false);
	});

	it('updates effective scheme on OS matchMedia change without overwriting stored preference', async () => {
		const mm = createMockMatchMedia(true);
		Object.defineProperty(window, 'matchMedia', {
			value: mm.matchMedia,
			configurable: true,
			writable: true
		});

		const prefs = await import('$lib/stores/preferences');

		prefs.setScheme('system');
		expect(prefs.resolveEffectiveScheme()).toBe('dim');
		expect(prefs.getSystemSchemeLabel()).toBe('System (currently dark)');

		mm.setDark(false);
		expect(prefs.resolveEffectiveScheme()).toBe('light');
		expect(prefs.getSystemSchemeLabel()).toBe('System (currently light)');
		expect(document.documentElement.getAttribute('data-theme')).toBe('light');
		// Stored preference remains 'system': never deleted or mutated
		expect(get(prefs.preferences).scheme).toBe('system');
		expect(JSON.parse(localStorage.getItem('catmos-prefs')!).scheme).toBe('system');

		// Explicit choice stays pinned even when OS changes
		prefs.setScheme('black');
		mm.setDark(true);
		mm.setDark(false);
		expect(get(prefs.preferences).scheme).toBe('black');
		expect(prefs.resolveEffectiveScheme()).toBe('black');
		expect(document.documentElement.getAttribute('data-theme')).toBe('black');
	});
});
