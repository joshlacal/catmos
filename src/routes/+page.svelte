<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { get } from 'svelte/store';
	import AuthScreen from '#lib/components/AuthScreen.svelte';
	import ChannelSidebar from '#lib/components/ChannelSidebar.svelte';
	import ChatHeader from '#lib/components/ChatHeader.svelte';
	import CommandPalette from '#lib/components/CommandPalette.svelte';
	import Composer from '#lib/components/Composer.svelte';
	import ConnectionStatus from '#lib/components/ConnectionStatus.svelte';
	import DeleteMessageDialog from '#lib/components/DeleteMessageDialog.svelte';
	import DeviceSecurityBanner from '#lib/components/DeviceSecurityBanner.svelte';
	import ConversationInspector from '#lib/components/ConversationInspector.svelte';
	import EmptyWorkspace from '#lib/components/EmptyWorkspace.svelte';
	import GroupThreadBanners from '#lib/components/GroupThreadBanners.svelte';
	import Icon from '#lib/components/Icon.svelte';
	import MessageList from '#lib/components/MessageList.svelte';
	import NewConversationDialog from '#lib/components/NewConversationDialog.svelte';
	import QuarantineBanner from '#lib/components/QuarantineBanner.svelte';
	import RosterDriftBanner from '#lib/components/RosterDriftBanner.svelte';
	import SettingsDialog from '#lib/components/SettingsDialog.svelte';
	import Sidebar from '#lib/components/Sidebar.svelte';
	import WorkspaceCreateModal from '#lib/components/WorkspaceCreateModal.svelte';
	import WorkspaceRail from '#lib/components/WorkspaceRail.svelte';
	import { isSameAccountDid, stripDidFragment } from '#lib/did.ts';
	import {
		createRequestConsentGate,
		shouldRefreshConversationMessages
	} from '#lib/background-refresh-gate.ts';
	import { isWelcomeDone } from '#lib/onboarding.ts';
	import {
		createWindowFocusTracker,
		formatWindowTitle,
		notifyIncomingMessage,
		setNotificationSelectHandler,
		updateAppBadge,
		type WindowFocusTracker
	} from '#lib/notifications.ts';
	import { ConversationSeqWatermarkTracker } from '#lib/platform-change-watermarks.ts';
	import { isSilentIncoming } from '#lib/chat-payload.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { connection } from '#lib/stores/connection.ts';
	import { chatEnrollment, chatUsable } from '#lib/stores/enrollment.ts';
	import {
		conversations,
		reconcileBlockedConversations,
		selectedConversation,
		selectedConversationId,
		totalUnreadCount
	} from '#lib/stores/conversations.ts';
	import { saveCursor } from '#lib/stores/cursors.ts';
	import { messages } from '#lib/stores/messages.ts';
	import { profiles, resolveProfileName } from '#lib/stores/profiles.ts';
	import { quarantine } from '#lib/stores/quarantine.ts';
	import {
		securityAlerts,
		type PlatformSecurityEventPayload
	} from '#lib/stores/security-alerts.ts';
	import {
		closeCommandPalette,
		closeNewConversation,
		closeSettings,
		closeWorkspaceModal,
		openCommandPalette,
		openNewConversation,
		openSettings,
		openWorkspaceModal,
		resetUi,
		setHighlightMessageId,
		setShowInspector,
		toggleInspector,
		toggleSidebar,
		ui
	} from '#lib/stores/ui.ts';
	import {
		activeChannelContext,
		activeWorkspace,
		workspaces,
		type ActiveGroupSession
	} from '#lib/stores/workspaces.ts';
	import type { ChannelRecordDto } from '#lib/workspaces.ts';
	import type {
		Conversation,
		GroupResetEvent,
		InviteLinksUpdatedEvent,
		JoinRequestsUpdatedEvent,
		Message,
		QuarantineClearedEvent,
		QuarantineEnteredEvent,
		ReactionEvent,
		TypingEvent
	} from '#lib/tauri.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import { focusAfterTick } from '#lib/utils/focus.ts';
	import { formatShortcut } from '#lib/utils/shortcuts.ts';
	import {
		closeWithReset,
		useDialogLightDismiss,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import * as api from '#lib/wasm.ts';
	import { isTauri, listenForEvent, runtimeCapabilities } from '#lib/wasm.ts';

	let replyingTo = $state<Message | null>(null);
	let editingMessage = $state<Message | null>(null);
	let deletingMessage = $state<Message | null>(null);
	let deletingBusy = $state(false);
	let signOutDialog = $state<HTMLDialogElement | null>(null);
	let signingOut = $state(false);
	let checkingWelcome = $state(false);
	let inviteAdminConversationId = $state<string | null>(null);

	let unlistenMessage: (() => void) | null = null;
	let unlistenMessagesChanged: (() => void) | null = null;
	let unlistenReaction: (() => void) | null = null;
	let unlistenTyping: (() => void) | null = null;
	let unlistenGroupReset: (() => void) | null = null;
	let unlistenQuarantined: (() => void) | null = null;
	let unlistenQuarantineCleared: (() => void) | null = null;
	let unlistenRecovery: (() => void) | null = null;
	let windowFocusTracker: WindowFocusTracker | null = null;

	let mounted = true;
	let subscribedConvoId: string | null = null;
	let subscription = Symbol();
	let globalSubscription = Symbol();
	const lastOnMessageAtByConvo = new Map<string, number>();
	const requestConsentGate = createRequestConsentGate();
	const platformWatermarks = new ConversationSeqWatermarkTracker();
	let activeSwitchToken = 0;
	let blockReconcileRan = false;
	let lastInitializedDid: string | null = null;
	let highlightClearTimer: ReturnType<typeof setTimeout> | null = null;
	let prevSidebarCollapsed: boolean | undefined;

	const currentConversation = $derived($selectedConversation);
	const signedInDid = $derived($auth.user?.did);
	let resolvingRequest = $state<string | null>(null);

	async function resolvePendingRequest(conversation: Conversation, accept: boolean) {
		const request = conversation.directRequest;
		if (!request || resolvingRequest !== null) return;
		const account = $auth.user?.did;
		resolvingRequest = request.id;
		try {
			await api.resolveDirectRequest(request.id, accept);
			if ($auth.user?.did !== account) return;
			if (!accept && $conversations.selectedId === conversation.id) conversations.select(null);
			await conversations.load();
		} catch {
			if ($auth.user?.did === account) {
				showToast({
					message: accept
						? 'Could not accept the request. Try again.'
						: 'Could not decline the request. Try again.',
					tone: 'error'
				});
			}
		} finally {
			resolvingRequest = null;
		}
	}

	const awaitingWelcome = $derived(Boolean(currentConversation?.awaitingLeaf));
	const currentQuarantine = $derived(
		currentConversation ? ($quarantine[currentConversation.id] ?? null) : null
	);
	const currentMessages = $derived(
		currentConversation ? ($messages.byConversation.get(currentConversation.id) ?? []) : []
	);
	const channelCtx = $derived($activeChannelContext);
	const blockedByUnauthenticatedGroupMember = $derived(
		Boolean($workspaces.activeGroupSession && !$workspaces.activeGroupSession.memberAuthenticated)
	);
	const channelPostDisabled = $derived(Boolean(channelCtx && !channelCtx.postPermission.allowed));
	const composerDisabledReason = $derived(
		awaitingWelcome
			? 'You can send messages after encryption setup finishes.'
			: currentQuarantine
				? 'This conversation is paused until its encryption session is reset.'
				: channelCtx && !channelCtx.postPermission.allowed
					? channelCtx.postPermission.reason
					: null
	);

	function handleSelectDms() {
		workspaces.selectDms();
	}

	function handleSelectWorkspace(groupDid: string) {
		const ws = workspaces.selectWorkspace(groupDid);
		if (ws && ws.channels.length > 0) {
			const defaultCh =
				ws.channels.find((c) => c.conversationId === ws.config.defaultChannelId) ?? ws.channels[0];
			if (defaultCh) {
				void handleSelectWorkspaceChannel(ws.groupDid, defaultCh);
			}
		}
	}

	async function handleSelectWorkspaceChannel(groupDid: string, channel: ChannelRecordDto) {
		try {
			await workspaces.selectChannel(groupDid, channel, { skipDriftCheck: isDemoActive() });
		} catch (err) {
			showToast({
				message: err instanceof Error ? err.message : 'Could not open channel.',
				tone: 'error'
			});
		}
	}

	function handleSignInAsApprovingMember(session: ActiveGroupSession) {
		const targetIdentifier = session.memberHandle?.replace(/^@/, '') || session.memberDid;
		void auth.startLogin(targetIdentifier);
	}

	function isDemoActive(): boolean {
		return (
			import.meta.env.DEV &&
			typeof document !== 'undefined' &&
			document.documentElement.dataset.catmosDemo === 'true'
		);
	}

	function normalizeWsStatus(rawStatus: unknown): { type: string; reason?: string } {
		const type =
			typeof rawStatus === 'string'
				? rawStatus
				: ((rawStatus as { type?: string } | null | undefined)?.type ?? 'unknown');
		if (rawStatus && typeof rawStatus === 'object') {
			const record = rawStatus as { reason?: unknown; error?: unknown };
			const reason =
				typeof record.reason === 'string'
					? record.reason
					: typeof record.error === 'string'
						? record.error
						: undefined;
			return { type, reason };
		}
		return { type };
	}

	function resolvedDisplayName(convo: Conversation): string {
		if (convo.isGroup) return convo.displayName;
		const otherRaw =
			convo.members.find((did) => !isSameAccountDid(did, $auth.user?.did)) ?? convo.members[0];
		const otherDid = stripDidFragment(otherRaw);
		if (otherDid) {
			return resolveProfileName($profiles.cache, otherDid);
		}
		return convo.displayName;
	}

	const currentDisplayName = $derived(
		currentConversation ? resolvedDisplayName(currentConversation) : ''
	);

	function runMobileNavigationTransition(direction: 'forward' | 'backward', update: () => void) {
		if (
			typeof document === 'undefined' ||
			typeof window === 'undefined' ||
			!('startViewTransition' in document)
		) {
			update();
			return;
		}
		const isMobile = window.matchMedia('(max-width: 767px)').matches;
		const prefersReduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
		if (!isMobile || prefersReduced) {
			update();
			return;
		}
		const docWithTransition = document as Document & {
			startViewTransition: (cb: () => void) => { finished: Promise<void> };
		};
		document.documentElement.dataset.navDirection = direction;
		try {
			const transition = docWithTransition.startViewTransition(update);
			transition.finished
				.catch(() => {})
				.finally(() => {
					delete document.documentElement.dataset.navDirection;
				});
		} catch {
			delete document.documentElement.dataset.navDirection;
			update();
		}
	}

	function handleSelectConvo(convoId: string) {
		if ($conversations.selectedId === convoId) return;
		runMobileNavigationTransition('forward', () => {
			conversations.select(convoId);
		});
	}

	function handleMobileBack() {
		runMobileNavigationTransition('backward', () => {
			setShowInspector(false);
			conversations.select(null);
		});
	}

	function findLatestConfirmedMessage(convoId: string): { id: string; seq: number } | null {
		const list = get(messages).byConversation.get(convoId) ?? [];
		for (let i = list.length - 1; i >= 0; i--) {
			const msg = list[i];
			if (msg && msg.id && !msg.id.startsWith('temp-')) {
				return { id: msg.id, seq: msg.sequenceNumber ?? 0 };
			}
		}
		return null;
	}

	function isWindowActiveForRead(): boolean {
		if (windowFocusTracker) {
			return windowFocusTracker.isActiveForRead();
		}
		if (typeof document === 'undefined') return true;
		if (document.hidden) return false;
		return typeof document.hasFocus === 'function' ? document.hasFocus() : true;
	}

	function markSelectedConversationReadIfActive(): void {
		if (!isWindowActiveForRead()) return;
		const selectedId = get(conversations).selectedId;
		if (!selectedId) return;
		const room = get(conversations).items.find((c) => c.id === selectedId);
		if (!room?.unreadCount) return;
		conversations.markConversationRead(selectedId);
		const latestConfirmed = findLatestConfirmedMessage(selectedId);
		if (latestConfirmed) {
			saveCursor(selectedId, latestConfirmed.id);
			const cursorVal = latestConfirmed.seq > 0 ? String(latestConfirmed.seq) : latestConfirmed.id;
			api.updateCursor(selectedId, cursorVal).catch(() => {});
		}
	}

	function refreshRequestConsent(options?: { conversationId?: string | null; throttle?: boolean }) {
		if (options?.throttle) {
			const knownIds = new Set(get(conversations).items.map((c) => c.id));
			if (!requestConsentGate.shouldRefresh(options.conversationId, knownIds)) {
				return;
			}
		}
		void conversations.refreshDirectRequests().catch((err) => {
			console.warn('[catmos] Could not refresh message requests', err);
		});
	}

	async function handlePlatformMessagesUpdated(convoId: string) {
		await messages.refreshLocal(convoId);
		if (!mounted) return;
		const currentUserDid = get(auth).user?.did;
		if (!currentUserDid) return;

		const rows = get(messages).byConversation.get(convoId) ?? [];
		const freshMessages = platformWatermarks.observeMessages(convoId, rows);
		const convoKnown = get(conversations).items.some((c) => c.id === convoId);
		if (!convoKnown) {
			void conversations.load(false).then(() => {
				if (mounted && get(auth).user?.did === currentUserDid) {
					platformWatermarks.seedFromConversations(get(conversations).items);
				}
			});
		}

		for (const msg of freshMessages) {
			saveCursor(convoId, msg.id);
			const silent = isSilentIncoming(msg);
			conversations.applyMessageActivity(convoId, {
				text: msg.content,
				timestamp: msg.timestamp,
				isOwn: isSameAccountDid(msg.senderDid, currentUserDid),
				isSelected: get(conversations).selectedId === convoId && isWindowActiveForRead(),
				isSilent: silent,
				isProjected: true
			});
			if (silent) continue;
			messages.clearTyping(convoId, msg.senderDid);
			const senderLabel = resolveProfileName(get(profiles).cache, msg.senderDid, msg.senderHandle);
			notifyIncomingMessage(senderLabel, msg.content, convoId, {
				senderDid: msg.senderDid,
				currentUserDid,
				onSelectConversation: handleSelectConvo,
				isProjected: true
			});
		}
	}

	async function subscribeGlobalEvents(options: { throwOnError?: boolean } = {}) {
		const { throwOnError = false } = options;
		if (isTauri) {
			try {
				await api.subscribeAllEvents();
			} catch (err) {
				console.warn('[catmos] subscribeAllEvents failed:', err);
				if (throwOnError) throw err;
			}
			return;
		}

		const request = Symbol();
		globalSubscription = request;
		const account = get(auth).user?.did;
		const isCurrentGlobal = () =>
			mounted && globalSubscription === request && get(auth).user?.did === account;

		try {
			await api.subscribeAllEvents(
				(msg) => {
					if (!isCurrentGlobal()) return;
					const incoming = msg as Message;
					const convoId = incoming.conversationId;
					if (!convoId) return;
					const selectedId = get(conversations).selectedId;
					const isSelected = selectedId === convoId;
					const isCached = get(messages).byConversation.has(convoId);
					if (isSelected || isCached) {
						lastOnMessageAtByConvo.set(convoId, Date.now());
						void messages.refreshLocal(convoId);
					}
					saveCursor(convoId, incoming.id);
					const currentUserDid = get(auth).user?.did;
					const silent = isSilentIncoming(incoming);
					conversations.applyMessageActivity(convoId, {
						text: incoming.content,
						timestamp: incoming.timestamp,
						isOwn: isSameAccountDid(incoming.senderDid, currentUserDid),
						isSelected: get(conversations).selectedId === convoId && isWindowActiveForRead(),
						isSilent: silent,
						isProjected: true
					});
					const senderLabel = resolveProfileName(
						get(profiles).cache,
						incoming.senderDid,
						incoming.senderHandle
					);
					// Removed reactions, edits, receipts and unknown payloads have no words to show.
					if (!silent) {
						messages.clearTyping(convoId, incoming.senderDid);
						notifyIncomingMessage(senderLabel, incoming.content, convoId, {
							senderDid: incoming.senderDid,
							currentUserDid,
							onSelectConversation: handleSelectConvo,
							isProjected: true
						});
					}
				},
				(event) => {
					if (!isCurrentGlobal()) return;
					const e = event as {
						type: string;
						data?: unknown;
						reason?: string;
						conversationId?: string;
					};
					const selectedId = get(conversations).selectedId;
					if (e?.type === 'reaction') {
						messages.applyReaction(e.data as ReactionEvent);
					} else if (e?.type === 'typing') {
						messages.applyTyping(e.data as TypingEvent);
					} else if (e?.type === 'inviteLinksUpdated') {
						api.emitInviteLinksUpdated(e.data as InviteLinksUpdatedEvent);
					} else if (e?.type === 'joinRequestsUpdated') {
						api.emitJoinRequestsUpdated(e.data as JoinRequestsUpdatedEvent);
					} else if (e?.type === 'messagesChanged') {
						const changedId =
							typeof e.conversationId === 'string' && e.conversationId ? e.conversationId : null;
						refreshRequestConsent({ conversationId: changedId, throttle: true });
						if (changedId) {
							const lastMsgAt = lastOnMessageAtByConvo.get(changedId) ?? 0;
							const justRefreshed = Date.now() - lastMsgAt < 100;
							if (
								!justRefreshed &&
								shouldRefreshConversationMessages(
									changedId,
									selectedId,
									get(messages).byConversation
								)
							) {
								if (changedId === selectedId) {
									void messages.refreshLocal(changedId);
								} else {
									messages.markRoomDirty(changedId);
								}
							}
						} else if (selectedId) {
							void messages.refreshCached(selectedId);
						}
					} else if (e?.type === 'fetchNeeded') {
						const reason = e.reason ?? 'unknown';
						console.warn(`[catmos] WS decrypt failed (${reason}), fetching via HTTP`);
						const targetId =
							typeof e.conversationId === 'string' && e.conversationId
								? e.conversationId
								: selectedId;
						if (targetId) {
							void messages.fetchFromServer(targetId);
						}
					}
				},
				(rawStatus) => {
					if (!isCurrentGlobal()) return;
					const normalized = normalizeWsStatus(rawStatus);
					if (normalized.type === 'connecting') {
						connection.setConnecting();
					} else if (normalized.type === 'connected' || normalized.type === 'open') {
						if (
							isDemoActive() &&
							get(connection).state !== 'connecting' &&
							get(connection).state !== 'connected'
						) {
							return;
						}
						connection.setConnected();
					} else if (
						normalized.type === 'closed' ||
						normalized.type === 'error' ||
						normalized.type === 'disconnected'
					) {
						connection.setDisconnected(normalized.reason ?? normalized.type);
					}
				}
			);
		} catch (err) {
			console.error('[catmos] Global WebSocket subscribe failed:', err);
			connection.setDisconnected(err instanceof Error ? err.message : String(err));
			if (throwOnError) {
				throw err;
			}
		}
	}

	async function subscribeToConversation(
		convoId: string,
		options: { force?: boolean; switchToken?: number; throwOnError?: boolean } = {}
	) {
		const { force = false, switchToken } = options;
		if (!force && subscribedConvoId === convoId) return;

		const request = Symbol();
		subscription = request;
		const account = get(auth).user?.did;
		const isCurrent = () =>
			mounted &&
			subscription === request &&
			(switchToken === undefined || switchToken === activeSwitchToken) &&
			get(auth).user?.did === account &&
			get(conversations).selectedId === convoId;

		// Both Tauri and web use a single account-wide global WS started on login.
		// On Tauri, still tear down any prior per-convo handle; on web, never close
		// or reopen a per-room socket when switching rooms.
		if (isTauri && subscribedConvoId) {
			const previousId = subscribedConvoId;
			subscribedConvoId = null;
			await api.unsubscribeConversation(previousId).catch(() => {});
		}
		if (!isCurrent()) return;
		subscribedConvoId = convoId;

		if (
			isTauri &&
			(get(connection).state === 'connecting' || get(connection).state === 'reconnecting')
		) {
			connection.setConnected();
		}

		if (!isCurrent()) return;

		const latestConfirmed = findLatestConfirmedMessage(convoId);
		if (latestConfirmed) {
			saveCursor(convoId, latestConfirmed.id);
			const cursorVal = latestConfirmed.seq > 0 ? String(latestConfirmed.seq) : latestConfirmed.id;
			api.updateCursor(convoId, cursorVal).catch(() => {});
		}
		conversations.markConversationRead(convoId);
	}

	async function checkWelcome() {
		if (checkingWelcome) return;
		checkingWelcome = true;
		try {
			await conversations.load({ forceSync: true });
		} finally {
			checkingWelcome = false;
		}
	}

	async function handleQuarantineReset(convoId: string) {
		await quarantine.refresh(convoId);
		await conversations.load({ forceSync: true });
		await messages.fetchFromServer(convoId);
	}

	function handleLeftConversation() {
		setShowInspector(false);
		replyingTo = null;
		if (subscribedConvoId) {
			const prev = subscribedConvoId;
			subscribedConvoId = null;
			if (isTauri) {
				api.unsubscribeConversation(prev).catch(() => {});
			}
		}
	}

	async function handleResetLocalStorage() {
		const did = stripDidFragment($auth.user?.did) || undefined;
		await auth.deleteAccountData(did);
		resetUi();
	}

	function handleSignOutDialogClose() {
		if (signOutDialog) {
			signOutDialog.returnValue = '';
		}
	}

	async function confirmSignOut() {
		if (signingOut) return;
		signingOut = true;
		try {
			closeWithReset(signOutDialog, 'confirm');
			activeSwitchToken += 1;
			subscription = Symbol();
			globalSubscription = Symbol();
			lastOnMessageAtByConvo.clear();
			requestConsentGate.reset();
			platformWatermarks.reset();
			if (subscribedConvoId) {
				const prev = subscribedConvoId;
				subscribedConvoId = null;
				if (isTauri) {
					await api.unsubscribeConversation(prev).catch(() => {});
				}
			}
			await api.unsubscribeAllEvents().catch(() => {});
			replyingTo = null;
			blockReconcileRan = false;
			lastInitializedDid = null;
			await auth.logout();
			resetUi();
			announce('Signed out of Catbird Chat');
		} catch (err) {
			showToast({
				message: err instanceof Error ? err.message : 'Could not sign out cleanly.',
				tone: 'error'
			});
		} finally {
			signingOut = false;
		}
	}

	onMount(() => {
		mounted = true;
		setNotificationSelectHandler(handleSelectConvo);
		windowFocusTracker = createWindowFocusTracker({
			isTauri,
			onFocusGained: markSelectedConversationReadIfActive
		});

		if (!isDemoActive()) {
			connection.onReconnect(async () => {
				if (!mounted || !get(auth).user?.did) return;
				const targetId = get(conversations).selectedId ?? subscribedConvoId;
				if (!isTauri) {
					if (targetId) {
						await messages.fetchFromServer(targetId);
					}
					await subscribeGlobalEvents({ throwOnError: true });
					return;
				}
				if (!targetId) {
					await api.subscribeAllEvents();
					connection.setConnected();
					return;
				}
				await messages.fetchFromServer(targetId);
				await subscribeToConversation(targetId, { force: true, throwOnError: true });
			});
		}

		listenForEvent<Message>('mls-incoming-message', (payload) => {
			platformWatermarks.recordMessage(payload.conversationId, payload.sequenceNumber);
			void messages.refreshLocal(payload.conversationId);
			saveCursor(payload.conversationId, payload.id);
			const currentUserDid = get(auth).user?.did;
			const silent = isSilentIncoming(payload);
			conversations.applyMessageActivity(payload.conversationId, {
				text: payload.content,
				timestamp: payload.timestamp,
				isOwn: isSameAccountDid(payload.senderDid, currentUserDid),
				isSelected:
					get(conversations).selectedId === payload.conversationId && isWindowActiveForRead(),
				isSilent: silent,
				isProjected: true
			});
			const senderLabel = resolveProfileName(
				get(profiles).cache,
				payload.senderDid,
				payload.senderHandle
			);
			// Same rule as web: removed reactions and control payloads are never announced;
			// an added reaction is announced as "Reacted X to a message".
			if (silent) return;
			messages.clearTyping(payload.conversationId, payload.senderDid);
			notifyIncomingMessage(senderLabel, payload.content, payload.conversationId, {
				senderDid: payload.senderDid,
				currentUserDid,
				onSelectConversation: handleSelectConvo,
				isProjected: true
			});
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenMessage = unlisten;
		});

		listenForEvent<
			| 'ConversationsUpdated'
			| ({ MessagesUpdated?: { conversation_id: string } } & PlatformSecurityEventPayload)
		>('mls://platform-change', (event) => {
			if (event === 'ConversationsUpdated') {
				const activeDid = get(auth).user?.did;
				const current = get(selectedConversation);
				if (current?.awaitingLeaf) {
					void checkWelcome();
				} else {
					void conversations.load(false).then(() => {
						if (mounted && activeDid && get(auth).user?.did === activeDid) {
							platformWatermarks.seedFromConversations(get(conversations).items);
						}
					});
					void messages.refreshCached(current?.id);
				}
			} else if (typeof event === 'object' && event !== null) {
				if (event.MessagesUpdated) {
					refreshRequestConsent();
					void handlePlatformMessagesUpdated(event.MessagesUpdated.conversation_id);
				}
				if (
					event.UnrecognizedOwnDeviceDetected ||
					event.UnexpectedOwnLeafAdded ||
					event.PeerDeviceAdded ||
					event.PeerIdentityKeyChanged
				) {
					securityAlerts.applyPlatformChangeEvent(event, get(auth).user?.did);
				}
			}
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenMessagesChanged = unlisten;
		});

		listenForEvent<ReactionEvent>('mls-reaction-event', (payload) => {
			messages.applyReaction(payload);
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenReaction = unlisten;
		});

		listenForEvent<TypingEvent>('mls-typing-event', (payload) => {
			messages.applyTyping(payload);
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenTyping = unlisten;
		});

		listenForEvent<GroupResetEvent>('mls:group-reset', (payload) => {
			console.log('[catmos] Group reset event:', payload);
			conversations.load({ forceSync: true });
			if (get(conversations).selectedId === payload.convoId) {
				messages.fetchFromServer(payload.convoId);
			}
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenGroupReset = unlisten;
		});

		// Layer 3 quarantine live transitions
		listenForEvent<QuarantineEnteredEvent>('mls://quarantined', (payload) => {
			console.warn('[catmos] Conversation quarantined:', payload);
			quarantine.applyEnteredEvent(payload);
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenQuarantined = unlisten;
		});

		listenForEvent<QuarantineClearedEvent>('mls://quarantine-cleared', (payload) => {
			console.log('[catmos] Quarantine cleared:', payload);
			quarantine.applyClearedEvent(payload);
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenQuarantineCleared = unlisten;
		});

		// Backend reconnect loops stop on explicit auth/device/MLS failures;
		// surface the stable category so the banner offers the right recovery action.
		listenForEvent<string>('mls-ws-recovery', (payload) => {
			connection.setDisconnected(payload);
		}).then((unlisten) => {
			if (!mounted) {
				unlisten();
				return;
			}
			unlistenRecovery = unlisten;
		});
	});

	// Scope message cache per DID and initialize subscriptions & conversation list on login
	$effect(() => {
		const activeDid = $auth.user?.did;
		if (isDemoActive()) {
			return;
		}
		messages.setAccount(activeDid);
		if (!activeDid) {
			globalSubscription = Symbol();
			lastOnMessageAtByConvo.clear();
			requestConsentGate.reset();
			platformWatermarks.reset();
			lastInitializedDid = null;
			blockReconcileRan = false;
			return;
		}
		// Wait for automatic enrollment (web and desktop); `chatUsable` flips when it finishes.
		if (!chatUsable($chatEnrollment) || $chatEnrollment.did !== activeDid) {
			return;
		}
		if (lastInitializedDid === activeDid) return;
		lastInitializedDid = activeDid;
		platformWatermarks.reset();

		void subscribeGlobalEvents();

		void securityAlerts.refreshDevicesAndWitness(activeDid);

		conversations.load().then(() => {
			if (mounted && get(auth).user?.did === activeDid) {
				platformWatermarks.seedFromConversations(get(conversations).items);
			}
			if (!blockReconcileRan) {
				blockReconcileRan = true;
				reconcileBlockedConversations().catch((err) => {
					console.warn('[catmos] block reconciliation failed:', err);
				});
			}
		});
		// ctl #2: only discover workspaces on login if the user already opted into Workspaces.
		if (get(workspaces).optedIn) {
			void workspaces.refresh();
		}
	});

	// First run, or a state that needs the user (no Spaces, missing scopes, restore): welcome flow.
	$effect(() => {
		const activeDid = $auth.user?.did;
		if (!activeDid) return;
		if (isDemoActive() && document.documentElement.dataset.catmosWelcomeDemo !== 'true') return;
		const state = $chatEnrollment.state;
		const needsUser =
			state === 'blocked_spaces' || state === 'blocked_scopes' || state === 'needs_restore';
		if (!isWelcomeDone(activeDid) || needsUser) {
			void goto('/welcome', { replace: true });
		}
	});

	// Window title with unread prefix (zero em-dashes)
	$effect(() => {
		if (typeof document === 'undefined') return;
		const unread = $auth.user ? $totalUnreadCount : 0;
		document.title = formatWindowTitle(
			unread,
			$auth.user && currentConversation ? currentDisplayName : null
		);
	});

	// Sync browser/PWA app icon badge (Web Badging API; no-op on Tauri desktop)
	$effect(() => {
		const unread = $auth.user ? $totalUnreadCount : 0;
		void updateAppBadge(unread);
	});

	// Drop stale reply/edit/delete context if the target message leaves the visible window or is deleted
	$effect(() => {
		if (
			replyingTo &&
			!currentMessages.some((message) => message.id === replyingTo?.id && !message.deleted)
		) {
			replyingTo = null;
		}
		if (
			editingMessage &&
			!currentMessages.some((message) => message.id === editingMessage?.id && !message.deleted)
		) {
			editingMessage = null;
		}
		if (deletingMessage && !currentMessages.some((message) => message.id === deletingMessage?.id)) {
			deletingMessage = null;
		}
	});

	async function handleDeleteForEveryone(target: Message) {
		if (deletingBusy) return;
		deletingBusy = true;
		try {
			await messages.deleteMessageForEveryone(
				target.conversationId,
				target.id,
				target.sequenceNumber
			);
			if (editingMessage?.id === target.id) editingMessage = null;
			if (replyingTo?.id === target.id) replyingTo = null;
			deletingMessage = null;
			announce('Message deleted for everyone');
		} catch (err) {
			const msg = err instanceof Error ? err.message : 'Could not delete message.';
			showToast({ message: msg, tone: 'error' });
		} finally {
			deletingBusy = false;
		}
	}

	async function handleDeleteForMe(target: Message) {
		if (deletingBusy) return;
		deletingBusy = true;
		try {
			await messages.deleteMessageLocally(target.conversationId, target.id);
			void conversations.load(false);
			if (editingMessage?.id === target.id) editingMessage = null;
			if (replyingTo?.id === target.id) replyingTo = null;
			deletingMessage = null;
			announce('Message removed from this device');
		} catch (err) {
			const msg = err instanceof Error ? err.message : 'Could not remove message.';
			showToast({ message: msg, tone: 'error' });
		} finally {
			deletingBusy = false;
		}
	}

	// Track ONLY selectedId + account DID with stale-switch cancellation & cleanup
	$effect(() => {
		const selectedId = $selectedConversationId;
		const activeDid = signedInDid;
		replyingTo = null;
		editingMessage = null;
		deletingMessage = null;

		if (!activeDid || !selectedId || awaitingWelcome) {
			activeSwitchToken += 1;
			return;
		}

		const switchToken = ++activeSwitchToken;
		const demo = isDemoActive();
		let active = true;

		(async () => {
			const existingLoaded = get(messages).byConversation.get(selectedId);
			if (!demo || !existingLoaded || existingLoaded.length === 0) {
				await messages.load(selectedId);
			}
			if (!active || switchToken !== activeSwitchToken) return;

			if (!demo) {
				void api.warmSendServiceAuth(selectedId);
			}
			const wsConnected = get(connection).state === 'connected';
			const shouldFetch = !demo && messages.shouldFetchFromServer(selectedId, wsConnected);
			const serverCatchup = shouldFetch ? messages.fetchFromServer(selectedId) : Promise.resolve();
			await subscribeToConversation(selectedId, { switchToken });
			if (!active || switchToken !== activeSwitchToken) return;
			await serverCatchup;
			if (!active || switchToken !== activeSwitchToken) return;

			if (!demo) {
				await quarantine.refresh(selectedId);
			}
		})();

		return () => {
			active = false;
			subscription = Symbol();
			if (subscribedConvoId) {
				const prev = subscribedConvoId;
				subscribedConvoId = null;
				if (isTauri) {
					void api.unsubscribeConversation(prev).catch(() => {});
				}
			}
		};
	});

	$effect(() => {
		if (!$auth.user || !awaitingWelcome) return;
		const timer = setInterval(() => void checkWelcome(), 10_000);
		return () => clearInterval(timer);
	});

	// Auto-clear search highlight after animation window so repeated jumps work cleanly
	$effect(() => {
		const id = $ui.highlightMessageId;
		if (highlightClearTimer !== null) {
			clearTimeout(highlightClearTimer);
			highlightClearTimer = null;
		}
		if (id) {
			highlightClearTimer = setTimeout(() => {
				setHighlightMessageId(null);
			}, 2600);
		}
	});

	// Keep keyboard focus out of the hidden sidebar pane on collapse and return it on expand
	$effect(() => {
		const collapsed = $ui.sidebarCollapsed;
		if (prevSidebarCollapsed === undefined) {
			prevSidebarCollapsed = collapsed;
			return;
		}
		if (collapsed === prevSidebarCollapsed) return;
		prevSidebarCollapsed = collapsed;

		if (typeof document === 'undefined') return;
		const active = document.activeElement;
		if (collapsed) {
			if (!active || active === document.body || active.closest('.sidebar-pane')) {
				void focusAfterTick(() =>
					document.querySelector<HTMLElement>('.desktop-expand-btn, .expand-sidebar-btn')
				);
			}
		} else if (
			!active ||
			active === document.body ||
			active.closest('.desktop-expand-btn, .expand-sidebar-btn')
		) {
			void focusAfterTick('.sidebar-collapse-btn');
		}
	});

	onDestroy(() => {
		mounted = false;
		setNotificationSelectHandler(null);
		windowFocusTracker?.destroy();
		windowFocusTracker = null;
		if (highlightClearTimer !== null) {
			clearTimeout(highlightClearTimer);
		}
		unlistenMessage?.();
		unlistenMessagesChanged?.();
		unlistenReaction?.();
		unlistenTyping?.();
		unlistenGroupReset?.();
		unlistenQuarantined?.();
		unlistenQuarantineCleared?.();
		unlistenRecovery?.();
		globalSubscription = Symbol();
		lastOnMessageAtByConvo.clear();
		platformWatermarks.reset();
		if (subscribedConvoId) {
			if (isTauri) {
				api.unsubscribeConversation(subscribedConvoId).catch(() => {});
			}
			subscribedConvoId = null;
		}
		api.unsubscribeAllEvents().catch(() => {});
	});
</script>

{#if !$auth.user}
	<AuthScreen />
{:else}
	<div
		class="app-shell"
		class:sidebar-collapsed={$ui.sidebarCollapsed}
		class:mobile-chat-view={Boolean(currentConversation)}
	>
		<div class="rail-pane">
			<WorkspaceRail
				onSelectDms={handleSelectDms}
				onSelectWorkspace={handleSelectWorkspace}
				onOpenCreateModal={() => openWorkspaceModal('create')}
			/>
		</div>

		<div class="sidebar-pane">
			{#if $workspaces.selectedWorkspaceDid !== null}
				<ChannelSidebar
					workspace={$activeWorkspace}
					onSelectChannel={handleSelectWorkspaceChannel}
					onOpenWorkspaceModal={openWorkspaceModal}
					onOpenSettings={openSettings}
					onToggleCollapse={toggleSidebar}
					onRequestSignOut={() => signOutDialog?.showModal()}
				/>
			{:else}
				<Sidebar
					onSelectConversation={handleSelectConvo}
					onOpenNewConversation={openNewConversation}
					onOpenCommandPalette={openCommandPalette}
					onOpenSettings={openSettings}
					onOpenInspector={(id: string) => {
						handleSelectConvo(id);
						setShowInspector(true);
					}}
					onToggleCollapse={toggleSidebar}
					onRequestSignOut={() => signOutDialog?.showModal()}
				/>
			{/if}
		</div>

		<main id="main-thread" tabindex="-1" class="main-content">
			<ConnectionStatus />
			<DeviceSecurityBanner />

			{#if blockedByUnauthenticatedGroupMember && $workspaces.activeGroupSession}
				{@const gs = $workspaces.activeGroupSession}
				<section
					class="member-signin-gate"
					aria-labelledby="member-signin-gate-title"
					data-testid="unauthenticated-member-prompt"
				>
					<span class="member-gate-icon" aria-hidden="true">
						<Icon name="shield-alert" size={28} />
					</span>
					<h1 id="member-signin-gate-title" class="member-gate-title">
						Sign in as @{(gs.memberHandle ?? gs.memberDid).replace(/^@/, '')} to open Chat
					</h1>
					<p class="member-gate-copy">
						You are currently acting as @{gs.groupHandle.replace(/^@/, '')} via @{(
							gs.memberHandle ?? gs.memberDid
						).replace(/^@/, '')}. Atmosphere Group accounts never hold MLS encryption keys; sign in
						with your personal account to read or send encrypted messages.
					</p>
					<button
						type="button"
						class="catmos-btn-primary"
						data-testid="member-gate-signin-btn"
						onclick={() => handleSignInAsApprovingMember(gs)}
					>
						Sign in as @{(gs.memberHandle ?? gs.memberDid).replace(/^@/, '')}
					</button>
				</section>
			{:else if currentConversation}
				<div class="thread-workspace">
					<div class="thread-column">
						<ChatHeader
							conversation={currentConversation}
							sidebarCollapsed={$ui.sidebarCollapsed}
							showInspector={$ui.showInspector}
							onBack={handleMobileBack}
							onExpandSidebar={toggleSidebar}
							onOpenSearch={openCommandPalette}
							onToggleInspector={toggleInspector}
						/>

						<RosterDriftBanner onSignInAsMember={handleSignInAsApprovingMember} />

						<GroupThreadBanners
							conversation={currentConversation}
							isAdmin={inviteAdminConversationId === currentConversation.id}
							refreshPending={!$ui.showInspector}
							{checkingWelcome}
							onCheckWelcome={checkWelcome}
							onReviewRequests={() => setShowInspector(true, 'join-requests')}
							onOpenInviteSettings={() => setShowInspector(true, 'invite-links')}
						/>

						{#if currentQuarantine}
							<QuarantineBanner
								conversationId={currentConversation.id}
								state={currentQuarantine}
								onResetComplete={() => handleQuarantineReset(currentConversation.id)}
							/>
						{/if}

						{#if currentConversation.directRequest}
							<section class="direct-request" aria-label="Message request">
								<h2>Message request</h2>
								{#if currentConversation.directRequest.preview}
									<p>{currentConversation.directRequest.preview}</p>
								{/if}
								{#if currentConversation.directRequest.consent === 'incomingPending'}
									<div class="direct-request-actions">
										<button
											class="catmos-btn-primary"
											disabled={resolvingRequest !== null}
											onclick={() => resolvePendingRequest(currentConversation!, true)}
										>
											Accept
										</button>
										<button
											class="catmos-btn-secondary"
											disabled={resolvingRequest !== null}
											onclick={() => resolvePendingRequest(currentConversation!, false)}
										>
											Decline
										</button>
									</div>
								{:else if currentConversation.directRequest.consent === 'openingUnavailable'}
									<p role="status">The first message is unavailable on this device.</p>
								{:else}
									<p role="status">Waiting for the recipient to accept.</p>
								{/if}
							</section>
						{:else}
							<MessageList
								conversation={currentConversation}
								highlightMessageId={$ui.highlightMessageId}
								onReply={(msg) => {
									editingMessage = null;
									replyingTo = msg;
								}}
								onEdit={(msg) => {
									replyingTo = null;
									editingMessage = msg;
								}}
								onDelete={(msg) => {
									deletingMessage = msg;
								}}
							/>

							<Composer
								conversationId={currentConversation.id}
								replyTo={replyingTo}
								{editingMessage}
								disabled={awaitingWelcome || Boolean(currentQuarantine) || channelPostDisabled}
								offline={$connection.state === 'offline'}
								disabledReason={composerDisabledReason}
								onCancelReply={() => {
									replyingTo = null;
								}}
								onCancelEdit={() => {
									editingMessage = null;
								}}
							/>
						{/if}
					</div>

					{#if $ui.showInspector}
						<ConversationInspector
							conversation={currentConversation}
							open={$ui.showInspector}
							focusSection={$ui.inspectorFocusSection}
							onInviteAdminChange={(id) => {
								inviteAdminConversationId = id;
							}}
							onStartGroupWith={(peer) => openNewConversation({ mode: 'group', members: [peer] })}
							onClose={() => setShowInspector(false)}
							onLeftConversation={handleLeftConversation}
						/>
					{/if}
				</div>
			{:else}
				<div class="empty-column">
					{#if $ui.sidebarCollapsed}
						<div class="empty-toolbar">
							<button
								type="button"
								class="catmos-btn-ghost expand-sidebar-btn"
								onclick={toggleSidebar}
								title={`Show sidebar (${formatShortcut('B')})`}
							>
								<Icon name="sidebar" size={18} />
								<span>Conversations</span>
								<span class="visually-hidden"> sidebar</span>
							</button>
						</div>
					{/if}
					<RosterDriftBanner onSignInAsMember={handleSignInAsApprovingMember} />
					<EmptyWorkspace
						onOpenNewConversation={openNewConversation}
						onOpenCommandPalette={openCommandPalette}
					/>
				</div>
			{/if}
		</main>
	</div>

	<DeleteMessageDialog
		message={deletingMessage}
		isOwn={Boolean(
			deletingMessage &&
			(deletingMessage.isOwn || isSameAccountDid(deletingMessage.senderDid, $auth.user?.did))
		)}
		allowDeleteForEveryone={$runtimeCapabilities.deleteForEveryone}
		canDeleteForMe={$runtimeCapabilities.localDelete}
		busy={deletingBusy}
		onDeleteForEveryone={handleDeleteForEveryone}
		onDeleteForMe={handleDeleteForMe}
		onClose={() => {
			if (!deletingBusy) deletingMessage = null;
		}}
	/>

	<WorkspaceCreateModal
		open={$ui.showWorkspaceModal}
		initialTab={$ui.workspaceModalTab}
		onClose={closeWorkspaceModal}
	/>

	<NewConversationDialog
		open={$ui.showNewConversation}
		initialConfig={$ui.newConversationInitial}
		onClose={closeNewConversation}
		onCreated={(id: string) => {
			handleSelectConvo(id);
			closeNewConversation();
		}}
	/>

	<CommandPalette
		open={$ui.showCommandPalette}
		onClose={closeCommandPalette}
		onSelectConversation={(id: string) => {
			workspaces.selectDms();
			handleSelectConvo(id);
			closeCommandPalette();
		}}
		onSelectWorkspace={(groupDid: string) => {
			handleSelectWorkspace(groupDid);
			closeCommandPalette();
		}}
		onSelectWorkspaceChannel={(groupDid: string, channel: ChannelRecordDto) => {
			void handleSelectWorkspaceChannel(groupDid, channel);
			closeCommandPalette();
		}}
		onJumpToMessage={(convoId: string, msgId: string) => {
			handleSelectConvo(convoId);
			setHighlightMessageId(msgId);
			closeCommandPalette();
		}}
		onOpenNewConversation={() => {
			closeCommandPalette();
			openNewConversation();
		}}
		onOpenWorkspaceModal={() => {
			closeCommandPalette();
			openWorkspaceModal('create');
		}}
		onOpenSettings={() => {
			closeCommandPalette();
			openSettings();
		}}
		onToggleInspector={() => {
			closeCommandPalette();
			toggleInspector();
		}}
	/>

	<SettingsDialog
		open={$ui.showSettings}
		initialTab={$ui.settingsTab}
		onClose={closeSettings}
		onRequestSignOut={() => {
			closeSettings();
			signOutDialog?.showModal();
		}}
		onResetLocalStorage={handleResetLocalStorage}
	/>

	<dialog
		bind:this={signOutDialog}
		class="catmos-dialog sign-out-dialog"
		aria-labelledby="sign-out-dialog-title"
		closedby="any"
		use:useDialogLightDismiss
		onclose={handleSignOutDialogClose}
	>
		<div class="dialog-inner">
			<h1 id="sign-out-dialog-title" class="dialog-title">Sign out of Catbird Chat?</h1>
			<p class="dialog-copy">
				You will need to sign in with Bluesky again to read or send encrypted messages on this
				device.
			</p>
			<div class="dialog-actions">
				<button
					type="button"
					class="catmos-btn-secondary"
					use:useDialogSafeAutofocus
					onclick={() => closeWithReset(signOutDialog, 'cancel')}
				>
					Cancel
				</button>
				<button
					type="button"
					class="catmos-btn-danger"
					disabled={signingOut}
					onclick={confirmSignOut}
				>
					{signingOut ? 'Signing out...' : 'Sign out'}
				</button>
			</div>
		</div>
	</dialog>
{/if}

<style>
	.direct-request {
		margin: auto;
		max-width: 32rem;
		padding: var(--space-4);
		overflow-wrap: anywhere;
	}
	.direct-request-actions {
		display: flex;
		gap: var(--space-2);
		margin-top: var(--space-3);
	}

	.app-shell {
		display: flex;
		block-size: 100dvh;
		inline-size: 100%;
		overflow: hidden;
		background: var(--bg-app);
	}

	.rail-pane {
		display: flex;
		flex-shrink: 0;
		block-size: 100%;
	}

	.sidebar-pane {
		display: flex;
		flex-shrink: 0;
		inline-size: var(--sidebar-width);
		block-size: 100%;
		min-inline-size: 0;
	}

	.member-signin-gate {
		margin: auto;
		max-inline-size: 28rem;
		padding: var(--space-8) var(--space-6);
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		gap: var(--space-3);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-md);
	}

	.member-gate-icon {
		inline-size: 3.5rem;
		block-size: 3.5rem;
		border-radius: var(--radius-lg);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--warning-bg);
		color: var(--warning-text);
	}

	.member-gate-title {
		font-size: var(--text-heading);
		font-weight: 650;
		color: var(--text-primary);
		margin: 0;
	}

	.member-gate-copy {
		font-size: var(--text-sm);
		line-height: 1.5;
		color: var(--text-secondary);
		margin: 0;
	}

	.app-shell.sidebar-collapsed .sidebar-pane {
		display: none;
	}

	.main-content {
		flex: 1;
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
		min-block-size: 0;
		block-size: 100%;
		background: var(--bg-chat);
		position: relative;
	}

	.thread-workspace {
		flex: 1;
		display: flex;
		min-inline-size: 0;
		min-block-size: 0;
		overflow: hidden;
	}

	.thread-column {
		flex: 1;
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
		min-block-size: 0;
		overflow: hidden;
	}

	.empty-column {
		flex: 1;
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
		min-block-size: 0;
	}

	.empty-toolbar {
		display: flex;
		align-items: center;
		padding: var(--space-3) var(--space-4) 0;
	}

	.expand-sidebar-btn {
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-secondary);
	}

	.expand-sidebar-btn:hover {
		color: var(--text-primary);
	}

	/* Sign-out confirmation modal */
	.sign-out-dialog {
		inline-size: min(25rem, calc(100vw - 2rem));
	}

	.dialog-inner {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-6);
	}

	.dialog-title {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.dialog-copy {
		font-size: var(--text-sm);
		line-height: 1.5;
		color: var(--text-secondary);
		max-inline-size: 48ch;
	}

	.dialog-actions {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
	}

	/* Mobile drill-down (< 768px) */
	@media (max-width: 767px) {
		.sidebar-pane {
			flex: 1;
			inline-size: auto;
		}

		.app-shell.sidebar-collapsed .sidebar-pane {
			display: flex;
		}

		.app-shell.mobile-chat-view .rail-pane,
		.app-shell.mobile-chat-view .sidebar-pane {
			display: none;
		}

		.app-shell:not(.mobile-chat-view) .main-content {
			display: none;
		}

		.empty-toolbar {
			display: none;
		}
	}

	/* Progressive directional view transitions on mobile navigation */
	@media (prefers-reduced-motion: no-preference) {
		:global(html[data-nav-direction='forward'])::view-transition-old(root) {
			animation: catmos-slide-out-start 180ms var(--ease-out) both;
		}
		:global(html[data-nav-direction='forward'])::view-transition-new(root) {
			animation: catmos-slide-in-end 200ms var(--ease-out) both;
		}
		:global(html[data-nav-direction='backward'])::view-transition-old(root) {
			animation: catmos-slide-out-end 180ms var(--ease-out) both;
		}
		:global(html[data-nav-direction='backward'])::view-transition-new(root) {
			animation: catmos-slide-in-start 200ms var(--ease-out) both;
		}
	}

	@keyframes catmos-slide-out-start {
		to {
			transform: translateX(-8%);
			opacity: 0.7;
		}
	}

	@keyframes catmos-slide-in-end {
		from {
			transform: translateX(12%);
			opacity: 0.7;
		}
	}

	@keyframes catmos-slide-out-end {
		to {
			transform: translateX(12%);
			opacity: 0.7;
		}
	}

	@keyframes catmos-slide-in-start {
		from {
			transform: translateX(-8%);
			opacity: 0.7;
		}
	}
</style>
