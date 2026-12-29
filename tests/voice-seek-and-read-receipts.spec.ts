import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

describe('Voice player seek granularity and non-color read receipts (WCAG 2.2 SC 2.1.1 / 1.4.1)', () => {
	it('configures VoicePlayer seek range input with 20 keyboard steps (0-100, step 5) and preserves aria-valuetext', () => {
		const voicePlayer = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/VoicePlayer.svelte'),
			'utf8'
		);

		const inputMatch = voicePlayer.match(/<input\b[^>]*class="seek-input"[\s\S]*?\/>/);
		assert.ok(inputMatch, 'VoicePlayer.svelte must render an <input class="seek-input" />');
		const inputTag = inputMatch[0];

		const minMatch = inputTag.match(/\bmin="(\d+)"/);
		const maxMatch = inputTag.match(/\bmax="(\d+)"/);
		const stepMatch = inputTag.match(/\bstep="(\d+)"/);
		assert.ok(minMatch && maxMatch && stepMatch, 'seek input must specify min, max, and step');

		const min = Number(minMatch[1]);
		const max = Number(maxMatch[1]);
		const step = Number(stepMatch[1]);
		assert.equal(min, 0);
		assert.equal(max, 100);
		assert.equal(step, 5);
		assert.equal((max - min) / step, 20, 'seek range must traverse clip in 20 keypresses');

		assert.match(
			inputTag,
			/\bvalue=\{Math\.round\(progress \* 100\)\}/,
			'seek input value must scale progress by 100'
		);
		assert.match(
			inputTag,
			/\baria-valuetext=\{`\$\{formatDuration\(currentTimeMs\)\} of \$\{formatDuration\(totalDurationMs\)\}`\}/,
			'seek input must preserve exact time aria-valuetext'
		);
		assert.match(
			voicePlayer,
			/function handleSeek[\s\S]*?Number\(input\.value\)\s*\/\s*100\b/,
			'handleSeek must divide input.value by 100'
		);
		assert.doesNotMatch(
			voicePlayer,
			/Number\(input\.value\)\s*\/\s*1000\b/,
			'handleSeek must not divide by 1000'
		);
	});

	it('defines a distinct circled double-check icon for read receipts in Icon.svelte and uses it in MessageBubble.svelte', () => {
		const iconSource = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/Icon.svelte'), 'utf8');
		assert.match(
			iconSource,
			/'check-double-read'/,
			'Icon.svelte ICON_NAMES must include check-double-read'
		);

		const readBranchMatch = iconSource.match(
			/\{:else if name === 'check-double-read'\}([\s\S]*?)\{:else if/
		);
		assert.ok(readBranchMatch, 'Icon.svelte must render a branch for check-double-read');
		const readBranch = readBranchMatch[1];
		assert.match(readBranch, /<circle\b/, 'check-double-read must include a circle shape');
		assert.match(readBranch, /<path\b/, 'check-double-read must include double-check paths');
		assert.doesNotMatch(
			readBranch,
			/\bfill="(?!none)[^"]+"/,
			'check-double-read must rely on currentColor strokes without background fills'
		);

		const bubbleSource = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/MessageBubble.svelte'),
			'utf8'
		);

		const deliveredMatch = bubbleSource.match(
			/\{:else if message\.status === 'delivered'\}([\s\S]*?)\{:else if/
		);
		const readMatch = bubbleSource.match(
			/\{:else if message\.status === 'read'\}([\s\S]*?)\{\/if\}/
		);
		assert.ok(deliveredMatch, 'MessageBubble.svelte must handle delivered status');
		assert.ok(readMatch, 'MessageBubble.svelte must handle read status');

		const deliveredIcon = deliveredMatch[1].match(/<Icon\s+name="([^"]+)"[^>]*label="Delivered"/);
		const readIcon = readMatch[1].match(/<Icon\s+name="([^"]+)"[^>]*label="Read"/);
		assert.ok(deliveredIcon, 'delivered status must render a labeled Icon');
		assert.ok(readIcon, 'read status must render a labeled Icon');
		assert.equal(deliveredIcon[1], 'check-double');
		assert.equal(readIcon[1], 'check-double-read');
		assert.notEqual(
			deliveredIcon[1],
			readIcon[1],
			'delivered and read statuses must use distinct icon shapes'
		);

		assert.match(bubbleSource, /\.delivery-icon\s*\{/);
		assert.match(bubbleSource, /\.delivery-icon\.read\s*\{/);
	});
});
