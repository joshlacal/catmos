import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import { wasmPkgEntry } from '../scripts/wasm-package.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { conversations } from '../src/lib/stores/conversations.ts';
import { activeChannelContext, workspaces } from '../src/lib/stores/workspaces.ts';
import {
	__setWorkerFactoryForTests,
	cleanupDormantChannelLeaves,
	committerFulfillmentDelayMs,
	getConversationRosterPage,
	listChannelD1QuarantinedEntries
} from '../src/lib/wasm.ts';
import {
	buildChannelsSpaceUri,
	channelNotificationModeLabel,
	collectDormantAccountDids,
	DEFAULT_GROUP_HOST_DID,
	DEFAULT_GROUP_HOST_ORIGIN,
	defaultChannelNotificationMode,
	formatVerificationProgressLabel,
	isSnapshotChangedError,
	mergePaginatedRosterPage,
	normalizeChannelNotificationMode,
	type ChannelVerificationProgress,
	type PaginatedRosterPage,
	type WorkspaceSummary
} from '../src/lib/workspaces.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');
const WASM_BINARY_PATH = path.join(path.dirname(wasmPkgEntry), 'catbird_mls_web_bg.wasm');
const HAS_BUILT_WASM = fs.existsSync(wasmPkgEntry) && fs.existsSync(WASM_BINARY_PATH);

function makeMemoryStorage(): Storage {
	const map = new Map<string, string>();
	return {
		get length() {
			return map.size;
		},
		clear() {
			map.clear();
		},
		getItem(key: string) {
			return map.has(key) ? (map.get(key) ?? null) : null;
		},
		key(index: number) {
			return Array.from(map.keys())[index] ?? null;
		},
		removeItem(key: string) {
			map.delete(key);
		},
		setItem(key: string, value: string) {
			map.set(key, String(value));
		}
	};
}

function makeWorkspaceWithMemberCount(memberCount: number): WorkspaceSummary {
	const groupDid = 'did:plc:grpwave2test123456789012';
	return {
		groupDid,
		handle: 'scale.groups.catbird.blue',
		displayName: 'Scale Workspace',
		description: 'Wave 2 large channel workspace',
		hostOrigin: DEFAULT_GROUP_HOST_ORIGIN,
		hostDid: DEFAULT_GROUP_HOST_DID,
		memberCount,
		viewerRoles: ['admin'],
		viewerMlsRole: 'admin',
		config: {
			defaultSequencerDid: 'did:web:chat.catbird.blue',
			archiveIndexerDid: null,
			defaultChannelSpace: buildChannelsSpaceUri(groupDid, 'default'),
			defaultChannelId: '550e8400-e29b-41d4-a716-446655440900',
			defaultHistoryVisibility: 'shared',
			createdAt: '2026-12-28T00:00:00.000Z'
		},
		categories: [],
		channels: [
			{
				rkey: 'general',
				spaceUri: buildChannelsSpaceUri(groupDid, 'default'),
				channelMode: 'mls',
				conversationId: '550e8400-e29b-41d4-a716-446655440900',
				sequencerDid: 'did:web:chat.catbird.blue',
				categoryRkey: null,
				name: 'general',
				topic: 'Large channel scaling',
				order: 100,
				historyPolicy: 'shared',
				rollingDays: null,
				postPolicy: 'allMembers',
				inviteLinkId: null,
				inviteSecret: null,
				inviteMode: null,
				archived: false,
				createdAt: '2026-12-28T00:00:00.000Z',
				bindingStatus: 'Verified'
			}
		]
	};
}

function installTestWorker(
	overrides: Partial<Record<string, (...args: unknown[]) => unknown>> = {}
): { calls: Array<{ method: string; args: unknown[] }>; cleanup: () => void } {
	const calls: Array<{ method: string; args: unknown[] }> = [];
	const prevLocal = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
	const prevSession = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage');
	Object.defineProperty(globalThis, 'localStorage', {
		value: makeMemoryStorage(),
		configurable: true
	});
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: makeMemoryStorage(),
		configurable: true
	});

	const workerProxy = new Proxy(
		{},
		{
			get(_target, prop: string) {
				if (prop === 'then') return undefined;
				return (...args: unknown[]) => {
					calls.push({ method: prop, args });
					const impl = overrides[prop];
					if (typeof impl === 'function') {
						return impl(...args);
					}
					if (prop === 'openUnifiedClient') return Promise.resolve({ opened: true });
					if (prop === 'closeUnifiedClient') return Promise.resolve();
					return Promise.resolve(undefined);
				};
			}
		}
	) as unknown as import('comlink').Remote<WorkerApi>;

	__setWorkerFactoryForTests(() => ({
		worker: workerProxy,
		rawWorker: { terminate() {} }
	}));

	return {
		calls,
		cleanup() {
			__setWorkerFactoryForTests(null);
			workspaces.reset();
			conversations.reset();
			if (prevLocal) Object.defineProperty(globalThis, 'localStorage', prevLocal);
			else delete (globalThis as Record<string, unknown>).localStorage;
			if (prevSession) Object.defineProperty(globalThis, 'sessionStorage', prevSession);
			else delete (globalThis as Record<string, unknown>).sessionStorage;
		}
	};
}

