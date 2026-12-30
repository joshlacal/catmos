import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');

const WORKFLOWS = [
	'desktop-auth.yml',
	'cross-platform-check.yml',
	'frontend-ci.yml',
	'frontend-e2e.yml'
] as const;

type WorkflowName = (typeof WORKFLOWS)[number];

/**
 * Extracts the `run: |` bash block from the `id: filter` step in a workflow YAML file.
 */
function extractFilterStepScript(workflowName: WorkflowName): string {
	const workflowPath = path.join(CATMOS_ROOT, '.github/workflows', workflowName);
	const lines = fs.readFileSync(workflowPath, 'utf8').split(/\r?\n/);
	const filterIndex = lines.findIndex((line) => /^\s*-\s+id:\s+filter\s*$/.test(line));
	assert.notEqual(filterIndex, -1, `Expected '- id: filter' step in ${workflowName}`);

	let runLineIndex = -1;
	for (let i = filterIndex + 1; i < lines.length; i++) {
		if (/^\s*-\s+(id|name|uses):/.test(lines[i])) {
			break;
		}
		if (/^\s*run:\s*\|\s*$/.test(lines[i])) {
			runLineIndex = i;
			break;
		}
	}
	assert.notEqual(runLineIndex, -1, `Expected 'run: |' inside filter step in ${workflowName}`);

	const runIndent = lines[runLineIndex].match(/^(\s*)/)?.[1].length ?? 0;
	const scriptLines: string[] = [];
	let blockIndent: number | null = null;

	for (let i = runLineIndex + 1; i < lines.length; i++) {
		const line = lines[i];
		if (line.trim() === '') {
			scriptLines.push('');
			continue;
		}
		const indent = line.match(/^(\s*)/)?.[1].length ?? 0;
		if (indent <= runIndent) {
			break;
		}
		if (blockIndent === null) {
			blockIndent = indent;
		}
		scriptLines.push(line.slice(blockIndent));
	}

	return scriptLines.join('\n').trim() + '\n';
}

function runFilterScript(
	script: string,
	cwd: string,
	envOverrides: Record<string, string>
): string {
	const outDir = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-path-filter-out-'));
	const outputFile = path.join(outDir, 'github_output');
	fs.writeFileSync(outputFile, '');
	try {
		const res = spawnSync('bash', ['-c', script], {
			cwd,
			env: {
				PATH: process.env.PATH ?? '/usr/bin:/bin',
				GITHUB_OUTPUT: outputFile,
				...envOverrides
			},
			encoding: 'utf8'
		});
		assert.equal(res.status, 0, `Filter script failed: ${res.stdout}\n${res.stderr}`);
		const outputs: Record<string, string> = {};
		for (const line of fs.readFileSync(outputFile, 'utf8').split(/\r?\n/)) {
			const idx = line.indexOf('=');
			if (idx > 0) {
				outputs[line.slice(0, idx)] = line.slice(idx + 1);
			}
		}
		assert.ok(
			outputs.run === 'true' || outputs.run === 'false',
			`Expected run=true|false in GITHUB_OUTPUT, got: ${JSON.stringify(outputs)}`
		);
		return outputs.run;
	} finally {
		fs.rmSync(outDir, { recursive: true, force: true });
	}
}

function withChangedPathsRepo(
	changedPaths: string[],
	fn: (ctx: { repoDir: string; baseSha: string; headSha: string }) => void
): void {
	const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-path-filter-repo-'));
	const gitEnv = {
		...process.env,
		GIT_AUTHOR_NAME: 'Test',
		GIT_AUTHOR_EMAIL: 'test@example.com',
		GIT_COMMITTER_NAME: 'Test',
		GIT_COMMITTER_EMAIL: 'test@example.com'
	};
	const git = (...args: string[]) =>
		execFileSync('git', args, { cwd: tmpRoot, env: gitEnv, encoding: 'utf8' }).trim();

	try {
		git('init', '-b', 'main');
		fs.writeFileSync(path.join(tmpRoot, '.gitkeep'), 'base\n');
		git('add', '.gitkeep');
		git('commit', '-m', 'base commit');
		const baseSha = git('rev-parse', 'HEAD');

		for (const changedPath of changedPaths) {
			const fullTarget = path.join(tmpRoot, changedPath);
			fs.mkdirSync(path.dirname(fullTarget), { recursive: true });
			fs.writeFileSync(fullTarget, `changed ${changedPath}\n`);
			git('add', changedPath);
		}
		git('commit', '-m', `touch ${changedPaths.join(', ')}`);
		const headSha = git('rev-parse', 'HEAD');

		fn({ repoDir: tmpRoot, baseSha, headSha });
	} finally {
		fs.rmSync(tmpRoot, { recursive: true, force: true });
	}
}

