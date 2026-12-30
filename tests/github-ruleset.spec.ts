/**
 * Verifies that `.github/rulesets/main.json` enforces all required GitHub Actions
 * checks on `refs/heads/main`, stays aligned with `.github/workflows/*.yml`, and that
 * `scripts/github-ruleset.sh` detects drift and idempotently applies rulesets while
 * removing superseded classic branch protection.
 */
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = fileURLToPath(new URL('..', import.meta.url));
const RULESET_PATH = join(REPO_ROOT, '.github/rulesets/main.json');
const SCRIPT_PATH = join(REPO_ROOT, 'scripts/github-ruleset.sh');

interface StatusCheck {
	context: string;
	integration_id: number;
}

interface Ruleset {
	name: string;
	target: string;
	enforcement: string;
	bypass_actors: unknown[];
	conditions: {
		ref_name: {
			include: string[];
			exclude: string[];
		};
	};
	rules: Array<{
		type: string;
		parameters?: {
			required_approving_review_count?: number;
			required_status_checks?: StatusCheck[];
		};
	}>;
}

const MOCK_GH_SCRIPT = `#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

state_dir = Path(os.environ["MOCK_GH_STATE"])
log_file = state_dir / "calls.log"
rulesets_file = state_dir / "rulesets.json"
classic_file = state_dir / "classic.json"

args = sys.argv[1:]
if not args or args[0] != "api":
    sys.exit("mock gh only supports 'gh api'")

method = "GET"
input_file = None
endpoint = None
i = 1
while i < len(args):
    a = args[i]
    if a == "--method":
        method = args[i + 1].upper()
        i += 2
    elif a == "--input":
        input_file = args[i + 1]
        i += 2
    elif a in ("-H", "--header"):
        i += 2
    elif not a.startswith("-"):
        endpoint = a
        i += 1
    else:
        i += 1

with log_file.open("a", encoding="utf-8") as fh:
    fh.write(f"{method} {endpoint}\\n")

rulesets = json.loads(rulesets_file.read_text()) if rulesets_file.exists() else {}

if endpoint.endswith("/rulesets") and method == "GET":
    summary = [
        {"id": int(rid), "name": r["name"], "target": r["target"], "enforcement": r["enforcement"]}
        for rid, r in rulesets.items()
    ]
    print(json.dumps(summary))
    sys.exit(0)

if endpoint.endswith("/rulesets") and method == "POST":
    payload = json.loads(Path(input_file).read_text())
    new_id = max((int(k) for k in rulesets), default=200) + 1
    payload["id"] = new_id
    rulesets[str(new_id)] = payload
    rulesets_file.write_text(json.dumps(rulesets))
    print(json.dumps(payload))
    sys.exit(0)

if "/rulesets/" in endpoint:
    rid = endpoint.rsplit("/", 1)[-1]
    if method == "GET":
        if rid not in rulesets:
            print("gh: Not Found (HTTP 404)", file=sys.stderr)
            sys.exit(1)
        print(json.dumps(rulesets[rid]))
        sys.exit(0)
    if method == "PUT":
        payload = json.loads(Path(input_file).read_text())
        payload["id"] = int(rid)
        rulesets[rid] = payload
        rulesets_file.write_text(json.dumps(rulesets))
        print(json.dumps(payload))
        sys.exit(0)

if endpoint.endswith("/branches/main/protection"):
    if method == "GET":
        if classic_file.exists():
            print(classic_file.read_text())
            sys.exit(0)
        print("gh: Branch not protected (HTTP 404)", file=sys.stderr)
        sys.exit(1)
    if method == "DELETE":
        if classic_file.exists():
            classic_file.unlink()
            sys.exit(0)
        print("gh: Branch not protected (HTTP 404)", file=sys.stderr)
        sys.exit(1)

print(f"mock gh unhandled: {method} {endpoint}", file=sys.stderr)
sys.exit(1)
`;

