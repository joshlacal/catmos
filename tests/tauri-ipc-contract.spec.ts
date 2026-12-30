import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');
const SRC_DIR = path.join(REPO_ROOT, 'src');
const TAURI_LIB_RS = path.join(REPO_ROOT, 'src-tauri/src/lib.rs');
const TAURI_TYPES_TS = path.join(REPO_ROOT, 'src/lib/tauri.ts');

const SOURCE_EXTENSIONS = new Set(['.ts', '.js', '.mts', '.mjs', '.svelte']);
const IGNORED_DIRS = new Set(['node_modules', 'wasm-pkg']);

interface TauriInvocation {
	command: string;
	callee: 'tauriInvoke' | 'invoke';
	file: string;
	line: number;
}

function isIdentStart(ch: string): boolean {
	return (ch >= 'a' && ch <= 'z') || (ch >= 'A' && ch <= 'Z') || ch === '_' || ch === '$';
}

function isIdentPart(ch: string): boolean {
	return isIdentStart(ch) || (ch >= '0' && ch <= '9');
}

function skipWhitespaceAndComments(src: string, start: number): number {
	let i = start;
	while (i < src.length) {
		const ch = src[i];
		if (ch === ' ' || ch === '\t' || ch === '\r' || ch === '\n') {
			i++;
			continue;
		}
		if (ch === '/' && src[i + 1] === '/') {
			i += 2;
			while (i < src.length && src[i] !== '\n') i++;
			continue;
		}
		if (ch === '/' && src[i + 1] === '*') {
			i += 2;
			while (i < src.length && !(src[i] === '*' && src[i + 1] === '/')) i++;
			i += 2;
			continue;
		}
		break;
	}
	return i;
}

function skipStringLiteral(src: string, start: number): number {
	const quote = src[start];
	let i = start + 1;
	while (i < src.length) {
		const ch = src[i];
		if (ch === '\\') {
			i += 2;
			continue;
		}
		if (ch === quote) {
			return i + 1;
		}
		i++;
	}
	return src.length;
}

/**
 * Skips balanced generic type arguments `<...>` starting at `src[start] === '<'`.
 * Returns the index immediately after the matching `>`, or -1 if unbalanced.
 */
function skipTypeArguments(src: string, start: number): number {
	if (src[start] !== '<') return -1;
	let angleDepth = 0;
	let parenDepth = 0;
	let braceDepth = 0;
	let bracketDepth = 0;
	let i = start;

	while (i < src.length) {
		const ch = src[i];
		if (ch === '/' && (src[i + 1] === '/' || src[i + 1] === '*')) {
			i = skipWhitespaceAndComments(src, i);
			continue;
		}
		if (ch === "'" || ch === '"' || ch === '`') {
			i = skipStringLiteral(src, i);
			continue;
		}
		if (ch === '=' && src[i + 1] === '>') {
			i += 2;
			continue;
		}
		if (ch === '(') parenDepth++;
		else if (ch === ')') parenDepth = Math.max(0, parenDepth - 1);
		else if (ch === '{') braceDepth++;
		else if (ch === '}') braceDepth = Math.max(0, braceDepth - 1);
		else if (ch === '[') bracketDepth++;
		else if (ch === ']') bracketDepth = Math.max(0, bracketDepth - 1);
		else if (parenDepth === 0 && braceDepth === 0 && bracketDepth === 0) {
			if (ch === '<') {
				angleDepth++;
			} else if (ch === '>') {
				angleDepth--;
				if (angleDepth === 0) return i + 1;
			}
		}
		i++;
	}
	return -1;
}

/**
 * Given `src[openParen] === '('`, returns the raw slice of the first argument
 * up to the top-level `,` or `)`.
 */
function extractFirstArgument(src: string, openParen: number): string {
	let parenDepth = 0;
	let braceDepth = 0;
	let bracketDepth = 0;
	let i = openParen + 1;

	while (i < src.length) {
		const ch = src[i];
		if (ch === '/' && (src[i + 1] === '/' || src[i + 1] === '*')) {
			i = skipWhitespaceAndComments(src, i);
			continue;
		}
		if (ch === "'" || ch === '"' || ch === '`') {
			i = skipStringLiteral(src, i);
			continue;
		}
		if (ch === '(') parenDepth++;
		else if (ch === ')') {
			if (parenDepth === 0 && braceDepth === 0 && bracketDepth === 0) {
				return src.slice(openParen + 1, i);
			}
			parenDepth = Math.max(0, parenDepth - 1);
		} else if (ch === '{') braceDepth++;
		else if (ch === '}') braceDepth = Math.max(0, braceDepth - 1);
		else if (ch === '[') bracketDepth++;
		else if (ch === ']') bracketDepth = Math.max(0, bracketDepth - 1);
		else if (ch === ',' && parenDepth === 0 && braceDepth === 0 && bracketDepth === 0) {
			return src.slice(openParen + 1, i);
		}
		i++;
	}
	return '';
}

