<script lang="ts">
	/**
	 * Unified DM and Group conversation inspector.
	 *
	 * Responsive dual-mode rendering:
	 * - Desktop (>= 1024px): inline `<aside class="inspector">` when `open` is true.
	 * - Tablet & mobile (< 1024px): native `<dialog class="catmos-dialog catmos-dialog--drawer">`
	 *   opened with `showModal()` so the message list is never squeezed.
	 */
	import { onDestroy, onMount, tick, untrack } from 'svelte';
	import {
		addGroupMembers,
		cleanupDormantChannelLeaves,
		confirmManualReset,
		demoteMember,
		getConversationRosterPage,
		getGroupMembers,
		listOwnBlocks,
		promoteMember,
		removeGroupMember,
		reportSpam,
		resetGroup,
		runtimeCapabilities,
		updateGroupMetadata,
		type ChannelNotificationMode,
		type Conversation,
		type GroupMember,
		type QuarantineState,
		type SearchResult
	} from '#lib/wasm.ts';
	import {
		dedupeAccountDids,
		foldGroupMembersByAccount,
		isSameAccountDid,
		stripDidFragment
	} from '#lib/did.ts';
	import { describeChatError } from '#lib/chat-errors.ts';
	import {
		canDemoteMember,
		canPromoteMember,
		executeLeaveWithHandoff,
		getLeaveHandoffState,
		isActiveAdmin,
		isPendingMember
	} from '#lib/role-handoff.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { profiles, resolveProfileName, shortDid } from '#lib/stores/profiles.ts';
	import {
		affectedConversationsFor,
		blockAndLeave,
		conversations,
		unblockUser
	} from '#lib/stores/conversations.ts';
	import {
		buildQuarantineDiagnosticsText,
		quarantine,
		quarantineReasonCopy,
		resolveQuarantineParticipants
	} from '#lib/stores/quarantine.ts';
	import { preferences, toggleMute, togglePin } from '#lib/stores/preferences.ts';
	import { activeChannelContext, workspaces } from '#lib/stores/workspaces.ts';
	import {
		CHANNEL_MENTIONS_DEFAULT_THRESHOLD,
		CHANNEL_ROSTER_PAGE_SIZE,
		DEFAULT_CHANNEL_ROLLING_DAYS,
		MAX_ROSTER_SNAPSHOT_RETRIES,
		channelHistoryVisibilityLabel,
		channelNotificationModeLabel,
		clampChannelRollingDays,
		collectDormantAccountDids,
		defaultChannelNotificationMode,
		formatVerificationProgressLabel,
		hasActionableDrift,
		hasLegacyStaticInviteSecret,
		hostBadgeLabel,
		isByoHost,
		isChannelRoleGated,
		isSnapshotChangedError,
		mergePaginatedRosterPage,
		normalizeChannelHistoryVisibility,
		type ChannelHistoryVisibilityMode,
		type ChannelRosterParticipant
	} from '#lib/workspaces.ts';
	import {
		closeWithReset,
		useDialogLightDismiss,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import { focusAfterTick } from '#lib/utils/focus.ts';
	import {
		positionPopoverFallback,
		supportsAnchorPositioning,
		useRovingMenu
	} from '#lib/utils/popover.ts';
	import { formatClockTime, formatSidebarTime } from '#lib/utils/time.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import Avatar from './Avatar.svelte';
	import FieldError from './FieldError.svelte';
	import GroupInviteSettings from './GroupInviteSettings.svelte';
	import Icon from './Icon.svelte';
	import UserSearch from './UserSearch.svelte';

	let {
		conversation,
		open = false,
		quarantineState = null,
		focusSection = null,
		onClose,
		onLeftConversation,
		onStartGroupWith,
		onInviteAdminChange
	}: {
		conversation: Conversation;
		open?: boolean;
		quarantineState?: QuarantineState | null;
		focusSection?: 'join-requests' | 'invite-links' | null;
		onClose: () => void;
		onLeftConversation?: (convoId: string) => void;
		onStartGroupWith?: (peer: SearchResult) => void;
		onInviteAdminChange?: (id: string | null) => void;
	} = $props();

	type ConfirmKind =
		'promote' | 'demote' | 'remove' | 'block' | 'unblock' | 'leave' | 'reset-encryption';

	interface PendingConfirm {
		kind: ConfirmKind;
		did?: string;
		name: string;
		affectedCount?: number;
	}

	const DESKTOP_MQ = '(min-width: 1024px)';

	let isDesktop = $state(
		typeof window !== 'undefined' && typeof window.matchMedia === 'function'
			? window.matchMedia(DESKTOP_MQ).matches
			: true
	);

	let drawerDialog = $state<HTMLDialogElement | null>(null);
	let confirmDialog = $state<HTMLDialogElement | null>(null);
	let reportDialog = $state<HTMLDialogElement | null>(null);
	let addMembersDialog = $state<HTMLDialogElement | null>(null);

	let members = $state<GroupMember[]>([]);
	let membersLoading = $state(false);
	let membersError = $state<string | null>(null);
	// Wave 2 paginated channel roster & dormant leaf state
	let paginatedParticipants = $state<ChannelRosterParticipant[]>([]);
	let rosterVersion = $state<number | null>(null);
	let rosterNextCursor = $state<string | null>(null);
	let rosterTotalMemberCount = $state<number | null>(null);
	let rosterTotalLeafCount = $state<number | null>(null);
	let rosterLoadingMore = $state(false);
	let dormantAccountDids = $state<Set<string>>(new Set());
	let dormantLeafCount = $state(0);
	let cleaningDormant = $state(false);
	let actionError = $state<string | null>(null);
	let processingDid = $state<string | null>(null);
	let blockedSet = $state<Set<string>>(new Set());
	let loadBlocksSeq = 0;

	async function refreshBlockedSet() {
		const seq = ++loadBlocksSeq;
		try {
			const raw = await listOwnBlocks();
			if (seq !== loadBlocksSeq) return;
			const normalized = new Set<string>();
			for (const did of raw) {
				const bare = stripDidFragment(did) || did.trim();
				if (bare) normalized.add(bare);
			}
			blockedSet = normalized;
		} catch {
			// Best-effort block status indicator; actions still execute directly against PDS.
		}
	}

	// Group metadata inline editing state
	let editingMetadata = $state(false);
	let editName = $state('');
	let editDescription = $state('');
	let savingMetadata = $state(false);
	let metadataError = $state<string | null>(null);
	let editNameInput = $state<HTMLInputElement | null>(null);

	// Confirmation dialog state
	let pendingConfirm = $state<PendingConfirm | null>(null);
	let confirmBusy = $state(false);
	let confirmError = $state<string | null>(null);
	let confirmNotice = $state<string | null>(null);
	let selectedSuccessorDid = $state('');
	let handoffPromotedDid = $state<string | null>(null);
	let handoffPromotedName = $state<string | null>(null);

	// Report spam dialog state
	let reportTarget = $state<{ did: string; name: string } | null>(null);
	let reportReason = $state('');
	let reportBusy = $state(false);
	let reportError = $state<string | null>(null);

	// Add members dialog state
	let addMemberSelection = $state<SearchResult[]>([]);
	let addingMembers = $state(false);
	let addMembersError = $state<string | null>(null);

	let loadMembersSeq = 0;
	let closingDrawerInternally = false;

	interface ActiveMemberMenu {
		member: GroupMember;
		displayName: string;
		memberIsAdmin: boolean;
		memberBlocked: boolean;
		triggerEl: HTMLElement;
	}

	const ACTIVE_MEMBER_ANCHOR = '--catmos-active-member-popover';
	let activeMemberMenu = $state<ActiveMemberMenu | null>(null);
	let memberPopoverEl = $state<HTMLDivElement | null>(null);
	let activeMemberAnchorEl: HTMLElement | null = null;
	let suppressMemberFocusRestore = false;

	function applySwitchAttr(node: HTMLInputElement) {
		node.setAttribute('switch', '');
		return {
			destroy() {}
		};
	}

	function formatQuarantineSince(sinceMs: number): string {
		const sidebar = formatSidebarTime(sinceMs);
		const clock = formatClockTime(sinceMs);
		if (!sidebar && !clock) return '';
		if (!sidebar) return clock;
		if (!clock || sidebar === clock) return `Today, ${clock}`;
		return `${sidebar}, ${clock}`;
	}

	onMount(() => {
		if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
		const mq = window.matchMedia(DESKTOP_MQ);
		isDesktop = mq.matches;

		const handleChange = (event: MediaQueryListEvent) => {
			isDesktop = event.matches;
		};

		if (typeof mq.addEventListener === 'function') {
			mq.addEventListener('change', handleChange);
			return () => mq.removeEventListener('change', handleChange);
		}
		mq.addListener(handleChange);
		return () => mq.removeListener(handleChange);
	});

	// Sync mobile/tablet native modal drawer with `open` and breakpoint.
	$effect(() => {
		const dialog = drawerDialog;
		if (!dialog) return;

		if (!isDesktop && open) {
			if (!dialog.open) {
				dialog.showModal();
			}
		} else if (dialog.open) {
			closingDrawerInternally = true;
			closeWithReset(dialog);
			closingDrawerInternally = false;
		}
	});

	function handleDrawerClose() {
		if (drawerDialog) {
			drawerDialog.returnValue = '';
		}
		if (closingDrawerInternally) return;
		if (!isDesktop && open) {
			onClose();
		}
	}

	// Reactive derived values from stores
	const capabilities = $derived($runtimeCapabilities);
	const myDid = $derived(stripDidFragment($auth.user?.did));
	const channelCtx = $derived(
		$activeChannelContext?.channel.conversationId === conversation.id ? $activeChannelContext : null
	);
	const isChannel = $derived(conversation.conversationKind === 'channel' || Boolean(channelCtx));
	const channelReconciling = $derived(
		channelCtx ? Boolean($workspaces.reconcilingByConvo[channelCtx.channel.conversationId]) : false
	);
	const channelNotificationMode = $derived.by((): ChannelNotificationMode => {
		const saved = $workspaces.notificationModeByConvo[conversation.id];
		if (saved) return saved;
		const count =
			rosterTotalMemberCount ??
			channelCtx?.workspace.memberCount ??
			dedupeAccountDids(conversation.members).length;
		return defaultChannelNotificationMode(count);
	});
	const channelNotificationSaving = $derived(
		Boolean($workspaces.notificationModeSavingByConvo[conversation.id])
	);
	const channelVerificationProgress = $derived(
		$workspaces.verificationProgressByConvo[conversation.id] ??
			channelCtx?.verificationProgress ??
			null
	);
	const channelVerificationAdvancing = $derived(
		Boolean($workspaces.verificationAdvancingByConvo[conversation.id])
	);
	const channelEraState = $derived(
		$workspaces.eraStateByConvo[conversation.id] ?? channelCtx?.eraState ?? null
	);
	const channelHistoryVisibility = $derived(
		$workspaces.historyVisibilityByConvo[conversation.id] ??
			channelCtx?.historyVisibility ??
			normalizeChannelHistoryVisibility(
				channelEraState?.historyVisibility,
				channelCtx?.channel.historyPolicy,
				channelCtx?.channel.rollingDays
			)
	);
	const channelHistorySaving = $derived(
		Boolean($workspaces.historyVisibilitySavingByConvo[conversation.id])
	);
	const isWorkspaceChannelAdmin = $derived(channelCtx?.workspace.viewerMlsRole === 'admin');
	const channelHasLegacyInviteSecret = $derived(hasLegacyStaticInviteSecret(channelCtx?.channel));
	let rollingDaysDraft = $state<number>(DEFAULT_CHANNEL_ROLLING_DAYS);
	let rollingEraBusy = $state(false);
	let bindingWorkspaceBusy = $state(false);
	let strippingInviteBusy = $state(false);

	$effect(() => {
		if (channelHistoryVisibility.mode === 'rollingDays' && channelHistoryVisibility.rollingDays) {
			rollingDaysDraft = channelHistoryVisibility.rollingDays;
		}
	});
	const verificationPresentation = $derived(
		formatVerificationProgressLabel(channelVerificationProgress)
	);
	const channelHasDrift = $derived(
		Boolean(
			channelCtx &&
			(channelCtx.workspace.viewerMlsRole === 'admin' ||
				channelCtx.workspace.viewerMlsRole === 'moderator') &&
			hasActionableDrift(channelCtx.drift)
		)
	);

	function postPolicyLabel(policy: string): string {
		if (policy === 'adminsOnly') return 'Admins only';
		if (policy === 'moderatorsAndAdmins') return 'Moderators & admins';
		return 'All members';
	}

	function bindingStatusLabel(kind: string): string {
		if (kind === 'verified') return 'Verified two-way binding';
		if (kind === 'host_unreachable') return 'Host unreachable';
		if (kind === 'channel_unlinked') return 'Unlinked from workspace';
		return 'Unverified binding';
	}

	async function handleInspectorReconcile() {
		if (!channelCtx || channelReconciling) return;
		actionError = null;
		try {
			await workspaces.reconcileChannel(channelCtx.workspace.groupDid, channelCtx.channel);
			await loadMembers(conversation.id);
			showToast({
				message: `Reconciled #${channelCtx.channel.name} roster.`,
				tone: 'success'
			});
		} catch (err) {
			actionError = describeChatError(err, 'Could not reconcile channel roster.').message;
		}
	}

	async function handleSelectChannelHistoryVisibility(
		mode: ChannelHistoryVisibilityMode,
		rollingDays?: number | null
	) {
		if (channelHistorySaving) return;
		actionError = null;
		try {
			const days =
				mode === 'rollingDays' ? clampChannelRollingDays(rollingDays ?? rollingDaysDraft) : null;
			const saved = await workspaces.setChannelHistoryVisibility(conversation.id, mode, days);
			showToast({
				message: `History visibility: ${channelHistoryVisibilityLabel(saved)}.`,
				tone: 'success'
			});
		} catch (err) {
			actionError = describeChatError(err, 'Could not update channel history visibility.').message;
		}
	}

	async function handleRollChannelEra() {
		if (rollingEraBusy) return;
		rollingEraBusy = true;
		actionError = null;
		try {
			const era = await workspaces.requestChannelEraRoll(conversation.id);
			showToast({
				message: `Rolled archive to era ${era.eraId}.`,
				tone: 'success'
			});
		} catch (err) {
			actionError = describeChatError(err, 'Could not roll channel archive era.').message;
		} finally {
			rollingEraBusy = false;
		}
	}

	async function handleSetWorkspaceBinding() {
		if (!channelCtx || bindingWorkspaceBusy) return;
		bindingWorkspaceBusy = true;
		actionError = null;
		try {
			await workspaces.setWorkspaceBinding(channelCtx.channel.conversationId, {
				groupDid: channelCtx.workspace.groupDid,
				channelSpaceUri: channelCtx.channel.spaceUri,
				channelRkey: channelCtx.channel.rkey,
				channelMode: channelCtx.channel.channelMode || 'mls',
				historyPolicy: channelHistoryVisibility.mode === 'fromJoin' ? 'fromJoin' : 'shared',
				postPolicy: channelCtx.channel.postPolicy
			});
			showToast({
				message: `Registered verified workspace binding for #${channelCtx.channel.name}.`,
				tone: 'success'
			});
		} catch (err) {
			actionError = describeChatError(err, 'Could not register workspace binding.').message;
		} finally {
			bindingWorkspaceBusy = false;
		}
	}

	async function handleStripChannelInviteSecret() {
		if (!channelCtx || strippingInviteBusy) return;
		strippingInviteBusy = true;
		actionError = null;
		try {
			await workspaces.stripChannelInviteSecret(channelCtx.workspace.groupDid, channelCtx.channel);
			showToast({
				message: `Migrated #${channelCtx.channel.name} to delegation-token access.`,
				tone: 'success'
			});
		} catch (err) {
			actionError = describeChatError(err, 'Could not strip legacy invite secret.').message;
		} finally {
			strippingInviteBusy = false;
		}
	}

	const otherDmDid = $derived.by(() => {
		if (conversation.isGroup) return null;
		const otherRaw =
			conversation.members.find((did) => !isSameAccountDid(did, myDid)) ??
			conversation.members[0] ??
			null;
		const bare = stripDidFragment(otherRaw);
		return bare || otherRaw;
	});

	const otherDmProfile = $derived(
		otherDmDid ? $profiles.cache.get(stripDidFragment(otherDmDid)) : undefined
	);

	const resolvedTitle = $derived.by(() => {
		if (conversation.isGroup) {
			return conversation.displayName.trim() || 'Untitled group';
		}
		if (otherDmDid) {
			return resolveProfileName($profiles.cache, otherDmDid);
		}
		return conversation.displayName.trim() || 'Direct message';
	});

	const resolvedAvatar = $derived.by(() => {
		if (conversation.isGroup) {
			return conversation.avatarDataUrl ?? null;
		}
		return otherDmProfile?.avatar ?? conversation.avatarDataUrl ?? null;
	});

	const dmHandle = $derived.by(() => {
		if (conversation.isGroup || !otherDmDid) return null;
		const handle = otherDmProfile?.handle?.trim();
		if (handle && !handle.startsWith('did:')) {
			return handle.startsWith('@') ? handle : `@${handle}`;
		}
		return shortDid(otherDmDid);
	});

	let membersForConversation = $state<string | null>(null);
	const isCurrentUserAdmin = $derived.by(() => {
		if (!conversation.isGroup || !myDid || membersForConversation !== conversation.id) return false;
		return members.some((m) => isSameAccountDid(m.did, myDid) && isActiveAdmin(m));
	});
	const leaveHandoffState = $derived(
		getLeaveHandoffState({
			isGroup: conversation.isGroup,
			members: membersForConversation === conversation.id ? members : [],
			viewerDid: myDid
		})
	);
	const canManageDormantLeaves = $derived(
		isCurrentUserAdmin ||
			channelCtx?.workspace.viewerMlsRole === 'admin' ||
			channelCtx?.workspace.viewerMlsRole === 'moderator'
	);

	$effect(() => {
		onInviteAdminChange?.(isCurrentUserAdmin ? conversation.id : null);
	});

	const activeQuarantine = $derived(quarantineState ?? $quarantine[conversation.id] ?? null);
	const affectedParticipants = $derived(
		activeQuarantine
			? resolveQuarantineParticipants($profiles.cache, activeQuarantine.suspectedDids)
			: []
	);
	const isConvoPinned = $derived($preferences.pinnedIds.includes(conversation.id));
	const isConvoMuted = $derived(
		$preferences.mutedIds.includes(conversation.id) || Boolean(conversation.mutedUntil)
	);
	const existingMemberDids = $derived(
		dedupeAccountDids(members.length > 0 ? members.map((m) => m.did) : conversation.members)
	);
	const effectiveMemberCount = $derived(
		rosterTotalMemberCount !== null
			? rosterTotalMemberCount
			: conversation.isGroup && members.length > 0
				? members.length
				: dedupeAccountDids(conversation.members).length || conversation.members.length
	);
	const isLargeChannel = $derived(
		isChannel && effectiveMemberCount > CHANNEL_MENTIONS_DEFAULT_THRESHOLD
	);
	const securityGroupId = $derived(conversation.groupId || conversation.id);

	// Resolve member profiles whenever conversation membership changes.
	$effect(() => {
		if (conversation.members.length > 0) {
			profiles.resolveProfiles(conversation.members);
		}
	});

	function mapRosterParticipantsToMembers(
		list: readonly ChannelRosterParticipant[]
	): GroupMember[] {
		return list.map((p) => {
			const normalizedRole = p.role.toLowerCase();
			const role: GroupMember['role'] =
				normalizedRole === 'admin'
					? 'admin'
					: normalizedRole === 'moderator'
						? 'moderator'
						: 'member';
			return {
				did: p.userDid,
				handle: p.userDid,
				role
			};
		});
	}

	function resetPaginatedRosterState() {
		paginatedParticipants = [];
		rosterVersion = null;
		rosterNextCursor = null;
		rosterTotalMemberCount = null;
		rosterTotalLeafCount = null;
		rosterLoadingMore = false;
		dormantAccountDids = new Set();
		dormantLeafCount = 0;
	}

	// Load group members with stale-conversation sequence guard.
	// For channels, prefers snapshot-committed paginated `getConversationRosterPage` (`Spec §6.4 #1`)
	// with graceful fallback to local `getGroupMembers`.
	async function loadMembers(targetConvoId: string) {
		const seq = ++loadMembersSeq;
		membersLoading = true;
		membersError = null;
		resetPaginatedRosterState();

		const usePaginated =
			conversation.conversationKind === 'channel' ||
			$activeChannelContext?.channel.conversationId === targetConvoId;

		if (usePaginated) {
			try {
				const page = await getConversationRosterPage(targetConvoId, {
					limit: CHANNEL_ROSTER_PAGE_SIZE
				});
				if (seq !== loadMembersSeq || conversation.id !== targetConvoId) return;
				const merged = mergePaginatedRosterPage([], page);
				paginatedParticipants = merged;
				rosterVersion = page.rosterVersion;
				rosterNextCursor = page.nextCursor ?? null;
				rosterTotalMemberCount = page.memberCount;
				rosterTotalLeafCount = page.leafCount;
				const pageDormant = collectDormantAccountDids(page.leaves);
				dormantAccountDids = pageDormant;
				dormantLeafCount = page.leaves.filter(
					(leaf) => leaf.isDormant || leaf.deviceStatus === 'dormant'
				).length;
				const mapped = foldGroupMembersByAccount(mapRosterParticipantsToMembers(merged));
				members = mapped;
				membersForConversation = targetConvoId;
				const dids = mapped.map((m) => m.did).filter(Boolean);
				if (dids.length > 0) {
					profiles.resolveProfiles(dids);
				}
				membersLoading = false;
				return;
			} catch {
				// Fall back to local MLS group members when offline or on legacy worker mocks.
				if (seq !== loadMembersSeq || conversation.id !== targetConvoId) return;
				resetPaginatedRosterState();
			}
		}

		try {
			const fetched = await getGroupMembers(targetConvoId);
			if (seq !== loadMembersSeq || conversation.id !== targetConvoId) return;
			const folded = foldGroupMembersByAccount(fetched);
			members = folded;
			membersForConversation = targetConvoId;
			const dids = folded.map((m) => m.did).filter(Boolean);
			if (dids.length > 0) {
				profiles.resolveProfiles(dids);
			}
		} catch (err) {
			if (seq !== loadMembersSeq || conversation.id !== targetConvoId) return;
			console.warn('[catmos] Failed to load group members:', err);
			members = [];
			membersError = describeChatError(err, 'Could not load group members.').message;
		} finally {
			if (seq === loadMembersSeq) {
				membersLoading = false;
			}
		}
	}

	async function loadMoreMembers(snapshotRetry = 0) {
		const targetConvoId = conversation.id;
		const cursor = rosterNextCursor;
		if (!targetConvoId || !cursor || rosterLoadingMore) return;
		const seq = loadMembersSeq;
		rosterLoadingMore = true;
		membersError = null;
		try {
			const page = await getConversationRosterPage(targetConvoId, {
				cursor,
				limit: CHANNEL_ROSTER_PAGE_SIZE,
				rosterVersion
			});
			if (seq !== loadMembersSeq || conversation.id !== targetConvoId) return;
			const merged = mergePaginatedRosterPage(paginatedParticipants, page);
			paginatedParticipants = merged;
			rosterVersion = page.rosterVersion;
			rosterNextCursor = page.nextCursor ?? null;
			rosterTotalMemberCount = page.memberCount;
			rosterTotalLeafCount = page.leafCount;
			const nextDormant = new Set(dormantAccountDids);
			for (const did of collectDormantAccountDids(page.leaves)) {
				nextDormant.add(did);
			}
			dormantAccountDids = nextDormant;
			dormantLeafCount += page.leaves.filter(
				(leaf) => leaf.isDormant || leaf.deviceStatus === 'dormant'
			).length;
			const mapped = foldGroupMembersByAccount(mapRosterParticipantsToMembers(merged));
			members = mapped;
			const newDids = page.participants.map((p) => p.userDid).filter(Boolean);
			if (newDids.length > 0) {
				profiles.resolveProfiles(newDids);
			}
		} catch (err) {
			if (seq !== loadMembersSeq || conversation.id !== targetConvoId) return;
			if (isSnapshotChangedError(err) && snapshotRetry < MAX_ROSTER_SNAPSHOT_RETRIES) {
				rosterLoadingMore = false;
				await loadMembers(targetConvoId);
				return;
			}
			membersError = describeChatError(err, 'Could not load more members.').message;
		} finally {
			if (seq === loadMembersSeq) {
				rosterLoadingMore = false;
			}
		}
	}

	async function handleSelectChannelNotificationMode(mode: ChannelNotificationMode) {
		if (channelNotificationSaving || channelNotificationMode === mode) return;
		actionError = null;
		try {
			const saved = await workspaces.setChannelNotificationMode(conversation.id, mode);
			showToast({
				message: `Notifications: ${channelNotificationModeLabel(saved)}.`,
				tone: 'info'
			});
		} catch (err) {
			actionError = describeChatError(err, 'Could not update channel notification mode.').message;
			announce(actionError, 'assertive');
		}
	}

	async function handleAdvanceVerificationBacklog() {
		if (channelVerificationAdvancing) return;
		actionError = null;
		try {
			const progress = await workspaces.advanceChannelVerificationBacklog(conversation.id, 10);
			if (progress?.fullyVerified) {
				showToast({ message: 'All channel member keys verified.', tone: 'success' });
			}
		} catch (err) {
			actionError = describeChatError(err, 'Could not advance key verification right now.').message;
		}
	}

	async function handleCleanupDormantLeaves() {
		if (cleaningDormant || dormantLeafCount === 0) return;
		cleaningDormant = true;
		actionError = null;
		try {
			const removed = await cleanupDormantChannelLeaves(conversation.id, 30);
			showToast({
				message:
					removed > 0
						? `Removed ${removed} dormant ${removed === 1 ? 'device' : 'devices'}.`
						: 'No dormant devices required removal.',
				tone: 'success'
			});
			await loadMembers(conversation.id);
		} catch (err) {
			actionError = describeChatError(err, 'Could not clean up dormant devices.').message;
			announce(actionError, 'assertive');
		} finally {
			cleaningDormant = false;
		}
	}

	$effect(() => {
		const convoId = conversation.id;
		const isGroup = conversation.isGroup;

		editingMetadata = false;
		metadataError = null;
		actionError = null;
		addMemberSelection = [];
		addMembersError = null;
		confirmNotice = null;
		selectedSuccessorDid = '';
		handoffPromotedDid = null;
		handoffPromotedName = null;

		if (confirmDialog?.open && !confirmBusy) {
			closeWithReset(confirmDialog);
		}
		if (reportDialog?.open && !reportBusy) {
			closeWithReset(reportDialog);
		}
		if (addMembersDialog?.open && !addingMembers) {
			closeWithReset(addMembersDialog);
		}

		if (open) {
			void refreshBlockedSet();
		}

		if (open && isGroup && convoId && !conversation.awaitingLeaf) {
			// These calls write back to the workspace store that `channelCtx` derives from, so
			// tracking what they read would re-run this effect on its own results forever.
			const loadChannelState = isChannel;
			untrack(() => {
				void loadMembers(convoId);
				if (!loadChannelState) return;
				void workspaces.loadChannelNotificationMode(
					convoId,
					channelCtx?.workspace.memberCount ?? conversation.members.length
				);
				void workspaces.refreshChannelVerificationProgress(convoId);
				void workspaces.refreshChannelEraState(convoId);
				void workspaces.refreshChannelAuthOutageState(convoId);
			});
		} else {
			loadMembersSeq += 1;
			members = [];
			resetPaginatedRosterState();
			membersLoading = false;
			membersError = null;
		}
	});

	// Resolve suspected DIDs if quarantine is active.
	$effect(() => {
		if (activeQuarantine && activeQuarantine.suspectedDids.length > 0) {
			profiles.resolveProfiles(activeQuarantine.suspectedDids);
		}
	});

	function memberSubtitle(member: GroupMember): string {
		const accountDid = stripDidFragment(member.did);
		const profile = accountDid ? $profiles.cache.get(accountDid) : undefined;
		const profileHandle = profile?.handle?.trim();
		const memberHandle = stripDidFragment(member.handle);
		let identityLabel = shortDid(accountDid || member.did);
		if (profileHandle && !profileHandle.startsWith('did:')) {
			identityLabel = profileHandle.startsWith('@') ? profileHandle : `@${profileHandle}`;
		} else if (memberHandle && !memberHandle.startsWith('did:')) {
			identityLabel = memberHandle.startsWith('@') ? memberHandle : `@${memberHandle}`;
		}

		const parts = [identityLabel];
		if (isPendingMember(member)) {
			parts.push('Pending');
		} else if (isActiveAdmin(member)) {
			parts.push('Admin');
		} else if (member.role === 'moderator') {
			parts.push('Moderator');
		}
		if (isSameAccountDid(member.did, myDid)) {
			parts.push('You');
		}
		return parts.join(' · ');
	}

	// Group metadata edit handlers
	let editToggleBtn = $state<HTMLButtonElement | null>(null);

	function startEditMetadata() {
		editName = conversation.displayName;
		editDescription = conversation.description ?? '';
		metadataError = null;
		editingMetadata = true;
		void focusAfterTick(() => editNameInput);
	}

	function cancelEditMetadata() {
		if (savingMetadata) return;
		editingMetadata = false;
		metadataError = null;
		void focusAfterTick(() => editToggleBtn);
	}

	async function handleSaveMetadata(event: SubmitEvent) {
		event.preventDefault();
		if (savingMetadata) return;

		const nextName = editName.trim();
		const nextDescription = editDescription.trim();
		if (!nextName) {
			metadataError = 'Enter a group name.';
			editNameInput?.focus();
			return;
		}

		const targetConvoId = conversation.id;
		savingMetadata = true;
		metadataError = null;
		try {
			await updateGroupMetadata(targetConvoId, nextName, nextDescription);
			conversations.updateConversation({
				...conversation,
				displayName: nextName,
				description: nextDescription || undefined
			});
			editingMetadata = false;
			showToast({ message: 'Group details updated.', tone: 'success' });
			void focusAfterTick(() => editToggleBtn);
		} catch (err) {
			console.warn('[catmos] Failed to update group details:', err);
			metadataError = describeChatError(err, 'Could not update group details.').message;
			announce(metadataError, 'assertive');
		} finally {
			savingMetadata = false;
		}
	}

	// Preference switches
	function handleStartGroupWithPeer() {
		if (conversation.isGroup || !otherDmDid || !onStartGroupWith) return;
		const bare = stripDidFragment(otherDmDid) || otherDmDid;
		const profile = $profiles.cache.get(bare);
		const rawHandle = profile?.handle?.trim();
		const normalizedHandle = rawHandle ? rawHandle.replace(/^@/, '') : bare;
		onStartGroupWith({
			did: bare,
			handle: normalizedHandle,
			displayName: profile?.displayName ?? (resolvedTitle !== dmHandle ? resolvedTitle : undefined),
			avatar: profile?.avatar ?? undefined
		});
	}

	function handleTogglePin() {
		const pinnedNow = togglePin(conversation.id);
		showToast({
			message: pinnedNow ? 'Conversation pinned.' : 'Conversation unpinned.',
			tone: 'info'
		});
	}

	function handleToggleMute() {
		const mutedNow = toggleMute(conversation.id);
		showToast({
			message: mutedNow ? 'Notifications muted.' : 'Notifications unmuted.',
			tone: 'info'
		});
	}

	async function handleCopyGroupId() {
		const value = securityGroupId;
		if (!value) return;
		try {
			if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
				await navigator.clipboard.writeText(value);
				showToast({ message: 'Group ID copied.', tone: 'success' });
				return;
			}
			throw new Error('Clipboard unavailable');
		} catch {
			showToast({ message: 'Could not copy group ID.', tone: 'error' });
		}
	}

	async function handleCopyQuarantineDiagnostics() {
		if (!activeQuarantine) return;
		const text = buildQuarantineDiagnosticsText(conversation.id, activeQuarantine);
		try {
			if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
				await navigator.clipboard.writeText(text);
				showToast({ message: 'Diagnostics copied.', tone: 'success' });
				announce('Diagnostics copied to clipboard');
				return;
			}
			throw new Error('Clipboard unavailable');
		} catch {
			showToast({ message: 'Could not copy diagnostics.', tone: 'error' });
		}
	}

	// Shared lazy popover for member overflow menu
	function clearMemberAnchor() {
		if (activeMemberAnchorEl) {
			activeMemberAnchorEl.style.removeProperty('anchor-name');
			activeMemberAnchorEl = null;
		}
	}

	function closeMemberMenu(restoreFocus = false) {
		suppressMemberFocusRestore = !restoreFocus;
		try {
			if (
				memberPopoverEl &&
				typeof memberPopoverEl.hidePopover === 'function' &&
				memberPopoverEl.matches(':popover-open')
			) {
				memberPopoverEl.hidePopover();
				return;
			}
		} catch {
			// Ignore if already closed
		}
		clearMemberAnchor();
		activeMemberMenu = null;
		suppressMemberFocusRestore = false;
	}

	async function openMemberMenu(
		member: GroupMember,
		displayName: string,
		memberIsAdmin: boolean,
		memberBlocked: boolean,
		triggerEl: HTMLElement | null
	) {
		if (!triggerEl) return;
		if (activeMemberMenu && activeMemberMenu.member.did === member.did) {
			closeMemberMenu(true);
			return;
		}
		clearMemberAnchor();
		activeMemberMenu = { member, displayName, memberIsAdmin, memberBlocked, triggerEl };
		suppressMemberFocusRestore = false;
		await tick();

		const el = memberPopoverEl;
		if (!el || typeof el.showPopover !== 'function') return;

		if (supportsAnchorPositioning()) {
			triggerEl.style.setProperty('anchor-name', ACTIVE_MEMBER_ANCHOR);
			activeMemberAnchorEl = triggerEl;
		}

		try {
			if (!el.matches(':popover-open')) {
				el.showPopover();
			}
		} catch {
			clearMemberAnchor();
			activeMemberMenu = null;
			return;
		}

		positionPopoverFallback(el, triggerEl, 'bottom-end');
		requestAnimationFrame(() => {
			memberPopoverEl?.querySelector<HTMLButtonElement>('button:not([disabled])')?.focus({
				preventScroll: true
			});
		});
	}

	function handleMemberMenuToggle(event: Event) {
		const toggleEvent = event as ToggleEvent;
		if (toggleEvent.newState !== 'closed') return;
		const triggerToRestore = activeMemberMenu?.triggerEl ?? null;
		const shouldRestore = !suppressMemberFocusRestore;
		clearMemberAnchor();
		activeMemberMenu = null;
		suppressMemberFocusRestore = false;
		if (
			shouldRestore &&
			triggerToRestore &&
			triggerToRestore.isConnected &&
			typeof document !== 'undefined' &&
			(document.activeElement === document.body ||
				document.activeElement === document.documentElement ||
				document.activeElement === null ||
				Boolean(memberPopoverEl?.contains(document.activeElement)))
		) {
			triggerToRestore.focus({ preventScroll: true });
		}
	}

	function hidePopoverById(popoverId: string) {
		if (popoverId === 'shared-member-menu') {
			closeMemberMenu(false);
			return;
		}
		const el = document.getElementById(popoverId) as HTMLElement | null;
		if (!el) return;
		try {
			if (typeof el.hidePopover === 'function' && el.matches(':popover-open')) {
				el.hidePopover();
			}
		} catch {
			// Ignore if already closed
		}
	}

	onDestroy(() => {
		clearMemberAnchor();
	});

	const canResetEncryption = $derived(
		activeQuarantine ? capabilities.manualQuarantineReset : capabilities.encryptionReset
	);

	// Confirmation dialog orchestration
	function openConfirm(confirm: PendingConfirm, popoverId?: string) {
		if (popoverId) {
			hidePopoverById(popoverId);
		}
		if ((confirm.kind === 'promote' || confirm.kind === 'demote') && !capabilities.roleManagement) {
			return;
		}
		if (confirm.kind === 'promote' && confirm.did) {
			const target = members.find((m) => isSameAccountDid(m.did, confirm.did));
			if (!target || !canPromoteMember(members, target, myDid)) {
				actionError =
					target && isPendingMember(target)
						? 'Pending members must join the group before they can be promoted to admin.'
						: 'Only active group admins can promote active members.';
				announce(actionError, 'assertive');
				return;
			}
		}
		if (confirm.kind === 'demote' && confirm.did) {
			const target = members.find((m) => isSameAccountDid(m.did, confirm.did));
			const check = target
				? canDemoteMember(members, target, myDid)
				: { allowed: false, reason: 'This member is no longer in the group.' };
			if (!check.allowed) {
				actionError = check.reason ?? 'This group must keep at least one active admin.';
				announce(actionError, 'assertive');
				return;
			}
		}
		if (confirm.kind === 'reset-encryption' && !canResetEncryption) {
			return;
		}
		if (confirm.kind === 'block' && confirm.did) {
			confirm = {
				...confirm,
				affectedCount: affectedConversationsFor(confirm.did).length
			};
		}
		handoffPromotedDid = null;
		handoffPromotedName = null;
		confirmNotice = null;
		if (confirm.kind === 'leave' && leaveHandoffState.needsHandoff) {
			const firstCandidate = leaveHandoffState.eligibleSuccessors[0];
			selectedSuccessorDid = firstCandidate
				? stripDidFragment(firstCandidate.did) || firstCandidate.did
				: '';
		} else {
			selectedSuccessorDid = '';
		}
		pendingConfirm = confirm;
		confirmError = null;
		if (confirmDialog && !confirmDialog.open) {
			confirmDialog.showModal();
		}
	}

	function cancelConfirm() {
		if (confirmBusy) return;
		confirmError = null;
		confirmNotice = null;
		closeWithReset(confirmDialog, 'cancel');
	}

	function handleConfirmDialogClose() {
		if (confirmDialog) {
			confirmDialog.returnValue = '';
		}
		if (!confirmBusy) {
			pendingConfirm = null;
			confirmError = null;
			confirmNotice = null;
			selectedSuccessorDid = '';
			handoffPromotedDid = null;
			handoffPromotedName = null;
		}
	}

	const confirmCopy = $derived.by(() => {
		const item = pendingConfirm;
		if (!item) {
			return {
				title: '',
				description: '',
				actionLabel: 'Confirm',
				danger: false
			};
		}
		switch (item.kind) {
			case 'promote':
				return {
					title: `Promote ${item.name} to admin?`,
					description: `${item.name} will be able to edit group details, add or remove members, and manage admin roles.`,
					actionLabel: 'Promote to admin',
					danger: false
				};
			case 'demote':
				return {
					title: `Demote ${item.name} to member?`,
					description: `${item.name} will stay in this group as a member and will no longer have admin permissions.`,
					actionLabel: 'Demote to member',
					danger: false
				};
			case 'remove':
				return {
					title: `Remove ${item.name}?`,
					description: `${item.name} will be removed from this group and will stop receiving new messages.`,
					actionLabel: 'Remove from group',
					danger: true
				};
			case 'block': {
				const count = item.affectedCount ?? 0;
				const description =
					count > 0
						? `You will leave ${count} shared conversation${count === 1 ? '' : 's'}. This cannot be undone, and unblocking later will not rejoin you.`
						: `You will no longer see each other's posts or receive messages from ${item.name}.`;
				return {
					title: `Block ${item.name}?`,
					description,
					actionLabel: 'Block user',
					danger: true
				};
			}
			case 'unblock':
				return {
					title: `Unblock ${item.name}?`,
					description: `Removes your Bluesky block record for ${item.name}. Conversations you previously left will not rejoin automatically.`,
					actionLabel: 'Unblock user',
					danger: false
				};
			case 'leave':
				if (handoffPromotedName) {
					return {
						title: 'Finish leaving this group?',
						description: `${handoffPromotedName} is now an admin. Retry leaving to exit the group without promoting anyone else.`,
						actionLabel: 'Retry leaving group',
						danger: true
					};
				}
				if (leaveHandoffState.needsHandoff) {
					if (!capabilities.roleManagement) {
						return {
							title: 'Promote another admin before leaving',
							description:
								'You are the only active admin in this group. Role management is not available in this browser build yet—promote another active member to admin on desktop before leaving.',
							actionLabel: 'Leave group',
							danger: true
						};
					}
					if (leaveHandoffState.hasOnlyPendingOthers) {
						return {
							title: 'Cannot leave this group yet',
							description:
								'You are the only active admin, and all other members are still pending. Wait for someone to join or remove pending invitations before leaving.',
							actionLabel: 'Leave group',
							danger: true
						};
					}
					return {
						title: 'Choose a new admin before leaving',
						description:
							'You are the only active admin in this group. Select an active member to promote to admin, then you will leave the group.',
						actionLabel: 'Promote and leave',
						danger: true
					};
				}
				return {
					title: conversation.isGroup ? 'Leave this group?' : 'Leave this conversation?',
					description: conversation.isGroup
						? 'You will stop receiving messages in this group. An admin will need to add you again to rejoin.'
						: 'You will leave this conversation and stop receiving new messages from it.',
					actionLabel: conversation.isGroup ? 'Leave group' : 'Leave conversation',
					danger: true
				};
			case 'reset-encryption':
				return {
					title: 'Reset secure session?',
					description:
						'Resetting starts a fresh secure session for everyone in this chat so messaging can resume. Your previous messages stay in your local history.',
					actionLabel: 'Reset session',
					danger: false
				};
		}
	});

	async function executeConfirm() {
		if (!pendingConfirm || confirmBusy) return;
		const { kind, did, name } = pendingConfirm;
		const targetConvoId = conversation.id;

		confirmBusy = true;
		confirmError = null;
		actionError = null;
		if (did) {
			processingDid = stripDidFragment(did) || did;
		}

		try {
			const targetDid = did ? stripDidFragment(did) || did : undefined;
			if (kind === 'promote' && targetDid) {
				if (!capabilities.roleManagement) {
					throw new Error('Role management is not available in this browser build yet.');
				}
				const target = members.find((m) => isSameAccountDid(m.did, targetDid));
				if (!target || !canPromoteMember(members, target, myDid)) {
					throw new Error('PendingParticipantRoleChangeForbidden');
				}
				await promoteMember(targetConvoId, targetDid);
				closeWithReset(confirmDialog, 'confirmed');
				await loadMembers(targetConvoId);
				showToast({ message: `${name} is now an admin.`, tone: 'success' });
			} else if (kind === 'demote' && targetDid) {
				if (!capabilities.roleManagement) {
					throw new Error('Role management is not available in this browser build yet.');
				}
				const target = members.find((m) => isSameAccountDid(m.did, targetDid));
				const check = target
					? canDemoteMember(members, target, myDid)
					: { allowed: false, reason: 'This member is no longer in the group.' };
				if (!check.allowed) {
					confirmError = check.reason ?? 'This group must keep at least one active admin.';
					actionError = confirmError;
					announce(confirmError, 'assertive');
					return;
				}
				await demoteMember(targetConvoId, targetDid);
				closeWithReset(confirmDialog, 'confirmed');
				await loadMembers(targetConvoId);
				showToast({ message: `${name} is now a member.`, tone: 'success' });
			} else if (kind === 'remove' && targetDid) {
				await removeGroupMember(targetConvoId, targetDid);
				closeWithReset(confirmDialog, 'confirmed');
				await loadMembers(targetConvoId);
				showToast({ message: `${name} was removed from the group.`, tone: 'info' });
			} else if (kind === 'block' && targetDid) {
				const leftIds = await blockAndLeave(targetDid);
				const nextBlocked = new Set(blockedSet);
				nextBlocked.add(targetDid);
				blockedSet = nextBlocked;
				closeWithReset(confirmDialog, 'confirmed');
				showToast({ message: `Blocked ${name}.`, tone: 'info' });
				if (leftIds.includes(targetConvoId)) {
					onLeftConversation?.(targetConvoId);
					onClose();
				} else if (conversation.isGroup) {
					await loadMembers(targetConvoId);
				}
			} else if (kind === 'unblock' && targetDid) {
				await unblockUser(targetDid);
				const nextBlocked = new Set(blockedSet);
				nextBlocked.delete(targetDid);
				blockedSet = nextBlocked;
				closeWithReset(confirmDialog, 'confirmed');
				showToast({ message: `Unblocked ${name}.`, tone: 'info' });
			} else if (kind === 'leave') {
				const needsPromoteStep = leaveHandoffState.needsHandoff && !handoffPromotedDid;
				if (needsPromoteStep) {
					if (!capabilities.roleManagement || leaveHandoffState.hasOnlyPendingOthers) {
						confirmError = 'Promote another active member to admin before leaving this group.';
						actionError = confirmError;
						announce(confirmError, 'assertive');
						return;
					}
					if (!selectedSuccessorDid) {
						confirmError = 'Select an active member to promote to admin before leaving.';
						actionError = confirmError;
						announce(confirmError, 'assertive');
						return;
					}
				}

				const successorDidForStep = needsPromoteStep ? selectedSuccessorDid : null;
				const successorLabel = successorDidForStep
					? resolveProfileName($profiles.cache, successorDidForStep)
					: handoffPromotedName;

				const outcome = await executeLeaveWithHandoff({
					conversationId: targetConvoId,
					successorDid: successorDidForStep,
					alreadyPromotedDid: handoffPromotedDid,
					promote: promoteMember,
					leave: (id) => conversations.leaveConversation(id),
					onPromoted: async () => {
						await loadMembers(targetConvoId);
					}
				});

				if (outcome.status === 'left') {
					closeWithReset(confirmDialog, 'confirmed');
					showToast({
						message:
							outcome.promotedDid && successorLabel
								? `Promoted ${successorLabel} to admin and left group.`
								: conversation.isGroup
									? 'Left group.'
									: 'Left conversation.',
						tone: 'info'
					});
					onLeftConversation?.(targetConvoId);
					onClose();
				} else if (outcome.status === 'promote_failed') {
					const resolvedMessage = describeChatError(
						outcome.error,
						'Could not promote the selected member to admin.'
					).message;
					confirmError = resolvedMessage;
					actionError = resolvedMessage;
					announce(resolvedMessage, 'assertive');
				} else if (outcome.status === 'leave_failed_after_promote') {
					const promotedName =
						successorLabel || resolveProfileName($profiles.cache, outcome.promotedDid);
					handoffPromotedDid = outcome.promotedDid;
					handoffPromotedName = promotedName;
					confirmNotice = `${promotedName} is now an admin. Retry leaving to exit without promoting anyone else.`;
					const resolvedMessage = describeChatError(
						outcome.error,
						'Could not finish leaving the group. You can retry leaving now.'
					).message;
					confirmError = resolvedMessage;
					actionError = resolvedMessage;
					announce(`${confirmNotice} ${resolvedMessage}`, 'assertive');
				} else {
					const resolvedMessage = describeChatError(
						outcome.error,
						'Could not leave the conversation.'
					).message;
					confirmError = resolvedMessage;
					actionError = resolvedMessage;
					announce(resolvedMessage, 'assertive');
				}
			} else if (kind === 'reset-encryption') {
				if (activeQuarantine) {
					await confirmManualReset(targetConvoId);
				} else {
					await resetGroup(targetConvoId, 'Manual encryption session reset');
				}
				closeWithReset(confirmDialog, 'confirmed');
				await quarantine.refresh(targetConvoId);
				showToast({
					message: 'Encryption session reset requested.',
					tone: 'success'
				});
			}
		} catch (err) {
			console.warn('[catmos] Inspector action failed:', err);
			const resolvedMessage = describeChatError(err, 'Action could not be completed.').message;
			confirmError = resolvedMessage;
			actionError = resolvedMessage;
			announce(resolvedMessage, 'assertive');
		} finally {
			confirmBusy = false;
			processingDid = null;
		}
	}

	// Report spam dialog
	function openReportSpam(did: string, name: string, popoverId?: string) {
		if (popoverId) {
			hidePopoverById(popoverId);
		}
		reportTarget = { did, name };
		reportReason = '';
		reportError = null;
		if (reportDialog && !reportDialog.open) {
			reportDialog.showModal();
		}
	}

	function cancelReportSpam() {
		if (reportBusy) return;
		reportError = null;
		closeWithReset(reportDialog, 'cancel');
	}

	function handleReportDialogClose() {
		if (reportDialog) {
			reportDialog.returnValue = '';
		}
		if (!reportBusy) {
			reportTarget = null;
			reportReason = '';
			reportError = null;
		}
	}

	async function submitReportSpam(event: SubmitEvent) {
		event.preventDefault();
		if (!reportTarget || reportBusy) return;

		const target = reportTarget;
		const targetConvoId = conversation.id;
		reportBusy = true;
		reportError = null;
		try {
			await reportSpam(targetConvoId, target.did, reportReason.trim() || undefined);
			closeWithReset(reportDialog, 'confirmed');
			showToast({ message: `Reported ${target.name} as spam.`, tone: 'success' });
		} catch (err) {
			console.warn('[catmos] Spam report failed:', err);
			reportError = describeChatError(err, 'Could not submit spam report.').message;
			announce(reportError, 'assertive');
		} finally {
			reportBusy = false;
		}
	}

	// Add members dialog
	function openAddMembersDialog() {
		addMemberSelection = [];
		addMembersError = null;
		if (addMembersDialog && !addMembersDialog.open) {
			addMembersDialog.showModal();
		}
	}

	function cancelAddMembers() {
		if (addingMembers) return;
		addMembersError = null;
		closeWithReset(addMembersDialog, 'cancel');
	}

	function handleAddMembersClose() {
		if (addMembersDialog) {
			addMembersDialog.returnValue = '';
		}
		if (!addingMembers) {
			addMemberSelection = [];
			addMembersError = null;
		}
	}

	async function handleAddMembersSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (addingMembers) return;

		const existingDids = new Set(existingMemberDids);
		const newDids = dedupeAccountDids(addMemberSelection.map((u) => u.did)).filter(
			(did) => !existingDids.has(did)
		);

		if (addMemberSelection.length === 0) {
			addMembersError = 'Select at least one person to add.';
			return;
		}
		if (newDids.length === 0) {
			addMembersError = 'Selected people are already in this group.';
			return;
		}

		const targetConvoId = conversation.id;
		addingMembers = true;
		addMembersError = null;
		actionError = null;
		try {
			await addGroupMembers(targetConvoId, newDids);
			closeWithReset(addMembersDialog, 'confirmed');
			await loadMembers(targetConvoId);
			showToast({
				message: `Added ${newDids.length} member${newDids.length === 1 ? '' : 's'}.`,
				tone: 'success'
			});
		} catch (err) {
			console.warn('[catmos] Adding group members failed:', err);
			const resolvedMessage = describeChatError(err, 'Could not add members.').message;
			addMembersError = resolvedMessage;
			actionError = resolvedMessage;
			announce(resolvedMessage, 'assertive');
		} finally {
			addingMembers = false;
		}
	}
