import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import vm from 'node:vm';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const APP_CSS_PATH = path.resolve(__dirname, '../src/app.css');
const BOOT_CSS_PATH = path.resolve(__dirname, '../static/boot.css');
const THEME_INIT_PATH = path.resolve(__dirname, '../static/theme-init.js');
const BLUESKY_EMBED_PATH = path.resolve(__dirname, '../src/lib/components/BlueskyEmbed.svelte');
const VOICE_PLAYER_PATH = path.resolve(__dirname, '../src/lib/components/VoicePlayer.svelte');
const SETTINGS_DIALOG_PATH = path.resolve(__dirname, '../src/lib/components/SettingsDialog.svelte');
const DEVICE_SECURITY_BANNER_PATH = path.resolve(
	__dirname,
	'../src/lib/components/DeviceSecurityBanner.svelte'
);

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

function extractGradientStops(raw: string, vars: Record<string, string>): Rgba[] {
	const resolved = resolveVarString(raw, vars);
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
	media: string | null;
	order: number;
}

interface ResolveContext {
	theme?: string;
	accent?: string;
	contrast?: 'more';
	prefersContrastMore?: boolean;
}

/** Parse top-level and @media CSS rule blocks containing custom properties from src/app.css. */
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
	// Ensure selector consists solely of optional :root plus supported data-* attribute selectors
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

