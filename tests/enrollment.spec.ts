/**
 * Automatic Catbird Chat enrollment (`ensureChatEnrolled`): the state matrix the sign-in flow
 * relies on. The worker stands in for the WASM client; the PDS Spaces probe is answered by
 * `oauthPdsExchange` (400 InvalidRequest = supported, 501 = unsupported).
 */
import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';

import { isMlsOptedInForDid, REQUIRED_LABYRINTH_OAUTH_SCOPES, setMlsOptedInForDid } from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { getChatEnrollment } from '../src/lib/stores/enrollment.ts';
import {
	__setDeviceRecordRetryDelaysForTests,
	__setWorkerFactoryForTests,
	ensureChatEnrolled,
	logout,
	persistBrowserAuth
} from '../src/lib/wasm.ts';
import { accountDidHashHex, resetKeyStoreMemoryFallbackForTests } from '../src/lib/webcrypto-keystore.ts';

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

const DID = 'did:plc:enrollmentmatrix01';
const FULL = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];
const STATUS = {
	mailbox_space_uri: `at:space://${DID}/blue.catbird.labyrinth.mailbox/self`,
	epoch_seq: 1,
	has_recovery_code: false,
	has_passkey_prf: false,
	active_device_ids: ['99999999-9999-4999-8999-999999999999']
};

interface Counters {
	probes: number;
	opens: number;
	enrolls: number;
	pending: boolean;
}

function installWorker(opts: { spaces: boolean; enroll?: () => Promise<unknown>; pending?: boolean }) {
	const c: Counters = { probes: 0, opens: 0, enrolls: 0, pending: opts.pending ?? false };
	__setWorkerFactoryForTests(() => {
		const api: Partial<WorkerApi> = {
			oauthPdsExchange: async () => {
				c.probes += 1;
				return {
					status: opts.spaces ? 400 : 501,
					contentType: 'application/json',
					headers: [['content-type', 'application/json']],
					body: new TextEncoder().encode(
						JSON.stringify({ error: opts.spaces ? 'InvalidRequest' : 'XRPCNotSupported' })
					)
				};
			},
			openUnifiedClient: async (params) => {
				c.opens += 1;
				return {
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				};
			},
			setup: (async () => {}) as unknown as WorkerApi['setup'],
			enrollUnifiedDevice: (async () => {
				c.enrolls += 1;
				return opts.enroll ? opts.enroll() : STATUS;
			}) as unknown as WorkerApi['enrollUnifiedDevice'],
			isDeviceRecordPending: async () => c.pending,
			startBackgroundTasks: async () => {},
			stopBackgroundTasks: async () => {},
			retireCurrentDevice: async () => true,
			clearContentRootKey: async () => {},
			clearAuth: async () => {},
			closeUnifiedClient: async () => {},
			oauthLogout: async () => {},
			labyrinthStatus: async () => STATUS
		};
		const worker = new Proxy(api, {
			get: (target, name) =>
				name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
		});
		return { worker: worker as unknown as Remote<WorkerApi> };
	});
	return c;
}

describe('ensureChatEnrolled state matrix', () => {
	beforeEach(() => {
		for (const name of ['localStorage', 'sessionStorage']) {
			Object.defineProperty(globalThis, name, {
				value: new MemoryStorage(),
				configurable: true,
				writable: true
			});
		}
		resetKeyStoreMemoryFallbackForTests();
		__setDeviceRecordRetryDelaysForTests([1000]);
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.example.test',
			pds: 'https://pds.example.test',
			grantedScopes: FULL
		});
	});

	afterEach(async () => {
		await logout().catch(() => {});
		__setWorkerFactoryForTests(null);
		__setDeviceRecordRetryDelaysForTests(null);
	});

	it('supported PDS with all scopes enrolls, sets the marker and ends active', async () => {
		const c = installWorker({ spaces: true });
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(getChatEnrollment().state, 'active');
		assert.equal(c.enrolls, 1);
		assert.equal(isMlsOptedInForDid(DID), true);
	});

	it('unsupported PDS is blocked_spaces, leaves the marker unset and never initializes WASM', async () => {
		const c = installWorker({ spaces: false });
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'blocked_spaces');
		assert.equal(isMlsOptedInForDid(DID), false);
		assert.equal(c.opens, 0, 'initWasm (openUnifiedClient) must never run');
		assert.equal(c.enrolls, 0);
	});

	it('missing scopes is blocked_scopes and opens no client', async () => {
		const c = installWorker({ spaces: true });
		const result = await ensureChatEnrolled(DID, ['atproto']);
		assert.equal(result.state, 'blocked_scopes');
		assert.ok((result.missingScopes ?? []).length > 0);
		assert.equal(isMlsOptedInForDid(DID), false);
		assert.equal(c.opens, 0);
		assert.equal(c.enrolls, 0);
	});

	it('a pending device record keeps the marker, reports record_pending and schedules a retry', async () => {
		const c = installWorker({
			spaces: true,
			pending: true,
			enroll: async () => {
				throw new Error(
					'Internal error: DeviceRecordPending: createRecord blue.catbird.chat.device HTTP 503: {}'
				);
			}
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'record_pending');
		assert.equal(isMlsOptedInForDid(DID), true);
		assert.equal(c.enrolls, 1, 'the retry is scheduled, not run immediately');
	});

	it('a hard enrollment failure clears the marker and ends in error', async () => {
		installWorker({
			spaces: true,
			enroll: async () => {
				throw new Error('chat service refused this device');
			}
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'error');
		assert.match(result.message ?? '', /refused/);
		assert.equal(isMlsOptedInForDid(DID), false);
	});

	it('marker set and nothing owed activates without calling enrollUnifiedDevice or probing', async () => {
		setMlsOptedInForDid(DID, true);
		const c = installWorker({ spaces: true });
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(c.enrolls, 0);
		assert.equal(c.probes, 0);
		assert.ok(c.opens >= 1, "client is reopened on restore");
	});
});
