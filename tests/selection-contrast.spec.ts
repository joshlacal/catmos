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
const ALL_THEMES = ['light', 'dim', 'dark', 'black'] as const;
const ACCENTS = [
	'catbird',
	'twilight',
	'lavender',
	'sunrise',
	'aurora',
	'dusk',
	'midnight'
] as const;
const SURFACES = ['--bg-elevated', '--bg-sidebar', '--bg-surface'] as const;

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

function resolveVarString(raw: string, vars: Record<string, string>, depth = 0): string {
	const trimmed = raw.trim();
	if (depth > 8 || !trimmed.startsWith('var(')) return trimmed;
	const inner = trimmed.slice(4, -1).split(',')[0].trim();
	const target = vars[inner];
	if (!target) throw new Error(`Unresolved CSS variable: ${inner}`);
	return resolveVarString(target, vars, depth + 1);
}

function parseColor(raw: string, vars: Record<string, string>): Rgba {
	const trimmed = resolveVarString(raw, vars);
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
	media: string | null;
	order: number;
}

interface ResolveContext {
	theme?: string;
	accent?: string;
	contrast?: 'more';
	prefersContrastMore?: boolean;
}

function parseCssBlocks(css: string, media: string | null = null, orderRef = { n: 0 }): CssBlock[] {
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
		if (header.startsWith('@media')) {
			const cond = header.replace(/^@media\s*/, '').trim();
			blocks.push(...parseCssBlocks(body, cond, orderRef));
			continue;
		}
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
				decls,
				media,
				order: orderRef.n++
			});
		}
	}
	return blocks;
}

function mediaMatches(media: string | null, ctx: ResolveContext): boolean {
	if (media === null) return true;
	const normalized = media.replace(/\s+/g, ' ').trim();
	if (normalized === '(prefers-contrast: more)') {
		return Boolean(ctx.prefersContrastMore);
	}
	return false;
}

function selectorSpecificity(selector: string): number {
	const rootCount = selector.includes(':root') ? 1 : 0;
	const attrCount = [...selector.matchAll(/\[[^\]]+\]/g)].length;
	return rootCount + attrCount;
}

function selectorMatches(selector: string, ctx: ResolveContext): boolean {
	if (selector.includes('data-density') || selector.includes(':not(')) return false;
	if (selector === ':root') return true;
	const stripped = selector.replace(/^:root/, '');
	const attrs = [...stripped.matchAll(/\[data-(theme|accent|contrast)=['"]([^'"]+)['"]\]/g)];
	if (attrs.length === 0) return false;
	const remainder = stripped.replace(/\[data-(theme|accent|contrast)=['"]([^'"]+)['"]\]/g, '');
	if (remainder.trim().length > 0) return false;
	for (const [, kind, val] of attrs) {
		if (kind === 'theme' && val !== ctx.theme) return false;
		if (kind === 'accent' && val !== ctx.accent) return false;
		if (kind === 'contrast' && val !== ctx.contrast) return false;
	}
	return true;
}

function resolveVarsFor(blocks: CssBlock[], ctx: ResolveContext): Record<string, string> {
	const matched: { specificity: number; order: number; decls: Record<string, string> }[] = [];
	for (const block of blocks) {
		if (!mediaMatches(block.media, ctx)) continue;
		let bestSpec = -1;
		for (const sel of block.selectors) {
			if (selectorMatches(sel, ctx)) {
				bestSpec = Math.max(bestSpec, selectorSpecificity(sel));
			}
		}
		if (bestSpec >= 0) {
			matched.push({ specificity: bestSpec, order: block.order, decls: block.decls });
		}
	}
	matched.sort((a, b) => a.specificity - b.specificity || a.order - b.order);
	const vars: Record<string, string> = {};
	for (const entry of matched) {
		Object.assign(vars, entry.decls);
	}
	return vars;
}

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

