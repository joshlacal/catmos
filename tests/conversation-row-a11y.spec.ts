import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONVO_ROW_PATH = path.resolve(__dirname, '../src/lib/components/ConversationRow.svelte');

function extractStyleBlock(source: string): string {
	const match = source.match(/<style\b[^>]*>([\s\S]*?)<\/style>/);
	assert.ok(match, 'ConversationRow.svelte must contain a <style> block');
	return match[1];
}

function extractRuleBlocks(css: string, selectorPattern: RegExp): string[] {
	const blocks: string[] = [];
	const ruleRe = /([^{}@]+)\{([^{}]*)\}/g;
	let match: RegExpExecArray | null;
	while ((match = ruleRe.exec(css)) !== null) {
		const selector = match[1].trim();
		const body = match[2];
		if (selectorPattern.test(selector)) {
			blocks.push(body);
		}
	}
	return blocks;
}

describe('ConversationRow action button flex-flow accessibility (WCAG 2.2 SC 1.4.13)', () => {
	const source = fs.readFileSync(CONVO_ROW_PATH, 'utf8');
	const style = extractStyleBlock(source);

	it('keeps .convo-more-btn in normal flex flow with no absolute/fixed overlay rules', () => {
		const moreBtnRules = extractRuleBlocks(style, /\.convo-more-btn\b/);
		assert.ok(moreBtnRules.length > 0, 'expected at least one .convo-more-btn CSS rule');

		for (const body of moreBtnRules) {
			assert.doesNotMatch(
				body,
				/\bposition\s*:\s*(absolute|fixed)\b/,
				'.convo-more-btn must not use absolute or fixed positioning that overlays row metadata'
			);
			assert.doesNotMatch(
				body,
				/\bpointer-events\s*:\s*none\b/,
				'.convo-more-btn must remain interactive in normal flow'
			);
		}

		const rowRules = extractRuleBlocks(style, /^\.convo-row$/);
		assert.ok(rowRules.length > 0, 'expected .convo-row CSS rule');
		assert.match(rowRules.join('\n'), /\bdisplay\s*:\s*flex\b/);

		const mainBtnRules = extractRuleBlocks(style, /^\.convo-main-btn$/);
		assert.ok(mainBtnRules.length > 0, 'expected .convo-main-btn CSS rule');
		assert.match(
			mainBtnRules.join('\n'),
			/\bpadding-inline(?:-end)?\s*:\s*(?:[^;]*\s+)?2px\b/,
			'.convo-main-btn should use compact 2px trailing padding'
		);

		const combinedMoreBtn = moreBtnRules.join('\n');
		assert.match(combinedMoreBtn, /\bmargin-inline-end\s*:\s*4px\b/);
		assert.match(combinedMoreBtn, /\bopacity\s*:\s*0?\.\d+\b/);
		assert.match(
			style,
			/\.convo-row:hover\s+\.convo-more-btn[\s\S]*?\.convo-row:focus-within\s+\.convo-more-btn[\s\S]*?\.convo-row\.menu-open\s+\.convo-more-btn\s*\{[^}]*\bopacity\s*:\s*1\b/,
			'.convo-more-btn should reach full opacity on row hover, focus-within, and menu-open'
		);
	});

	it('never fades .convo-time to opacity 0 on hover, focus, or menu-open', () => {
		const timeRules = extractRuleBlocks(style, /\.convo-time\b/);
		assert.ok(timeRules.length > 0, 'expected at least one .convo-time CSS rule');

		for (const body of timeRules) {
			assert.doesNotMatch(
				body,
				/\bopacity\s*:\s*0(?:\.0+)?\b/,
				'.convo-time must remain visible and never fade to opacity 0'
			);
		}
	});

	it('delegates to the shared lazy conversation menu without per-row popover markup or CSS', () => {
		assert.match(source, /\bonOpenMenu\b/, 'ConversationRow must delegate to the shared menu');
		assert.doesNotMatch(
			source,
			/\bpopover\s*=/,
			'ConversationRow must not mount per-row [popover] subtrees'
		);
		assert.doesNotMatch(
			style,
			/\.convo-menu\b/,
			'ConversationRow must not restore removed per-row .convo-menu popover CSS'
		);
	});
});