function extractStringLiterals(expr: string): string[] {
	const literals: string[] = [];
	let i = 0;
	while (i < expr.length) {
		const ch = expr[i];
		if (ch === '/' && (expr[i + 1] === '/' || expr[i + 1] === '*')) {
			i = skipWhitespaceAndComments(expr, i);
			continue;
		}
		if (ch === "'" || ch === '"' || ch === '`') {
			const end = skipStringLiteral(expr, i);
			const raw = expr.slice(i + 1, end - 1);
			if (ch !== '`' || !raw.includes('${')) {
				literals.push(raw);
			}
			i = end;
			continue;
		}
		i++;
	}
	return literals;
}

function extractRegisteredRustCommands(rustSource: string): Set<string> {
	const macroMarker = 'tauri::generate_handler![';
	const markerIdx = rustSource.indexOf(macroMarker);
	assert.notEqual(
		markerIdx,
		-1,
		'Could not find tauri::generate_handler![ in src-tauri/src/lib.rs'
	);

	let i = markerIdx + macroMarker.length;
	let bracketDepth = 1;
	let cleaned = '';

	while (i < rustSource.length && bracketDepth > 0) {
		const ch = rustSource[i];
		if (ch === '/' && rustSource[i + 1] === '/') {
			while (i < rustSource.length && rustSource[i] !== '\n') i++;
			continue;
		}
		if (ch === '/' && rustSource[i + 1] === '*') {
			i += 2;
			while (i < rustSource.length && !(rustSource[i] === '*' && rustSource[i + 1] === '/')) i++;
			i += 2;
			continue;
		}
		if (ch === '[') bracketDepth++;
		else if (ch === ']') {
			bracketDepth--;
			if (bracketDepth === 0) break;
		}
		cleaned += ch;
		i++;
	}

	const commands = new Set<string>();
	for (const rawEntry of cleaned.split(',')) {
		const entry = rawEntry.replace(/#\[[^\]]*\]/g, '').trim();
		if (!entry) continue;
		const segments = entry.split('::');
		const name = segments[segments.length - 1]?.trim();
		if (name) commands.add(name);
	}
	return commands;
}

function extractFrontendTauriInvocations(source: string, file: string): TauriInvocation[] {
	const invocations: TauriInvocation[] = [];
	let i = 0;
	let line = 1;
	let prevToken = '';

	const advanceTo = (nextIdx: number) => {
		for (let k = i; k < nextIdx; k++) {
			if (source[k] === '\n') line++;
		}
		i = nextIdx;
	};

	while (i < source.length) {
		const ch = source[i];
		if (ch === '\n') {
			line++;
			i++;
			continue;
		}
		if (ch === ' ' || ch === '\t' || ch === '\r') {
			i++;
			continue;
		}
		if (ch === '/' && (source[i + 1] === '/' || source[i + 1] === '*')) {
			advanceTo(skipWhitespaceAndComments(source, i));
			continue;
		}
		if (ch === "'" || ch === '"' || ch === '`') {
			advanceTo(skipStringLiteral(source, i));
			prevToken = '<string>';
			continue;
		}
		if (isIdentStart(ch)) {
			const identStart = i;
			let identEnd = i + 1;
			while (identEnd < source.length && isIdentPart(source[identEnd])) identEnd++;
			const ident = source.slice(identStart, identEnd);
			const callLine = line;
			advanceTo(identEnd);

			if (
				(ident === 'tauriInvoke' || ident === 'invoke') &&
				prevToken !== '.' &&
				prevToken !== 'function'
			) {
				let cursor = skipWhitespaceAndComments(source, identEnd);
				if (source[cursor] === '<') {
					const afterGeneric = skipTypeArguments(source, cursor);
					if (afterGeneric !== -1) {
						cursor = skipWhitespaceAndComments(source, afterGeneric);
					}
				}
				if (source[cursor] === '(') {
					const firstArg = extractFirstArgument(source, cursor);
					for (const command of extractStringLiterals(firstArg)) {
						invocations.push({
							command,
							callee: ident,
							file,
							line: callLine
						});
					}
				}
			}

			prevToken = ident;
			continue;
		}

		prevToken = ch;
		i++;
	}

	return invocations;
}

function collectSourceFiles(dir: string): string[] {
	const results: string[] = [];
	for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
		if (entry.isDirectory()) {
			if (IGNORED_DIRS.has(entry.name)) continue;
			results.push(...collectSourceFiles(path.join(dir, entry.name)));
			continue;
		}
		if (!entry.isFile()) continue;
		if (entry.name.endsWith('.d.ts')) continue;
		if (SOURCE_EXTENSIONS.has(path.extname(entry.name))) {
			results.push(path.join(dir, entry.name));
		}
	}
	return results;
}

