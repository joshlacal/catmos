<script lang="ts">
	import { onDestroy, tick } from 'svelte';
	import { get } from 'svelte/store';
	import * as api from '#lib/wasm.ts';
	import type { Conversation, ProfileView } from '#lib/wasm.ts';
	import { isSameAccountDid, stripDidFragment } from '#lib/did.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { chatEnrollment, chatUsable } from '#lib/stores/enrollment.ts';
	import { conversations, extractProjectedMessageText } from '#lib/stores/conversations.ts';
	import { messages } from '#lib/stores/messages.ts';
	import { profiles, resolveProfileName, shortDid } from '#lib/stores/profiles.ts';
	import { quarantine } from '#lib/stores/quarantine.ts';
	import { preferences, togglePin, toggleMute } from '#lib/stores/preferences.ts';
	import { computeFixedWindow } from '#lib/virtual-window.ts';
	import { workspaceConversationIds } from '#lib/stores/workspaces.ts';
	import {
		useDialogLightDismiss,
		closeWithReset,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import {
		positionPopoverAtPoint,
		positionPopoverFallback,
		supportsAnchorPositioning,
		useRovingMenu
	} from '#lib/utils/popover.ts';
	import {
		announce,
		announceStatus,
		cancelStatusAnnouncement,
		showToast
	} from '#lib/utils/announcer.ts';
	import { formatShortcut } from '#lib/utils/shortcuts.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';
	import BrandMark from './BrandMark.svelte';
	import ConversationRow, { type ConversationMenuRequest } from './ConversationRow.svelte';
	import type { SettingsTab } from '#lib/stores/ui.ts';

	const CONVO_ROW_GAP_PX = 2;
	const CONVO_OVERSCAN_ROWS = 6;
	const ACTIVE_CONVO_ANCHOR = '--catmos-active-convo-popover';

	type ConvoFilter = 'all' | 'unread' | 'direct' | 'groups' | 'requests';

	let {
		onSelectConversation,
		onOpenNewConversation,
		onOpenCommandPalette,
		onOpenSettings,
		onOpenInspector,
		onToggleCollapse,
		onRequestSignOut
	}: {
		onSelectConversation?: (convoId: string) => void;
		onOpenNewConversation: () => void;
		onOpenCommandPalette: () => void;
		onOpenSettings: (tab?: SettingsTab) => void;
		onOpenInspector?: (convoId: string) => void;
		onToggleCollapse: () => void;
		onRequestSignOut: () => void;
	} = $props();

	let filterQuery = $state('');
	let activeFilter = $state<ConvoFilter>('all');

	let leavingConvo = $state<Conversation | null>(null);
	let leaving = $state(false);
	let leaveError = $state('');
	let leaveDialogEl: HTMLDialogElement | null = $state(null);

	// Virtual conversation list state
	let navScrollEl: HTMLElement | undefined = $state();
	let navViewportHeight = $state(600);
	let navScrollTop = $state(0);
	let navScrollRafId: number | null = null;
	const estimatedRowHeight = $derived(
		($preferences.density === 'compact' ? 54 : 62) + CONVO_ROW_GAP_PX
	);

	// Shared lazy conversation actions popover
	let activeConvoMenu = $state<ConversationMenuRequest | null>(null);
	let convoMenuEl: HTMLDivElement | null = $state(null);
	let activeConvoAnchorEl: HTMLElement | null = null;
	let suppressConvoFocusRestore = false;

	const PROTECT_DISMISS_KEY = 'catmos.protectReminderDismissed';
	let protectDismissed = $state(readProtectDismissed());
	let retryingEnroll = $state(false);

	function readProtectDismissed(): boolean {
		try {
			return sessionStorage.getItem(PROTECT_DISMISS_KEY) === '1';
		} catch {
			return false;
		}
	}

	function dismissProtectReminder() {
		protectDismissed = true;
		try {
			sessionStorage.setItem(PROTECT_DISMISS_KEY, '1');
		} catch {
			// Session storage can be unavailable; the in-memory flag still hides it.
		}
	}

	const enrollState = $derived($chatEnrollment.state);
	const needsFinish = $derived(
		enrollState === 'needs_restore' || enrollState.startsWith('blocked_')
	);
	const showProtectReminder = $derived(
		chatUsable($chatEnrollment) && !$chatEnrollment.protected && !protectDismissed
	);

	async function retryEnrollment() {
		const user = $auth.user;
		if (!user?.did || retryingEnroll) return;
		// Spec §9.2: never enroll a Group DID in MLS (`Session.member != nil`).
		if (user.approvingMemberDid && user.approvingMemberAuthenticated === false) return;
		const effectiveDid = user.approvingMemberDid || user.did;
		retryingEnroll = true;
		try {
			await api.ensureChatEnrolled(effectiveDid, user.grantedScopes ?? []);
		} finally {
			retryingEnroll = false;
		}
	}

	// Resolve profiles for all conversation members so 1:1 chats show real names and avatars
	$effect(() => {
		const allDids = $conversations.items.flatMap((c) => c.members);
		if (allDids.length > 0) {
			profiles.resolveProfiles(allDids);
		}
	});

	// Sync native leave confirmation dialog
	$effect(() => {
		if (!leaveDialogEl) return;
		if (leavingConvo && !leaveDialogEl.open) {
			leaveDialogEl.showModal();
		} else if (!leavingConvo && leaveDialogEl.open) {
			closeWithReset(leaveDialogEl);
		}
	});

	function getOtherDid(convo: Conversation): string | undefined {
		if (convo.isGroup) return undefined;
		const otherRaw =
			convo.members.find((did) => !isSameAccountDid(did, $auth.user?.did)) ?? convo.members[0];
		const bare = stripDidFragment(otherRaw);
		return bare || otherRaw;
	}

	function getOtherProfile(convo: Conversation): ProfileView | null {
		const otherDid = getOtherDid(convo);
		if (!otherDid) return null;
		return $profiles.cache.get(stripDidFragment(otherDid)) ?? null;
	}

	function resolveConvoTitle(convo: Conversation): string {
		if (convo.isGroup) {
			return convo.displayName || 'Untitled group';
		}
		const otherDid = getOtherDid(convo);
		if (otherDid) {
			const bareDid = stripDidFragment(otherDid);
			const cached = bareDid ? $profiles.cache.get(bareDid) : undefined;
			if (cached) {
				return resolveProfileName($profiles.cache, bareDid);
			}
			if (convo.displayName && !convo.displayName.startsWith('did:')) {
				return convo.displayName;
			}
			return shortDid(otherDid);
		}
		return convo.displayName || 'Direct message';
	}

	function isConvoMuted(convo: Conversation, mutedIds: string[]): boolean {
		if (mutedIds.includes(convo.id)) return true;
		if (convo.mutedUntil) {
			const until = Date.parse(convo.mutedUntil);
			if (Number.isFinite(until) && until > Date.now()) return true;
		}
		return false;
	}

	const pinnedSet = $derived(new Set($preferences.pinnedIds));

	// conversations.items is maintained pre-sorted by recency in conversations.ts;
	// partition pinned-first in O(N) without duplicate Date.parse sorting.
	const sortedConversations = $derived.by(() => {
		// Workspace channels live in the workspace rail, never in the direct/group list.
		const channelIds = $workspaceConversationIds;
		const items = $conversations.items.filter(
			(c) => c.conversationKind !== 'channel' && !channelIds.has(c.id)
		);
		const pinned = pinnedSet;
		if (pinned.size === 0) return items;
		const pinnedItems: Conversation[] = [];
		const unpinnedItems: Conversation[] = [];
		for (const item of items) {
			if (pinned.has(item.id)) {
				pinnedItems.push(item);
			} else {
				unpinnedItems.push(item);
			}
		}
		return pinnedItems.length > 0 ? [...pinnedItems, ...unpinnedItems] : items;
	});

	const filteredConversations = $derived.by(() => {
		const q = filterQuery.trim().toLowerCase();
		return sortedConversations.filter((convo) => {
			if (
				activeFilter === 'requests' &&
				convo.directRequest?.consent !== 'incomingPending' &&
				convo.directRequest?.consent !== 'openingUnavailable'
			)
				return false;
			if (activeFilter === 'unread' && convo.unreadCount <= 0) return false;
			if (activeFilter === 'direct' && convo.isGroup) return false;
			if (activeFilter === 'groups' && !convo.isGroup) return false;
			if (!q) return true;

			const title = resolveConvoTitle(convo).toLowerCase();
			if (title.includes(q)) return true;

			const otherProfile = getOtherProfile(convo);
			if (otherProfile?.handle?.toLowerCase().includes(q)) return true;
			if (convo.description?.toLowerCase().includes(q)) return true;

			const preview = extractProjectedMessageText(convo.lastMessage ?? '').toLowerCase();
			if (preview.includes(q)) return true;

			return false;
		});
	});

	const hasActiveFilters = $derived(filterQuery.trim().length > 0 || activeFilter !== 'all');

	const filterEmptyMessage = $derived.by(() => {
		if (filterQuery.trim()) return `No conversations match "${filterQuery.trim()}"`;
		if (activeFilter === 'unread') return 'No unread conversations';
		if (activeFilter === 'direct') return 'No direct messages';
		if (activeFilter === 'requests') return 'No incoming message requests';
		return 'No group conversations';
	});

	$effect(() => {
		if ($conversations.loading && $conversations.items.length === 0) {
			announceStatus('sidebar-status', 'Loading conversations...', { delayMs: 250 });
			return;
		}
		if (hasActiveFilters && filteredConversations.length === 0) {
			announceStatus('sidebar-status', filterEmptyMessage, { delayMs: 250 });
			return;
		}
		if ($conversations.items.length === 0 && !$conversations.error) {
			announceStatus('sidebar-status', 'No conversations yet.', { delayMs: 250 });
			return;
		}
		cancelStatusAnnouncement('sidebar-status');
	});

	const convoWindow = $derived(
		computeFixedWindow(
			filteredConversations.length,
			estimatedRowHeight,
			navScrollTop,
			navViewportHeight,
			CONVO_OVERSCAN_ROWS
		)
	);

	const visibleConversations = $derived(
		filteredConversations.slice(convoWindow.startIndex, convoWindow.endIndex)
	);

	// Track conversation nav viewport height via ResizeObserver
	$effect(() => {
		const el = navScrollEl;
		if (!el || typeof ResizeObserver === 'undefined') return;
		const observer = new ResizeObserver((entries) => {
			const entry = entries[0];
			if (!entry) return;
			const next = Math.round(entry.contentRect.height);
			if (next > 0 && next !== navViewportHeight) {
				navViewportHeight = next;
			}
		});
		observer.observe(el);
		return () => observer.disconnect();
	});

	function handleNavScroll() {
		if (navScrollRafId !== null) return;
		if (typeof requestAnimationFrame !== 'function') {
			if (navScrollEl) navScrollTop = navScrollEl.scrollTop;
			return;
		}
		navScrollRafId = requestAnimationFrame(() => {
			navScrollRafId = null;
			if (navScrollEl) {
				navScrollTop = navScrollEl.scrollTop;
			}
		});
	}

	// Shared lazy conversation menu popover helpers
	function clearConvoAnchor() {
		if (activeConvoAnchorEl) {
			activeConvoAnchorEl.style.removeProperty('anchor-name');
			activeConvoAnchorEl = null;
		}
	}

	function resetConvoMenuPosition(el: HTMLElement | null) {
		if (!el) return;
		el.style.removeProperty('position');
		el.style.removeProperty('inset');
		el.style.removeProperty('margin');
		el.style.removeProperty('left');
		el.style.removeProperty('top');
	}

	function closeConvoMenu(restoreFocus = false) {
		suppressConvoFocusRestore = !restoreFocus;
		try {
			if (
				convoMenuEl &&
				typeof convoMenuEl.hidePopover === 'function' &&
				convoMenuEl.matches(':popover-open')
			) {
				convoMenuEl.hidePopover();
				return;
			}
		} catch {
			// Ignore if Popover API unavailable
		}
		clearConvoAnchor();
		activeConvoMenu = null;
		suppressConvoFocusRestore = false;
	}

	async function handleOpenConvoMenu(req: ConversationMenuRequest) {
		const isSameTrigger =
			activeConvoMenu !== null &&
			activeConvoMenu.conversation.id === req.conversation.id &&
			!req.point &&
			!activeConvoMenu.point;

		if (isSameTrigger) {
			closeConvoMenu(true);
			return;
		}

		clearConvoAnchor();
		activeConvoMenu = req;
		suppressConvoFocusRestore = false;
		await tick();

		const el = convoMenuEl;
		if (!el || typeof el.showPopover !== 'function') return;

		resetConvoMenuPosition(el);
		if (!req.point && req.triggerEl && supportsAnchorPositioning()) {
			req.triggerEl.style.setProperty('anchor-name', ACTIVE_CONVO_ANCHOR);
			activeConvoAnchorEl = req.triggerEl;
		}

		try {
			if (!el.matches(':popover-open')) {
				el.showPopover();
			}
		} catch {
			clearConvoAnchor();
			activeConvoMenu = null;
			return;
		}

		if (req.point) {
			positionPopoverAtPoint(el, req.point.x, req.point.y);
		} else if (req.triggerEl) {
			positionPopoverFallback(el, req.triggerEl, 'bottom-end', 6);
		}

		requestAnimationFrame(() => {
			convoMenuEl?.querySelector<HTMLButtonElement>('button:not([disabled])')?.focus({
				preventScroll: true
			});
		});
	}

	function handleConvoMenuToggle(event: Event) {
		const toggleEvent = event as ToggleEvent;
		if (toggleEvent.newState !== 'closed') return;
		const triggerToRestore = activeConvoMenu?.triggerEl ?? null;
		const shouldRestore = !suppressConvoFocusRestore;
		clearConvoAnchor();
		resetConvoMenuPosition(convoMenuEl);
		activeConvoMenu = null;
		suppressConvoFocusRestore = false;
		if (
			shouldRestore &&
			triggerToRestore &&
			triggerToRestore.isConnected &&
			typeof document !== 'undefined' &&
			(document.activeElement === document.body ||
				document.activeElement === document.documentElement ||
				document.activeElement === null ||
				Boolean(convoMenuEl?.contains(document.activeElement)))
		) {
			triggerToRestore.focus({ preventScroll: true });
		}
	}

	function runConvoMenuAction(action: () => void, restoreFocus = true) {
		closeConvoMenu(restoreFocus);
		action();
	}

	const leavingConvoTitle = $derived(leavingConvo ? resolveConvoTitle(leavingConvo) : '');

	onDestroy(() => {
		cancelStatusAnnouncement('sidebar-status');
		if (navScrollRafId !== null && typeof cancelAnimationFrame === 'function') {
			cancelAnimationFrame(navScrollRafId);
			navScrollRafId = null;
		}
		clearConvoAnchor();
	});

	function clearFilters() {
		filterQuery = '';
		activeFilter = 'all';
		announce('Conversation filters cleared');
	}

	function handleSelect(convoId: string) {
		if (onSelectConversation) {
			onSelectConversation(convoId);
		} else {
			conversations.select(convoId);
		}
	}

	function handleMarkRead(convoId: string) {
		conversations.markConversationRead(convoId);
		const list = get(messages).byConversation.get(convoId);
		const latestId = list && list.length > 0 ? list[list.length - 1].id : '';
		api.updateCursor(convoId, latestId).catch(() => {});
		announce('Conversation marked as read');
	}

	function handleTogglePin(convoId: string) {
		const pinnedNow = togglePin(convoId);
		showToast({
			message: pinnedNow ? 'Conversation pinned' : 'Conversation unpinned',
			tone: 'info'
		});
	}

	function handleToggleMute(convoId: string) {
		const mutedNow = toggleMute(convoId);
		showToast({
			message: mutedNow ? 'Notifications muted for this chat' : 'Notifications unmuted',
			tone: 'info'
		});
	}

	function handleOpenDetails(convoId: string) {
		handleSelect(convoId);
		onOpenInspector?.(convoId);
	}

	function handleRequestLeave(convo: Conversation) {
		leaveError = '';
		leaving = false;
		leavingConvo = convo;
	}

	function handleLeaveDialogClose() {
		if (leaveDialogEl) {
			leaveDialogEl.returnValue = '';
		}
		if (!leaving) {
			leavingConvo = null;
			leaveError = '';
		}
	}

	async function confirmLeaveConversation() {
		if (!leavingConvo || leaving) return;
		const target = leavingConvo;
		const title = resolveConvoTitle(target);
		leaving = true;
		leaveError = '';
		try {
			await conversations.leaveConversation(target.id);
			leaving = false;
			leavingConvo = null;
			closeWithReset(leaveDialogEl, 'left');
			showToast({ message: `Left ${title}`, tone: 'info' });
		} catch (err) {
			leaving = false;
			leaveError = err instanceof Error ? err.message : 'Could not leave conversation.';
		}
	}

	const userDisplayName = $derived(
		$auth.user?.displayName?.trim() || $auth.user?.handle || shortDid($auth.user?.did ?? '')
	);
	const userHandle = $derived(
		$auth.user?.handle && !$auth.user.handle.startsWith('did:')
			? `@${$auth.user.handle}`
			: shortDid($auth.user?.did ?? '')
	);
</script>

<aside id="sidebar" tabindex="-1" class="sidebar" aria-label="Conversations">
	<header class="sidebar-header">
		<div class="sidebar-header-left">
			<button
				type="button"
				class="icon-btn sidebar-collapse-btn"
				onclick={onToggleCollapse}
				aria-label="Hide sidebar"
				aria-controls="sidebar"
				aria-expanded="true"
				title={`Hide sidebar (${formatShortcut('B')})`}
			>
				<Icon name="sidebar" size={18} />
			</button>
			<span class="brand-lockup">
				<BrandMark size={26} tile />
				<span class="brand-wordmark">Catbird Chat</span>
			</span>
		</div>

		<div class="sidebar-header-actions">
			<button
				type="button"
				class="icon-btn"
				onclick={onOpenCommandPalette}
				aria-label="Search conversations and messages"
				title={`Quick search (${formatShortcut('K')})`}
			>
				<Icon name="search" size={17} />
			</button>
			<button
				type="button"
				class="icon-btn icon-btn--new"
				onclick={onOpenNewConversation}
				aria-label="New conversation"
				title={`New conversation (${formatShortcut('N')})`}
			>
				<Icon name="plus" size={17} />
			</button>
		</div>
	</header>

	<search class="sidebar-search" aria-label="Filter conversations">
		<div class="filter-input-wrap">
			<span class="filter-search-icon" aria-hidden="true">
				<Icon name="search" size={15} />
			</span>
			<input
				type="search"
				class="filter-input"
				bind:value={filterQuery}
				placeholder="Filter chats"
				aria-label="Filter conversations"
				autocorrect="off"
				autocapitalize="none"
				spellcheck="false"
				autocomplete="off"
			/>
			{#if filterQuery.length > 0}
				<button
					type="button"
					class="filter-clear-btn"
					onclick={() => {
						filterQuery = '';
					}}
					aria-label="Clear filter text"
				>
					<Icon name="x" size={14} />
				</button>
			{/if}
		</div>

		<fieldset class="catmos-segmented filter-segmented">
			<legend class="visually-hidden">Filter conversations</legend>
			<label>
				<input
					type="radio"
					name="sidebar-filter"
					value="all"
					checked={activeFilter === 'all'}
					onchange={() => {
						activeFilter = 'all';
					}}
				/>
				<span>All</span>
			</label>
			<label>
				<input
					type="radio"
					name="sidebar-filter"
					value="unread"
					checked={activeFilter === 'unread'}
					onchange={() => {
						activeFilter = 'unread';
					}}
				/>
				<span>Unread</span>
			</label>
			<label>
				<input
					type="radio"
					name="sidebar-filter"
					value="direct"
					checked={activeFilter === 'direct'}
					onchange={() => {
						activeFilter = 'direct';
					}}
				/>
				<span>Direct</span>
			</label>
			<label>
				<input
					type="radio"
					name="sidebar-filter"
					value="requests"
					checked={activeFilter === 'requests'}
					onchange={() => {
						activeFilter = 'requests';
						void conversations.load();
					}}
				/>
				<span>Requests</span>
			</label>
			<label>
				<input
					type="radio"
					name="sidebar-filter"
					value="groups"
					checked={activeFilter === 'groups'}
					onchange={() => {
						activeFilter = 'groups';
					}}
				/>
				<span>Groups</span>
			</label>
		</fieldset>
	</search>

	{#if $conversations.error}
		<div class="sidebar-error" role="alert">
			<div class="sidebar-error-body">
				<Icon name="alert-triangle" size={16} />
				<span>{$conversations.error}</span>
			</div>
			<button
				type="button"
				class="catmos-btn-secondary retry-btn"
				onclick={() => conversations.load({ forceSync: true })}
			>
				Retry
			</button>
		</div>
	{/if}

	{#if enrollState === 'enrolling'}
		<p class="sidebar-banner" role="status">
			<progress class="catmos-progress banner-progress" aria-label="Setting up encryption"
			></progress>
			Setting up encryption…
		</p>
	{:else if enrollState === 'error'}
		<div class="sidebar-banner warn" role="alert">
			<span class="banner-text">{$chatEnrollment.message ?? 'Encryption setup hit a snag.'}</span>
			<button
				type="button"
				class="catmos-btn-secondary retry-btn"
				disabled={retryingEnroll}
				onclick={retryEnrollment}
			>
				Retry
			</button>
		</div>
	{:else if needsFinish}
		<a class="sidebar-banner warn banner-link" href="/welcome">
			<Icon name="shield-alert" size={16} />
			<span class="banner-text">Finish setting up</span>
		</a>
	{:else if showProtectReminder}
		<div class="sidebar-banner" role="note">
			<a class="banner-text banner-link" href="/welcome?step=protect">Protect your history</a>
			<button
				type="button"
				class="banner-dismiss"
				aria-label="Dismiss reminder"
				onclick={dismissProtectReminder}
			>
				<Icon name="x" size={14} />
			</button>
		</div>
	{/if}

	<nav
		bind:this={navScrollEl}
		class="conversations-nav"
		aria-label="Conversation list"
		onscroll={handleNavScroll}
	>
		{#if $conversations.loading && $conversations.items.length === 0}
			<div class="sidebar-state">
				<progress class="catmos-progress" aria-label="Loading conversations"></progress>
				<p class="state-desc">Loading conversations...</p>
			</div>
		{:else if filteredConversations.length > 0}
			<ul
				role="list"
				class="conversations-list"
				style:padding-block-start={convoWindow.topSpacerPx > 0
					? `${convoWindow.topSpacerPx}px`
					: undefined}
				style:padding-block-end={convoWindow.bottomSpacerPx > 0
					? `${convoWindow.bottomSpacerPx}px`
					: undefined}
			>
				{#each visibleConversations as convo (convo.id)}
					<ConversationRow
						conversation={convo}
						selected={$conversations.selectedId === convo.id}
						pinned={pinnedSet.has(convo.id)}
						muted={isConvoMuted(convo, $preferences.mutedIds)}
						quarantined={Boolean($quarantine[convo.id])}
						menuOpen={activeConvoMenu?.conversation.id === convo.id}
						otherProfile={getOtherProfile(convo)}
						displayName={resolveConvoTitle(convo)}
						onSelect={handleSelect}
						onOpenMenu={(req) => void handleOpenConvoMenu(req)}
					/>
				{/each}
			</ul>
		{:else if $conversations.items.length === 0 && !$conversations.error}
			<div class="sidebar-state">
				<p class="state-title">No conversations yet</p>
				<p class="state-desc">Start a chat with someone you follow on Bluesky.</p>
				<button type="button" class="state-secondary-link" onclick={() => onOpenSettings('backup')}>
					Backup and restore
				</button>
			</div>
		{:else if hasActiveFilters}
			<div class="sidebar-state">
				<p class="state-title">{filterEmptyMessage}</p>
				<button type="button" class="catmos-btn-secondary state-cta" onclick={clearFilters}>
					Clear filter
				</button>
			</div>
		{/if}
	</nav>

	<footer class="sidebar-footer">
		<button
			type="button"
			class="account-btn"
			onclick={() => onOpenSettings('account')}
			title="Account and security settings"
		>
			<Avatar
				src={$auth.user?.avatar ?? null}
				name={userDisplayName}
				id={$auth.user?.did}
				size={34}
				shape="circle"
			/>
			<span class="account-details">
				<span class="account-name">{userDisplayName}</span>
				<span class="account-handle">{userHandle}</span>
			</span>
			<span class="visually-hidden"> — Account and security settings</span>
		</button>

		<div class="footer-actions">
			<button
				type="button"
				class="icon-btn"
				onclick={() => onOpenSettings('backup')}
				title="Backup and security"
				aria-label="Backup and security"
			>
				<Icon name="shield" size={18} />
			</button>
			<button
				type="button"
				class="icon-btn"
				onclick={() => onOpenSettings('appearance')}
				aria-label="Settings"
				title={`Settings (${formatShortcut(',')})`}
			>
				<Icon name="settings" size={18} />
			</button>
			<button
				type="button"
				class="icon-btn logout-btn"
				onclick={onRequestSignOut}
				aria-label="Sign out"
				title="Sign out"
			>
				<Icon name="log-out" size={18} />
			</button>
		</div>
	</footer>
</aside>

{#if activeConvoMenu}
	{@const menuConvo = activeConvoMenu.conversation}
	{@const menuPinned = activeConvoMenu.pinned}
	{@const menuMuted = activeConvoMenu.muted}
	<div
		bind:this={convoMenuEl}
		class="catmos-popover convo-menu"
		popover="auto"
		aria-label={`Actions for ${resolveConvoTitle(menuConvo)}`}
		data-anchored={activeConvoMenu.point ? undefined : 'true'}
		data-placement="bottom-end"
		style={activeConvoMenu.point ? undefined : `position-anchor: ${ACTIVE_CONVO_ANCHOR};`}
		ontoggle={handleConvoMenuToggle}
		use:useRovingMenu={{ role: 'menu', orientation: 'vertical', loop: true }}
	>
		{#if menuConvo.unreadCount > 0}
			<button
				type="button"
				class="convo-menu-item"
				onclick={() => runConvoMenuAction(() => handleMarkRead(menuConvo.id))}
			>
				<Icon name="check" size={15} />
				<span>Mark as read</span>
			</button>
		{/if}
		<button
			type="button"
			class="convo-menu-item"
			onclick={() => runConvoMenuAction(() => handleTogglePin(menuConvo.id))}
		>
			<Icon name="pin" size={15} />
			<span>{menuPinned ? 'Unpin' : 'Pin'}</span>
		</button>
		<button
			type="button"
			class="convo-menu-item"
			onclick={() => runConvoMenuAction(() => handleToggleMute(menuConvo.id))}
		>
			<Icon name={menuMuted ? 'bell' : 'bell-off'} size={15} />
			<span>{menuMuted ? 'Unmute' : 'Mute'}</span>
		</button>
		<button
			type="button"
			class="convo-menu-item"
			onclick={() => runConvoMenuAction(() => handleOpenDetails(menuConvo.id), false)}
		>
			<Icon name="info" size={15} />
			<span>Conversation details</span>
		</button>
		<!-- svelte-ignore a11y_no_redundant_roles -->
		<hr class="convo-menu-sep" role="separator" />
		<button
			type="button"
			class="convo-menu-item convo-menu-item--danger"
			onclick={() => runConvoMenuAction(() => handleRequestLeave(menuConvo), false)}
		>
			<Icon name="log-out" size={15} />
			<span>Leave conversation</span>
		</button>
	</div>
{/if}

<dialog
	bind:this={leaveDialogEl}
	class="catmos-dialog leave-confirm-dialog"
	aria-labelledby={leavingConvo ? 'leave-confirm-title' : undefined}
	aria-label={leavingConvo ? undefined : 'Leave conversation'}
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleLeaveDialogClose}
>
	{#if leavingConvo}
		<div class="confirm-body">
			<h1 id="leave-confirm-title">Leave {leavingConvoTitle}?</h1>
			<p class="confirm-copy">
				{#if leavingConvo.isGroup}
					You will stop receiving messages from this group. An admin will need to invite you again
					to rejoin.
				{:else}
					You will leave this encrypted conversation and remove it from your inbox on this device.
				{/if}
			</p>
			{#if leaveError}
				<p class="confirm-error" role="alert">{leaveError}</p>
			{/if}
			<div class="confirm-actions">
				<button
					type="button"
					class="catmos-btn-secondary"
					use:useDialogSafeAutofocus
					disabled={leaving}
					onclick={() => {
						leavingConvo = null;
						closeWithReset(leaveDialogEl, 'cancel');
					}}
				>
					Cancel
				</button>
				<button
					type="button"
					class="catmos-btn-danger"
					disabled={leaving}
					onclick={confirmLeaveConversation}
				>
					{#if leaving}
						<progress class="catmos-progress btn-progress" aria-label="Leaving conversation"
						></progress>
						<span>Leaving...</span>
					{:else}
						<span>Leave conversation</span>
					{/if}
				</button>
			</div>
		</div>
	{/if}
</dialog>

<style>
	.sidebar {
		inline-size: var(--sidebar-width);
		max-inline-size: 100%;
		block-size: 100%;
		background: var(--bg-sidebar);
		display: flex;
		flex-direction: column;
		border-inline-end: 1px solid var(--border);
		flex-shrink: 0;
		overflow: hidden;
	}

	.sidebar-header {
		min-block-size: var(--header-height);
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		flex-shrink: 0;
	}

	.sidebar-header-left {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
	}

	.brand-lockup {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		user-select: none;
	}

	.brand-wordmark {
		font-family: var(--font-display);
		font-size: 1rem;
		font-weight: 800;
		font-variation-settings:
			'wdth' 120,
			'wght' 800;
		letter-spacing: -0.02em;
		color: var(--text-primary);
		line-height: 1;
	}

	.sidebar-banner {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		margin: 0 var(--space-3) var(--space-2);
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		color: var(--text-secondary);
		font-size: var(--text-sm);
		min-block-size: 2.5rem;
	}

	.sidebar-banner.warn {
		border-color: var(--danger-border, var(--border));
	}

	.banner-text {
		flex: 1;
		min-inline-size: 0;
	}

	.banner-link {
		color: var(--text-primary);
		text-decoration: none;
		font-weight: 600;
	}

	.banner-progress {
		inline-size: 1.125rem;
		block-size: 1.125rem;
		flex-shrink: 0;
	}

	.banner-dismiss {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		margin-inline-end: calc(var(--space-2) * -1);
		border-radius: var(--radius-full);
		border: 0;
		background: transparent;
		color: var(--text-secondary);
		cursor: pointer;
	}

	.sidebar-header-actions {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
	}

	.icon-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2.125rem, var(--touch-min));
		min-block-size: max(2.125rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		text-decoration: none;
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			transform var(--dur-fast) var(--ease-out);
	}

	.icon-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
		text-decoration: none;
	}

	.icon-btn--new {
		background: var(--accent-fill);
		color: var(--text-on-accent);
	}

	.icon-btn--new:hover {
		background: var(--accent-fill-hover);
		color: var(--text-on-accent);
	}

	@media (prefers-reduced-motion: no-preference) {
		.icon-btn--new:active {
			transform: scale(0.94);
		}
	}

	.sidebar-search {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding-inline: var(--space-3);
		padding-block-end: var(--space-3);
		border-block-end: 1px solid var(--border);
		flex-shrink: 0;
	}

	.filter-input-wrap {
		display: flex;
		align-items: center;
		background: var(--bg-surface);
		border: 1px solid var(--border-input);
		border-radius: var(--radius-full);
		transition:
			border-color var(--dur-fast) var(--ease-out),
			background-color var(--dur-fast) var(--ease-out);
	}

	.filter-input-wrap:focus-within {
		border-color: var(--focus-ring);
		background: var(--bg-elevated);
	}

	.filter-search-icon {
		display: inline-flex;
		align-items: center;
		padding-inline-start: var(--space-3);
		color: var(--text-muted);
		pointer-events: none;
	}

	.filter-input {
		flex: 1;
		min-inline-size: 0;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-inline: var(--space-2);
		padding-block: var(--space-1);
		font-size: var(--text-sm);
		color: var(--text-primary);
		outline: none;
	}

	.filter-input::placeholder {
		color: var(--text-muted);
	}

	.filter-input::-webkit-search-cancel-button {
		-webkit-appearance: none;
	}

	.filter-clear-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(1.75rem, var(--touch-min));
		min-block-size: max(1.75rem, var(--touch-min));
		margin-inline-end: 3px;
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.filter-clear-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.filter-segmented {
		display: flex;
		flex-wrap: wrap;
		inline-size: 100%;
		max-inline-size: 100%;
		border-color: transparent;
		border-radius: var(--radius-lg);
	}

	.filter-segmented label {
		flex: 1 0 auto;
		min-inline-size: 0;
		padding-inline: 0.375rem;
		font-size: var(--text-xs);
		min-block-size: max(1.75rem, var(--touch-min));
	}

	.sidebar-error {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		margin: var(--space-2) var(--space-3) 0;
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--danger-bg);
		border: 1px solid var(--danger-text);
		color: var(--danger-text);
		font-size: var(--text-sm);
		flex-shrink: 0;
	}

	.sidebar-error-body {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
	}

	.retry-btn {
		min-block-size: max(1.875rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-1);
		font-size: var(--text-sm);
		flex-shrink: 0;
	}

	.conversations-nav {
		flex: 1;
		min-block-size: 0;
		overflow-y: auto;
		padding-block: var(--space-2);
		padding-inline: 0.375rem;
	}

	.conversations-list {
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.convo-menu:popover-open {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.convo-menu-item {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		width: 100%;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-1);
		border-radius: var(--radius-xs);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
		text-align: start;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.convo-menu-item:hover,
	.convo-menu-item:focus-visible {
		background: var(--bg-hover);
	}

	.convo-menu-item--danger {
		color: var(--danger-text);
	}

	.convo-menu-item--danger:hover,
	.convo-menu-item--danger:focus-visible {
		background: var(--danger-bg);
	}

	.convo-menu-sep {
		border: none;
		border-block-start: 1px solid var(--border);
		margin-block: var(--space-1);
	}

	.sidebar-state {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		text-align: center;
		gap: var(--space-2);
		padding: var(--space-8) var(--space-4);
	}

	.state-title {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
	}

	.state-desc {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		max-inline-size: 26ch;
	}

	.state-cta {
		margin-block-start: var(--space-2);
	}

	.state-secondary-link {
		display: inline-flex;
		align-items: center;
		min-block-size: var(--touch-min);
		padding-inline: var(--space-2);
		margin-block-start: var(--space-1);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-link);
	}

	.sidebar-footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-block-start: 1px solid var(--border);
		flex-shrink: 0;
	}

	.account-btn {
		flex: 1;
		min-inline-size: 0;
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2.625rem, var(--touch-min));
		padding: var(--space-1) var(--space-2);
		margin-inline-start: calc(-1 * var(--space-2));
		border-radius: var(--radius-sm);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.account-btn:hover {
		background: var(--bg-hover);
	}

	.account-details {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}

	.account-name {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.3;
	}

	.account-handle {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.3;
	}

	.footer-actions {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
	}

	.logout-btn:hover {
		color: var(--danger-text);
		background: var(--danger-bg);
	}

	.leave-confirm-dialog {
		inline-size: min(26rem, calc(100vw - 2rem));
	}

	.confirm-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-6);
	}

	.confirm-body h1 {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.confirm-copy {
		font-size: var(--text-body);
		color: var(--text-secondary);
		max-inline-size: 52ch;
	}

	.confirm-error {
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.confirm-actions {
		display: flex;
		justify-content: flex-end;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
	}

	.btn-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-width: 2px;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}

	@media (max-width: 767px) {
		.sidebar {
			inline-size: 100%;
			border-inline-end: none;
		}

		.sidebar-collapse-btn {
			display: none;
		}

		.sidebar-footer {
			padding-block-end: calc(var(--space-2) + env(safe-area-inset-bottom));
		}
	}
</style>
