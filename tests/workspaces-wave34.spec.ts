import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import { wasmPkgEntry } from '../scripts/wasm-package.ts';
import type { Message } from '../src/lib/tauri.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { describeChatError, describeInviteLinkError } from '../src/lib/chat-errors.ts';
import { conversations } from '../src/lib/stores/conversations.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { activeChannelContext, workspaces } from '../src/lib/stores/workspaces.ts';
import { __setWorkerFactoryForTests } from '../src/lib/wasm.ts';
import {
	buildChannelsSpaceUri,
	channelHistoryVisibilityLabel,
	channelScrollbackSourceLabel,
	DEFAULT_GROUP_HOST_DID,
	DEFAULT_GROUP_HOST_ORIGIN,
	formatChannelAuthOutageBanner,
	hasLegacyStaticInviteSecret,
	normalizeChannelHistoryVisibility,
	shouldJoinChannelViaOd1c,
	toWasmChannelHistoryVisibility,
	type ChannelAuthOutageState,
	type ChannelEraStateDto,
	type ChannelRecordDto,
	type ChannelScrollbackPage,
	type PartridgeV2GoldenVectorReport,
	type WorkspaceSummary
} from '../src/lib/workspaces.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');
const WASM_BINARY_PATH = path.join(path.dirname(wasmPkgEntry), 'catbird_mls_web_bg.wasm');
const GOLDEN_VECTORS_PATH = path.resolve(
	__dirname,
	'../../labyrinth/vectors/partridge_v2_channel_eras.json'
);
const HAS_BUILT_WASM = fs.existsSync(wasmPkgEntry) && fs.existsSync(WASM_BINARY_PATH);
const HAS_GOLDEN_VECTORS = fs.existsSync(GOLDEN_VECTORS_PATH);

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

