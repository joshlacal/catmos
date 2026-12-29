import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

describe('Subroute shell scroll padding (WCAG 2.2 SC 2.4.11 Focus Not Obscured)', () => {
	it('defines scroll-padding-block-start with --header-height on .subroute-shell', () => {
		const layout = fs.readFileSync(path.join(SRC_ROOT, 'routes/+layout.svelte'), 'utf8');

		// Settings subroutes remain wrapped in the .subroute-shell main landmark
		assert.match(
			layout,
			/\{:else if isSettingsRoute\}\s*<main\b[^>]*class="subroute-shell"[^>]*>/,
			'expected isSettingsRoute to render <main class="subroute-shell">'
		);

		const ruleMatch = layout.match(/\.subroute-shell\s*\{([^}]*)\}/);
		assert.ok(ruleMatch, 'expected .subroute-shell CSS rule in src/routes/+layout.svelte');
		const ruleBody = ruleMatch[1];

		assert.match(
			ruleBody,
			/overflow-y:\s*auto\s*;/,
			'expected .subroute-shell to keep overflow-y: auto'
		);
		assert.match(
			ruleBody,
			/scroll-padding-block-start:\s*calc\(\s*var\(--header-height\)\s*\+\s*var\(--space-4\)\s*\)\s*;/,
			'expected .subroute-shell to define scroll-padding-block-start: calc(var(--header-height) + var(--space-4))'
		);
	});

	it('defines --header-height and --space-4 tokens in src/app.css', () => {
		const appCss = fs.readFileSync(path.join(SRC_ROOT, 'app.css'), 'utf8');
		assert.match(appCss, /--header-height:\s*\d+px\s*;/);
		assert.match(appCss, /--space-4:\s*1rem\s*;/);
	});
});