function withRenamedPathRepo(
	fromPath: string,
	toPath: string,
	fn: (ctx: { repoDir: string; baseSha: string; headSha: string }) => void
): void {
	const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-path-filter-rename-'));
	const gitEnv = {
		...process.env,
		GIT_AUTHOR_NAME: 'Test',
		GIT_AUTHOR_EMAIL: 'test@example.com',
		GIT_COMMITTER_NAME: 'Test',
		GIT_COMMITTER_EMAIL: 'test@example.com'
	};
	const git = (...args: string[]) =>
		execFileSync('git', args, { cwd: tmpRoot, env: gitEnv, encoding: 'utf8' }).trim();

	try {
		git('init', '-b', 'main');
		const fullFrom = path.join(tmpRoot, fromPath);
		fs.mkdirSync(path.dirname(fullFrom), { recursive: true });
		fs.writeFileSync(
			fullFrom,
			`// identical content across rename to trigger git rename detection\nconst origin = ${JSON.stringify(fromPath)};\n`
		);
		git('add', fromPath);
		git('commit', '-m', `add ${fromPath}`);
		const baseSha = git('rev-parse', 'HEAD');

		const fullTo = path.join(tmpRoot, toPath);
		fs.mkdirSync(path.dirname(fullTo), { recursive: true });
		git('mv', fromPath, toPath);
		git('commit', '-m', `rename ${fromPath} -> ${toPath}`);
		const headSha = git('rev-parse', 'HEAD');

		fn({ repoDir: tmpRoot, baseSha, headSha });
	} finally {
		fs.rmSync(tmpRoot, { recursive: true, force: true });
	}
}