function extractCssRuleBody(cssSource: string, selector: string): string {
	const css = cssSource.replace(/\/\*[\s\S]*?\*\//g, '');
	const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
	const ruleMatch = css.match(new RegExp(`(?:^|[}\\s])${escaped}\\s*\\{([^}]*)\\}`));
	assert.ok(ruleMatch, `Expected CSS rule for selector "${selector}"`);
	return ruleMatch[1];
}

function extractStyleRuleBody(svelteSource: string, selector: string): string {
	const styleMatch = svelteSource.match(/<style[^>]*>([\s\S]*?)<\/style>/);
	assert.ok(styleMatch, 'Expected <style> block in Svelte component');
	return extractCssRuleBody(styleMatch[1], selector);
}

describe('WCAG 2.2 SC 1.4.3 text, link, warning, badge, and overlay contrast tokens', () => {
	it('verifies >= 4.5:1 contrast across all 21 theme x accent combinations in src/app.css', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseCssBlocks(css);
		const failures: string[] = [];

		const checkPair = (label: string, fg: Rgba, bg: Rgba, min = 4.5) => {
			const ratio = contrastRatio(fg, bg);
			if (ratio < min) {
				failures.push(`${label}: ${ratio.toFixed(2)}:1 < ${min}:1`);
			}
		};

		for (const theme of THEMES) {
			for (const accent of ACCENTS) {
				const vars = resolveVarsFor(blocks, { theme, accent });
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

				// Danger, warning, and danger-hover semantic surfaces over --bg-surface and --bg-elevated
				const dangerFg = parseColor(vars['--danger-text'], vars);
				const dangerBg = parseColor(vars['--danger-bg'], vars);
				const dangerHoverFg = parseColor(vars['--danger-text-hover'], vars);
				const dangerHoverBg = parseColor(vars['--danger-bg-hover'], vars);
				const warningFg = parseColor(vars['--warning-text'], vars);
				const warningBg = parseColor(vars['--warning-bg'], vars);

				checkPair(
					`${tag} --danger-text on --bg-elevated`,
					dangerFg,
					parseColor(vars['--bg-elevated'], vars)
				);
				for (const baseSurf of ['--bg-surface', '--bg-elevated']) {
					const baseBg = parseColor(vars[baseSurf], vars);
					checkPair(
						`${tag} --danger-text on --danger-bg/${baseSurf}`,
						dangerFg,
						compositeOver(dangerBg, baseBg)
					);
					checkPair(
						`${tag} --warning-text on --warning-bg/${baseSurf}`,
						warningFg,
						compositeOver(warningBg, baseBg)
					);
					checkPair(
						`${tag} --danger-text-hover on --danger-bg-hover/${baseSurf}`,
						dangerHoverFg,
						compositeOver(dangerHoverBg, baseBg)
					);
				}
			}
		}

		assert.deepEqual(failures, [], `Contrast failures:\n${failures.join('\n')}`);
	});

	it('verifies >= 4.5:1 button rest/hover and own-bubble contrast under [data-contrast="more"] and @media (prefers-contrast: more)', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseCssBlocks(css);
		const failures: string[] = [];

		const checkPair = (label: string, fg: Rgba, bg: Rgba, min = 4.5) => {
			const ratio = contrastRatio(fg, bg);
			if (ratio < min) {
				failures.push(`${label}: ${ratio.toFixed(2)}:1 < ${min}:1`);
			}
		};

		const modes: { name: string; ctx: Partial<ResolveContext> }[] = [
			{ name: 'data-contrast=more', ctx: { contrast: 'more' } },
			{ name: 'prefers-contrast:more', ctx: { prefersContrastMore: true } }
		];

		for (const mode of modes) {
			for (const theme of ALL_THEMES) {
				for (const accent of ACCENTS) {
					const vars = resolveVarsFor(blocks, { theme, accent, ...mode.ctx });
					const tag = `${mode.name}/${theme}/${accent}`;

					const onAccent = parseColor(vars['--text-on-accent'], vars);
					const fill = parseColor(vars['--accent-fill'], vars);
					const fillHover = parseColor(vars['--accent-fill-hover'], vars);
					const accentHover = parseColor(vars['--accent-hover'], vars);

					checkPair(`${tag} --text-on-accent on --accent-fill`, onAccent, fill);
					checkPair(`${tag} --text-on-accent on --accent-fill-hover`, onAccent, fillHover);
					checkPair(`${tag} --text-on-accent on --accent-hover`, onAccent, accentHover);

					// Verify hover deepens fill rather than leaving it identical
					if (fill.r === fillHover.r && fill.g === fillHover.g && fill.b === fillHover.b) {
						failures.push(`${tag} --accent-fill-hover equals --accent-fill`);
					}

					// Soft danger hover contrast under high contrast
					const dangerHoverFg = parseColor(vars['--danger-text-hover'], vars);
					const dangerHoverBg = parseColor(vars['--danger-bg-hover'], vars);
					for (const baseSurf of ['--bg-surface', '--bg-elevated']) {
						const baseBg = parseColor(vars[baseSurf], vars);
						checkPair(
							`${tag} --danger-text-hover on --danger-bg-hover/${baseSurf}`,
							dangerHoverFg,
							compositeOver(dangerHoverBg, baseBg)
						);
					}

					// Own-bubble and own-embed overlays under high contrast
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
						checkPair(`${tag} own-embed:hover fg on stop[${idx}]`, ownFg, cardHoverBg);
						checkPair(`${tag} own-embed icon on stop[${idx}]`, ownFg, cardBg, 3.0);
						checkPair(`${tag} own-embed:hover icon on stop[${idx}]`, ownFg, cardHoverBg, 3.0);
					}
				}
			}
		}

		assert.deepEqual(failures, [], `High-contrast failures:\n${failures.join('\n')}`);
	});

	it('verifies unattributed :root defaults meet >= 4.5:1 contrast at rest and on hover', () => {
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseCssBlocks(css);
		const vars = resolveVarsFor(blocks, {});

		const onAccent = parseColor(vars['--text-on-accent'], vars);
		const fill = parseColor(vars['--accent-fill'], vars);
		const fillHover = parseColor(vars['--accent-fill-hover'], vars);
		const accentHover = parseColor(vars['--accent-hover'], vars);

		assert.ok(
			contrastRatio(onAccent, fill) >= 4.5,
			`:root --accent-fill contrast ${contrastRatio(onAccent, fill).toFixed(2)}:1 < 4.5:1`
		);
		assert.ok(
			contrastRatio(onAccent, fillHover) >= 4.5,
			`:root --accent-fill-hover contrast ${contrastRatio(onAccent, fillHover).toFixed(2)}:1 < 4.5:1`
		);
		assert.ok(
			contrastRatio(onAccent, accentHover) >= 4.5,
			`:root --accent-hover contrast ${contrastRatio(onAccent, accentHover).toFixed(2)}:1 < 4.5:1`
		);

		const ownStops = extractGradientStops(vars['--bubble-own-bg'], vars);
		const ownFg = parseColor(vars['--text-on-bubble-own'], vars);
		const ownMuted = parseColor(vars['--text-on-bubble-own-muted'], vars);
		const embedBg = parseColor(vars['--own-embed-bg'], vars);
		const embedHover = parseColor(vars['--own-embed-bg-hover'], vars);
		for (const stop of ownStops) {
			assert.ok(contrastRatio(ownFg, stop) >= 4.5);
			assert.ok(contrastRatio(ownMuted, stop) >= 4.5);
			assert.ok(contrastRatio(ownFg, compositeOver(embedBg, stop)) >= 4.5);
			assert.ok(contrastRatio(ownFg, compositeOver(embedHover, stop)) >= 4.5);
		}

		const dangerHoverFg = parseColor(vars['--danger-text-hover'], vars);
		const dangerHoverBg = parseColor(vars['--danger-bg-hover'], vars);
		for (const baseSurf of ['--bg-surface', '--bg-elevated']) {
			const baseBg = parseColor(vars[baseSurf], vars);
			assert.ok(
				contrastRatio(dangerHoverFg, compositeOver(dangerHoverBg, baseBg)) >= 4.5,
				`:root --danger-text-hover on --danger-bg-hover/${baseSurf} < 4.5:1`
			);
		}
	});

	it('sets both data-theme="dim" and data-accent="catbird" when static/theme-init.js hits its catch fallback', () => {
		const scriptSource = fs.readFileSync(THEME_INIT_PATH, 'utf8');
		const attrs: Record<string, string> = {};
		const sandbox = {
			localStorage: {
				getItem() {
					throw new Error('SecurityError: storage unavailable');
				}
			},
			window: {},
			document: {
				documentElement: {
					setAttribute(name: string, value: string) {
						attrs[name] = value;
					}
				},
				querySelector() {
					return null;
				}
			}
		};
		vm.runInNewContext(scriptSource, sandbox);
		assert.equal(attrs['data-theme'], 'dim');
		assert.equal(attrs['data-accent'], 'catbird');
	});

	it('uses --own-embed-bg and --own-embed-bg-hover in BlueskyEmbed.svelte and VoicePlayer.svelte with AA text and icon contrast', () => {
		const bskySource = fs.readFileSync(BLUESKY_EMBED_PATH, 'utf8');
		const voiceSource = fs.readFileSync(VOICE_PLAYER_PATH, 'utf8');

		const bskyOwn = extractStyleRuleBody(bskySource, '.bsky-embed.own');
		const bskyOwnHover = extractStyleRuleBody(bskySource, '.bsky-embed.own:hover');
		const bskyLinkOwn = extractStyleRuleBody(bskySource, '.bsky-embed-link.own');
		const bskyLinkOwnHover = extractStyleRuleBody(bskySource, '.bsky-embed-link.own:hover');
		const voicePlayOwn = extractStyleRuleBody(voiceSource, '.own .play-btn');
		const voicePlayOwnHover = extractStyleRuleBody(
			voiceSource,
			'.own .play-btn:hover:not(:disabled)'
		);

		assert.match(bskyOwn, /background:\s*var\(--own-embed-bg\)/);
		assert.match(bskyOwnHover, /background:\s*var\(--own-embed-bg-hover\)/);
		assert.match(bskyLinkOwn, /background:\s*var\(--own-embed-bg\)/);
		assert.match(bskyLinkOwnHover, /background:\s*var\(--own-embed-bg-hover\)/);
		assert.match(voicePlayOwn, /background:\s*var\(--own-embed-bg\)/);
		assert.match(voicePlayOwnHover, /background:\s*var\(--own-embed-bg-hover\)/);

		for (const [label, body] of [
			['.bsky-embed.own', bskyOwn],
			['.bsky-embed.own:hover', bskyOwnHover],
			['.bsky-embed-link.own', bskyLinkOwn],
			['.bsky-embed-link.own:hover', bskyLinkOwnHover],
			['.own .play-btn', voicePlayOwn],
			['.own .play-btn:hover:not(:disabled)', voicePlayOwnHover]
		]) {
			assert.doesNotMatch(
				body,
				/background:\s*rgba\(\s*255\s*,\s*255\s*,\s*255/,
				`${label} must not use a white translucent overlay background`
			);
		}

		// Verify >= 4.5:1 text contrast (BlueskyEmbed) and >= 3.0:1 icon contrast (VoicePlayer) across all 7 accents
		const css = fs.readFileSync(APP_CSS_PATH, 'utf8');
		const blocks = parseCssBlocks(css);
		for (const accent of ACCENTS) {
			const vars = resolveVarsFor(blocks, { theme: 'dim', accent });
			const ownStops = extractGradientStops(vars['--bubble-own-bg'], vars);
			const ownFg = parseColor(vars['--text-on-bubble-own'], vars);
			const ownMuted = parseColor(vars['--text-on-bubble-own-muted'], vars);
			const embedBg = parseColor(vars['--own-embed-bg'], vars);
			const embedHover = parseColor(vars['--own-embed-bg-hover'], vars);
			for (const stop of ownStops) {
				const restBg = compositeOver(embedBg, stop);
				const hoverBg = compositeOver(embedHover, stop);
				assert.ok(contrastRatio(ownFg, restBg) >= 4.5, `${accent} own embed rest fg < 4.5:1`);
				assert.ok(contrastRatio(ownMuted, restBg) >= 4.5, `${accent} own embed rest muted < 4.5:1`);
				assert.ok(contrastRatio(ownFg, hoverBg) >= 4.5, `${accent} own embed hover fg < 4.5:1`);
				assert.ok(
					contrastRatio(ownMuted, hoverBg) >= 4.5,
					`${accent} own embed hover muted < 4.5:1`
				);
				assert.ok(contrastRatio(ownFg, restBg) >= 3.0, `${accent} play icon rest < 3.0:1`);
				assert.ok(contrastRatio(ownFg, hoverBg) >= 3.0, `${accent} play icon hover < 3.0:1`);
			}
		}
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

	it('uses semantic danger, warning, and danger-hover tokens in SettingsDialog, DeviceSecurityBanner, and app.css', () => {
		const settingsSource = fs.readFileSync(SETTINGS_DIALOG_PATH, 'utf8');
		const bannerSource = fs.readFileSync(DEVICE_SECURITY_BANNER_PATH, 'utf8');
		const appCss = fs.readFileSync(APP_CSS_PATH, 'utf8');

		const blockedError = extractStyleRuleBody(settingsSource, '.blocked-error');
		assert.match(blockedError, /color:\s*var\(--danger-text\)/);
		assert.doesNotMatch(
			settingsSource,
			/color:\s*var\(--danger\)/,
			'SettingsDialog.svelte must not use raw color: var(--danger)'
		);

		const dangerPill = extractStyleRuleBody(bannerSource, '.security-pill--danger');
		const warnPill = extractStyleRuleBody(bannerSource, '.security-pill--warn');
		assert.match(dangerPill, /background:\s*var\(--danger-bg\)/);
		assert.match(dangerPill, /color:\s*var\(--danger-text\)/);
		assert.match(warnPill, /background:\s*var\(--warning-bg\)/);
		assert.match(warnPill, /color:\s*var\(--warning-text\)/);
		assert.doesNotMatch(
			bannerSource,
			/color-mix\(\s*in\s+oklab\s*,\s*var\(--(?:danger|accent)\)\s+18%\s*,\s*transparent\s*\)/,
			'DeviceSecurityBanner.svelte must not use ad-hoc 18% danger or accent color-mix tints'
		);

		const dangerSoftHover = extractCssRuleBody(
			appCss,
			".catmos-btn-danger-soft:hover:not(:disabled):not([aria-disabled='true'])"
		);
		assert.match(dangerSoftHover, /background:\s*var\(--danger-bg-hover\)/);
		assert.match(dangerSoftHover, /color:\s*var\(--danger-text-hover\)/);
		assert.doesNotMatch(
			appCss,
			/color-mix\(\s*in\s+oklab\s*,\s*var\(--danger\)\s+22%\s*,\s*transparent\s*\)/,
			'src/app.css must not use ad-hoc 22% danger color-mix tints'
		);

		// Verify Forced Colors Mode maps the new danger-hover tokens
		const forcedColorsMatch = appCss.match(
			/@media\s*\(forced-colors:\s*active\)\s*\{([\s\S]*)\n\}/
		);
		assert.ok(forcedColorsMatch, 'Expected @media (forced-colors: active) block in src/app.css');
		assert.match(forcedColorsMatch[1], /--danger-bg:\s*Canvas\b/);
		assert.match(forcedColorsMatch[1], /--danger-bg-hover:\s*Highlight\b/);
		assert.match(forcedColorsMatch[1], /--danger-text-hover:\s*HighlightText\b/);
	});
});
