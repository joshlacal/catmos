import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import { wasmPkgEntry } from '../scripts/wasm-package.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { auth } from '../src/lib/stores/auth.ts';
import {
	affectedConversationsFor,
	conversations,
	reconcileBlockedConversations,
	selectedConversationId
} from '../src/lib/stores/conversations.ts';
import {
	activeChannelContext,
	activeWorkspace,
	localBlockedDidSet,
	revealedBlockedMessageIdSet,
	workspaceConversationIds,
	workspaces
} from '../src/lib/stores/workspaces.ts';
import type { AuthState, Conversation } from '../src/lib/tauri.ts';
import { liveMessages } from '../src/lib/utils/announcer.ts';
import { resetChatEnrollment } from '../src/lib/stores/enrollment.ts';
import {
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	ensureChatEnrolled,
	initWasm,
	listPostPolicyRejections,
	persistBrowserAuth,
	readBrowserAuth,
	resolveEffectiveBrowserMlsDid,
	suspendWorkerForTabHandoff
} from '../src/lib/wasm.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '../src/lib/labyrinth-ui.ts';
import {
	buildChannelsSpaceUri,
	buildWorkspaceSpaceUri,
	canPostInChannel,
	DEFAULT_GROUP_HOST_DID,
	DEFAULT_GROUP_HOST_ORIGIN,
	DEFAULT_WORKSPACE_ADMISSION_DID,
	DEFAULT_WORKSPACE_ADMISSION_ENDPOINT,
	deriveHostDidFromOrigin,
	flattenOrderedChannels,
	getWorkspaceUnreadStats,
	groupChannelsByCategory,
	hasActionableDrift,
	isByoHost,
	isChannelAnnouncement,
	isChannelRoleGated,
	normalizeHandleForHost,
	normalizeWorkspaceBindingStatus,
	REQUEST_ATGRP_JOIN_NSID,
	REQUEST_WORKSPACE_ADMISSION_NSID,
	requestAtgrpJoin,
	requestWorkspaceAdmissionToken,
	resolveSessionMlsRoutingLocal,
	resolveWorkspaceAdmissionTarget,
	type ChannelRecordDto,
	type JoinedGroupWithoutChannels,
	type PostPolicyRejectionRecord,
	type WorkspaceDriftReport,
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

function makeSampleWorkspace(overrides: Partial<WorkspaceSummary> = {}): WorkspaceSummary {
	const groupDid = overrides.groupDid ?? 'did:plc:grpcatbird12345678901234';
	const channels: ChannelRecordDto[] = overrides.channels ?? [
		{
			rkey: 'general',
			spaceUri: buildChannelsSpaceUri(groupDid, 'default'),
			channelMode: 'mls',
			conversationId: 'ws-convo-general',
			sequencerDid: 'did:web:chat.catbird.blue',
			categoryRkey: 'cat-core',
			name: 'general',
			topic: 'Everyday engineering chat',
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
		},
		{
			rkey: 'mods',
			spaceUri: buildChannelsSpaceUri(groupDid, 'moderators'),
			channelMode: 'mls',
			conversationId: 'ws-convo-mods',
			sequencerDid: 'did:web:chat.catbird.blue',
			categoryRkey: 'cat-core',
			name: 'mods',
			topic: 'Moderator coordination',
			order: 200,
			historyPolicy: 'fromJoin',
			rollingDays: null,
			postPolicy: 'moderatorsAndAdmins',
			inviteLinkId: null,
			inviteSecret: null,
			inviteMode: null,
			archived: false,
			createdAt: '2026-12-28T00:01:00.000Z',
			bindingStatus: 'Verified'
		},
		{
			rkey: 'announcements',
			spaceUri: buildChannelsSpaceUri(groupDid, 'default'),
			channelMode: 'mls',
			conversationId: 'ws-convo-announcements',
			sequencerDid: 'did:web:chat.catbird.blue',
			categoryRkey: 'cat-news',
			name: 'announcements',
			topic: 'Release notes',
			order: 100,
			historyPolicy: 'shared',
			rollingDays: null,
			postPolicy: 'adminsOnly',
			inviteLinkId: null,
			inviteSecret: null,
			inviteMode: null,
			archived: false,
			createdAt: '2026-12-28T00:02:00.000Z',
			bindingStatus: 'Verified'
		}
	];

	return {
		groupDid,
		handle: 'catbird.groups.catbird.blue',
		displayName: 'Catbird Labs',
		description: 'Encrypted workspaces team',
		hostOrigin: DEFAULT_GROUP_HOST_ORIGIN,
		hostDid: DEFAULT_GROUP_HOST_DID,
		memberCount: 24,
		viewerRoles: ['admin'],
		viewerMlsRole: 'admin',
		config: {
			defaultSequencerDid: 'did:web:chat.catbird.blue',
			archiveIndexerDid: null,
			defaultChannelSpace: buildChannelsSpaceUri(groupDid, 'default'),
			defaultChannelId: channels[0]?.conversationId ?? null,
			defaultHistoryVisibility: 'shared',
			createdAt: '2026-12-28T00:00:00.000Z'
		},
		categories: [
			{
				rkey: 'cat-core',
				name: 'Core Channels',
				order: 100,
				collapsedByDefault: false,
				createdAt: '2026-12-28T00:00:00.000Z'
			},
			{
				rkey: 'cat-news',
				name: 'Updates',
				order: 200,
				collapsedByDefault: false,
				createdAt: '2026-12-28T00:00:00.000Z'
			}
		],
		channels,
		...overrides
	};
}

function makeUnenabledGroup(
	overrides: Partial<JoinedGroupWithoutChannels> = {}
): JoinedGroupWithoutChannels {
	return {
		groupDid: 'did:plc:atdrivegroup123456789012',
		handle: 'drive.groups.atprotodrive.app',
		displayName: 'ATProtoDrive Team',
		description: 'Encrypted file drive maintainers',
		hostOrigin: 'https://groups.atprotodrive.app',
		hostDid: 'did:web:groups.atprotodrive.app',
		memberCount: 11,
		viewerRoles: ['admin'],
		viewerIsAdmin: true,
		...overrides
	};
}

function installTestWorker(
	overrides: Partial<Record<string, (...args: unknown[]) => unknown>> = {}
): { calls: Array<{ method: string; args: unknown[] }>; cleanup: () => void } {
	const calls: Array<{ method: string; args: unknown[] }> = [];
	const storage = makeMemoryStorage();
	const prevLocal = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
	const prevSession = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage');
	Object.defineProperty(globalThis, 'localStorage', { value: storage, configurable: true });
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
					if (prop === 'oauthRestoreSession') return Promise.resolve(null);
					if (prop === 'setLocalBlockedDids') return Promise.resolve();
					if (prop === 'setSessionMemberDid') return Promise.resolve();
					if (prop === 'cacheWorkspaceHostHint') return Promise.resolve();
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
		cleanup: async () => {
			await suspendWorkerForTabHandoff().catch(() => {});
			resetChatEnrollment();
			workspaces.reset();
			conversations.reset();
			clearBrowserAuth();
			__setWorkerFactoryForTests(null);
			if (prevLocal) Object.defineProperty(globalThis, 'localStorage', prevLocal);
			if (prevSession) Object.defineProperty(globalThis, 'sessionStorage', prevSession);
		}
	};
}

