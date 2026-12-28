import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');
const VERIFY_SCRIPT = path.join(CATMOS_ROOT, 'scripts/verify-qualified-inputs.py');
const WASM_HEADER = Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);

function sha256Hex(content: Buffer | string): string {
	return crypto.createHash('sha256').update(content).digest('hex');
}

function createFixtureWorkspace() {
	const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-verify-inputs-'));
	const catmosDir = path.join(tmpRoot, 'catmos');
	const pkgDir = path.join(tmpRoot, 'catbird-mls-web', 'pkg');
	fs.mkdirSync(path.join(catmosDir, 'src-tauri'), { recursive: true });
	fs.mkdirSync(path.join(catmosDir, 'src', 'lib', 'types'), { recursive: true });
	fs.mkdirSync(pkgDir, { recursive: true });

	const files: Record<string, Buffer> = {
		'src-tauri/Cargo.lock': Buffer.from('# Cargo.lock\nversion = 4\n'),
		'package-lock.json': Buffer.from('{"name":"catmos","lockfileVersion":3}\n'),
		'../catbird-mls-web/pkg/catbird_mls_web.d.ts': Buffer.from('export class WasmMlsClient {}\n'),
		'../catbird-mls-web/pkg/catbird_mls_web.js': Buffer.from('export class WasmMlsClient {}\n'),
		'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm': Buffer.concat([
			WASM_HEADER,
			Buffer.from([0x01, 0x04, 0x01, 0x60])
		]),
		'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts': Buffer.from(
			'export const memory: WebAssembly.Memory;\n'
		),
		'../catbird-mls-web/pkg/package.json': Buffer.from(
			'{"name":"catbird-mls-web","version":"0.1.0"}\n'
		)
	};

	const sha256: Record<string, string> = {};
	for (const [relative, content] of Object.entries(files)) {
		const target = path.resolve(catmosDir, relative);
		fs.writeFileSync(target, content);
		sha256[relative] = sha256Hex(content);
	}

	fs.writeFileSync(
		path.join(catmosDir, 'src/lib/types/catbird-mls-web.d.ts'),
		files['../catbird-mls-web/pkg/catbird_mls_web.d.ts']
	);

	return { tmpRoot, catmosDir, pins: { sha256 } };
}

function runVerifyArtifacts(
	catmosDir: string,
	pins: { sha256: Record<string, string> },
	mode: string
) {
	const pyCode = [
		'import importlib.util, json, sys',
		'from pathlib import Path',
		'spec = importlib.util.spec_from_file_location("verify_qualified_inputs", sys.argv[1])',
		'mod = importlib.util.module_from_spec(spec)',
		'spec.loader.exec_module(mod)',
		'res = mod.verify_artifacts(Path(sys.argv[2]), json.loads(sys.argv[3]), mode=sys.argv[4])',
		'print(json.dumps(res))'
	].join('\n');

	return execFileSync(
		'python3',
		['-B', '-c', pyCode, VERIFY_SCRIPT, catmosDir, JSON.stringify(pins), mode],
		{
			encoding: 'utf8',
			stdio: ['ignore', 'pipe', 'pipe']
		}
	);
}

describe('scripts/verify-qualified-inputs.py artifact verification modes', () => {
	it('enforces exact SHA-256 digests for all artifacts in default strict mode', () => {
		const { tmpRoot, catmosDir, pins } = createFixtureWorkspace();
		try {
			const out = runVerifyArtifacts(catmosDir, pins, 'strict');
			assert.deepEqual(JSON.parse(out), {});

			// Mutating the compiled WASM binary must fail strict qualification even with a valid WASM header.
			fs.writeFileSync(
				path.resolve(catmosDir, '../catbird-mls-web/pkg/catbird_mls_web_bg.wasm'),
				Buffer.concat([WASM_HEADER, Buffer.from([0xff, 0x00])])
			);
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'strict'),
				/catbird_mls_web_bg\.wasm differs from the qualified artifact/
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});

	it('allows cross-host compiled .wasm binary in linux-build-smoke mode while verifying all host-independent digests', () => {
		const { tmpRoot, catmosDir, pins } = createFixtureWorkspace();
		try {
			const rebuiltWasm = Buffer.concat([WASM_HEADER, Buffer.from([0x02, 0x03, 0x04])]);
			fs.writeFileSync(
				path.resolve(catmosDir, '../catbird-mls-web/pkg/catbird_mls_web_bg.wasm'),
				rebuiltWasm
			);

			const out = runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke');
			assert.deepEqual(JSON.parse(out), {
				'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm': sha256Hex(rebuiltWasm)
			});

			// Non-empty non-WASM payload for .wasm must still fail.
			fs.writeFileSync(
				path.resolve(catmosDir, '../catbird-mls-web/pkg/catbird_mls_web_bg.wasm'),
				Buffer.from('not-a-wasm-binary')
			);
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
				/is not a valid WebAssembly v1 binary/
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});

	it('rejects modified host-independent WASM package files even in linux-build-smoke mode', () => {
		const hostIndependentPkgFiles = [
			'../catbird-mls-web/pkg/catbird_mls_web.d.ts',
			'../catbird-mls-web/pkg/catbird_mls_web.js',
			'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts',
			'../catbird-mls-web/pkg/package.json'
		];

		for (const relative of hostIndependentPkgFiles) {
			const { tmpRoot, catmosDir, pins } = createFixtureWorkspace();
			try {
				fs.writeFileSync(path.resolve(catmosDir, relative), Buffer.from('tampered-but-nonempty\n'));
				assert.throws(
					() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
					/differs from the qualified artifact/,
					`expected ${relative} tampering to fail in linux-build-smoke mode`
				);
			} finally {
				fs.rmSync(tmpRoot, { recursive: true, force: true });
			}
		}
	});

	it('keeps release entrypoints strict and distinguishes the Linux CI smoke check', () => {
		const pkg = JSON.parse(fs.readFileSync(path.join(CATMOS_ROOT, 'package.json'), 'utf8')) as {
			scripts?: Record<string, string>;
		};
		assert.equal(pkg.scripts?.['verify:inputs'], 'python3 scripts/verify-qualified-inputs.py');

		const deployScript = fs.readFileSync(path.join(CATMOS_ROOT, 'deploy-web.sh'), 'utf8');
		assert.equal(deployScript.includes('linux-build-smoke'), false);
		assert.equal(deployScript.includes('--no-wasm-hashes'), false);

		const frontendCi = fs.readFileSync(
			path.join(CATMOS_ROOT, '.github/workflows/frontend-ci.yml'),
			'utf8'
		);
		assert.ok(
			frontendCi.includes('python3 scripts/verify-qualified-inputs.py --mode linux-build-smoke')
		);
		assert.equal(frontendCi.includes('--no-wasm-hashes'), false);

		const desktopAuth = fs.readFileSync(
			path.join(CATMOS_ROOT, '.github/workflows/desktop-auth.yml'),
			'utf8'
		);
		assert.ok(
			desktopAuth.includes(
				`github.event_name == 'schedule' && '["heads"]' || github.event_name == 'workflow_dispatch' && '["pinned", "heads"]' || '["pinned"]'`
			)
		);
		assert.ok(desktopAuth.includes("if: matrix.siblings == 'pinned'"));
		assert.ok(desktopAuth.includes('cargo-audit audit --file Cargo.lock'));
	});
});
