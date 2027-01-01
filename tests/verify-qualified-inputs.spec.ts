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

function encodeUleb128(value: number): number[] {
	const out: number[] = [];
	let v = value;
	do {
		let byte = v & 0x7f;
		v >>>= 7;
		if (v !== 0) byte |= 0x80;
		out.push(byte);
	} while (v !== 0);
	return out;
}

function encodeWasmString(str: string): Buffer {
	const utf8 = Buffer.from(str, 'utf8');
	return Buffer.concat([Buffer.from(encodeUleb128(utf8.length)), utf8]);
}

function encodeWasmSection(sectionId: number, payload: Buffer): Buffer {
	return Buffer.concat([
		Buffer.from([sectionId]),
		Buffer.from(encodeUleb128(payload.length)),
		payload
	]);
}

/**
 * Builds a minimal, structurally valid WebAssembly v1 binary with an Import
 * Section (id=2) and an Export Section (id=7) matching the given names.
 */
function buildTestWasmBinary(imports: Array<[string, string]>, exports: string[]): Buffer {
	// Section 1: Type section — one type: () -> ()
	const typePayload = Buffer.from([0x01, 0x60, 0x00, 0x00]);
	const typeSection = encodeWasmSection(1, typePayload);

	// Section 2: Import section — all func imports of type index 0
	const importParts: Buffer[] = [Buffer.from(encodeUleb128(imports.length))];
	for (const [mod, name] of imports) {
		importParts.push(encodeWasmString(mod), encodeWasmString(name), Buffer.from([0x00, 0x00]));
	}
	const importSection = encodeWasmSection(2, Buffer.concat(importParts));

	// Section 7: Export section — export each symbol as func index 0
	const exportParts: Buffer[] = [Buffer.from(encodeUleb128(exports.length))];
	for (const name of exports) {
		exportParts.push(encodeWasmString(name), Buffer.from([0x00, 0x00]));
	}
	const exportSection = encodeWasmSection(7, Buffer.concat(exportParts));

	return Buffer.concat([WASM_HEADER, typeSection, importSection, exportSection]);
}

interface GeneratedPkgOptions {
	wbgSvh: string;
	jsSysSvh: string;
	errorImportHash: string;
	throwImportHash: string;
	extraWasmExport?: string;
}

function buildGeneratedWasmPackage(opts: GeneratedPkgOptions) {
	const closureExport = `wasm_bindgen_${opts.wbgSvh}___convert__closures_____invoke___js_sys_${opts.jsSysSvh}___Function_______true_`;
	const errorImport = `__wbg_Error_${opts.errorImportHash}`;
	const throwImport = `__wbg___wbindgen_throw_${opts.throwImportHash}`;

	const dts = [
		'export class WasmMlsClient {',
		'  free(): void;',
		'}',
		'export function catbird_mls_ping(): string;',
		'export interface InitOutput {',
		'    readonly memory: WebAssembly.Memory;',
		'    readonly __wbindgen_malloc: (a: number, b: number) => number;',
		`    readonly ${closureExport}: (a: number, b: number) => void;`,
		'}',
		'export function initSync(module: BufferSource): InitOutput;',
		'export default function __wbg_init(): Promise<InitOutput>;',
		''
	].join('\n');

	const bgDts = [
		'/* tslint:disable */',
		'/* eslint-disable */',
		'export const memory: WebAssembly.Memory;',
		'export const __wbindgen_malloc: (a: number, b: number) => number;',
		`export const ${closureExport}: (a: number, b: number) => void;`,
		''
	].join('\n');

	const js = [
		'/* @ts-self-types="./catbird_mls_web.d.ts" */',
		'',
		'let wasm;',
		'',
		'export class WasmMlsClient {',
		'    free() {',
		'        wasm.__wbindgen_malloc(0, 1);',
		'    }',
		'}',
		'',
		'export function catbird_mls_ping() {',
		`    wasm.${closureExport}(0, 0);`,
		'    return "ok";',
		'}',
		'',
		'function __wbg_get_imports() {',
		'    const import0 = {',
		'        __proto__: null,',
		`        ${errorImport}: function(arg0, arg1) { return new Error(); },`,
		`        ${throwImport}: function(arg0, arg1) { throw new Error(); },`,
		'    };',
		'    return { __proto__: null, "./catbird_mls_web_bg.js": import0 };',
		'}',
		'',
		'function initSync(module) { return wasm; }',
		'async function __wbg_init(module_or_path) {',
		'    if (module_or_path === undefined) {',
		"        module_or_path = new URL('catbird_mls_web_bg.wasm', import.meta.url);",
		'    }',
		'    const imports = __wbg_get_imports();',
		'    return imports;',
		'}',
		'',
		'export { initSync, __wbg_init as default };',
		''
	].join('\n');

	const wasmExports = ['memory', '__wbindgen_malloc', closureExport];
	if (opts.extraWasmExport) wasmExports.push(opts.extraWasmExport);
	const wasm = buildTestWasmBinary(
		[
			['./catbird_mls_web_bg.js', errorImport],
			['./catbird_mls_web_bg.js', throwImport]
		],
		wasmExports
	);

	const pkgJson = '{"name":"catbird-mls-web","version":"0.1.0"}\n';

	return {
		dts: Buffer.from(dts, 'utf8'),
		bgDts: Buffer.from(bgDts, 'utf8'),
		js: Buffer.from(js, 'utf8'),
		wasm,
		pkgJson: Buffer.from(pkgJson, 'utf8')
	};
}

