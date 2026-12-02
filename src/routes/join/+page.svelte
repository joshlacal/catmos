<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import Icon from '#lib/components/Icon.svelte';
	import WelcomeShell from '#lib/components/welcome/WelcomeShell.svelte';
	import BlockedCard from '#lib/components/welcome/BlockedCard.svelte';
	import StepRestore from '#lib/components/welcome/StepRestore.svelte';
	import { hostFromMessage, isBlockedState } from '#lib/components/welcome/welcome-flow.ts';
	import { plainBackupMessage } from '#lib/backup-actions.ts';
	import { describeInviteLinkError } from '#lib/chat-errors.ts';
	import {
		clearPendingInviteLink,
		consumePendingInviteAutoRedeem,
		decodeInviteLinkInput,
		fetchAndDecryptPublicInvitePreview,
		inactiveInviteReasonCopy,
		markOAuthReturnToJoin,
		readPendingInviteLink,
		savePendingInviteLink
	} from '#lib/invite-links.ts';
	import {
		detectPasskeyPrfCapability,
		REQUIRED_LABYRINTH_OAUTH_SCOPES
	} from '#lib/labyrinth-ui.ts';
	import { setWelcomeDone } from '#lib/onboarding.ts';
	import { auth, authRestoreSettled, validateLoginIdentifier } from '#lib/stores/auth.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { chatEnrollment, chatUsable, type ChatEnrollment } from '#lib/stores/enrollment.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import type { InviteLinkPreviewInfo, OwnJoinRequestInfo } from '#lib/tauri.ts';
	import * as api from '#lib/wasm.ts';
	import { isTauri } from '#lib/wasm.ts';

	let rawInviteInput = $state<string | null>(null);
	let parseError = $state<string | null>(null);
	let previewLoading = $state(true);
	let preview = $state<InviteLinkPreviewInfo | null>(null);
	let previewError = $state<string | null>(null);

	// Sign-in form state
	let identifier = $state('');
	let loginValidationError = $state<string | null>(null);
	let loginInputEl = $state<HTMLInputElement | null>(null);

	// Blocked / Restore state
	let passkeyOffered = $state(false);
	let retryBusy = $state(false);
	let upgradeBusy = $state(false);
	let blockedError = $state('');
	let forceInlineRestore = $state(false);
	let autoRedeemQueued = $state(false);

	// Redeem / Pending request state
	let redeeming = $state(false);
	let redeemError = $state<string | null>(null);
	let redeemErrorCode = $state<string | null>(null);
	let pendingRequest = $state<OwnJoinRequestInfo | null>(null);
	let withdrawing = $state(false);
	let alreadyInGroupId = $state<string | null>(null);

	let ownRequestsLoadedFor = '';
	let autoRedeemTriggered = false;
	let unlistenJoinReq: (() => void) | null = null;

	const user = $derived($auth.user);
	const enrollment = $derived($chatEnrollment as ChatEnrollment);
	const blocked = $derived(Boolean(user) && isBlockedState(enrollment));
	const needsRestore = $derived(
		Boolean(user) && (enrollment.state === 'needs_restore' || forceInlineRestore)
	);
	const readyToJoin = $derived(
		Boolean(user) && chatUsable(enrollment) && !forceInlineRestore
	);
	const enrollmentPending = $derived(
		Boolean(user) &&
			!blocked &&
			!needsRestore &&
			!readyToJoin &&
			(enrollment.state === 'idle' ||
				enrollment.state === 'checking' ||
				enrollment.state === 'enrolling')
	);
	const host = $derived(hostFromMessage(enrollment.message));
	const groupDisplayName = $derived(preview?.title?.trim() || 'Encrypted Group');
	const isApprovalRequired = $derived(preview?.mode === 'approvalRequired');

	function isDemoActive(): boolean {
		return (
			import.meta.env.DEV &&
			typeof document !== 'undefined' &&
			document.documentElement.dataset.catmosDemo === 'true'
		);
	}

	function extractInviteFromLocation(): string | null {
		if (typeof window === 'undefined') return null;
		const hash = window.location.hash?.trim();
		if (hash && hash.length > 1) {
			return hash.slice(1);
		}
		const linkParam = new URLSearchParams(window.location.search).get('link')?.trim();
		if (linkParam) {
			return linkParam;
		}
		return readPendingInviteLink();
	}

	async function loadPreview(raw: string) {
		previewLoading = true;
		previewError = null;
		try {
			// In demo mode or Tauri (or when worker is already open), `api.previewInviteLink`
			// handles both authenticated and public previews. On web before sign-in,
			// `fetchAndDecryptPublicInvitePreview` decrypts locally with Web Crypto without
			// requiring an active OAuth session or OPFS client.
			if (isDemoActive() || isTauri) {
				preview = await api.previewInviteLink(raw);
			} else {
				preview = await fetchAndDecryptPublicInvitePreview(raw);
			}
		} catch (err) {
			preview = null;
			previewError = describeInviteLinkError(err).message;
		} finally {
			previewLoading = false;
		}
	}

	async function checkExistingMembershipAndRequests() {
		if (!user || !readyToJoin || !preview?.active) return;
		const key = `${user.did}:${preview.inviteLinkId}`;
		if (ownRequestsLoadedFor === key) return;
		ownRequestsLoadedFor = key;

		if (preview.conversationId) {
			const existingConvo = $conversations.items.find((c) => c.id === preview?.conversationId);
			if (existingConvo && !existingConvo.awaitingLeaf) {
				alreadyInGroupId = existingConvo.id;
				return;
			}
		}

		try {
			const ownRequests = await api.listOwnJoinRequests(true);
			const match = ownRequests.find(
				(r) =>
					r.status === 'pending' &&
					(r.inviteLinkId === preview?.inviteLinkId ||
						(preview?.conversationId && r.conversationId === preview.conversationId))
			);
			if (match) {
				pendingRequest = match;
				return;
			}
			const approvedMatch = ownRequests.find(
				(r) =>
					r.status === 'approved' &&
					(r.inviteLinkId === preview?.inviteLinkId ||
						(preview?.conversationId && r.conversationId === preview.conversationId))
			);
			if (approvedMatch) {
				await openJoinedGroup(approvedMatch.conversationId, false);
			}
		} catch {
			// Non-fatal: user can still explicitly tap Join / Request to Join
		}
	}

	async function openJoinedGroup(conversationId: string, awaitingLeaf: boolean) {
		clearPendingInviteLink();
		if (user) {
			setWelcomeDone(user.did, true);
		}
		if (awaitingLeaf) {
			conversations.upsertAwaitingConversation(
				conversationId,
				groupDisplayName,
				preview?.description ?? undefined
			);
			void conversations.load();
		} else {
			await conversations.load();
			conversations.select(conversationId);
		}
		await goto('/', { replace: true });
	}

	async function handleRedeem() {
		if (!rawInviteInput || !preview?.active || redeeming || !readyToJoin) return;
		redeeming = true;
		redeemError = null;
		redeemErrorCode = null;
		try {
			const result = await api.redeemInviteLink(rawInviteInput);
			if (result.outcome === 'alreadyParticipant') {
				showToast({ message: `Opened "${groupDisplayName}".`, tone: 'info' });
				await openJoinedGroup(result.conversationId, false);
				return;
			}
			if (result.outcome === 'joinedAwaitingLeaf') {
				showToast({
					message: `Joined "${groupDisplayName}". Setting up encryption…`,
					tone: 'success'
				});
				await openJoinedGroup(result.conversationId, true);
				return;
			}
			if (result.outcome === 'joinRequested') {
				pendingRequest = {
					joinRequestId: result.joinRequest?.joinRequestId ?? '',
					conversationId: result.conversationId,
					sequencerDid: result.sequencerDid,
					inviteLinkId: result.inviteLinkId,
					status: 'pending',
					requestedAt: result.joinRequest?.requestedAt ?? new Date().toISOString(),
					resolvedAt: null
				};
				announce(`Request sent to join ${groupDisplayName}`);
			}
		} catch (err) {
			const desc = describeInviteLinkError(err);
			if (desc.code === 'DevicePendingApproval') {
				forceInlineRestore = true;
				autoRedeemQueued = true;
				autoRedeemTriggered = false;
				return;
			}
			redeemError = desc.message;
			redeemErrorCode = desc.code;
			announce(desc.message, 'assertive');
		} finally {
			redeeming = false;
		}
	}

	async function handleWithdrawRequest() {
		if (!pendingRequest || withdrawing) return;
		withdrawing = true;
		redeemError = null;
		try {
			await api.withdrawJoinRequest(
				pendingRequest.conversationId,
				pendingRequest.sequencerDid,
				pendingRequest.joinRequestId
			);
			pendingRequest = null;
			showToast({ message: 'Join request cancelled.', tone: 'info' });
		} catch (err) {
			redeemError = describeInviteLinkError(err).message;
		} finally {
			withdrawing = false;
		}
	}

	async function handleSignInSubmit(event: SubmitEvent) {
		event.preventDefault();
		if ($auth.loading) return;
		const validated = validateLoginIdentifier(identifier);
		if (!validated.ok) {
			loginValidationError = validated.error;
			loginInputEl?.focus();
			return;
		}
		loginValidationError = null;
		if (rawInviteInput) {
			try {
				savePendingInviteLink(rawInviteInput);
			} catch {
				// Keep going even if storage unavailable
			}
		}
		markOAuthReturnToJoin(undefined, true);
		await auth.startLogin(validated.identifier);
	}

	async function handleUpgradeScopes() {
		upgradeBusy = true;
		blockedError = '';
		try {
			if (rawInviteInput) {
				try {
					savePendingInviteLink(rawInviteInput);
				} catch {
					// Ignore storage error
				}
			}
			markOAuthReturnToJoin(undefined, true);
			await auth.upgradeScopes(
				enrollment.missingScopes?.length ? enrollment.missingScopes : REQUIRED_LABYRINTH_OAUTH_SCOPES,
				'/join'
			);
		} catch (e) {
			blockedError = plainBackupMessage(e);
		} finally {
			upgradeBusy = false;
		}
	}

	async function handleRetryEnrollment() {
		blockedError = '';
		if (!user) return;
		retryBusy = true;
		try {
			if (enrollment.state === 'error' || enrollment.state === 'blocked_spaces') {
				await api.ensureChatEnrolled(user.did, user.grantedScopes ?? []);
			} else {
				await api.refreshChatEnrollment(user.did);
			}
		} catch (e) {
			blockedError = plainBackupMessage(e);
		} finally {
			retryBusy = false;
		}
	}

	async function handleRestoreCompleted() {
		forceInlineRestore = false;
		autoRedeemQueued = true;
		autoRedeemTriggered = false;
		if (user) {
			try {
				await api.refreshChatEnrollment(user.did);
			} catch (err) {
				redeemError = describeInviteLinkError(err).message;
			}
		}
	}

	async function handleSignOut() {
		// Preserve `catmos_pending_invite_link` across account switch so the user can sign into another account.
		const preserved = rawInviteInput;
		try {
			await auth.logout();
		} finally {
			if (preserved) {
				try {
					savePendingInviteLink(preserved);
				} catch {
					// Ignore storage error
				}
			}
			ownRequestsLoadedFor = '';
			pendingRequest = null;
			alreadyInGroupId = null;
			forceInlineRestore = false;
			redeemError = null;
			redeemErrorCode = null;
		}
	}

	function handleDismissInvite() {
		clearPendingInviteLink();
		void goto('/', { replace: true });
	}

	$effect(() => {
		if (!readyToJoin || !preview?.active) return;
		void checkExistingMembershipAndRequests().then(() => {
			if (
				autoRedeemQueued &&
				!autoRedeemTriggered &&
				!pendingRequest &&
				!alreadyInGroupId &&
				!redeeming &&
				!redeemError
			) {
				autoRedeemTriggered = true;
				autoRedeemQueued = false;
				void handleRedeem();
			}
		});
	});

	onMount(() => {
		if (!isTauri) {
			void detectPasskeyPrfCapability()
				.then((r) => {
					passkeyOffered = r.canRegisterPasskeyPrf;
				})
				.catch(() => {});
		}

		autoRedeemQueued = consumePendingInviteAutoRedeem();

		const candidate = extractInviteFromLocation();
		if (!candidate) {
			parseError = 'No invite link was found in this address.';
			previewLoading = false;
			return;
		}

		try {
			const decoded = decodeInviteLinkInput(candidate);
			const canonical = savePendingInviteLink(decoded.canonicalUrl);
			rawInviteInput = canonical;
			void loadPreview(canonical);
		} catch (err) {
			parseError =
				err instanceof Error
					? err.message
					: 'This invite link is malformed or unsupported.';
			previewLoading = false;
		}

		unlistenJoinReq = api.onJoinRequestsUpdated((ev) => {
			if (
				pendingRequest &&
				ev.joinRequestId === pendingRequest.joinRequestId
			) {
				if (ev.kind === 'approved') {
					showToast({ message: `You were approved to join "${groupDisplayName}"!`, tone: 'success' });
					void openJoinedGroup(pendingRequest.conversationId, false);
				} else if (ev.kind === 'rejected') {
					pendingRequest = null;
					redeemError = 'A group admin declined your request to join.';
				} else if (ev.kind === 'linkRevoked') {
					pendingRequest = null;
					redeemError = 'This invite link was revoked before your request was approved.';
				}
			}
		});
	});

	onDestroy(() => {
		unlistenJoinReq?.();
		unlistenJoinReq = null;
	});
