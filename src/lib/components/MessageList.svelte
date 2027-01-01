<script lang="ts">
	import { onDestroy, tick } from 'svelte';
	import type { Conversation, Message } from '#lib/wasm.ts';
	import * as api from '#lib/wasm.ts';
	import {
		dedupeAccountDids,
		foldReactionsByAccount,
		hasAccountReacted,
		isSameAccountDid,
		stripDidFragment
	} from '#lib/did.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { messages, typingFor } from '#lib/stores/messages.ts';
	import { preferences } from '#lib/stores/preferences.ts';
	import { profiles, resolveProfileName } from '#lib/stores/profiles.ts';
	import { workspaceConversationIds } from '#lib/stores/workspaces.ts';
	import { channelScrollbackSourceLabel } from '#lib/workspaces.ts';
	import { computeRenderedRows, type RenderedMessageRow } from '#lib/message-layout.ts';
	import {
		computeVariableWindow,
		getDensityClusterGapPx,
		VariableHeightTracker
	} from '#lib/virtual-window.ts';
	import {
		positionPopoverAtPoint,
		positionPopoverFallback,
		supportsAnchorPositioning,
		useRovingMenu
	} from '#lib/utils/popover.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';
	import MessageBubble, { type MessagePopoverRequest } from './MessageBubble.svelte';
	import { QUICK_REACTION_EMOJIS } from './Reactions.svelte';

	const NEAR_BOTTOM_THRESHOLD_PX = 96;
	const ABOVE_THE_FOLD_COUNT = 25;
	const OVERSCAN_PX = 400;
	const ACTIVE_POPOVER_ANCHOR = '--catmos-active-msg-popover';
	const EMPTY_MESSAGES: Message[] = [];

	interface ActiveMessagePopover {
		kind: 'react' | 'more';
		request: MessagePopoverRequest;
	}

	let {
		conversation,
		highlightMessageId = null,
		onReply,
		onEdit,
		onDelete
	}: {
		conversation: Conversation;
		highlightMessageId?: string | null;
		onReply: (message: Message) => void;
		onEdit?: (message: Message) => void;
		onDelete?: (message: Message) => void;
	} = $props();

	let scrollContainer: HTMLDivElement | undefined = $state();
	let messagesWindowEl: HTMLDivElement | undefined = $state();
	let loadOlderEl: HTMLDivElement | undefined = $state();
	let olderRead: AbortController | null = null;
	let bottomSentinelEl: HTMLDivElement | undefined = $state();
	let jumpBtnEl: HTMLButtonElement | undefined = $state();
	let activePopoverEl: HTMLDivElement | undefined = $state();

	let isNearBottom = $state(true);
	let pendingNewCount = $state(0);
	let unreadDividerMessageId = $state<string | null>(null);
	let activeHighlightId = $state<string | null>(null);

	// Virtual window state
	const heightTracker = new VariableHeightTracker(72);
	let layoutVersion = $state(0);
	let viewportHeight = $state(600);
	let windowScrollTop = $state(0);
	let measuredClusterGapPx = $state<number | null>(null);
	let prevDensity: 'comfortable' | 'compact' | null = null;
	let scrollRafId: number | null = null;
	let resizeRafId: number | null = null;
	let pendingScrollAdjust = 0;

	// Shared lazy singleton popover state (zero closed popovers when idle)
	let activePopover = $state<ActiveMessagePopover | null>(null);
	let activeAnchorTrigger: HTMLElement | null = null;
	let suppressFocusRestore = false;

	let prevConvoId: string | null = null;
	let prevTailId: string | null = null;
	let prevCount = 0;
	let didInitialScroll = false;
	let pendingUnreadSnapshot = 0;
	let isPrepending = false;
	let pinnedToBottom = true;
	let lastScrollTop = 0;
	let wasJumpFocused = false;
	let highlightTimer: ReturnType<typeof setTimeout> | null = null;

	const rowNodeToId = new WeakMap<Element, string>();
	let sharedRowObserver: ResizeObserver | null = null;

	let list = $derived($messages.byConversation.get(conversation.id) ?? EMPTY_MESSAGES);
	let roomTypingStore = $derived(typingFor(conversation.id));
	let isChannelConversation = $derived(
		conversation.conversationKind === 'channel' || $workspaceConversationIds.has(conversation.id)
	);
	let typingUsers = $derived(
		dedupeAccountDids($roomTypingStore.filter((did) => !isSameAccountDid(did, $auth.user?.did)))
	);
	let hasMore = $derived($messages.hasMoreByConversation.get(conversation.id) ?? false);
	let loadingOlder = $derived($messages.loadingOlderByConversation.get(conversation.id) ?? false);
	let olderFailed = $derived($messages.failedOlderByConversation.has(conversation.id));
	let scrollbackSource = $derived(
		$messages.scrollbackSourceByConversation.get(conversation.id) ?? null
	);
	let scrollbackFallback = $derived(
		$messages.scrollbackFallbackByConversation.get(conversation.id) ?? null
	);
	let errorMsg = $derived($messages.errorByConversation.get(conversation.id) ?? null);
	let isInitialLoading = $derived($messages.loading && list.length === 0);

	let showJumpButton = $derived(list.length > 0 && (!isNearBottom || pendingNewCount > 0));

	let jumpLabel = $derived.by(() => {
		if (pendingNewCount === 1) return '1 new message';
		if (pendingNewCount > 1) return `${pendingNewCount} new messages`;
		return 'Jump to latest';
	});

	// Empty state identity (DM vs Group)
	let otherDid = $derived.by(() => {
		if (conversation.isGroup) return null;
		const myDid = $auth.user?.did;
		const raw =
			conversation.members.find((did) => !isSameAccountDid(did, myDid)) ??
			conversation.members[0] ??
			null;
		const bare = stripDidFragment(raw);
		return bare || null;
	});

	$effect(() => {
		if (otherDid) {
			profiles.resolveProfiles([otherDid]);
		}
	});

	let otherProfile = $derived(otherDid ? $profiles.cache.get(otherDid) : undefined);

	let conversationTitle = $derived.by(() => {
		if (conversation.isGroup) {
			return conversation.displayName.trim() || 'Group conversation';
		}
		if (otherDid) {
			if (otherProfile) return resolveProfileName($profiles.cache, otherDid);
			if (conversation.displayName && !conversation.displayName.startsWith('did:')) {
				return conversation.displayName;
			}
			return resolveProfileName($profiles.cache, otherDid);
		}
		return conversation.displayName || 'Conversation';
	});

	let conversationAvatar = $derived.by(() => {
		if (conversation.isGroup) return conversation.avatarDataUrl ?? null;
		return otherProfile?.avatar ?? conversation.avatarDataUrl ?? null;
	});

	// Resolve profiles for typing users
	$effect(() => {
		if (typingUsers.length > 0) {
			profiles.resolveProfiles(typingUsers);
		}
	});

	let typingLabel = $derived.by(() => {
		if (typingUsers.length === 0) return '';
		const names = typingUsers.map((did) => resolveProfileName($profiles.cache, did));
		if (names.length === 1) return `${names[0]} is typing`;
		if (names.length === 2) return `${names[0]} and ${names[1]} are typing`;
		return `${names[0]} and ${names.length - 1} others are typing`;
	});

	let renderedRows = $derived.by<RenderedMessageRow[]>(() =>
		computeRenderedRows(list, unreadDividerMessageId, ABOVE_THE_FOLD_COUNT)
	);

	function estimateRowHeight(row: RenderedMessageRow): number {
		let h = row.message.messageType === 'event' ? 40 : 68;
		if (row.showDayDivider) h += 40;
		if (row.showUnreadDivider) h += 36;
		if (row.message.image) h += 220;
		if (row.message.reactions && Object.keys(row.message.reactions).length > 0) h += 34;
		return h;
	}

	let clusterGapPx = $derived(measuredClusterGapPx ?? getDensityClusterGapPx($preferences.density));

	// Keep virtual layout gap synced with actual CSS --density-cluster-gap (3px comfortable / 2px compact)
	$effect(() => {
		const density = $preferences.density;
		const el = messagesWindowEl;
		const fallbackGap = getDensityClusterGapPx(density);
		if (el && typeof getComputedStyle === 'function') {
			const styles = getComputedStyle(el);
			const parsedRowGap = Number.parseFloat(styles.rowGap);
			const parsedToken = Number.parseFloat(styles.getPropertyValue('--density-cluster-gap'));
			measuredClusterGapPx = Number.isFinite(parsedRowGap)
				? parsedRowGap
				: Number.isFinite(parsedToken)
					? parsedToken
					: fallbackGap;
		} else {
			measuredClusterGapPx = fallbackGap;
		}

		if (prevDensity !== null && prevDensity !== density) {
			heightTracker.clear();
			layoutVersion += 1;
		}
		prevDensity = density;
	});

	let layout = $derived.by(() => {
		void layoutVersion;
		return heightTracker.buildLayout(
			renderedRows,
			(row) => row.message.id,
			estimateRowHeight,
			clusterGapPx
		);
	});

	let windowRange = $derived(
		computeVariableWindow(layout, windowScrollTop, viewportHeight, OVERSCAN_PX)
	);

	let visibleRows = $derived(renderedRows.slice(windowRange.startIndex, windowRange.endIndex));

	function getRowObserver(): ResizeObserver | null {
		if (typeof ResizeObserver === 'undefined') return null;
		if (sharedRowObserver) return sharedRowObserver;
		sharedRowObserver = new ResizeObserver((entries) => {
			let changed = false;
			let aboveViewportDelta = 0;
			const currentLayout = layout;
			const currentRows = renderedRows;
			const rowIndexById = new Map<string, number>();
			for (let i = windowRange.startIndex; i < windowRange.endIndex; i += 1) {
				const row = currentRows[i];
				if (row) rowIndexById.set(row.message.id, i);
			}
			const trackAboveViewport = !pinnedToBottom && !isPrepending;
			const windowOffsetTop =
				trackAboveViewport && scrollContainer && messagesWindowEl
					? messagesWindowEl.getBoundingClientRect().top -
						scrollContainer.getBoundingClientRect().top +
						scrollContainer.scrollTop
					: 0;

			for (const entry of entries) {
				const id = rowNodeToId.get(entry.target);
				if (!id) continue;
				const nextHeight =
					entry.borderBoxSize && entry.borderBoxSize.length > 0
						? entry.borderBoxSize[0].blockSize
						: entry.contentRect.height;
				const idx = rowIndexById.get(id);
				const prevSize = idx !== undefined ? currentLayout.sizes[idx] : undefined;
				const delta = heightTracker.setSize(id, nextHeight, prevSize);
				if (delta !== 0) {
					changed = true;
					if (
						trackAboveViewport &&
						idx !== undefined &&
						windowOffsetTop + currentLayout.offsets[idx] < windowScrollTop
					) {
						aboveViewportDelta += delta;
					}
				}
			}

			if (changed) {
				pendingScrollAdjust += aboveViewportDelta;
				if (resizeRafId === null && typeof requestAnimationFrame === 'function') {
					resizeRafId = requestAnimationFrame(() => {
						resizeRafId = null;
						layoutVersion += 1;
						if (pinnedToBottom && !isPrepending && scrollContainer) {
							pendingScrollAdjust = 0;
							void tick().then(() => {
								if (!scrollContainer || !pinnedToBottom || isPrepending) return;
								scrollContainer.scrollTop = scrollContainer.scrollHeight;
								lastScrollTop = scrollContainer.scrollTop;
								windowScrollTop = Math.max(0, scrollContainer.scrollHeight - viewportHeight);
								isNearBottom = true;
							});
							return;
						}
						if (pendingScrollAdjust !== 0 && scrollContainer && !isPrepending) {
							const nextTop = Math.max(0, scrollContainer.scrollTop + pendingScrollAdjust);
							scrollContainer.scrollTop = nextTop;
							lastScrollTop = nextTop;
							windowScrollTop = nextTop;
						}
						pendingScrollAdjust = 0;
					});
				} else if (typeof requestAnimationFrame !== 'function') {
					layoutVersion += 1;
					pendingScrollAdjust = 0;
				}
			}
		});
		return sharedRowObserver;
	}

	function measureRow(node: HTMLElement, id: string) {
		let currentId = id;
		rowNodeToId.set(node, currentId);
		const observer = getRowObserver();
		observer?.observe(node);
		return {
			update(nextId: string) {
				currentId = nextId;
				rowNodeToId.set(node, currentId);
			},
			destroy() {
				observer?.unobserve(node);
				rowNodeToId.delete(node);
			}
		};
	}

	function prefersReducedMotion(): boolean {
		return (
			typeof window !== 'undefined' &&
			typeof window.matchMedia === 'function' &&
			window.matchMedia('(prefers-reduced-motion: reduce)').matches
		);
	}

	function handleScroll() {
		if (scrollRafId !== null) return;
		if (typeof requestAnimationFrame !== 'function') {
			if (scrollContainer) {
				const nextTop = scrollContainer.scrollTop;
				if (nextTop < lastScrollTop - 2) {
					pinnedToBottom = false;
				}
				lastScrollTop = nextTop;
				windowScrollTop = nextTop;
			}
			return;
		}
		scrollRafId = requestAnimationFrame(() => {
			scrollRafId = null;
			if (!scrollContainer) return;
			const nextTop = scrollContainer.scrollTop;
			if (nextTop < lastScrollTop - 2) {
				pinnedToBottom = false;
			}
			lastScrollTop = nextTop;
			windowScrollTop = nextTop;
		});
	}

	async function scrollToBottom(instant = false) {
		pinnedToBottom = true;
		await tick();
		if (!scrollContainer) return;
		const targetTop = Math.max(0, layout.totalHeight - viewportHeight);
		windowScrollTop = targetTop;
		await tick();
		if (!scrollContainer) return;
		const behavior: ScrollBehavior = instant || prefersReducedMotion() ? 'auto' : 'smooth';
		const scrollTarget = scrollContainer.scrollHeight;
		if (typeof scrollContainer.scrollTo === 'function') {
			scrollContainer.scrollTo({ top: scrollTarget, behavior });
		} else {
			scrollContainer.scrollTop = scrollTarget;
		}
		lastScrollTop = scrollContainer.scrollTop;
		windowScrollTop = Math.max(0, scrollContainer.scrollHeight - viewportHeight);
		isNearBottom = true;
		pendingNewCount = 0;
	}

	async function scrollToMessageById(targetId: string) {
		if (!targetId) return;
		pinnedToBottom = false;
		await tick();
		if (!scrollContainer) return;
		const targetIndex = renderedRows.findIndex((row) => row.message.id === targetId);
		if (targetIndex < 0) return;

		const escaped =
			typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
				? CSS.escape(targetId)
				: targetId.replace(/"/g, '\\"');
		let el = scrollContainer.querySelector<HTMLElement>(`[data-message-id="${escaped}"]`);
		let jumpedOffscreen = false;

		if (!el) {
			jumpedOffscreen = true;
			const headerOffset = loadOlderEl?.offsetHeight ?? 0;
			const itemOffset = headerOffset + layout.offsets[targetIndex];
			const itemSize = layout.sizes[targetIndex];
			const targetTop = Math.max(0, itemOffset - Math.max(0, viewportHeight - itemSize) / 2);
			scrollContainer.scrollTop = targetTop;
			lastScrollTop = targetTop;
			windowScrollTop = targetTop;
			await tick();
			if (!scrollContainer) return;
			el = scrollContainer.querySelector<HTMLElement>(`[data-message-id="${escaped}"]`);
		}

		if (!el) return;
		el.scrollIntoView({
			behavior: jumpedOffscreen || prefersReducedMotion() ? 'auto' : 'smooth',
			block: 'center'
		});
		if (scrollContainer) {
			lastScrollTop = scrollContainer.scrollTop;
			windowScrollTop = scrollContainer.scrollTop;
		}
		activeHighlightId = targetId;
		if (highlightTimer !== null) {
			clearTimeout(highlightTimer);
		}
		highlightTimer = setTimeout(() => {
			if (activeHighlightId === targetId) {
				activeHighlightId = null;
			}
			highlightTimer = null;
		}, 2000);
	}

	// Track scroll container viewport height without layout reads during scroll
	$effect(() => {
		const container = scrollContainer;
		if (!container || typeof ResizeObserver === 'undefined') return;
		let hadJumpButton = false;
		const observer = new ResizeObserver((entries) => {
			const entry = entries[0];
			if (!entry) return;
			const next = Math.round(entry.contentRect.height);
			if (next > 0 && next !== viewportHeight) {
				const jumpChanged = hadJumpButton !== showJumpButton;
				hadJumpButton = showJumpButton;
				viewportHeight = next;
				// Crossing the near-bottom threshold changes the log height. Keep the
				// reader's position until they scroll further or explicitly jump.
				if (!jumpChanged && pinnedToBottom && !isPrepending && scrollContainer) {
					scrollContainer.scrollTop = scrollContainer.scrollHeight;
					lastScrollTop = scrollContainer.scrollTop;
					windowScrollTop = Math.max(0, scrollContainer.scrollHeight - next);
				}
			}
		});
		observer.observe(container);
		return () => observer.disconnect();
	});

	// Bottom sentinel IntersectionObserver keeps near-bottom accurate without layout reads in onscroll
	$effect(() => {
		const container = scrollContainer;
		const sentinel = bottomSentinelEl;
		if (!container || !sentinel || typeof IntersectionObserver === 'undefined') return;

		const observer = new IntersectionObserver(
			(entries) => {
				const entry = entries[0];
				if (!entry) return;
				const near = entry.isIntersecting;
				isNearBottom = near;
				if (near) {
					pinnedToBottom = true;
					if (pendingNewCount > 0) {
						pendingNewCount = 0;
					}
				}
			},
			{
				root: container,
				rootMargin: `0px 0px ${NEAR_BOTTOM_THRESHOLD_PX}px 0px`,
				threshold: 0
			}
		);
		observer.observe(sentinel);
		return () => observer.disconnect();
	});

	// Shared lazy popover helpers
	function clearAnchorTrigger() {
		if (activeAnchorTrigger) {
			activeAnchorTrigger.style.removeProperty('anchor-name');
			activeAnchorTrigger = null;
		}
	}

	function clearManualPopoverPosition(el: HTMLElement | undefined) {
		if (!el) return;
		el.style.removeProperty('position');
		el.style.removeProperty('inset');
		el.style.removeProperty('margin');
		el.style.removeProperty('left');
		el.style.removeProperty('top');
	}

	function closeActivePopover(restoreFocus = false) {
		suppressFocusRestore = !restoreFocus;
		try {
			if (
				activePopoverEl &&
				typeof activePopoverEl.hidePopover === 'function' &&
				activePopoverEl.matches(':popover-open')
			) {
				activePopoverEl.hidePopover();
				return;
			}
		} catch {
			// Ignore if Popover API is unavailable in test DOM
		}
		clearAnchorTrigger();
		activePopover = null;
		suppressFocusRestore = false;
	}

	async function openMessagePopover(kind: 'react' | 'more', request: MessagePopoverRequest) {
		const isSameTrigger =
			activePopover !== null &&
			activePopover.kind === kind &&
			activePopover.request.message.id === request.message.id &&
			!request.point &&
			!activePopover.request.point;

		if (isSameTrigger) {
			closeActivePopover(true);
			return;
		}

		clearAnchorTrigger();
		activePopover = { kind, request };
		suppressFocusRestore = false;
		await tick();

		const el = activePopoverEl;
		if (!el || typeof el.showPopover !== 'function') return;

		clearManualPopoverPosition(el);
		if (!request.point && request.triggerEl && supportsAnchorPositioning()) {
			request.triggerEl.style.setProperty('anchor-name', ACTIVE_POPOVER_ANCHOR);
			activeAnchorTrigger = request.triggerEl;
		}

		try {
			if (!el.matches(':popover-open')) {
				el.showPopover();
			}
		} catch {
			clearAnchorTrigger();
			activePopover = null;
			return;
		}

		if (request.point) {
			positionPopoverAtPoint(el, request.point.x, request.point.y);
		} else if (request.triggerEl) {
			positionPopoverFallback(el, request.triggerEl, request.placement, 6);
		}

		requestAnimationFrame(() => {
			activePopoverEl?.querySelector<HTMLButtonElement>('button')?.focus();
		});
	}

	function handleActivePopoverToggle(event: Event) {
		const toggleEvent = event as ToggleEvent;
		if (toggleEvent.newState !== 'closed') return;
		const triggerToRestore = activePopover?.request.triggerEl ?? null;
		const shouldRestore = !suppressFocusRestore;
		clearAnchorTrigger();
		clearManualPopoverPosition(activePopoverEl);
		activePopover = null;
		suppressFocusRestore = false;
		if (
			shouldRestore &&
			triggerToRestore &&
			triggerToRestore.isConnected &&
			typeof document !== 'undefined' &&
			(document.activeElement === document.body ||
				document.activeElement === document.documentElement ||
				document.activeElement === null ||
				Boolean(activePopoverEl?.contains(document.activeElement)))
		) {
			triggerToRestore.focus({ preventScroll: true });
		}
	}

	let activePopoverReactions = $derived(
		activePopover ? foldReactionsByAccount(activePopover.request.message.reactions) : {}
	);

	function hasActivePopoverReacted(emoji: string): boolean {
		return hasAccountReacted(activePopoverReactions, emoji, $auth.user?.did);
	}

	async function handlePopoverQuickReaction(emoji: string) {
		const target = activePopover?.request.message;
		if (!target || target.deleted) return;
		const myDid = stripDidFragment($auth.user?.did);
		if (!myDid) return;
		const action: 'add' | 'remove' = hasActivePopoverReacted(emoji) ? 'remove' : 'add';

		messages.applyReaction({
			conversationId: target.conversationId,
			messageId: target.id,
			senderDid: myDid,
			emoji,
			action
		});
		closeActivePopover(true);
		announce(action === 'add' ? `Added ${emoji} reaction` : `Removed ${emoji} reaction`);

		try {
			await api.sendReaction(target.conversationId, target.id, emoji, action);
		} catch (err) {
			console.error('[catmos] Failed to send reaction:', err);
			messages.applyReaction({
				conversationId: target.conversationId,
				messageId: target.id,
				senderDid: myDid,
				emoji,
				action: action === 'add' ? 'remove' : 'add'
			});
			showToast({ message: 'Could not update reaction.', tone: 'error' });
		}
	}

	function handlePopoverReply() {
		const target = activePopover?.request.message;
		closeActivePopover(false);
		if (target) onReply(target);
	}

	function handlePopoverEdit() {
		const target = activePopover?.request.message;
		closeActivePopover(false);
		if (target) onEdit?.(target);
	}

	function handlePopoverDelete() {
		const target = activePopover?.request.message;
		closeActivePopover(false);
		if (target) onDelete?.(target);
	}

	async function handlePopoverCopyText() {
		const text = activePopover?.request.copyableText ?? '';
		closeActivePopover(true);
		if (!text) return;
		try {
			await navigator.clipboard.writeText(text);
			showToast({ message: 'Copied message text', tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy to clipboard.', tone: 'error' });
		}
	}

	function handlePopoverJumpQuoted() {
		const targetId = activePopover?.request.replyRef?.messageId;
		closeActivePopover(false);
		if (targetId) {
			void scrollToMessageById(targetId);
		}
	}

	async function handlePopoverRetry() {
		const target = activePopover?.request.message;
		closeActivePopover(true);
		if (target) {
			await messages.retryMessage(target.conversationId, target.id);
		}
	}

	function handlePopoverRemoveFailed() {
		const target = activePopover?.request.message;
		closeActivePopover(true);
		if (target) {
			messages.deleteFailedMessage(target.conversationId, target.id);
			announce('Removed unsent message');
		}
	}

	// Reset scroll & unread snapshot on conversation switch
	$effect(() => {
		const convoId = conversation.id;
		const initialUnread = conversation.unreadCount;
		if (convoId !== prevConvoId) {
			olderRead?.abort();
			olderRead = null;
			isPrepending = false;
			prevConvoId = convoId;
			prevTailId = null;
			prevCount = 0;
			didInitialScroll = false;
			pendingNewCount = 0;
			isNearBottom = true;
			pinnedToBottom = true;
			lastScrollTop = 0;
			unreadDividerMessageId = null;
			pendingUnreadSnapshot = initialUnread > 0 ? initialUnread : 0;
			heightTracker.clear();
			windowScrollTop = 0;
			pendingScrollAdjust = 0;
			closeActivePopover(false);
			layoutVersion += 1;
		}
	});

	// Smart auto-scroll when messages arrive (never hijack when reading older messages)
	$effect(() => {
		const currentList = list;
		const myDid = $auth.user?.did;
		const currentHighlight = highlightMessageId;

		if (currentList.length === 0) {
			prevCount = 0;
			prevTailId = null;
			return;
		}

		if (pendingUnreadSnapshot > 0 && !unreadDividerMessageId) {
			const firstUnreadIndex = Math.max(0, currentList.length - pendingUnreadSnapshot);
			unreadDividerMessageId = currentList[firstUnreadIndex]?.id ?? null;
			pendingUnreadSnapshot = 0;
		}

		const tail = currentList[currentList.length - 1];

		if (!didInitialScroll) {
			didInitialScroll = true;
			prevCount = currentList.length;
			prevTailId = tail.id;
			if (currentHighlight && currentList.some((m) => m.id === currentHighlight)) {
				void scrollToMessageById(currentHighlight);
			} else {
				void scrollToBottom(true);
			}
			return;
		}

		if (isPrepending) {
			prevCount = currentList.length;
			prevTailId = tail.id;
			return;
		}

		if (tail.id !== prevTailId) {
			const prevTailIdx = prevTailId ? currentList.findIndex((m) => m.id === prevTailId) : -1;
			const appendedCount =
				prevTailIdx >= 0
					? currentList.length - 1 - prevTailIdx
					: Math.max(1, currentList.length - prevCount);
			const isOwnTail = Boolean(tail.isOwn) || isSameAccountDid(tail.senderDid, myDid);

			prevCount = currentList.length;
			prevTailId = tail.id;

			if (isNearBottom || isOwnTail) {
				pendingNewCount = 0;
				void scrollToBottom(false);
			} else if (appendedCount > 0) {
				pendingNewCount += appendedCount;
			}
		} else {
			prevCount = currentList.length;
		}
	});

	// Scroll to highlighted message when requested (e.g. from CommandPalette search)
	$effect(() => {
		const target = highlightMessageId;
		if (!target) return;
		if (list.some((m) => m.id === target)) {
			void scrollToMessageById(target);
		}
	});

	// Focus guard: when the jump-to-latest button disappears while focused, return focus to the log
	$effect(() => {
		const visible = showJumpButton;
		if (!visible && wasJumpFocused) {
			wasJumpFocused = false;
			scrollContainer?.focus({ preventScroll: true });
		}
	});

	function handleJumpClick() {
		wasJumpFocused = false;
		void scrollToBottom(false);
		scrollContainer?.focus({ preventScroll: true });
	}

	function handleJumpFocusIn() {
		wasJumpFocused = true;
	}

	function handleJumpFocusOut(event: FocusEvent) {
		const nextTarget = event.relatedTarget as Node | null;
		if (!nextTarget && !showJumpButton) {
			scrollContainer?.focus({ preventScroll: true });
		}
		wasJumpFocused = false;
	}

	async function handleLoadOlder() {
		if (!scrollContainer || loadingOlder) return;
		const prevScrollTop = scrollContainer.scrollTop;
		const prevWindowTop = messagesWindowEl
			? messagesWindowEl.getBoundingClientRect().top -
				scrollContainer.getBoundingClientRect().top +
				prevScrollTop
			: 0;

		let anchorIdx = Math.min(windowRange.startIndex, Math.max(0, renderedRows.length - 1));
		for (let i = windowRange.startIndex; i < windowRange.endIndex; i += 1) {
			if (prevWindowTop + layout.offsets[i] + layout.sizes[i] > prevScrollTop) {
				anchorIdx = i;
				break;
			}
		}

		const anchorId = renderedRows[anchorIdx]?.message.id ?? null;
		const prevAnchorOffset = anchorId !== null ? layout.offsets[anchorIdx] : 0;
		const escapedAnchorId =
			anchorId !== null
				? typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
					? CSS.escape(anchorId)
					: anchorId.replace(/"/g, '\\"')
				: null;
		const prevAnchorEl = escapedAnchorId
			? scrollContainer.querySelector<HTMLElement>(`[data-message-id="${escapedAnchorId}"]`)
			: null;
		const prevAnchorViewportTop = prevAnchorEl
			? prevAnchorEl.getBoundingClientRect().top - scrollContainer.getBoundingClientRect().top
			: null;

		const request = new AbortController();
		olderRead = request;
		pinnedToBottom = false;
		isPrepending = true;
		try {
			const added = await messages.loadOlder(conversation.id, request.signal);
			if (added > 0) {
				await tick();
				if (request.signal.aborted) return;
				if (scrollContainer && anchorId) {
					const nextIdx = renderedRows.findIndex((r) => r.message.id === anchorId);
					const nextAnchorOffset = nextIdx >= 0 ? layout.offsets[nextIdx] : prevAnchorOffset;
					const nextWindowTop = messagesWindowEl
						? messagesWindowEl.getBoundingClientRect().top -
							scrollContainer.getBoundingClientRect().top +
							scrollContainer.scrollTop
						: prevWindowTop;
					const heightDelta = nextWindowTop + nextAnchorOffset - (prevWindowTop + prevAnchorOffset);
					const nextScrollTop = Math.max(0, prevScrollTop + heightDelta);
					scrollContainer.scrollTop = nextScrollTop;
					lastScrollTop = nextScrollTop;
					windowScrollTop = nextScrollTop;

					if (prevAnchorViewportTop !== null && escapedAnchorId) {
						await tick();
						if (request.signal.aborted) return;
						if (messagesWindowEl) {
							let synced = false;
							for (const child of messagesWindowEl.children) {
								const id = rowNodeToId.get(child);
								if (!id) continue;
								const h = child.getBoundingClientRect().height;
								if (h > 0 && heightTracker.setSize(id, h) !== 0) {
									synced = true;
								}
							}
							if (synced) {
								layoutVersion += 1;
								await tick();
								if (request.signal.aborted) return;
							}
						}
						if (scrollContainer) {
							const nextAnchorEl = scrollContainer.querySelector<HTMLElement>(
								`[data-message-id="${escapedAnchorId}"]`
							);
							if (nextAnchorEl) {
								const nextAnchorViewportTop =
									nextAnchorEl.getBoundingClientRect().top -
									scrollContainer.getBoundingClientRect().top;
								const drift = nextAnchorViewportTop - prevAnchorViewportTop;
								if (Math.abs(drift) >= 0.5) {
									const correctedTop = Math.max(0, scrollContainer.scrollTop + drift);
									scrollContainer.scrollTop = correctedTop;
									lastScrollTop = correctedTop;
									windowScrollTop = correctedTop;
								}
							}
						}
					}
				}
			}
		} finally {
			if (olderRead === request) {
				olderRead = null;
				isPrepending = false;
			}
		}
	}

	function handleRetryLoad() {
		void messages.load(conversation.id);
	}

	onDestroy(() => {
		olderRead?.abort();
		if (highlightTimer !== null) {
			clearTimeout(highlightTimer);
			highlightTimer = null;
		}
		if (scrollRafId !== null && typeof cancelAnimationFrame === 'function') {
			cancelAnimationFrame(scrollRafId);
			scrollRafId = null;
		}
		if (resizeRafId !== null && typeof cancelAnimationFrame === 'function') {
			cancelAnimationFrame(resizeRafId);
			resizeRafId = null;
		}
		sharedRowObserver?.disconnect();
		sharedRowObserver = null;
		clearAnchorTrigger();
	});
</script>

<div class="message-list-shell">
	<div
		bind:this={scrollContainer}
		class="message-list"
		role="log"
		aria-label="Messages"
		aria-relevant="additions text"
		tabindex="-1"
		onscroll={handleScroll}
	>
		{#if errorMsg}
			<div class="list-error" role="alert">
				<Icon name="alert-triangle" size={16} />
				<span class="list-error-text">{errorMsg}</span>
				<button type="button" class="catmos-btn-secondary retry-load-btn" onclick={handleRetryLoad}>
					Retry
				</button>
			</div>
		{/if}

		{#if isInitialLoading}
			<div class="loading-thread">
				<progress class="catmos-progress" aria-label="Loading messages"></progress>
				<span class="loading-label">Loading messages</span>
			</div>
		{:else if list.length === 0 && !hasMore && !errorMsg}
			<div class="empty-thread">
				<Avatar
					src={conversationAvatar}
					name={conversationTitle}
					id={otherDid ?? conversation.id}
					size={56}
					shape={conversation.isGroup ? 'squircle' : 'circle'}
				/>
				<h2 class="empty-title">{conversationTitle}</h2>
				<p class="empty-encryption">
					<Icon name="shield-filled" size={15} class="empty-shield" />
					<span>End-to-end encrypted with MLS. Only members here can read these messages.</span>
				</p>
			</div>
		{:else if list.length > 0 || hasMore}
			<div class="messages-inner">
				{#if hasMore}
					<div bind:this={loadOlderEl} class="load-older-row">
						{#if olderFailed}
							<span role="alert">Couldn’t load earlier messages.</span>
						{/if}
						<button
							type="button"
							class="load-older-btn"
							onclick={handleLoadOlder}
							disabled={loadingOlder}
						>
							{#if loadingOlder}
								<progress
									class="catmos-progress older-progress"
									aria-label="Loading earlier messages"
								></progress>
								<span>Loading earlier messages</span>
							{:else if olderFailed}
								<span>Retry</span>
							{:else}
								<span>Load earlier messages</span>
							{/if}
						</button>
					</div>
				{/if}

				{#if isChannelConversation && scrollbackSource}
					<div
						class="scrollback-source-row"
						title={scrollbackFallback ?? undefined}
						data-testid="channel-scrollback-source-pill"
					>
						<Icon name="shield-filled" size={11} />
						<span>{channelScrollbackSourceLabel(scrollbackSource)}</span>
					</div>
				{/if}

				<div
					bind:this={messagesWindowEl}
					class="messages-window"
					style:padding-block-start={windowRange.topSpacerPx > 0
						? `${windowRange.topSpacerPx}px`
						: undefined}
					style:padding-block-end={windowRange.bottomSpacerPx > 0
						? `${windowRange.bottomSpacerPx}px`
						: undefined}
				>
					{#each visibleRows as row (row.message.id)}
						<div class="virtual-row" use:measureRow={row.message.id}>
							{#if row.showDayDivider && row.dayLabel}
								<div class="day-divider" role="separator" aria-label={row.dayLabel}>
									<span class="divider-line" aria-hidden="true"></span>
									<span class="divider-label tabular-nums">{row.dayLabel}</span>
									<span class="divider-line" aria-hidden="true"></span>
								</div>
							{/if}

							{#if row.showUnreadDivider}
								<div class="unread-divider" role="separator" aria-label="New messages">
									<span class="unread-line" aria-hidden="true"></span>
									<span class="unread-label">New messages</span>
									<span class="unread-line" aria-hidden="true"></span>
								</div>
							{/if}

							<div
								class="message-slot"
								class:group-gap={row.startsNewGroup &&
									!row.showDayDivider &&
									!row.showUnreadDivider}
							>
								<MessageBubble
									message={row.message}
									clusterPosition={row.clusterPosition}
									isGroup={conversation.isGroup}
									isChannel={isChannelConversation}
									highlighted={activeHighlightId === row.message.id}
									popoverOpen={activePopover?.request.message.id === row.message.id}
									activePopoverKind={activePopover?.request.message.id === row.message.id
										? activePopover.kind
										: null}
									{onReply}
									{onEdit}
									{onDelete}
									onJumpToMessage={(id) => void scrollToMessageById(id)}
									onOpenReactMenu={(req) => void openMessagePopover('react', req)}
									onOpenMoreMenu={(req) => void openMessagePopover('more', req)}
								/>
							</div>
						</div>
					{/each}
				</div>
			</div>
		{/if}

		{#if typingUsers.length > 0}
			<div class="typing-indicator" role="status" aria-live="polite">
				<div class="typing-dots" aria-hidden="true">
					<span class="dot"></span>
					<span class="dot"></span>
					<span class="dot"></span>
				</div>
				<span class="typing-text">{typingLabel}</span>
			</div>
		{/if}

		<div bind:this={bottomSentinelEl} class="bottom-sentinel" aria-hidden="true"></div>
	</div>

	{#if showJumpButton}
		<button
			bind:this={jumpBtnEl}
			type="button"
			class="jump-latest-btn"
			class:has-unread={pendingNewCount > 0}
			onclick={handleJumpClick}
			onfocusin={handleJumpFocusIn}
			onfocusout={handleJumpFocusOut}
			aria-label={jumpLabel}
		>
			<Icon name="arrow-down" size={16} />
			<span class="tabular-nums">{jumpLabel}</span>
		</button>
	{/if}

	{#if activePopover}
		{#if activePopover.kind === 'react'}
			<div
				bind:this={activePopoverEl}
				popover="auto"
				class="catmos-popover quick-react-popover"
				aria-label="Quick reactions"
				data-anchored="true"
				data-placement={activePopover.request.placement}
				style={`position-anchor: ${ACTIVE_POPOVER_ANCHOR};`}
				ontoggle={handleActivePopoverToggle}
				use:useRovingMenu={{ role: 'toolbar', orientation: 'horizontal' }}
			>
				{#each QUICK_REACTION_EMOJIS as emoji (emoji)}
					{@const reacted = hasActivePopoverReacted(emoji)}
					<button
						type="button"
						class="quick-emoji-btn"
						aria-pressed={reacted}
						onclick={() => handlePopoverQuickReaction(emoji)}
						aria-label={reacted ? `Remove ${emoji} reaction` : `React with ${emoji}`}
					>
						{emoji}
					</button>
				{/each}
			</div>
		{:else}
			<div
				bind:this={activePopoverEl}
				popover="auto"
				class="catmos-popover more-menu-popover"
				aria-label="Message actions"
				data-anchored={activePopover.request.point ? undefined : 'true'}
				data-placement={activePopover.request.placement}
				style={activePopover.request.point
					? undefined
					: `position-anchor: ${ACTIVE_POPOVER_ANCHOR};`}
				ontoggle={handleActivePopoverToggle}
				use:useRovingMenu={{
					role: 'menu',
					orientation: 'vertical',
					horizontalGroupSelector: '.more-quick-react'
				}}
			>
				{#if !activePopover.request.isDeleted}
					<div
						class="more-quick-react"
						role="group"
						aria-label="Quick reactions"
						data-roving-orientation="horizontal"
					>
						{#each QUICK_REACTION_EMOJIS as emoji (emoji)}
							{@const reacted = hasActivePopoverReacted(emoji)}
							<button
								type="button"
								role="menuitemcheckbox"
								class="more-emoji-btn"
								aria-checked={reacted}
								onclick={() => handlePopoverQuickReaction(emoji)}
								aria-label={reacted ? `Remove ${emoji} reaction` : `React with ${emoji}`}
							>
								{emoji}
							</button>
						{/each}
					</div>
				{/if}

				{#if !activePopover.request.isDeleted}
					<button type="button" class="popover-menu-btn" onclick={handlePopoverReply}>
						<Icon name="reply" size={15} />
						<span>Reply</span>
					</button>
				{/if}

				{#if activePopover.request.canEdit}
					<button type="button" class="popover-menu-btn" onclick={handlePopoverEdit}>
						<Icon name="edit" size={15} />
						<span>Edit</span>
					</button>
				{/if}

				{#if activePopover.request.copyableText && !activePopover.request.isDeleted}
					<button type="button" class="popover-menu-btn" onclick={handlePopoverCopyText}>
						<Icon name="copy" size={15} />
						<span>Copy text</span>
					</button>
				{/if}

				{#if activePopover.request.replyRef && !activePopover.request.isDeleted}
					<button type="button" class="popover-menu-btn" onclick={handlePopoverJumpQuoted}>
						<Icon name="arrow-down" size={15} />
						<span>Jump to quoted message</span>
					</button>
				{/if}

				{#if activePopover.request.canDelete}
					<button type="button" class="popover-menu-btn danger" onclick={handlePopoverDelete}>
						<Icon name="trash" size={15} />
						<span>Delete</span>
					</button>
				{/if}

				{#if activePopover.request.message.status === 'failed'}
					<button type="button" class="popover-menu-btn" onclick={handlePopoverRetry}>
						<Icon name="refresh" size={15} />
						<span>Retry send</span>
					</button>
					<button type="button" class="popover-menu-btn danger" onclick={handlePopoverRemoveFailed}>
						<Icon name="trash" size={15} />
						<span>Remove message</span>
					</button>
				{/if}
			</div>
		{/if}
	{/if}
</div>

<style>
	.message-list-shell {
		position: relative;
		flex: 1;
		min-block-size: 0;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
	}

	.scrollback-source-row {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		align-self: center;
		margin-block: var(--space-1);
		padding: 2px 8px;
		border-radius: var(--radius-full);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-muted);
		font-size: 0.6875rem;
	}

	.message-list {
		flex: 1;
		overflow-y: auto;
		overflow-x: hidden;
		overflow-anchor: none;
		padding-block-start: var(--space-4);
		padding-block-end: var(--space-3);
		padding-inline: var(--space-5);
		scroll-padding-bottom: 4.5rem;
		display: flex;
		flex-direction: column;
		outline: none;
	}

	.message-list:focus-visible {
		outline: 2px solid var(--focus-ring);
		outline-offset: -2px;
	}

	.list-error {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		inline-size: 100%;
		max-inline-size: var(--thread-max-width);
		margin-inline: auto;
		padding-block: var(--space-3);
		padding-inline: var(--space-4);
		margin-block-end: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 35%, transparent);
		color: var(--danger-text);
		font-size: var(--text-sm);
	}

	.list-error-text {
		flex: 1;
		min-inline-size: 0;
		user-select: text;
	}

	.retry-load-btn {
		flex-shrink: 0;
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-sm);
	}

	.loading-thread {
		flex: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--space-3);
		padding: var(--space-8);
		color: var(--text-secondary);
	}

	.loading-label {
		font-size: var(--text-sm);
	}

	/* Calm empty thread state */
	.empty-thread {
		flex: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--space-3);
		padding: var(--space-8);
		text-align: center;
		max-inline-size: 26rem;
		margin-inline: auto;
	}

	.empty-title {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		color: var(--text-primary);
		text-wrap: balance;
	}

	.empty-encryption {
		display: inline-flex;
		align-items: flex-start;
		justify-content: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		line-height: 1.48;
		color: var(--text-secondary);
		max-inline-size: 42ch;
		text-wrap: pretty;
	}

	.empty-encryption :global(.empty-shield) {
		color: var(--shield);
		margin-block-start: 2px;
	}

	/* Message stream */
	.messages-inner {
		display: flex;
		flex-direction: column;
		inline-size: 100%;
		max-inline-size: var(--thread-max-width);
		margin-inline: auto;
		margin-block-start: auto;
		padding-block-end: 2rem;
	}

	.messages-window {
		display: flex;
		flex-direction: column;
		gap: var(--density-cluster-gap);
	}

	.virtual-row {
		display: flex;
		flex-direction: column;
	}

	.load-older-row {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		padding-block: var(--space-2);
		margin-block-end: var(--space-2);
	}

	.load-older-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2rem, var(--touch-min));
		padding-block: var(--space-1);
		padding-inline: var(--space-4);
		border-radius: var(--radius-full);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-secondary);
		font-size: var(--text-xs);
		font-weight: 600;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.load-older-btn:hover:not(:disabled) {
		background: var(--bg-hover);
		border-color: var(--border-strong);
		color: var(--text-primary);
	}

	.load-older-btn:disabled {
		opacity: 0.7;
		cursor: default;
	}

	.older-progress {
		inline-size: 0.9375rem;
		block-size: 0.9375rem;
		border-width: 2px;
	}

	/* Day and unread dividers */
	.day-divider,
	.unread-divider {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: var(--space-3) var(--space-2);
	}

	.divider-line {
		flex: 1;
		block-size: 1px;
		background: var(--border);
	}

	.divider-label {
		font-size: var(--text-xs);
		font-weight: 500;
		color: var(--text-muted);
		flex-shrink: 0;
	}

	.unread-line {
		flex: 1;
		block-size: 1px;
		background: color-mix(in oklab, var(--accent-fill) 32%, transparent);
	}

	.unread-label {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-link);
		background: var(--bg-selected);
		padding-block: 2px;
		padding-inline: 10px;
		border-radius: var(--radius-full);
		flex-shrink: 0;
	}

	.message-slot.group-gap {
		margin-block-start: calc(var(--density-group-gap) - var(--density-cluster-gap));
	}

	/* Shared lazy message popovers */
	.quick-react-popover {
		min-inline-size: auto;
		padding: var(--space-1);
		border-radius: var(--radius-full);
	}

	.quick-react-popover:popover-open {
		display: flex;
		align-items: center;
		gap: 2px;
	}

	.quick-emoji-btn {
		min-inline-size: max(2.25rem, var(--touch-min));
		min-block-size: max(2.25rem, var(--touch-min));
		border-radius: var(--radius-full);
		font-size: 1.125rem;
		line-height: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	@media (prefers-reduced-motion: no-preference) {
		.quick-emoji-btn {
			transition:
				background-color var(--dur-fast) var(--ease-out),
				transform var(--dur-fast) var(--ease-out);
		}

		.quick-emoji-btn:hover {
			transform: scale(1.12);
		}
	}

	.quick-emoji-btn:hover {
		background: var(--bg-hover);
	}

	.quick-emoji-btn[aria-pressed='true'] {
		background: var(--bg-selected);
	}

	.more-menu-popover:popover-open {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.more-quick-react {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 2px;
		padding-block-end: var(--space-1);
		margin-block-end: var(--space-1);
		border-block-end: 1px solid var(--border);
	}

	.more-emoji-btn {
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		font-size: 1.0625rem;
		line-height: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.more-emoji-btn:hover {
		background: var(--bg-hover);
	}

	.more-emoji-btn[aria-checked='true'] {
		background: var(--bg-selected);
	}

	.popover-menu-btn {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-block: var(--space-1);
		padding-inline: var(--space-3);
		border-radius: var(--radius-xs);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
		text-align: start;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.popover-menu-btn:hover {
		background: var(--bg-hover);
	}

	.popover-menu-btn.danger {
		color: var(--danger-text);
	}

	/* Typing indicator */
	.typing-indicator {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
		max-inline-size: var(--thread-max-width);
		margin-inline: auto;
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
	}

	.typing-dots {
		display: inline-flex;
		align-items: center;
		gap: 3px;
	}

	.dot {
		inline-size: 5px;
		block-size: 5px;
		border-radius: var(--radius-full);
		background: var(--text-muted);
	}

	@media (prefers-reduced-motion: no-preference) {
		.dot {
			animation: typing-bounce 1.4s ease-in-out infinite;
		}

		.dot:nth-child(2) {
			animation-delay: 0.2s;
		}

		.dot:nth-child(3) {
			animation-delay: 0.4s;
		}
	}

	@keyframes typing-bounce {
		0%,
		60%,
		100% {
			transform: translateY(0);
			opacity: 0.45;
		}
		30% {
			transform: translateY(-4px);
			opacity: 1;
		}
	}

	.typing-text {
		font-size: var(--text-sm);
		color: var(--text-muted);
	}

	.bottom-sentinel {
		block-size: 1px;
		inline-size: 100%;
		flex-shrink: 0;
	}

	/* Keep the control outside the scrolling area, even when the composer grows. */
	.jump-latest-btn {
		flex: none;
		align-self: flex-end;
		margin-block: var(--space-1) var(--space-2);
		margin-inline-end: var(--space-5);
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2.25rem, var(--touch-min));
		padding-block: var(--space-1);
		padding-inline: var(--space-4);
		border-radius: var(--radius-full);
		background: var(--glass-bg);
		backdrop-filter: var(--glass-filter);
		-webkit-backdrop-filter: var(--glass-filter);
		border: 1px solid var(--border-strong);
		color: var(--text-primary);
		font-size: var(--text-sm);
		font-weight: 600;
		box-shadow: var(--shadow-md);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			transform var(--dur-fast) var(--ease-out);
	}

	.jump-latest-btn:hover {
		background: var(--bg-elevated);
		transform: translateY(-1px);
	}

	.jump-latest-btn.has-unread {
		background: var(--accent-fill);
		backdrop-filter: none;
		-webkit-backdrop-filter: none;
		border-color: transparent;
		color: var(--text-on-accent);
	}

	.jump-latest-btn.has-unread:hover {
		background: var(--accent-fill-hover);
	}

	@media (pointer: coarse) {
		.messages-inner {
			padding-block-end: 4.5rem;
		}
	}

	@media (max-width: 767px) {
		.message-list {
			padding-inline: var(--space-3);
		}

		.jump-latest-btn {
			margin-inline-end: var(--space-3);
		}
	}
</style>
