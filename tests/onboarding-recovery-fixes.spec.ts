import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';

import { auth, validateLoginIdentifier } from '../src/lib/stores/auth.ts';
import {
	DEVICE_AWAITING_APPROVAL_COPY,
	RESTORED_BUT_AWAITING_APPROVAL_COPY
} from '../src/lib/backup-copy.ts';
import { __setWorkerFactoryForTests, persistBrowserAuth } from '../src/lib/wasm.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CATMOS_ROOT = path.resolve(__dirname, '..');

class MemoryStorage implements Storage {
	#map = new Map<string, string>();
	get length(): number {
		return this.#map.size;
	}
	clear(): void {
		this.#map.clear();
	}
	getItem(key: string): string | null {
		return this.#map.get(key) ?? null;
	}
	key(index: number): string | null {
		return Array.from(this.#map.keys())[index] ?? null;
	}
	removeItem(key: string): void {
		this.#map.delete(key);
	}
	setItem(key: string, value: string): void {
		this.#map.set(key, String(value));
	}
}

function readSource(relPath: string): string {
	return fs.readFileSync(path.join(CATMOS_ROOT, relPath), 'utf8');
}

describe('validateLoginIdentifier plain-language Bluesky handle errors', () => {
	it('omits DID / did:plc / did:web jargon for empty, whitespace, email, and malformed handle inputs', () => {
		const nonDidInvalidInputs = [
			'',
			'   ',
			'@',
			'alice bsky.social',
			'alice@example.com',
			'singleword',
			'bad_handle'
		];
		for (const input of nonDidInvalidInputs) {
			const result = validateLoginIdentifier(input);
			assert.equal(result.ok, false, `expected "${input}" to be invalid`);
			if (!result.ok) {
				assert.doesNotMatch(
					result.error,
					/\bDID\b|did:plc|did:web/i,
					`error for "${input}" should not mention DID jargon: ${result.error}`
				);
				assert.match(result.error, /Bluesky handle/i);
			}
		}
	});

	it('preserves did:plc and did:web support and targeted errors when input begins with did:', () => {
		assert.deepEqual(validateLoginIdentifier('did:plc:abcdefghijklmnopqrstuvwx'), {
			ok: true,
			identifier: 'did:plc:abcdefghijklmnopqrstuvwx'
		});
		assert.deepEqual(validateLoginIdentifier('did:web:catbird.blue'), {
			ok: true,
			identifier: 'did:web:catbird.blue'
		});

		const badPlc = validateLoginIdentifier('did:plc:short');
		assert.equal(badPlc.ok, false);
		if (!badPlc.ok) assert.match(badPlc.error, /did:plc/);

		const badWeb = validateLoginIdentifier('did:web:');
		assert.equal(badWeb.ok, false);
		if (!badWeb.ok) assert.match(badWeb.error, /did:web/);

		const badMethod = validateLoginIdentifier('did:key:z123');
		assert.equal(badMethod.ok, false);
		if (!badMethod.ok) assert.match(badMethod.error, /did:plc and did:web/);
	});
});

describe('AuthStore restoreFailed flag lifecycle', () => {
	beforeEach(() => {
		const local = new MemoryStorage();
		const session = new MemoryStorage();
		Object.defineProperty(globalThis, 'localStorage', {
			value: local,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: session,
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'window', {
			value: {
				location: { origin: 'https://chat.catbird.blue', href: 'https://chat.catbird.blue/' },
				addEventListener: () => {},
				removeEventListener: () => {}
			},
			configurable: true,
			writable: true
		});
		auth.clearError();
	});

	it('sets restoreFailed only when tryRestore catches an error and resets on startLogin, clearError, and logout', async () => {
		persistBrowserAuth('did:plc:restorefail00000000000001', 'petrel-oauth', {
			handle: 'alice.bsky.social',
			pds: 'https://bsky.social',
			grantedScopes: ['atproto']
		});

		const failingWorker = {
			oauthRestoreSession: async () => {
				throw new Error('Temporary network error restoring session');
			},
			clearContentRootKey: async () => {},
			oauthLogout: async () => {},
			clearAuth: async () => {},
			closeUnifiedClient: async () => {},
			unsubscribeAllEvents: async () => {}
		} as unknown as Remote<WorkerApi>;

		__setWorkerFactoryForTests(() => ({
			worker: failingWorker,
			rawWorker: { terminate: () => {} }
		}));

		try {
			assert.equal(get(auth).restoreFailed, false);

			await auth.tryRestore();
			assert.equal(get(auth).restoreFailed, true);
			assert.match(get(auth).error ?? '', /Temporary network error/);

			// clearError resets restoreFailed
			auth.clearError();
			assert.equal(get(auth).restoreFailed, false);
			assert.equal(get(auth).error, null);

			// Validation error in startLogin does NOT set restoreFailed
			await auth.tryRestore();
			assert.equal(get(auth).restoreFailed, true);
			await auth.startLogin('not-a-valid-handle');
			assert.equal(get(auth).restoreFailed, false);
			assert.match(get(auth).error ?? '', /Bluesky handle/i);

			// logout resets restoreFailed
			await auth.tryRestore();
			assert.equal(get(auth).restoreFailed, true);
			await auth.logout();
			assert.equal(get(auth).restoreFailed, false);
			assert.equal(get(auth).error, null);
		} finally {
			__setWorkerFactoryForTests(null);
		}
	});
});

describe('Restore reset, pairing copy, jargon removal, and /join accessibility contracts', () => {
	it('StepRestore separates onResetAccount from onSignOut, confirms deletion, and keeps Sign out visible', () => {
		const stepRestore = readSource('src/lib/components/welcome/StepRestore.svelte');
		assert.match(stepRestore, /onResetAccount\??\s*:\s*\(\)\s*=>\s*Promise<void>\s*\|\s*void/);
		assert.match(stepRestore, /data-testid="restore-start-fresh-btn"/);
		assert.match(stepRestore, /data-testid="restore-reset-confirm"/);
		assert.match(stepRestore, /data-testid="restore-reset-confirm-btn"/);
		assert.match(stepRestore, /data-testid="restore-sign-out-btn"/);
		assert.match(stepRestore, /Your Bluesky account stays intact\./);
		// Start fresh is shown only when approverAvailable is false and enters confirmation mode
		assert.match(stepRestore, /\{#if !approverAvailable && onResetAccount\}[\s\S]*?Start fresh/);
		assert.match(stepRestore, /onclick=\{\(\)\s*=>\s*goto\('reset'\)\}/);
		// Sign out is rendered unconditionally whenever onSignOut is passed
		assert.match(
			stepRestore,
			/\{#if onSignOut\}\s*<button[\s\S]*?data-testid="restore-sign-out-btn"[\s\S]*?Sign out/
		);
	});

	it('/welcome and /join wire onResetAccount to auth.deleteAccountData and /join preserves pending invite link', () => {
		const welcomePage = readSource('src/routes/welcome/+page.svelte');
		assert.match(welcomePage, /async function resetAccount\(\)/);
		assert.match(welcomePage, /await auth\.deleteAccountData\(user\.did\)/);
		assert.match(welcomePage, /onResetAccount=\{resetAccount\}/);
		assert.match(welcomePage, /<StepHello[\s\S]*?onSignOut=\{signOut\}/);

		const joinPage = readSource('src/routes/join/+page.svelte');
		assert.match(joinPage, /async function handleResetAccount\(\)/);
		assert.match(
			joinPage,
			/async function handleResetAccount\(\)[\s\S]*?await auth\.deleteAccountData\(user\.did\)[\s\S]*?savePendingInviteLink\(preserved\)/
		);
		assert.match(joinPage, /onResetAccount=\{handleResetAccount\}/);
	});

	it('all pairing and approval copy matches Settings → Account & security → Backup and devices', () => {
		const expectedPrefix = 'Settings → Account & security → Backup and devices';
		const pairingPanel = readSource('src/lib/components/welcome/PairingPanel.svelte');
		const authScreen = readSource('src/lib/components/AuthScreen.svelte');

		assert.ok(!pairingPanel.includes('Settings → Encrypted backup'));
		assert.ok(!authScreen.includes('Settings → Encrypted backup'));

		const linkPath = `${expectedPrefix} → Link a device`;
		const pairingMatches = pairingPanel.match(
			/Settings → Account & security → Backup and devices → Link a device/g
		);
		assert.equal(pairingMatches?.length, 2, 'Both PairingPanel instruction branches must use exact path');
		assert.ok(authScreen.includes(linkPath), 'AuthScreen QR login panel must use exact path');

		const devicesPath = `${expectedPrefix} → Your devices`;
		assert.ok(DEVICE_AWAITING_APPROVAL_COPY.includes(devicesPath));
		assert.ok(RESTORED_BUT_AWAITING_APPROVAL_COPY.includes(devicesPath));
	});

	it('AuthScreen gates Try restoring previous session on $auth.restoreFailed', () => {
		const authScreen = readSource('src/lib/components/AuthScreen.svelte');
		assert.match(
			authScreen,
			/\{#if \$auth\.restoreFailed\}[\s\S]*?Try restoring previous session[\s\S]*?\{\/if\}/
		);
	});

	it('entry screens contain no MLS or ATProto Spaces terminology', () => {
		const entryFiles = [
			'src/lib/components/AuthScreen.svelte',
			'src/lib/components/welcome/StepProtect.svelte',
			'src/lib/components/welcome/BlockedCard.svelte',
			'src/routes/join/+page.svelte'
		];
		for (const file of entryFiles) {
			const src = readSource(file);
			const markup = src
				.replace(/<script\b[^>]*>[\s\S]*?<\/script>/g, '')
				.replace(/<style\b[^>]*>[\s\S]*?<\/style>/g, '');
			assert.doesNotMatch(markup, /\bMLS\b/, `${file} markup must not mention MLS`);
			assert.doesNotMatch(
				markup,
				/ATProto Spaces/i,
				`${file} markup must not mention ATProto Spaces`
			);
		}
	});

	it('/join exposes invite format guidance and handle input enterkeyhint + aria-describedby, and StepHello offers Sign out while busy', () => {
		const joinPage = readSource('src/routes/join/+page.svelte');
		assert.match(joinPage, /id="group-invite-link"[\s\S]*?placeholder="https:\/\/catbird\.blue\/join#\.\.\."/);
		assert.match(joinPage, /id="group-invite-hint"/);
		assert.match(joinPage, /id="join-login-handle"[\s\S]*?enterkeyhint="go"/);
		assert.match(
			joinPage,
			/id="join-login-handle"[\s\S]*?aria-describedby=\{loginValidationError \? 'join-login-handle-error' : undefined\}/
		);
		assert.match(joinPage, /id="join-login-handle-error"/);

		const stepHello = readSource('src/lib/components/welcome/StepHello.svelte');
		assert.match(stepHello, /onSignOut\??\s*:\s*\(\)\s*=>\s*void/);
		assert.match(stepHello, /<button type="button" class="catmos-btn-ghost" onclick=\{onSignOut\}>Sign out<\/button>/);
	});
});
