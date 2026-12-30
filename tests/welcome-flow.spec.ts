import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { afterEach, beforeEach, describe, it } from 'node:test';
import type { Remote } from 'comlink';
import {
	backupCreationBlockedMessage,
	cleanRecoveryCode,
	computePlan,
	deepLinkPlan,
	isClassified,
	formatPairingCode,
	formatRecoveryCode,
	groupRecoveryCode,
	hostFromMessage,
	isBlockedState,
	isChatReady,
	nextStep,
	recoveryFileName,
	recoveryFileText,
	resolveStartStep
} from '../src/lib/components/welcome/welcome-flow.ts';
import {
	REQUIRED_LABYRINTH_OAUTH_SCOPES,
	setChatDataGenerationForDid,
	setMlsOptedInForDid
} from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import {
	hasLocalStateResetNotice,
	isWelcomeDone,
	setLocalStateResetNotice,
	setWelcomeDone
} from '../src/lib/onboarding.ts';
import { getChatEnrollment, resetChatEnrollment } from '../src/lib/stores/enrollment.ts';
import {
	__setRecoveryPresenceTimeoutMsForTests,
	__setWorkerFactoryForTests,
	ensureChatEnrolled,
	logout,
	persistBrowserAuth,
	refreshChatEnrollment
} from '../src/lib/wasm.ts';
import {
	accountDidHashHex,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';

const CODE = 'ABCD2345EFGH6789JKLMNPQRSTUVWXYZ23456789';

describe('welcome plan', () => {
	it('first device offers protect before done', () => {
		assert.deepEqual(computePlan({ state: 'active', protected: false }), [
			'hello',
			'people',
			'protect',
			'done'
		]);
	});
	it('protected account skips protect', () => {
		assert.deepEqual(computePlan({ state: 'active', protected: true }), [
			'hello',
			'people',
			'done'
		]);
	});
	it('needs_restore restores before finding people', () => {
		assert.deepEqual(computePlan({ state: 'needs_restore' }), [
			'hello',
			'restore',
			'people',
			'done'
		]);
	});
	it('resolves requested start step only when in plan', () => {
		const plan = computePlan({ state: 'active' });
		assert.equal(resolveStartStep(plan, 'protect'), 'protect');
		assert.equal(resolveStartStep(plan, 'restore'), 'hello');
		assert.equal(resolveStartStep(plan, null), 'hello');
	});
	it('nextStep advances and clamps', () => {
		const plan = computePlan({ state: 'active' });
		assert.equal(nextStep(plan, 'hello'), 'people');
		assert.equal(nextStep(plan, 'done'), 'done');
	});
});

describe('state predicates', () => {
	it('isChatReady', () => {
		assert.equal(isChatReady({ state: 'active' }), true);
		assert.equal(isChatReady({ state: 'record_pending' }), true);
		assert.equal(isChatReady({ state: 'needs_restore' }), false);
	});
	it('isBlockedState', () => {
		assert.equal(isBlockedState({ state: 'blocked_spaces' }), true);
		assert.equal(isBlockedState({ state: 'blocked_scopes' }), true);
		assert.equal(isBlockedState({ state: 'error' }), true);
		assert.equal(isBlockedState({ state: 'active' }), false);
	});
});

describe('recovery code formatting', () => {
	it('groups 40 characters as 10 groups of 4', () => {
		const groups = groupRecoveryCode(CODE);
		assert.equal(groups.length, 10);
		assert.ok(groups.every((g) => g.length === 4));
		assert.equal(groups.join(''), CODE);
	});
	it('ignores spaces and dashes', () => {
		assert.equal(cleanRecoveryCode('ABCD-2345 EFGH'), 'ABCD2345EFGH');
		assert.equal(formatRecoveryCode('ABCD2345EFGH'), 'ABCD 2345 EFGH');
	});
	it('strips legacy Group 1: through Group 10: prefixes with mixed case, spaces, and dashes', () => {
		const groups = groupRecoveryCode(CODE);
		const labeled = groups.map((g, i) => `Group ${i + 1}: ${g}`).join('\n');
		assert.equal(cleanRecoveryCode(labeled), CODE);

		const mixedLabeled = groups
			.map((g, i) => `${i % 2 === 0 ? 'group' : 'GROUP'}  ${i + 1} : ${g}`)
			.join(' - ');
		assert.equal(cleanRecoveryCode(mixedLabeled), CODE);

		assert.equal(cleanRecoveryCode('Group 1: ABCD-Group 2:2345\tgroup 10 : EFGH'), 'ABCD2345EFGH');
	});
	it('keeps a short tail group', () => {
		assert.deepEqual(groupRecoveryCode('ABCDEF'), ['ABCD', 'EF']);
	});
	it('file text carries the grouped code and account', () => {
		const text = recoveryFileText(CODE, 'alice.bsky.social');
		assert.ok(text.includes('@alice.bsky.social'));
		assert.ok(text.includes(formatRecoveryCode(CODE)));
		assert.ok(!/labyrinth/i.test(text));
	});
	it('file name is filesystem safe', () => {
		assert.equal(recoveryFileName('a/b c'), 'catbird-chat-recovery-code-a-b-c.txt');
	});
});

describe('misc formatting', () => {
	it('formats six-digit pairing codes', () => {
		assert.equal(formatPairingCode('123456'), '123 456');
		assert.equal(formatPairingCode('12'), '12');
	});
	it('finds a host in a message', () => {
		assert.equal(
			hostFromMessage('The server pds.example.social has no spaces'),
			'pds.example.social'
		);
		assert.equal(hostFromMessage('nothing here'), null);
		assert.equal(hostFromMessage(undefined), null);
	});
});

describe('welcome classification and guards', () => {
	it('is not classified while enrollment is still running', () => {
		for (const state of ['idle', 'checking', 'enrolling'] as const) {
			assert.equal(isClassified({ state }), false);
		}
		for (const state of [
			'active',
			'record_pending',
			'needs_restore',
			'blocked_spaces',
			'blocked_scopes',
			'error'
		] as const) {
			assert.equal(isClassified({ state }), true);
		}
	});
	it('refuses to create protection on a device that needs restore', () => {
		assert.ok(backupCreationBlockedMessage({ state: 'needs_restore' }));
		assert.equal(backupCreationBlockedMessage({ state: 'active' }), null);
	});
	it('step=protect deep link applies only to a ready, unprotected account', () => {
		assert.deepEqual(deepLinkPlan({ state: 'active', protected: false }, 'protect'), [
			'protect',
			'done'
		]);
		assert.equal(deepLinkPlan({ state: 'active', protected: true }, 'protect'), null);
		assert.equal(deepLinkPlan({ state: 'needs_restore' }, 'protect'), null);
		assert.equal(deepLinkPlan({ state: 'checking' }, 'protect'), null);
		assert.equal(deepLinkPlan({ state: 'active' }, 'restore'), null);
		assert.equal(deepLinkPlan({ state: 'active' }, null), null);
	});
});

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

const DID = 'did:plc:welcomepresence01';
const OWN_DEVICE = '11111111-1111-4111-8111-111111111111';
const FULL = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];
const BASE_STATUS = {
	backup_enabled: true,
	archive_established: false,
	mailbox_space_uri: `at:space://${DID}/blue.catbird.partridge.mailbox/self`,
	epoch_seq: 0,
	has_recovery_code: false,
	has_passkey_prf: false,
	current_device_id: OWN_DEVICE,
	active_device_ids: [OWN_DEVICE]
};

