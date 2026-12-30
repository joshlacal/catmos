/**
 * Verifies macOS Hardened Runtime enforcement, split development/release signing
 * configuration, `src-tauri/sign-and-run.sh`, `scripts/tauri-build.sh`, and
 * `scripts/verify-macos-signing.sh`.
 */
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = fileURLToPath(new URL('..', import.meta.url));
const PLIST_PATH = join(REPO_ROOT, 'src-tauri/Entitlements.plist');
const TAURI_CONF_PATH = join(REPO_ROOT, 'src-tauri/tauri.conf.json');
const TAURI_DEV_CONF_PATH = join(REPO_ROOT, 'src-tauri/tauri.dev.conf.json');
const SIGN_AND_RUN_PATH = join(REPO_ROOT, 'src-tauri/sign-and-run.sh');
const TAURI_BUILD_PATH = join(REPO_ROOT, 'scripts/tauri-build.sh');
const VERIFY_SIGNING_PATH = join(REPO_ROOT, 'scripts/verify-macos-signing.sh');
const PACKAGE_JSON_PATH = join(REPO_ROOT, 'package.json');

describe('macOS Hardened Runtime and split signing configuration', () => {
	it('drops forbidden CS exception entitlements and keeps app-sandbox false', () => {
		const plist = readFileSync(PLIST_PATH, 'utf8');
		assert.match(plist, /<key>com\.apple\.security\.app-sandbox<\/key>\s*<false\/>/);
		assert.doesNotMatch(plist, /com\.apple\.security\.cs\.disable-library-validation/);
		assert.doesNotMatch(plist, /com\.apple\.security\.cs\.allow-unsigned-executable-memory/);
		assert.doesNotMatch(plist, /com\.apple\.security\.cs\.allow-jit/);
		assert.doesNotMatch(plist, /com\.apple\.security\.cs\./);
	});

	it('splits signingIdentity out of tauri.conf.json into tauri.dev.conf.json and updates package.json', () => {
		const conf = JSON.parse(readFileSync(TAURI_CONF_PATH, 'utf8')) as {
			bundle: { macOS: Record<string, unknown> };
		};
		assert.equal(conf.bundle.macOS.entitlements, 'Entitlements.plist');
		assert.equal(conf.bundle.macOS.hardenedRuntime, true);
		assert.equal('signingIdentity' in conf.bundle.macOS, false);

		const devConf = JSON.parse(readFileSync(TAURI_DEV_CONF_PATH, 'utf8')) as {
			bundle: { macOS: Record<string, unknown> };
		};
		assert.equal(devConf.bundle.macOS.signingIdentity, 'Apple Development');
		assert.notEqual(devConf.bundle.macOS.hardenedRuntime, false);

		const pkg = JSON.parse(readFileSync(PACKAGE_JSON_PATH, 'utf8')) as {
			scripts: Record<string, string>;
		};
		assert.equal(pkg.scripts['tauri:dev'], 'tauri dev --config src-tauri/tauri.dev.conf.json');
		assert.equal(pkg.scripts['tauri:build'], 'bash scripts/tauri-build.sh');
	});

	it('passes static verification against checked-in macOS signing config', () => {
		const res = spawnSync(VERIFY_SIGNING_PATH, [], { encoding: 'utf8' });
		assert.equal(res.status, 0, res.stderr);
		assert.match(res.stdout, /OK: validated/);
	});

	it('enforces -o runtime, configurable identity, and fail-closed errors in sign-and-run.sh', () => {
		const temp = mkdtempSync(join(tmpdir(), 'catmos-sign-and-run-'));
		try {
			const mockBin = join(temp, 'bin');
			mkdirSync(mockBin, { recursive: true });
			const argsLog = join(temp, 'codesign-args.log');
			const dummyBinary = join(temp, 'dummy-bin');

			writeFileSync(dummyBinary, '#!/usr/bin/env bash\necho "ran:$*"\n');
			chmodSync(dummyBinary, 0o755);

			const mockCodesign = join(mockBin, 'codesign');
			writeFileSync(
				mockCodesign,
				`#!/usr/bin/env bash
printf '%s\\n' "$@" > "${argsLog}"
if [[ "\${MOCK_CODESIGN_FAIL:-0}" == "1" ]]; then
  echo "mock codesign failure" >&2
  exit 1
fi
exit 0
`
			);
			chmodSync(mockCodesign, 0o755);

			const baseEnv: NodeJS.ProcessEnv = {
				...process.env,
				PATH: `${mockBin}:${process.env.PATH ?? ''}`
			};
			delete baseEnv.APPLE_SIGNING_IDENTITY;
			delete baseEnv.CATMOS_ALLOW_UNSIGNED_DEV_RUN;
			delete baseEnv.CATMOS_SIGN_ONLY;

			// Default fallback to Apple Development with -o runtime.
			const defaultRun = spawnSync(SIGN_AND_RUN_PATH, [dummyBinary, 'hello'], {
				env: baseEnv,
				encoding: 'utf8'
			});
			assert.equal(defaultRun.status, 0, defaultRun.stderr);
			assert.equal(defaultRun.stdout.trim(), 'ran:hello');
			const defaultArgs = readFileSync(argsLog, 'utf8').trim().split('\n');
			assert.deepEqual(defaultArgs, [
				'-s',
				'Apple Development',
				'-f',
				'-o',
				'runtime',
				'--entitlements',
				PLIST_PATH,
				dummyBinary
			]);

			// Custom APPLE_SIGNING_IDENTITY override.
			const customRun = spawnSync(SIGN_AND_RUN_PATH, [dummyBinary], {
				env: { ...baseEnv, APPLE_SIGNING_IDENTITY: 'Developer ID Application: Test (TEAMID)' },
				encoding: 'utf8'
			});
			assert.equal(customRun.status, 0, customRun.stderr);
			const customArgs = readFileSync(argsLog, 'utf8').trim().split('\n');
			assert.equal(customArgs[1], 'Developer ID Application: Test (TEAMID)');

			// Fails loudly by default when codesign fails.
			const failRun = spawnSync(SIGN_AND_RUN_PATH, [dummyBinary, 'should-not-run'], {
				env: { ...baseEnv, MOCK_CODESIGN_FAIL: '1' },
				encoding: 'utf8'
			});
			assert.notEqual(failRun.status, 0);
			assert.equal(failRun.stdout, '');
			assert.match(failRun.stderr, /error: codesign failed/);

			// Continues only when explicit opt-in flag is set.
			const optInRun = spawnSync(SIGN_AND_RUN_PATH, [dummyBinary, 'allowed'], {
				env: { ...baseEnv, MOCK_CODESIGN_FAIL: '1', CATMOS_ALLOW_UNSIGNED_DEV_RUN: '1' },
				encoding: 'utf8'
			});
			assert.equal(optInRun.status, 0, optInRun.stderr);
			assert.equal(optInRun.stdout.trim(), 'ran:allowed');
			assert.match(optInRun.stderr, /CATMOS_ALLOW_UNSIGNED_DEV_RUN=1/);
		} finally {
			rmSync(temp, { recursive: true, force: true });
		}
	});

	it('requires a release APPLE_SIGNING_IDENTITY for macOS production builds in tauri-build.sh', () => {
		const temp = mkdtempSync(join(tmpdir(), 'catmos-tauri-build-'));
		try {
			const mockBin = join(temp, 'bin');
			mkdirSync(mockBin, { recursive: true });

			writeFileSync(join(mockBin, 'uname'), '#!/usr/bin/env bash\necho Darwin\n');
			chmodSync(join(mockBin, 'uname'), 0o755);

			writeFileSync(join(mockBin, 'tauri'), '#!/usr/bin/env bash\necho "tauri:$*"\n');
			chmodSync(join(mockBin, 'tauri'), 0o755);

			const baseEnv: NodeJS.ProcessEnv = {
				...process.env,
				PATH: `${mockBin}:${process.env.PATH ?? ''}`
			};
			delete baseEnv.APPLE_SIGNING_IDENTITY;

			// Missing identity fails.
			const missing = spawnSync(TAURI_BUILD_PATH, [], { env: baseEnv, encoding: 'utf8' });
			assert.notEqual(missing.status, 0);
			assert.match(missing.stderr, /APPLE_SIGNING_IDENTITY must be set/);

			// Ad-hoc identity fails.
			const adhoc = spawnSync(TAURI_BUILD_PATH, [], {
				env: { ...baseEnv, APPLE_SIGNING_IDENTITY: '-' },
				encoding: 'utf8'
			});
			assert.notEqual(adhoc.status, 0);
			assert.match(adhoc.stderr, /not a release signing identity/);

			// Apple Development identity fails.
			const devId = spawnSync(TAURI_BUILD_PATH, [], {
				env: { ...baseEnv, APPLE_SIGNING_IDENTITY: 'Apple Development' },
				encoding: 'utf8'
			});
			assert.notEqual(devId.status, 0);
			assert.match(devId.stderr, /not a release signing identity/);

			// Developer ID Application identity succeeds and forwards arguments.
			const release = spawnSync(TAURI_BUILD_PATH, ['--bundles', 'app'], {
				env: {
					...baseEnv,
					APPLE_SIGNING_IDENTITY: 'Developer ID Application: Catbird Inc. (TEAMID)'
				},
				encoding: 'utf8'
			});
			assert.equal(release.status, 0, release.stderr);
			assert.equal(release.stdout.trim(), 'tauri:build --bundles app');
		} finally {
			rmSync(temp, { recursive: true, force: true });
		}
	});

	it('detects missing Hardened Runtime or forbidden entitlements in verify-macos-signing.sh', () => {
		const temp = mkdtempSync(join(tmpdir(), 'catmos-verify-signing-'));
		try {
			const mockBin = join(temp, 'bin');
			mkdirSync(mockBin, { recursive: true });
			const dummyBinary = join(temp, 'Catbird Chat');
			writeFileSync(dummyBinary, 'binary');

			const cleanPlist = readFileSync(PLIST_PATH, 'utf8');
			const badPlist = cleanPlist.replace(
				'</dict>',
				'    <key>com.apple.security.cs.disable-library-validation</key>\n    <true/>\n</dict>'
			);
			const badPlistPath = join(temp, 'BadEntitlements.plist');
			writeFileSync(badPlistPath, badPlist);

			// Static check fails when a forbidden entitlement is present in the plist.
			const badStatic = spawnSync(VERIFY_SIGNING_PATH, ['--plist', badPlistPath], {
				encoding: 'utf8'
			});
			assert.notEqual(badStatic.status, 0);
			assert.match(badStatic.stderr, /com\.apple\.security\.cs\.disable-library-validation/);

			const mockCodesign = join(mockBin, 'codesign');
			writeFileSync(
				mockCodesign,
				`#!/usr/bin/env bash
if [[ "$1" == "-dvv" ]]; then
  echo "Executable=$2" >&2
  echo "CodeDirectory v=20500 size=100 flags=\${MOCK_FLAGS} hashes=1+7" >&2
  exit 0
fi
if [[ "$1" == "-d" && "$2" == "--entitlements" ]]; then
  echo "Executable=$4" >&2
  cat "\${MOCK_ENTITLEMENTS_FILE}"
  exit 0
fi
exit 1
`
			);
			chmodSync(mockCodesign, 0o755);

			const env = {
				...process.env,
				PATH: `${mockBin}:${process.env.PATH ?? ''}`
			};

			// Passes when runtime flag is present and embedded entitlements are clean.
			const pass = spawnSync(VERIFY_SIGNING_PATH, ['--binary', dummyBinary], {
				env: {
					...env,
					MOCK_FLAGS: '0x10000(runtime)',
					MOCK_ENTITLEMENTS_FILE: PLIST_PATH
				},
				encoding: 'utf8'
			});
			assert.equal(pass.status, 0, pass.stderr);
			assert.match(pass.stdout, /OK: verified Hardened Runtime and entitlements/);

			// Fails when runtime flag is missing.
			const noRuntime = spawnSync(VERIFY_SIGNING_PATH, ['--binary', dummyBinary], {
				env: {
					...env,
					MOCK_FLAGS: '0x2(adhoc)',
					MOCK_ENTITLEMENTS_FILE: PLIST_PATH
				},
				encoding: 'utf8'
			});
			assert.notEqual(noRuntime.status, 0);
			assert.match(noRuntime.stderr, /Hardened Runtime \('runtime' flag\) is missing/);

			// Fails when embedded entitlements include a forbidden CS exception.
			const badEmbedded = spawnSync(VERIFY_SIGNING_PATH, ['--binary', dummyBinary], {
				env: {
					...env,
					MOCK_FLAGS: '0x10002(adhoc,runtime)',
					MOCK_ENTITLEMENTS_FILE: badPlistPath
				},
				encoding: 'utf8'
			});
			assert.notEqual(badEmbedded.status, 0);
			assert.match(badEmbedded.stderr, /forbidden CS exception keys/);
		} finally {
			rmSync(temp, { recursive: true, force: true });
		}
	});
});