describe('WCAG 2.2 SC 1.4.11 & SC 1.4.3 selection indicators, paired text, and segmented pill contrast', () => {
	it('verifies --border-selected, --segmented-active-*, and paired selected text across all 63 theme x accent x surface combinations', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseCssBlocks(css);
		const failures: string[] = [];

		let minBorder = Infinity;
		let minPillTrack = Infinity;
		let minPillLabel = Infinity;
		let minMutedOnSelected = Infinity;
		let minLinkOnSelected = Infinity;

		for (const theme of THEMES) {
			for (const accent of ACCENTS) {
				const vars = resolveVarsFor(blocks, { theme, accent });
				const tag = `${theme}/${accent}`;

				const borderSelected = parseColor(vars['--border-selected'], vars);
				const segBg = parseColor(vars['--segmented-active-bg'], vars);
				const segFg = parseColor(vars['--segmented-active-fg'], vars);
				const textOnSelected = parseColor(vars['--text-on-selected'], vars);
				const mutedOnSelected = parseColor(vars['--text-on-selected-muted'], vars);
				const linkOnSelected = parseColor(vars['--text-link-on-selected'], vars);
				const bgSelectedTint = parseColor(vars['--bg-selected'], vars);

				// SC 1.4.11: checked segmented pill vs --bg-surface track (>= 3:1, verified >= 4.65:1)
				const trackBg = parseColor(vars['--bg-surface'], vars);
				const pillTrackRatio = contrastRatio(segBg, trackBg);
				minPillTrack = Math.min(minPillTrack, pillTrackRatio);
				if (pillTrackRatio < 3.0) {
					failures.push(
						`${tag} --segmented-active-bg on --bg-surface: ${pillTrackRatio.toFixed(2)}:1 < 3.0:1`
					);
				}

				// SC 1.4.3: checked segmented pill label vs pill background (>= 4.5:1, verified >= 5.19:1)
				const pillLabelRatio = contrastRatio(segFg, segBg);
				minPillLabel = Math.min(minPillLabel, pillLabelRatio);
				if (pillLabelRatio < 4.5) {
					failures.push(
						`${tag} --segmented-active-fg on --segmented-active-bg: ${pillLabelRatio.toFixed(2)}:1 < 4.5:1`
					);
				}

				for (const surf of SURFACES) {
					const surfaceBg = parseColor(vars[surf], vars);

					// SC 1.4.11: --border-selected against surface (>= 3:1, verified >= 4.65:1)
					const borderRatio = contrastRatio(borderSelected, surfaceBg);
					minBorder = Math.min(minBorder, borderRatio);
					if (borderRatio < 3.0) {
						failures.push(
							`${tag} --border-selected on ${surf}: ${borderRatio.toFixed(2)}:1 < 3.0:1`
						);
					}

					// Composited --bg-selected over surface
					const compositedBg = compositeOver(bgSelectedTint, surfaceBg);

					// SC 1.4.3: primary, muted, and link text over composited --bg-selected (>= 4.5:1)
					const primaryRatio = contrastRatio(textOnSelected, compositedBg);
					if (primaryRatio < 4.5) {
						failures.push(
							`${tag} --text-on-selected on --bg-selected/${surf}: ${primaryRatio.toFixed(2)}:1 < 4.5:1`
						);
					}

					const mutedRatio = contrastRatio(mutedOnSelected, compositedBg);
					minMutedOnSelected = Math.min(minMutedOnSelected, mutedRatio);
					if (mutedRatio < 4.5) {
						failures.push(
							`${tag} --text-on-selected-muted on --bg-selected/${surf}: ${mutedRatio.toFixed(2)}:1 < 4.5:1`
						);
					}

					const linkRatio = contrastRatio(linkOnSelected, compositedBg);
					minLinkOnSelected = Math.min(minLinkOnSelected, linkRatio);
					if (linkRatio < 4.5) {
						failures.push(
							`${tag} --text-link-on-selected on --bg-selected/${surf}: ${linkRatio.toFixed(2)}:1 < 4.5:1`
						);
					}
				}
			}
		}

		assert.deepEqual(failures, [], `Selection contrast failures:\n${failures.join('\n')}`);
		assert.ok(
			Number(minBorder.toFixed(2)) >= 4.65,
			`Expected min --border-selected contrast >= 4.65:1, got ${minBorder.toFixed(2)}:1`
		);
		assert.ok(
			Number(minPillTrack.toFixed(2)) >= 4.65,
			`Expected min segmented pill-to-track contrast >= 4.65:1, got ${minPillTrack.toFixed(2)}:1`
		);
		assert.ok(
			Number(minPillLabel.toFixed(2)) >= 5.19,
			`Expected min segmented label contrast >= 5.19:1, got ${minPillLabel.toFixed(2)}:1`
		);
		assert.ok(
			Number(minMutedOnSelected.toFixed(2)) >= 6.11,
			`Expected min --text-on-selected-muted contrast >= 6.11:1, got ${minMutedOnSelected.toFixed(2)}:1`
		);
		assert.ok(
			Number(minLinkOnSelected.toFixed(2)) >= 4.69,
			`Expected min --text-link-on-selected contrast >= 4.69:1, got ${minLinkOnSelected.toFixed(2)}:1`
		);
	});

	it('preserves >= 3:1 indicator and >= 4.5:1 text contrast under [data-contrast="more"] and @media (prefers-contrast: more)', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseCssBlocks(css);
		const failures: string[] = [];

		const modes: { name: string; ctx: Partial<ResolveContext> }[] = [
			{ name: 'data-contrast=more', ctx: { contrast: 'more' } },
			{ name: 'prefers-contrast:more', ctx: { prefersContrastMore: true } }
		];

		for (const mode of modes) {
			for (const theme of ALL_THEMES) {
				for (const accent of ACCENTS) {
					const vars = resolveVarsFor(blocks, { theme, accent, ...mode.ctx });
					const tag = `${mode.name}/${theme}/${accent}`;

					const borderSelected = parseColor(vars['--border-selected'], vars);
					const segBg = parseColor(vars['--segmented-active-bg'], vars);
					const segFg = parseColor(vars['--segmented-active-fg'], vars);
					const textOnSelected = parseColor(vars['--text-on-selected'], vars);
					const mutedOnSelected = parseColor(vars['--text-on-selected-muted'], vars);
					const linkOnSelected = parseColor(vars['--text-link-on-selected'], vars);
					const bgSelectedTint = parseColor(vars['--bg-selected'], vars);

					const trackBg = parseColor(vars['--bg-surface'], vars);
					if (contrastRatio(segBg, trackBg) < 3.0) {
						failures.push(`${tag} segmented pill-to-track < 3.0:1`);
					}
					if (contrastRatio(segFg, segBg) < 4.5) {
						failures.push(`${tag} segmented label < 4.5:1`);
					}

					for (const surf of SURFACES) {
						const surfaceBg = parseColor(vars[surf], vars);
						if (contrastRatio(borderSelected, surfaceBg) < 3.0) {
							failures.push(`${tag} --border-selected on ${surf} < 3.0:1`);
						}
						const compositedBg = compositeOver(bgSelectedTint, surfaceBg);
						if (contrastRatio(textOnSelected, compositedBg) < 4.5) {
							failures.push(`${tag} --text-on-selected on ${surf} < 4.5:1`);
						}
						if (contrastRatio(mutedOnSelected, compositedBg) < 4.5) {
							failures.push(`${tag} --text-on-selected-muted on ${surf} < 4.5:1`);
						}
						if (contrastRatio(linkOnSelected, compositedBg) < 4.5) {
							failures.push(`${tag} --text-link-on-selected on ${surf} < 4.5:1`);
						}
					}
				}
			}
		}

		assert.deepEqual(failures, [], `High-contrast selection failures:\n${failures.join('\n')}`);
	});

	it('maps selection and segmented tokens in @media (forced-colors: active) and styles .catmos-segmented checked pills', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');

		// .catmos-segmented checked pill uses new tokens
		assert.match(
			css,
			/\.catmos-segmented\s+label:has\(input\[type='radio'\]:checked\)\s*\{[\s\S]*?background:\s*var\(--segmented-active-bg\);[\s\S]*?color:\s*var\(--segmented-active-fg\);/
		);

		// Forced Colors Mode mappings and checked segmented border
		const forcedColors = extractMediaBlock(css, '@media (forced-colors: active)');
		assert.match(forcedColors, /--text-on-selected:\s*HighlightText;/);
		assert.match(forcedColors, /--text-on-selected-muted:\s*HighlightText;/);
		assert.match(forcedColors, /--text-link-on-selected:\s*HighlightText;/);
		assert.match(forcedColors, /--segmented-active-fg:\s*HighlightText;/);
		assert.match(forcedColors, /--border-selected:\s*Highlight;/);
		assert.match(forcedColors, /--segmented-active-bg:\s*Highlight;/);
		assert.match(
			forcedColors,
			/\.catmos-segmented\s+label:has\(input\[type='radio'\]:checked\)\s*\{[\s\S]*?border:\s*2px solid Highlight;/
		);
	});

	it('wires structural selection indicators, paired text tokens, and forced-colors rules into all target components', () => {
		const readSrc = (rel: string) =>
			fs.readFileSync(path.resolve(__dirname, '../src', rel), 'utf8');

		const rowAndTabComponents = [
			'lib/components/CommandPalette.svelte',
			'lib/components/Composer.svelte',
			'lib/components/ConversationRow.svelte',
			'lib/components/UserSearch.svelte',
			'lib/components/SettingsDialog.svelte'
		];

		for (const rel of rowAndTabComponents) {
			const src = readSrc(rel);
			assert.match(
				src,
				/border-color:\s*var\(--border-selected\);/,
				`${rel} must apply var(--border-selected) border to selected container`
			);
			assert.match(
				src,
				/border-inline-start:\s*3px solid var\(--border-selected\);/,
				`${rel} must apply 3px logical leading indicator bar`
			);
			assert.match(
				src,
				/@media\s*\(forced-colors:\s*active\)[\s\S]*?color:\s*HighlightText;/,
				`${rel} must apply HighlightText to selected container descendants under forced-colors`
			);
		}

		// Paired muted text on selected rows
		assert.match(
			readSrc('lib/components/CommandPalette.svelte'),
			/\.palette-item\.is-active\s+\.item-time[\s\S]*?color:\s*var\(--text-on-selected-muted\);/
		);
		assert.match(
			readSrc('lib/components/Composer.svelte'),
			/\.mention-option\.is-active\s+\.mention-handle\s*\{[\s\S]*?color:\s*var\(--text-on-selected-muted\);/
		);
		const convoRow = readSrc('lib/components/ConversationRow.svelte');
		assert.match(
			convoRow,
			/\.convo-row\.selected\s+\.convo-time\s*\{[\s\S]*?color:\s*var\(--text-on-selected-muted\);/
		);
		assert.match(
			convoRow,
			/\.convo-row\.selected\s+\.convo-preview,\s*\.convo-row\.selected\s+\.convo-preview\.preview-empty\s*\{[\s\S]*?color:\s*var\(--text-on-selected-muted\);/
		);

		// Paired link text on selected pills
		const deviceList = readSrc('lib/components/settings/DeviceListSection.svelte');
		assert.match(
			deviceList,
			/\.device-pill\.current\s*\{[\s\S]*?color:\s*var\(--text-link-on-selected\);/
		);
		assert.match(deviceList, /@media\s*\(forced-colors:\s*active\)[\s\S]*?color:\s*HighlightText;/);

		const reactions = readSrc('lib/components/Reactions.svelte');
		assert.match(
			reactions,
			/\.reaction-pill\[aria-pressed='true'\]\s*\{[\s\S]*?color:\s*var\(--text-link-on-selected\);/
		);
		assert.match(
			reactions,
			/\.reaction-pill\[aria-pressed='true'\]\s+\.reaction-count\s*\{[\s\S]*?color:\s*var\(--text-link-on-selected\);/
		);
		assert.match(reactions, /@media\s*\(forced-colors:\s*active\)[\s\S]*?color:\s*HighlightText;/);
	});
});