function installPresenceWorker(extra: Partial<WorkerApi> = {}) {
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
				accountDidHash: await accountDidHashHex(params.accountDid),
				localStateWasReset: false
			}),
			setup: (async () => {}) as unknown as WorkerApi['setup'],
			enrollUnifiedDevice: (async () => BASE_STATUS) as unknown as WorkerApi['enrollUnifiedDevice'],
			isDeviceRecordPending: async () => false,
			isDevicePendingApproval: async () => false,
			listRegisteredDevices: async () => [
				{
					device_id: OWN_DEVICE,
					status: 'active',
					pending_approval: false,
					is_current_device: true
				}
			],
			listConversations: async () => [],
			listDirectRequests: async () => [],
			startBackgroundTasks: async () => {},
			stopBackgroundTasks: async () => {},
			labyrinthStatus: async () => BASE_STATUS,
			labyrinthRecoveryPresence: async () => ({
				local_state: false,
				mailbox_epoch: false,
				pds_head: false,
				ds_head: false,
				archive_exists: false,
				requires_recovery: false,
				has_recovery_code: false,
				has_passkey_prf: false,
				recovery_methods: []
			}),
			...extra
		};
		const worker = new Proxy(api, {
			get: (target, name) =>
				name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
		});
		return { worker: worker as unknown as Remote<WorkerApi> };
	});
}

