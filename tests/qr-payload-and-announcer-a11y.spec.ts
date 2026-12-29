import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import {
	copyPayloadToClipboard,
	createCopyPayloadController,
	type CopyPayloadResult
} from '../src/lib/components/copyable-payload.ts';
import {
	formatPendingSessionPrefix,
	getPendingSessionButtonLabel,
	getPendingSessionSelectedMessage
} from '../src/lib/components/settings/backup-settings-helpers.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

function readSrc(relPath: string): string {
	return fs.readFileSync(path.join(SRC_ROOT, relPath), 'utf8');
}

describe('Shared CopyablePayloadBar clipboard helper (WCAG 2.2 SC 3.3.8 & SC 4.1.3)', () => {
	it('returns a success status message when navigator.clipboard.writeText resolves', async () => {
		let written = '';
		const res = await copyPayloadToClipboard(
			'catbird-pair://v1?s=a94f3c8e12b07d44&c=482915',
			'Pairing link',
			{
				writeText: async (text: string) => {
					written = text;
				}
			}
		);

		assert.equal(res.ok, true);
		assert.equal(res.tone, 'success');
		assert.equal(res.message, 'Pairing link copied to clipboard.');
		assert.equal(written, 'catbird-pair://v1?s=a94f3c8e12b07d44&c=482915');
	});

	it('returns a clear manual-copy fallback error when clipboard.writeText rejects', async () => {
		const res = await copyPayloadToClipboard(
			'{"v":1,"r":"https://example","k":"abc"}',
			'QR payload',
			{
				writeText: async () => {
					throw new Error('NotAllowedError: Clipboard permission denied');
				}
			}
		);

		assert.equal(res.ok, false);
		assert.equal(res.tone, 'error');
		assert.match(res.message, /Could not copy automatically/i);
		assert.match(res.message, /qr payload/i);
		assert.match(res.message, /Ctrl\+C|Cmd\+C/i);
	});

	it('returns a clear manual-copy fallback error when the Clipboard API is unavailable', async () => {
		const res = await copyPayloadToClipboard(
			'catbird-pair://v1?s=a94f3c8e12b07d44&c=482915',
			'Pairing link',
			undefined
		);

		assert.equal(res.ok, false);
		assert.equal(res.tone, 'error');
		assert.match(res.message, /Could not copy automatically/i);
	});

	it('rejects empty payloads gracefully without throwing', async () => {
		const res = await copyPayloadToClipboard('   ', 'QR payload', {
			writeText: async () => {}
		});
		assert.equal(res.ok, false);
		assert.equal(res.tone, 'error');
	});
});

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (value: T) => void;
	reject: (reason?: unknown) => void;
}