function makeWorkspace(overrides: Partial<ChannelRecordDto> = {}): WorkspaceSummary {
	const groupDid = 'did:plc:grpw34test00000000000001';
	const spaceUri = buildChannelsSpaceUri(groupDid, 'default');
	return {
		groupDid,
		handle: 'w34.groups.catbird.blue',
		displayName: 'Wave 3/4 Workspace',
		description: 'Partridge v2 + OD-1C test workspace',
		hostOrigin: DEFAULT_GROUP_HOST_ORIGIN,
		hostDid: DEFAULT_GROUP_HOST_DID,
		memberCount: 24,
		viewerRoles: ['admin'],
		viewerMlsRole: 'admin',
		config: {
			defaultSequencerDid: 'did:web:chat.catbird.blue',
			archiveIndexerDid: 'did:web:archive.catbird.blue',
			defaultChannelSpace: spaceUri,
			defaultChannelId: '550e8400-e29b-41d4-a716-446655440934',
			defaultHistoryVisibility: 'shared',
			createdAt: '2026-12-29T00:00:00.000Z'
		},
		categories: [
			{
				rkey: 'cat1',
				name: 'General',
				order: 100,
				collapsedByDefault: false,
				createdAt: '2026-12-29T00:00:00.000Z'
			}
		],
		channels: [
			{
				rkey: 'general',
				spaceUri,
				channelMode: 'mls',
				conversationId: '550e8400-e29b-41d4-a716-446655440934',
				sequencerDid: 'did:web:chat.catbird.blue',
				categoryRkey: 'cat1',
				name: 'general',
				topic: 'Wave 3 & Wave 4',
				order: 100,
				historyPolicy: 'shared',
				rollingDays: null,
				postPolicy: 'allMembers',
				inviteLinkId: null,
				inviteSecret: null,
				inviteMode: 'delegationAccess',
				archived: false,
				createdAt: '2026-12-29T00:00:00.000Z',
				bindingStatus: 'Verified',
				...overrides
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
			messages.setAccount(undefined);
			if (prevLocal) Object.defineProperty(globalThis, 'localStorage', prevLocal);
			else delete (globalThis as Record<string, unknown>).localStorage;
			if (prevSession) Object.defineProperty(globalThis, 'sessionStorage', prevSession);
			else delete (globalThis as Record<string, unknown>).sessionStorage;
		}
	};
}

describe('Atmosphere Groups Wave 3 (Partridge v2) + Wave 4 (OD-1C) (catmos web)', () => {
	describe('Pure TypeScript Wave 3 & Wave 4 helpers and error copy', () => {
		it('normalizes and formats shared, rollingDays, and fromJoin historyVisibility variants', () => {
			assert.deepEqual(normalizeChannelHistoryVisibility('shared'), {
				mode: 'shared',
				rollingDays: null
			});
			assert.deepEqual(normalizeChannelHistoryVisibility({ rollingDays: { rolling_days: 14 } }), {
				mode: 'rollingDays',
				rollingDays: 14
			});
			assert.deepEqual(normalizeChannelHistoryVisibility('fromJoin'), {
				mode: 'fromJoin',
				rollingDays: null
			});
			assert.deepEqual(toWasmChannelHistoryVisibility('rollingDays', 30), {
				rollingDays: { rolling_days: 30 }
			});
			assert.equal(
				channelHistoryVisibilityLabel({ mode: 'shared', rollingDays: null }),
				'Shared history'
			);
			assert.equal(
				channelHistoryVisibilityLabel({ mode: 'rollingDays', rollingDays: 30 }),
				'Rolling 30 days'
			);
			assert.equal(
				channelHistoryVisibilityLabel({ mode: 'fromJoin', rollingDays: null }),
				'From join only'
			);
			assert.equal(channelScrollbackSourceLabel('archiveIndexer'), 'Verified archive');
			assert.equal(
				channelScrollbackSourceLabel('indexerWithShardFallback'),
				'Verified archive (shard fallback)'
			);
			assert.equal(channelScrollbackSourceLabel('perEraOwnerShards'), 'Verified owner shards');
		});

		it('formats Policy B non-blocking outage banner and hides it once grace expires', () => {
			const now = 1_700_000_000_000;
			assert.equal(formatChannelAuthOutageBanner({ active: false }, now).visible, false);

			const active = formatChannelAuthOutageBanner(
				{
					active: true,
					groupDid: 'did:plc:grp1',
					channelSpaceUri: 'at:space/did:plc:grp1/blue.catbird.chat.channels/default',
					staleGraceExpiresAt: now + 9 * 60_000,
					message: 'Workspace host temporarily unreachable.'
				},
				now
			);
			assert.equal(active.visible, true);
			assert.equal(active.graceRemainingMinutes, 9);
			assert.match(active.headline, /9 min grace remaining/);

			const expired = formatChannelAuthOutageBanner(
				{
					active: true,
					staleGraceExpiresAt: now - 1_000
				},
				now
			);
			assert.equal(expired.visible, false);
		});

		it('classifies legacy PDS SpacesUnsupportedByPds and OD-1C error codes cleanly without matching 400 InvalidRequest', () => {
			const legacy = describeChatError(
				new Error(
					'SpacesUnsupportedByPds: Personal Data Server does not implement com.atproto.space.getDelegationToken'
				)
			);
			assert.equal(legacy.code, 'SpacesUnsupportedByPds');
			assert.equal(legacy.retryable, false);
			assert.match(legacy.message, /account server does not support workspace channels/i);

			const legacyJoin = describeInviteLinkError(new Error('SpacesUnsupportedByPds'));
			assert.equal(legacyJoin.code, 'SpacesUnsupportedByPds');
			assert.match(legacyJoin.message, /account server does not support workspace channels/i);

			const authRequired = describeChatError(
				new Error(
					'POST blue.catbird.chat.sendMessage returned HTTP 401: {"error":"ChannelAuthorizationRequired"}'
				)
			);
			assert.equal(authRequired.code, 'ChannelAuthorizationRequired');
			assert.equal(authRequired.retryable, true);

			const publicRead = describeChatError(
				new Error(
					'POST blue.catbird.chat.sendMessage returned HTTP 400: {"error":"PublicReadSpaceForbidden"}'
				)
			);
			assert.equal(publicRead.code, 'PublicReadSpaceForbidden');
			assert.equal(publicRead.retryable, false);

			// Strict negative: generic HTTP 400 InvalidRequest MUST NOT map to SpacesUnsupportedByPds.
			const badReq = describeChatError(
				new Error(
					'GET com.atproto.space.getDelegationToken returned HTTP 400: {"error":"InvalidRequest"}'
				)
			);
			assert.notEqual(badReq.code, 'SpacesUnsupportedByPds');
		});

		it('identifies linkless OD-1C channels vs legacy static inviteSecret channels', () => {
			assert.equal(
				shouldJoinChannelViaOd1c({
					inviteLinkId: null,
					inviteSecret: null,
					inviteMode: 'delegationAccess'
				}),
				true
			);
			assert.equal(
				shouldJoinChannelViaOd1c({
					inviteLinkId: 'lnk-1',
					inviteSecret: 'sec-1',
					inviteMode: 'open'
				}),
				false
			);
			assert.equal(hasLegacyStaticInviteSecret({ inviteSecret: 'legacy-secret' }), true);
			assert.equal(hasLegacyStaticInviteSecret({ inviteSecret: null }), false);
		});
	});

	describe('Workspaces & Messages stores Wave 3 scrollback + Wave 4 OD-1C actions', () => {
		it('uses 1-request Archive Indexer scrollback with transparent shard fallback for channel loadOlder', async () => {
			const ws = makeWorkspace();
			const convoId = ws.channels[0].conversationId;
			let callIdx = 0;

			const pages: ChannelScrollbackPage[] = [
				{
					conversationId: convoId,
					generation: 1,
					messages: [
						{
							messageId: 'msg-102',
							conversationId: convoId,
							generation: 1,
							eraId: 0,
							epoch: 2,
							seq: 102,
							timestampMs: 1_700_000_102_000,
							senderDid: 'did:plc:bob0000000000000000000001',
							senderDeviceId: 'dev-b',
							writerDid: 'did:plc:bob0000000000000000000001',
							isWitness: false,
							plaintextJson: JSON.stringify({ text: 'Archived from indexer #102' })
						}
					],
					source: 'archiveIndexer',
					nextBeforeSeq: 102,
					nextAfterSeq: null,
					hasMore: true,
					rejectedItemCount: 0,
					fallbackReason: null,
					recoveredEraLinks: 0,
					witnessRecoveredCount: 0
				},
				{
					conversationId: convoId,
					generation: 1,
					messages: [
						{
							messageId: 'msg-101',
							conversationId: convoId,
							generation: 1,
							eraId: 0,
							epoch: 1,
							seq: 101,
							timestampMs: 1_700_000_101_000,
							senderDid: 'did:plc:alice00000000000000000001',
							senderDeviceId: 'dev-a',
							writerDid: 'did:plc:carol00000000000000000001',
							isWitness: true,
							plaintextJson: JSON.stringify({ text: 'Recovered via witness shard #101' })
						}
					],
					source: 'indexerWithShardFallback',
					nextBeforeSeq: null,
					nextAfterSeq: null,
					hasMore: false,
					rejectedItemCount: 1,
					fallbackReason: 'seq gap recovered from per-era owner shards',
					recoveredEraLinks: 1,
					witnessRecoveredCount: 1
				}
			];

			const env = installTestWorker({
				fetchChannelScrollbackPage: () => Promise.resolve(pages[callIdx++] ?? null)
			});

			try {
				workspaces.seedState({
					accountDid: 'did:plc:alice00000000000000000001',
					optedIn: true,
					selectedWorkspaceDid: ws.groupDid,
					workspaces: [ws]
				});
				messages.setAccount('did:plc:alice00000000000000000001');
				messages.setConversationMessages(
					convoId,
					[
						{
							id: 'msg-103',
							conversationId: convoId,
							senderDid: 'did:plc:alice00000000000000000001',
							senderHandle: 'You',
							content: 'Live message #103',
							timestamp: '2026-12-29T00:01:43.000Z',
							status: 'sent',
							isOwn: true,
							messageType: 'text',
							sequenceNumber: 103
						}
					],
					true
				);

				const added1 = await messages.loadOlder(convoId);
				assert.equal(added1, 1);
				assert.equal(get(messages).scrollbackSourceByConversation.get(convoId), 'archiveIndexer');
				assert.equal(get(messages).hasMoreByConversation.get(convoId), true);

				const added2 = await messages.loadOlder(convoId);
				assert.equal(added2, 1);
				assert.equal(
					get(messages).scrollbackSourceByConversation.get(convoId),
					'indexerWithShardFallback'
				);
				assert.equal(get(messages).hasMoreByConversation.get(convoId), false);

				const rows = get(messages).byConversation.get(convoId) ?? [];
				assert.deepEqual(
					rows.map((m) => m.id),
					['msg-101', 'msg-102', 'msg-103']
				);
				assert.equal(rows[0].content, 'Recovered via witness shard #101');
				assert.equal(env.calls.filter((c) => c.method === 'fetchChannelScrollbackPage').length, 2);
			} finally {
				env.cleanup();
			}
		});

		it('folds retained edits and deletions over older verified messages using the original sender', async () => {
			const ws = makeWorkspace();
			const cid = ws.channels[0].conversationId;
			const author = 'did:example:author';
			const witness = 'did:example:witness';
			const id = (seq: number) => '00000000-0000-4000-8000-' + String(seq).padStart(12, '0');
			const recent: Message[] = Array.from({ length: 50 }, (_, i) => ({
				id: id(i + 5),
				conversationId: cid,
				sequenceNumber: i + 5,
				senderDid: author,
				senderHandle: 'author',
				timestamp: new Date(1700000000000 + (i + 5) * 1000).toISOString(),
				status: 'delivered',
				messageType: 'text',
				content: 'live'
			}));
			function edit(index: number, target: number, replacementText: string) {
				recent[index] = {
					...recent[index],
					content: '',
					messageType: 'edit',
					edit: { messageId: id(target), targetSeq: target, replacementText }
				};
			}
			edit(0, 1, 'old edit');
			edit(1, 1, 'current edit');
			edit(2, 2, 'before deletion');
			recent[3] = {
				...recent[3],
				content: '',
				messageType: 'tombstone',
				tombstone: { messageId: id(2), targetSeq: 2 }
			};
			edit(4, 2, 'after deletion');
			edit(5, 3, 'different author');
			recent[5].senderDid = witness;
			edit(6, 4, 'wrong sequence');
			recent[6].edit!.targetSeq = 3;
			const page: ChannelScrollbackPage = {
				conversationId: cid,
				generation: 1,
				messages: [4, 3, 2, 1].map((seq) => ({
					messageId: id(seq),
					conversationId: cid,
					generation: 1,
					eraId: 0,
					epoch: 1,
					seq,
					timestampMs: 1700000000000 + seq * 1000,
					senderDid: author,
					senderDeviceId: 'device',
					writerDid: witness,
					isWitness: true,
					plaintextJson: JSON.stringify({
						version: 1,
						messageType: 'text',
						text: 'original ' + seq
					})
				})),
				source: 'indexerWithShardFallback',
				nextBeforeSeq: 1,
				hasMore: true,
				fallbackReason: 'fixture fallback',
				rejectedItemCount: 1,
				recoveredEraLinks: 1,
				witnessRecoveredCount: 4
			};
			const untouched = structuredClone(page);
			const env = installTestWorker({
				getMessages: async () => recent,
				fetchChannelScrollbackPage: async () => page
			});
			try {
				workspaces.seedState({ workspaces: [ws] });
				messages.setAccount('did:example:reader');
				await messages.load(cid);
				assert.equal(await messages.loadOlder(cid), 4);
				const state = get(messages);
				const rows = state.byConversation.get(cid)!;
				assert.equal(rows.length, 47);
				assert.deepEqual(
					rows.slice(0, 4).map((r) => r.content),
					['current edit', '', 'original 3', 'original 4']
				);
				assert.equal(rows[0].edited, true);
				assert.equal(rows[1].deleted, true);
				assert.equal(rows[0].senderDid, author);
				assert.equal(state.scrollbackSourceByConversation.get(cid), page.source);
				assert.equal(state.scrollbackFallbackByConversation.get(cid), page.fallbackReason);
				assert.equal(state.hasMoreByConversation.get(cid), true);
				assert.equal(env.calls.filter((c) => c.method === 'getMessages').length, 1);
				assert.deepEqual(
					env.calls.filter((c) => c.method === 'fetchChannelScrollbackPage').map((c) => c.args),
					[[cid, 5, null, null, 50]]
				);
				assert.equal(await messages.loadOlder(cid), 0, 'repeated rows add no duplicates');
				assert.deepEqual(get(messages).byConversation.get(cid), rows);
				assert.equal(get(messages).hasMoreByConversation.get(cid), false);
				assert.deepEqual(page, untouched);
			} finally {
				env.cleanup();
			}
		});

		it('joins linkless OD-1C channels via joinChannelWithDelegation, reads historyVisibility, strips inviteSecret, and exposes outage banner state', async () => {
			const ws = makeWorkspace({
				inviteSecret: null,
				inviteLinkId: null,
				inviteMode: 'approvalRequired'
			});
			const ch = ws.channels[0];
			const eraState: ChannelEraStateDto = {
				conversationId: ch.conversationId,
				generation: 1,
				eraId: 2,
				openingEpoch: 8,
				historyVisibility: { rollingDays: { rolling_days: 14 } },
				knownEraCount: 3,
				knownModeAEpochCount: 0,
				eraArchiveUnavailable: false
			};
			const activeOutage: ChannelAuthOutageState = {
				active: true,
				groupDid: ws.groupDid,
				channelSpaceUri: ch.spaceUri,
				staleGraceExpiresAt: Date.now() + 12 * 60_000,
				message: 'Workspace host temporarily unreachable.'
			};

			const env = installTestWorker({
				joinChannelWithDelegation: () =>
					Promise.resolve({
						outcome: 'joinRequested',
						conversationId: ch.conversationId,
						sequencerDid: ch.sequencerDid,
						inviteLinkId: ''
					}),
				getChannelEraState: () => Promise.resolve(eraState),
				getChannelAuthOutageState: () => Promise.resolve(activeOutage),
				setWorkspaceBinding: (_cid: unknown, binding: unknown) =>
					Promise.resolve({
						conversationId: ch.conversationId,
						seq: 42,
						stateVersion: 5,
						binding
					}),
				stripChannelInviteSecret: () =>
					Promise.resolve({ ...ch, inviteSecret: null, inviteMode: 'delegationAccess' }),
				mintChannelDelegationToken: () => Promise.resolve('eyJ.delegation.jwt')
			});

			try {
				workspaces.seedState({
					accountDid: 'did:plc:alice00000000000000000001',
					optedIn: true,
					selectedWorkspaceDid: ws.groupDid,
					workspaces: [ws]
				});

				await workspaces.selectChannel(ws.groupDid, ch, { skipDriftCheck: true });
				const joinCall = env.calls.find((c) => c.method === 'joinChannelWithDelegation');
				assert.ok(joinCall, 'linkless channel MUST route through joinChannelWithDelegation');
				assert.equal((joinCall.args[0] as { approvalRequired: boolean }).approvalRequired, true);

				await workspaces.refreshChannelAuthOutageState(ch.conversationId);
				assert.equal(get(activeChannelContext)?.outageState?.active, true);

				await workspaces.refreshChannelEraState(ch.conversationId);
				assert.deepEqual(get(activeChannelContext)?.historyVisibility, {
					mode: 'rollingDays',
					rollingDays: 14
				});

				const bound = await workspaces.setWorkspaceBinding(ch.conversationId, {
					groupDid: ws.groupDid,
					channelSpaceUri: ch.spaceUri,
					channelRkey: ch.rkey,
					channelMode: 'mls',
					historyPolicy: 'shared',
					postPolicy: 'allMembers'
				});
				assert.equal(bound.seq, 42);

				const stripped = await workspaces.stripChannelInviteSecret(ws.groupDid, {
					...ch,
					inviteSecret: 'static-legacy'
				});
				assert.equal(stripped.inviteSecret, null);

				const token = await workspaces.mintChannelDelegationToken(ch.spaceUri, ws.groupDid);
				assert.equal(token, 'eyJ.delegation.jwt');
			} finally {
				env.cleanup();
			}
		});
	});

	describe(
		'Verified Wave 3 & Wave 4 catbird-mls-web compiled WASM golden vectors & exports parity',
		{ skip: !HAS_BUILT_WASM || !HAS_GOLDEN_VECTORS },
		() => {
			it('verifies labyrinth/vectors/partridge_v2_channel_eras.json in WASM (pass + tamper fail) and exports all Wave 3/4 APIs', async () => {
				const mod = (await import(pathToFileURL(wasmPkgEntry).href)) as Record<string, unknown>;
				const initSync = mod.initSync as (arg: { module: BufferSource }) => unknown;
				initSync({ module: fs.readFileSync(WASM_BINARY_PATH) });

				const verifyGolden = mod.verifyPartridgeV2GoldenVectors as (
					json: string
				) => PartridgeV2GoldenVectorReport;
				const vectorsJson = fs.readFileSync(GOLDEN_VECTORS_PATH, 'utf8');
				const report = verifyGolden(vectorsJson);
				assert.ok(report.schemaVersion >= 1);
				assert.ok(report.checksPassed >= 10);
				assert.equal(report.modeAMekIdHex, '222c0b702618261be07281a4');
				assert.equal(report.modeBMekIdHex, '88d4294f829dbff63288b9ea');
				assert.equal(report.selectedWitnesses.length, 2);

				// Negative non-vacuity tamper check
				const tampered = JSON.parse(vectorsJson) as { era0: { eraRootHex: string } };
				tampered.era0.eraRootHex =
					(tampered.era0.eraRootHex.startsWith('0') ? 'f' : '0') +
					tampered.era0.eraRootHex.slice(1);
				assert.throws(() => verifyGolden(JSON.stringify(tampered)));

				const shouldClear = mod.shouldClearShardRecordsOnVoluntaryLeave as (
					kind: string
				) => boolean;
				assert.equal(shouldClear('channel'), false);
				assert.equal(shouldClear('direct'), true);
				assert.equal(shouldClear('group'), true);

				const audience = mod.delegationTokenAudience as (did: string) => string;
				assert.equal(
					audience('did:plc:grp123456789012345678901'),
					'did:plc:grp123456789012345678901#atproto_pds'
				);

				const isLegacyPds = mod.isLegacyPdsSpacesUnsupported as (
					status: number,
					body: Uint8Array
				) => boolean;
				assert.equal(isLegacyPds(404, new TextEncoder().encode('')), true);
				assert.equal(
					isLegacyPds(501, new TextEncoder().encode('{"error":"MethodNotFound"}')),
					true
				);
				assert.equal(
					isLegacyPds(501, new TextEncoder().encode('{"error":"XRPCNotSupported"}')),
					true
				);
				assert.equal(
					isLegacyPds(400, new TextEncoder().encode('{"error":"InvalidRequest"}')),
					false
				);

				const WasmMlsClient = mod.WasmMlsClient as { prototype: Record<string, unknown> };
				const requiredMethods = [
					'getChannelEraState',
					'setChannelHistoryVisibility',
					'getChannelHistoryVisibility',
					'setChannelArchiveIndexerConfig',
					'getChannelArchiveIndexerConfig',
					'requestChannelEraRoll',
					'getChannelArchiveToken',
					'flushChannelArchiveV2',
					'flushChannelKeyringToMailbox',
					'restoreChannelKeyringFromMailbox',
					'fetchChannelScrollbackPage',
					'setOd1cEnforcementEnabled',
					'isOd1cEnforcementEnabled',
					'setChannelOd1cEnabled',
					'isChannelOd1cEnabled',
					'setWorkspaceBinding',
					'joinChannelWithDelegation',
					'mintChannelDelegationToken',
					'stripChannelInviteSecret',
					'getChannelDelegationLease',
					'getSpaceAuthOutageState',
					'getChannelAuthOutageState',
					'listActiveChannelAuthOutages'
				];
				for (const name of requiredMethods) {
					assert.equal(
						typeof WasmMlsClient.prototype[name],
						'function',
						`WasmMlsClient.prototype.${name} must be exported by Wave 3/4 catbird-mls-web`
					);
				}
			});
		}
	);

	describe('Wave 3 & Wave 4 thin UI wiring (historyVisibility label, scrollback badge, non-blocking outage banner)', () => {
		it('wires ChannelSidebar, ConversationInspector, ChatHeader, and MessageList', () => {
			const sidebar = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ChannelSidebar.svelte'),
				'utf8'
			);
			assert.match(sidebar, /data-testid="ws-ch-history-select"/);
			assert.match(sidebar, /value="rollingDays"/);
			assert.match(sidebar, /data-testid="ws-ch-rolling-days-input"/);

			const inspector = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ConversationInspector.svelte'),
				'utf8'
			);
			assert.match(inspector, /data-testid="inspector-channel-history-label"/);
			// History is fixed when the channel is created, so the inspector only shows it.
			assert.doesNotMatch(inspector, /setChannelHistoryVisibility/);
			assert.match(inspector, /data-testid="inspector-era-roll-btn"/);
			assert.match(inspector, /data-testid="inspector-set-workspace-binding-btn"/);
			assert.match(inspector, /data-testid="inspector-strip-invite-secret-btn"/);

			const header = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/ChatHeader.svelte'),
				'utf8'
			);
			assert.match(header, /data-testid="channel-auth-outage-banner"/);
			assert.match(header, /role="status"/);

			const messageList = fs.readFileSync(
				path.join(SRC_ROOT, 'lib/components/MessageList.svelte'),
				'utf8'
			);
			assert.match(messageList, /data-testid="channel-scrollback-source-pill"/);
		});
	});
});