describe('CI workflow job-level path filters', () => {
	const scripts = Object.fromEntries(
		WORKFLOWS.map((wf) => [wf, extractFilterStepScript(wf)])
	) as Record<WorkflowName, string>;

	const matrix: Array<{
		label: string;
		changedPath: string;
		expected: Record<WorkflowName, boolean>;
	}> = [
		{
			label: 'published OAuth client metadata (compiled into src-tauri/src/auth.rs tests)',
			changedPath: 'static/oauth/client-metadata.json',
			expected: {
				'desktop-auth.yml': true,
				'cross-platform-check.yml': true,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'Prettier ignore config (used by npm run format:check / prettier --check .)',
			changedPath: '.prettierignore',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'EditorConfig rules (read by Prettier during prettier --check .)',
			changedPath: '.editorconfig',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'brand token generator (invoked by prebuild and predev in package.json)',
			changedPath: 'scripts/generate-brand.sh',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'WASM package resolver (imported directly by vite.config.ts)',
			changedPath: 'scripts/wasm-package.ts',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'qualified inputs verifier (covered by Node tests)',
			changedPath: 'scripts/verify-qualified-inputs.py',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'offline ruleset script (covered by Node tests and #142)',
			changedPath: 'scripts/github-ruleset.sh',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'offline ruleset test script (added in #142)',
			changedPath: 'scripts/test-github-ruleset.sh',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'main branch ruleset template (covered by Node tests and #142)',
			changedPath: '.github/rulesets/main.json',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'web CD workflow (covered by Node tests)',
			changedPath: '.github/workflows/web-cd.yml',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'Tauri release workflow (covered by Node tests)',
			changedPath: '.github/workflows/tauri-release.yml',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'production web deploy workflow (covered by Node tests)',
			changedPath: '.github/workflows/web-deploy-production.yml',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'documentation-only change (README.md)',
			changedPath: 'README.md',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'documentation-only change (docs/)',
			changedPath: 'docs/ci-notes.md',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'ordinary frontend source change',
			changedPath: 'src/routes/+page.svelte',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'ordinary Rust backend source change',
			changedPath: 'src-tauri/src/auth.rs',
			expected: {
				'desktop-auth.yml': true,
				'cross-platform-check.yml': true,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		}
	];

	for (const row of matrix) {
		it(`evaluates pull_request path gates for ${row.label} (${row.changedPath})`, () => {
			withChangedPathsRepo([row.changedPath], ({ repoDir, baseSha, headSha }) => {
				for (const wf of WORKFLOWS) {
					const actual = runFilterScript(scripts[wf], repoDir, {
						EVENT_NAME: 'pull_request',
						BASE_SHA: baseSha,
						HEAD_SHA: headSha
					});
					assert.equal(
						actual,
						String(row.expected[wf]),
						`${wf} returned run=${actual} for ${row.changedPath}, expected ${row.expected[wf]}`
					);
				}
			});
		});
	}

	const multiPathMatrix: Array<{
		label: string;
		changedPaths: string[];
		expected: Record<WorkflowName, boolean>;
	}> = [
		{
			label: 'multi-file docs-only diff',
			changedPaths: ['README.md', 'docs/ci-notes.md'],
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'docs plus Rust source diff',
			changedPaths: ['README.md', 'src-tauri/src/auth.rs'],
			expected: {
				'desktop-auth.yml': true,
				'cross-platform-check.yml': true,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'docs plus frontend script diff',
			changedPaths: ['docs/ci-notes.md', 'scripts/wasm-package.ts'],
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'frontend plus Rust source diff',
			changedPaths: ['src/routes/+page.svelte', 'src-tauri/src/auth.rs'],
			expected: {
				'desktop-auth.yml': true,
				'cross-platform-check.yml': true,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		}
	];

	for (const row of multiPathMatrix) {
		it(`evaluates multi-path pull_request diff: ${row.label}`, () => {
			withChangedPathsRepo(row.changedPaths, ({ repoDir, baseSha, headSha }) => {
				for (const wf of WORKFLOWS) {
					const actual = runFilterScript(scripts[wf], repoDir, {
						EVENT_NAME: 'pull_request',
						BASE_SHA: baseSha,
						HEAD_SHA: headSha
					});
					assert.equal(
						actual,
						String(row.expected[wf]),
						`${wf} returned run=${actual} for [${row.changedPaths.join(', ')}], expected ${row.expected[wf]}`
					);
				}
			});
		});
	}

	const renameMatrix: Array<{
		label: string;
		fromPath: string;
		toPath: string;
		expected: Record<WorkflowName, boolean>;
	}> = [
		{
			label: 'moving a Rust input into docs/ still triggers backend checks',
			fromPath: 'src-tauri/src/auth.rs',
			toPath: 'docs/archived-auth.rs',
			expected: {
				'desktop-auth.yml': true,
				'cross-platform-check.yml': true,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		},
		{
			label: 'moving a frontend input into docs/ still triggers frontend checks',
			fromPath: 'src/lib/helper.ts',
			toPath: 'docs/archived-helper.ts',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': true,
				'frontend-e2e.yml': true
			}
		},
		{
			label: 'renaming within docs/ remains skipped',
			fromPath: 'docs/old-notes.md',
			toPath: 'docs/new-notes.md',
			expected: {
				'desktop-auth.yml': false,
				'cross-platform-check.yml': false,
				'frontend-ci.yml': false,
				'frontend-e2e.yml': false
			}
		}
	];

	for (const row of renameMatrix) {
		it(`handles rename without hiding source path: ${row.label}`, () => {
			withRenamedPathRepo(row.fromPath, row.toPath, ({ repoDir, baseSha, headSha }) => {
				for (const wf of WORKFLOWS) {
					const actual = runFilterScript(scripts[wf], repoDir, {
						EVENT_NAME: 'pull_request',
						BASE_SHA: baseSha,
						HEAD_SHA: headSha
					});
					assert.equal(
						actual,
						String(row.expected[wf]),
						`${wf} returned run=${actual} for rename ${row.fromPath} -> ${row.toPath}, expected ${row.expected[wf]}`
					);
				}
			});
		});
	}

	it('always outputs run=true for non-pull_request events', () => {
		for (const eventName of ['push', 'schedule', 'workflow_dispatch']) {
			for (const wf of WORKFLOWS) {
				const actual = runFilterScript(scripts[wf], CATMOS_ROOT, {
					EVENT_NAME: eventName,
					BASE_SHA: '',
					HEAD_SHA: ''
				});
				assert.equal(actual, 'true', `${wf} must output run=true for ${eventName} events`);
			}
		}
	});

	it('fails open on path detector failure or missing output for all gated checks', () => {
		const gatedJobs: Array<{
			workflow: WorkflowName;
			jobId: string;
			expectedNamePrefix: string;
		}> = [
			{
				workflow: 'desktop-auth.yml',
				jobId: 'rust',
				expectedNamePrefix:
					'Desktop backend tests, with sign-in against the Swift OAuth and CAB servers'
			},
			{
				workflow: 'frontend-ci.yml',
				jobId: 'check-and-test',
				expectedNamePrefix: 'SvelteKit check and Node tests'
			},
			{
				workflow: 'frontend-ci.yml',
				jobId: 'build',
				expectedNamePrefix: 'Production frontend bundle'
			},
			{
				workflow: 'frontend-e2e.yml',
				jobId: 'e2e',
				expectedNamePrefix: 'Playwright E2E (demo harness, a11y, and production preview)'
			},
			{
				workflow: 'cross-platform-check.yml',
				jobId: 'macos',
				expectedNamePrefix: 'macOS compile check'
			},
			{
				workflow: 'cross-platform-check.yml',
				jobId: 'windows',
				expectedNamePrefix: 'Windows compile check'
			},
			{
				workflow: 'cross-platform-check.yml',
				jobId: 'android',
				expectedNamePrefix: 'Android compile check (aarch64-linux-android)'
			}
		];

		for (const { workflow, jobId, expectedNamePrefix } of gatedJobs) {
			const content = fs.readFileSync(
				path.join(CATMOS_ROOT, '.github/workflows', workflow),
				'utf8'
			);
			assert.match(
				content,
				/^permissions:\s*\n\s+contents:\s+read\s*$/m,
				`${workflow} must preserve minimal read-only contents permission`
			);

			const lines = content.split(/\r?\n/);
			const startIdx = lines.findIndex((line) => line === `  ${jobId}:`);
			assert.notEqual(startIdx, -1, `Expected job '${jobId}' in ${workflow}`);
			let endIdx = lines.length;
			for (let i = startIdx + 1; i < lines.length; i++) {
				if (/^ {2}[a-zA-Z0-9_-]+:\s*$/.test(lines[i])) {
					endIdx = i;
					break;
				}
			}
			const jobBlock = lines.slice(startIdx + 1, endIdx).join('\n');

			const nameMatch = jobBlock.match(/^\s+name:\s*(.+)$/m);
			assert.ok(nameMatch, `${workflow} job '${jobId}' must define a name`);
			const declaredName = nameMatch[1].trim().replace(/^['"]|['"]$/g, '');
			assert.equal(
				declaredName,
				expectedNamePrefix,
				`${workflow} job '${jobId}' must use exact static check name '${expectedNamePrefix}'`
			);
			assert.doesNotMatch(
				declaredName,
				/\$\{\{/,
				`${workflow} job '${jobId}' check name must be static (no expressions) so skipped/cancelled jobs never emit unevaluated names`
			);
			assert.doesNotMatch(
				jobBlock,
				/^\s+matrix:\s*$/m,
				`${workflow} job '${jobId}' must not use strategy.matrix with a job-level if: condition`
			);

			if (/^\s+needs:\s+changes\s*$/m.test(jobBlock)) {
				const ifMatch = jobBlock.match(/^\s+if:\s*(.+)$/m);
				assert.ok(ifMatch, `${workflow} job '${jobId}' with needs: changes must define an if:`);
				const condition = ifMatch[1];
				assert.match(
					condition,
					/!cancelled\(\)|always\(\)/,
					`${workflow} job '${jobId}' must not rely on implicit success() when gating on changes`
				);
				assert.match(
					condition,
					/needs\.changes\.result\s*!=\s*'success'/,
					`${workflow} job '${jobId}' must run when changes fails or does not succeed`
				);
				assert.match(
					condition,
					/needs\.changes\.outputs\.run\s*!=\s*'false'/,
					`${workflow} job '${jobId}' must run when changes omits its run output`
				);
			}
		}
	});

	it('keeps desktop-auth required status static, directly failing on backend errors, while preserving scheduled/manual heads runs', () => {
		const content = fs.readFileSync(
			path.join(CATMOS_ROOT, '.github/workflows/desktop-auth.yml'),
			'utf8'
		);
		const lines = content.split(/\r?\n/);

		const extractJobBlock = (jobId: string): string => {
			const startIdx = lines.findIndex((line) => line === `  ${jobId}:`);
			assert.notEqual(startIdx, -1, `Expected job '${jobId}' in desktop-auth.yml`);
			let endIdx = lines.length;
			for (let i = startIdx + 1; i < lines.length; i++) {
				if (/^ {2}[a-zA-Z0-9_-]+:\s*$/.test(lines[i])) {
					endIdx = i;
					break;
				}
			}
			return lines.slice(startIdx + 1, endIdx).join('\n');
		};

		const rustJob = extractJobBlock('rust');
		const rustHeadsJob = extractJobBlock('rust-heads');

		// Pinned required job executes backend tests directly (cannot pass if backend fails).
		assert.doesNotMatch(
			rustJob,
			/continue-on-error:\s*true/,
			'desktop-auth.yml rust job must not swallow backend failures with continue-on-error'
		);
		assert.match(
			rustJob,
			/mode:\s*pinned/,
			'desktop-auth.yml rust job must check out pinned siblings'
		);
		assert.match(rustJob, /PETREL_E2E_REQUIRED:\s*'1'/);
		assert.match(rustJob, /cargo fmt --check/);
		assert.match(rustJob, /cargo clippy --locked --all-targets -- -D warnings/);
		assert.match(rustJob, /cargo test --locked --all-targets/);
		assert.match(
			rustJob,
			/test auth::e2e_tests::desktop_sign_in_through_a_client_assertion_backend \.\.\. ok/
		);
		assert.match(
			rustJob,
			/github\.event_name\s*!=\s*'schedule'/,
			'desktop-auth.yml rust (pinned) job must skip scheduled runs handled by rust-heads'
		);

		// Scheduled and manual sibling main heads job is preserved with its exact name.
		const headsNameMatch = rustHeadsJob.match(/^\s+name:\s*(.+)$/m);
		assert.ok(headsNameMatch, 'desktop-auth.yml rust-heads job must define a name');
		assert.equal(
			headsNameMatch[1].trim().replace(/^['"]|['"]$/g, ''),
			'Desktop backend tests, with sign-in against the Swift OAuth and CAB servers (sibling main heads)'
		);
		assert.doesNotMatch(rustHeadsJob, /^\s+matrix:\s*$/m);
		assert.match(
			rustHeadsJob,
			/mode:\s*heads/,
			'desktop-auth.yml rust-heads job must check out sibling main heads'
		);
		assert.match(
			rustHeadsJob,
			/cargo metadata --locked --format-version 1/,
			'desktop-auth.yml rust-heads job must retain Cargo.lock fallback check'
		);
		const headsIfMatch = rustHeadsJob.match(/^\s+if:\s*(.+)$/m);
		assert.ok(headsIfMatch, 'desktop-auth.yml rust-heads job must define an if: condition');
		assert.match(headsIfMatch[1], /github\.event_name\s*==\s*'schedule'/);
		assert.match(headsIfMatch[1], /github\.event_name\s*==\s*'workflow_dispatch'/);
	});
});
