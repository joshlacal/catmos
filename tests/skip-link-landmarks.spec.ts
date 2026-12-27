import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import {
	focusSkipLinkTarget,
	resolveSkipLinkTarget,
	type FocusableTarget
} from '../src/lib/skip-link.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function collectSvelteFiles(dir: string): string[] {
	const out: string[] = [];
	for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
		const full = path.join(dir, entry.name);
		if (entry.isDirectory()) {
			out.push(...collectSvelteFiles(full));
		} else if (entry.isFile() && entry.name.endsWith('.svelte')) {
			out.push(full);
		}
	}
	return out.sort();
}

function makeTarget(visible: boolean): FocusableTarget & { focused: number } {
	return {
		focused: 0,
		getClientRects: () => ({ length: visible ? 1 : 0 }),
		focus() {
			this.focused += 1;
		}
	};
}

describe('Skip link target resolution and main landmark semantics (WCAG 2.2 SC 2.4.1 / 1.3.1 / 4.1.2)', () => {
	it('focuses #main-thread when visible and falls back to #sidebar when #main-thread is hidden on mobile', () => {
		const mainVisible = makeTarget(true);
		const sidebarVisible = makeTarget(true);
		let prevented = 0;
		const desktopDoc = {
			getElementById: (id: string) =>
				id === 'main-thread' ? mainVisible : id === 'sidebar' ? sidebarVisible : null
		};
		assert.equal(resolveSkipLinkTarget(desktopDoc), mainVisible);
		assert.equal(
			focusSkipLinkTarget(desktopDoc, {
				preventDefault() {
					prevented += 1;
				}
			}),
			true
		);
		assert.equal(mainVisible.focused, 1);
		assert.equal(sidebarVisible.focused, 0);
		assert.equal(prevented, 1);

		const mainHidden = makeTarget(false);
		const mobileSidebar = makeTarget(true);
		const mobileDoc = {
			getElementById: (id: string) =>
				id === 'main-thread' ? mainHidden : id === 'sidebar' ? mobileSidebar : null
		};
		assert.equal(resolveSkipLinkTarget(mobileDoc), mobileSidebar);
		assert.equal(focusSkipLinkTarget(mobileDoc), true);
		assert.equal(mainHidden.focused, 0);
		assert.equal(mobileSidebar.focused, 1);

		assert.equal(resolveSkipLinkTarget({ getElementById: () => null }), null);
		assert.equal(focusSkipLinkTarget({ getElementById: () => null }), false);
	});

	it('ensures every <main> landmark has id="main-thread", tabindex="-1", and no role="status" override', () => {
		const files = collectSvelteFiles(SRC_ROOT);
		let mainCount = 0;
		const violations: string[] = [];

		for (const file of files) {
			const rel = path.relative(SRC_ROOT, file);
			const content = fs.readFileSync(file, 'utf8');
			const matches = content.matchAll(/<main\b[^>]*>/g);
			for (const match of matches) {
				mainCount += 1;
				const tag = match[0];
				if (!/\bid\s*=\s*["']main-thread["']/.test(tag)) {
					violations.push(`${rel}: <main> missing id="main-thread": ${tag}`);
				}
				if (!/\btabindex\s*=\s*["']-1["']/.test(tag)) {
					violations.push(`${rel}: <main> missing tabindex="-1": ${tag}`);
				}
				if (/\brole\s*=\s*["']status["']/.test(tag)) {
					violations.push(`${rel}: <main> overrides landmark with role="status": ${tag}`);
				}
			}
		}

		assert.ok(mainCount >= 10, `expected at least 10 <main> landmarks, found ${mainCount}`);
		assert.deepEqual(violations, []);

		// Error route must render <main id="main-thread" tabindex="-1">
		const errorPage = fs.readFileSync(path.join(SRC_ROOT, 'routes/+error.svelte'), 'utf8');
		assert.match(errorPage, /<main\b[^>]*id="main-thread"[^>]*tabindex="-1"/);

		// Sidebar mobile fallback target must be programmatically focusable
		const sidebar = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/Sidebar.svelte'), 'utf8');
		assert.match(sidebar, /<aside\b[^>]*id="sidebar"[^>]*tabindex="-1"/);

		// Root skip link preserves href="#main-thread" and wires onclick handler
		const layout = fs.readFileSync(path.join(SRC_ROOT, 'routes/+layout.svelte'), 'utf8');
		assert.match(layout, /<a\b[^>]*href="#main-thread"[^>]*class="skip-link"[^>]*onclick=/);
	});
});
