import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const APP_CSS_PATH = path.resolve(__dirname, '../src/app.css');

interface Rgba {
	r: number;
	g: number;
	b: number;
	a: number;
}

const THEMES = ['light', 'dim', 'black'] as const;
const ACCENTS = [
	'catbird',
	'twilight',
	'lavender',
	'sunrise',
	'aurora',
	'dusk',
	'midnight'
] as const;

function parseHex(hex: string): Rgba {
	const raw = hex.trim().replace(/^#/, '');
	if (raw.length === 3) {
		return {
			r: parseInt(raw[0] + raw[0], 16),
			g: parseInt(raw[1] + raw[1], 16),
			b: parseInt(raw[2] + raw[2], 16),
			a: 1
		};
	}
	if (raw.length === 6) {
		return {
			r: parseInt(raw.slice(0, 2), 16),
			g: parseInt(raw.slice(2, 4), 16),
			b: parseInt(raw.slice(4, 6), 16),
			a: 1
		};
	}
	throw new Error(`Unsupported hex color: ${hex}`);
}

function parseColor(raw: string, vars: Record<string, string>): Rgba {
	const trimmed = raw.trim();
	if (trimmed.startsWith('var(')) {
		const inner = trimmed.slice(4, -1).split(',')[0].trim();
		const target = vars[inner];
		if (!target) throw new Error(`Unresolved CSS variable: ${inner}`);
		return parseColor(target, vars);
	}
	if (trimmed.startsWith('#')) return parseHex(trimmed);
	const rgbaMatch = trimmed.match(
		/^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)(?:\s*,\s*([\d.]+))?\s*\)$/i
	);
	if (rgbaMatch) {
		return {
			r: Number(rgbaMatch[1]),
			g: Number(rgbaMatch[2]),
			b: Number(rgbaMatch[3]),
			a: rgbaMatch[4] === undefined ? 1 : Number(rgbaMatch[4])
		};
	}
	const mixMatch = trimmed.match(
		/^color-mix\(\s*in\s+oklab\s*,\s*(.+?)\s+([\d.]+)%\s*,\s*transparent\s*\)$/i
	);
	if (mixMatch) {
		const base = parseColor(mixMatch[1], vars);
		const pct = Number(mixMatch[2]) / 100;
		return { r: base.r, g: base.g, b: base.b, a: base.a * pct };
	}
	throw new Error(`Unsupported CSS color expression: ${raw}`);
}

function compositeOver(fg: Rgba, bg: Rgba): Rgba {
	const a = fg.a;
	return {
		r: fg.r * a + bg.r * (1 - a),
		g: fg.g * a + bg.g * (1 - a),
		b: fg.b * a + bg.b * (1 - a),
		a: 1
	};
}

function relativeLuminance(c: Rgba): number {
	const lin = (channel: number) => {
		const s = channel / 255;
		return s <= 0.04045 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
	};
	return 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
}

function contrastRatio(fg: Rgba, bg: Rgba): number {
	const effectiveFg = fg.a < 1 ? compositeOver(fg, bg) : fg;
	const l1 = relativeLuminance(effectiveFg);
	const l2 = relativeLuminance(bg);
	const lighter = Math.max(l1, l2);
	const darker = Math.min(l1, l2);
	return (lighter + 0.05) / (darker + 0.05);
}

interface CssBlock {
	selectors: string[];
	decls: Record<string, string>;
}

