/**
 * Fixes from the Dec 2026 QA pass of catmos.catbird.blue:
 * - A: signed-in-only pages wait for the session restore before saying "Sign in first".
 * - B: a wasm trap (Rust panic -> `unreachable`) restarts the worker instead of retrying on the
 *   poisoned instance; client open / OAuth bind calls never interleave; trap text is humanized.
 */
import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';

import { signedInPageGate } from '../src/lib/auth-gate.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES, setMlsOptedInForDid } from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import {
	__getWorkerStateForTests,
	__restoreAuthOnNextOpenForTests,
	__setWorkerFactoryForTests,
	ensureChatEnrolled,
	logout,
	persistBrowserAuth,
	tryRestoreSession
} from '../src/lib/wasm.ts';
import {
	createSerialQueue,
	humanizeWasmError,
	isWasmTrap,
	WASM_TRAP_MESSAGE
} from '../src/lib/wasm-recovery.ts';
import {
	accountDidHashHex,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';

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

describe('A: signed-in-only page gate', () => {
	const base = { hasUser: false, loading: false, waitingForOAuth: false, error: null };

	it('keeps restoring until the first restore attempt settles (hard load)', () => {
		assert.equal(signedInPageGate({ ...base, restoreSettled: false }), 'restoring');
		assert.equal(signedInPageGate({ ...base, loading: true, restoreSettled: true }), 'restoring');
		assert.equal(
			signedInPageGate({ ...base, waitingForOAuth: true, restoreSettled: true }),
			'restoring'
		);
	});

	it('renders the page as soon as a user exists', () => {
		assert.equal(signedInPageGate({ ...base, hasUser: true, restoreSettled: false }), 'signed_in');
	});

	it('distinguishes a failed restore from being signed out', () => {
		assert.equal(
			signedInPageGate({ ...base, error: 'network down', restoreSettled: true }),
			'restore_failed'
		);
		assert.equal(signedInPageGate({ ...base, restoreSettled: true }), 'signed_out');
	});
});

describe('B: wasm trap detection and messages', () => {
	it('recognizes traps and Rust panics', () => {
		assert.equal(isWasmTrap(new WebAssembly.RuntimeError('unreachable')), true);
		assert.equal(isWasmTrap(new Error('unreachable')), true);
		assert.equal(isWasmTrap('RefCell already borrowed'), true);
		assert.equal(isWasmTrap(new Error("panicked at 'already mutably borrowed'")), true);
		assert.equal(isWasmTrap(new Error('HTTP 503 from the delivery service')), false);
		assert.equal(isWasmTrap(null), false);
	});

	it('never shows raw trap text', () => {
		assert.equal(humanizeWasmError(new WebAssembly.RuntimeError('unreachable')), WASM_TRAP_MESSAGE);
		assert.equal(humanizeWasmError('unreachable'), WASM_TRAP_MESSAGE);
		assert.equal(humanizeWasmError(new Error('Network is down')), 'Network is down');
	});
});

describe('B: serial queue for client open / OAuth bind', () => {
	it('runs overlapping tasks one at a time in call order', async () => {
		const run = createSerialQueue();
		const log: string[] = [];
		const task = (name: string, ms: number) => () =>
			new Promise<string>((resolve) => {
				log.push(`${name}:start`);
				setTimeout(() => {
					log.push(`${name}:end`);
					resolve(name);
				}, ms);
			});
		const results = await Promise.all([
			run(task('open', 20)),
			run(task('bind', 1)),
			run(task('open2', 1))
		]);
		assert.deepEqual(results, ['open', 'bind', 'open2']);
		assert.deepEqual(log, [
			'open:start',
			'open:end',
			'bind:start',
			'bind:end',
			'open2:start',
			'open2:end'
		]);
	});

	it('keeps going after a task rejects', async () => {
		const run = createSerialQueue();
		await assert.rejects(
			run(() => Promise.reject(new Error('boom'))),
			/boom/
		);
		assert.equal(await run(() => 'next'), 'next');
	});
});

const DID = 'did:plc:wasmtrapreset0001';
const SCOPES = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];
const STATUS = {
	mailbox_space_uri: `at:space://${DID}/blue.catbird.partridge.mailbox/self`,
	epoch_seq: 1,
	has_recovery_code: true,
	has_passkey_prf: false,
	active_device_ids: ['99999999-9999-4999-8999-999999999999']
};

interface FakeWorker {
	calls: string[];
}

/** Worker #1 traps on open (poisoned instance); later workers behave. */
function installWorkers(): FakeWorker[] {
	const created: FakeWorker[] = [];
	__setWorkerFactoryForTests(() => {
		const index = created.length;
		const record: FakeWorker = { calls: [] };
		created.push(record);
		const api: Partial<WorkerApi> = {
			oauthRestoreSession: async () => {
				record.calls.push('restore');
				return {
					did: DID,
					handle: 'alice.example.test',
					pds: 'https://pds.example.test',
					grantedScopes: SCOPES
				};
			},
			openUnifiedClient: async (params) => {
				record.calls.push('open');
				if (index === 0) throw new WebAssembly.RuntimeError('unreachable');
				return {
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				};
			},
			isDeviceRecordPending: async () => false,
			labyrinthStatus: async () => STATUS
		};
		const worker = new Proxy(api, {
			get: (target, name) =>
				name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
		});
		return { worker: worker as unknown as Remote<WorkerApi> };
	});
	return created;
}

describe('B: Retry after a wasm trap uses a fresh worker', () => {
	beforeEach(() => {
		for (const name of ['localStorage', 'sessionStorage']) {
			Object.defineProperty(globalThis, name, {
				value: new MemoryStorage(),
				configurable: true,
				writable: true
			});
		}
		resetKeyStoreMemoryFallbackForTests();
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.example.test',
			pds: 'https://pds.example.test',
			grantedScopes: SCOPES
		});
	});

	afterEach(async () => {
		await logout().catch(() => {});
		__setWorkerFactoryForTests(null);
	});

	it('tears down the poisoned worker, shows a human message, and restores auth on retry', async () => {
		setMlsOptedInForDid(DID, true);
		const workers = installWorkers();
		assert.ok(await tryRestoreSession());

		const failed = await ensureChatEnrolled(DID, SCOPES);
		assert.equal(failed.state, 'error');
		assert.equal(failed.message, WASM_TRAP_MESSAGE);
		assert.equal(__getWorkerStateForTests().hasWorker, false, 'poisoned worker dropped');
		assert.equal(__restoreAuthOnNextOpenForTests(), true);

		const retried = await ensureChatEnrolled(DID, SCOPES);
		assert.notEqual(retried.state, 'error', `retry failed: ${retried.message ?? ''}`);
		assert.equal(workers.length, 2, 'retry ran on a new worker');
		assert.deepEqual(
			workers[1].calls.slice(0, 2),
			['restore', 'open'],
			'the new worker loads the OAuth session before the client binds it'
		);
		assert.equal(__restoreAuthOnNextOpenForTests(), false);
	});
});
