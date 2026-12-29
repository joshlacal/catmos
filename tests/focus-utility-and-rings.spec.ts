import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function readSrc(relPath: string): string {
	return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

describe('Shared focus utility and tokenized CSS focus rings (WCAG 2.2 SC 2.4.3 / 2.4.7)', () => {
	it('exports useAutoFocus, focusAfterTick, and restoreFocus from src/lib/utils/focus.ts', () => {
		const focusSource = readSrc('lib/utils/focus.ts');
		assert.match(focusSource, /export function useAutoFocus\(/);
		assert.match(focusSource, /export async function focusAfterTick\(/);
		assert.match(focusSource, /export async function restoreFocus\(/);
		assert.match(focusSource, /import\s+\{\s*tick\s*\}\s+from\s+'svelte'/);
	});

	it('wires shared focus helpers into all audited state-transition components without native autofocus', () => {
		const auditedFiles = [
			'lib/components/VoiceRecorder.svelte',
			'lib/components/Composer.svelte',
			'routes/+page.svelte',
			'lib/components/NewConversationDialog.svelte',
			'lib/components/ConversationInspector.svelte',
			'lib/components/GroupInviteSettings.svelte',
			'lib/components/welcome/StepRestore.svelte',
			'lib/components/welcome/PairingPanel.svelte',
			'lib/components/welcome/RecoveryCodePanel.svelte',
			'lib/components/AuthScreen.svelte'
		];

		for (const relPath of auditedFiles) {
			const content = readSrc(relPath);
			assert.match(
				content,
				/#lib\/utils\/focus\.ts/,
				`${relPath} should import shared helpers from #lib/utils/focus.ts`
			);
			const templateOnly = content
				.replace(/<script\b[^>]*>[\s\S]*?<\/script>/g, '')
				.replace(/<style\b[^>]*>[\s\S]*?<\/style>/g, '');
			assert.doesNotMatch(
				templateOnly,
				/\bautofocus\b/,
				`${relPath} must not use native HTML autofocus attribute in templates`
			);
		}
	});

	it('scopes .catmos-dialog outline suppression to :focus:not(:focus-visible)', () => {
		const appCss = readSrc('app.css');
		assert.match(appCss, /\.catmos-dialog:focus:not\(:focus-visible\)\s*\{\s*outline:\s*none;/);
		assert.doesNotMatch(appCss, /\.catmos-dialog:focus\s*\{\s*outline:\s*none;/);
	});

	it('removes blanket outline: none on .palette-input and preserves :focus-visible + forced-colors rings', () => {
		const palette = readSrc('lib/components/CommandPalette.svelte');
		assert.match(palette, /\.palette-input:focus:not\(:focus-visible\)\s*\{\s*outline:\s*none;/);
		assert.match(
			palette,
			/\.palette-input:focus-visible\s*\{[\s\S]*?outline:\s*2px solid var\(--focus-ring\);/
		);
		assert.match(palette, /@media\s*\(forced-colors:\s*active\)[\s\S]*?\.palette-input:focus/);
	});

	it('replaces outline: none with transparent + forced-colors outlines on handle and welcome inputs', () => {
		const targets: ReadonlyArray<{ file: string; selector: string }> = [
			{ file: 'lib/components/AuthScreen.svelte', selector: '.handle-input:focus' },
			{ file: 'lib/components/welcome/welcome.css', selector: '.wl-input:focus' },
			{ file: 'routes/join/+page.svelte', selector: '.join-handle-input:focus' }
		];

		for (const { file, selector } of targets) {
			const content = readSrc(file);
			const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
			const ruleMatch = content.match(new RegExp(`${escaped}\\s*\\{([\\s\\S]*?)\\}`));
			assert.ok(ruleMatch, `${file} should define ${selector}`);
			assert.doesNotMatch(
				ruleMatch[1],
				/outline:\s*none/,
				`${file} ${selector} must not use outline: none`
			);
			assert.match(
				ruleMatch[1],
				/outline:\s*2px solid transparent/,
				`${file} ${selector} should use outline: 2px solid transparent`
			);
			assert.match(
				content,
				new RegExp(`@media\\s*\\(forced-colors:\\s*active\\)[\\s\\S]*?${escaped}`),
				`${file} should define a forced-colors outline for ${selector}`
			);
		}
	});
});
