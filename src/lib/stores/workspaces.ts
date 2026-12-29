import { derived, get, writable } from 'svelte/store';
import { isSameAccountDid, stripDidFragment } from '#lib/did.ts';
import { describeChatError } from '#lib/chat-errors.ts';
import { announce } from '#lib/utils/announcer.ts';
import * as api from '#lib/wasm.ts';
import type { AuthState, Conversation } from '#lib/tauri.ts';
import {
	buildChannelsSpaceUri,
	buildWorkspaceSpaceUri,
	canPostInChannel,
	channelHistoryVisibilityLabel,
	channelNotificationModeLabel,
	clampChannelRollingDays,
	DEFAULT_GROUP_HOST_DID,
	DEFAULT_GROUP_HOST_ORIGIN,
	DEFAULT_WORKSPACE_SEQUENCER_DID,
	defaultChannelNotificationMode,
	deriveHostDidFromOrigin,
	flattenOrderedChannels,
	hasActionableDrift,
	isByoHost,
	normalizeChannelHistoryVisibility,
	normalizeHandleForHost,
	normalizeWorkspaceBindingStatus,
	resolveSessionMlsRoutingLocal,
	shouldJoinChannelViaOd1c,
	toWasmChannelHistoryVisibility,
	type CategoryRecordDto,
	type ChannelAuthOutageState,
	type ChannelEraStateDto,
	type ChannelHistoryPolicy,
	type ChannelHistoryVisibilityMode,
	type ChannelNotificationMode,
	type ChannelPostPolicy,
	type ChannelReconciliationOutcome,
	type ChannelRecordDto,
	type ChannelVerificationProgress,
	type JoinedGroupWithoutChannels,
	type NormalizedBindingStatus,
	type NormalizedChannelHistoryVisibility,
	type SetWorkspaceBindingResult,
	type WorkspaceBinding,
	type WorkspaceDriftReport,
	type WorkspaceJoinPolicy,
	type WorkspaceSummary
} from '#lib/workspaces.ts';
import { conversations, selectedConversationId } from './conversations.ts';

export interface ActiveGroupSession {
	groupDid: string;
	groupHandle: string;
	groupDisplayName?: string;
	memberDid: string;
	memberHandle?: string;
	memberAuthenticated: boolean;
}

export interface WorkspaceHostStatus {
	status: 'ok' | 'unreachable';
	reason?: string;
}

export interface WorkspacesStoreState {
	accountDid: string | null;
	activeGroupSession: ActiveGroupSession | null;
	optedIn: boolean;
	selectedWorkspaceDid: string | null;
	workspaces: WorkspaceSummary[];
	groupsWithoutChannels: JoinedGroupWithoutChannels[];
	loading: boolean;
	refreshing: boolean;
	error: string | null;
	hostStatusByGroup: Record<string, WorkspaceHostStatus>;
	channelBindingStatusByConvo: Record<string, NormalizedBindingStatus>;
	driftByConvo: Record<string, WorkspaceDriftReport | null>;
	driftCheckingByConvo: Record<string, boolean>;
	reconcilingByConvo: Record<string, boolean>;
	notificationModeByConvo: Record<string, ChannelNotificationMode>;
	notificationModeSavingByConvo: Record<string, boolean>;
	verificationProgressByConvo: Record<string, ChannelVerificationProgress>;
	verificationAdvancingByConvo: Record<string, boolean>;
	eraStateByConvo: Record<string, ChannelEraStateDto>;
	historyVisibilityByConvo: Record<string, NormalizedChannelHistoryVisibility>;
	historyVisibilitySavingByConvo: Record<string, boolean>;
	outageStateByConvo: Record<string, ChannelAuthOutageState>;
	joiningChannelConvoIds: string[];
	collapsedCategoriesByGroup: Record<string, string[]>;
	localBlockedDids: string[];
	revealedBlockedMessageIds: string[];
}

const OPT_IN_STORAGE_PREFIX = 'catmos.workspacesOptIn:';
const COLLAPSED_STORAGE_PREFIX = 'catmos.workspaceCollapsedCategories:';

function readOptInFlag(accountDid: string): boolean {
	if (typeof localStorage === 'undefined' || !accountDid) return false;
	try {
		return localStorage.getItem(`${OPT_IN_STORAGE_PREFIX}${accountDid}`) === '1';
	} catch {
		return false;
	}
}

function writeOptInFlag(accountDid: string, value: boolean): void {
	if (typeof localStorage === 'undefined' || !accountDid) return;
	try {
		if (value) {
			localStorage.setItem(`${OPT_IN_STORAGE_PREFIX}${accountDid}`, '1');
		} else {
			localStorage.removeItem(`${OPT_IN_STORAGE_PREFIX}${accountDid}`);
		}
	} catch {
		// Ignore restricted storage environments
	}
}

function readCollapsedCategories(accountDid: string): Record<string, string[]> {
	if (typeof localStorage === 'undefined' || !accountDid) return {};
	try {
		const raw = localStorage.getItem(`${COLLAPSED_STORAGE_PREFIX}${accountDid}`);
		if (!raw) return {};
		const parsed = JSON.parse(raw) as Record<string, unknown>;
		const out: Record<string, string[]> = {};
		for (const [groupDid, val] of Object.entries(parsed)) {
			if (Array.isArray(val)) {
				out[groupDid] = val.filter((v): v is string => typeof v === 'string');
			}
		}
		return out;
	} catch {
		return {};
	}
}

function writeCollapsedCategories(accountDid: string, map: Record<string, string[]>): void {
	if (typeof localStorage === 'undefined' || !accountDid) return;
	try {
		localStorage.setItem(`${COLLAPSED_STORAGE_PREFIX}${accountDid}`, JSON.stringify(map));
	} catch {
		// Ignore restricted storage environments
	}
}

function createInitialState(): WorkspacesStoreState {
	return {
		accountDid: null,
		activeGroupSession: null,
		optedIn: false,
		selectedWorkspaceDid: null,
		workspaces: [],
		groupsWithoutChannels: [],
		loading: false,
		refreshing: false,
		error: null,
		hostStatusByGroup: {},
		channelBindingStatusByConvo: {},
		driftByConvo: {},
		driftCheckingByConvo: {},
		reconcilingByConvo: {},
		notificationModeByConvo: {},
		notificationModeSavingByConvo: {},
		verificationProgressByConvo: {},
		verificationAdvancingByConvo: {},
		eraStateByConvo: {},
		historyVisibilityByConvo: {},
		historyVisibilitySavingByConvo: {},
		outageStateByConvo: {},
		joiningChannelConvoIds: [],
		collapsedCategoriesByGroup: {},
		localBlockedDids: [],
		revealedBlockedMessageIds: []
	};
}

function buildBindingMap(list: WorkspaceSummary[]): Record<string, NormalizedBindingStatus> {
	const map: Record<string, NormalizedBindingStatus> = {};
	for (const ws of list) {
		for (const ch of ws.channels) {
			map[ch.conversationId] = normalizeWorkspaceBindingStatus(ch.bindingStatus);
		}
	}
	return map;
}

function isInviteLinkInput(raw: string): boolean {
	const trimmed = raw.trim();
	return (
		trimmed.startsWith('https://catbird.blue/join#') ||
		trimmed.startsWith('https://catmos.catbird.blue/join#') ||
		trimmed.startsWith('blue.catbird://join#')
	);
}

