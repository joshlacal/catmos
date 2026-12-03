import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

// The tests and the Vite bundle must load the same generated package.
const sibling = new URL('../../catbird-mls-web/pkg/catbird_mls_web.js', import.meta.url);
const siblingWasm = new URL('../../catbird-mls-web/pkg/catbird_mls_web_bg.wasm', import.meta.url);
const standalone = new URL('../src/lib/wasm-pkg/catbird_mls_web.js', import.meta.url);

export interface ResolveWasmPkgOptions {
	strict?: boolean;
	siblingJsExists?: boolean;
	siblingWasmExists?: boolean;
	standaloneJsExists?: boolean;
}

export function isProductionWasmResolution(env: NodeJS.ProcessEnv = process.env): boolean {
	return env.CATMOS_PRODUCTION_BUILD === '1' || env.NODE_ENV === 'production';
}

export function resolveWasmPkgEntry(options: ResolveWasmPkgOptions = {}): string {
	const strict = options.strict ?? isProductionWasmResolution();
	const hasSiblingJs = options.siblingJsExists ?? existsSync(sibling);
	const hasSiblingWasm = options.siblingWasmExists ?? existsSync(siblingWasm);
	if (hasSiblingJs && hasSiblingWasm) {
		return fileURLToPath(sibling);
	}
	if (strict) {
		throw new Error(
			'Refusing fallback to unqualified standalone WASM package in production build: ' +
				'expected qualified ../../catbird-mls-web/pkg/{catbird_mls_web.js,catbird_mls_web_bg.wasm}. ' +
				'Run `npm run verify:inputs` first.'
		);
	}
	const hasStandalone = options.standaloneJsExists ?? existsSync(standalone);
	if (!hasSiblingJs && hasStandalone) {
		return fileURLToPath(standalone);
	}
	return fileURLToPath(sibling);
}

export const wasmPkgEntry = resolveWasmPkgEntry();