function createFixtureWorkspace() {
	const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'catmos-verify-inputs-'));
	const catmosDir = path.join(tmpRoot, 'catmos');
	const pkgDir = path.join(tmpRoot, 'catbird-mls-web', 'pkg');
	fs.mkdirSync(path.join(catmosDir, 'src-tauri'), { recursive: true });
	fs.mkdirSync(path.join(catmosDir, 'src', 'lib', 'types'), { recursive: true });
	fs.mkdirSync(path.join(catmosDir, 'scripts'), { recursive: true });
	fs.mkdirSync(pkgDir, { recursive: true });

	const recordedPkg = buildGeneratedWasmPackage({
		wbgSvh: '691fb8ee86bbf9b7',
		jsSysSvh: '7c170043dd4c7dbe',
		errorImportHash: '1111222233334444',
		throwImportHash: '5555666677778888'
	});

	const files: Record<string, Buffer> = {
		'src-tauri/Cargo.lock': Buffer.from('# Cargo.lock\nversion = 4\n'),
		'package-lock.json': Buffer.from('{"name":"catmos","lockfileVersion":3}\n'),
		'../catbird-mls-web/pkg/catbird_mls_web.d.ts': recordedPkg.dts,
		'../catbird-mls-web/pkg/catbird_mls_web.js': recordedPkg.js,
		'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm': recordedPkg.wasm,
		'../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts': recordedPkg.bgDts,
		'../catbird-mls-web/pkg/package.json': recordedPkg.pkgJson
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

	const sources = {
		'catbird-mls': '061810ff8a32c7aff06b36250c1564902f7296f7',
		'catbird-mls-web': '7550e4f724e7627bb9647cd7f2c571428e91bb74',
		'catbird-atproto': '7d447c5e792f75066d8cc602fbc031d3709d6be0',
		labyrinth: '96db0d8508c6fb08115fc42bfb8c2056b2ffefb5',
		Petrel: 'bda23aaafbfed16454bc1f70c389302b42d8d1ae',
		PetrelCatbird: '619743d72809d85a1a95cb99f984430582d9da20'
	};

	return { tmpRoot, catmosDir, pkgDir, pins: { sources, sha256 } };
}