describe('Tauri IPC contract', () => {
	const rustSource = fs.readFileSync(TAURI_LIB_RS, 'utf8');
	const registeredCommands = extractRegisteredRustCommands(rustSource);

	it('extracts registered commands from src-tauri/src/lib.rs', () => {
		assert.ok(
			registeredCommands.size >= 50,
			`Expected at least 50 registered Tauri commands, found ${registeredCommands.size}`
		);
		assert.ok(registeredCommands.has('labyrinth_get_read_state'));
		assert.ok(registeredCommands.has('labyrinth_advance_read_state'));
		assert.ok(registeredCommands.has('labyrinth_list_read_states'));
		assert.ok(registeredCommands.has('send_voice'));
		assert.ok(registeredCommands.has('fetch_and_decrypt_blob'));
	});

	it('matches every tauriInvoke and invoke command literal in src/ against src-tauri/src/lib.rs', () => {
		const files = collectSourceFiles(SRC_DIR);
		const invocations: TauriInvocation[] = [];

		for (const absPath of files) {
			const relPath = path.relative(REPO_ROOT, absPath);
			const content = fs.readFileSync(absPath, 'utf8');
			invocations.push(...extractFrontendTauriInvocations(content, relPath));
		}

		assert.ok(
			invocations.length >= 50,
			`Expected at least 50 frontend Tauri invocations, found ${invocations.length}`
		);

		const unregistered = invocations.filter((inv) => !registeredCommands.has(inv.command));
		assert.deepEqual(
			unregistered,
			[],
			`Found frontend Tauri IPC invocations not registered in src-tauri/src/lib.rs:\n${unregistered
				.map((u) => `  - ${u.file}:${u.line} ${u.callee}('${u.command}')`)
				.join('\n')}`
		);

		const calledCommands = new Set(invocations.map((inv) => inv.command));
		const uncalledRegistered = [...registeredCommands]
			.filter((cmd) => !calledCommands.has(cmd))
			.sort();
		assert.deepEqual(
			uncalledRegistered,
			[],
			`Found Rust Tauri commands registered in src-tauri/src/lib.rs with no callers in src/:\n${uncalledRegistered
				.map((cmd) => `  - ${cmd}`)
				.join('\n')}`
		);
	});

	it('keeps src/lib/tauri.ts as a types-only module', () => {
		const tauriTs = fs.readFileSync(TAURI_TYPES_TS, 'utf8');
		assert.equal(
			/\bexport\s+async\s+function\b/.test(tauriTs),
			false,
			'src/lib/tauri.ts must not export runtime async wrapper functions'
		);
		assert.equal(
			/from\s+['"]@tauri-apps\/api\/core['"]/.test(tauriTs),
			false,
			'src/lib/tauri.ts must not import from @tauri-apps/api/core'
		);
	});

	it('catches unregistered command literals across plain, generic/multiline, and ternary calls', () => {
		const sample = `
			// tauriInvoke('ignored_comment_cmd')
			async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
				return invoke<T>(cmd, args);
			}
			obj.invoke('ignored_method_call');
			await tauriInvoke('missing_plain_cmd', { a: 1 });
			await tauriInvoke<(Foo & { bar?: unknown }) | null>(
				'missing_generic_cmd'
			);
			await tauriInvoke(flag ? 'missing_ternary_a' : 'missing_ternary_b', { id });
			await invoke('missing_direct_invoke');
		`;

		const found = extractFrontendTauriInvocations(sample, 'sample.ts').map((inv) => inv.command);
		assert.deepEqual(found, [
			'missing_plain_cmd',
			'missing_generic_cmd',
			'missing_ternary_a',
			'missing_ternary_b',
			'missing_direct_invoke'
		]);
	});
});