describe('remote recovery presence classification and reset notice lifecycle', () => {
	beforeEach(() => {
		Object.defineProperty(globalThis, 'localStorage', {
			value: new MemoryStorage(),
			configurable: true,
			writable: true
		});
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: new MemoryStorage(),
			configurable: true,
			writable: true
		});
		resetKeyStoreMemoryFallbackForTests();
		resetChatEnrollment();
		__setRecoveryPresenceTimeoutMsForTests(null);
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.test',
			pds: 'https://pds.test',
			grantedScopes: FULL
		});
	});

	afterEach(async () => {
		__setRecoveryPresenceTimeoutMsForTests(null);
		await logout().catch(() => {});
		__setWorkerFactoryForTests(null);
		resetChatEnrollment();
	});

	it('classifies a returning single-device account with a remote archive as needs_restore and routes through restore', async () => {
		const presence = {
			local_state: false,
			mailbox_epoch: true,
			pds_head: true,
			ds_head: true,
			archive_exists: true,
			requires_recovery: true,
			has_recovery_code: true,
			has_passkey_prf: true,
			recovery_methods: ['code', 'passkey']
		};
		installPresenceWorker({
			labyrinthRecoveryPresence: async () => presence
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'needs_restore');
		assert.equal(result.firstDevice, false);
		assert.equal(result.approverAvailable, false);
		assert.equal(result.protected, true);
		assert.deepEqual(result.recoveryPresence, presence);
		assert.deepEqual(computePlan(result), ['hello', 'restore', 'people', 'done']);
	});

	it('classifies a brand-new user with no remote archive as firstDevice on the standard welcome plan', async () => {
		installPresenceWorker();

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(result.firstDevice, true);
		assert.equal(result.recoveryPresence?.archive_exists, false);
		assert.deepEqual(computePlan(result), ['hello', 'people', 'protect', 'done']);
	});

	it('does not force needs_restore when local conversations already exist', async () => {
		installPresenceWorker({
			labyrinthRecoveryPresence: async () => ({
				local_state: false,
				mailbox_epoch: true,
				pds_head: true,
				ds_head: true,
				archive_exists: true,
				requires_recovery: true,
				has_recovery_code: true,
				has_passkey_prf: false,
				recovery_methods: ['code']
			}),
			listConversations: (async () => [
				{ id: 'convo-1', title: 'Existing' }
			]) as unknown as WorkerApi['listConversations']
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(result.firstDevice, true);
	});

	it('fails open to device-list classification when remote recovery presence probe throws', async () => {
		installPresenceWorker({
			labyrinthRecoveryPresence: async () => {
				throw new Error('503 Service Unavailable');
			}
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(result.firstDevice, true);
		assert.equal(result.recoveryPresence, undefined);
	});

	it('fails open to device-list classification when remote recovery presence probe times out', async () => {
		__setRecoveryPresenceTimeoutMsForTests(20);
		installPresenceWorker({
			labyrinthRecoveryPresence: () => new Promise(() => {})
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(result.state, 'active');
		assert.equal(result.firstDevice, true);
		assert.equal(result.recoveryPresence, undefined);
	});

	it('persists per-DID reset notice on pre-cutover generation reset, propagates localStateWasReset, and clears cleanly', async () => {
		setMlsOptedInForDid(DID, true);
		setWelcomeDone(DID, true);
		setChatDataGenerationForDid(DID, '2026-11-xwing-0x004d');
		assert.equal(hasLocalStateResetNotice(DID), false);

		installPresenceWorker({
			resetLocalDatabase: async () => {},
			labyrinthRecoveryPresence: async () => ({
				local_state: false,
				mailbox_epoch: true,
				pds_head: true,
				ds_head: true,
				archive_exists: true,
				requires_recovery: true,
				has_recovery_code: true,
				has_passkey_prf: false,
				recovery_methods: ['code']
			})
		});

		const result = await ensureChatEnrolled(DID, FULL);
		assert.equal(isWelcomeDone(DID), false);
		assert.equal(hasLocalStateResetNotice(DID), true);
		assert.equal(result.localStateWasReset, true);
		assert.equal(getChatEnrollment().localStateWasReset, true);
		assert.equal(result.state, 'needs_restore');

		// Completing /welcome clears the per-DID reset flag so subsequent visits do not repeat it.
		setWelcomeDone(DID, true);
		setLocalStateResetNotice(DID, false);
		assert.equal(hasLocalStateResetNotice(DID), false);

		const refreshed = await refreshChatEnrollment(DID);
		assert.equal(refreshed.localStateWasReset, false);
	});

	it('keeps StepHello and StepRestore copy in plain English without Labyrinth or OPFS jargon', () => {
		const root = path.resolve(import.meta.dirname, '..');
		const stepHello = fs.readFileSync(
			path.join(root, 'src/lib/components/welcome/StepHello.svelte'),
			'utf8'
		);
		const stepRestore = fs.readFileSync(
			path.join(root, 'src/lib/components/welcome/StepRestore.svelte'),
			'utf8'
		);
		const welcomePage = fs.readFileSync(path.join(root, 'src/routes/welcome/+page.svelte'), 'utf8');

		assert.match(stepHello, /data-testid="local-reset-notice"/);
		assert.match(stepHello, /needsRestore/);
		assert.match(stepHello, /localStateWasReset/);
		assert.match(stepRestore, /recoveryPresence/);
		assert.match(welcomePage, /setLocalStateResetNotice\(user\.did,\s*false\)/);

		for (const [name, src] of [
			['StepHello.svelte', stepHello],
			['StepRestore.svelte', stepRestore]
		] as const) {
			const markup = src
				.replace(/<script\b[^>]*>[\s\S]*?<\/script>/g, '')
				.replace(/<style\b[^>]*>[\s\S]*?<\/style>/g, '');
			assert.doesNotMatch(markup, /labyrinth/i, `${name} markup must not mention Labyrinth`);
			assert.doesNotMatch(markup, /\bopfs\b/i, `${name} markup must not mention OPFS`);
		}
	});

	it('verifies pinned catbird-mls-web declaration and exercises real mls-worker.ts for pinned (missing) and upgraded (present) labyrinthRecoveryPresence', async () => {
		const root = path.resolve(import.meta.dirname, '..');
		const qualifiedInputs = JSON.parse(
			fs.readFileSync(path.join(root, 'scripts/qualified-inputs.json'), 'utf8')
		) as { sources?: Record<string, string> };
		const pinnedSha = qualifiedInputs.sources?.['catbird-mls-web'] ?? '';
		assert.match(pinnedSha, /^[0-9a-f]{40}$/, 'qualified-inputs.json must pin catbird-mls-web SHA');

		const pinnedDts = fs.readFileSync(
			path.join(root, 'src/lib/types/catbird-mls-web.d.ts'),
			'utf8'
		);
		const classStart = pinnedDts.indexOf('export class WasmMlsClient {');
		assert.notEqual(classStart, -1, 'pinned .d.ts must declare WasmMlsClient');
		const classEnd = pinnedDts.indexOf('\n}', classStart);
		const wasmMlsClientDts = pinnedDts.slice(classStart, classEnd);
		const pinnedDeclaresPresence = wasmMlsClientDts.includes('labyrinthRecoveryPresence');
		assert.equal(
			pinnedDeclaresPresence,
			false,
			`pinned catbird-mls-web (${pinnedSha}) does not yet declare labyrinthRecoveryPresence; update this assertion once qualified-inputs.json bumps past catbird-mls-web PR #93`
		);

		const remotePresence = {
			local_state: false,
			mailbox_epoch: true,
			pds_head: true,
			ds_head: true,
			archive_exists: true,
			requires_recovery: true,
			has_recovery_code: false,
			has_passkey_prf: true,
			recovery_methods: ['passkey']
		};

		async function loadRealWorker(mode: 'pinned' | 'upgraded'): Promise<WorkerApi> {
			let workerApi!: WorkerApi;
			const didHash = await accountDidHashHex(DID);

			class PinnedWasmMlsClient {
				accountDid() {
					return DID;
				}
				accountDidHash() {
					return didHash;
				}
				setAuthToken() {}
				currentDeviceId() {
					return OWN_DEVICE;
				}
				localStateWasReset() {
					return false;
				}
				async enrollDevice() {
					return BASE_STATUS;
				}
				labyrinthStatus() {
					return BASE_STATUS;
				}
				isDeviceRecordPending() {
					return false;
				}
				isDevicePendingApproval() {
					return false;
				}
				async listDevices() {
					return [
						{
							device_id: OWN_DEVICE,
							status: 'active',
							pending_approval: false,
							is_current_device: true
						}
					];
				}
				async sync() {
					return { synced: 0 };
				}
				async replenishKeyPackages() {
					return 0;
				}
				async retireCurrentDevice() {}
				listConversations() {
					return [];
				}
				listDirectRequests() {
					return [];
				}
				close() {}
				static async openAsync() {
					return new PinnedWasmMlsClient();
				}
			}

			class UpgradedWasmMlsClient extends PinnedWasmMlsClient {
				async labyrinthRecoveryPresence() {
					return new Map(Object.entries(remotePresence));
				}
				static override async openAsync() {
					return new UpgradedWasmMlsClient();
				}
			}

			const bindingsKey = `__catmosPresenceWorker_${mode}_${Date.now()}`;
			Object.assign(globalThis, {
				[bindingsKey]: {
					capture: (api: WorkerApi) => {
						workerApi = api;
					},
					WasmMlsClient: mode === 'pinned' ? PinnedWasmMlsClient : UpgradedWasmMlsClient
				}
			});

			const modules: Record<string, string> = {
				comlink: `export const expose = globalThis[${JSON.stringify(bindingsKey)}].capture;`,
				'catbird-mls-web': `
					export default async function init() {}
					export function catbird_mls_chat_data_generation() { return '2026-12-pq0010'; }
					export class WasmAuthClient {
						async logout() {}
					}
					export const WasmMlsClient = globalThis[${JSON.stringify(bindingsKey)}].WasmMlsClient;
				`
			};

			const hooks = registerHooks({
				resolve(specifier, context, nextResolve) {
					const source = modules[specifier];
					return source
						? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
						: nextResolve(specifier, context);
				}
			});

			try {
				await import(`../src/lib/mls-worker.ts?presenceMode=${mode}&t=${Date.now()}`);
			} finally {
				hooks.deregister();
				Reflect.deleteProperty(globalThis, bindingsKey);
			}
			return {
				...workerApi,
				oauthPdsExchange: async () => ({
					status: 400,
					contentType: 'application/json',
					headers: [['content-type', 'application/json']],
					body: new TextEncoder().encode(JSON.stringify({ error: 'InvalidRequest' }))
				})
			};
		}

		// 1. Pinned surface (without labyrinthRecoveryPresence): real worker returns null and enrollment fails open.
		const pinnedWorker = await loadRealWorker('pinned');
		__setWorkerFactoryForTests(() => ({
			worker: pinnedWorker as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));
		const pinnedEnrollment = await ensureChatEnrolled(DID, FULL);
		assert.equal(await pinnedWorker.labyrinthRecoveryPresence(), null);
		assert.equal(pinnedEnrollment.state, 'active');
		assert.equal(pinnedEnrollment.firstDevice, true);
		assert.equal(pinnedEnrollment.recoveryPresence, undefined);

		await logout().catch(() => {});
		resetChatEnrollment();
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.test',
			pds: 'https://pds.test',
			grantedScopes: FULL
		});

		// 2. Upgraded surface (with labyrinthRecoveryPresence): real worker normalizes Map -> plain object and classifies needs_restore.
		const upgradedWorker = await loadRealWorker('upgraded');
		__setWorkerFactoryForTests(() => ({
			worker: upgradedWorker as unknown as Remote<WorkerApi>,
			rawWorker: { terminate() {} }
		}));
		const upgradedEnrollment = await ensureChatEnrolled(DID, FULL);
		assert.deepEqual(await upgradedWorker.labyrinthRecoveryPresence(), remotePresence);
		assert.equal(upgradedEnrollment.state, 'needs_restore');
		assert.equal(upgradedEnrollment.firstDevice, false);
		assert.equal(upgradedEnrollment.approverAvailable, false);
		assert.deepEqual(upgradedEnrollment.recoveryPresence, remotePresence);
	});
});
