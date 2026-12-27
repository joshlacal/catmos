import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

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

/** Extract opening `<dialog ...>` tags outside comments/scripts, handling `{...}` Svelte expressions. */
function findDialogOpenTags(source: string): string[] {
	const stripped = source
		.replace(/<script\b[^>]*>[\s\S]*?<\/script>/g, '')
		.replace(/<style\b[^>]*>[\s\S]*?<\/style>/g, '')
		.replace(/<!--[\s\S]*?-->/g, '');
	const tags: string[] = [];
	const re = /<dialog\b/g;
	let match: RegExpExecArray | null;
	while ((match = re.exec(stripped)) !== null) {
		let i = match.index + match[0].length;
		let braceDepth = 0;
		let quote: string | null = null;
		while (i < stripped.length) {
			const ch = stripped[i];
			if (quote) {
				if (ch === '\\') {
					i += 2;
					continue;
				}
				if (ch === quote) quote = null;
			} else if (ch === '"' || ch === "'") {
				quote = ch;
			} else if (ch === '{') {
				braceDepth += 1;
			} else if (ch === '}') {
				braceDepth = Math.max(0, braceDepth - 1);
			} else if (ch === '>' && braceDepth === 0) {
				tags.push(stripped.slice(match.index, i + 1));
				break;
			}
			i += 1;
		}
	}
	return tags;
}

describe('Modal dialog and form input accessible names (WCAG 2.2 SC 4.1.2 / 1.3.1 / 3.3.2)', () => {
	it('ensures every <dialog> element exposes aria-labelledby or aria-label with valid static IDs', () => {
		const files = collectSvelteFiles(SRC_ROOT);
		let dialogCount = 0;
		const violations: string[] = [];

		for (const file of files) {
			const rel = path.relative(SRC_ROOT, file);
			const content = fs.readFileSync(file, 'utf8');
			const tags = findDialogOpenTags(content);
			for (const tag of tags) {
				dialogCount += 1;
				const hasAriaLabelledBy = /\baria-labelledby\s*=/.test(tag);
				const hasAriaLabel = /\baria-label\s*=/.test(tag);
				if (!hasAriaLabelledBy && !hasAriaLabel) {
					violations.push(`${rel}: <dialog> missing aria-labelledby or aria-label: ${tag}`);
					continue;
				}
				const staticIdMatch = tag.match(/\baria-labelledby\s*=\s*["']([^"']+)["']/);
				if (staticIdMatch) {
					const targetId = staticIdMatch[1];
					const targetRegex = new RegExp(`\\bid\\s*=\\s*["']${targetId}["']`);
					if (!targetRegex.test(content)) {
						violations.push(`${rel}: aria-labelledby="${targetId}" has no matching id in file`);
					}
				}
			}
		}

		assert.ok(dialogCount >= 14, `expected at least 14 <dialog> elements, found ${dialogCount}`);
		assert.deepEqual(violations, []);
	});

	it('uses $props.id() in MessageImage and wires programmatic labels on backup code and UserSearch inputs', () => {
		const messageImage = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/MessageImage.svelte'), 'utf8');
		assert.match(messageImage, /\$props\.id\(\)/, 'MessageImage must use $props.id() for unique lightbox heading IDs');
		assert.match(messageImage, /aria-labelledby=\{lightboxTitleId\}/);

		const backupPage = fs.readFileSync(path.join(SRC_ROOT, 'routes/settings/backup/+page.svelte'), 'utf8');
		assert.match(backupPage, /<label\b[^>]*for="otc-responder-code-input"/);

		const inspector = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/ConversationInspector.svelte'), 'utf8');
		assert.match(inspector, /<label\b[^>]*for="inspector-add-members-search"/);

		const userSearch = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/UserSearch.svelte'), 'utf8');
		assert.match(userSearch, /ariaLabel\??\s*:\s*string/);
		assert.match(userSearch, /aria-label=\{ariaLabel\}/);

		const joinPage = fs.readFileSync(path.join(SRC_ROOT, 'routes/join/+page.svelte'), 'utf8');
		assert.match(joinPage, /id="join-login-validation-error"/);
		assert.match(joinPage, /id="join-login-auth-error"/);
		assert.match(joinPage, /aria-invalid=\{Boolean\(loginValidationError \|\| \$auth\.error\)\}/);

		const securityBanner = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/DeviceSecurityBanner.svelte'),
			'utf8'
		);
		assert.match(securityBanner, /humanizeWasmError/);
		assert.match(securityBanner, /class="security-action-error"\s+role="alert"/);
	});
});