function writePkgToWorkspace(
	pkgDir: string,
	pkg: ReturnType<typeof buildGeneratedWasmPackage>
): Record<string, string> {
	const entries: Array<[string, Buffer]> = [
		['catbird_mls_web.d.ts', pkg.dts],
		['catbird_mls_web.js', pkg.js],
		['catbird_mls_web_bg.wasm', pkg.wasm],
		['catbird_mls_web_bg.wasm.d.ts', pkg.bgDts],
		['package.json', pkg.pkgJson]
	];
	const digests: Record<string, string> = {};
	for (const [name, content] of entries) {
		fs.writeFileSync(path.join(pkgDir, name), content);
		digests[`../catbird-mls-web/pkg/${name}`] = sha256Hex(content);
	}
	return digests;
}

function runVerifyArtifacts(
	catmosDir: string,
	pins: { sources: Record<string, string>; sha256: Record<string, string> },
	mode: string,
	wasmManifestArg?: string,
	expectedTarget?: string
) {
	const pyCode = [
		'import importlib.util, json, sys',
		'from pathlib import Path',
		'spec = importlib.util.spec_from_file_location("verify_qualified_inputs", sys.argv[1])',
		'mod = importlib.util.module_from_spec(spec)',
		'spec.loader.exec_module(mod)',
		'root = Path(sys.argv[2])',
		'pins = json.loads(sys.argv[3])',
		'mode = sys.argv[4]',
		'manifest_arg = sys.argv[5] if len(sys.argv) > 5 and sys.argv[5] else None',
		'expected_target = sys.argv[6] if len(sys.argv) > 6 and sys.argv[6] else None',
		'target = digests = None',
		'if manifest_arg:',
		'    target, digests = mod.load_wasm_manifest(root, pins, manifest_arg, expected_target)',
		'res = mod.verify_artifacts(root, pins, mode=mode, wasm_manifest_digests=digests, wasm_manifest_target=target, wasm_manifest_arg=manifest_arg)',
		'print(json.dumps(res))'
	].join('\n');

	return execFileSync(
		'python3',
		[
			'-B',
			'-c',
			pyCode,
			VERIFY_SCRIPT,
			catmosDir,
			JSON.stringify(pins),
			mode,
			wasmManifestArg ?? '',
			expectedTarget ?? ''
		],
		{
			encoding: 'utf8',
			stdio: ['ignore', 'pipe', 'pipe']
		}
	);
}

