import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');
const WEB_DEPLOY_WORKFLOW = path.join(CATMOS_ROOT, '.github/workflows/web-deploy-production.yml');
const TAURI_RELEASE_WORKFLOW = path.join(CATMOS_ROOT, '.github/workflows/tauri-release.yml');
const WEB_CD_WORKFLOW = path.join(CATMOS_ROOT, '.github/workflows/web-cd.yml');
const VERIFY_SCRIPT = path.join(CATMOS_ROOT, 'scripts/verify-qualified-inputs.py');
const WASM_HEADER = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);

/**
 * Extracts the `run: |` bash block from the `id: validate` step in a workflow YAML file.
 */
function extractValidateStepScript(workflowPath: string): string {
	const lines = fs.readFileSync(workflowPath, 'utf8').split(/\r?\n/);
	const validateIndex = lines.findIndex((line) => /^\s*-\s+id:\s+validate\s*$/.test(line));
	assert.notEqual(validateIndex, -1, `Expected '- id: validate' step in ${workflowPath}`);

	let runLineIndex = -1;
	for (let i = validateIndex + 1; i < lines.length; i++) {
		if (/^\s*-\s+(id|name|uses):/.test(lines[i])) {
			break;
		}
		if (/^\s*run:\s*\|\s*$/.test(lines[i])) {
			runLineIndex = i;
			break;
		}
	}
	assert.notEqual(runLineIndex, -1, `Expected 'run: |' inside validate step in ${workflowPath}`);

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

interface TestRepoFixture {
	tmpRoot: string;
	bareRepoUrl: string;
	mainCommit: string;
	developCommit: string;
	annotatedTagObject: string;
}

function createGitRemoteFixture(): TestRepoFixture {
	const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-dispatch-test-'));
	const workDir = path.join(tmpRoot, 'work');
	const bareDir = path.join(tmpRoot, 'remote.git');
	fs.mkdirSync(workDir, { recursive: true });

	const gitEnv = {
		...process.env,
		GIT_AUTHOR_NAME: 'Test',
		GIT_AUTHOR_EMAIL: 'test@example.com',
		GIT_COMMITTER_NAME: 'Test',
		GIT_COMMITTER_EMAIL: 'test@example.com'
	};

	const git = (cwd: string, ...args: string[]) =>
		execFileSync('git', args, { cwd, env: gitEnv, encoding: 'utf8' }).trim();

	git(tmpRoot, 'init', '--bare', bareDir);
	git(workDir, 'init', '-b', 'main');
	fs.writeFileSync(path.join(workDir, 'README.md'), 'main commit\n');
	git(workDir, 'add', 'README.md');
	git(workDir, 'commit', '-m', 'main commit');
	const mainCommit = git(workDir, 'rev-parse', 'HEAD');

	// Lightweight tag and annotated tag both pointing to mainCommit.
	git(workDir, 'tag', 'v0.2.0', mainCommit);
	git(workDir, 'tag', '-a', 'v0.3.0', '-m', 'annotated release v0.3.0', mainCommit);
	const annotatedTagObject = git(workDir, 'rev-parse', 'refs/tags/v0.3.0');
	assert.notEqual(annotatedTagObject, mainCommit);

	// Moving branch `develop` at a distinct commit.
	git(workDir, 'checkout', '-b', 'develop');
	fs.writeFileSync(path.join(workDir, 'README.md'), 'develop commit\n');
	git(workDir, 'add', 'README.md');
	git(workDir, 'commit', '-m', 'develop commit');
	const developCommit = git(workDir, 'rev-parse', 'HEAD');
	assert.notEqual(developCommit, mainCommit);

	// Ambiguous name `release-1.0`: branch points to developCommit, tag points to mainCommit.
	git(workDir, 'branch', 'release-1.0', developCommit);
	git(workDir, 'tag', 'release-1.0', mainCommit);

	git(workDir, 'remote', 'add', 'origin', bareDir);
	git(
		workDir,
		'push',
		'origin',
		'refs/heads/main',
		'refs/heads/develop',
		'refs/heads/release-1.0',
		'--tags'
	);

	return {
		tmpRoot,
		bareRepoUrl: `file://${bareDir}`,
		mainCommit,
		developCommit,
		annotatedTagObject
	};
}

function runValidator(
	script: string,
	envOverrides: Record<string, string>
): { status: number | null; stdout: string; stderr: string; outputs: Record<string, string> } {
	const outDir = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-dispatch-out-'));
	const outputFile = path.join(outDir, 'github_output');
	fs.writeFileSync(outputFile, '');
	try {
		const res = spawnSync('bash', ['-c', script], {
			env: {
				PATH: process.env.PATH ?? '/usr/bin:/bin',
				GITHUB_OUTPUT: outputFile,
				...envOverrides
			},
			encoding: 'utf8'
		});
		const outputs: Record<string, string> = {};
		for (const line of fs.readFileSync(outputFile, 'utf8').split(/\r?\n/)) {
			const idx = line.indexOf('=');
			if (idx > 0) {
				outputs[line.slice(0, idx)] = line.slice(idx + 1);
			}
		}
		return {
			status: res.status,
			stdout: res.stdout ?? '',
			stderr: res.stderr ?? '',
			outputs
		};
	} finally {
		fs.rmSync(outDir, { recursive: true, force: true });
	}
}

describe('manual dispatch ref validation and checkout pinning', () => {
	const workflows: Array<{ name: string; path: string; baseEnv: Record<string, string> }> = [
		{
			name: 'web-deploy-production.yml',
			path: WEB_DEPLOY_WORKFLOW,
			baseEnv: {
				CONFIRM_PRODUCTION: 'deploy-production',
				WASM_MANIFEST: ''
			}
		},
		{
			name: 'tauri-release.yml',
			path: TAURI_RELEASE_WORKFLOW,
			baseEnv: {
				CONFIRM_RELEASE: 'publish-release',
				INPUT_RELEASE_TAG: 'v0.2.0',
				DRAFT_RELEASE_ID: '',
				WASM_MANIFEST: ''
			}
		}
	];

	for (const wf of workflows) {
		describe(wf.name, () => {
			const script = extractValidateStepScript(wf.path);

			it('rejects bare branches, refs/heads/*, HEAD, short SHAs, and unknown tags', () => {
				const fixture = createGitRemoteFixture();
				try {
					const rejectedRefs = [
						'',
						'develop',
						'main',
						'refs/heads/develop',
						'refs/heads/main',
						'refs/remotes/origin/main',
						'refs/pull/78/head',
						'HEAD',
						fixture.mainCommit.slice(0, 12),
						'v9.9.9',
						'refs/tags/v9.9.9',
						'refs/tags/',
						'*'
					];

					for (const badRef of rejectedRefs) {
						const res = runValidator(script, {
							...wf.baseEnv,
							DISPATCH_REMOTE_URL: fixture.bareRepoUrl,
							INPUT_REF: badRef
						});
						assert.notEqual(
							res.status,
							0,
							`Expected ${wf.name} validator to reject ref '${badRef}'`
						);
						assert.equal(res.outputs.resolved_sha, undefined);
					}
				} finally {
					fs.rmSync(fixture.tmpRoot, { recursive: true, force: true });
				}
			});

			it('accepts full 40-char commit SHAs and explicitly resolved tags, peeling annotated tags', () => {
				const fixture = createGitRemoteFixture();
				try {
					// Full 40-char commit SHA (lowercase and uppercase normalized to lowercase).
					for (const shaInput of [fixture.mainCommit, fixture.mainCommit.toUpperCase()]) {
						const res = runValidator(script, {
							...wf.baseEnv,
							DISPATCH_REMOTE_URL: fixture.bareRepoUrl,
							INPUT_REF: shaInput
						});
						assert.equal(res.status, 0, res.stdout + res.stderr);
						assert.equal(res.outputs.resolved_sha, fixture.mainCommit);
					}

					// Lightweight tag (bare and refs/tags/ form).
					for (const tagInput of ['v0.2.0', 'refs/tags/v0.2.0']) {
						const res = runValidator(script, {
							...wf.baseEnv,
							DISPATCH_REMOTE_URL: fixture.bareRepoUrl,
							INPUT_REF: tagInput
						});
						assert.equal(res.status, 0, res.stdout + res.stderr);
						assert.equal(res.outputs.resolved_sha, fixture.mainCommit);
					}

					// Annotated tag (bare and refs/tags/ form) must peel to the target commit, not the tag object.
					for (const tagInput of ['v0.3.0', 'refs/tags/v0.3.0']) {
						const res = runValidator(script, {
							...wf.baseEnv,
							DISPATCH_REMOTE_URL: fixture.bareRepoUrl,
							INPUT_REF: tagInput
						});
						assert.equal(res.status, 0, res.stdout + res.stderr);
						assert.equal(res.outputs.resolved_sha, fixture.mainCommit);
						assert.notEqual(res.outputs.resolved_sha, fixture.annotatedTagObject);
					}

					// When both a branch and a tag share a name, resolution must pin the tag commit, never the branch.
					const collisionRes = runValidator(script, {
						...wf.baseEnv,
						DISPATCH_REMOTE_URL: fixture.bareRepoUrl,
						INPUT_REF: 'release-1.0'
					});
					assert.equal(collisionRes.status, 0, collisionRes.stdout + collisionRes.stderr);
					assert.equal(collisionRes.outputs.resolved_sha, fixture.mainCommit);
					assert.notEqual(collisionRes.outputs.resolved_sha, fixture.developCommit);
				} finally {
					fs.rmSync(fixture.tmpRoot, { recursive: true, force: true });
				}
			});

			it('pins actions/checkout to steps.validate.outputs.resolved_sha and keeps verification strict', () => {
				const content = fs.readFileSync(wf.path, 'utf8');
				assert.ok(
					content.includes('ref: ${{ steps.validate.outputs.resolved_sha }}'),
					`${wf.name} must pin checkout to steps.validate.outputs.resolved_sha`
				);
				assert.equal(
					content.includes('ref: ${{ inputs.ref }}'),
					false,
					`${wf.name} must not pass raw inputs.ref to actions/checkout`
				);
				assert.equal(content.includes('--allow-rebuilt-wasm'), false);
				assert.equal(content.includes('linux-build-smoke'), false);
			});
		});
	}

	it('keeps web-cd.yml aligned with #129 linux-build-smoke mode and enforces production/host-independent checks', () => {
		const webCd = fs.readFileSync(WEB_CD_WORKFLOW, 'utf8');
		assert.ok(
			webCd.includes('python3 scripts/verify-qualified-inputs.py --mode linux-build-smoke')
		);
		assert.equal(webCd.includes('--allow-rebuilt-wasm'), false);

		// CLI refuses --allow-rebuilt-wasm and refuses --mode linux-build-smoke when CATMOS_PRODUCTION_BUILD=1.
		const legacyFlag = spawnSync('python3', [VERIFY_SCRIPT, '--allow-rebuilt-wasm'], {
			env: { ...process.env, CATMOS_PRODUCTION_BUILD: '1' },
			encoding: 'utf8'
		});
		assert.notEqual(legacyFlag.status, 0);

		const prodSmoke = spawnSync('python3', [VERIFY_SCRIPT, '--mode', 'linux-build-smoke'], {
			env: { ...process.env, CATMOS_PRODUCTION_BUILD: '1' },
			encoding: 'utf8'
		});
		assert.notEqual(prodSmoke.status, 0);
		assert.match(prodSmoke.stderr, /forbidden when CATMOS_PRODUCTION_BUILD=1/);

		// Verify host-independent WASM package files are still strictly checked in linux-build-smoke mode.
		const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-verify-smoke-'));
		try {
			const catmosDir = path.join(tmpRoot, 'catmos');
			const pkgDir = path.join(tmpRoot, 'catbird-mls-web', 'pkg');
			fs.mkdirSync(path.join(catmosDir, 'src-tauri'), { recursive: true });
			fs.mkdirSync(path.join(catmosDir, 'src', 'lib', 'types'), { recursive: true });
			fs.mkdirSync(pkgDir, { recursive: true });

			const files: Record<string, Buffer> = {
				'src-tauri/Cargo.lock': Buffer.from('# Cargo.lock\n'),
				'package-lock.json': Buffer.from('{"name":"catmos"}\n'),
				'../catbird-mls-web/pkg/catbird_mls_web.d.ts': Buffer.from('export class Client {}\n'),
				'../catbird-mls-web/pkg/catbird_mls_web.js': Buffer.from('export class Client {}\n'),
				'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm': Buffer.concat([
					WASM_HEADER,
					Buffer.from([0x01, 0x02])
				]),
				'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts': Buffer.from(
					'export const memory: WebAssembly.Memory;\n'
				),
				'../catbird-mls-web/pkg/package.json': Buffer.from('{"name":"catbird-mls-web"}\n')
			};
			const sha256: Record<string, string> = {};
			for (const [rel, buf] of Object.entries(files)) {
				fs.writeFileSync(path.resolve(catmosDir, rel), buf);
				sha256[rel] = crypto.createHash('sha256').update(buf).digest('hex');
			}
			fs.writeFileSync(
				path.join(catmosDir, 'src/lib/types/catbird-mls-web.d.ts'),
				files['../catbird-mls-web/pkg/catbird_mls_web.d.ts']
			);

			// Rebuilt .wasm with valid header passes linux-build-smoke.
			fs.writeFileSync(
				path.resolve(catmosDir, '../catbird-mls-web/pkg/catbird_mls_web_bg.wasm'),
				Buffer.concat([WASM_HEADER, Buffer.from([0x09, 0x0a])])
			);
			const pyCode = [
				'import importlib.util, json, sys',
				'from pathlib import Path',
				'spec = importlib.util.spec_from_file_location("vqi", sys.argv[1])',
				'mod = importlib.util.module_from_spec(spec)',
				'spec.loader.exec_module(mod)',
				'mod.verify_artifacts(Path(sys.argv[2]), json.loads(sys.argv[3]), mode="linux-build-smoke")'
			].join('\n');
			execFileSync(
				'python3',
				['-B', '-c', pyCode, VERIFY_SCRIPT, catmosDir, JSON.stringify({ sha256 })],
				{ encoding: 'utf8' }
			);

			// Tampering with host-independent .d.ts must fail even in linux-build-smoke.
			fs.writeFileSync(
				path.resolve(catmosDir, '../catbird-mls-web/pkg/catbird_mls_web.d.ts'),
				Buffer.from('export class Tampered {}\n')
			);
			assert.throws(
				() =>
					execFileSync(
						'python3',
						['-B', '-c', pyCode, VERIFY_SCRIPT, catmosDir, JSON.stringify({ sha256 })],
						{ encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }
					),
				/differs from the qualified artifact/
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});
});