describe('Atmosphere Groups Wave 2 Scalable Channels (catmos web)', () => {
	describe('Pure TypeScript Wave 2 scaling helpers', () => {
		it('enforces >50 member default notification mode and normalizes values', () => {
			assert.equal(defaultChannelNotificationMode(1), 'all');
			assert.equal(defaultChannelNotificationMode(50), 'all');
			assert.equal(defaultChannelNotificationMode(51), 'mentions');
			assert.equal(defaultChannelNotificationMode(500), 'mentions');

			assert.equal(normalizeChannelNotificationMode('muted', 10), 'muted');
			assert.equal(normalizeChannelNotificationMode('all', 200), 'all');
			assert.equal(normalizeChannelNotificationMode('mentions', 5), 'mentions');
			assert.equal(normalizeChannelNotificationMode('invalid', 75), 'mentions');
			assert.equal(normalizeChannelNotificationMode(null, 20), 'all');

			assert.equal(channelNotificationModeLabel('all'), 'All messages');
			assert.equal(channelNotificationModeLabel('mentions'), 'Mentions only');
			assert.equal(channelNotificationModeLabel('muted'), 'Muted');
		});

		it('detects 409 SnapshotChanged errors, merges paginated roster pages, and flags dormant accounts', () => {
			assert.equal(isSnapshotChangedError(new Error('HTTP 409 SnapshotChanged')), true);
			assert.equal(isSnapshotChangedError('SnapshotChanged'), true);
			assert.equal(isSnapshotChangedError(new Error('Network timeout')), false);

			const page1: PaginatedRosterPage = {
				conversationId: 'convo-1',
				rosterVersion: 9,
				rosterHash: new Array(32).fill(1),
				memberCount: 3,
				leafCount: 4,
				participants: [
					{ userDid: 'did:plc:alice', role: 'admin', status: 'active', leafCount: 1 },
					{ userDid: 'did:plc:bob', role: 'member', status: 'active', leafCount: 2 }
				],
				leaves: [
					{
						userDid: 'did:plc:alice',
						deviceId: 'dev-a',
						leafOrigin: 'welcome',
						keyId: 'k1',
						deviceStatus: 'active',
						isDormant: false
					},
					{
						userDid: 'did:plc:bob',
						deviceId: 'dev-b-old',
						leafOrigin: 'welcome',
						keyId: 'k2',
						deviceStatus: 'dormant',
						isDormant: true
					}
				],
				nextCursor: 'cursor-2'
			};
			const page2: PaginatedRosterPage = {
				...page1,
				participants: [
					{ userDid: 'did:plc:bob#dev-b-old', role: 'member', status: 'active', leafCount: 2 },
					{ userDid: 'did:plc:carol', role: 'moderator', status: 'active', leafCount: 1 }
				],
				leaves: [],
				nextCursor: null
			};

			const merged1 = mergePaginatedRosterPage([], page1);
			const merged2 = mergePaginatedRosterPage(merged1, page2);
			assert.deepEqual(
				merged2.map((p) => p.userDid),
				['did:plc:alice', 'did:plc:bob', 'did:plc:carol']
			);

			const dormant = collectDormantAccountDids(page1.leaves);
			assert.equal(dormant.has('did:plc:bob'), true);
			assert.equal(dormant.has('did:plc:alice'), false);
		});

		it('formats non-blocking D-1 verification progress into verified, verifying, and warning states', () => {
			const verifying = formatVerificationProgressLabel({
				conversationId: 'c1',
				totalLeaves: 120,
				verifiedLeaves: 25,
				pendingLeaves: 95,
				failedLeaves: 0,
				fullyVerified: false,
				quarantinedLeafIdentities: []
			});
			assert.equal(verifying.tone, 'verifying');
			assert.equal(verifying.label, 'Verifying 25/120');

			const warning = formatVerificationProgressLabel({
				conversationId: 'c1',
				totalLeaves: 120,
				verifiedLeaves: 118,
				pendingLeaves: 1,
				failedLeaves: 1,
				fullyVerified: false,
				quarantinedLeafIdentities: ['did:plc:mallory#dev-evil']
			});
			assert.equal(warning.tone, 'warning');
			assert.equal(warning.label, '1 key conflict');

			const verified = formatVerificationProgressLabel({
				conversationId: 'c1',
				totalLeaves: 120,
				verifiedLeaves: 120,
				pendingLeaves: 0,
				failedLeaves: 0,
				fullyVerified: true,
				quarantinedLeafIdentities: []
			});
			assert.equal(verified.tone, 'verified');
			assert.equal(verified.label, 'Verified');
		});
	});

	describe('Workspaces store & WASM bridge Wave 2 actions', () => {
		it('defaults large channels (>50 members) to mentions, persists mode changes, and rolls back on error', async () => {
			let shouldFail = false;
			const env = installTestWorker({
				getChannelNotificationMode: () => Promise.resolve('mentions'),
				fetchChannelNotificationMode: () => Promise.resolve('mentions'),
				setChannelNotificationMode: (_cid: unknown, mode: unknown) => {
					if (shouldFail) return Promise.reject(new Error('Network error'));
					return Promise.resolve(mode);
				}
			});

			try {
				const largeWs = makeWorkspaceWithMemberCount(120);
				const convoId = largeWs.channels[0].conversationId;
				workspaces.seedState({
					accountDid: 'did:plc:alice234567234567234567a',
					optedIn: true,
					selectedWorkspaceDid: largeWs.groupDid,
					workspaces: [largeWs]
				});
				conversations.select(convoId);

				assert.equal(get(activeChannelContext)?.notificationMode, 'mentions');

				const saved = await workspaces.setChannelNotificationMode(convoId, 'muted');
				assert.equal(saved, 'muted');
				assert.equal(get(activeChannelContext)?.notificationMode, 'muted');

				shouldFail = true;
				await assert.rejects(() => workspaces.setChannelNotificationMode(convoId, 'all'));
				assert.equal(
					get(activeChannelContext)?.notificationMode,
					'muted',
					'failed save must restore previous notification mode'
				);
			} finally {
				env.cleanup();
			}
		});

		it('refreshes and advances D-1 verification backlog and routes paginated roster + dormant cleanup calls', async () => {
			const progressPending: ChannelVerificationProgress = {
				conversationId: '550e8400-e29b-41d4-a716-446655440900',
				totalLeaves: 20,
				verifiedLeaves: 5,
				pendingLeaves: 15,
				failedLeaves: 0,
				fullyVerified: false,
				quarantinedLeafIdentities: []
			};
			const progressDone: ChannelVerificationProgress = {
				...progressPending,
				verifiedLeaves: 20,
				pendingLeaves: 0,
				fullyVerified: true
			};
			const samplePage: PaginatedRosterPage = {
				conversationId: progressPending.conversationId,
				rosterVersion: 4,
				rosterHash: new Array(32).fill(7),
				memberCount: 60,
				leafCount: 90,
				participants: [
					{ userDid: 'did:plc:alice', role: 'admin', status: 'active', leafCount: 1 }
				],
				leaves: [],
				nextCursor: 'next-p2'
			};

			const env = installTestWorker({
				getChannelVerificationProgress: () => Promise.resolve(progressPending),
				advanceChannelD1VerificationBacklog: () => Promise.resolve(progressDone),
				getConversationRosterPage: () => Promise.resolve(samplePage),
				cleanupDormantChannelLeaves: () => Promise.resolve(3),
				listChannelD1QuarantinedEntries: () => Promise.resolve([]),
				committerFulfillmentDelayMs: () => Promise.resolve(412)
			});

			try {
				const smallWs = makeWorkspaceWithMemberCount(20);
				const convoId = smallWs.channels[0].conversationId;
				workspaces.seedState({
					accountDid: 'did:plc:alice234567234567234567a',
					optedIn: true,
					selectedWorkspaceDid: smallWs.groupDid,
					workspaces: [smallWs]
				});
				conversations.select(convoId);
				assert.equal(get(activeChannelContext)?.notificationMode, 'all');

				const p1 = await workspaces.refreshChannelVerificationProgress(convoId);
				assert.equal(p1?.pendingLeaves, 15);
				assert.equal(get(activeChannelContext)?.verificationProgress?.verifiedLeaves, 5);

				const p2 = await workspaces.advanceChannelVerificationBacklog(convoId, 15);
				assert.equal(p2?.fullyVerified, true);
				assert.equal(get(activeChannelContext)?.verificationProgress?.fullyVerified, true);

				const page = await getConversationRosterPage(convoId, { limit: 50 });
				assert.equal(page.nextCursor, 'next-p2');
				assert.equal(await cleanupDormantChannelLeaves(convoId, 30), 3);
				assert.deepEqual(await listChannelD1QuarantinedEntries(convoId), []);
				assert.equal(await committerFulfillmentDelayMs(convoId), 412);
			} finally {
				env.cleanup();
			}
		});
	});

	describe(
		'Verified Wave 2 catbird-mls-web compiled WASM exports parity',
		{ skip: !HAS_BUILT_WASM },
		() => {
			it('exposes all Wave 2 pure scaling helpers and WasmMlsClient methods', async () => {
				const mod = (await import(pathToFileURL(wasmPkgEntry).href)) as Record<string, unknown>;
				const initSync = mod.initSync as (arg: { module: BufferSource }) => unknown;
				initSync({ module: fs.readFileSync(WASM_BINARY_PATH) });

				const defaultMode = mod.defaultChannelNotificationMode as (count: number) => string;
				const rosterHash = mod.computeCanonicalRosterHash as (participants: unknown) => Uint8Array;
				const validateBatch = mod.validateBatchComposition as (kinds: unknown) => void;
				const jitterMs = mod.computeCommitterJitterDelayMs as (
					cid: string,
					epoch: bigint,
					deviceId: string,
					leafCount: number
				) => bigint;
				const shouldPcs = mod.shouldRunChannelPcsSelfUpdate as (
					sent: bigint,
					lastUpdateMs: number,
					nowMs: number
				) => boolean;

				assert.equal(defaultMode(50), 'all');
				assert.equal(defaultMode(51), 'mentions');

				const h1 = rosterHash([
					{ userDid: 'did:plc:alice', role: 'admin', status: 'active', leafCount: 1 },
					{ userDid: 'did:plc:bob', role: 'member', status: 'active', leafCount: 2 }
				]);
				const h2 = rosterHash([
					{ userDid: 'did:plc:bob', role: 'member', status: 'active', leafCount: 2 },
					{ userDid: 'did:plc:alice', role: 'admin', status: 'active', leafCount: 1 }
				]);
				assert.equal(h1.length, 32);
				assert.deepEqual(Array.from(h1), Array.from(h2));

				validateBatch(['joinAdd', 'joinAdd']);
				validateBatch(['add', 'replace']);
				assert.throws(() => validateBatch(['joinAdd', 'replace']));

				assert.equal(
					jitterMs(
						'550e8400-e29b-41d4-a716-446655440200',
						7n,
						'11111111-1111-4111-8111-111111111111',
						10
					),
					0n
				);
				const spread = jitterMs(
					'550e8400-e29b-41d4-a716-446655440200',
					7n,
					'11111111-1111-4111-8111-111111111111',
					11
				);
				assert.ok(spread >= 0n && spread <= 3000n);

				const now = 2_000_000_000_000;
				const fifteenDaysMs = 15 * 24 * 60 * 60 * 1000;
				assert.equal(shouldPcs(0n, now - fifteenDaysMs, now), false);
				assert.equal(shouldPcs(500n, now - 60_000, now), true);

				const WasmMlsClient = mod.WasmMlsClient as {
					prototype: Record<string, unknown>;
				};
				const wave2Methods = [
					'getConversationRosterPage',
					'fetchCompleteConversationRoster',
					'getChannelVerificationProgress',
					'advanceChannelD1VerificationBacklog',
					'listChannelD1QuarantinedEntries',
					'getChannelNotificationMode',
					'setChannelNotificationMode',
					'fetchChannelNotificationMode',
					'listDormantChannelLeaves',
					'cleanupDormantChannelLeaves',
					'autoRotateChannelInviteLinksIfNeeded',
					'committerFulfillmentDelayMs',
					'runChannelMaintenanceIfDue'
				];
				for (const name of wave2Methods) {
					assert.equal(
						typeof WasmMlsClient.prototype[name],
						'function',
						`WasmMlsClient.prototype.${name} must be exported by Wave 2 catbird-mls-web`
					);
				}
			});
		}
	);

	describe('Wave 2 thin UI wiring (paginated member drawer, D-1 badge, notification picker)', () => {
		it('wires ConversationInspector, ChatHeader, and ChannelSidebar for Wave 2 scaling controls', () => {
			const inspector = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ConversationInspector.svelte'),
				'utf8'
			);
			assert.match(inspector, /getConversationRosterPage/);
			assert.match(inspector, /isSnapshotChangedError/);
			assert.match(inspector, /data-testid="inspector-load-more-members-btn"/);
			assert.match(inspector, /data-testid="member-dormant-badge"/);
			assert.match(inspector, /data-testid="inspector-cleanup-dormant-btn"/);
			assert.match(inspector, /data-testid="inspector-d1-verification-badge"/);
			assert.match(inspector, /data-testid="inspector-d1-advance-btn"/);
			assert.match(inspector, /data-testid="inspector-channel-notification-picker"/);
			assert.match(inspector, /channel-notif-opt-/);
			assert.match(inspector, /data-testid="channel-notif-large-hint"/);

			const header = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ChatHeader.svelte'),
				'utf8'
			);
			assert.match(header, /data-testid="header-d1-verification-pill"/);

			const sidebar = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ChannelSidebar.svelte'),
				'utf8'
			);
			assert.match(sidebar, /notificationModeByConvo/);
			assert.match(sidebar, /ch-mentions-only-/);
		});
	});
});