describe('scripts/verify-qualified-inputs.py Cargo metadata', () => {
	const native = {
		catbird_mls: 'catbird-mls/Cargo.toml',
		'petrel-spaces': 'Petrel/rust/petrel-spaces/Cargo.toml',
		labyrinth: 'labyrinth/Cargo.toml',
		'labyrinth-protocol': 'labyrinth/labyrinth-protocol/Cargo.toml',
		petrel: 'Petrel/rust/petrel/Cargo.toml',
		'petrel-core': 'Petrel/rust/petrel-core/Cargo.toml',
		'petrel-api': 'Petrel/rust/petrel-api/Cargo.toml',
		'petrel-catbird': 'PetrelCatbird/rust/petrel-catbird/Cargo.toml'
	};
	const browser = { ...native, 'atproto-spaces': 'catbird-atproto/atproto-spaces/Cargo.toml' };

	function verifyGraphs(
		desktop: string[][] = Object.entries(native),
		wasm: string[][] = Object.entries(browser)
	) {
		const pyCode = [
			'import importlib.util, json, sys',
			'from pathlib import Path',
			'spec = importlib.util.spec_from_file_location("verify_qualified_inputs", sys.argv[1])',
			'mod = importlib.util.module_from_spec(spec)',
			'spec.loader.exec_module(mod)',
			'root = Path(sys.argv[1]).resolve().parents[1]',
			'desktop, wasm = json.loads(sys.argv[2])',
			'expected = {root / "src-tauri": (desktop, ()),',
			'            root.parent / "catbird-mls-web": (wasm, ("--filter-platform", "wasm32-unknown-unknown"))}',
			'def run(repo, *args):',
			'    graph, flags = expected.pop(repo)',
			'    assert args == ("cargo", "metadata", "--locked", "--format-version", "1", *flags)',
			'    return json.dumps({"packages": [{"name": name, "manifest_path": str(root.parent / path)} for name, path in graph]})',
			'mod.run = run',
			'mod.check_cargo_metadata(root)',
			'assert not expected'
		].join('\n');
		execFileSync('python3', ['-B', '-c', pyCode, VERIFY_SCRIPT, JSON.stringify([desktop, wasm])], {
			stdio: ['ignore', 'pipe', 'pipe']
		});
	}

	it('requires atproto-spaces in the browser graph even when absent from Tauri', () => {
		verifyGraphs();
		assert.throws(
			() => verifyGraphs(Object.entries(browser), Object.entries(native)),
			/catbird-mls-web: Cargo selected an unexpected source for atproto-spaces/
		);
		assert.throws(
			() => verifyGraphs(Object.entries({ ...native, 'atproto-spaces': 'unqualified/Cargo.toml' })),
			/src-tauri: Cargo selected an unexpected source for atproto-spaces/
		);
	});

	for (const graph of ['src-tauri', 'catbird-mls-web']) {
		it(`rejects missing, substituted, duplicate and retired packages in ${graph}`, () => {
			const entries = Object.entries(graph === 'src-tauri' ? native : browser);
			const check = (packages: string[][]) =>
				graph === 'src-tauri' ? verifyGraphs(packages) : verifyGraphs(undefined, packages);
			assert.throws(
				() => check(entries.filter(([name]) => name !== 'petrel-spaces')),
				/unexpected source for petrel-spaces/
			);
			assert.throws(
				() =>
					check(
						entries.map(([name, path]) => [name, name === 'labyrinth' ? 'other/Cargo.toml' : path])
					),
				/unexpected source for labyrinth/
			);
			assert.throws(
				() => check([...entries, ['catbird_mls', native.catbird_mls]]),
				/unexpected source for catbird_mls/
			);
			assert.throws(
				() => check([...entries, ['jacquard-common', 'retired/Cargo.toml']]),
				/retired dependency: jacquard-common/
			);
		});
	}
});

