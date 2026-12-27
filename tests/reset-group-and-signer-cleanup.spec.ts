import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import * as wasm from '../src/lib/wasm.ts';

const EXPECTED_RESET_GUIDANCE =
	"Group reset isn't needed. Use Verify and re-index in Backup settings instead";

describe('browser resetGroup and unwired signer bridge cleanup', () => {
	it('throws the desktop actionable guidance string when resetGroup is called in browser mode', async () => {
		await assert.rejects(
			() => wasm.resetGroup('conv-123', 'Manual encryption session reset'),
			(error: unknown) => {
				assert.ok(error instanceof Error);
				assert.equal(error.message, EXPECTED_RESET_GUIDANCE);
				return true;
			}
		);
	});

	it('does not export the removed browser signer or prepared-request helpers from wasm.ts', () => {
		const exportsMap = wasm as Record<string, unknown>;
		for (const removed of [
			'installBrowserSigner',
			'prepareUnsignedRequest',
			'prepareSignedRequest',
			'submitPreparedRequest'
		]) {
			assert.equal(removed in exportsMap, false, `${removed} should be removed from wasm.ts`);
		}
	});

	it('does not reference catbird_mls signer/prepared-request exports in mls-worker.ts or dev/fixtures.ts', () => {
		const workerSrc = readFileSync(new URL('../src/lib/mls-worker.ts', import.meta.url), 'utf8');
		const fixturesSrc = readFileSync(
			new URL('../src/lib/dev/fixtures.ts', import.meta.url),
			'utf8'
		);
		for (const symbol of [
			'setSignerBridge',
			'hasSignerBridge',
			'prepareUnsignedRequest',
			'prepareSignedRequest',
			'catbird_mls_set_signer_bridge',
			'catbird_mls_clear_signer_bridge',
			'catbird_mls_has_signer_bridge',
			'catbird_mls_prepare_unsigned_request',
			'catbird_mls_prepare_signed_request'
		]) {
			assert.equal(
				workerSrc.includes(symbol),
				false,
				`${symbol} should not appear in mls-worker.ts`
			);
			assert.equal(
				fixturesSrc.includes(symbol),
				false,
				`${symbol} should not appear in dev/fixtures.ts`
			);
		}
	});
});
