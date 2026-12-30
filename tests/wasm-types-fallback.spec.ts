import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { describe, it } from 'node:test';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');

describe('WASM TypeScript declaration fallback and split CI', () => {
	it('maps catbird-mls-web with sibling pkg first, wasm-pkg second, and committed fallback third', () => {
		const tsconfig = JSON.parse(
			fs.readFileSync(path.join(CATMOS_ROOT, 'tsconfig.json'), 'utf8')
		) as { compilerOptions?: { paths?: Record<string, string[]> } };

		assert.deepEqual(tsconfig.compilerOptions?.paths?.['catbird-mls-web'], [
			'../catbird-mls-web/pkg/catbird_mls_web.d.ts',
			'./src/lib/wasm-pkg/catbird_mls_web.d.ts',
			'./src/lib/types/catbird-mls-web.d.ts'
		]);
	});

	it('commits src/lib/types/catbird-mls-web.d.ts with generated catbird-mls-web exports', () => {
		const fallbackPath = path.join(CATMOS_ROOT, 'src/lib/types/catbird-mls-web.d.ts');
		assert.ok(fs.existsSync(fallbackPath), 'src/lib/types/catbird-mls-web.d.ts must exist');

		const dts = fs.readFileSync(fallbackPath, 'utf8');
		assert.ok(dts.includes('export class WasmMlsClient'));
		assert.ok(dts.includes('export class WasmAuthClient'));
		assert.ok(dts.includes('export function initSync('));
		assert.ok(dts.includes('sendTyping('), 'production fallback types must declare sendTyping');
		assert.ok(
			dts.includes('setPlatformChangeObserver('),
			'production fallback types must declare setPlatformChangeObserver'
		);
		assert.ok(
			dts.includes('labyrinthRecoveryPresence('),
			'production fallback types must declare labyrinthRecoveryPresence'
		);
		assert.equal(dts.includes('verifyGoldenManifest'), false);
		assert.equal(dts.includes('verifyGoldenTranscriptJson'), false);
		assert.ok(dts.includes('export default function __wbg_init'));

		const pkg = JSON.parse(fs.readFileSync(path.join(CATMOS_ROOT, 'package.json'), 'utf8')) as {
			scripts?: Record<string, string>;
		};
		const syncScript = pkg.scripts?.['sync:wasm-types'] ?? '';
		assert.ok(syncScript.includes('../catbird-mls-web/pkg/catbird_mls_web.d.ts'));
		assert.ok(syncScript.includes('src/lib/types/catbird-mls-web.d.ts'));

		const qualifiedInputs = JSON.parse(
			fs.readFileSync(path.join(CATMOS_ROOT, 'scripts/qualified-inputs.json'), 'utf8')
		) as { sha256?: Record<string, string> };
		const expectedDigest = qualifiedInputs.sha256?.['../catbird-mls-web/pkg/catbird_mls_web.d.ts'];
		assert.ok(expectedDigest, 'scripts/qualified-inputs.json must pin catbird_mls_web.d.ts sha256');
		const actualDigest = crypto
			.createHash('sha256')
			.update(fs.readFileSync(fallbackPath))
			.digest('hex');
		assert.equal(
			actualDigest,
			expectedDigest,
			'src/lib/types/catbird-mls-web.d.ts must match the qualified catbird_mls_web.d.ts digest'
		);
	});

	it('verifies fallback declaration digest in scripts/verify-qualified-inputs.py', () => {
		const verifyScript = fs.readFileSync(
			path.join(CATMOS_ROOT, 'scripts/verify-qualified-inputs.py'),
			'utf8'
		);
		assert.ok(verifyScript.includes('src/lib/types/catbird-mls-web.d.ts'));
		assert.ok(verifyScript.includes('../catbird-mls-web/pkg/catbird_mls_web.d.ts'));
	});

	it('runs check-and-test standalone without Rust or sibling checkouts in frontend-ci.yml', () => {
		const workflow = fs.readFileSync(
			path.join(CATMOS_ROOT, '.github/workflows/frontend-ci.yml'),
			'utf8'
		);
		const checkJobStart = workflow.indexOf('  check-and-test:');
		const buildJobStart = workflow.indexOf('  build:');
		assert.ok(checkJobStart !== -1, 'frontend-ci.yml must define check-and-test job');
		assert.ok(buildJobStart !== -1, 'frontend-ci.yml must define build job');

		const checkJobSection =
			checkJobStart < buildJobStart
				? workflow.slice(checkJobStart, buildJobStart)
				: workflow.slice(checkJobStart);

		assert.ok(checkJobSection.includes('npm ci'));
		assert.ok(checkJobSection.includes('npm run check'));
		assert.ok(checkJobSection.includes('npm test'));
		assert.equal(checkJobSection.includes('wasm-pack'), false);
		assert.equal(checkJobSection.includes('rustup'), false);
		assert.equal(checkJobSection.includes('joshlacal/catbird-mls-web'), false);
		assert.equal(checkJobSection.includes('needs: build'), false);
		assert.ok(checkJobSection.includes('needs: changes'));
	});
});
