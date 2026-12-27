/**
 * Automatic Catbird Chat enrollment (`ensureChatEnrolled`): the state matrix the sign-in flow
 * relies on. The worker stands in for the WASM client; the PDS Spaces probe is answered by
 * `oauthPdsExchange` (400 InvalidRequest = supported, 501 = unsupported).
 */
import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';

import {
	isMlsOptedInForDid,
	REQUIRED_LABYRINTH_OAUTH_SCOPES,
	setMlsOptedInForDid
} from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { getChatEnrollment, resetChatEnrollment } from '../src/lib/stores/enrollment.ts';
import {
	__setDeviceRecordRetryDelaysForTests,
	__setWorkerFactoryForTests,
	ensureChatEnrolled,
	refreshChatEnrollment,
	logout,
	persistBrowserAuth
} from '../src/lib/wasm.ts';
import { isWelcomeDone } from '../src/lib/onboarding.ts';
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

const DID = 'did:plc:enrollmentmatrix01';
const FULL = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];
const STATUS = {
	mailbox_space_uri: `at:space://${DID}/blue.catbird.partridge.mailbox/self`,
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

function installWorker(opts: {
	spaces: boolean;
	probeStatus?: number;
	probeThrows?: () => boolean;
	extra?: Partial<WorkerApi>;
	enroll?: () => Promise<unknown>;
	pending?: boolean;
}) {
	const c: Counters = { probes: 0, opens: 0, enrolls: 0, pending: opts.pending ?? false };
	__setWorkerFactoryForTests(() => {
		const api: Partial<WorkerApi> = {
			oauthPdsExchange: async () => {
				c.probes += 1;
				if (opts.probeThrows?.()) throw new Error('network down');
				return {
					status: opts.probeStatus ?? (opts.spaces ? 400 : 501),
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
			labyrinthStatus: async () => STATUS,
			...opts.extra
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

	it('the marker is written only after enrollUnifiedDevice succeeds', async () => {
		let release!: () => void;
		const gate = new Promise<void>((r) => (release = r));
		let entered!: () => void;
		const inEnroll = new Promise<void>((r) => (entered = r));
		installWorker({
			spaces: true,
			enroll: async () => {
				entered();
				await gate;
				return STATUS;
			}
		});
		const flight = ensureChatEnrolled(DID, FULL);
		await inEnroll;
		assert.equal(
			isMlsOptedInForDid(DID),
			false,
			'no marker while the device is still being registered'
		);
		release();
		assert.equal((await flight).state, 'active');
		assert.equal(isMlsOptedInForDid(DID), true);
	});

	it('an enrollment that finishes after sign-out does not write the marker back', async () => {
		let release!: () => void;
		const gate = new Promise<void>((r) => (release = r));
		let entered!: () => void;
		const inEnroll = new Promise<void>((r) => (entered = r));
		installWorker({
			spaces: true,
			enroll: async () => {
				entered();
				await gate;
				return STATUS;
			}
		});
		const flight = ensureChatEnrolled(DID, FULL);
		await inEnroll;
		await logout();
		release();
		assert.equal((await flight).state, 'idle');
		assert.equal(
			isMlsOptedInForDid(DID),
			false,
			'sign-out cleared the marker; a late success must not restore it'
		);
	});

	it('a first enrollment cut off by a reload enrolls again on the next load', async () => {
		// First load: the tab goes away while the device is being registered.
		let entered!: () => void;
		const inEnroll = new Promise<void>((r) => (entered = r));
		installWorker({
			spaces: true,
			enroll: async () => {
				entered();
				return new Promise(() => {});
			}
		});
		void ensureChatEnrolled(DID, FULL);
		await inEnroll;
		// Reload: only localStorage survives. A new epoch stands in for the fresh module state.
		resetChatEnrollment();
		assert.equal(isMlsOptedInForDid(DID), false, 'an interrupted enrollment leaves no marker');
		const c = installWorker({ spaces: true });
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(c.probes, 1, 'the full path runs, not the enrolled fast path');
		assert.equal(c.enrolls, 1, 'enrollUnifiedDevice runs again');
		assert.equal(isMlsOptedInForDid(DID), true);
	});

	it('marker set and nothing owed activates without calling enrollUnifiedDevice or probing', async () => {
		setMlsOptedInForDid(DID, true);
		const c = installWorker({ spaces: true });
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(c.enrolls, 0);
		assert.equal(c.probes, 0);
		assert.ok(c.opens >= 1, 'client is reopened on restore');
	});

	it('a probe network failure is an error (not blocked_spaces) and Retry re-runs enrollment', async () => {
		let down = true;
		const c = installWorker({ spaces: true, probeThrows: () => down });
		const first = await ensureChatEnrolled(DID, FULL);
		assert.equal(first.state, 'error');
		assert.equal(isMlsOptedInForDid(DID), false);
		down = false;
		const retried = await refreshChatEnrollment(DID);
		assert.equal(retried.state, 'active');
		assert.equal(c.enrolls, 1);
	});

	it('a 503 probe is an error, not blocked_spaces', async () => {
		installWorker({ spaces: true, probeStatus: 503 });
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'error');
	});

	it('Retry after a hard enrollment failure runs enrollment again', async () => {
		let fail = true;
		installWorker({
			spaces: true,
			enroll: async () => {
				if (fail) throw new Error('chat service refused this device');
				return STATUS;
			}
		});
		assert.equal((await ensureChatEnrolled(DID, FULL)).state, 'error');
		fail = false;
		assert.equal((await refreshChatEnrollment(DID)).state, 'active');
	});

	it('sign-out during a slow flight discards it; the next sign-in starts fresh', async () => {
		let release!: () => void;
		const gate = new Promise<void>((r) => (release = r));
		const c = installWorker({
			spaces: true,
			extra: {
				oauthPdsExchange: (async () => {
					await gate;
					return {
						status: 400,
						contentType: 'application/json',
						headers: [],
						body: new TextEncoder().encode('{}')
					};
				}) as unknown as WorkerApi['oauthPdsExchange']
			}
		});
		const stale = ensureChatEnrolled(DID, FULL);
		await logout();
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.example.test',
			pds: 'https://pds.example.test',
			grantedScopes: FULL
		});
		const fresh = ensureChatEnrolled(DID, FULL);
		assert.equal(getChatEnrollment().state, 'checking');
		release();
		assert.equal((await stale).state, 'idle');
		assert.equal((await fresh).state, 'active');
		assert.equal(c.enrolls, 1);
	});

	it('several devices with archive_established undefined does not lock the device out', async () => {
		installWorker({
			spaces: true,
			enroll: async () => ({ ...STATUS, active_device_ids: ['a', 'b'] })
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
	});

	it('several devices, archive_established false and no conversations needs_restore', async () => {
		installWorker({
			spaces: true,
			enroll: async () => ({
				...STATUS,
				active_device_ids: ['a', 'b'],
				archive_established: false
			}),
			extra: {
				labyrinthStatus: (async () => ({
					...STATUS,
					active_device_ids: ['a', 'b'],
					archive_established: false
				})) as unknown as WorkerApi['labyrinthStatus']
			}
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'needs_restore');
	});

	it('a pending device with no other device to approve it is told to unlock or start fresh', async () => {
		const own = '11111111-1111-4111-8111-111111111111';
		installWorker({
			spaces: true,
			enroll: async () => ({ ...STATUS, active_device_ids: [], current_device_id: own }),
			extra: {
				labyrinthStatus: (async () => ({
					...STATUS,
					active_device_ids: [],
					current_device_id: own
				})) as unknown as WorkerApi['labyrinthStatus'],
				isDevicePendingApproval: (async () =>
					true) as unknown as WorkerApi['isDevicePendingApproval'],
				listRegisteredDevices: (async () => [
					{
						device_id: own,
						status: 'pending_approval',
						pending_approval: true,
						is_current_device: true
					},
					// A signed-out (revoked) earlier device is listed too and cannot approve.
					{ device_id: '33333333-3333-4333-8333-333333333333', status: 'revoked' }
				]) as unknown as WorkerApi['listRegisteredDevices']
			}
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'needs_restore');
		assert.equal(result.approverAvailable, false);
		assert.match(result.message ?? '', /sign out and sign back in/i);
		assert.doesNotMatch(result.message ?? '', /found an encrypted backup/i);
	});

	it('a pending device with an active sibling is asked to approve from it', async () => {
		const own = '11111111-1111-4111-8111-111111111111';
		const sibling = '22222222-2222-4222-8222-222222222222';
		installWorker({
			spaces: true,
			enroll: async () => ({ ...STATUS, active_device_ids: [sibling], current_device_id: own }),
			extra: {
				labyrinthStatus: (async () => ({
					...STATUS,
					active_device_ids: [sibling],
					current_device_id: own
				})) as unknown as WorkerApi['labyrinthStatus'],
				isDevicePendingApproval: (async () =>
					true) as unknown as WorkerApi['isDevicePendingApproval'],
				listRegisteredDevices: (async () => [
					{ device_id: own, status: 'pending_approval', pending_approval: true, is_current: true },
					{ device_id: sibling, status: 'dormant' }
				]) as unknown as WorkerApi['listRegisteredDevices']
			}
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'needs_restore');
		assert.equal(result.approverAvailable, true);
		assert.match(result.message ?? '', /approve this one/i);
	});

	it('a device already enrolled before this sign-in skips the welcome flow (flag backfilled)', async () => {
		setMlsOptedInForDid(DID, true);
		installWorker({ spaces: true });
		assert.equal(isWelcomeDone(DID), false);
		await ensureChatEnrolled(DID, FULL);
		assert.equal(isWelcomeDone(DID), true);
	});

	it('a brand-new account still sees the welcome flow', async () => {
		installWorker({ spaces: true });
		await ensureChatEnrolled(DID, FULL);
		assert.equal(isWelcomeDone(DID), false);
	});
	it('shows sign-in-again when the core refuses the granted scopes', async () => {
		installWorker({
			spaces: true,
			enroll: async () => {
				throw new Error(
					'Spaces-required gate blocked enrollment: Re-authentication is required to grant ATProto Spaces backup permissions (space:x). Standard Bluesky DMs remain available.'
				);
			}
		});
		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'blocked_scopes');
		assert.equal(getChatEnrollment().state, 'blocked_scopes');
	});
});
