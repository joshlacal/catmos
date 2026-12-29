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

function withSingleChangedPathRepo(
	changedPath: string,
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

		const fullTarget = path.join(tmpRoot, changedPath);
		fs.mkdirSync(path.dirname(fullTarget), { recursive: true });
		fs.writeFileSync(fullTarget, `changed ${changedPath}\n`);
		git('add', changedPath);
		git('commit', '-m', `touch ${changedPath}`);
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
			withSingleChangedPathRepo(row.changedPath, ({ repoDir, baseSha, headSha }) => {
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

	it('fails open on path detector failure or missing output for required checks', () => {
		const requiredJobs: Array<{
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
			}
		];

		for (const { workflow, jobId, expectedNamePrefix } of requiredJobs) {
			const lines = fs
				.readFileSync(path.join(CATMOS_ROOT, '.github/workflows', workflow), 'utf8')
				.split(/\r?\n/);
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

			assert.ok(
				jobBlock.includes(`name: ${expectedNamePrefix}`),
				`${workflow} job '${jobId}' must preserve protected check name '${expectedNamePrefix}'`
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
});