function createDeferred<T = void>(): Deferred<T> {
	let resolve!: (value: T) => void;
	let reject!: (reason?: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

describe('CopyablePayloadBar async copy guard (value change, overlapping attempts, unmount)', () => {
	it('ignores a late clipboard success after the pairing link value changes', async () => {
		let currentValue = 'catbird-pair://v1?s=old1111111111111&c=111111';
		const settled: CopyPayloadResult[] = [];
		const writes: string[] = [];
		const pendingWrite = createDeferred<void>();

		const controller = createCopyPayloadController({
			getValue: () => currentValue,
			onSettled: (result) => settled.push(result),
			clipboard: {
				writeText: (text: string) => {
					writes.push(text);
					return pendingWrite.promise;
				}
			}
		});

		const copyPromise = controller.copy('Pairing link');
		assert.deepEqual(writes, ['catbird-pair://v1?s=old1111111111111&c=111111']);

		// Replace the pairing URI and invalidate pending attempts as the component $effect does.
		currentValue = 'catbird-pair://v1?s=new2222222222222&c=222222';
		controller.invalidate();

		// Resolve the stale clipboard write for the old URI.
		pendingWrite.resolve();
		const applied = await copyPromise;

		assert.equal(applied, false);
		assert.deepEqual(settled, []);
	});

	it('ignores a late clipboard success even if the value changes before invalidate() runs', async () => {
		let currentValue = 'catbird-pair://v1?s=old1111111111111&c=111111';
		const settled: CopyPayloadResult[] = [];
		const pendingWrite = createDeferred<void>();

		const controller = createCopyPayloadController({
			getValue: () => currentValue,
			onSettled: (result) => settled.push(result),
			clipboard: {
				writeText: () => pendingWrite.promise
			}
		});

		const copyPromise = controller.copy('Pairing link');
		currentValue = 'catbird-pair://v1?s=new2222222222222&c=222222';
		pendingWrite.resolve();

		const applied = await copyPromise;
		assert.equal(applied, false);
		assert.deepEqual(settled, []);
	});

	it('ignores a late clipboard rejection after the pairing link value changes', async () => {
		let currentValue = 'catbird-pair://v1?s=old1111111111111&c=111111';
		const settled: CopyPayloadResult[] = [];
		const pendingWrite = createDeferred<void>();

		const controller = createCopyPayloadController({
			getValue: () => currentValue,
			onSettled: (result) => settled.push(result),
			clipboard: {
				writeText: () => pendingWrite.promise
			}
		});

		const copyPromise = controller.copy('Pairing link');

		// Replace the pairing URI and invalidate pending attempts before the old write rejects.
		currentValue = 'catbird-pair://v1?s=new2222222222222&c=222222';
		controller.invalidate();

		pendingWrite.reject(new Error('NotAllowedError: Clipboard permission denied'));
		const applied = await copyPromise;

		assert.equal(applied, false);
		assert.deepEqual(settled, []);
	});

	it('invalidates stale attempts even if the value changes away and back to the original URI', async () => {
		let currentValue = 'catbird-pair://v1?s=old1111111111111&c=111111';
		const settled: CopyPayloadResult[] = [];
		const pendingWrite = createDeferred<void>();

		const controller = createCopyPayloadController({
			getValue: () => currentValue,
			onSettled: (result) => settled.push(result),
			clipboard: {
				writeText: () => pendingWrite.promise
			}
		});

		const copyPromise = controller.copy('Pairing link');
		currentValue = 'catbird-pair://v1?s=new2222222222222&c=222222';
		controller.invalidate();
		currentValue = 'catbird-pair://v1?s=old1111111111111&c=111111';
		controller.invalidate();

		pendingWrite.resolve();
		const applied = await copyPromise;

		assert.equal(applied, false);
		assert.deepEqual(settled, []);
	});

	it('ensures only the latest overlapping copy attempt can settle status or trigger fallback', async () => {
		const currentValue = 'catbird-pair://v1?s=same333333333333&c=333333';
		const settled: CopyPayloadResult[] = [];
		const firstWrite = createDeferred<void>();
		const secondWrite = createDeferred<void>();
		let callCount = 0;

		const controller = createCopyPayloadController({
			getValue: () => currentValue,
			onSettled: (result) => settled.push(result),
			clipboard: {
				writeText: () => {
					callCount += 1;
					return callCount === 1 ? firstWrite.promise : secondWrite.promise;
				}
			}
		});

		const firstCopy = controller.copy('Pairing link');
		const secondCopy = controller.copy('Pairing link');

		// Latest attempt succeeds first.
		secondWrite.resolve();
		assert.equal(await secondCopy, true);
		assert.equal(settled.length, 1);
		assert.equal(settled[0]?.ok, true);

		// Earlier attempt later rejects — must not overwrite status, focus/select, or announce.
		firstWrite.reject(new Error('stale rejection'));
		assert.equal(await firstCopy, false);
		assert.equal(settled.length, 1);
	});

	it('ignores both late success and late rejection after dispose() on component unmount', async () => {
		const currentValue = 'catbird-pair://v1?s=unmount444444444&c=444444';
		const settled: CopyPayloadResult[] = [];
		const pendingSuccess = createDeferred<void>();
		const pendingRejection = createDeferred<void>();
		let callCount = 0;

		const controller = createCopyPayloadController({
			getValue: () => currentValue,
			onSettled: (result) => settled.push(result),
			clipboard: {
				writeText: () => {
					callCount += 1;
					return callCount === 1 ? pendingSuccess.promise : pendingRejection.promise;
				}
			}
		});

		const firstCopy = controller.copy('Pairing link');
		const secondCopy = controller.copy('Pairing link');

		controller.dispose();

		pendingSuccess.resolve();
		pendingRejection.reject(new Error('unmounted rejection'));

		assert.equal(await firstCopy, false);
		assert.equal(await secondCopy, false);
		assert.deepEqual(settled, []);
	});
});

describe('Pending device button accessible labels and selection announcements (WCAG 2.2 SC 4.1.2 / 2.4.4 / 4.1.3)', () => {
	it('produces distinct accessible names containing the truncated session prefix for multiple pending devices', () => {
		const sessionA = 'a94f3c8e12b07d449988776655443322';
		const sessionB = '7c12be0945a18f201122334455667788';

		const prefixA = formatPendingSessionPrefix(sessionA);
		const prefixB = formatPendingSessionPrefix(sessionB);
		assert.equal(prefixA, 'a94f3c8e12b07d44');
		assert.equal(prefixB, '7c12be0945a18f20');

		const labelA = getPendingSessionButtonLabel(sessionA, false);
		const labelB = getPendingSessionButtonLabel(sessionB, false);
		assert.notEqual(labelA, labelB);
		assert.ok(labelA.includes(prefixA));
		assert.ok(labelB.includes(prefixB));

		const selectedLabelA = getPendingSessionButtonLabel(sessionA, true);
		assert.ok(selectedLabelA.startsWith('Selected'));
		assert.ok(selectedLabelA.includes(prefixA));

		const selectedMsg = getPendingSessionSelectedMessage(sessionA);
		assert.ok(selectedMsg.includes(prefixA));
		assert.match(selectedMsg, /6-digit/i);
	});
});

describe('Accessible QR payload, scanner, and device-linking component wiring', () => {
	it('gives QrScannerPanel <video> a descriptive aria-label and announces camera start, scan, and stop', () => {
		const scanner = readSrc('lib/components/QrScannerPanel.svelte');
		assert.match(scanner, /import\s+\{\s*announce\s*\}\s+from\s+'#lib\/utils\/announcer\.ts'/);
		assert.match(scanner, /<video[\s\S]*?aria-label="[^"]+"/);
		assert.match(scanner, /announce\('Camera started\./);
		assert.match(scanner, /announce\('QR code detected\.'\)/);
		assert.match(scanner, /announce\('Camera stopped\.'\)/);
	});

	it('implements CopyablePayloadBar with labeled readonly input, persistent polite status, and clipboard failure selection', () => {
		const bar = readSrc('lib/components/CopyablePayloadBar.svelte');
		assert.match(bar, /\$props\.id\(\)/);
		assert.match(bar, /<label[^>]*for=\{inputId\}/);
		assert.match(bar, /<input[\s\S]*?id=\{inputId\}[\s\S]*?\breadonly\b/);
		assert.match(bar, /role="status"[\s\S]*?aria-live="polite"/);
		assert.match(bar, /inputEl\.select\(\)/);
		assert.match(bar, /announce\(result\.message,\s*'polite'\)/);
		assert.match(bar, /announce\(result\.message,\s*'assertive'\)/);
		assert.equal(
			bar.includes('setTimeout'),
			false,
			'CopyablePayloadBar must not auto-dismiss clipboard error messages'
		);
		assert.match(bar, /createCopyPayloadController\(/);
		assert.match(bar, /copyController\.invalidate\(\)/);
		assert.match(bar, /onDestroy\(\(\)\s*=>\s*\{[\s\S]*?copyController\.dispose\(\)/);
		assert.match(bar, /--touch-min/);
	});

	it('renders CopyablePayloadBar for qrStart.qrJson and keeps a persistent polite status region in AuthScreen', () => {
		const auth = readSrc('lib/components/AuthScreen.svelte');
		assert.match(
			auth,
			/import\s+CopyablePayloadBar\s+from\s+'#lib\/components\/CopyablePayloadBar\.svelte'/
		);
		assert.match(auth, /<CopyablePayloadBar[\s\S]*?value=\{qrStart\.qrJson\}/);
		assert.match(auth, /class="qr-status-region"[\s\S]*?role="status"[\s\S]*?aria-live="polite"/);
		assert.match(auth, /announce\('Preparing secure QR sign-in\.'\)/);
		assert.match(auth, /announce\(\s*'QR sign-in code is ready\./);
		assert.equal(
			auth.includes('copyQrPayload'),
			false,
			'AuthScreen must delegate QR payload copy to CopyablePayloadBar instead of silent catch'
		);
	});

	it('renders CopyablePayloadBar for otcPairingUri and wires unique pending device labels, aria-pressed, announce(), and onStatus in DeviceLinkingPanel', () => {
		const panel = readSrc('lib/components/settings/DeviceLinkingPanel.svelte');
		assert.match(
			panel,
			/import\s+CopyablePayloadBar\s+from\s+'#lib\/components\/CopyablePayloadBar\.svelte'/
		);
		assert.match(panel, /<CopyablePayloadBar[\s\S]*?value=\{otcPairingUri\}/);
		assert.match(
			panel,
			/aria-label=\{getPendingSessionButtonLabel\(pending\.session_id_hex,\s*isSelected\)\}/
		);
		assert.match(panel, /aria-pressed=\{isSelected\}/);
		assert.match(
			panel,
			/function\s+selectPendingSession[\s\S]*?announce\(message\)[\s\S]*?onStatus\(message\)/
		);
	});

	it('preserves accessible SVG markup in QrCodeSvg.svelte', () => {
		const qrSvg = readSrc('lib/components/QrCodeSvg.svelte');
		assert.match(qrSvg, /role="img"/);
		assert.match(qrSvg, /aria-label=\{label\}/);
	});
});