function createWorkspacesStore() {
	const store = writable<WorkspacesStoreState>(createInitialState());
	const { subscribe, set, update } = store;

	let refreshSeq = 0;

	function assertPersonalMlsReady(): { actorDid: string; groupSession: ActiveGroupSession | null } {
		const state = get(store);
		if (state.activeGroupSession && !state.activeGroupSession.memberAuthenticated) {
			const memberLabel = state.activeGroupSession.memberHandle
				? `@${state.activeGroupSession.memberHandle.replace(/^@/, '')}`
				: state.activeGroupSession.memberDid;
			throw new Error(
				`Sign in as ${memberLabel} on this device to use encrypted workspace channels.`
			);
		}
		if (!state.accountDid) {
			throw new Error('Sign in with your personal Bluesky account first.');
		}
		return { actorDid: state.accountDid, groupSession: state.activeGroupSession };
	}

	function upsertWorkspaceInState(summary: WorkspaceSummary, selectAfter = false): void {
		update((s) => {
			const idx = s.workspaces.findIndex((w) => w.groupDid === summary.groupDid);
			const nextWorkspaces =
				idx >= 0
					? s.workspaces.map((w, i) => (i === idx ? summary : w))
					: [...s.workspaces, summary];
			const nextWithout = s.groupsWithoutChannels.filter((g) => g.groupDid !== summary.groupDid);
			const nextBindingMap = {
				...s.channelBindingStatusByConvo,
				...buildBindingMap([summary])
			};
			const collapsed = { ...s.collapsedCategoriesByGroup };
			if (!collapsed[summary.groupDid]) {
				const defaults = summary.categories
					.filter((c) => c.collapsedByDefault)
					.map((c) => c.rkey);
				if (defaults.length > 0) {
					collapsed[summary.groupDid] = defaults;
				}
			}
			return {
				...s,
				optedIn: true,
				workspaces: nextWorkspaces,
				groupsWithoutChannels: nextWithout,
				channelBindingStatusByConvo: nextBindingMap,
				collapsedCategoriesByGroup: collapsed,
				selectedWorkspaceDid: selectAfter ? summary.groupDid : s.selectedWorkspaceDid,
				hostStatusByGroup: {
					...s.hostStatusByGroup,
					[summary.groupDid]: { status: 'ok' }
				},
				error: null
			};
		});
	}

	function ensureChannelConversationInStore(
		workspace: WorkspaceSummary,
		channel: ChannelRecordDto,
		awaitingLeaf = false
	): void {
		const convState = get(conversations);
		if (convState.items.some((c) => c.id === channel.conversationId)) {
			return;
		}
		const placeholder: Conversation = {
			id: channel.conversationId,
			displayName: `#${channel.name}`,
			description: channel.topic ?? undefined,
			members: [],
			lastMessage: awaitingLeaf ? 'Waiting for encryption setup…' : undefined,
			lastMessageAt: channel.createdAt,
			unreadCount: 0,
			isGroup: true,
			awaitingLeaf,
			conversationKind: 'channel'
		};
		conversations.setItems([placeholder, ...convState.items], convState.selectedId);
		void workspace;
	}

	return {
		subscribe,

		/**
		 * Synchronize workspace store scope with the signed-in session (`ctl #2`, `Spec §9.2`).
		 *
		 * **Zero-network invariant (`ctl #2`):** On fresh Bluesky sign-in where the user has not
		 * opted into Workspaces, this performs ZERO `group-host`, Spaces, or `mls-ds` network calls.
		 */
		setAccount(user: AuthState | null): void {
			refreshSeq += 1;
			if (!user?.did) {
				set(createInitialState());
				return;
			}

			const routing = resolveSessionMlsRoutingLocal({
				sessionDid: user.did,
				approvingMemberDid: user.approvingMemberDid ?? null
			});

			const personalDid = routing.actorDid;
			const activeGroupSession: ActiveGroupSession | null =
				routing.kind === 'group_via_member' && routing.groupDid && routing.memberDid
					? {
							groupDid: routing.groupDid,
							groupHandle: user.handle || routing.groupDid,
							groupDisplayName: user.displayName,
							memberDid: routing.memberDid,
							memberHandle: user.approvingMemberHandle ?? undefined,
							memberAuthenticated: user.approvingMemberAuthenticated !== false
						}
					: null;

			const persistedOptIn = readOptInFlag(personalDid);
			const collapsed = readCollapsedCategories(personalDid);

			set({
				...createInitialState(),
				accountDid: personalDid,
				activeGroupSession,
				optedIn: persistedOptIn,
				selectedWorkspaceDid: activeGroupSession ? activeGroupSession.groupDid : null,
				collapsedCategoriesByGroup: collapsed
			});
		},

		/** Explicit opt-in trigger (e.g. clicking `+` or Discover Workspaces). */
		async optInAndDiscover(): Promise<void> {
			const { actorDid } = assertPersonalMlsReady();
			writeOptInFlag(actorDid, true);
			update((s) => ({ ...s, optedIn: true }));
			await this.refresh({ force: true });
		},

		/**
		 * Refresh chat-enabled workspaces and joined Atmosphere Groups without channels.
		 * Guarded by `optedIn` (`ctl #2`) unless `force: true` is passed from an explicit user action.
		 */
		async refresh(options: { force?: boolean } = {}): Promise<void> {
			const state = get(store);
			if (!state.accountDid) return;
			if (state.activeGroupSession && !state.activeGroupSession.memberAuthenticated) {
				return;
			}
			if (!state.optedIn && !options.force) {
				return;
			}

			const seq = ++refreshSeq;
			const isInitial = state.workspaces.length === 0 && state.groupsWithoutChannels.length === 0;
			update((s) => ({
				...s,
				loading: isInitial,
				refreshing: !isInitial,
				error: null
			}));

			try {
				const result = await api.discoverJoinedGroupsPartitioned();
				if (seq !== refreshSeq) return;
				const nextWorkspaces = Array.isArray(result?.workspaces) ? result.workspaces : [];
				const nextWithout = Array.isArray(result?.withoutChannels) ? result.withoutChannels : [];
				if (nextWorkspaces.length > 0 && state.accountDid) {
					writeOptInFlag(state.accountDid, true);
				}

				update((s) => {
					const collapsed = { ...s.collapsedCategoriesByGroup };
					for (const ws of nextWorkspaces) {
						if (!collapsed[ws.groupDid]) {
							const defaults = ws.categories
								.filter((c) => c.collapsedByDefault)
								.map((c) => c.rkey);
							if (defaults.length > 0) collapsed[ws.groupDid] = defaults;
						}
					}
					const hostStatus = { ...s.hostStatusByGroup };
					for (const ws of nextWorkspaces) {
						hostStatus[ws.groupDid] = { status: 'ok' };
					}
					return {
						...s,
						optedIn: s.optedIn || nextWorkspaces.length > 0,
						workspaces: nextWorkspaces,
						groupsWithoutChannels: nextWithout,
						channelBindingStatusByConvo: {
							...s.channelBindingStatusByConvo,
							...buildBindingMap(nextWorkspaces)
						},
						hostStatusByGroup: hostStatus,
						collapsedCategoriesByGroup: collapsed,
						loading: false,
						refreshing: false,
						error: null
					};
				});
			} catch (err) {
				if (seq !== refreshSeq) return;
				const msg = describeChatError(err, 'Could not refresh workspaces right now.').message;
				update((s) => {
					const nextHostStatus = { ...s.hostStatusByGroup };
					for (const ws of s.workspaces) {
						nextHostStatus[ws.groupDid] = { status: 'unreachable', reason: msg };
					}
					return {
						...s,
						loading: false,
						refreshing: false,
						error: msg,
						hostStatusByGroup: nextHostStatus
					};
				});
			}
		},

		selectDms(): void {
			const prev = get(store).selectedWorkspaceDid;
			if (prev === null) return;
			update((s) => ({ ...s, selectedWorkspaceDid: null }));
			announce('Switched to Direct Messages and Private Groups');
		},

		selectWorkspace(groupDid: string): WorkspaceSummary | null {
			const state = get(store);
			const ws = state.workspaces.find((w) => w.groupDid === groupDid) ?? null;
			update((s) => ({ ...s, selectedWorkspaceDid: groupDid }));
			if (ws) {
				announce(`Switched to workspace ${ws.displayName}`);
			} else if (state.activeGroupSession?.groupDid === groupDid) {
				announce(
					`Switched to ${state.activeGroupSession.groupDisplayName ?? state.activeGroupSession.groupHandle}`
				);
			}
			return ws;
		},

		toggleCategory(groupDid: string, categoryRkey: string): void {
			const state = get(store);
			const prev = new Set(state.collapsedCategoriesByGroup[groupDid] ?? []);
			if (prev.has(categoryRkey)) {
				prev.delete(categoryRkey);
			} else {
				prev.add(categoryRkey);
			}
			const nextMap = {
				...state.collapsedCategoriesByGroup,
				[groupDid]: Array.from(prev)
			};
			if (state.accountDid) {
				writeCollapsedCategories(state.accountDid, nextMap);
			}
			update((s) => ({ ...s, collapsedCategoriesByGroup: nextMap }));
		},

		/**
		 * Select a workspace `#channel`, joining via `joinChannel` if the user has not yet joined
		 * locally and the channel record includes invite credentials, and inspecting drift if the
		 * viewer is an admin or moderator.
		 */
		async selectChannel(
			groupDid: string,
			channel: ChannelRecordDto,
			options: { skipDriftCheck?: boolean } = {}
		): Promise<void> {
			const state = get(store);
			const workspace = state.workspaces.find((w) => w.groupDid === groupDid) ?? null;
			update((s) => ({ ...s, selectedWorkspaceDid: groupDid }));

			const existingConvo = get(conversations).items.find((c) => c.id === channel.conversationId);
			if (!existingConvo && workspace) {
				const useOd1cJoin = shouldJoinChannelViaOd1c(channel);
				if (useOd1cJoin || (channel.inviteLinkId && channel.inviteSecret)) {
					assertPersonalMlsReady();
					update((s) => ({
						...s,
						joiningChannelConvoIds: Array.from(
							new Set([...s.joiningChannelConvoIds, channel.conversationId])
						)
					}));
					try {
						const redeem = useOd1cJoin
							? await api.joinChannelWithDelegation({
									groupDid: workspace.groupDid,
									hostOrigin: workspace.hostOrigin,
									hostDid: workspace.hostDid,
									channelSpaceUri: channel.spaceUri,
									channelRkey: channel.rkey,
									conversationId: channel.conversationId,
									sequencerDid: channel.sequencerDid,
									approvalRequired: channel.inviteMode === 'approvalRequired'
								})
							: await api.joinChannel({
									groupDid: workspace.groupDid,
									hostOrigin: workspace.hostOrigin,
									hostDid: workspace.hostDid,
									channelSpaceUri: channel.spaceUri,
									channelRkey: channel.rkey,
									conversationId: channel.conversationId,
									sequencerDid: channel.sequencerDid,
									inviteLinkId: channel.inviteLinkId ?? '',
									inviteSecret: channel.inviteSecret ?? ''
								});
						ensureChannelConversationInStore(
							workspace,
							channel,
							redeem?.outcome === 'joinedAwaitingLeaf' || redeem?.outcome === 'joinRequested'
						);
					} finally {
						update((s) => ({
							...s,
							joiningChannelConvoIds: s.joiningChannelConvoIds.filter(
								(id) => id !== channel.conversationId
							)
						}));
					}
				} else {
					ensureChannelConversationInStore(workspace, channel, false);
				}
			} else if (workspace) {
				ensureChannelConversationInStore(workspace, channel, false);
			}

			conversations.select(channel.conversationId);
			announce(
				workspace
					? `Switched to channel #${channel.name} in ${workspace.displayName}`
					: `Switched to channel #${channel.name}`
			);

			if (
				!options.skipDriftCheck &&
				workspace &&
				(workspace.viewerMlsRole === 'admin' || workspace.viewerMlsRole === 'moderator')
			) {
				const binding =
					get(store).channelBindingStatusByConvo[channel.conversationId] ??
					normalizeWorkspaceBindingStatus(channel.bindingStatus);
				if (binding.kind === 'verified') {
					void this.inspectChannelDrift(workspace.groupDid, channel);
				}
			}

			if (workspace && (!state.activeGroupSession || state.activeGroupSession.memberAuthenticated)) {
				void this.loadChannelNotificationMode(channel.conversationId, workspace.memberCount);
				void this.refreshChannelVerificationProgress(channel.conversationId);
				void this.refreshChannelEraState(channel.conversationId);
				void this.refreshChannelAuthOutageState(channel.conversationId);
			}
		},

		/**
		 * Walk `#channels` inside the currently selected workspace (`Alt+Up` / `Alt+Down`).
		 * Returns the newly selected channel, or `null` when in DMs mode so callers fall back
		 * to cycling DM conversations.
		 */
		walkChannel(direction: -1 | 1): ChannelRecordDto | null {
			const state = get(store);
			if (!state.selectedWorkspaceDid) return null;
			const ws = state.workspaces.find((w) => w.groupDid === state.selectedWorkspaceDid);
			if (!ws) return null;
			const collapsed = new Set(state.collapsedCategoriesByGroup[ws.groupDid] ?? []);
			const ordered = flattenOrderedChannels(ws, collapsed);
			if (ordered.length === 0) return null;

			const currentId = get(selectedConversationId);
			const currentIdx = ordered.findIndex((c) => c.conversationId === currentId);
			const nextIdx =
				currentIdx < 0
					? direction > 0
						? 0
						: ordered.length - 1
					: (currentIdx + direction + ordered.length) % ordered.length;
			const target = ordered[nextIdx];
			if (!target) return null;
			void this.selectChannel(ws.groupDid, target);
			return target;
		},

		/**
		 * Create a new Atmosphere Group workspace (`Spec §4.2`, Option 5A).
		 *
		 * When targeting Catbird's hosted `groups.catbird.blue` without a pre-supplied admission
		 * token, automatically mints a short-lived `FOUNDER_ISSUERS` JWT via
		 * `POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission` (`api.catbird.blue`,
		 * `aud=did:web:api.catbird.blue#atproto_gateway`).
		 */
		async createWorkspace(params: {
			displayName: string;
			handleOrSlug: string;
			description?: string;
			hostOrigin?: string;
			hostDid?: string;
			joinPolicy?: WorkspaceJoinPolicy;
			defaultHistoryVisibility?: ChannelHistoryPolicy;
			admissionToken?: string | null;
			admissionEndpoint?: string | null;
			admissionDid?: string | null;
			fetchFn?: typeof fetch;
		}): Promise<WorkspaceSummary> {
			const { actorDid } = assertPersonalMlsReady();
			const hostOrigin = (params.hostOrigin?.trim() || DEFAULT_GROUP_HOST_ORIGIN).replace(
				/\/+$/,
				''
			);
			const hostDid =
				params.hostDid?.trim() ||
				(isByoHost(hostOrigin) ? deriveHostDidFromOrigin(hostOrigin) : DEFAULT_GROUP_HOST_DID);
			const displayName = params.displayName.trim();
			if (!displayName) {
				throw new Error('Enter a workspace name.');
			}
			const handle = normalizeHandleForHost(params.handleOrSlug, hostOrigin);
			if (!handle) {
				throw new Error('Enter a workspace handle.');
			}

			let admissionToken = params.admissionToken?.trim() || null;
			if (!admissionToken && !isByoHost(hostOrigin)) {
				const admission = await api.requestWorkspaceAdmission({
					actorDid,
					groupHostDid: hostDid,
					endpoint: params.admissionEndpoint ?? null,
					admissionDid: params.admissionDid ?? null,
					fetchFn: params.fetchFn
				});
				admissionToken = admission.token;
			}

			const summary = await api.createWorkspace({
				hostOrigin,
				hostDid,
				handle,
				displayName,
				description: params.description?.trim() || null,
				joinPolicy: params.joinPolicy ?? 'open',
				metaPublicRead: false,
				stewards: [],
				admissionToken,
				defaultSequencerDid: DEFAULT_WORKSPACE_SEQUENCER_DID,
				archiveIndexerDid: null,
				defaultHistoryVisibility: params.defaultHistoryVisibility ?? 'shared'
			});

			writeOptInFlag(actorDid, true);
			upsertWorkspaceInState(summary, true);
			const general = summary.channels[0];
			if (general) {
				ensureChannelConversationInStore(summary, general, false);
				conversations.select(general.conversationId);
			}
			announce(`Created workspace ${summary.displayName}`);
			return summary;
		},

		/**
		 * Enable MLS `#channels` on a joined external Atmosphere Group (Tidder, ATProtoDrive, BYO).
		 */
		async enableChannelsForGroup(
			group: JoinedGroupWithoutChannels,
			options: { defaultHistoryVisibility?: ChannelHistoryPolicy } = {}
		): Promise<WorkspaceSummary> {
			const { actorDid } = assertPersonalMlsReady();
			if (!group.viewerIsAdmin) {
				throw new Error('Ask a group admin to enable channels for this group.');
			}
			const summary = await api.enableChannelsForGroup({
				groupDid: group.groupDid,
				hostOrigin: group.hostOrigin,
				hostDid: group.hostDid,
				defaultSequencerDid: DEFAULT_WORKSPACE_SEQUENCER_DID,
				archiveIndexerDid: null,
				defaultHistoryVisibility: options.defaultHistoryVisibility ?? 'shared'
			});
			writeOptInFlag(actorDid, true);
			upsertWorkspaceInState(summary, true);
			const general = summary.channels[0];
			if (general) {
				ensureChannelConversationInStore(summary, general, false);
				conversations.select(general.conversationId);
			}
			announce(`Enabled channels for ${summary.displayName}`);
			return summary;
		},

		/**
		 * Join an existing workspace by handle, DID, or invite link (`Spec §4.2`).
		 *
		 * For handle/DID inputs:
		 * 1. Resolves handle -> DID (`com.atproto.identity.resolveHandle`) and DID -> host origin (`plc.directory`).
		 * 2. Joins the Atmosphere Group via `POST ${hostOrigin}/xrpc/org.atgrp.requestJoin`
		 *    (`aud = ${hostDid}#atgrp`, `lxm = org.atgrp.requestJoin`, `{ group: groupDid }`).
		 * 3. Caches the host hint and refreshes real `blue.catbird.chat.workspace/self` categories & channels
		 *    via `refresh({ force: true })` (falling back to `fetchWorkspaceSnapshot` with empty categories only
		 *    if host discovery has not indexed the join yet).
		 */
		async joinWorkspace(params: {
			identifierOrInvite: string;
			customHostOrigin?: string;
			inviteUri?: string;
			message?: string;
			fetchFn?: typeof fetch;
		}): Promise<
			| { kind: 'invite'; conversationId: string }
			| { kind: 'pending'; groupDid: string; handle: string; hostOrigin: string }
			| { kind: 'withoutChannels'; group: JoinedGroupWithoutChannels }
			| { kind: 'workspace'; workspace: WorkspaceSummary }
		> {
			const { actorDid } = assertPersonalMlsReady();
			const raw = params.identifierOrInvite.trim();
			if (!raw) {
				throw new Error('Enter a workspace handle, DID, or invite link.');
			}

			writeOptInFlag(actorDid, true);
			update((s) => ({ ...s, optedIn: true }));

			if (isInviteLinkInput(raw)) {
				const res = await api.redeemInviteLink(raw);
				if (res.outcome === 'joinedAwaitingLeaf' || res.outcome === 'joinRequested') {
					conversations.upsertAwaitingConversation(res.conversationId, 'Workspace channel');
				}
				await this.refresh({ force: true });
				announce('Joined workspace channel via invite link');
				return { kind: 'invite', conversationId: res.conversationId };
			}

			const fetchImpl = params.fetchFn ?? globalThis.fetch;
			const cleaned = raw.replace(/^@+/, '');
			let groupDid = cleaned.startsWith('did:') ? stripDidFragment(cleaned) : '';
			let handle = cleaned.startsWith('did:') ? cleaned : cleaned.toLowerCase();

			if (!groupDid) {
				const resolveUrl = `https://public.api.bsky.app/xrpc/com.atproto.identity.resolveHandle?handle=${encodeURIComponent(handle)}`;
				const resp = await fetchImpl(resolveUrl, { headers: { Accept: 'application/json' } });
				if (!resp.ok) {
					throw new Error(`Could not resolve workspace handle @${handle}.`);
				}
				const data = (await resp.json()) as { did?: string };
				if (!data.did || !data.did.startsWith('did:')) {
					throw new Error(`Could not resolve workspace handle @${handle}.`);
				}
				groupDid = data.did;
			}

			let hostOrigin = params.customHostOrigin?.trim().replace(/\/+$/, '') || '';
			if (!hostOrigin) {
				if (groupDid.startsWith('did:plc:')) {
					try {
						const docResp = await fetchImpl(
							`https://plc.directory/${encodeURIComponent(groupDid)}`,
							{ headers: { Accept: 'application/json' } }
						);
						if (docResp.ok) {
							const doc = (await docResp.json()) as {
								alsoKnownAs?: string[];
								service?: Array<{ id?: string; serviceEndpoint?: string }>;
							};
							const pds = doc.service?.find(
								(svc) => svc.id === '#atproto_pds' || svc.id?.endsWith('#atproto_pds')
							);
							if (pds?.serviceEndpoint) {
								hostOrigin = pds.serviceEndpoint.replace(/\/+$/, '');
							}
							const aka = doc.alsoKnownAs?.find((entry) => entry.startsWith('at://'));
							if (aka && handle === groupDid) {
								handle = aka.slice(5);
							}
						}
					} catch {
						// Fall back to default host below if PLC lookup fails
					}
				}
				if (!hostOrigin) {
					hostOrigin = DEFAULT_GROUP_HOST_ORIGIN;
				}
			}

			const hostDid = deriveHostDidFromOrigin(hostOrigin);

			// Join the Atmosphere Group on group-host BEFORE reading member-gated Spaces.
			const joinOutcome = await api.requestAtgrpJoin({
				actorDid,
				groupDid,
				hostOrigin,
				hostDid,
				inviteUri: params.inviteUri ?? null,
				message: params.message ?? null,
				fetchFn: fetchImpl
			});
			await api.cacheWorkspaceHostHint(groupDid, hostOrigin, hostDid);

			if (joinOutcome.status === 'pending') {
				announce(`Join request sent to @${handle}; awaiting admin approval`);
				return { kind: 'pending', groupDid, handle, hostOrigin };
			}

			// Discover real `blue.catbird.chat.workspace/self` config, categories, and channels.
			await this.refresh({ force: true });
			const refreshed = get(store);
			const discovered = refreshed.workspaces.find((w) => w.groupDid === groupDid);
			if (discovered) {
				this.selectWorkspace(discovered.groupDid);
				const defaultChannel =
					discovered.channels.find((c) => c.conversationId === discovered.config.defaultChannelId) ??
					discovered.channels[0];
				if (defaultChannel) {
					await this.selectChannel(discovered.groupDid, defaultChannel);
				}
				announce(`Joined workspace ${discovered.displayName}`);
				return { kind: 'workspace', workspace: discovered };
			}

			const withoutChannelsMatch = refreshed.groupsWithoutChannels.find(
				(g) => g.groupDid === groupDid
			);
			if (withoutChannelsMatch) {
				announce(`Joined ${withoutChannelsMatch.displayName}; channels are not enabled yet`);
				return { kind: 'withoutChannels', group: withoutChannelsMatch };
			}

			// Fallback only if discovery didn't surface the newly-joined workspace yet: load snapshot
			// without fabricating synthetic categories.
			const snapshot = await api.fetchWorkspaceSnapshot(hostOrigin, hostDid, groupDid, []);
			const channels = snapshot.channelSpaces.flatMap((sp) => sp.channels);
			const viewerEntry = snapshot.members.find((m) => isSameAccountDid(m.did, actorDid));
			const summary: WorkspaceSummary = {
				groupDid,
				handle,
				displayName: handle.split('.')[0] || handle,
				description: null,
				hostOrigin,
				hostDid,
				memberCount: Math.max(1, snapshot.members.length),
				viewerRoles: viewerEntry?.roles ?? ['member'],
				viewerMlsRole: viewerEntry?.mappedMlsRole ?? 'member',
				config: {
					defaultSequencerDid: channels[0]?.sequencerDid ?? DEFAULT_WORKSPACE_SEQUENCER_DID,
					archiveIndexerDid: null,
					defaultChannelSpace: buildChannelsSpaceUri(groupDid),
					defaultChannelId: channels[0]?.conversationId ?? null,
					defaultHistoryVisibility: channels[0]?.historyPolicy ?? 'shared',
					createdAt: channels[0]?.createdAt ?? new Date().toISOString()
				},
				categories: [],
				channels
			};

			upsertWorkspaceInState(summary, true);
			if (channels[0]) {
				await this.selectChannel(summary.groupDid, channels[0]);
			}
			announce(`Joined workspace ${summary.displayName}`);
			return { kind: 'workspace', workspace: summary };
		},

		async createCategory(
			groupDid: string,
			name: string,
			order?: number,
			collapsedByDefault = false
		): Promise<CategoryRecordDto> {
			assertPersonalMlsReady();
			const ws = get(store).workspaces.find((w) => w.groupDid === groupDid);
			if (!ws) throw new Error('Workspace not found.');
			const trimmed = name.trim();
			if (!trimmed) throw new Error('Enter a category name.');
			const nextOrder =
				order ??
				(ws.categories.reduce((max, c) => Math.max(max, c.order), 0) + 100);
			const created = await api.createCategory(
				ws.groupDid,
				ws.hostOrigin,
				ws.hostDid,
				trimmed,
				nextOrder,
				collapsedByDefault
			);
			update((s) => ({
				...s,
				workspaces: s.workspaces.map((w) =>
					w.groupDid === groupDid ? { ...w, categories: [...w.categories, created] } : w
				)
			}));
			announce(`Created category ${created.name}`);
			return created;
		},

		async createChannel(params: {
			groupDid: string;
			name: string;
			topic?: string;
			categoryRkey?: string | null;
			postPolicy?: ChannelPostPolicy;
			historyPolicy?: ChannelHistoryPolicy;
			historyVisibilityMode?: ChannelHistoryVisibilityMode;
			rollingDays?: number | null;
			unlisted?: boolean;
			allowedRoles?: string[];
			approvalRequired?: boolean | null;
		}): Promise<ChannelRecordDto> {
			assertPersonalMlsReady();
			const ws = get(store).workspaces.find((w) => w.groupDid === params.groupDid);
			if (!ws) throw new Error('Workspace not found.');
			const cleanName = params.name.trim().replace(/^#+/, '').toLowerCase();
			if (!cleanName) throw new Error('Enter a channel name.');

			const resolvedMode: ChannelHistoryVisibilityMode =
				params.historyVisibilityMode ??
				(params.historyPolicy === 'fromJoin'
					? 'fromJoin'
					: typeof params.rollingDays === 'number' && params.rollingDays > 0
						? 'rollingDays'
						: 'shared');
			const resolvedHistoryPolicy: ChannelHistoryPolicy =
				resolvedMode === 'fromJoin' ? 'fromJoin' : 'shared';
			const resolvedRollingDays =
				resolvedMode === 'rollingDays' ? clampChannelRollingDays(params.rollingDays) : null;

			const nextOrder = ws.channels.reduce((max, c) => Math.max(max, c.order), 0) + 100;
			const created = await api.createChannel({
				groupDid: ws.groupDid,
				hostOrigin: ws.hostOrigin,
				hostDid: ws.hostDid,
				channelSpaceUri: null,
				categoryRkey: params.categoryRkey ?? ws.categories[0]?.rkey ?? null,
				name: cleanName,
				topic: params.topic?.trim() || null,
				order: nextOrder,
				historyPolicy: resolvedHistoryPolicy,
				rollingDays: resolvedRollingDays,
				postPolicy: params.postPolicy ?? 'allMembers',
				unlisted: Boolean(params.unlisted),
				allowedRoles: params.allowedRoles ?? [],
				approvalRequired: params.approvalRequired ?? null,
				sequencerDid: ws.config.defaultSequencerDid || DEFAULT_WORKSPACE_SEQUENCER_DID
			});

			const normalizedVis: NormalizedChannelHistoryVisibility = {
				mode: resolvedMode,
				rollingDays: resolvedRollingDays
			};
			try {
				await api.setChannelHistoryVisibility(
					created.conversationId,
					toWasmChannelHistoryVisibility(resolvedMode, resolvedRollingDays)
				);
			} catch {
				// Best-effort sync when worker uses an older build; channel record still carries policy.
			}

			update((s) => ({
				...s,
				workspaces: s.workspaces.map((w) =>
					w.groupDid === ws.groupDid ? { ...w, channels: [...w.channels, created] } : w
				),
				channelBindingStatusByConvo: {
					...s.channelBindingStatusByConvo,
					[created.conversationId]: normalizeWorkspaceBindingStatus(created.bindingStatus)
				},
				historyVisibilityByConvo: {
					...s.historyVisibilityByConvo,
					[created.conversationId]: normalizedVis
				}
			}));
			ensureChannelConversationInStore(ws, created, false);
			conversations.select(created.conversationId);
			announce(`Created channel #${created.name}`);
			return created;
		},

		async updateChannelCategory(
			groupDid: string,
			channel: ChannelRecordDto,
			categoryRkey: string | null,
			order?: number | null
		): Promise<ChannelRecordDto> {
			assertPersonalMlsReady();
			const ws = get(store).workspaces.find((w) => w.groupDid === groupDid);
			if (!ws) throw new Error('Workspace not found.');
			const updated = await api.updateChannelCategory({
				groupDid: ws.groupDid,
				hostOrigin: ws.hostOrigin,
				hostDid: ws.hostDid,
				channelSpaceUri: channel.spaceUri,
				channelRkey: channel.rkey,
				categoryRkey,
				order: order ?? null
			});
			update((s) => ({
				...s,
				workspaces: s.workspaces.map((w) =>
					w.groupDid === groupDid
						? {
								...w,
								channels: w.channels.map((c) =>
									c.conversationId === updated.conversationId ? updated : c
								)
							}
						: w
				)
			}));
			return updated;
		},

		async inspectChannelDrift(
			groupDid: string,
			channel: ChannelRecordDto
		): Promise<WorkspaceDriftReport | null> {
			const state = get(store);
			if (state.activeGroupSession && !state.activeGroupSession.memberAuthenticated) {
				return null;
			}
			const ws = state.workspaces.find((w) => w.groupDid === groupDid);
			if (!ws) return null;
			if (ws.viewerMlsRole !== 'admin' && ws.viewerMlsRole !== 'moderator') {
				return null;
			}
			const existingBinding =
				state.channelBindingStatusByConvo[channel.conversationId] ??
				normalizeWorkspaceBindingStatus(channel.bindingStatus);
			if (existingBinding.kind !== 'verified') {
				return null;
			}

			update((s) => ({
				...s,
				driftCheckingByConvo: { ...s.driftCheckingByConvo, [channel.conversationId]: true }
			}));
			try {
				const report = await api.inspectWorkspaceChannelDrift(
					ws.groupDid,
					ws.hostOrigin,
					ws.hostDid,
					channel.spaceUri,
					channel.rkey,
					channel.conversationId
				);
				const normalizedBinding = normalizeWorkspaceBindingStatus(report.bindingStatus);
				update((s) => ({
					...s,
					channelBindingStatusByConvo: {
						...s.channelBindingStatusByConvo,
						[channel.conversationId]: normalizedBinding
					},
					driftByConvo: {
						...s.driftByConvo,
						[channel.conversationId]: hasActionableDrift(report) ? report : null
					},
					hostStatusByGroup: {
						...s.hostStatusByGroup,
						[ws.groupDid]:
							normalizedBinding.kind === 'host_unreachable'
								? { status: 'unreachable', reason: normalizedBinding.reason }
								: { status: 'ok' }
					},
					driftCheckingByConvo: { ...s.driftCheckingByConvo, [channel.conversationId]: false }
				}));
				return report;
			} catch (err) {
				const reason = describeChatError(err, 'Workspace host could not be reached.').message;
				const isUnverified =
					err instanceof Error && err.message.includes('UnverifiedWorkspaceBinding');
				update((s) => ({
					...s,
					driftCheckingByConvo: { ...s.driftCheckingByConvo, [channel.conversationId]: false },
					...(isUnverified
						? {
								channelBindingStatusByConvo: {
									...s.channelBindingStatusByConvo,
									[channel.conversationId]: { kind: 'unverified', reason }
								}
							}
						: {
								hostStatusByGroup: {
									...s.hostStatusByGroup,
									[ws.groupDid]: { status: 'unreachable', reason }
								}
							})
				}));
				return null;
			}
		},

		async reconcileChannel(
			groupDid: string,
			channel: ChannelRecordDto
		): Promise<ChannelReconciliationOutcome> {
			assertPersonalMlsReady();
			const ws = get(store).workspaces.find((w) => w.groupDid === groupDid);
			if (!ws) throw new Error('Workspace not found.');

			update((s) => ({
				...s,
				reconcilingByConvo: { ...s.reconcilingByConvo, [channel.conversationId]: true }
			}));
			try {
				const outcome = await api.reconcileWorkspaceChannel(
					ws.groupDid,
					ws.hostOrigin,
					ws.hostDid,
					channel.spaceUri,
					channel.rkey,
					channel.conversationId
				);
				update((s) => ({
					...s,
					driftByConvo: { ...s.driftByConvo, [channel.conversationId]: null },
					reconcilingByConvo: { ...s.reconcilingByConvo, [channel.conversationId]: false }
				}));
				const removedCount = outcome.removedDids.length;
				const roleCount = outcome.updatedRoles.length;
				const parts: string[] = [];
				if (removedCount > 0) {
					parts.push(
						`removed ${removedCount} ${removedCount === 1 ? 'member' : 'members'}`
					);
				}
				if (roleCount > 0) {
					parts.push(`updated ${roleCount} ${roleCount === 1 ? 'role' : 'roles'}`);
				}
				if (outcome.rotatedInviteLinkId) {
					parts.push('rotated invite link');
				}
				announce(
					parts.length > 0
						? `Reconciled #${channel.name}: ${parts.join(', ')}`
						: `Reconciled #${channel.name}`
				);
				return outcome;
			} catch (err) {
				update((s) => ({
					...s,
					reconcilingByConvo: { ...s.reconcilingByConvo, [channel.conversationId]: false }
				}));
				throw err;
			}
		},

		async reconcileEjection(
			groupDid: string,
			ejectedDid: string,
			ejectedPriorRoles: string[] | null = null
		): Promise<ChannelReconciliationOutcome[]> {
			assertPersonalMlsReady();
			const ws = get(store).workspaces.find((w) => w.groupDid === groupDid);
			if (!ws) throw new Error('Workspace not found.');
			const outcomes = await api.reconcileWorkspaceEjection(
				ws.groupDid,
				ws.hostOrigin,
				ws.hostDid,
				ejectedDid,
				ejectedPriorRoles
			);
			update((s) => {
				const nextDrift = { ...s.driftByConvo };
				for (const item of outcomes) {
					nextDrift[item.conversationId] = null;
				}
				return { ...s, driftByConvo: nextDrift };
			});
			announce(
				`Reconciled ejection across ${outcomes.length} ${outcomes.length === 1 ? 'channel' : 'channels'} in ${ws.displayName}`
			);
			return outcomes;
		},

		async syncLocalBlockedDids(dids: Iterable<string>): Promise<void> {
			const normalized = Array.from(
				new Set(
					Array.from(dids)
						.map((d) => stripDidFragment(d))
						.filter((d) => d.startsWith('did:'))
				)
			).sort();
			update((s) => ({ ...s, localBlockedDids: normalized }));
			try {
				await api.setLocalBlockedDids(normalized);
			} catch {
				// Best-effort sync to WASM DB; UI state already enforces local collapsing
			}
		},

		toggleRevealBlockedMessage(messageId: string): boolean {
			let revealedNow = false;
			update((s) => {
				const setIds = new Set(s.revealedBlockedMessageIds);
				if (setIds.has(messageId)) {
					setIds.delete(messageId);
					revealedNow = false;
				} else {
					setIds.add(messageId);
					revealedNow = true;
				}
				return { ...s, revealedBlockedMessageIds: Array.from(setIds) };
			});
			return revealedNow;
		},

		setWorkspaceHostStatus(groupDid: string, status: 'ok' | 'unreachable', reason?: string): void {
			update((s) => ({
				...s,
				hostStatusByGroup: {
					...s.hostStatusByGroup,
					[groupDid]: { status, reason }
				}
			}));
		},

		setChannelBindingStatus(conversationId: string, status: NormalizedBindingStatus): void {
			update((s) => ({
				...s,
				channelBindingStatusByConvo: {
					...s.channelBindingStatusByConvo,
					[conversationId]: status
				}
			}));
		},

		setChannelDrift(conversationId: string, report: WorkspaceDriftReport | null): void {
			update((s) => ({
				...s,
				driftByConvo: { ...s.driftByConvo, [conversationId]: report }
			}));
		},

		async loadChannelNotificationMode(
			conversationId: string,
			fallbackMemberCount = 0
		): Promise<ChannelNotificationMode> {
			const fallback = defaultChannelNotificationMode(fallbackMemberCount);
			let resolved = fallback;
			try {
				resolved = await api.getChannelNotificationMode(conversationId, fallbackMemberCount);
				update((s) => ({
					...s,
					notificationModeByConvo: {
						...s.notificationModeByConvo,
						[conversationId]: resolved
					}
				}));
			} catch {
				// Use fallback until worker/session is ready.
			}
			try {
				const remote = await api.fetchChannelNotificationMode(conversationId, fallbackMemberCount);
				resolved = remote;
				update((s) => ({
					...s,
					notificationModeByConvo: {
						...s.notificationModeByConvo,
						[conversationId]: remote
					}
				}));
			} catch {
				// Best-effort network sync; local default/cached value remains active.
			}
			return resolved;
		},

		async setChannelNotificationMode(
			conversationId: string,
			mode: ChannelNotificationMode
		): Promise<ChannelNotificationMode> {
			assertPersonalMlsReady();
			const previous = get(store).notificationModeByConvo[conversationId];
			update((s) => ({
				...s,
				notificationModeByConvo: { ...s.notificationModeByConvo, [conversationId]: mode },
				notificationModeSavingByConvo: {
					...s.notificationModeSavingByConvo,
					[conversationId]: true
				}
			}));
			try {
				const saved = await api.setChannelNotificationMode(conversationId, mode);
				update((s) => ({
					...s,
					notificationModeByConvo: { ...s.notificationModeByConvo, [conversationId]: saved },
					notificationModeSavingByConvo: {
						...s.notificationModeSavingByConvo,
						[conversationId]: false
					}
				}));
				announce(`Channel notifications set to ${channelNotificationModeLabel(saved)}`);
				return saved;
			} catch (err) {
				update((s) => {
					const nextModes = { ...s.notificationModeByConvo };
					if (previous) {
						nextModes[conversationId] = previous;
					} else {
						delete nextModes[conversationId];
					}
					return {
						...s,
						notificationModeByConvo: nextModes,
						notificationModeSavingByConvo: {
							...s.notificationModeSavingByConvo,
							[conversationId]: false
						}
					};
				});
				throw err;
			}
		},

		async refreshChannelVerificationProgress(
			conversationId: string
		): Promise<ChannelVerificationProgress | null> {
			try {
				const progress = await api.getChannelVerificationProgress(conversationId);
				if (progress) {
					update((s) => ({
						...s,
						verificationProgressByConvo: {
							...s.verificationProgressByConvo,
							[conversationId]: progress
						}
					}));
				}
				return progress;
			} catch {
				return null;
			}
		},

		async advanceChannelVerificationBacklog(
			conversationId: string,
			maxDids?: number | null
		): Promise<ChannelVerificationProgress | null> {
			update((s) => ({
				...s,
				verificationAdvancingByConvo: {
					...s.verificationAdvancingByConvo,
					[conversationId]: true
				}
			}));
			try {
				const progress = await api.advanceChannelD1VerificationBacklog(conversationId, maxDids);
				if (progress) {
					update((s) => ({
						...s,
						verificationProgressByConvo: {
							...s.verificationProgressByConvo,
							[conversationId]: progress
						},
						verificationAdvancingByConvo: {
							...s.verificationAdvancingByConvo,
							[conversationId]: false
						}
					}));
				} else {
					update((s) => ({
						...s,
						verificationAdvancingByConvo: {
							...s.verificationAdvancingByConvo,
							[conversationId]: false
						}
					}));
				}
				return progress;
			} catch (err) {
				update((s) => ({
					...s,
					verificationAdvancingByConvo: {
						...s.verificationAdvancingByConvo,
						[conversationId]: false
					}
				}));
				throw err;
			}
		},

		setChannelVerificationProgress(
			conversationId: string,
			progress: ChannelVerificationProgress
		): void {
			update((s) => ({
				...s,
				verificationProgressByConvo: {
					...s.verificationProgressByConvo,
					[conversationId]: progress
				}
			}));
		},

		async refreshChannelEraState(conversationId: string): Promise<ChannelEraStateDto | null> {
			try {
				const era = await api.getChannelEraState(conversationId);
				if (era) {
					const vis = normalizeChannelHistoryVisibility(era.historyVisibility);
					update((s) => ({
						...s,
						eraStateByConvo: { ...s.eraStateByConvo, [conversationId]: era },
						historyVisibilityByConvo: { ...s.historyVisibilityByConvo, [conversationId]: vis }
					}));
					return era;
				}
				const rawVis = await api.getChannelHistoryVisibility(conversationId);
				if (rawVis) {
					const vis = normalizeChannelHistoryVisibility(rawVis);
					update((s) => ({
						...s,
						historyVisibilityByConvo: { ...s.historyVisibilityByConvo, [conversationId]: vis }
					}));
				}
				return null;
			} catch {
				return null;
			}
		},

		async setChannelHistoryVisibility(
			conversationId: string,
			mode: ChannelHistoryVisibilityMode,
			rollingDays?: number | null
		): Promise<NormalizedChannelHistoryVisibility> {
			assertPersonalMlsReady();
			const normalized: NormalizedChannelHistoryVisibility = {
				mode,
				rollingDays: mode === 'rollingDays' ? clampChannelRollingDays(rollingDays) : null
			};
			const previous = get(store).historyVisibilityByConvo[conversationId];
			update((s) => ({
				...s,
				historyVisibilityByConvo: {
					...s.historyVisibilityByConvo,
					[conversationId]: normalized
				},
				historyVisibilitySavingByConvo: {
					...s.historyVisibilitySavingByConvo,
					[conversationId]: true
				}
			}));
			try {
				const wire = toWasmChannelHistoryVisibility(mode, normalized.rollingDays);
				await api.setChannelHistoryVisibility(conversationId, wire);
				update((s) => ({
					...s,
					workspaces: s.workspaces.map((w) => ({
						...w,
						channels: w.channels.map((ch) =>
							ch.conversationId === conversationId
								? {
										...ch,
										historyPolicy: mode === 'fromJoin' ? 'fromJoin' : 'shared',
										rollingDays: normalized.rollingDays
									}
								: ch
						)
					})),
					historyVisibilitySavingByConvo: {
						...s.historyVisibilitySavingByConvo,
						[conversationId]: false
					}
				}));
				announce(`Channel history set to ${channelHistoryVisibilityLabel(normalized)}`);
				return normalized;
			} catch (err) {
				update((s) => {
					const nextVis = { ...s.historyVisibilityByConvo };
					if (previous) nextVis[conversationId] = previous;
					else delete nextVis[conversationId];
					return {
						...s,
						historyVisibilityByConvo: nextVis,
						historyVisibilitySavingByConvo: {
							...s.historyVisibilitySavingByConvo,
							[conversationId]: false
						}
					};
				});
				throw err;
			}
		},

		async requestChannelEraRoll(conversationId: string): Promise<ChannelEraStateDto> {
			assertPersonalMlsReady();
			const era = await api.requestChannelEraRoll(conversationId);
			update((s) => ({
				...s,
				eraStateByConvo: { ...s.eraStateByConvo, [conversationId]: era }
			}));
			announce(`Rolled archive era to era ${era.eraId}`);
			return era;
		},

		async setWorkspaceBinding(
			conversationId: string,
			binding: WorkspaceBinding
		): Promise<SetWorkspaceBindingResult> {
			assertPersonalMlsReady();
			const res = await api.setWorkspaceBinding(conversationId, binding);
			update((s) => ({
				...s,
				channelBindingStatusByConvo: {
					...s.channelBindingStatusByConvo,
					[conversationId]: { kind: 'verified' }
				}
			}));
			announce('Registered server-side workspace binding for channel');
			return res;
		},

		async stripChannelInviteSecret(
			groupDid: string,
			channel: ChannelRecordDto
		): Promise<ChannelRecordDto> {
			assertPersonalMlsReady();
			const ws = get(store).workspaces.find((w) => w.groupDid === groupDid);
			if (!ws) throw new Error('Workspace not found.');
			const updated = await api.stripChannelInviteSecret(
				ws.groupDid,
				ws.hostOrigin,
				ws.hostDid,
				channel.spaceUri,
				channel.rkey
			);
			update((s) => ({
				...s,
				workspaces: s.workspaces.map((w) =>
					w.groupDid === groupDid
						? {
								...w,
								channels: w.channels.map((ch) =>
									ch.conversationId === updated.conversationId ? updated : ch
								)
							}
						: w
				)
			}));
			announce(`Migrated #${updated.name} to delegation-token access`);
			return updated;
		},

		async mintChannelDelegationToken(
			channelSpaceUri: string,
			groupDid: string
		): Promise<string> {
			assertPersonalMlsReady();
			return await api.mintChannelDelegationToken(channelSpaceUri, groupDid);
		},

		async refreshChannelAuthOutageState(
			conversationId: string
		): Promise<ChannelAuthOutageState | null> {
			try {
				const outage = await api.getChannelAuthOutageState(conversationId);
				if (outage) {
					update((s) => ({
						...s,
						outageStateByConvo: {
							...s.outageStateByConvo,
							[conversationId]: outage
						}
					}));
				}
				return outage;
			} catch {
				return null;
			}
		},

		setChannelAuthOutageState(conversationId: string, outage: ChannelAuthOutageState): void {
			update((s) => ({
				...s,
				outageStateByConvo: {
					...s.outageStateByConvo,
					[conversationId]: outage
				}
			}));
		},

		/** Seed offline demo / test state without hitting the network. */
		seedState(partial: Partial<WorkspacesStoreState>): void {
			update((s) => {
				const nextWorkspaces = partial.workspaces ?? s.workspaces;
				const nextBindings = {
					...buildBindingMap(nextWorkspaces),
					...(partial.channelBindingStatusByConvo ?? {})
				};
				return {
					...s,
					...partial,
					channelBindingStatusByConvo: nextBindings
				};
			});
		},

		/** Helper exposed for composer gating checks. */
		getChannelPostPermission(conversationId: string): { allowed: boolean; reason: string | null } {
			const state = get(store);
			for (const ws of state.workspaces) {
				const ch = ws.channels.find((c) => c.conversationId === conversationId);
				if (ch) {
					return canPostInChannel(ch.postPolicy, ws.viewerMlsRole, ch.archived, ch.name);
				}
			}
			return { allowed: true, reason: null };
		},

		/** Exposed helper for constructing canonical workspace Space URI. */
		workspaceSpaceUri: buildWorkspaceSpaceUri,

		reset(): void {
			refreshSeq += 1;
			set(createInitialState());
		}
	};
}

export const workspaces = createWorkspacesStore();

export const activeWorkspace = derived(
	workspaces,
	($w) => $w.workspaces.find((ws) => ws.groupDid === $w.selectedWorkspaceDid) ?? null
);

export const workspaceConversationIds = derived(workspaces, ($w) => {
	const ids = new Set<string>();
	for (const ws of $w.workspaces) {
		for (const ch of ws.channels) {
			ids.add(ch.conversationId);
		}
	}
	return ids;
});

export const activeChannelContext = derived(
	[workspaces, selectedConversationId],
	([$w, $convoId]): {
		workspace: WorkspaceSummary;
		channel: ChannelRecordDto;
		bindingStatus: NormalizedBindingStatus;
		drift: WorkspaceDriftReport | null;
		hostStatus: WorkspaceHostStatus;
		postPermission: { allowed: boolean; reason: string | null };
		notificationMode: ChannelNotificationMode;
		verificationProgress: ChannelVerificationProgress | null;
		eraState: ChannelEraStateDto | null;
		historyVisibility: NormalizedChannelHistoryVisibility;
		outageState: ChannelAuthOutageState | null;
	} | null => {
		if (!$convoId) return null;
		for (const ws of $w.workspaces) {
			const ch = ws.channels.find((c) => c.conversationId === $convoId);
			if (ch) {
				const bindingStatus =
					$w.channelBindingStatusByConvo[$convoId] ??
					normalizeWorkspaceBindingStatus(ch.bindingStatus);
				const drift = $w.driftByConvo[$convoId] ?? null;
				const hostStatus = $w.hostStatusByGroup[ws.groupDid] ?? { status: 'ok' };
				const postPermission = canPostInChannel(
					ch.postPolicy,
					ws.viewerMlsRole,
					ch.archived,
					ch.name
				);
				const notificationMode =
					$w.notificationModeByConvo[$convoId] ?? defaultChannelNotificationMode(ws.memberCount);
				const verificationProgress = $w.verificationProgressByConvo[$convoId] ?? null;
				const eraState = $w.eraStateByConvo[$convoId] ?? null;
				const historyVisibility =
					$w.historyVisibilityByConvo[$convoId] ??
					normalizeChannelHistoryVisibility(
						eraState?.historyVisibility,
						ch.historyPolicy,
						ch.rollingDays
					);
				const outageState = $w.outageStateByConvo[$convoId] ?? null;
				return {
					workspace: ws,
					channel: ch,
					bindingStatus,
					drift,
					hostStatus,
					postPermission,
					notificationMode,
					verificationProgress,
					eraState,
					historyVisibility,
					outageState
				};
			}
		}
		return null;
	}
);

export const localBlockedDidSet = derived(workspaces, ($w) => new Set($w.localBlockedDids));
export const revealedBlockedMessageIdSet = derived(
	workspaces,
	($w) => new Set($w.revealedBlockedMessageIds)
);