/** Parse top-level CSS rule blocks (ignoring @-rules) from src/app.css. */
function parseTopLevelCustomPropBlocks(css: string): CssBlock[] {
	const withoutComments = css.replace(/\/\*[\s\S]*?\*\//g, '');
	const blocks: CssBlock[] = [];
	let i = 0;
	while (i < withoutComments.length) {
		while (i < withoutComments.length && /\s/.test(withoutComments[i])) i += 1;
		if (i >= withoutComments.length) break;
		const start = i;
		const openIdx = withoutComments.indexOf('{', i);
		if (openIdx === -1) break;
		const header = withoutComments.slice(start, openIdx).trim();
		let depth = 1;
		let j = openIdx + 1;
		while (j < withoutComments.length && depth > 0) {
			if (withoutComments[j] === '{') depth += 1;
			else if (withoutComments[j] === '}') depth -= 1;
			j += 1;
		}
		const body = withoutComments.slice(openIdx + 1, j - 1);
		i = j;
		if (header.startsWith('@')) continue;
		const decls: Record<string, string> = {};
		for (const line of body.split(';')) {
			const colon = line.indexOf(':');
			if (colon === -1) continue;
			const prop = line.slice(0, colon).trim();
			const val = line.slice(colon + 1).trim();
			if (prop.startsWith('--') && val) {
				decls[prop] = val;
			}
		}
		if (Object.keys(decls).length > 0) {
			blocks.push({
				selectors: header.split(',').map((s) => s.trim()),
				decls
			});
		}
	}
	return blocks;
}

function selectorMatchesThemeAccent(selector: string, theme: string, accent: string): boolean {
	if (selector.includes('data-contrast') || selector.includes('data-density')) return false;
	if (selector === ':root') return true;
	const attrs = [...selector.matchAll(/\[data-(theme|accent)=['"]([^'"]+)['"]\]/g)];
	if (attrs.length === 0) return false;
	for (const [, kind, val] of attrs) {
		if (kind === 'theme' && val !== theme) return false;
		if (kind === 'accent' && val !== accent) return false;
	}
	return true;
}

function resolveThemeAccentVars(
	blocks: CssBlock[],
	theme: string,
	accent: string
): Record<string, string> {
	const vars: Record<string, string> = {};
	for (const block of blocks) {
		if (block.selectors.some((sel) => selectorMatchesThemeAccent(sel, theme, accent))) {
			Object.assign(vars, block.decls);
		}
	}
	return vars;
}

/** Extract the balanced body of an @media block matching the given query prefix. */
function extractMediaBlock(css: string, mediaHeader: string): string {
	const idx = css.indexOf(mediaHeader);
	assert.ok(idx !== -1, `src/app.css must define ${mediaHeader}`);
	const openIdx = css.indexOf('{', idx);
	assert.ok(openIdx !== -1, `Expected opening brace for ${mediaHeader}`);
	let depth = 1;
	let j = openIdx + 1;
	while (j < css.length && depth > 0) {
		if (css[j] === '{') depth += 1;
		else if (css[j] === '}') depth -= 1;
		j += 1;
	}
	return css.slice(openIdx + 1, j - 1);
}

describe('WCAG 2.2 SC 1.4.11 non-text control-boundary and track contrast tokens', () => {
	it('verifies opaque --border-input and --track-inactive tokens meet >= 3.0:1 across all themes and accents', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseTopLevelCustomPropBlocks(css);
		const failures: string[] = [];

		const borderMinByTheme: Record<(typeof THEMES)[number], number> = {
			light: 3.41,
			dim: 3.48,
			black: 3.6
		};
		const trackMinByTheme: Record<(typeof THEMES)[number], number> = {
			light: 3.26,
			dim: 3.31,
			black: 3.34
		};
		const borderSurfaces = [
			'--bg-input',
			'--bg-surface',
			'--bg-elevated',
			'--bg-sidebar',
			'--bg-app'
		] as const;
		const trackSurfaces = ['--bg-bubble-other', '--bg-surface', '--bg-elevated'] as const;

		for (const theme of THEMES) {
			for (const accent of ACCENTS) {
				const vars = resolveThemeAccentVars(blocks, theme, accent);
				const tag = `${theme}/${accent}`;

				const borderRaw = vars['--border-input'];
				const trackRaw = vars['--track-inactive'];
				assert.match(
					borderRaw ?? '',
					/^#[0-9a-f]{6}$/i,
					`${tag} --border-input must be an opaque 6-digit hex color, got ${borderRaw}`
				);
				assert.match(
					trackRaw ?? '',
					/^#[0-9a-f]{6}$/i,
					`${tag} --track-inactive must be an opaque 6-digit hex color, got ${trackRaw}`
				);

				const borderColor = parseColor(borderRaw, vars);
				const trackColor = parseColor(trackRaw, vars);

				for (const surf of borderSurfaces) {
					const ratio = contrastRatio(borderColor, parseColor(vars[surf], vars));
					const min = borderMinByTheme[theme];
					if (ratio < 3.0 || Number(ratio.toFixed(2)) < min) {
						failures.push(`${tag} --border-input on ${surf}: ${ratio.toFixed(2)}:1 < ${min}:1`);
					}
				}

				for (const surf of trackSurfaces) {
					const ratio = contrastRatio(trackColor, parseColor(vars[surf], vars));
					const min = trackMinByTheme[theme];
					if (ratio < 3.0 || Number(ratio.toFixed(2)) < min) {
						failures.push(`${tag} --track-inactive on ${surf}: ${ratio.toFixed(2)}:1 < ${min}:1`);
					}
				}
			}
		}

		assert.deepEqual(failures, [], `Non-text contrast failures:\n${failures.join('\n')}`);
	});

	it('maps --border-input and --track-inactive for prefers-color-scheme, high contrast, and Forced Colors Mode', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');

		// No-JS light fallback
		assert.match(
			css,
			/@media\s*\(prefers-color-scheme:\s*light\)[\s\S]*?--border-input:\s*#82828b;[\s\S]*?--track-inactive:\s*#82828b;/i
		);

		// Explicit high-contrast toggle
		assert.match(
			css,
			/\[data-contrast='more'\]\[data-theme='light'\][\s\S]*?--border-input:\s*#000000;[\s\S]*?--track-inactive:\s*#000000;/i
		);
		assert.match(
			css,
			/\[data-contrast='more'\]\[data-theme='black'\][\s\S]*?--border-input:\s*#ffffff;[\s\S]*?--track-inactive:\s*#ffffff;/i
		);

		// OS high-contrast media query
		const prefersContrastSection = extractMediaBlock(css, '@media (prefers-contrast: more)');
		assert.match(
			prefersContrastSection,
			/\[data-theme='light'\][\s\S]*?--track-inactive:\s*#000000;/i
		);
		assert.match(
			prefersContrastSection,
			/\[data-theme='black'\][\s\S]*?--track-inactive:\s*#ffffff;/i
		);

		// Forced Colors Mode
		const forcedColorsSection = extractMediaBlock(css, '@media (forced-colors: active)');
		assert.match(forcedColorsSection, /--border-input:\s*ButtonBorder;/);
		assert.match(forcedColorsSection, /--track-inactive:\s*CanvasText;/);

		// Toggle switch uses --border-input
		assert.match(css, /\.catmos-switch\s*\{[\s\S]*?border:\s*1\.5px solid var\(--border-input\);/);
	});

	it('wires control-boundary and track tokens plus Forced Colors rules in migrated components', () => {
		const readSrc = (rel: string) =>
			fs.readFileSync(path.resolve(__dirname, '../src', rel), 'utf8');

		const inputFiles: Array<[string, RegExp]> = [
			[
				'lib/components/AuthScreen.svelte',
				/\.handle-input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/welcome/welcome.css',
				/\.wl-input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'routes/join/+page.svelte',
				/\.join-handle-input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/settings/BackupSettingsTab.svelte',
				/\.input-row input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/settings/BackupProtectionSection.svelte',
				/\.input-row input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/settings/DeviceLinkingPanel.svelte',
				/\.input-row input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/Composer.svelte',
				/\.composer-dock\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/Composer.svelte',
				/\.pending-alt-input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/Sidebar.svelte',
				/\.filter-input-wrap\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/NewConversationDialog.svelte',
				/\.field-input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/UserSearch.svelte',
				/\.search-input-wrap\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/QrApprovalSheet.svelte',
				/\.approval-field input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/QrScannerPanel.svelte',
				/\.scanner-form input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/GroupInviteSettings.svelte',
				/\.option-select,\s*\.option-input\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			],
			[
				'lib/components/ConversationInspector.svelte',
				/\.field-input,\s*\.field-textarea\s*\{[\s\S]*?border:\s*1px solid var\(--border-input\);/
			]
		];

		for (const [rel, pattern] of inputFiles) {
			assert.match(
				readSrc(rel),
				pattern,
				`${rel} must use var(--border-input) for resting control boundary`
			);
		}

		const welcomeShell = readSrc('lib/components/welcome/WelcomeShell.svelte');
		assert.match(welcomeShell, /\.wl-dot\s*\{[\s\S]*?background:\s*var\(--track-inactive\);/);
		assert.match(
			welcomeShell,
			/@media\s*\(forced-colors:\s*active\)[\s\S]*?\.wl-dot\s*\{[\s\S]*?border:\s*1px solid (?:ButtonBorder|CanvasText);/
		);

		const voicePlayer = readSrc('lib/components/VoicePlayer.svelte');
		assert.match(voicePlayer, /\.bar\s*\{[\s\S]*?background:\s*var\(--track-inactive\);/);
		assert.match(
			voicePlayer,
			/@media\s*\(forced-colors:\s*active\)[\s\S]*?\.bar\s*\{[\s\S]*?border:\s*1px solid (?:CanvasText|ButtonBorder);/
		);
	});
});
