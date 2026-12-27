import assert from 'node:assert/strict';
import { afterEach, beforeEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';

import {
	CHAT_DATA_GENERATION,
	getChatDataGenerationForDid,
	isMlsOptedInForDid,
	isUnsupportedDataGenerationError,
	REQUIRED_LABYRINTH_OAUTH_SCOPES,
	setChatDataGenerationForDid,
	setMlsOptedInForDid
} from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { isWelcomeDone, setWelcomeDone } from '../src/lib/onboarding.ts';
import { resetChatEnrollment } from '../src/lib/stores/enrollment.ts';
import {
	__setWorkerFactoryForTests,
	ensureChatEnrolled,
	getOrCreateBrowserDeviceId,
	logout,
	persistBrowserAuth,
	readBrowserDeviceId
} from '../src/lib/wasm.ts';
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

const DID = 'did:plc:pq0010cutovertest01';
const FULL = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];
const STATUS = {
	mailbox_space_uri: `at:space://${DID}/blue.catbird.partridge.mailbox/self`,
	epoch_seq: 1,
	has_recovery_code: false,
	has_passkey_prf: false,
	active_device_ids: ['99999999-9999-4999-8999-999999999999']
};

describe('OpenMLS 0.10 / PQ 0x0010 browser data-generation cutover', () => {
	beforeEach(() => {
		for (const name of ['localStorage', 'sessionStorage']) {
			Object.defineProperty(globalThis, name, {
				value: new MemoryStorage(),
				configurable: true,
				writable: true
			});
		}
		resetKeyStoreMemoryFallbackForTests();
		resetChatEnrollment();
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.test',
			pds: 'https://pds.test',
			grantedScopes: FULL
		});
	});

	afterEach(async () => {
		await logout().catch(() => {});
		__setWorkerFactoryForTests(null);
		resetChatEnrollment();
	});

	it('recognizes both WASM and native unsupported local data generation errors', () => {
		assert.equal(
			isUnsupportedDataGenerationError(
				new Error(
					'Unsupported local chat data generation: expected 2026-12-pq0010, found pre-cutover'
				)
			),
			true
		);
		assert.equal(
			isUnsupportedDataGenerationError('LocalStateFormatUnsupported { found: 1, required: 2 }'),
			true
		);
		assert.equal(isUnsupportedDataGenerationError(new Error('network timeout')), false);
	});

	it('resets pre-cutover OPFS database, rotates device ID, clears welcome flag, and re-enrolls', async () => {
		const didHash = await accountDidHashHex(DID);
		const preCutoverDeviceId = getOrCreateBrowserDeviceId(didHash);
		setMlsOptedInForDid(DID, true);
		setWelcomeDone(DID, true);

		let resetCalls = 0;
		let openCalls = 0;
		let enrollCalls = 0;
		let openedAfterReset = false;
		let workerInstanceCount = 0;
		let restoredOAuthWorkerId = 0;
		const replacementEvents: string[] = [];

		__setWorkerFactoryForTests(() => {
			const instanceId = ++workerInstanceCount;
			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => {
					restoredOAuthWorkerId = instanceId;
					replacementEvents.push(`restore:${instanceId}`);
					return { did: DID, handle: 'alice.test', pds: 'https://pds.test', grantedScopes: FULL };
				},
				oauthPdsExchange: async () => {
					replacementEvents.push(`probe:${instanceId}`);
					return {
						status: 400,
						contentType: 'application/json',
						headers: [['content-type', 'application/json']],
						body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
					};
				},
				openUnifiedClient: async (params) => {
					openCalls += 1;
					replacementEvents.push(`open:${instanceId}`);
					if (!openedAfterReset) {
						throw new Error(
							'Unsupported local chat data generation: expected 2026-12-pq0010, found 0x004d'
						);
					}
					return {
						accountDid: params.accountDid,
						accountDidHash: didHash,
						localStateWasReset: false
					};
				},
				resetLocalDatabase: async (accountDid: string) => {
					assert.equal(accountDid, DID);
					resetCalls += 1;
					openedAfterReset = true;
				},
				setup: (async () => {}) as unknown as WorkerApi['setup'],
				enrollUnifiedDevice: (async () => {
					enrollCalls += 1;
					return STATUS;
				}) as unknown as WorkerApi['enrollUnifiedDevice'],
				isDeviceRecordPending: async () => false,
				startBackgroundTasks: async () => {},
				stopBackgroundTasks: async () => {},
				labyrinthStatus: async () => STATUS
			};
			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return { worker: worker as unknown as Remote<WorkerApi> };
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(resetCalls, 1);
		assert.equal(enrollCalls, 1);
		assert.ok(openCalls >= 2);
		assert.equal(workerInstanceCount, 2);
		assert.equal(restoredOAuthWorkerId, 2);
		assert.ok(
			replacementEvents.indexOf('restore:2') !== -1 &&
				replacementEvents.indexOf('restore:2') < replacementEvents.indexOf('probe:2'),
			`expected OAuth restore on replacement worker before probe, got ${JSON.stringify(replacementEvents)}`
		);
		assert.equal(isMlsOptedInForDid(DID), true);
		assert.equal(isWelcomeDone(DID), false);
		assert.equal(getChatDataGenerationForDid(DID), CHAT_DATA_GENERATION);
		const newDeviceId = readBrowserDeviceId(didHash);
		assert.ok(newDeviceId && newDeviceId !== preCutoverDeviceId);
	});

	it('proactively resets when stored generation tag differs from 2026-12-pq0010', async () => {
		const didHash = await accountDidHashHex(DID);
		setMlsOptedInForDid(DID, true);
		setChatDataGenerationForDid(DID, '2026-11-xwing-0x004d');

		let resetCalls = 0;
		let enrollCalls = 0;

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				oauthPdsExchange: async () => ({
					status: 400,
					contentType: 'application/json',
					headers: [['content-type', 'application/json']],
					body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
				}),
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: didHash,
					localStateWasReset: false
				}),
				resetLocalDatabase: async () => {
					resetCalls += 1;
				},
				setup: (async () => {}) as unknown as WorkerApi['setup'],
				enrollUnifiedDevice: (async () => {
					enrollCalls += 1;
					return STATUS;
				}) as unknown as WorkerApi['enrollUnifiedDevice'],
				isDeviceRecordPending: async () => false,
				startBackgroundTasks: async () => {},
				stopBackgroundTasks: async () => {},
				labyrinthStatus: async () => STATUS
			};
			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return { worker: worker as unknown as Remote<WorkerApi> };
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(resetCalls, 1);
		assert.equal(enrollCalls, 1);
		assert.equal(getChatDataGenerationForDid(DID), CHAT_DATA_GENERATION);
	});

	it('preserves opt-in, device ID, and generation state when resetLocalDatabase fails, then recovers on retry', async () => {
		const didHash = await accountDidHashHex(DID);
		const preCutoverDeviceId = getOrCreateBrowserDeviceId(didHash);
		setMlsOptedInForDid(DID, true);
		setWelcomeDone(DID, true);

		let resetAttempts = 0;
		let openedAfterReset = false;
		let enrollCalls = 0;

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => ({
					did: DID,
					handle: 'alice.test',
					pds: 'https://pds.test',
					grantedScopes: FULL
				}),
				oauthPdsExchange: async () => ({
					status: 400,
					contentType: 'application/json',
					headers: [['content-type', 'application/json']],
					body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
				}),
				openUnifiedClient: async (params) => {
					if (!openedAfterReset) {
						throw new Error(
							'Unsupported local chat data generation: expected 2026-12-pq0010, found 0x004d'
						);
					}
					return {
						accountDid: params.accountDid,
						accountDidHash: didHash,
						localStateWasReset: false
					};
				},
				resetLocalDatabase: async () => {
					resetAttempts += 1;
					if (resetAttempts === 1) {
						throw new Error('OPFS busy');
					}
					openedAfterReset = true;
				},
				setup: (async () => {}) as unknown as WorkerApi['setup'],
				enrollUnifiedDevice: (async () => {
					enrollCalls += 1;
					return STATUS;
				}) as unknown as WorkerApi['enrollUnifiedDevice'],
				isDeviceRecordPending: async () => false,
				startBackgroundTasks: async () => {},
				stopBackgroundTasks: async () => {},
				labyrinthStatus: async () => STATUS
			};
			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return { worker: worker as unknown as Remote<WorkerApi> };
		});

		const first = await ensureChatEnrolled(DID, FULL);
		assert.equal(first.state, 'error');
		assert.equal(resetAttempts, 1);
		assert.equal(enrollCalls, 0);
		assert.equal(readBrowserDeviceId(didHash), preCutoverDeviceId);
		assert.equal(isMlsOptedInForDid(DID), true);
		assert.equal(isWelcomeDone(DID), true);
		assert.equal(getChatDataGenerationForDid(DID), null);

		const second = await ensureChatEnrolled(DID, FULL);
		assert.equal(second.state, 'active');
		assert.equal(resetAttempts, 2);
		assert.equal(enrollCalls, 1);
		assert.equal(getChatDataGenerationForDid(DID), CHAT_DATA_GENERATION);
		const newDeviceId = readBrowserDeviceId(didHash);
		assert.ok(newDeviceId && newDeviceId !== preCutoverDeviceId);
	});

	it('recovers stale pre-cutover database on fresh enrollment when opt-in marker is unset', async () => {
		const didHash = await accountDidHashHex(DID);
		const staleDeviceId = getOrCreateBrowserDeviceId(didHash);
		assert.equal(isMlsOptedInForDid(DID), false);

		let resetCalls = 0;
		let openedAfterReset = false;
		let enrolledDeviceId = '';

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				oauthPdsExchange: async () => ({
					status: 400,
					contentType: 'application/json',
					headers: [['content-type', 'application/json']],
					body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
				}),
				openUnifiedClient: async (params) => {
					if (!openedAfterReset) {
						throw new Error(
							'Unsupported local chat data generation: expected 2026-12-pq0010, found pre-cutover'
						);
					}
					enrolledDeviceId = params.deviceId;
					return {
						accountDid: params.accountDid,
						accountDidHash: didHash,
						localStateWasReset: false
					};
				},
				resetLocalDatabase: async () => {
					resetCalls += 1;
					openedAfterReset = true;
				},
				setup: (async () => {}) as unknown as WorkerApi['setup'],
				enrollUnifiedDevice: (async () => STATUS) as unknown as WorkerApi['enrollUnifiedDevice'],
				isDeviceRecordPending: async () => false,
				startBackgroundTasks: async () => {},
				stopBackgroundTasks: async () => {},
				labyrinthStatus: async () => STATUS
			};
			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return { worker: worker as unknown as Remote<WorkerApi> };
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(resetCalls, 1);
		assert.ok(enrolledDeviceId && enrolledDeviceId !== staleDeviceId);
		assert.equal(isMlsOptedInForDid(DID), true);
		assert.equal(getChatDataGenerationForDid(DID), CHAT_DATA_GENERATION);
	});

	it('rotates device ID and re-enrolls when WasmMlsClient.openAsync auto-resets legacy OPFS state', async () => {
		const didHash = await accountDidHashHex(DID);
		const preCutoverDeviceId = getOrCreateBrowserDeviceId(didHash);
		setMlsOptedInForDid(DID, true);
		setWelcomeDone(DID, true);

		let openCalls = 0;
		let resetCalls = 0;
		let enrollCalls = 0;
		let enrolledDeviceId = '';

		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				oauthPdsExchange: async () => ({
					status: 400,
					contentType: 'application/json',
					headers: [['content-type', 'application/json']],
					body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
				}),
				openUnifiedClient: async (params) => {
					openCalls += 1;
					enrolledDeviceId = params.deviceId;
					return {
						accountDid: params.accountDid,
						accountDidHash: didHash,
						localStateWasReset: openCalls === 1
					};
				},
				resetLocalDatabase: async () => {
					resetCalls += 1;
				},
				setup: (async () => {}) as unknown as WorkerApi['setup'],
				enrollUnifiedDevice: (async () => {
					enrollCalls += 1;
					return STATUS;
				}) as unknown as WorkerApi['enrollUnifiedDevice'],
				isDeviceRecordPending: async () => false,
				startBackgroundTasks: async () => {},
				stopBackgroundTasks: async () => {},
				labyrinthStatus: async () => STATUS
			};
			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return { worker: worker as unknown as Remote<WorkerApi> };
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(resetCalls, 1);
		assert.equal(enrollCalls, 1);
		assert.ok(enrolledDeviceId && enrolledDeviceId !== preCutoverDeviceId);
		assert.equal(isWelcomeDone(DID), false);
		assert.equal(getChatDataGenerationForDid(DID), CHAT_DATA_GENERATION);
	});
});