describe('scripts/verify-qualified-inputs.py artifact verification modes', () => {
	it('enforces exact SHA-256 digests for every release file in default strict mode', () => {
		const { tmpRoot, catmosDir, pkgDir, pins } = createFixtureWorkspace();
		try {
			const out = runVerifyArtifacts(catmosDir, pins, 'strict');
			assert.deepEqual(JSON.parse(out), {});

			// A fresh cross-host rebuild with different SVH/import hashes must fail strict mode.
			const rebuiltPkg = buildGeneratedWasmPackage({
				wbgSvh: '8b0bf9fb9f55df72',
				jsSysSvh: 'ad01a51e496907ed',
				errorImportHash: '208446807d0d1e30',
				throwImportHash: '4c88d8bf264fd984'
			});
			writePkgToWorkspace(pkgDir, rebuiltPkg);
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'strict'),
				/differs from the qualified artifact/
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});

	it('strictly verifies a fresh cross-host package against a separately qualified target --wasm-manifest', () => {
		const { tmpRoot, catmosDir, pkgDir, pins } = createFixtureWorkspace();
		try {
			const rebuiltPkg = buildGeneratedWasmPackage({
				wbgSvh: '8b0bf9fb9f55df72',
				jsSysSvh: 'ad01a51e496907ed',
				errorImportHash: '208446807d0d1e30',
				throwImportHash: '4c88d8bf264fd984'
			});
			const rebuiltDigests = writePkgToWorkspace(pkgDir, rebuiltPkg);
			const manifestPath = path.join(catmosDir, 'scripts/ubuntu-24.04-wasm-manifest.json');
			fs.writeFileSync(
				manifestPath,
				JSON.stringify({
					target: 'ubuntu-24.04-x86_64',
					sources: pins.sources,
					sha256: rebuiltDigests
				})
			);

			const out = runVerifyArtifacts(
				catmosDir,
				pins,
				'strict',
				'scripts/ubuntu-24.04-wasm-manifest.json',
				'ubuntu-24.04-x86_64'
			);
			assert.deepEqual(JSON.parse(out), {});

			// Regression: identical digests and sibling pins labeled for the wrong producer
			// platform (e.g. macos-15-arm64 when ubuntu-24.04-x86_64 produced the package)
			// must be rejected.
			const wrongPlatformManifestPath = path.join(
				catmosDir,
				'scripts/macos-15-arm64-wasm-manifest.json'
			);
			fs.writeFileSync(
				wrongPlatformManifestPath,
				JSON.stringify({
					target: 'macos-15-arm64',
					sources: pins.sources,
					sha256: rebuiltDigests
				})
			);
			assert.throws(
				() =>
					runVerifyArtifacts(
						catmosDir,
						pins,
						'strict',
						'scripts/macos-15-arm64-wasm-manifest.json',
						'ubuntu-24.04-x86_64'
					),
				/target 'macos-15-arm64' does not match expected WebAssembly producer platform 'ubuntu-24\.04-x86_64'/
			);

			// Omitting expected_target must fail closed even when the manifest is otherwise valid.
			assert.throws(
				() =>
					runVerifyArtifacts(catmosDir, pins, 'strict', 'scripts/ubuntu-24.04-wasm-manifest.json'),
				/Expected WebAssembly producer platform target must be a non-empty string/
			);

			// Mutating the generated JS must fail strict verification against the target manifest.
			fs.writeFileSync(
				path.join(pkgDir, 'catbird_mls_web.js'),
				`${rebuiltPkg.js.toString()}\n// drift\n`
			);
			assert.throws(
				() =>
					runVerifyArtifacts(
						catmosDir,
						pins,
						'strict',
						'scripts/ubuntu-24.04-wasm-manifest.json',
						'ubuntu-24.04-x86_64'
					),
				/differs from the qualified ubuntu-24\.04-x86_64 manifest/
			);

			// A target manifest whose .d.ts alters the declared public interface must also be rejected.
			const driftedDts = Buffer.from(
				`${rebuiltPkg.dts.toString()}\nexport function injected_api(): void;\n`,
				'utf8'
			);
			fs.writeFileSync(path.join(pkgDir, 'catbird_mls_web.js'), rebuiltPkg.js);
			fs.writeFileSync(path.join(pkgDir, 'catbird_mls_web.d.ts'), driftedDts);
			fs.writeFileSync(
				manifestPath,
				JSON.stringify({
					target: 'ubuntu-24.04-x86_64',
					sources: pins.sources,
					sha256: {
						...rebuiltDigests,
						'../catbird-mls-web/pkg/catbird_mls_web.d.ts': sha256Hex(driftedDts)
					}
				})
			);
			assert.throws(
				() =>
					runVerifyArtifacts(
						catmosDir,
						pins,
						'strict',
						'scripts/ubuntu-24.04-wasm-manifest.json',
						'ubuntu-24.04-x86_64'
					),
				/declared TypeScript interface differs from qualified/
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});

	it('accepts a fresh generated package with different host SVH and wasm-bindgen import hashes in linux-build-smoke mode', () => {
		const { tmpRoot, catmosDir, pkgDir, pins } = createFixtureWorkspace();
		try {
			const rebuiltPkg = buildGeneratedWasmPackage({
				wbgSvh: '8b0bf9fb9f55df72',
				jsSysSvh: 'ad01a51e496907ed',
				errorImportHash: '208446807d0d1e30',
				throwImportHash: '4c88d8bf264fd984',
				extraWasmExport: '__abort_handler'
			});
			const rebuiltDigests = writePkgToWorkspace(pkgDir, rebuiltPkg);

			const out = runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke');
			const reported = JSON.parse(out) as Record<string, string>;
			assert.equal(
				reported['../catbird-mls-web/pkg/catbird_mls_web.js'],
				rebuiltDigests['../catbird-mls-web/pkg/catbird_mls_web.js']
			);
			assert.equal(
				reported['../catbird-mls-web/pkg/catbird_mls_web_bg.wasm'],
				rebuiltDigests['../catbird-mls-web/pkg/catbird_mls_web_bg.wasm']
			);
			assert.equal(
				reported['../catbird-mls-web/pkg/catbird_mls_web.d.ts'],
				rebuiltDigests['../catbird-mls-web/pkg/catbird_mls_web.d.ts']
			);
			assert.equal(
				reported['../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts'],
				rebuiltDigests['../catbird-mls-web/pkg/catbird_mls_web_bg.wasm.d.ts']
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});

	it('rejects arbitrary JavaScript and JS/WASM binding mismatches in linux-build-smoke mode', () => {
		const cases: Array<{ name: string; mutate: (js: string) => string; pattern: RegExp }> = [
			{
				name: 'arbitrary script payload',
				mutate: () => 'console.log("arbitrary js");\n',
				pattern: /missing the wasm-bindgen @ts-self-types header/
			},
			{
				name: 'unexpected extra export',
				mutate: (js) => `${js}\nexport const injected = true;\n`,
				pattern: /contains unexpected export statement/
			},
			{
				name: 'mismatched __wbg_ import shim hash vs WASM import section',
				mutate: (js) => js.replace('__wbg_Error_208446807d0d1e30', '__wbg_Error_deadbeefdeadbeef'),
				pattern: /import shims diverge from .* imports/
			},
			{
				name: 'reference to nonexistent WASM export',
				mutate: (js) => js.replace('wasm.__wbindgen_malloc(0, 1);', 'wasm.nonexistent_export();'),
				pattern: /references exports not present in/
			},
			{
				name: 'missing declared public export function',
				mutate: (js) =>
					js.replace('export function catbird_mls_ping()', 'function catbird_mls_ping()'),
				pattern: /exported functions .* diverge from/
			}
		];

		for (const testCase of cases) {
			const { tmpRoot, catmosDir, pkgDir, pins } = createFixtureWorkspace();
			try {
				const rebuiltPkg = buildGeneratedWasmPackage({
					wbgSvh: '8b0bf9fb9f55df72',
					jsSysSvh: 'ad01a51e496907ed',
					errorImportHash: '208446807d0d1e30',
					throwImportHash: '4c88d8bf264fd984'
				});
				writePkgToWorkspace(pkgDir, rebuiltPkg);
				fs.writeFileSync(
					path.join(pkgDir, 'catbird_mls_web.js'),
					testCase.mutate(rebuiltPkg.js.toString('utf8'))
				);
				assert.throws(
					() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
					testCase.pattern,
					`expected ${testCase.name} to fail in linux-build-smoke mode`
				);
			} finally {
				fs.rmSync(tmpRoot, { recursive: true, force: true });
			}
		}
	});

	it('rejects declared interface, package.json, lockfile, and WASM binary tampering in linux-build-smoke mode', () => {
		const { tmpRoot, catmosDir, pkgDir, pins } = createFixtureWorkspace();
		try {
			const rebuiltPkg = buildGeneratedWasmPackage({
				wbgSvh: '8b0bf9fb9f55df72',
				jsSysSvh: 'ad01a51e496907ed',
				errorImportHash: '208446807d0d1e30',
				throwImportHash: '4c88d8bf264fd984'
			});

			// 1. Declared TypeScript interface change in catbird_mls_web.d.ts
			writePkgToWorkspace(pkgDir, rebuiltPkg);
			fs.writeFileSync(
				path.join(pkgDir, 'catbird_mls_web.d.ts'),
				rebuiltPkg.dts
					.toString('utf8')
					.replace('catbird_mls_ping(): string;', 'catbird_mls_ping(): number;')
			);
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
				/declared TypeScript interface differs from qualified/
			);

			// 2. Modified package.json
			writePkgToWorkspace(pkgDir, rebuiltPkg);
			fs.writeFileSync(
				path.join(pkgDir, 'package.json'),
				'{"name":"catbird-mls-web","version":"9.9.9"}\n'
			);
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
				/package\.json differs from the qualified artifact/
			);

			// 3. Invalid non-WASM payload
			writePkgToWorkspace(pkgDir, rebuiltPkg);
			fs.writeFileSync(
				path.join(pkgDir, 'catbird_mls_web_bg.wasm'),
				Buffer.from('not-a-wasm-binary')
			);
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
				/is not a valid WebAssembly v1 binary/
			);

			// 4. Modified lockfile
			writePkgToWorkspace(pkgDir, rebuiltPkg);
			fs.writeFileSync(path.join(catmosDir, 'package-lock.json'), '{"tampered":true}\n');
			assert.throws(
				() => runVerifyArtifacts(catmosDir, pins, 'linux-build-smoke'),
				/package-lock\.json differs from the qualified artifact/
			);
		} finally {
			fs.rmSync(tmpRoot, { recursive: true, force: true });
		}
	});

	it('refuses linux-build-smoke when CATMOS_PRODUCTION_BUILD=1 and keeps release entrypoints strict', () => {
		assert.throws(
			() =>
				execFileSync('python3', ['-B', VERIFY_SCRIPT, '--mode', 'linux-build-smoke'], {
					cwd: CATMOS_ROOT,
					env: { ...process.env, CATMOS_PRODUCTION_BUILD: '1' },
					encoding: 'utf8',
					stdio: ['ignore', 'pipe', 'pipe']
				}),
			/linux-build-smoke is forbidden when CATMOS_PRODUCTION_BUILD=1/
		);

		const pkg = JSON.parse(fs.readFileSync(path.join(CATMOS_ROOT, 'package.json'), 'utf8')) as {
			scripts?: Record<string, string>;
		};
		assert.equal(pkg.scripts?.['verify:inputs'], 'python3 scripts/verify-qualified-inputs.py');

		for (const relPath of [
			'deploy-web.sh',
			'.github/workflows/web-deploy-production.yml',
			'.github/workflows/tauri-release.yml'
		]) {
			const content = fs.readFileSync(path.join(CATMOS_ROOT, relPath), 'utf8');
			assert.equal(content.includes('linux-build-smoke'), false, `${relPath} must stay strict`);
			assert.equal(content.includes('--allow-rebuilt-wasm'), false, `${relPath} must stay strict`);
			assert.equal(content.includes('--no-wasm-hashes'), false, `${relPath} must stay strict`);
		}

		assert.throws(
			() =>
				execFileSync(
					'python3',
					['-B', VERIFY_SCRIPT, '--wasm-manifest', 'scripts/ubuntu-24.04-wasm-manifest.json'],
					{
						cwd: CATMOS_ROOT,
						encoding: 'utf8',
						stdio: ['ignore', 'pipe', 'pipe']
					}
				),
			/--wasm-manifest requires --wasm-manifest-target/
		);

		assert.throws(
			() =>
				execFileSync(
					'python3',
					['-B', VERIFY_SCRIPT, '--wasm-manifest-target', 'ubuntu-24.04-x86_64'],
					{
						cwd: CATMOS_ROOT,
						encoding: 'utf8',
						stdio: ['ignore', 'pipe', 'pipe']
					}
				),
			/--wasm-manifest-target can only be used with --wasm-manifest/
		);

		assert.throws(
			() =>
				execFileSync(
					'python3',
					[
						'-B',
						VERIFY_SCRIPT,
						'--wasm-manifest',
						'scripts/ubuntu-24.04-wasm-manifest.json',
						'--wasm-manifest-target',
						'   '
					],
					{
						cwd: CATMOS_ROOT,
						encoding: 'utf8',
						stdio: ['ignore', 'pipe', 'pipe']
					}
				),
			/--wasm-manifest-target must be a non-empty platform identifier/
		);

		const webCd = fs.readFileSync(path.join(CATMOS_ROOT, '.github/workflows/web-cd.yml'), 'utf8');
		assert.ok(
			webCd.includes('python3 scripts/verify-qualified-inputs.py --mode linux-build-smoke')
		);
		assert.equal(webCd.includes('--allow-rebuilt-wasm'), false);
		assert.equal(webCd.includes('--no-wasm-hashes'), false);
	});
});
