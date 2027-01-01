<script lang="ts">
	import '../app.css';
	import { onDestroy, onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { page } from '$app/state';
	import Icon from '#lib/components/Icon.svelte';
	import LiveAnnouncer from '#lib/components/LiveAnnouncer.svelte';
	import TabBlockedMessage from '#lib/components/TabBlockedMessage.svelte';
	import TabPausedBanner from '#lib/components/TabPausedBanner.svelte';
	import ToastHost from '#lib/components/ToastHost.svelte';
	import { auth, authRestoreSettled } from '#lib/stores/auth.ts';
	import { connection } from '#lib/stores/connection.ts';
	import { chatEnrollment, chatUsable } from '#lib/stores/enrollment.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { inviteLinksUi } from '#lib/stores/invite-links.ts';
	import { applyPreferencesToDom, preferences } from '#lib/stores/preferences.ts';
	import {
		acquireTabLock,
		type TabLockController,
		type TabLockStatus
	} from '#lib/stores/tab-lock.ts';
	import { isLockFreeUtilityRoute, isOAuthCallbackRoute } from '#lib/tab-lock.ts';
	import {
		closeCommandPalette,
		openCommandPalette,
		openNewConversation,
		openSettings,
		setSidebarCollapsed,
		toggleInspector,
		toggleSidebar,
		ui
	} from '#lib/stores/ui.ts';
	import { workspaces } from '#lib/stores/workspaces.ts';
	import { focusSkipLinkTarget } from '#lib/skip-link.ts';
	import { describeChatError } from '#lib/chat-errors.ts';
	import * as api from '#lib/wasm.ts';
	import { isTauri } from '#lib/wasm.ts';

	let { children } = $props();

	let tabLockStatus = $state<TabLockStatus>('acquiring');
	let takingOverTab = $state(false);
	let takeoverError = $state<string | null>(null);
	let resumingTab = $state(false);
	let resumeError = $state<string | null>(null);
	let initError = $state<string | null>(null);
	let retryingInit = $state(false);
	let resettingStorage = $state(false);
	let resetError = $state<string | null>(null);

	let tabLockController: TabLockController | undefined = undefined;
	let takeoverTimeout: ReturnType<typeof setTimeout> | undefined = undefined;
	let resumeTimeout: ReturnType<typeof setTimeout> | undefined = undefined;
	let tabSessionBootstrapped = false;
	let demoActive = false;
	let disposed = false;
	let unlistenInviteChanges: (() => void) | undefined;
	let unlistenTauriChanges: (() => void) | undefined;

	type InvitePlatformChange = {
		InviteLinksUpdated?: { conversation_id: string };
		JoinRequestsUpdated?: {
			conversation_id: string;
			kind: string;
			join_request_id: string;
		};
	};

	const isSettingsRoute = $derived(page.url.pathname.startsWith('/settings/'));
	const isLockFreeRoute = $derived(isLockFreeUtilityRoute(page.url.pathname, Boolean($auth.user)));

	const isApple =
		typeof navigator !== 'undefined' && /Mac|iPhone|iPad|iPod/i.test(navigator.userAgent);

	function cycleConversation(direction: -1 | 1) {
		const convState = get(conversations);
		if (convState.items.length === 0) return;

		const pinnedSet = new Set(get(preferences).pinnedIds);
		const ordered = [
			...convState.items.filter((c) => pinnedSet.has(c.id)),
			...convState.items.filter((c) => !pinnedSet.has(c.id))
		];
		if (ordered.length === 0) return;

		const currentIdx = ordered.findIndex((c) => c.id === convState.selectedId);
		let nextIdx: number;
		if (currentIdx === -1) {
			nextIdx = direction > 0 ? 0 : ordered.length - 1;
		} else {
			nextIdx = (currentIdx + direction + ordered.length) % ordered.length;
		}
		conversations.select(ordered[nextIdx].id);
	}

	function handleGlobalKeydown(e: KeyboardEvent) {
		// Never hijack Escape; native <dialog> and [popover] handle Escape directly.
		if (e.key === 'Escape') return;
		if (!get(auth).user) return;
		if (page.url.pathname !== '/') return;

		const hasOpenDialog =
			typeof document !== 'undefined' && document.querySelector('dialog[open]') !== null;

		if (e.altKey && !e.metaKey && !e.ctrlKey && !e.shiftKey) {
			if (hasOpenDialog) return;
			if (e.key === 'ArrowUp') {
				e.preventDefault();
				if (get(workspaces).selectedWorkspaceDid !== null) {
					workspaces.walkChannel(-1);
				} else {
					cycleConversation(-1);
				}
				return;
			}
			if (e.key === 'ArrowDown') {
				e.preventDefault();
				if (get(workspaces).selectedWorkspaceDid !== null) {
					workspaces.walkChannel(1);
				} else {
					cycleConversation(1);
				}
				return;
			}
		}

		const mod = isApple ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
		if (!mod || e.altKey) return;

		const key = e.key.toLowerCase();
		switch (key) {
			case 'k':
				e.preventDefault();
				if (get(ui).showCommandPalette) {
					closeCommandPalette();
				} else {
					openCommandPalette();
				}
				break;
			case 'n':
				e.preventDefault();
				if (get(ui).sidebarCollapsed) {
					setSidebarCollapsed(false);
				}
				openNewConversation();
				break;
			case 'b':
				e.preventDefault();
				toggleSidebar();
				break;
			case ',':
				e.preventDefault();
				openSettings();
				break;
			case 'i':
				if (get(conversations).selectedId) {
					e.preventDefault();
					toggleInspector();
				}
				break;
		}
	}

	function triggerBrowserCatchupSync(reason: 'visibility' | 'online') {
		if (isTauri) return;
		const user = get(auth).user;
		if (!user) return;
		if (!demoActive && !chatUsable(get(chatEnrollment))) return;
		const connState = get(connection).state;
		if (reason !== 'online' && connState === 'offline') return;
		if (demoActive && connState !== 'connected') return;

		api.runDeferredRecovery().catch((err) => {
			console.warn(`[catmos] ${reason} recovery failed:`, err);
		});
	}

	function handleVisibilityChange() {
		if (typeof document === 'undefined' || document.visibilityState !== 'visible') return;
		triggerBrowserCatchupSync('visibility');
	}

	function handleOnline() {
		triggerBrowserCatchupSync('online');
	}

	async function handleResetStorage() {
		if (resettingStorage || retryingInit) return;
		resettingStorage = true;
		resetError = null;
		try {
			await auth.logout();
			window.location.reload();
		} catch (err) {
			console.error('[catmos] local storage reset failed:', err);
			resetError = describeChatError(err, 'Could not reset local storage.').message;
			resettingStorage = false;
		}
	}

	function clearHandoffTimers() {
		if (takeoverTimeout !== undefined) {
			clearTimeout(takeoverTimeout);
			takeoverTimeout = undefined;
		}
		if (resumeTimeout !== undefined) {
			clearTimeout(resumeTimeout);
			resumeTimeout = undefined;
		}
	}

	function handleRequestTakeover() {
		if (takingOverTab) return;
		takingOverTab = true;
		takeoverError = null;
		clearHandoffTimers();
		if (demoActive) {
			tabLockStatus = 'granted';
			takingOverTab = false;
			return;
		}
		tabLockController?.requestTakeover();
		takeoverTimeout = setTimeout(() => {
			if (!disposed && tabLockStatus !== 'granted') {
				takingOverTab = false;
				takeoverError =
					'The other tab did not respond yet. Close the other Catbird Chat tab or try again.';
			}
		}, 5_000);
	}

	function handleResumeTab() {
		if (resumingTab) return;
		resumingTab = true;
		resumeError = null;
		clearHandoffTimers();
		if (demoActive) {
			tabLockStatus = 'granted';
			resumingTab = false;
			return;
		}
		void tabLockController?.resume();
		resumeTimeout = setTimeout(() => {
			if (!disposed && tabLockStatus !== 'granted') {
				resumingTab = false;
				resumeError =
					'Could not reclaim the session yet. Close the other Catbird Chat tab or try again.';
			}
		}, 5_000);
	}

	// Route-reactive bootstrap defers session restore on /auth/callback and /oauth/permission-callback.
	function isOAuthCallbackPath(pathname: string): boolean {
		return isOAuthCallbackRoute(pathname);
	}

	async function bootstrapTabSession(force = false) {
		if (!force && (tabSessionBootstrapped || get(authRestoreSettled))) return;
		tabSessionBootstrapped = true;
		initError = null;
		resetError = null;

		try {
			// The encrypted client is opened exactly once, by `ensureChatEnrolled`, which the auth
			// store starts after a successful restore. Nothing here touches OPFS or MLS.
			await auth.tryRestore();
		} catch (err) {
			console.error('[catmos] session bootstrap failed:', err);
			initError = describeChatError(
				err,
				'Catbird Chat could not finish starting. Try again.'
			).message;
		}
	}

	async function handleRetryInit() {
		if (retryingInit || resettingStorage) return;
		retryingInit = true;
		try {
			await bootstrapTabSession(true);
		} finally {
			retryingInit = false;
		}
	}

	$effect(() => {
		const status = tabLockStatus;
		const pathname = page.url.pathname;
		if (demoActive || status !== 'granted' || isOAuthCallbackPath(pathname)) return;
		if (tabSessionBootstrapped || $authRestoreSettled) return;
		void bootstrapTabSession();
	});

	onMount(async () => {
		applyPreferencesToDom();
		const offInvite = api.onInviteLinksUpdated(({ conversationId }) => {
			inviteLinksUi.bumpConversationRevision(conversationId);
		});
		const offRequest = api.onJoinRequestsUpdated(({ conversationId }) => {
			inviteLinksUi.bumpConversationRevision(conversationId);
		});
		unlistenInviteChanges = () => {
			offInvite();
			offRequest();
		};
		void api
			.listenForEvent<InvitePlatformChange | string>('mls://platform-change', (event) => {
				if (typeof event === 'string') return;
				if (event.InviteLinksUpdated) {
					api.emitInviteLinksUpdated({
						conversationId: event.InviteLinksUpdated.conversation_id
					});
				}
				if (event.JoinRequestsUpdated) {
					const request = event.JoinRequestsUpdated;
					api.emitJoinRequestsUpdated({
						conversationId: request.conversation_id,
						kind: request.kind,
						joinRequestId: request.join_request_id
					});
				}
			})
			.then((unlisten) => {
				if (disposed) unlisten();
				else unlistenTauriChanges = unlisten;
			})
			.catch((err) => console.warn('[catmos] invite change listener failed:', err));
		window.addEventListener('keydown', handleGlobalKeydown);
		window.addEventListener('online', handleOnline);
		document.addEventListener('visibilitychange', handleVisibilityChange);

		if (import.meta.env.DEV) {
			try {
				const { maybeBootDemoHarness } = await import('#lib/dev/demo-harness.ts');
				const demo = await maybeBootDemoHarness();
				if (demo.active) {
					demoActive = true;
					document.documentElement.dataset.catmosDemo = 'true';
					if (demo.overrideInitError) {
						initError = describeChatError(
							demo.overrideInitError,
							'Catbird Chat could not finish starting. Try again.'
						).message;
						tabLockStatus = 'granted';
						return;
					}
					if (demo.overrideTabLock === 'blocked') {
						tabLockStatus = 'blocked';
						return;
					}
					if (demo.overrideTabLock === 'paused') {
						tabLockStatus = 'paused';
						return;
					}
					tabLockStatus = 'granted';
					return;
				}
			} catch (err) {
				console.warn('[catmos] demo harness boot skipped:', err);
			}
		}

		// Gate 9: await exclusive navigator.locks mutex without lock stealing,
		// with cooperative BroadcastChannel hand-off and lock-free utility routes.
		if (!isTauri) {
			const controller = acquireTabLock(
				(status) => {
					tabLockStatus = status;
					if (status === 'granted') {
						clearHandoffTimers();
						takingOverTab = false;
						takeoverError = null;
						resumingTab = false;
						resumeError = null;
					} else if (status === 'paused') {
						clearHandoffTimers();
						takingOverTab = false;
						resumingTab = false;
					}
				},
				'session',
				{
					onYield: async () => {
						tabSessionBootstrapped = false;
						authRestoreSettled.set(false);
						await api.suspendWorkerForTabHandoff();
					}
				}
			);
			tabLockController = controller;

			await controller.ready;
		} else {
			tabLockStatus = 'granted';
		}
	});

	onDestroy(() => {
		disposed = true;
		clearHandoffTimers();
		unlistenInviteChanges?.();
		unlistenTauriChanges?.();
		if (typeof window !== 'undefined') {
			window.removeEventListener('keydown', handleGlobalKeydown);
			window.removeEventListener('online', handleOnline);
		}
		if (typeof document !== 'undefined') {
			document.removeEventListener('visibilitychange', handleVisibilityChange);
		}
		tabLockController?.release();
		tabLockController = undefined;
	});
	function handleSkipLinkClick(event: MouseEvent) {
		if (typeof document === 'undefined') return;
		focusSkipLinkTarget(document, event);
	}
</script>

<a href="#main-thread" class="skip-link" onclick={handleSkipLinkClick}>Skip to content</a>
<LiveAnnouncer />
<ToastHost />

{#if initError}
	<main id="main-thread" tabindex="-1" class="status-shell">
		<section class="status-card" aria-labelledby="init-error-heading">
			<span class="status-icon squircle" aria-hidden="true">
				<Icon name="shield-alert" size={26} />
			</span>
			<h1 id="init-error-heading" class="status-heading">Could not start Catbird Chat</h1>
			<p class="status-message">{initError}</p>

			{#if resetError}
				<p class="reset-error" role="alert">{resetError}</p>
			{/if}

			<div class="status-actions">
				<button
					type="button"
					class="catmos-btn-primary retry-btn"
					disabled={retryingInit || resettingStorage}
					onclick={handleRetryInit}
				>
					{#if retryingInit}
						<progress class="catmos-progress btn-progress" aria-label="Retrying startup"></progress>
						<span>Retrying...</span>
					{:else}
						<span>Retry</span>
					{/if}
				</button>

				<button
					type="button"
					class="catmos-btn-danger reset-btn"
					disabled={retryingInit || resettingStorage}
					onclick={handleResetStorage}
				>
					{#if resettingStorage}
						<progress class="catmos-progress btn-progress" aria-label="Resetting local storage"
						></progress>
						<span>Resetting local storage...</span>
					{:else}
						<span>Reset local storage and reload</span>
					{/if}
				</button>
			</div>
		</section>
	</main>
{:else if !isLockFreeRoute && tabLockStatus === 'blocked'}
	<TabBlockedMessage
		onTakeover={handleRequestTakeover}
		takingOver={takingOverTab}
		{takeoverError}
	/>
{:else if !isLockFreeRoute && tabLockStatus === 'paused'}
	<TabPausedBanner onResume={handleResumeTab} resuming={resumingTab} {resumeError} />
{:else if !isLockFreeRoute && tabLockStatus === 'acquiring'}
	<main id="main-thread" tabindex="-1" class="status-shell">
		<div class="acquiring-state" role="status" aria-live="polite">
			<progress class="catmos-progress acquiring-progress" aria-label="Preparing secure storage"
			></progress>
			<p class="acquiring-label">Preparing secure storage...</p>
		</div>
	</main>
{:else if isSettingsRoute}
	<main id="main-thread" tabindex="-1" class="subroute-shell">
		{@render children()}
	</main>
{:else}
	{@render children()}
{/if}

<style>
	.subroute-shell {
		block-size: 100dvh;
		inline-size: 100%;
		overflow-y: auto;
		scroll-padding-block-start: calc(var(--header-height) + var(--space-4));
		background: var(--bg-app);
	}

	.status-shell {
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		align-items: safe center;
		justify-content: center;
		padding: var(--space-6) var(--space-4);
		background: var(--bg-app);
	}

	.status-card {
		inline-size: 100%;
		max-inline-size: 27rem;
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		gap: var(--space-3);
		padding: var(--space-8) var(--space-6);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-md);
	}

	.status-icon {
		inline-size: 3.5rem;
		block-size: 3.5rem;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--danger-bg);
		color: var(--danger-text);
		margin-block-end: var(--space-1);
	}

	.status-heading {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
		text-wrap: balance;
	}

	.status-message {
		font-size: var(--text-sm);
		line-height: 1.5;
		color: var(--text-secondary);
		word-break: break-word;
		max-inline-size: 42ch;
	}

	.reset-error {
		font-size: var(--text-sm);
		color: var(--danger-text);
		line-height: 1.45;
		word-break: break-word;
	}

	.status-actions {
		margin-block-start: var(--space-2);
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.retry-btn,
	.reset-btn {
		inline-size: 100%;
		min-block-size: 2.75rem;
	}

	.btn-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}

	.acquiring-state {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-3);
	}

	.acquiring-progress {
		inline-size: 1.75rem;
		block-size: 1.75rem;
	}

	.acquiring-label {
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}
</style>
