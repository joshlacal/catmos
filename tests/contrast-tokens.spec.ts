import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const APP_CSS_PATH = path.resolve(__dirname, '../src/app.css');
const BOOT_CSS_PATH = path.resolve(__dirname, '../static/boot.css');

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

function extractGradientStops(raw: string, vars: Record<string, string>): Rgba[] {
	const resolved = raw.trim().startsWith('var(')
		? (vars[raw.trim().slice(4, -1).split(',')[0].trim()] ?? raw)
		: raw;
	const hexes = resolved.match(/#[0-9a-fA-F]{6}\b/g);
	if (!hexes || hexes.length === 0) {
		throw new Error(`No hex stops found in gradient: ${resolved}`);
	}
	return hexes.map(parseHex);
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

/** Parse top-level CSS rule blocks (ignoring @media blocks) from src/app.css. */
function parseTopLevelBlocks(css: string): CssBlock[] {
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

function selectorMatches(selector: string, theme: string, accent: string): boolean {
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

function resolveVarsFor(blocks: CssBlock[], theme: string, accent: string): Record<string, string> {
	const vars: Record<string, string> = {};
	for (const block of blocks) {
		if (block.selectors.some((sel) => selectorMatches(sel, theme, accent))) {
			Object.assign(vars, block.decls);
		}
	}
	return vars;
}

describe('WCAG 2.2 SC 1.4.3 text, link, warning, badge, and overlay contrast tokens', () => {
	it('verifies >= 4.5:1 contrast across all 21 theme x accent combinations in src/app.css', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseTopLevelBlocks(css);
		const failures: string[] = [];

		const checkPair = (label: string, fg: Rgba, bg: Rgba, min = 4.5) => {
			const ratio = contrastRatio(fg, bg);
			if (ratio < min) {
				failures.push(`${label}: ${ratio.toFixed(2)}:1 < ${min}:1`);
			}
		};

		for (const theme of THEMES) {
			for (const accent of ACCENTS) {
				const vars = resolveVarsFor(blocks, theme, accent);
				const tag = `${theme}/${accent}`;

				const surfaces = [
					'--bg-app',
					'--bg-sidebar',
					'--bg-surface',
					'--bg-elevated',
					'--bg-bubble-other'
				];
				const textTokens = [
					'--text-primary',
					'--text-secondary',
					'--text-muted',
					'--text-tertiary',
					'--text-link'
				];
				for (const surf of surfaces) {
					const bg = parseColor(vars[surf], vars);
					for (const tok of textTokens) {
						checkPair(`${tag} ${tok} on ${surf}`, parseColor(vars[tok], vars), bg);
					}
				}

				// Accent fill buttons & badges (--accent-fill + --text-on-accent)
				checkPair(
					`${tag} --text-on-accent on --accent-fill`,
					parseColor(vars['--text-on-accent'], vars),
					parseColor(vars['--accent-fill'], vars)
				);
				checkPair(
					`${tag} --text-on-accent on --accent-fill-hover`,
					parseColor(vars['--text-on-accent'], vars),
					parseColor(vars['--accent-fill-hover'], vars)
				);

				// Warning / quarantine reset buttons
				checkPair(
					`${tag} --warning-btn-fg on --warning-btn-bg`,
					parseColor(vars['--warning-btn-fg'], vars),
					parseColor(vars['--warning-btn-bg'], vars)
				);
				checkPair(
					`${tag} --warning-btn-fg on --warning-btn-hover`,
					parseColor(vars['--warning-btn-fg'], vars),
					parseColor(vars['--warning-btn-hover'], vars)
				);

				// Own-bubble text & embed overlays across both gradient stops
				const ownStops = extractGradientStops(vars['--bubble-own-bg'], vars);
				const ownFg = parseColor(vars['--text-on-bubble-own'], vars);
				const ownMuted = parseColor(vars['--text-on-bubble-own-muted'], vars);
				const embedBg = parseColor(vars['--own-embed-bg'], vars);
				const embedHover = parseColor(vars['--own-embed-bg-hover'], vars);
				for (const [idx, stop] of ownStops.entries()) {
					checkPair(`${tag} --text-on-bubble-own on stop[${idx}]`, ownFg, stop);
					checkPair(`${tag} --text-on-bubble-own-muted on stop[${idx}]`, ownMuted, stop);
					const cardBg = compositeOver(embedBg, stop);
					const cardHoverBg = compositeOver(embedHover, stop);
					checkPair(`${tag} own-embed fg on stop[${idx}]`, ownFg, cardBg);
					checkPair(`${tag} own-embed muted on stop[${idx}]`, ownMuted, cardBg);
					checkPair(`${tag} own-embed:hover fg on stop[${idx}]`, ownFg, cardHoverBg);
					checkPair(`${tag} own-embed:hover muted on stop[${idx}]`, ownMuted, cardHoverBg);
				}

				// Tinted badge surfaces over --bg-app and --bg-surface
				const successTint = parseColor(vars['--badge-success-bg'], vars);
				const accentTint = parseColor(vars['--badge-accent-bg'], vars);
				const successFg = parseColor(vars['--success-text'], vars);
				const linkFg = parseColor(vars['--text-link'], vars);
				for (const baseSurf of ['--bg-app', '--bg-surface']) {
					const baseBg = parseColor(vars[baseSurf], vars);
					checkPair(
						`${tag} --success-text on --badge-success-bg/${baseSurf}`,
						successFg,
						compositeOver(successTint, baseBg)
					);
					checkPair(
						`${tag} --text-link on --badge-accent-bg/${baseSurf}`,
						linkFg,
						compositeOver(accentTint, baseBg)
					);
				}
			}
		}

		assert.deepEqual(failures, [], `Contrast failures:\n${failures.join('\n')}`);
	});

	it('uses theme-aware AA colors and Forced Colors fallback in static/boot.css', () => {
		const bootCss = fs.readFileSync(BOOT_CSS_PATH, 'utf8');
		assert.doesNotMatch(bootCss, /\bGrayText\b/i, 'boot.css must not use low-contrast GrayText');
		assert.match(bootCss, /\[data-theme='light'\]\s+\.boot-splash[\s\S]*?#595c66/i);
		assert.match(bootCss, /@media\s*\(prefers-color-scheme:\s*light\)[\s\S]*?#595c66/i);
		assert.match(bootCss, /@media\s*\(forced-colors:\s*active\)[\s\S]*?CanvasText/i);

		assert.ok(contrastRatio(parseHex('#595c66'), parseHex('#ffffff')) >= 4.5);
		assert.ok(contrastRatio(parseHex('#a8a8b0'), parseHex('#111318')) >= 4.5);
		assert.ok(contrastRatio(parseHex('#a8a8b0'), parseHex('#000000')) >= 4.5);
	});
});

describe('WCAG 2.2 SC 1.4.11 non-text control-boundary and track contrast tokens', () => {
	it('verifies opaque --border-input and --track-inactive tokens meet >= 3.0:1 across all themes and accents', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseTopLevelBlocks(css);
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
				const vars = resolveVarsFor(blocks, theme, accent);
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
		const prefersContrastIdx = css.indexOf('@media (prefers-contrast: more)');
		assert.ok(prefersContrastIdx !== -1, 'src/app.css must define @media (prefers-contrast: more)');
		const prefersContrastSection = css.slice(prefersContrastIdx, prefersContrastIdx + 1600);
		assert.match(
			prefersContrastSection,
			/\[data-theme='light'\][\s\S]*?--track-inactive:\s*#000000;/i
		);
		assert.match(
			prefersContrastSection,
			/\[data-theme='black'\][\s\S]*?--track-inactive:\s*#ffffff;/i
		);

		// Forced Colors Mode
		const forcedColorsIdx = css.indexOf('@media (forced-colors: active)');
		assert.ok(forcedColorsIdx !== -1, 'src/app.css must define @media (forced-colors: active)');
		const forcedColorsSection = css.slice(forcedColorsIdx, forcedColorsIdx + 2200);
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