</script>

<svelte:head>
	<title>
		{preview?.active && preview.title ? `Join ${preview.title} · Catbird Chat` : 'Join Encrypted Group · Catbird Chat'}
	</title>
</svelte:head>

<WelcomeShell>
	{#if parseError}
		<div class="wl-step wl-rise" data-testid="join-invalid-link">
			<div class="wl-head">
				<h1 class="wl-title">Invalid invite link</h1>
				<p class="wl-lede">{parseError}</p>
			</div>
			<div class="wl-actions">
				<button type="button" class="catmos-btn-primary" onclick={handleDismissInvite}>
					Go to Catbird Chat
				</button>
			</div>
		</div>
	{:else if previewLoading}
		<div class="wl-step wl-rise" data-testid="join-loading">
			<div class="wl-head">
				<h1 class="wl-title">Loading group invite…</h1>
				<p class="wl-lede">Decrypting the group preview privately on this device.</p>
			</div>
			<div class="wl-progress" role="status" aria-live="polite">
				<progress class="catmos-progress" aria-label="Loading preview"></progress>
				<span>Fetching encrypted preview…</span>
			</div>
		</div>
	{:else if previewError}
		<div class="wl-step wl-rise" data-testid="join-preview-error">
			<div class="wl-head">
				<h1 class="wl-title">Could not load invite</h1>
				<p class="wl-lede">{previewError}</p>
			</div>
			<div class="wl-actions">
				{#if rawInviteInput}
					<button
						type="button"
						class="catmos-btn-primary"
						onclick={() => rawInviteInput && loadPreview(rawInviteInput)}
					>
						<Icon name="refresh" size={16} />
						<span>Try again</span>
					</button>
				{/if}
				<button type="button" class="catmos-btn-secondary" onclick={handleDismissInvite}>
					Back to Catbird Chat
				</button>
			</div>
		</div>
	{:else if preview && !preview.active}
		<div class="wl-step wl-rise" data-testid="join-inactive">
			<div class="wl-head">
				<div class="join-pill join-pill--muted">
					<Icon name="link" size={14} />
					<span>Invite unavailable</span>
				</div>
				<h1 class="wl-title">This invite link is no longer active</h1>
				<p class="wl-lede">{inactiveInviteReasonCopy(preview.inactiveReason)}</p>
			</div>
			<div class="wl-actions">
				<button type="button" class="catmos-btn-primary" onclick={handleDismissInvite}>
					Open Catbird Chat
				</button>
			</div>
		</div>
	{:else if preview && preview.active}
		{#if blocked}
			<!-- Keep group name in context above BlockedCard (`Spec §6.3`) -->
			<div class="join-context-banner" data-testid="join-context-banner">
				<Icon name="users" size={16} />
				<div class="join-context-copy">
					<span class="join-context-label">Invited to group</span>
					<strong class="join-context-title">{groupDisplayName}</strong>
				</div>
			</div>
			<BlockedCard
				kind={enrollment.state as 'blocked_spaces' | 'blocked_scopes' | 'error'}
				{host}
				message={enrollment.message}
				busy={upgradeBusy || retryBusy}
				error={blockedError}
				onSignOut={handleSignOut}
				onUpgrade={handleUpgradeScopes}
				onRetry={handleRetryEnrollment}
			/>
		{:else if needsRestore && user}
			<!-- Inline D-2 pending_approval device unlock keeping invite context (`Spec §6.3`) -->
			<div class="join-context-banner" data-testid="join-context-banner">
				<Icon name="lock" size={16} />
				<div class="join-context-copy">
					<span class="join-context-label">Approve device to join</span>
					<strong class="join-context-title">{groupDisplayName}</strong>
				</div>
			</div>
			<StepRestore
				did={user.did}
				{passkeyOffered}
				approverAvailable={enrollment.approverAvailable ?? true}
				onNext={handleRestoreCompleted}
				onSignOut={handleSignOut}
			/>
		{:else}
			<div class="wl-step wl-rise" data-testid="join-preview-card">
				<div class="join-preview-box">
					<div class="join-badges">
						<span class="join-pill" class:join-pill--approval={isApprovalRequired}>
							<Icon name={isApprovalRequired ? 'lock' : 'shield-filled'} size={13} />
							<span>{isApprovalRequired ? 'Requires admin approval' : 'Open invite'}</span>
						</span>
						{#if preview.memberCount !== null && preview.memberCount !== undefined}
							<span class="join-pill join-pill--neutral">
								<Icon name="users" size={13} />
								<span>
									{preview.memberCount}
									{preview.memberCount === 1 ? 'member' : 'members'}
								</span>
							</span>
						{/if}
					</div>

					<h1 class="wl-title join-group-title">{groupDisplayName}</h1>

					{#if preview.description}
						<p class="wl-lede join-group-desc">{preview.description}</p>
					{/if}

					<div class="join-meta-row">
						{#if preview.inviterHandle}
							<span class="join-meta-item">Invited by @{preview.inviterHandle.replace(/^@/, '')}</span>
						{/if}
						{#if preview.restrictedByAllowlist}
							<span class="join-meta-item join-meta-item--accent">
								<Icon name="shield" size={13} />
								<span>Private invite list</span>
							</span>
						{/if}
					</div>
				</div>

				{#if !$authRestoreSettled && !user && !isDemoActive()}
					<div class="wl-progress" role="status" aria-live="polite">
						<progress class="catmos-progress" aria-label="Checking session"></progress>
						<span>Checking your session…</span>
					</div>
				{:else if !user}
					{#if $auth.waitingForOAuth}
						<div class="wl-progress" role="status" aria-live="polite">
							<progress class="catmos-progress" aria-label="Waiting for Bluesky sign in"></progress>
							<span>Finish signing in using the browser window that opened.</span>
						</div>
						<div class="wl-actions">
							<button
								type="button"
								class="catmos-btn-secondary"
								onclick={() => void auth.cancelLogin()}
							>
								Cancel
							</button>
						</div>
					{:else}
						<form class="join-signin-form" onsubmit={handleSignInSubmit} novalidate>
							<div class="wl-field">
								<label class="wl-label" for="join-login-handle">Sign in with Bluesky</label>
								<input
									bind:this={loginInputEl}
									id="join-login-handle"
									name="username"
									type="text"
									class="join-handle-input"
									autocomplete="username"
									autocorrect="off"
									autocapitalize="none"
									spellcheck="false"
									placeholder="alice.bsky.social"
									bind:value={identifier}
									oninput={() => {
										loginValidationError = null;
										if ($auth.error) auth.clearError();
									}}
									aria-invalid={loginValidationError ? 'true' : 'false'}
								/>
								{#if loginValidationError}
									<p class="wl-error" role="alert">
										<Icon name="alert-triangle" size={16} />
										<span>{loginValidationError}</span>
									</p>
								{/if}
							</div>

							{#if $auth.error}
								<p class="wl-error" role="alert">
									<Icon name="shield-alert" size={16} />
									<span>{$auth.error}</span>
								</p>
							{/if}

							<div class="wl-actions">
								<button
									type="submit"
									class="catmos-btn-primary"
									disabled={$auth.loading}
									data-testid="join-signin-submit"
								>
									{#if $auth.loading}
										<progress class="catmos-progress join-btn-progress" aria-hidden="true"></progress>
										<span>Signing in…</span>
									{:else}
										<span>
											{isApprovalRequired
												? 'Sign in with Bluesky to request access'
												: 'Sign in with Bluesky to join'}
										</span>
									{/if}
								</button>
							</div>
						</form>
					{/if}
				{:else if enrollmentPending}
					<div class="wl-progress" role="status" aria-live="polite" data-testid="join-enrolling">
						<progress class="catmos-progress" aria-label="Setting up encrypted chat"></progress>
						<span>Setting up encrypted chat for @{user.handle}…</span>
					</div>
				{:else if pendingRequest}
					<div class="join-requested-box" role="status" aria-live="polite" data-testid="join-request-pending">
						<div class="join-requested-head">
							<Icon name="clock" size={18} />
							<strong>Request sent</strong>
						</div>
						<p class="wl-lede">
							An admin will review your request to join <strong>{groupDisplayName}</strong>. You'll
							be added automatically once approved.
						</p>
						{#if redeemError}
							<p class="wl-error" role="alert">
								<Icon name="alert-triangle" size={16} />
								<span>{redeemError}</span>
							</p>
						{/if}
						<div class="wl-actions">
							<button
								type="button"
								class="catmos-btn-secondary"
								disabled={withdrawing}
								onclick={handleWithdrawRequest}
								data-testid="join-cancel-request"
							>
								{withdrawing ? 'Cancelling request…' : 'Cancel request'}
							</button>
							<button type="button" class="catmos-btn-ghost" onclick={() => void goto('/')}>
								Open Catbird Chat
							</button>
						</div>
					</div>
				{:else if alreadyInGroupId}
					<div class="wl-actions" data-testid="join-already-member">
						<p class="wl-note">You're already a member of this encrypted group.</p>
						<button
							type="button"
							class="catmos-btn-primary"
							onclick={() => alreadyInGroupId && openJoinedGroup(alreadyInGroupId, false)}
						>
							Open group
						</button>
					</div>
				{:else}
					<div class="join-signed-in-bar">
						<span class="wl-note">Signed in as <strong>@{user.handle}</strong></span>
						<button type="button" class="join-switch-btn" onclick={handleSignOut}>
							Switch account
						</button>
					</div>

					{#if redeemError}
						<div class="wl-error" role="alert" data-testid="join-redeem-error" data-error-code={redeemErrorCode ?? ''}>
							<Icon name="shield-alert" size={16} />
							<span>{redeemError}</span>
						</div>
					{/if}

					<div class="wl-actions">
						<button
							type="button"
							class="catmos-btn-primary"
							disabled={redeeming}
							onclick={handleRedeem}
							data-testid="join-redeem-btn"
						>
							{#if redeeming}
								<progress class="catmos-progress join-btn-progress" aria-hidden="true"></progress>
								<span>{isApprovalRequired ? 'Sending request…' : 'Joining group…'}</span>
							{:else}
								<span>{isApprovalRequired ? 'Request to join' : 'Join group'}</span>
							{/if}
						</button>
						<button type="button" class="catmos-btn-ghost" onclick={handleDismissInvite}>
							Cancel
						</button>
					</div>
				{/if}

				<p class="join-e2ee-note">
					<Icon name="shield-filled" size={13} />
					<span>End-to-end encrypted with MLS · Preview decrypted locally</span>
				</p>
			</div>
		{/if}
	{/if}
</WelcomeShell>

<style>
	.join-preview-box {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-4);
		border-radius: var(--radius-lg);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
	}

	.join-badges {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.join-pill {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		padding: 0.25rem 0.625rem;
		border-radius: var(--radius-full);
		font-size: var(--text-xs);
		font-weight: 600;
		background: color-mix(in oklab, var(--accent-fill) 14%, transparent);
		color: var(--text-link);
	}

	.join-pill--approval {
		background: color-mix(in oklab, var(--warning, #d97706) 15%, transparent);
		color: var(--text-primary);
	}

	.join-pill--neutral {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-secondary);
	}

	.join-pill--muted {
		background: var(--danger-bg);
		color: var(--danger-text);
		align-self: flex-start;
	}

	.join-group-title {
		margin: 0;
	}

	.join-group-desc {
		margin: 0;
	}

	.join-meta-row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-3);
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.join-meta-item {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
	}

	.join-meta-item--accent {
		color: var(--text-link);
		font-weight: 500;
	}

	.join-context-banner {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		background: color-mix(in oklab, var(--accent-fill) 10%, var(--bg-elevated));
		border: 1px solid color-mix(in oklab, var(--accent-fill) 28%, var(--border));
		color: var(--text-primary);
	}

	.join-context-copy {
		display: flex;
		flex-direction: column;
		gap: 1px;
		min-inline-size: 0;
	}

	.join-context-label {
		font-size: var(--text-xs);
		color: var(--text-secondary);
	}

	.join-context-title {
		font-size: var(--text-sm);
		font-weight: 650;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.join-signin-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.join-handle-input {
		inline-size: 100%;
		min-block-size: 2.75rem;
		padding: var(--space-2) var(--space-3);
		background: var(--bg-input);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		color: var(--text-primary);
		font-size: var(--text-body);
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out);
	}

	.join-handle-input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: none;
	}

	.join-signed-in-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.join-switch-btn {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-link);
		padding: var(--space-1) var(--space-2);
		border-radius: var(--radius-sm);
		min-block-size: 2rem;
	}

	.join-switch-btn:hover {
		background: var(--bg-hover);
	}

	.join-requested-box {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-4);
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
	}

	.join-requested-head {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		color: var(--text-primary);
		font-size: var(--text-body);
	}

	.join-btn-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-width: 2px;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}

	.join-e2ee-note {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		font-size: var(--text-xs);
		color: var(--text-muted);
		text-align: center;
		margin: 0;
	}
</style>