describe('Atmosphere Groups Workspaces & #channels (W1-6)', () => {
	describe('Option 5A requestWorkspaceAdmission target, audience, and client', () => {
		it('defaults to https://api.catbird.blue with aud=did:web:api.catbird.blue#atproto_gateway (never #atproto_mls)', () => {
			const target = resolveWorkspaceAdmissionTarget();
			assert.equal(target.endpoint, DEFAULT_WORKSPACE_ADMISSION_ENDPOINT);
			assert.equal(target.endpoint, 'https://api.catbird.blue');
			assert.equal(target.serviceDid, DEFAULT_WORKSPACE_ADMISSION_DID);
			assert.equal(target.audience, 'did:web:api.catbird.blue#atproto_gateway');
			assert.equal(target.audience.includes('#atproto_mls'), false);
		});

		it('supports CATMOS_ADMISSION_ENDPOINT and CATMOS_ADMISSION_DID env overrides', (t) => {
			const prevEndpoint = process.env.CATMOS_ADMISSION_ENDPOINT;
			const prevDid = process.env.CATMOS_ADMISSION_DID;
			t.after(() => {
				if (prevEndpoint === undefined) delete process.env.CATMOS_ADMISSION_ENDPOINT;
				else process.env.CATMOS_ADMISSION_ENDPOINT = prevEndpoint;
				if (prevDid === undefined) delete process.env.CATMOS_ADMISSION_DID;
				else process.env.CATMOS_ADMISSION_DID = prevDid;
			});

			process.env.CATMOS_ADMISSION_ENDPOINT = 'https://staging-api.catbird.blue/';
			process.env.CATMOS_ADMISSION_DID = 'did:web:staging-api.catbird.blue';
			const bareTarget = resolveWorkspaceAdmissionTarget();
			assert.equal(bareTarget.endpoint, 'https://staging-api.catbird.blue');
			assert.equal(bareTarget.serviceDid, 'did:web:staging-api.catbird.blue');
			assert.equal(bareTarget.audience, 'did:web:staging-api.catbird.blue#atproto_gateway');

			process.env.CATMOS_ADMISSION_DID = 'did:web:staging-api.catbird.blue#custom_gateway';
			const fragTarget = resolveWorkspaceAdmissionTarget();
			assert.equal(fragTarget.serviceDid, 'did:web:staging-api.catbird.blue');
			assert.equal(fragTarget.audience, 'did:web:staging-api.catbird.blue#custom_gateway');
		});

		it('POSTs /xrpc/blue.catbird.chat.requestWorkspaceAdmission with ServiceJWT Bearer auth and exact JSON body', async () => {
			const minted: Array<{ did: string; aud: string; lxm: string }> = [];
			const requests: Array<{ url: string; method: string; auth: string | null; body: unknown }> =
				[];

			const out = await requestWorkspaceAdmissionToken({
				actorDid: 'did:plc:alice1234567890123456789#device-1',
				groupHostDid: DEFAULT_GROUP_HOST_DID,
				mintServiceToken: async (did, aud, lxm) => {
					minted.push({ did, aud, lxm });
					return 'eyJhbGciOiJFUzI1NiJ9.service.sig';
				},
				fetchFn: (async (input: RequestInfo | URL, init?: RequestInit) => {
					const headers = new Headers(init?.headers);
					requests.push({
						url: String(input),
						method: init?.method ?? 'GET',
						auth: headers.get('Authorization'),
						body: init?.body ? JSON.parse(String(init.body)) : null
					});
					return new Response(
						JSON.stringify({
							token: 'eyJhbGciOiJFUzI1NiJ9.founder-admission.sig',
							expiresAt: '2026-12-28T23:59:00Z',
							groupHostDid: DEFAULT_GROUP_HOST_DID,
							issuerDid: DEFAULT_WORKSPACE_ADMISSION_DID,
							remainingQuota: 4
						}),
						{ status: 200, headers: { 'Content-Type': 'application/json' } }
					);
				}) as typeof fetch
			});

			assert.deepEqual(minted, [
				{
					did: 'did:plc:alice1234567890123456789',
					aud: 'did:web:api.catbird.blue#atproto_gateway',
					lxm: REQUEST_WORKSPACE_ADMISSION_NSID
				}
			]);
			assert.equal(requests.length, 1);
			assert.equal(
				requests[0].url,
				'https://api.catbird.blue/xrpc/blue.catbird.chat.requestWorkspaceAdmission'
			);
			assert.equal(requests[0].method, 'POST');
			assert.equal(requests[0].auth, 'Bearer eyJhbGciOiJFUzI1NiJ9.service.sig');
			assert.deepEqual(requests[0].body, { groupHostDid: 'did:web:groups.catbird.blue' });
			assert.equal(out.token, 'eyJhbGciOiJFUzI1NiJ9.founder-admission.sig');
			assert.equal(out.remainingQuota, 4);

			await assert.rejects(
				() =>
					requestWorkspaceAdmissionToken({
						actorDid: 'did:plc:alice1234567890123456789',
						mintServiceToken: async () => 'jwt',
						fetchFn: (async () =>
							new Response(
								JSON.stringify({ error: 'QuotaExceeded', message: 'Daily limit reached' }),
								{ status: 429 }
							)) as typeof fetch
					}),
				/QuotaExceeded: Daily limit reached/
			);
		});
	});

	describe('ctl #2 zero-network guard on fresh Bluesky sign-in', () => {
		it('issues zero worker or network calls on fresh sign-in until explicit opt-in', async (t) => {
			const ws = makeSampleWorkspace();
			const unenabled = makeUnenabledGroup();
			const env = installTestWorker({
				discoverJoinedGroupsPartitioned: async () => ({
					workspaces: [ws],
					withoutChannels: [unenabled]
				})
			});
			t.after(env.cleanup);

			const freshUser: AuthState = {
				did: 'did:plc:freshuser123456789012345',
				handle: 'fresh.bsky.social',
				displayName: 'Fresh User'
			};

			workspaces.setAccount(freshUser);
			assert.equal(get(workspaces).optedIn, false);
			assert.equal(env.calls.length, 0);

			// Background refresh before opt-in must remain a strict no-op.
			await workspaces.refresh();
			assert.equal(env.calls.length, 0);
			assert.deepEqual(get(workspaces).workspaces, []);

			// Explicit opt-in triggers discovery once and populates partitioned results.
			await workspaces.optInAndDiscover();
			assert.equal(get(workspaces).optedIn, true);
			assert.equal(
				env.calls.filter((c) => c.method === 'discoverJoinedGroupsPartitioned').length,
				1
			);
			assert.equal(get(workspaces).workspaces.length, 1);
			assert.equal(get(workspaces).groupsWithoutChannels.length, 1);
		});
	});

	describe('Session.member "Acting as @group via @member" guard (Spec §9.2)', () => {
		it('routes group sessions to approvingMemberDid and rejects self-approving group DIDs', () => {
			const personal = resolveSessionMlsRoutingLocal({
				sessionDid: 'did:plc:alice1234567890123456789'
			});
			assert.deepEqual(personal, {
				kind: 'personal',
				actorDid: 'did:plc:alice1234567890123456789'
			});

			const routed = resolveSessionMlsRoutingLocal({
				sessionDid: 'did:plc:group1234567890123456789',
				approvingMemberDid: 'did:plc:alice1234567890123456789#dev-2'
			});
			assert.deepEqual(routed, {
				kind: 'group_via_member',
				actorDid: 'did:plc:alice1234567890123456789',
				groupDid: 'did:plc:group1234567890123456789',
				memberDid: 'did:plc:alice1234567890123456789'
			});

			assert.throws(
				() =>
					resolveSessionMlsRoutingLocal({
						sessionDid: 'did:plc:group1234567890123456789',
						approvingMemberDid: 'did:plc:group1234567890123456789'
					}),
				/GroupSessionMlsForbidden/
			);
		});

		it('blocks MLS workspace mutations and never enrolls groupDid when @member is unauthenticated', async (t) => {
			const env = installTestWorker({
				discoverJoinedGroupsPartitioned: async () => ({ workspaces: [], withoutChannels: [] }),
				createWorkspace: async () => makeSampleWorkspace(),
				ensureChatEnrolled: async () => ({ status: 'enrolled' })
			});
			t.after(env.cleanup);

			const unauthGroupUser: AuthState = {
				did: 'did:plc:groupacct123456789012345',
				handle: 'catbird.groups.catbird.blue',
				displayName: 'Catbird Labs',
				approvingMemberDid: 'did:plc:alice1234567890123456789',
				approvingMemberHandle: 'alice.bsky.social',
				approvingMemberAuthenticated: false
			};

			auth.setUser(unauthGroupUser);
			const state = get(workspaces);
			assert.equal(state.accountDid, 'did:plc:alice1234567890123456789');
			assert.equal(state.selectedWorkspaceDid, 'did:plc:groupacct123456789012345');
			assert.equal(state.activeGroupSession?.memberAuthenticated, false);

			await workspaces.refresh({ force: true });
			assert.equal(env.calls.length, 0);

			await assert.rejects(
				() =>
					workspaces.createWorkspace({
						displayName: 'Should Block',
						handleOrSlug: 'should-block'
					}),
				/Sign in as @alice\.bsky\.social/
			);
			assert.equal(env.calls.length, 0);
		});

		it('permits ensureUnifiedBrowserClientOpen & ensureChatEnrolled on @member under authenticated group session while blocking groupDid and unauthenticated @member', async (t) => {
			const groupDid = 'did:plc:groupacct123456789012345';
			const memberDid = 'did:plc:alice1234567890123456789';
			const openedParams: Array<Record<string, unknown>> = [];
			const pdsExchangeDids: string[] = [];

			const env = installTestWorker({
				openUnifiedClient: async (params: unknown) => {
					openedParams.push(params as Record<string, unknown>);
					return {
						accountDid: String((params as Record<string, unknown>).accountDid),
						accountDidHash: 'aa'.repeat(32),
						localStateWasReset: false
					};
				},
				oauthPdsExchange: async (did: unknown, _method: unknown, pdsPath: unknown) => {
					pdsExchangeDids.push(String(did));
					if (String(pdsPath).includes('com.atproto.space.getSpace')) {
						return { status: 200, body: new TextEncoder().encode('{}') };
					}
					return { status: 200, body: new TextEncoder().encode('{}') };
				},
				enrollUnifiedDevice: async () => ({ enrolled: true }),
				isDeviceRecordPending: async () => false,
				installContentRootKey: async () => {},
				setup: async () => {},
				replenishKeyPackages: async () => 0,
				startBackgroundTasks: async () => {},
				labyrinthStatus: async () => ({
					mailbox_space_uri: `at:space/${memberDid}/blue.catbird.partridge.mailbox/self`,
					epoch_seq: 1,
					current_device_id: 'dev-1',
					active_device_ids: ['dev-1'],
					pending_device_ids: [],
					archive_established: true,
					has_recovery_code: true,
					has_passkey_prf: false
				}),
				listRegisteredLabyrinthDevices: async () => [
					{ device_id: 'dev-1', status: 'active', is_current: true, pending_approval: false }
				],
				isLabyrinthDevicePendingApproval: async () => false,
				listConversations: async () => [],
				listConversationsDetailed: async () => []
			});
			t.after(env.cleanup);

			// Case A: Authenticated @member under @group session
			persistBrowserAuth(groupDid, 'petrel-oauth', {
				handle: 'catbird.groups.catbird.blue',
				pds: 'https://pds.example',
				approvingMemberDid: memberDid,
				approvingMemberHandle: 'alice.bsky.social',
				approvingMemberAuthenticated: true
			});

			assert.equal(resolveEffectiveBrowserMlsDid(readBrowserAuth()), memberDid);

			// Opening directly with groupDid is strictly forbidden.
			await assert.rejects(() => initWasm(groupDid), /GroupSessionMlsForbidden/);
			assert.equal(openedParams.length, 0);

			// Opening with memberDid succeeds without "The signed-in account changed" and never opens groupDid.
			await initWasm(memberDid);
			assert.equal(openedParams.length, 1);
			assert.equal(openedParams[0].accountDid, memberDid);
			assert.equal(openedParams[0].approvingMemberDid, null);

			// ensureChatEnrolled routes Spaces probe and enrollment strictly to memberDid (never groupDid).
			const enrolled = await ensureChatEnrolled(memberDid, REQUIRED_LABYRINTH_OAUTH_SCOPES);
			assert.equal(enrolled.did, memberDid);
			assert.equal(enrolled.state, 'active');
			assert.ok(pdsExchangeDids.length >= 1);
			assert.equal(
				pdsExchangeDids.every((d) => d === memberDid),
				true
			);

			// Case B: Unauthenticated @member blocks ensureUnifiedBrowserClientOpen cleanly.
			persistBrowserAuth(groupDid, 'petrel-oauth', {
				handle: 'catbird.groups.catbird.blue',
				approvingMemberDid: memberDid,
				approvingMemberHandle: 'alice.bsky.social',
				approvingMemberAuthenticated: false
			});
			assert.throws(
				() => resolveEffectiveBrowserMlsDid(readBrowserAuth()),
				/Sign in as @alice\.bsky\.social/
			);
			const beforeCount = openedParams.length;
			await assert.rejects(() => initWasm(memberDid), /Sign in as @alice\.bsky\.social/);
			assert.equal(openedParams.length, beforeCount);
		});
	});

	describe('org.atgrp.requestJoin & joinWorkspace handle/DID flow', () => {
		it('calls POST /xrpc/org.atgrp.requestJoin with aud=${hostDid}#atgrp, handles joined/pending/alreadyMember, and loads real categories', async (t) => {
			const groupDid = 'did:plc:tiddergrp123456789012345';
			const actorDid = 'did:plc:alice1234567890123456789';
			const hostOrigin = 'https://groups.tidder.online';
			const hostDid = 'did:web:groups.tidder.online';

			// 1) Pure helper checks aud, lxm, body, joined / pending / alreadyMember
			const minted: Array<{ did: string; aud: string; lxm: string }> = [];
			const seenRequests: Array<{ url: string; auth: string | null; body: unknown }> = [];
			const mkFetch = (status: number, jsonBody: unknown) =>
				(async (url: RequestInfo | URL, init?: RequestInit) => {
					const headers = new Headers(init?.headers);
					seenRequests.push({
						url: String(url),
						auth: headers.get('Authorization'),
						body: init?.body ? JSON.parse(String(init.body)) : null
					});
					return new Response(JSON.stringify(jsonBody), {
						status,
						headers: { 'Content-Type': 'application/json' }
					});
				}) as typeof fetch;

			const joined = await requestAtgrpJoin({
				actorDid,
				groupDid,
				hostOrigin,
				hostDid,
				mintServiceToken: async (did, aud, lxm) => {
					minted.push({ did, aud, lxm });
					return 'atgrp-service-jwt';
				},
				fetchFn: mkFetch(200, { status: 'joined' })
			});
			assert.equal(joined.status, 'joined');
			assert.deepEqual(minted, [
				{ did: actorDid, aud: 'did:web:groups.tidder.online#atgrp', lxm: REQUEST_ATGRP_JOIN_NSID }
			]);
			assert.equal(seenRequests[0].url, 'https://groups.tidder.online/xrpc/org.atgrp.requestJoin');
			assert.equal(seenRequests[0].auth, 'Bearer atgrp-service-jwt');
			assert.deepEqual(seenRequests[0].body, { group: groupDid });

			const pending = await requestAtgrpJoin({
				actorDid,
				groupDid,
				hostOrigin,
				hostDid,
				mintServiceToken: async () => 'atgrp-service-jwt',
				fetchFn: mkFetch(200, { status: 'pending' })
			});
			assert.equal(pending.status, 'pending');

			const already = await requestAtgrpJoin({
				actorDid,
				groupDid,
				hostOrigin,
				hostDid,
				mintServiceToken: async () => 'atgrp-service-jwt',
				fetchFn: mkFetch(409, { error: 'AlreadyMember', message: 'User is already a member' })
			});
			assert.equal(already.status, 'alreadyMember');

			// 2) Full workspaces.joinWorkspace flow: resolves handle -> PLC -> org.atgrp.requestJoin -> refresh() real categories
			const realWorkspace = makeSampleWorkspace({
				groupDid,
				handle: 'tidder.groups.tidder.online',
				displayName: 'Tidder Community',
				hostOrigin,
				hostDid,
				categories: [
					{
						rkey: 'cat-community',
						name: 'Community',
						order: 100,
						collapsedByDefault: false,
						createdAt: '2026-12-28T00:00:00.000Z'
					}
				]
			});
			let joinMode: 'joined' | 'pending' = 'joined';
			const requestJoinUrls: string[] = [];
			let snapshotCalls = 0;

			const env = installTestWorker({
				oauthServiceToken: async (did: unknown, audience: unknown, lxm: unknown) => {
					assert.equal(did, actorDid);
					assert.equal(audience, 'did:web:groups.tidder.online#atgrp');
					assert.equal(lxm, REQUEST_ATGRP_JOIN_NSID);
					return 'atgrp-join-jwt';
				},
				discoverJoinedGroupsPartitioned: async () => ({
					workspaces: [realWorkspace],
					withoutChannels: []
				}),
				fetchWorkspaceSnapshot: async () => {
					snapshotCalls += 1;
					return { groupDid, members: [], channelSpaces: [] };
				}
			});
			t.after(env.cleanup);

			workspaces.setAccount({ did: actorDid, handle: 'alice.bsky.social' });

			const mockFetch = (async (input: RequestInfo | URL) => {
				const url = String(input);
				if (url.includes('com.atproto.identity.resolveHandle')) {
					return new Response(JSON.stringify({ did: groupDid }), { status: 200 });
				}
				if (url.includes('plc.directory')) {
					return new Response(
						JSON.stringify({
							alsoKnownAs: ['at://tidder.groups.tidder.online'],
							service: [{ id: '#atproto_pds', serviceEndpoint: hostOrigin }]
						}),
						{ status: 200 }
					);
				}
				if (url.endsWith('/xrpc/org.atgrp.requestJoin')) {
					requestJoinUrls.push(url);
					return new Response(JSON.stringify({ status: joinMode }), { status: 200 });
				}
				return new Response('Not found', { status: 404 });
			}) as typeof fetch;

			// Approval-pending join stops before snapshot/channel selection and announces pending status
			joinMode = 'pending';
			const pendingRes = await workspaces.joinWorkspace({
				identifierOrInvite: '@tidder.groups.tidder.online',
				fetchFn: mockFetch
			});
			assert.equal(pendingRes.kind, 'pending');
			assert.equal(requestJoinUrls.length, 1);
			assert.equal(snapshotCalls, 0);
			assert.match(get(liveMessages).polite, /awaiting admin approval/);

			// Approved join discovers real categories (`Community`) via refresh() instead of fabricating `General`
			joinMode = 'joined';
			const joinedRes = await workspaces.joinWorkspace({
				identifierOrInvite: '@tidder.groups.tidder.online',
				fetchFn: mockFetch
			});
			assert.equal(joinedRes.kind, 'workspace');
			if (joinedRes.kind === 'workspace') {
				assert.deepEqual(
					joinedRes.workspace.categories.map((c) => c.name),
					['Community']
				);
			}
			assert.equal(snapshotCalls, 0);
			assert.equal(get(activeWorkspace)?.groupDid, groupDid);
		});
	});

	describe('PostPolicyRejectionRecord DTO parity', () => {
		it('preserves exact catbird-mls camelCase fields through listPostPolicyRejections', async (t) => {
			const record: PostPolicyRejectionRecord = {
				conversationId: 'ws-convo-announcements',
				messageId: 'msg-rejected-42',
				seq: 42,
				senderDid: 'did:plc:member1234567890123456',
				senderRoleAtSeq: 'member',
				requiredPolicy: 'adminsOnly',
				rejectedAtMs: 1735400000000
			};
			const env = installTestWorker({
				listPostPolicyRejections: async () => [record]
			});
			t.after(env.cleanup);

			const out = await listPostPolicyRejections('ws-convo-announcements');
			assert.deepEqual(out, [record]);
		});
	});

	describe('Workspace creation (Option 5A vs BYO), Enable Channels, channel walking & policy', () => {
		it('mints Option 5A admission JWT for groups.catbird.blue and skips admission for BYO host', async (t) => {
			const createdInputs: Array<Record<string, unknown>> = [];
			const env = installTestWorker({
				oauthServiceToken: async (did: unknown, audience: unknown, lxm: unknown) => {
					assert.equal(did, 'did:plc:alice1234567890123456789');
					assert.equal(audience, 'did:web:api.catbird.blue#atproto_gateway');
					assert.equal(lxm, REQUEST_WORKSPACE_ADMISSION_NSID);
					return 'pds-service-jwt-token';
				},
				createWorkspace: async (input: unknown) => {
					const rec = input as Record<string, unknown>;
					createdInputs.push(rec);
					return makeSampleWorkspace({
						groupDid:
							rec.hostOrigin === DEFAULT_GROUP_HOST_ORIGIN
								? 'did:plc:newcatbirdws123456789012'
								: 'did:plc:newbyows1234567890123456',
						displayName: String(rec.displayName),
						handle: String(rec.handle),
						hostOrigin: String(rec.hostOrigin),
						hostDid: String(rec.hostDid)
					});
				}
			});
			t.after(env.cleanup);

			workspaces.setAccount({
				did: 'did:plc:alice1234567890123456789',
				handle: 'alice.bsky.social'
			});

			let admissionFetches = 0;
			const mockFetch = (async (url: RequestInfo | URL) => {
				admissionFetches += 1;
				assert.equal(
					String(url),
					'https://api.catbird.blue/xrpc/blue.catbird.chat.requestWorkspaceAdmission'
				);
				return new Response(
					JSON.stringify({
						token: 'founder-jwt-123',
						expiresAt: '2026-12-28T23:59:00Z',
						groupHostDid: DEFAULT_GROUP_HOST_DID,
						issuerDid: DEFAULT_WORKSPACE_ADMISSION_DID
					}),
					{ status: 200 }
				);
			}) as typeof fetch;

			// 1) Hosted groups.catbird.blue → automatically calls Option 5A admission endpoint
			const hosted = await workspaces.createWorkspace({
				displayName: 'Design Systems',
				handleOrSlug: 'design-systems',
				fetchFn: mockFetch
			});
			assert.equal(admissionFetches, 1);
			assert.equal(createdInputs[0].handle, 'design-systems.groups.catbird.blue');
			assert.equal(createdInputs[0].admissionToken, 'founder-jwt-123');
			assert.equal(get(activeWorkspace)?.groupDid, hosted.groupDid);

			// 2) BYO host → skips Catbird Option 5A admission endpoint
			const byo = await workspaces.createWorkspace({
				displayName: 'Tidder Guild',
				handleOrSlug: 'tidder-guild',
				hostOrigin: 'https://groups.tidder.example',
				fetchFn: mockFetch
			});
			assert.equal(admissionFetches, 1);
			assert.equal(createdInputs[1].hostOrigin, 'https://groups.tidder.example');
			assert.equal(createdInputs[1].hostDid, 'did:web:groups.tidder.example');
			assert.equal(createdInputs[1].handle, 'tidder-guild.groups.tidder.example');
			assert.equal(createdInputs[1].admissionToken, null);
			assert.equal(isByoHost(byo.hostOrigin), true);
		});

		it('allows 1-tap Enable Channels for group admins and rejects non-admins with ask-admin notice', async (t) => {
			const adminGroup = makeUnenabledGroup({ viewerIsAdmin: true });
			const memberGroup = makeUnenabledGroup({
				groupDid: 'did:plc:memberonlygrp12345678901',
				displayName: 'Open Source Guild',
				viewerRoles: ['member'],
				viewerIsAdmin: false
			});
			const env = installTestWorker({
				enableChannelsForGroup: async () =>
					makeSampleWorkspace({
						groupDid: adminGroup.groupDid,
						displayName: adminGroup.displayName,
						handle: adminGroup.handle,
						hostOrigin: adminGroup.hostOrigin,
						hostDid: adminGroup.hostDid
					})
			});
			t.after(env.cleanup);

			workspaces.setAccount({
				did: 'did:plc:alice1234567890123456789',
				handle: 'alice.bsky.social'
			});
			workspaces.seedState({ groupsWithoutChannels: [adminGroup, memberGroup] });

			await assert.rejects(
				() => workspaces.enableChannelsForGroup(memberGroup),
				/Ask a group admin to enable channels/
			);
			assert.equal(env.calls.length, 0);

			const enabled = await workspaces.enableChannelsForGroup(adminGroup);
			assert.equal(enabled.groupDid, adminGroup.groupDid);
			assert.equal(
				get(workspaces).groupsWithoutChannels.some((g) => g.groupDid === adminGroup.groupDid),
				false
			);
			assert.equal(get(liveMessages).polite, 'Enabled channels for ATProtoDrive Team');
		});

		it('turns the group membership check on before every path that creates a channel', async (t) => {
			const ws = makeSampleWorkspace();
			const env = installTestWorker({
				createWorkspace: async () => ws,
				enableChannelsForGroup: async () => ws,
				createChannel: async () => ({
					...ws.channels[0],
					rkey: 'newchannelrkey',
					conversationId: 'ws-convo-new-channel',
					name: 'releases'
				})
			});
			t.after(env.cleanup);
			workspaces.setAccount({
				did: 'did:plc:alice1234567890123456789',
				handle: 'alice.bsky.social'
			});

			const creations: Array<[string, () => Promise<unknown>]> = [
				[
					'createWorkspace',
					() =>
						workspaces.createWorkspace({
							displayName: 'Design Systems',
							handleOrSlug: 'design-systems',
							admissionToken: 'founder-jwt-123'
						})
				],
				[
					'enableChannelsForGroup',
					() => workspaces.enableChannelsForGroup(makeUnenabledGroup({ viewerIsAdmin: true }))
				],
				[
					'createChannel',
					() => workspaces.createChannel({ groupDid: ws.groupDid, name: 'releases' })
				]
			];
			for (const [method, create] of creations) {
				env.calls.length = 0;
				await create();
				const relevant = env.calls.filter(
					(c) => c.method === 'setOd1cEnforcementEnabled' || c.method === method
				);
				assert.deepEqual(
					relevant.map((c) => c.method),
					['setOd1cEnforcementEnabled', method]
				);
				assert.deepEqual(relevant[0].args, [true]);
			}
		});

		it('creates nothing when the group membership check cannot be turned on', async (t) => {
			const ws = makeSampleWorkspace();
			const env = installTestWorker({
				setOd1cEnforcementEnabled: async () => {
					throw new Error('membership check storage unavailable');
				}
			});
			t.after(env.cleanup);
			workspaces.setAccount({
				did: 'did:plc:alice1234567890123456789',
				handle: 'alice.bsky.social'
			});
			workspaces.seedState({
				optedIn: true,
				workspaces: [ws],
				selectedWorkspaceDid: ws.groupDid
			});

			let admissionFetches = 0;
			const mockFetch = (async () => {
				admissionFetches += 1;
				return new Response('{}', { status: 200 });
			}) as typeof fetch;
			const refusal = /membership check storage unavailable/;
			await assert.rejects(
				() =>
					workspaces.createWorkspace({
						displayName: 'Design Systems',
						handleOrSlug: 'design-systems',
						fetchFn: mockFetch
					}),
				refusal
			);
			await assert.rejects(
				() => workspaces.enableChannelsForGroup(makeUnenabledGroup({ viewerIsAdmin: true })),
				refusal
			);
			await assert.rejects(
				() => workspaces.createChannel({ groupDid: ws.groupDid, name: 'releases' }),
				refusal
			);

			assert.equal(admissionFetches, 0);
			const created = env.calls.filter((c) =>
				['createWorkspace', 'enableChannelsForGroup', 'createChannel'].includes(c.method)
			);
			assert.deepEqual(created, []);
			assert.equal(get(workspaces).workspaces.length, 1);
			assert.equal(get(workspaces).workspaces[0].channels.length, ws.channels.length);
		});

		it('walks channels with Alt+Up/Down while skipping collapsed categories and returns null in DMs mode', async (t) => {
			const ws = makeSampleWorkspace();
			const env = installTestWorker();
			t.after(env.cleanup);

			workspaces.setAccount({
				did: 'did:plc:alice1234567890123456789',
				handle: 'alice.bsky.social'
			});
			workspaces.seedState({
				optedIn: true,
				workspaces: [ws],
				selectedWorkspaceDid: null
			});

			// In DMs mode, walkChannel returns null so layout falls back to DM cycling.
			assert.equal(workspaces.walkChannel(1), null);

			workspaces.selectWorkspace(ws.groupDid);
			assert.equal(get(liveMessages).polite, 'Switched to workspace Catbird Labs');

			const first = workspaces.walkChannel(1);
			assert.equal(first?.name, 'general');
			assert.equal(get(selectedConversationId), 'ws-convo-general');

			const second = workspaces.walkChannel(1);
			assert.equal(second?.name, 'mods');
			assert.equal(isChannelRoleGated(second!), true);

			// Collapse the Updates category (`cat-news`) — walking wraps back to #general instead of #announcements.
			workspaces.toggleCategory(ws.groupDid, 'cat-news');
			const wrapped = workspaces.walkChannel(1);
			assert.equal(wrapped?.name, 'general');

			const flat = flattenOrderedChannels(ws, new Set(['cat-news']));
			assert.deepEqual(
				flat.map((c) => c.name),
				['general', 'mods']
			);
			assert.equal(groupChannelsByCategory(ws).length, 2);
		});

		it('enforces channel postPolicy and archived read-only gating across admin, moderator, and member roles', () => {
			assert.equal(canPostInChannel('allMembers', 'member', false, 'general').allowed, true);
			assert.equal(canPostInChannel('moderatorsAndAdmins', 'member', false, 'mods').allowed, false);
			assert.match(
				canPostInChannel('moderatorsAndAdmins', 'member', false, 'mods').reason ?? '',
				/Only moderators and admins/
			);
			assert.equal(
				canPostInChannel('moderatorsAndAdmins', 'moderator', false, 'mods').allowed,
				true
			);
			assert.equal(
				canPostInChannel('adminsOnly', 'moderator', false, 'announcements').allowed,
				false
			);
			assert.equal(canPostInChannel('adminsOnly', 'admin', false, 'announcements').allowed, true);
			assert.equal(canPostInChannel('allMembers', 'admin', true, 'v1-archive').allowed, false);
			assert.match(
				canPostInChannel('allMembers', 'admin', true, 'v1-archive').reason ?? '',
				/archived and read-only/
			);
			assert.equal(isChannelAnnouncement({ postPolicy: 'adminsOnly' }), true);
			assert.equal(isChannelAnnouncement({ postPolicy: 'allMembers' }), false);
		});

		it('computes workspace unread counts and mention totals while excluding muted channels', () => {
			const ws = makeSampleWorkspace();
			const byId = new Map<string, Conversation>([
				[
					'ws-convo-general',
					{
						id: 'ws-convo-general',
						displayName: '#general',
						members: [],
						unreadCount: 3,
						mentionCount: 1,
						isGroup: true,
						conversationKind: 'channel'
					}
				],
				[
					'ws-convo-mods',
					{
						id: 'ws-convo-mods',
						displayName: '#mods',
						members: [],
						unreadCount: 5,
						mentionCount: 2,
						isGroup: true,
						conversationKind: 'channel'
					}
				]
			]);

			assert.deepEqual(getWorkspaceUnreadStats(ws, byId, new Set()), {
				unreadCount: 8,
				mentionCount: 3,
				hasUnread: true
			});
			assert.deepEqual(getWorkspaceUnreadStats(ws, byId, new Set(['ws-convo-mods'])), {
				unreadCount: 3,
				mentionCount: 1,
				hasUnread: true
			});
			assert.equal(
				normalizeHandleForHost('my-team', DEFAULT_GROUP_HOST_ORIGIN),
				'my-team.groups.catbird.blue'
			);
			assert.equal(
				deriveHostDidFromOrigin('https://groups.tidder.example'),
				'did:web:groups.tidder.example'
			);
		});
	});

	describe('Two-way binding fail-closed, RosterDriftBanner & reconciliation', () => {
		it('inspects drift for admin/mod on Verified channels, skips unverified/members, and announces reconciliation', async (t) => {
			const ws = makeSampleWorkspace();
			const unverifiedChannel: ChannelRecordDto = {
				...ws.channels[0],
				rkey: 'spoofed',
				conversationId: 'ws-convo-spoofed',
				name: 'spoofed',
				bindingStatus: {
					UnverifiedWorkspaceBinding: { reason: 'workspaceBinding groupDid mismatch' }
				}
			};
			const wsWithSpoof: WorkspaceSummary = {
				...ws,
				channels: [...ws.channels, unverifiedChannel]
			};

			const sampleDrift: WorkspaceDriftReport = {
				groupDid: ws.groupDid,
				conversationId: 'ws-convo-general',
				channelSpaceUri: ws.channels[0].spaceUri,
				channelRkey: ws.channels[0].rkey,
				bindingStatus: 'Verified',
				membersToRemove: ['did:plc:removeduser1234567890123'],
				roleUpdates: [
					{
						userDid: 'did:plc:promotedmod1234567890123',
						currentMlsRole: 'member',
						desiredMlsRole: 'moderator'
					}
				],
				inviteLinkRotationNeeded: true,
				affectedUnjoinedChannels: []
			};

			const env = installTestWorker({
				inspectWorkspaceChannelDrift: async () => sampleDrift,
				reconcileWorkspaceChannel: async () => ({
					conversationId: 'ws-convo-general',
					channelSpaceUri: ws.channels[0].spaceUri,
					channelRkey: ws.channels[0].rkey,
					removedDids: ['did:plc:removeduser1234567890123'],
					updatedRoles: sampleDrift.roleUpdates,
					rotatedInviteLinkId: 'inv-new-123',
					updatedChannelSpaceRecord: true
				})
			});
			t.after(env.cleanup);

			workspaces.setAccount({
				did: 'did:plc:alice1234567890123456789',
				handle: 'alice.bsky.social'
			});
			workspaces.seedState({
				optedIn: true,
				workspaces: [wsWithSpoof],
				selectedWorkspaceDid: ws.groupDid
			});

			// Fail-closed: UnverifiedWorkspaceBinding never triggers drift inspection or reconciliation.
			assert.equal(
				normalizeWorkspaceBindingStatus(unverifiedChannel.bindingStatus).kind,
				'unverified'
			);
			const skippedUnverified = await workspaces.inspectChannelDrift(
				ws.groupDid,
				unverifiedChannel
			);
			assert.equal(skippedUnverified, null);
			assert.equal(env.calls.filter((c) => c.method === 'inspectWorkspaceChannelDrift').length, 0);

			// Verified channel + admin viewer populates drift report.
			const report = await workspaces.inspectChannelDrift(ws.groupDid, ws.channels[0]);
			assert.equal(hasActionableDrift(report), true);
			assert.equal(get(workspaces).driftByConvo['ws-convo-general']?.membersToRemove.length, 1);

			conversations.select('ws-convo-general');
			assert.equal(get(activeChannelContext)?.drift?.membersToRemove.length, 1);

			// 1-click Reconcile clears drift and emits LiveAnnouncer confirmation.
			const outcome = await workspaces.reconcileChannel(ws.groupDid, ws.channels[0]);
			assert.equal(outcome.removedDids.length, 1);
			assert.equal(get(workspaces).driftByConvo['ws-convo-general'], null);
			assert.equal(
				get(liveMessages).polite,
				'Reconciled #general: removed 1 member, updated 1 role, rotated invite link'
			);
		});
	});

	describe('Local Bluesky block collapsing in workspace channels (Spec §6.1)', () => {
		it('never auto-leaves workspace channel conversations on block, syncing localBlockedDids instead', async (t) => {
			const blockedDid = 'did:plc:blockedpeer1234567890123';
			const aliceDid = 'did:plc:alice1234567890123456789';
			const ws = makeSampleWorkspace();
			const leftIds: string[] = [];
			let syncedBlocked: string[] = [];

			const env = installTestWorker({
				oauthPdsExchange: async () => ({
					status: 200,
					body: new TextEncoder().encode(
						JSON.stringify({
							records: [
								{
									uri: `at://${aliceDid}/app.bsky.graph.block/3kblock1`,
									value: { subject: blockedDid }
								}
							]
						})
					)
				}),
				leaveConversation: async (convoId: unknown) => {
					leftIds.push(String(convoId));
				},
				setLocalBlockedDids: async (dids: unknown) => {
					syncedBlocked = Array.isArray(dids) ? (dids as string[]) : [];
				}
			});
			t.after(env.cleanup);

			persistBrowserAuth(aliceDid);
			workspaces.setAccount({ did: aliceDid, handle: 'alice.bsky.social' });
			workspaces.seedState({
				optedIn: true,
				workspaces: [ws],
				selectedWorkspaceDid: ws.groupDid
			});

			conversations.setItems([
				{
					id: 'dm-with-blocked',
					displayName: 'Blocked Peer',
					members: [blockedDid],
					unreadCount: 0,
					isGroup: false,
					conversationKind: 'direct'
				},
				{
					id: 'ws-convo-general',
					displayName: '#general',
					members: [blockedDid],
					unreadCount: 0,
					isGroup: true,
					conversationKind: 'channel'
				}
			]);

			assert.equal(get(workspaceConversationIds).has('ws-convo-general'), true);
			assert.deepEqual(
				affectedConversationsFor(blockedDid).map((c) => c.id),
				['dm-with-blocked']
			);

			const leftCount = await reconcileBlockedConversations();
			assert.equal(leftCount, 1);

			// Direct DM auto-leaves, workspace #channel MUST NOT leave!
			assert.deepEqual(leftIds, ['dm-with-blocked']);
			assert.equal(
				get(conversations).items.some((c) => c.id === 'ws-convo-general'),
				true
			);
			assert.equal(get(localBlockedDidSet).has(blockedDid), true);
			assert.deepEqual(syncedBlocked, [blockedDid]);

			// Local "Show hidden message" toggle flips per message ID.
			assert.equal(get(revealedBlockedMessageIdSet).has('msg-blocked-1'), false);
			assert.equal(workspaces.toggleRevealBlockedMessage('msg-blocked-1'), true);
			assert.equal(get(revealedBlockedMessageIdSet).has('msg-blocked-1'), true);
			assert.equal(workspaces.toggleRevealBlockedMessage('msg-blocked-1'), false);
			assert.equal(get(revealedBlockedMessageIdSet).has('msg-blocked-1'), false);
		});
	});

	describe(
		'Verified Stage 1A catbird-mls-web compiled WASM exports parity',
		{ skip: !HAS_BUILT_WASM },
		() => {
			it('exposes all 6 pure helpers and all 14 WorkspaceClient + session/block/policy methods', async () => {
				const mod = (await import(pathToFileURL(wasmPkgEntry).href)) as Record<string, unknown>;
				const initSync = mod.initSync as (arg: { module: BufferSource }) => unknown;
				initSync({ module: fs.readFileSync(WASM_BINARY_PATH) });

				// All 6 pure helpers
				const wsSpaceUri = mod.workspaceSpaceUri as (did: string) => string;
				const chSpaceUri = mod.channelsSpaceUri as (did: string, skey: string) => string;
				const validateBinding = mod.validateWorkspaceBinding as (binding: unknown) => void;
				const verifyTwoWay = mod.verifyTwoWayWorkspaceBinding as (input: unknown) => unknown;
				const resolveActor = mod.resolveMlsActorIdentity as (session: unknown) => unknown;
				const requirePersonal = mod.requirePersonalMlsIdentity as (session: unknown) => string;

				const groupDid = 'did:plc:wasmgroup123456789012345';
				assert.equal(wsSpaceUri(groupDid), buildWorkspaceSpaceUri(groupDid));
				assert.equal(chSpaceUri(groupDid, 'default'), buildChannelsSpaceUri(groupDid, 'default'));

				const validBinding = {
					groupDid,
					channelSpaceUri: buildChannelsSpaceUri(groupDid, 'default'),
					channelRkey: 'general',
					channelMode: 'mls',
					historyPolicy: 'shared',
					postPolicy: 'allMembers',
					predecessorConversationId: null
				};
				validateBinding(validBinding);
				assert.throws(() => validateBinding({ ...validBinding, channelMode: 'open' }));

				const verified = verifyTwoWay({
					conversationId: 'convo-1',
					sequencerDid: 'did:web:chat.catbird.blue',
					mlsBinding: validBinding,
					metadataRoleAtOrigin: 'admin',
					observation: {
						kind: 'found',
						groupDid,
						channelSpaceUri: validBinding.channelSpaceUri,
						channelRkey: 'general',
						recordConversationId: 'convo-1',
						recordSequencerDid: 'did:web:chat.catbird.blue'
					}
				});
				assert.equal(normalizeWorkspaceBindingStatus(verified).kind, 'verified');

				const spoofed = verifyTwoWay({
					conversationId: 'convo-1',
					sequencerDid: 'did:web:chat.catbird.blue',
					mlsBinding: validBinding,
					metadataRoleAtOrigin: 'admin',
					observation: {
						kind: 'found',
						groupDid: 'did:plc:othergroup12345678901234',
						channelSpaceUri: validBinding.channelSpaceUri,
						channelRkey: 'general',
						recordConversationId: 'convo-1',
						recordSequencerDid: 'did:web:chat.catbird.blue'
					}
				});
				assert.equal(normalizeWorkspaceBindingStatus(spoofed).kind, 'unverified');

				assert.equal(
					requirePersonal({
						sessionDid: 'did:plc:alice1234567890123456789',
						approvingMemberDid: null
					}),
					'did:plc:alice1234567890123456789'
				);
				assert.throws(() =>
					requirePersonal({
						sessionDid: groupDid,
						approvingMemberDid: 'did:plc:alice1234567890123456789'
					})
				);
				const routing = resolveActor({
					sessionDid: groupDid,
					approvingMemberDid: 'did:plc:alice1234567890123456789'
				}) as Record<string, unknown>;
				assert.ok(routing && typeof routing === 'object' && 'RouteToApprovingMember' in routing);

				// WasmMlsClient static + prototype WorkspaceClient / session / block / policy methods
				const WasmMlsClient = mod.WasmMlsClient as {
					openForSessionAsync?: unknown;
					prototype: Record<string, unknown>;
				};
				assert.equal(typeof WasmMlsClient.openForSessionAsync, 'function');

				const requiredMethods = [
					'discoverJoinedGroupsPartitioned',
					'listWorkspaces',
					'listJoinedGroupsWithoutChannels',
					'createWorkspace',
					'enableChannelsForGroup',
					'createCategory',
					'createChannel',
					'joinChannel',
					'updateChannelCategory',
					'fetchWorkspaceSnapshot',
					'inspectWorkspaceChannelDrift',
					'reconcileWorkspaceChannel',
					'reconcileWorkspaceEjection',
					'cacheWorkspaceHostHint',
					'createChannelConversation',
					'updateChannelWorkspaceBinding',
					'changeParticipantRole',
					'setSessionMemberDid',
					'approvingMemberDid',
					'sessionMlsRouting',
					'setLocalBlockedDids',
					'listLocalBlockedDids',
					'listChannelMessagesWithBlockFlags',
					'listPostPolicyRejections'
				];
				for (const name of requiredMethods) {
					assert.equal(
						typeof WasmMlsClient.prototype[name],
						'function',
						`WasmMlsClient.prototype.${name} must be exported by catbird-mls-web`
					);
				}
			});
		}
	);

	describe('3-column SvelteKit UI landmarks, keyboard shortcuts & component wiring', () => {
		it('wires WorkspaceRail, ChannelSidebar, WorkspaceCreateModal, RosterDriftBanner, block collapse, and shortcuts', () => {
			const rail = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/WorkspaceRail.svelte'),
				'utf8'
			);
			assert.match(rail, /<nav\b[^>]*aria-label="Workspaces"/);
			assert.match(rail, /Direct Messages and Private Groups/);
			assert.match(rail, /Create or join workspace/);

			const channelSidebar = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ChannelSidebar.svelte'),
				'utf8'
			);
			assert.match(channelSidebar, /<aside\b[^>]*id="sidebar"[^>]*tabindex="-1"/);
			assert.match(channelSidebar, /role="tree"/);
			assert.match(channelSidebar, /role="treeitem"/);
			assert.match(channelSidebar, /role="group"/);
			assert.match(channelSidebar, /data-testid="ws-byo-badge"/);

			const modal = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/WorkspaceCreateModal.svelte'),
				'utf8'
			);
			assert.match(modal, /<dialog\b[^>]*aria-labelledby="workspace-create-modal-title"/);
			assert.match(modal, /Create Workspace/);
			assert.match(modal, /Enable Channels/);
			assert.match(modal, /Join Workspace/);
			assert.match(modal, /Ask an admin to enable channels/);

			const banner = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/RosterDriftBanner.svelte'),
				'utf8'
			);
			assert.match(banner, /<section\b[^>]*aria-label="Workspace channel status"/);
			assert.match(banner, /Workspace host unreachable/);
			assert.match(banner, /Channel unlinked/);
			assert.match(banner, /Unverified workspace binding/);
			assert.match(banner, /Reconcile/);
			assert.match(banner, /Acting as/);

			const bubble = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/MessageBubble.svelte'),
				'utf8'
			);
			assert.match(bubble, /Show hidden message/);
			assert.match(bubble, /Message from blocked user hidden/);
			assert.match(bubble, /\$auth\.user\?\.approvingMemberDid \|\| \$auth\.user\?\.did/);

			const sidebar = fs.readFileSync(path.join(SRC_ROOT, 'lib/components/Sidebar.svelte'), 'utf8');
			assert.match(
				sidebar,
				/user\.approvingMemberDid && user\.approvingMemberAuthenticated === false/
			);

			const emptyWs = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/EmptyWorkspace.svelte'),
				'utf8'
			);
			assert.match(
				emptyWs,
				/user\.approvingMemberDid && user\.approvingMemberAuthenticated === false/
			);

			const composer = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/Composer.svelte'),
				'utf8'
			);
			assert.match(composer, /data-testid="composer-disabled-reason"/);

			const palette = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/CommandPalette.svelte'),
				'utf8'
			);
			assert.match(palette, /Workspaces &amp; channels/);
			assert.match(palette, /Create or join workspace/);

			const page = fs.readFileSync(path.join(SRC_ROOT, 'routes/+page.svelte'), 'utf8');
			assert.match(page, /<WorkspaceRail\b/);
			assert.match(page, /<ChannelSidebar\b/);
			assert.match(page, /<RosterDriftBanner\b/);
			assert.match(page, /<WorkspaceCreateModal\b/);

			const layout = fs.readFileSync(path.join(SRC_ROOT, 'routes/+layout.svelte'), 'utf8');
			assert.match(layout, /workspaces\.walkChannel\(/);
		});
	});
});