describe('GitHub repository ruleset for main', () => {
	const ruleset = JSON.parse(readFileSync(RULESET_PATH, 'utf8')) as Ruleset;

	it('targets refs/heads/main with active enforcement, zero bypass actors, and required CI checks', () => {
		assert.equal(ruleset.target, 'branch');
		assert.equal(ruleset.enforcement, 'active');
		assert.deepEqual(ruleset.bypass_actors, []);
		assert.deepEqual(ruleset.conditions.ref_name.include, ['refs/heads/main']);

		const ruleTypes = ruleset.rules.map((r) => r.type).sort();
		assert.deepEqual(ruleTypes, [
			'deletion',
			'non_fast_forward',
			'pull_request',
			'required_status_checks'
		]);

		const prRule = ruleset.rules.find((r) => r.type === 'pull_request');
		assert.equal(prRule?.parameters?.required_approving_review_count, 0);

		const statusRule = ruleset.rules.find((r) => r.type === 'required_status_checks');
		assert.deepEqual(statusRule?.parameters?.required_status_checks, [
			{
				context: 'Desktop backend tests, with sign-in against the Swift OAuth and CAB servers',
				integration_id: 15368
			},
			{
				context: 'SvelteKit check and Node tests',
				integration_id: 15368
			},
			{
				context: 'Production frontend bundle',
				integration_id: 15368
			},
			{
				context: 'Playwright E2E (demo harness, a11y, and production preview)',
				integration_id: 15368
			},
			{
				context: 'macOS compile check',
				integration_id: 15368
			},
			{
				context: 'Windows compile check',
				integration_id: 15368
			},
			{
				context: 'Android compile check (aarch64-linux-android)',
				integration_id: 15368
			}
		]);
	});

	it('passes audit-local against checked-in workflows and detects workflow job drift', () => {
		const out = execFileSync(SCRIPT_PATH, ['audit-local'], { encoding: 'utf8' });
		assert.match(
			out,
			/Desktop backend tests, with sign-in against the Swift OAuth and CAB servers/
		);
		assert.match(out, /SvelteKit check and Node tests/);
		assert.match(out, /Production frontend bundle/);
		assert.match(out, /Playwright E2E \(demo harness, a11y, and production preview\)/);
		assert.match(out, /macOS compile check/);
		assert.match(out, /Windows compile check/);
		assert.match(out, /Android compile check \(aarch64-linux-android\)/);

		const temp = mkdtempSync(join(tmpdir(), 'catmos-ruleset-local-'));
		try {
			const drifted = structuredClone(ruleset);
			const statusRule = drifted.rules.find((r) => r.type === 'required_status_checks');
			statusRule!.parameters!.required_status_checks![0].context = 'Renamed workflow check';
			const driftedPath = join(temp, 'drifted.json');
			writeFileSync(driftedPath, JSON.stringify(drifted));

			const res = spawnSync(SCRIPT_PATH, ['audit-local', '--ruleset', driftedPath], {
				encoding: 'utf8'
			});
			assert.notEqual(res.status, 0);
			assert.match(res.stderr, /DRIFT:/);
		} finally {
			rmSync(temp, { recursive: true, force: true });
		}
	});

	it('idempotently creates/updates the ruleset, removes classic branch protection, and audits drift', () => {
		const temp = mkdtempSync(join(tmpdir(), 'catmos-ruleset-live-'));
		try {
			const mockBin = join(temp, 'bin');
			const stateDir = join(temp, 'state');
			execFileSync('mkdir', ['-p', mockBin, stateDir]);

			const mockGh = join(mockBin, 'gh');
			writeFileSync(mockGh, MOCK_GH_SCRIPT);
			chmodSync(mockGh, 0o755);

			const env = {
				...process.env,
				PATH: `${mockBin}:${process.env.PATH ?? ''}`,
				MOCK_GH_STATE: stateDir
			};

			// Seed classic branch protection to simulate existing catmos main state.
			const classicFile = join(stateDir, 'classic.json');
			writeFileSync(classicFile, JSON.stringify({ enabled: true }));

			// Initial audit fails because ruleset is missing.
			const initialAudit = spawnSync(SCRIPT_PATH, ['audit', '--repo', 'joshlacal/catmos'], {
				env,
				encoding: 'utf8'
			});
			assert.notEqual(initialAudit.status, 0);

			// Dry-run previews POST and DELETE without mutating state.
			const dryRun = spawnSync(SCRIPT_PATH, ['apply', '--dry-run', '--repo', 'joshlacal/catmos'], {
				env,
				encoding: 'utf8'
			});
			assert.equal(dryRun.status, 0);
			assert.match(
				dryRun.stdout,
				/\[dry-run\] gh api --method POST repos\/joshlacal\/catmos\/rulesets/
			);
			assert.match(
				dryRun.stdout,
				/\[dry-run\] gh api --method DELETE repos\/joshlacal\/catmos\/branches\/main\/protection/
			);
			assert.equal(existsSync(classicFile), true);

			// Apply creates ruleset, deletes classic branch protection, and passes post-apply audit.
			const firstApply = spawnSync(SCRIPT_PATH, ['apply', '--repo', 'joshlacal/catmos'], {
				env,
				encoding: 'utf8'
			});
			assert.equal(firstApply.status, 0, firstApply.stderr);
			assert.equal(existsSync(classicFile), false);

			// Audit passes with exit 0.
			const cleanAudit = spawnSync(SCRIPT_PATH, ['audit', '--repo', 'joshlacal/catmos'], {
				env,
				encoding: 'utf8'
			});
			assert.equal(cleanAudit.status, 0, cleanAudit.stderr);

			// Second apply is idempotent (PUT instead of POST).
			const callsLog = join(stateDir, 'calls.log');
			writeFileSync(callsLog, '');
			const secondApply = spawnSync(SCRIPT_PATH, ['apply', '--repo', 'joshlacal/catmos'], {
				env,
				encoding: 'utf8'
			});
			assert.equal(secondApply.status, 0, secondApply.stderr);
			assert.match(
				readFileSync(callsLog, 'utf8'),
				/^PUT repos\/joshlacal\/catmos\/rulesets\/201$/m
			);

			// Reintroducing classic branch protection is flagged as drift.
			writeFileSync(classicFile, JSON.stringify({ enabled: true }));
			const classicDrift = spawnSync(SCRIPT_PATH, ['audit', '--repo', 'joshlacal/catmos'], {
				env,
				encoding: 'utf8'
			});
			assert.notEqual(classicDrift.status, 0);
			assert.match(classicDrift.stderr, /classic branch protection is still enabled/);
		} finally {
			rmSync(temp, { recursive: true, force: true });
		}
	});
});