</script>

{#snippet inspectorContent(isModal: boolean)}
	<div class="inspector-topbar">
		<span class="inspector-topbar-label">Conversation details</span>
		<button
			type="button"
			class="close-btn"
			aria-label="Close conversation details"
			onclick={onClose}
		>
			<Icon name="x" size={18} />
		</button>
	</div>

	<div class="inspector-scroll">
		<!-- Identity section -->
		<section class="inspector-section identity-section" aria-label="Identity">
			<div class="identity-header">
				<Avatar
					src={resolvedAvatar}
					name={resolvedTitle}
					id={conversation.isGroup ? conversation.id : (otherDmDid ?? conversation.id)}
					size={56}
					shape={conversation.isGroup ? 'squircle' : 'circle'}
				/>

				{#if !editingMetadata}
					<div class="identity-text">
						{#if isModal}
							<h1 class="identity-title">{resolvedTitle}</h1>
						{:else}
							<h2 class="identity-title">{resolvedTitle}</h2>
						{/if}

						{#if !conversation.isGroup && dmHandle && dmHandle !== resolvedTitle}
							<p class="identity-subtitle">{dmHandle}</p>
						{:else if conversation.isGroup && conversation.description}
							<p class="identity-subtitle">{conversation.description}</p>
						{/if}
					</div>

					{#if conversation.isGroup && isCurrentUserAdmin}
						<button
							bind:this={editToggleBtn}
							type="button"
							class="edit-toggle-btn"
							onclick={startEditMetadata}
						>
							<Icon name="edit" size={15} />
							<span>Edit</span>
						</button>
					{/if}
				{/if}
			</div>

			{#if editingMetadata && conversation.isGroup}
				<form class="metadata-form" onsubmit={handleSaveMetadata} novalidate>
					<div class="field-group">
						<label class="field-label" for="inspector-group-name">Group name</label>
						<input
							bind:this={editNameInput}
							id="inspector-group-name"
							class="field-input"
							type="text"
							maxlength="100"
							required
							aria-invalid={metadataError ? 'true' : 'false'}
							aria-describedby={metadataError ? 'inspector-group-name-error' : undefined}
							bind:value={editName}
							disabled={savingMetadata}
						/>
					</div>

					<div class="field-group">
						<label class="field-label" for="inspector-group-desc"> Description (optional) </label>
						<textarea
							id="inspector-group-desc"
							class="field-textarea"
							rows="3"
							maxlength="300"
							placeholder="What is this group about?"
							bind:value={editDescription}
							disabled={savingMetadata}></textarea>
					</div>

					<FieldError
						id="inspector-group-name-error"
						message={metadataError}
						class="inline-error"
					/>

					<div class="metadata-actions">
						<button
							type="button"
							class="catmos-btn-secondary btn-compact"
							onclick={cancelEditMetadata}
							disabled={savingMetadata}
						>
							Cancel
						</button>
						<button type="submit" class="catmos-btn-primary btn-compact" disabled={savingMetadata}>
							{savingMetadata ? 'Saving...' : 'Save'}
						</button>
					</div>
				</form>
			{/if}
		</section>

		<!-- Workspace Channel metadata section -->
		{#if channelCtx}
			<section
				class="inspector-section"
				aria-label="Workspace channel details"
				data-testid="inspector-workspace-section"
			>
				{#if isModal}
					<h2 class="section-heading">Workspace channel</h2>
				{:else}
					<h3 class="section-heading">Workspace channel</h3>
				{/if}

				<dl class="ws-inspector-dl">
					<dt>Workspace</dt>
					<dd>
						{channelCtx.workspace.displayName}
						<span class="ws-inspector-sub">@{channelCtx.workspace.handle.replace(/^@/, '')}</span>
					</dd>

					<dt>Host</dt>
					<dd>
						{hostBadgeLabel(channelCtx.workspace.hostOrigin)}
						{#if isByoHost(channelCtx.workspace.hostOrigin)}
							<span class="ws-inspector-pill">BYO</span>
						{/if}
					</dd>

					<dt>Visibility</dt>
					<dd>
						{isChannelRoleGated(channelCtx.channel)
							? 'Role-gated unlisted Space'
							: 'Workspace members'}
					</dd>

					<dt>Posting</dt>
					<dd>
						{channelCtx.channel.archived
							? 'Archived (read-only)'
							: postPolicyLabel(channelCtx.channel.postPolicy)}
					</dd>

					<dt>History</dt>
					<dd data-testid="inspector-channel-history-label">
						{channelHistoryVisibilityLabel(channelHistoryVisibility)}
					</dd>

					{#if channelEraState}
						<dt>Archive era</dt>
						<dd class="tabular-nums" data-testid="inspector-channel-era-state">
							Era {channelEraState.eraId} (epoch {channelEraState.openingEpoch})
						</dd>
					{/if}

					<dt>Binding</dt>
					<dd
						class:ws-binding-ok={channelCtx.bindingStatus.kind === 'verified'}
						class:ws-binding-warn={channelCtx.bindingStatus.kind !== 'verified'}
					>
						{bindingStatusLabel(channelCtx.bindingStatus.kind)}
					</dd>
				</dl>

				{#if isWorkspaceChannelAdmin}
					<div
						class="channel-notif-block ws-history-block"
						role="radiogroup"
						aria-label="Channel history visibility"
						data-testid="inspector-channel-history-picker"
					>
						<div class="channel-notif-header">
							<span class="pref-label">
								<Icon name="clock" size={15} />
								<span>History visibility</span>
							</span>
						</div>
						<div class="channel-notif-segmented">
							{#each [{ value: 'shared', label: 'Shared' }, { value: 'rollingDays', label: 'Rolling' }, { value: 'fromJoin', label: 'From join' }] as opt (opt.value)}
								<button
									type="button"
									role="radio"
									aria-checked={channelHistoryVisibility.mode === opt.value}
									class="channel-notif-option"
									class:is-active={channelHistoryVisibility.mode === opt.value}
									disabled={channelHistorySaving}
									data-testid={`channel-history-opt-${opt.value}`}
									onclick={() =>
										handleSelectChannelHistoryVisibility(opt.value as ChannelHistoryVisibilityMode)}
								>
									{opt.label}
								</button>
							{/each}
						</div>
						{#if channelHistoryVisibility.mode === 'rollingDays'}
							<div class="ws-rolling-days-row">
								<label for="inspector-rolling-days" class="ws-inspector-sub">Window (days)</label>
								<input
									id="inspector-rolling-days"
									type="number"
									min="1"
									max="3650"
									step="1"
									class="catmos-input ws-rolling-days-input"
									bind:value={rollingDaysDraft}
									disabled={channelHistorySaving}
									data-testid="inspector-channel-rolling-days-input"
								/>
								<button
									type="button"
									class="catmos-btn-secondary btn-compact"
									disabled={channelHistorySaving}
									data-testid="inspector-channel-rolling-days-apply"
									onclick={() =>
										handleSelectChannelHistoryVisibility('rollingDays', rollingDaysDraft)}
								>
									Apply
								</button>
							</div>
						{/if}
					</div>

					<div class="ws-admin-actions">
						<button
							type="button"
							class="catmos-btn-secondary ws-reconcile-inspector-btn"
							disabled={rollingEraBusy}
							data-testid="inspector-era-roll-btn"
							onclick={handleRollChannelEra}
						>
							<Icon name="refresh" size={14} />
							<span>{rollingEraBusy ? 'Rolling era…' : 'Roll archive era'}</span>
						</button>

						<button
							type="button"
							class="catmos-btn-secondary ws-reconcile-inspector-btn"
							disabled={bindingWorkspaceBusy}
							data-testid="inspector-set-workspace-binding-btn"
							onclick={handleSetWorkspaceBinding}
						>
							<Icon name="shield" size={14} />
							<span>
								{bindingWorkspaceBusy ? 'Registering binding…' : 'Verify workspace binding'}
							</span>
						</button>

						{#if channelHasLegacyInviteSecret}
							<button
								type="button"
								class="catmos-btn-secondary ws-reconcile-inspector-btn"
								disabled={strippingInviteBusy}
								data-testid="inspector-strip-invite-secret-btn"
								onclick={handleStripChannelInviteSecret}
							>
								<Icon name="lock" size={14} />
								<span>
									{strippingInviteBusy ? 'Migrating…' : 'Migrate to delegation-token access'}
								</span>
							</button>
						{/if}
					</div>
				{/if}

				{#if channelHasDrift}
					<button
						type="button"
						class="catmos-btn-primary ws-reconcile-inspector-btn"
						disabled={channelReconciling}
						onclick={handleInspectorReconcile}
					>
						<Icon name="refresh" size={14} />
						<span>{channelReconciling ? 'Reconciling…' : 'Reconcile channel roster'}</span>
					</button>
				{/if}
			</section>
		{/if}

		<!-- Preferences section -->
		<section class="inspector-section" aria-label="Conversation preferences">
			{#if isModal}
				<h2 class="section-heading">Preferences</h2>
			{:else}
				<h3 class="section-heading">Preferences</h3>
			{/if}

			<div class="pref-list">
				<label class="pref-row" for="inspector-pin-switch">
					<span class="pref-label">
						<Icon name="pin" size={16} />
						<span>Pin conversation</span>
					</span>
					<input
						id="inspector-pin-switch"
						type="checkbox"
						role="switch"
						class="catmos-switch"
						use:applySwitchAttr
						checked={isConvoPinned}
						onchange={handleTogglePin}
					/>
				</label>

				{#if isChannel}
					<div
						class="channel-notif-block"
						role="radiogroup"
						aria-label="Channel notification mode"
						data-testid="inspector-channel-notification-picker"
					>
						<div class="channel-notif-header">
							<span class="pref-label">
								<Icon name={channelNotificationMode === 'muted' ? 'bell-off' : 'bell'} size={16} />
								<span>Channel notifications</span>
							</span>
							{#if isLargeChannel}
								<span class="channel-notif-hint" data-testid="channel-notif-large-hint">
									Default: Mentions ({CHANNEL_MENTIONS_DEFAULT_THRESHOLD}+ members)
								</span>
							{/if}
						</div>
						<div class="channel-notif-segmented">
							{#each [{ value: 'all', label: 'All' }, { value: 'mentions', label: 'Mentions' }, { value: 'muted', label: 'Muted' }] as opt (opt.value)}
								<button
									type="button"
									role="radio"
									aria-checked={channelNotificationMode === opt.value}
									class="channel-notif-option"
									class:is-active={channelNotificationMode === opt.value}
									disabled={channelNotificationSaving}
									data-testid={`channel-notif-opt-${opt.value}`}
									onclick={() =>
										handleSelectChannelNotificationMode(opt.value as ChannelNotificationMode)}
								>
									{opt.label}
								</button>
							{/each}
						</div>
					</div>
				{:else}
					<label class="pref-row" for="inspector-mute-switch">
						<span class="pref-label">
							<Icon name={isConvoMuted ? 'bell-off' : 'bell'} size={16} />
							<span>Mute notifications</span>
						</span>
						<input
							id="inspector-mute-switch"
							type="checkbox"
							role="switch"
							class="catmos-switch"
							use:applySwitchAttr
							checked={isConvoMuted}
							onchange={handleToggleMute}
						/>
					</label>
				{/if}

				{#if !conversation.isGroup && otherDmDid && onStartGroupWith}
					<button
						type="button"
						class="start-group-btn"
						data-testid="start-group-with-peer-btn"
						onclick={handleStartGroupWithPeer}
					>
						<Icon name="users" size={16} />
						<span>Start group with {dmHandle ?? resolvedTitle}...</span>
					</button>
				{/if}
			</div>
		</section>

		<!-- Group Invite Links & Join Requests (Group admins only, Spec §7.4) -->
		{#if conversation.isGroup && isCurrentUserAdmin && capabilities.inviteLinks}
			<GroupInviteSettings
				{conversation}
				{isModal}
				isAdmin={isCurrentUserAdmin}
				{focusSection}
				onMembersChanged={() => loadMembers(conversation.id)}
			/>
		{/if}

		<!-- Encryption and security section -->
		<section class="inspector-section" aria-label="Encryption and security">
			{#if isModal}
				<h2 class="section-heading">Encryption and security</h2>
			{:else}
				<h3 class="section-heading">Encryption and security</h3>
			{/if}

			<div class="encryption-status">
				<span class="shield-icon" aria-hidden="true">
					<Icon name="shield-filled" size={16} />
				</span>
				<span>End-to-end encrypted with MLS</span>
			</div>

			{#if isChannel && channelVerificationProgress}
				<div
					class="d1-verification-card"
					class:is-verifying={verificationPresentation.tone === 'verifying'}
					class:is-warning={verificationPresentation.tone === 'warning'}
					role="status"
					data-testid="inspector-d1-verification-badge"
				>
					<div class="d1-verification-top">
						<span class="d1-verification-pill">
							<Icon
								name={verificationPresentation.tone === 'warning'
									? 'shield-alert'
									: verificationPresentation.tone === 'verified'
										? 'check'
										: 'shield'}
								size={13}
							/>
							<span>{verificationPresentation.label}</span>
						</span>
						{#if verificationPresentation.tone === 'verifying'}
							<button
								type="button"
								class="d1-verify-step-btn"
								disabled={channelVerificationAdvancing}
								data-testid="inspector-d1-advance-btn"
								onclick={handleAdvanceVerificationBacklog}
							>
								{channelVerificationAdvancing ? 'Verifying…' : 'Verify now'}
							</button>
						{/if}
					</div>
					<p class="d1-verification-detail">{verificationPresentation.detail}</p>
					{#if channelVerificationProgress.quarantinedLeafIdentities.length > 0}
						<ul class="d1-quarantined-list" role="list">
							{#each channelVerificationProgress.quarantinedLeafIdentities as identity (identity)}
								<li><code class="mono">{identity}</code></li>
							{/each}
						</ul>
					{/if}
				</div>
			{/if}

			{#if activeQuarantine}
				<div class="quarantine-note">
					<span class="quarantine-note-icon" aria-hidden="true">
						<Icon name="shield-alert" size={16} />
					</span>
					<div class="quarantine-note-copy">
						<p class="quarantine-note-title">Conversation paused</p>
						<p class="quarantine-note-text">
							{quarantineReasonCopy(activeQuarantine.reasonTag)}
						</p>
					</div>
				</div>
			{/if}

			<details class="security-details">
				<summary class="security-summary">
					<Icon name="chevron-right" size={14} class="details-chevron" />
					<span>Security details</span>
				</summary>
				<div class="security-details-body">
					<dl class="security-dl">
						<dt>Group ID</dt>
						<dd class="group-id-cell">
							<code class="mono">{securityGroupId}</code>
							<button
								type="button"
								class="copy-btn"
								onclick={handleCopyGroupId}
								aria-label="Copy group ID"
							>
								<Icon name="copy" size={14} />
								<span>Copy</span>
							</button>
						</dd>

						<dt>Members</dt>
						<dd class="tabular-nums">{effectiveMemberCount}</dd>

						{#if activeQuarantine}
							<dt>Chat status</dt>
							<dd>Paused</dd>

							<dt>Paused since</dt>
							<dd class="tabular-nums">
								{formatQuarantineSince(activeQuarantine.sinceMs)}
							</dd>

							<dt>Affected participants</dt>
							<dd>
								{#if affectedParticipants.length === 0}
									<span class="muted-note">
										No specific participant identified. This is usually caused by a temporary
										connection or app issue.
									</span>
								{:else}
									<ul class="suspected-dids" role="list">
										{#each affectedParticipants as participant (participant.key)}
											<li class="affected-participant">
												<span class="affected-participant-name">{participant.name}</span>
												{#if participant.handle}
													<span class="affected-participant-handle">{participant.handle}</span>
												{/if}
											</li>
										{/each}
									</ul>
								{/if}
							</dd>
						{/if}
					</dl>

					{#if activeQuarantine}
						<details class="diagnostics-details">
							<summary class="diagnostics-summary">
								<Icon name="chevron-right" size={13} class="details-chevron" />
								<span>Advanced diagnostics</span>
							</summary>
							<div class="diagnostics-body">
								<dl class="security-dl">
									<dt>Diagnostic tag</dt>
									<dd><code class="mono">{activeQuarantine.reasonTag}</code></dd>
									<dt>Device IDs</dt>
									<dd>
										{#if activeQuarantine.suspectedDids.length === 0}
											<span class="muted-note">None recorded</span>
										{:else}
											<ul class="suspected-dids" role="list">
												{#each activeQuarantine.suspectedDids as did (did)}
													<li><code class="mono">{did}</code></li>
												{/each}
											</ul>
										{/if}
									</dd>
								</dl>
								<button
									type="button"
									class="copy-btn"
									onclick={handleCopyQuarantineDiagnostics}
									aria-label="Copy diagnostics"
								>
									<Icon name="copy" size={14} />
									<span>Copy diagnostics</span>
								</button>
							</div>
						</details>
					{/if}

					{#if canResetEncryption}
						<button
							type="button"
							class="catmos-btn-secondary btn-compact reset-session-btn"
							onclick={() =>
								openConfirm({
									kind: 'reset-encryption',
									name: resolvedTitle
								})}
						>
							<Icon name="refresh" size={15} />
							<span>Reset secure session</span>
						</button>
					{/if}
				</div>
			</details>
		</section>

		<!-- Members section (Groups only) -->
		{#if conversation.isGroup}
			<section class="inspector-section" aria-label="Group members">
				<div class="section-header-row">
					<div class="section-heading-stack">
						{#if isModal}
							<h2 class="section-heading tabular-nums">
								Members ({effectiveMemberCount})
							</h2>
						{:else}
							<h3 class="section-heading tabular-nums">
								Members ({effectiveMemberCount})
							</h3>
						{/if}
						{#if rosterTotalLeafCount !== null}
							<span class="members-leaf-summary tabular-nums" data-testid="inspector-leaf-count">
								{rosterTotalLeafCount}
								{rosterTotalLeafCount === 1 ? 'device' : 'devices'}
							</span>
						{/if}
					</div>

					<div class="section-header-actions">
						{#if isChannel && canManageDormantLeaves && dormantLeafCount > 0}
							<button
								type="button"
								class="dormant-cleanup-btn"
								disabled={cleaningDormant}
								data-testid="inspector-cleanup-dormant-btn"
								onclick={handleCleanupDormantLeaves}
							>
								<span>
									{cleaningDormant ? 'Cleaning…' : `Clean ${dormantLeafCount} dormant`}
								</span>
							</button>
						{/if}
						{#if isCurrentUserAdmin}
							<button type="button" class="add-members-btn" onclick={openAddMembersDialog}>
								<Icon name="user-plus" size={15} />
								<span>Add members</span>
							</button>
						{/if}
					</div>
				</div>

				{#if membersLoading && members.length === 0}
					<div class="members-status">
						<progress class="catmos-progress" aria-label="Loading members"></progress>
						<span>Loading members...</span>
					</div>
				{:else if membersError}
					<div class="members-error" role="alert">
						<p>{membersError}</p>
						<button
							type="button"
							class="catmos-btn-secondary btn-compact"
							onclick={() => loadMembers(conversation.id)}
						>
							Try again
						</button>
					</div>
				{:else}
					<ul class="member-list" role="list">
						{#each members as member (member.did)}
							{@const accountDid = stripDidFragment(member.did)}
							{@const profile = accountDid ? $profiles.cache.get(accountDid) : undefined}
							{@const displayName = resolveProfileName($profiles.cache, member.did)}
							{@const subtitle = memberSubtitle(member)}
							{@const memberIsAdmin = isActiveAdmin(member)}
							{@const isSelf = isSameAccountDid(member.did, myDid)}
							{@const memberBlocked = blockedSet.has(accountDid || member.did)}
							<li class="member-row">
								<Avatar
									src={profile?.avatar ?? null}
									name={displayName}
									id={accountDid || member.did}
									size={36}
									shape="circle"
								/>
								<div class="member-info">
									<div class="member-name-row">
										<span class="member-name">{displayName}</span>
										{#if dormantAccountDids.has(accountDid || member.did)}
											<span
												class="member-dormant-badge"
												title="One or more devices inactive for 60+ days"
												data-testid="member-dormant-badge"
											>
												Dormant
											</span>
										{/if}
									</div>
									<span class="member-subtitle">{subtitle}</span>
								</div>

								{#if isSameAccountDid(processingDid, member.did)}
									<progress
										class="catmos-progress member-spinner"
										aria-label={`Updating ${displayName}`}
									></progress>
								{:else if !isSelf}
									<button
										type="button"
										class="member-more-btn"
										aria-haspopup="menu"
										aria-expanded={activeMemberMenu?.member.did === member.did ? 'true' : 'false'}
										aria-label={`Actions for ${displayName}`}
										onclick={(e) =>
											void openMemberMenu(
												member,
												displayName,
												memberIsAdmin,
												memberBlocked,
												e.currentTarget as HTMLElement
											)}
									>
										<Icon name="more-horizontal" size={18} />
									</button>
								{/if}
							</li>
						{/each}
					</ul>
					{#if rosterNextCursor}
						<button
							type="button"
							class="catmos-btn-secondary btn-compact load-more-members-btn"
							disabled={rosterLoadingMore}
							data-testid="inspector-load-more-members-btn"
							onclick={() => void loadMoreMembers()}
						>
							{rosterLoadingMore
								? 'Loading more members…'
								: `Load more members (${members.length} of ${effectiveMemberCount})`}
						</button>
					{/if}
				{/if}
			</section>
		{/if}

		<!-- Safety and danger actions (works for both DMs and Groups) -->
		<section class="inspector-section danger-section" aria-label="Safety and danger actions">
			{#if isModal}
				<h2 class="section-heading">Safety</h2>
			{:else}
				<h3 class="section-heading">Safety</h3>
			{/if}

			{#if actionError}
				<div class="action-error-banner">
					<p class="member-action-error" role="alert">{actionError}</p>
					<button
						type="button"
						class="dismiss-error-btn"
						aria-label="Dismiss error"
						onclick={() => {
							actionError = null;
						}}
					>
						<Icon name="x" size={14} />
					</button>
				</div>
			{/if}

			<div class="danger-actions">
				{#if !conversation.isGroup && otherDmDid}
					{@const dmPeerBlocked = blockedSet.has(stripDidFragment(otherDmDid) || otherDmDid)}
					<button
						type="button"
						class="danger-row-btn"
						onclick={() =>
							openConfirm({
								kind: dmPeerBlocked ? 'unblock' : 'block',
								did: otherDmDid,
								name: resolvedTitle
							})}
					>
						<Icon name="ban" size={16} />
						<span class="danger-row-label">
							{dmPeerBlocked ? `Unblock ${resolvedTitle}` : `Block ${resolvedTitle}`}
						</span>
					</button>

					<button
						type="button"
						class="danger-row-btn"
						onclick={() => openReportSpam(otherDmDid, resolvedTitle)}
					>
						<Icon name="flag" size={16} />
						<span class="danger-row-label">Report spam</span>
					</button>
				{/if}

				<button
					type="button"
					class="danger-row-btn"
					onclick={() =>
						openConfirm({
							kind: 'leave',
							name: resolvedTitle
						})}
				>
					<Icon name="log-out" size={16} />
					<span class="danger-row-label">
						{conversation.isGroup ? 'Leave group' : 'Leave conversation'}
					</span>
				</button>
			</div>
		</section>
	</div>
{/snippet}

{#if isDesktop}
	{#if open}
		<aside class="inspector" aria-label="Conversation details">
			{@render inspectorContent(false)}
		</aside>
	{/if}
{:else if open}
	<dialog
		bind:this={drawerDialog}
		class="catmos-dialog catmos-dialog--drawer inspector-drawer"
		aria-label="Conversation details"
		closedby="any"
		use:useDialogLightDismiss
		onclose={handleDrawerClose}
	>
		{@render inspectorContent(true)}
	</dialog>
{/if}

{#if activeMemberMenu}
	{@const activeMember = activeMemberMenu.member}
	{@const activeDisplayName = activeMemberMenu.displayName}
	{@const activeIsPending = isPendingMember(activeMember)}
	{@const activeIsAdmin = activeMemberMenu.memberIsAdmin}
	{@const activeBlocked = activeMemberMenu.memberBlocked}
	<div
		bind:this={memberPopoverEl}
		popover="auto"
		class="catmos-popover member-popover"
		aria-label={`Actions for ${activeDisplayName}`}
		data-anchored="true"
		data-placement="bottom-end"
		style={`position-anchor: ${ACTIVE_MEMBER_ANCHOR};`}
		use:useRovingMenu={{ role: 'menu', orientation: 'vertical' }}
		ontoggle={handleMemberMenuToggle}
	>
		{#if isCurrentUserAdmin}
			{#if capabilities.roleManagement && !activeIsPending}
				{#if activeIsAdmin}
					<button
						type="button"
						class="menu-item"
						onclick={() =>
							openConfirm(
								{
									kind: 'demote',
									did: activeMember.did,
									name: activeDisplayName
								},
								'shared-member-menu'
							)}
					>
						<Icon name="user" size={16} />
						<span>Demote to member</span>
					</button>
				{:else}
					<button
						type="button"
						class="menu-item"
						onclick={() =>
							openConfirm(
								{
									kind: 'promote',
									did: activeMember.did,
									name: activeDisplayName
								},
								'shared-member-menu'
							)}
					>
						<Icon name="shield" size={16} />
						<span>Promote to admin</span>
					</button>
				{/if}
			{/if}
			<button
				type="button"
				class="menu-item menu-item--danger"
				onclick={() =>
					openConfirm(
						{
							kind: 'remove',
							did: activeMember.did,
							name: activeDisplayName
						},
						'shared-member-menu'
					)}
			>
				<Icon name="x" size={16} />
				<span>Remove from group</span>
			</button>
		{/if}
		<button
			type="button"
			class="menu-item"
			class:menu-item--danger={!activeBlocked}
			onclick={() =>
				openConfirm(
					{
						kind: activeBlocked ? 'unblock' : 'block',
						did: activeMember.did,
						name: activeDisplayName
					},
					'shared-member-menu'
				)}
		>
			<Icon name="ban" size={16} />
			<span>{activeBlocked ? 'Unblock user' : 'Block user'}</span>
		</button>
		<button
			type="button"
			class="menu-item menu-item--danger"
			onclick={() => openReportSpam(activeMember.did, activeDisplayName, 'shared-member-menu')}
		>
			<Icon name="flag" size={16} />
			<span>Report spam</span>
		</button>
	</div>
{/if}

<!-- Shared confirmation dialog for destructive and security actions -->
<dialog
	bind:this={confirmDialog}
	class="catmos-dialog modal-dialog"
	aria-labelledby="inspector-confirm-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleConfirmDialogClose}
>
	<div class="modal-inner">
		<h1 id="inspector-confirm-title" class="modal-title">{confirmCopy.title}</h1>
		<p class="modal-description">{confirmCopy.description}</p>

		{#if pendingConfirm?.kind === 'leave' && leaveHandoffState.needsHandoff && !handoffPromotedDid && capabilities.roleManagement && leaveHandoffState.eligibleSuccessors.length > 0}
			<div class="field-group">
				<label class="field-label" for="inspector-leave-successor">New group admin</label>
				<select
					id="inspector-leave-successor"
					class="field-select"
					data-testid="leave-successor-select"
					bind:value={selectedSuccessorDid}
					disabled={confirmBusy}
				>
					{#each leaveHandoffState.eligibleSuccessors as candidate (candidate.did)}
						{@const candidateDid = stripDidFragment(candidate.did) || candidate.did}
						{@const candidateName = resolveProfileName($profiles.cache, candidate.did)}
						<option value={candidateDid}>{candidateName}</option>
					{/each}
				</select>
			</div>
		{/if}

		{#if confirmNotice}
			<div class="modal-notice" role="status">
				<Icon name="shield" size={16} />
				<span>{confirmNotice}</span>
			</div>
		{/if}

		{#if confirmBusy}
			<div class="modal-busy">
				<progress class="catmos-progress" aria-label="Working"></progress>
				<span>Working...</span>
			</div>
		{/if}

		{#if confirmError}
			<div class="modal-error" role="alert">
				<Icon name="alert-triangle" size={16} />
				<span>{confirmError}</span>
			</div>
		{/if}

		<div class="modal-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				use:useDialogSafeAutofocus
				disabled={confirmBusy}
				onclick={cancelConfirm}
			>
				Cancel
			</button>
			<button
				type="button"
				class={confirmCopy.danger ? 'catmos-btn-danger' : 'catmos-btn-primary'}
				disabled={confirmBusy ||
					((pendingConfirm?.kind === 'promote' || pendingConfirm?.kind === 'demote') &&
						!capabilities.roleManagement) ||
					(pendingConfirm?.kind === 'leave' &&
						leaveHandoffState.needsHandoff &&
						!handoffPromotedDid &&
						(leaveHandoffState.hasOnlyPendingOthers ||
							!capabilities.roleManagement ||
							!selectedSuccessorDid))}
				onclick={executeConfirm}
			>
				{confirmBusy ? 'Working...' : confirmCopy.actionLabel}
			</button>
		</div>
	</div>
</dialog>

<!-- Report spam dialog -->
<dialog
	bind:this={reportDialog}
	class="catmos-dialog modal-dialog"
	aria-labelledby="inspector-report-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleReportDialogClose}
>
	<form class="modal-inner" onsubmit={submitReportSpam}>
		<h1 id="inspector-report-title" class="modal-title">Report spam</h1>
		<p class="modal-description">
			Report <strong>{reportTarget?.name ?? 'this account'}</strong> for spam in this conversation.
		</p>

		<div class="field-group">
			<label class="field-label" for="inspector-report-reason">Reason (optional)</label>
			<textarea
				id="inspector-report-reason"
				class="field-textarea"
				rows="3"
				maxlength="1000"
				placeholder="Describe why you are reporting this account..."
				bind:value={reportReason}
				disabled={reportBusy}></textarea>
		</div>

		{#if reportError}
			<div class="modal-error" role="alert">
				<Icon name="alert-triangle" size={16} />
				<span>{reportError}</span>
			</div>
		{/if}

		<div class="modal-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				use:useDialogSafeAutofocus
				disabled={reportBusy}
				onclick={cancelReportSpam}
			>
				Cancel
			</button>
			<button type="submit" class="catmos-btn-danger" disabled={reportBusy}>
				{reportBusy ? 'Submitting...' : 'Submit report'}
			</button>
		</div>
	</form>
</dialog>

<!-- Add members dialog (Group admins) -->
<dialog
	bind:this={addMembersDialog}
	class="catmos-dialog modal-dialog add-members-dialog"
	aria-labelledby="inspector-add-members-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleAddMembersClose}
>
	<form class="modal-inner" onsubmit={handleAddMembersSubmit}>
		<div class="modal-header">
			<h1 id="inspector-add-members-title" class="modal-title">Add members</h1>
			<button
				type="button"
				class="close-btn"
				aria-label="Close add members"
				disabled={addingMembers}
				onclick={cancelAddMembers}
			>
				<Icon name="x" size={18} />
			</button>
		</div>

		<p class="modal-description">Search Bluesky accounts to add to this encrypted group.</p>

		<div class="field-group">
			<label class="field-label" for="inspector-add-members-search">Members to add</label>
			<UserSearch
				bind:selected={addMemberSelection}
				inputId="inspector-add-members-search"
				excludeDids={existingMemberDids}
				invalid={Boolean(addMembersError)}
				describedBy={addMembersError ? 'inspector-add-members-error' : undefined}
			/>
		</div>

		<FieldError
			id="inspector-add-members-error"
			message={addMembersError}
			class="modal-error"
			showIcon={true}
		/>

		<div class="modal-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				use:useDialogSafeAutofocus
				disabled={addingMembers}
				onclick={cancelAddMembers}
			>
				Cancel
			</button>
			<button type="submit" class="catmos-btn-primary" disabled={addingMembers}>
				{addingMembers ? 'Adding...' : 'Add members'}
			</button>
		</div>
	</form>
</dialog>

<style>
	.inspector {
		inline-size: var(--inspector-width);
		flex-shrink: 0;
		background: var(--bg-sidebar);
		border-inline-start: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		min-block-size: 0;
		overflow: hidden;
	}

	.inspector-drawer {
		background: var(--bg-sidebar);
	}

	.inspector-topbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		min-block-size: var(--header-height);
		padding-inline: var(--space-4);
		border-block-end: 1px solid var(--border);
		flex-shrink: 0;
	}

	.inspector-topbar-label {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
	}

	.close-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.close-btn:hover:not(:disabled) {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.inspector-scroll {
		flex: 1;
		min-block-size: 0;
		overflow-y: auto;
		overscroll-behavior: contain;
		padding-block-end: max(var(--space-6), env(safe-area-inset-bottom, 0px));
	}

	.inspector-section {
		padding-block: var(--space-4);
		padding-inline: var(--space-4);
		border-block-end: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.inspector-section:last-child {
		border-block-end: none;
	}

	.section-heading {
		font-size: var(--text-sm);
		font-weight: 650;
		color: var(--text-secondary);
		line-height: 1.35;
	}

	.section-header-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	/* Identity */
	.identity-header {
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		gap: var(--space-2);
	}

	.identity-text {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-fine);
		max-inline-size: 100%;
	}

	.identity-title {
		font-size: var(--text-heading);
		font-weight: 650;
		line-height: 1.3;
		letter-spacing: -0.015em;
		color: var(--text-primary);
		word-break: break-word;
		text-wrap: balance;
	}

	.identity-subtitle {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		line-height: 1.4;
		max-inline-size: 36ch;
		word-break: break-word;
	}

	.edit-toggle-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-1);
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-1);
		border-radius: var(--radius-full);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-primary);
		font-size: var(--text-sm);
		font-weight: 600;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.edit-toggle-btn:hover {
		background: var(--bg-hover);
		border-color: var(--border-strong);
	}

	.metadata-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.field-group {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.field-label {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-secondary);
	}

	.field-input,
	.field-textarea {
		inline-size: 100%;
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
		border-radius: var(--radius-sm);
		border: 1px solid var(--border-input);
		background: var(--bg-input);
		color: var(--text-primary);
		font-size: var(--text-body);
		line-height: 1.45;
		transition: border-color var(--dur-fast) var(--ease-out);
	}

	.field-input {
		min-block-size: max(2.5rem, var(--touch-min));
	}

	.field-textarea {
		resize: vertical;
		min-block-size: 4.75rem;
	}

	.field-input:focus-visible,
	.field-textarea:focus-visible {
		border-color: var(--focus-ring);
	}

	.field-input:disabled,
	.field-textarea:disabled {
		opacity: 0.6;
	}

	.metadata-form :global(.inline-error) {
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.metadata-actions {
		display: flex;
		justify-content: flex-end;
		gap: var(--space-2);
	}

	.btn-compact {
		min-block-size: max(2.125rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-1);
		font-size: var(--text-sm);
	}

	/* Preferences */
	.pref-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.pref-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		min-block-size: max(2.5rem, var(--touch-min));
		padding-inline: var(--space-2);
		padding-block: var(--space-1);
		border-radius: var(--radius-sm);
		cursor: pointer;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.pref-row:hover {
		background: var(--bg-hover);
	}

	.pref-label {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-body);
		color: var(--text-primary);
		min-inline-size: 0;
	}

	.start-group-btn {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		min-block-size: max(2.5rem, var(--touch-min));
		padding-inline: var(--space-2);
		padding-block: var(--space-1);
		margin-block-start: var(--space-1);
		border-radius: var(--radius-sm);
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-link);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.start-group-btn:hover {
		background: var(--bg-hover);
	}

	/* Encryption & security */
	.encryption-status {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
	}

	.shield-icon {
		display: inline-flex;
		align-items: center;
		color: var(--shield);
		flex-shrink: 0;
	}

	.quarantine-note {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--warning-bg);
		border-inline-start: 3px solid var(--warning-border);
	}

	.quarantine-note-icon {
		color: var(--warning-text);
		padding-block-start: 0.125rem;
		flex-shrink: 0;
	}

	.quarantine-note-copy {
		display: flex;
		flex-direction: column;
		gap: var(--space-fine);
		min-inline-size: 0;
	}

	.quarantine-note-title {
		font-size: var(--text-sm);
		font-weight: 650;
		color: var(--warning-text);
	}

	.quarantine-note-text {
		font-size: var(--text-sm);
		color: var(--text-primary);
		line-height: 1.4;
	}

	.security-details {
		display: flex;
		flex-direction: column;
	}

	.security-summary {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(2rem, var(--touch-min));
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-link);
		cursor: pointer;
		list-style: none;
	}

	.security-summary::-webkit-details-marker {
		display: none;
	}

	.security-summary :global(.details-chevron) {
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.security-details[open] > .security-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.security-summary:hover {
		text-decoration: underline;
	}

	.security-details-body {
		margin-block-start: var(--space-2);
		padding-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.security-dl {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		font-size: var(--text-sm);
	}

	.security-dl dt {
		font-weight: 600;
		color: var(--text-secondary);
	}

	.security-dl dd {
		color: var(--text-primary);
		margin-block-end: var(--space-1);
	}

	.affected-participant {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: var(--space-1);
	}

	.affected-participant-name {
		font-weight: 600;
		color: var(--text-primary);
	}

	.affected-participant-handle {
		font-size: var(--text-xs);
		color: var(--text-secondary);
	}

	.diagnostics-details {
		padding-block-start: var(--space-2);
		border-block-start: 1px dashed var(--border);
	}

	.diagnostics-summary {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(1.75rem, var(--touch-min));
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		cursor: pointer;
		list-style: none;
	}

	.diagnostics-summary::-webkit-details-marker {
		display: none;
	}

	.diagnostics-summary :global(.details-chevron) {
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.diagnostics-details[open] > .diagnostics-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.diagnostics-summary:hover {
		color: var(--text-primary);
		text-decoration: underline;
	}

	.diagnostics-body {
		margin-block-start: var(--space-2);
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
	}

	.group-id-cell {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.mono {
		font-family: var(--font-mono);
		font-size: var(--text-sm);
		word-break: break-all;
		color: var(--text-primary);
	}

	.copy-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
		min-block-size: max(1.875rem, var(--touch-min));
		padding-inline: var(--space-3);
		border-radius: var(--radius-full);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-primary);
		font-size: var(--text-xs);
		font-weight: 600;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.copy-btn:hover {
		background: var(--bg-hover);
		border-color: var(--border-strong);
	}

	.muted-note {
		color: var(--text-secondary);
	}

	.suspected-dids {
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.reset-session-btn {
		inline-size: 100%;
	}

	/* Members */
	.add-members-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-2);
		border-radius: var(--radius-full);
		color: var(--text-link);
		font-size: var(--text-sm);
		font-weight: 600;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.add-members-btn:hover {
		background: var(--bg-hover);
	}

	.members-status {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.members-error {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.member-list {
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.member-row {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: var(--space-2);
		padding-inline: var(--space-2);
		margin-inline: calc(var(--space-2) * -1);
		border-radius: var(--radius-sm);
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.member-row:hover {
		background: var(--bg-hover);
	}

	.member-info {
		flex: 1;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
		gap: 1px;
	}

	.member-name {
		font-size: var(--text-body);
		font-weight: 550;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.3;
	}

	.member-subtitle {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.3;
	}

	.member-more-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	@media (hover: hover) and (pointer: fine) {
		.member-more-btn {
			opacity: 0;
		}

		.member-row:hover .member-more-btn,
		.member-row:focus-within .member-more-btn,
		.member-row:has(:popover-open) .member-more-btn {
			opacity: 1;
		}
	}

	.member-more-btn:hover {
		background: var(--bg-active);
		color: var(--text-primary);
	}

	.member-spinner {
		flex-shrink: 0;
	}

	.member-popover:popover-open {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.menu-item {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-radius: var(--radius-xs);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.menu-item:hover {
		background: var(--bg-hover);
	}

	.menu-item--danger {
		color: var(--danger-text);
	}

	.menu-item--danger:hover {
		background: var(--danger-bg);
	}

	/* Safety and danger actions */
	.action-error-banner {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--danger-bg);
		border: 1px solid var(--danger-text);
	}

	.member-action-error {
		flex: 1;
		min-inline-size: 0;
		font-size: var(--text-sm);
		line-height: 1.4;
		color: var(--danger-text);
		word-break: break-word;
	}

	.dismiss-error-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		min-inline-size: max(1.75rem, var(--touch-min));
		min-block-size: max(1.75rem, var(--touch-min));
		border-radius: var(--radius-xs);
		color: var(--danger-text);
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.dismiss-error-btn:hover {
		background: var(--bg-hover);
	}

	.danger-actions {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.danger-row-btn {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		min-block-size: max(2.5rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-radius: var(--radius-sm);
		font-size: var(--text-body);
		font-weight: 550;
		color: var(--danger-text);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.danger-row-btn:hover {
		background: var(--danger-bg);
	}

	.danger-row-label {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	/* Modal dialogs */
	.modal-dialog {
		inline-size: min(28rem, calc(100vw - 2rem));
	}

	.add-members-dialog {
		inline-size: min(30rem, calc(100vw - 2rem));
	}

	.modal-inner {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding: var(--space-6);
		overflow-y: auto;
	}

	.modal-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.modal-title {
		font-size: var(--text-heading);
		font-weight: 650;
		line-height: 1.3;
		letter-spacing: -0.015em;
		color: var(--text-primary);
	}

	.modal-description {
		font-size: var(--text-body);
		line-height: 1.5;
		color: var(--text-secondary);
		max-inline-size: 65ch;
	}

	.modal-busy {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.modal-error {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--danger-bg);
		color: var(--danger-text);
		font-size: var(--text-sm);
		line-height: 1.4;
	}

	.modal-notice {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--bg-subtle);
		border: 1px solid var(--border);
		color: var(--text-primary);
		font-size: var(--text-sm);
		line-height: 1.4;
	}

	.field-select {
		inline-size: 100%;
		min-block-size: max(2.5rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg-input);
		color: var(--text-primary);
		font-size: var(--text-body);
	}

	.field-select:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: 2px;
	}

	.modal-actions {
		display: flex;
		justify-content: flex-end;
		flex-wrap: wrap;
		gap: var(--space-2);
		padding-block-start: var(--space-1);
	}

	@media (pointer: coarse) {
		.close-btn,
		.edit-toggle-btn,
		.copy-btn,
		.add-members-btn,
		.member-more-btn,
		.menu-item,
		.danger-row-btn,
		.pref-row,
		.security-summary {
			min-block-size: 44px;
		}

		.close-btn,
		.member-more-btn {
			min-inline-size: 44px;
		}
	}

	.ws-inspector-dl {
		display: grid;
		grid-template-columns: auto 1fr;
		gap: var(--space-1) var(--space-3);
		font-size: var(--text-xs);
		margin: 0;
	}

	.ws-inspector-dl dt {
		color: var(--text-muted);
		font-weight: 600;
	}

	.ws-inspector-dl dd {
		color: var(--text-primary);
		margin: 0;
		text-align: end;
		word-break: break-word;
	}

	.ws-inspector-sub {
		display: block;
		color: var(--text-secondary);
		font-size: 0.6875rem;
	}

	.ws-inspector-pill {
		display: inline-block;
		margin-inline-start: 4px;
		padding: 0 5px;
		border-radius: var(--radius-full);
		background: var(--badge-accent-bg);
		color: var(--text-link);
		font-size: 0.625rem;
		font-weight: 700;
	}

	.ws-binding-ok {
		color: var(--success-text);
	}

	.ws-binding-warn {
		color: var(--warning-text);
	}

	.ws-reconcile-inspector-btn {
		margin-block-start: var(--space-3);
		inline-size: 100%;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		font-size: var(--text-xs);
	}

	.ws-history-block {
		margin-block-start: var(--space-3);
	}

	.ws-rolling-days-row {
		display: flex;
		align-items: center;
		gap: var(--space-2);
	}

	.ws-rolling-days-input {
		inline-size: 5rem;
		padding-block: 4px;
		padding-inline: var(--space-2);
		font-size: var(--text-xs);
	}

	.ws-admin-actions {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		margin-block-start: var(--space-2);
	}

	.ws-admin-actions .ws-reconcile-inspector-btn {
		margin-block-start: var(--space-1);
	}

	/* Wave 2: Per-channel notification mode picker */
	.channel-notif-block {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding-block: var(--space-1);
	}

	.channel-notif-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		flex-wrap: wrap;
	}

	.channel-notif-hint {
		font-size: 0.6875rem;
		color: var(--text-muted);
	}

	.channel-notif-segmented {
		display: grid;
		grid-template-columns: repeat(3, 1fr);
		gap: 4px;
		padding: 3px;
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.channel-notif-option {
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-2);
		border-radius: var(--radius-xs);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.channel-notif-option:hover:not(:disabled) {
		color: var(--text-primary);
		background: var(--bg-hover);
	}

	.channel-notif-option.is-active {
		background: var(--bg-selected);
		color: var(--text-link);
	}

	/* Wave 2: Non-blocking D-1 verification status card */
	.d1-verification-card {
		margin-block-start: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.d1-verification-card.is-verifying {
		border-color: var(--text-link);
	}

	.d1-verification-card.is-warning {
		background: var(--danger-bg);
		border-color: var(--danger-text);
	}

	.d1-verification-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.d1-verification-pill {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: var(--text-xs);
		font-weight: 650;
		color: var(--text-primary);
	}

	.d1-verification-card.is-warning .d1-verification-pill {
		color: var(--danger-text);
	}

	.d1-verify-step-btn {
		padding: 2px 8px;
		border-radius: var(--radius-full);
		background: var(--badge-accent-bg);
		color: var(--text-link);
		font-size: 0.6875rem;
		font-weight: 600;
	}

	.d1-verification-detail {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		line-height: 1.4;
		margin: 0;
	}

	.d1-quarantined-list {
		margin: var(--space-1) 0 0;
		padding-inline-start: var(--space-3);
		font-size: 0.6875rem;
		color: var(--danger-text);
	}

	/* Wave 2: Paginated roster header, dormant badge, load more */
	.section-heading-stack {
		display: flex;
		flex-direction: column;
		gap: 1px;
	}

	.section-header-actions {
		display: flex;
		align-items: center;
		gap: var(--space-2);
	}

	.members-leaf-summary {
		font-size: 0.6875rem;
		color: var(--text-muted);
	}

	.member-name-row {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		min-inline-size: 0;
	}

	.member-dormant-badge {
		padding: 0 6px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-muted);
		font-size: 0.625rem;
		font-weight: 650;
		flex-shrink: 0;
	}

	.dormant-cleanup-btn {
		padding: 2px 8px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-secondary);
		font-size: 0.6875rem;
		font-weight: 600;
	}

	.load-more-members-btn {
		margin-block-start: var(--space-3);
		inline-size: 100%;
	}

	@media (forced-colors: active) {
		.inspector {
			border-inline-start: 1px solid CanvasText;
		}

		.quarantine-note {
			border: 1px solid CanvasText;
			border-inline-start-width: 4px;
		}

		.edit-toggle-btn,
		.copy-btn {
			border: 1px solid ButtonText;
		}
	}
</style>
