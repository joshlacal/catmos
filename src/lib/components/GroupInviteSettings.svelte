<script lang="ts">
	/**
	 * Admin Group Settings for Invite Links & Join Requests (`Spec §7.4`).
	 *
	 * - Invite Link toggle (mint/revoke active general link)
	 * - Copy Link, Show QR Code, Share, and co-admin fallback when `inviteUrl` is unavailable
	 * - Require Admin Approval switch (atomic `replaceInviteLinkId` rotation)
	 * - Expandable Link Options (`expiresAt` + `maxUses`) with atomic rotation
	 * - Reset Link destructive action with inline confirmation
	 * - Active Scoped Invites list (`allowedDids`) with remaining uses & Revoke
	 * - Join Requests queue with avatar, handle, relative timestamp, Reject & Approve
	 *   (Approve immediately attempts `fulfill_leaf_recovery` via Rust/WASM).
	 */
	import { tick } from 'svelte';
	import { describeInviteLinkError } from '#lib/chat-errors.ts';
	import { stripDidFragment } from '#lib/did.ts';
	import {
		computeInviteLinkExpiresAt,
		isInviteLinkExpired,
		syncExpiryPresetFromLink,
		type ExpiryPreset
	} from '#lib/invite-links.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { inviteLinksUi } from '#lib/stores/invite-links.ts';
	import { profiles, resolveProfileName, shortDid } from '#lib/stores/profiles.ts';
	import { clearInspectorFocusSection } from '#lib/stores/ui.ts';
	import type { Conversation, InviteLinkInfo, InviteLinkMode, JoinRequestInfo } from '#lib/wasm.ts';
	import * as api from '#lib/wasm.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import { focusAfterTick, useAutoFocus } from '#lib/utils/focus.ts';
	import { formatSidebarTime } from '#lib/utils/time.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';
	import InviteQrDialog from './InviteQrDialog.svelte';

	type MaxUsesPreset = 'unlimited' | '5' | '10' | '25' | 'custom';
	type PendingLinkAction = 'reset' | 'replace-coadmin' | 'toggle-approval' | null;

	let {
		conversation,
		isModal = false,
		isAdmin = false,
		focusSection = null,
		onMembersChanged
	}: {
		conversation: Conversation;
		isModal?: boolean;
		isAdmin?: boolean;
		focusSection?: 'join-requests' | 'invite-links' | null;
		onMembersChanged?: () => void;
	} = $props();

	let links = $state<InviteLinkInfo[]>([]);
	let joinRequests = $state<JoinRequestInfo[]>([]);
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let busyAction = $state<string | null>(null);
	let actionError = $state<string | null>(null);

	// Link Options form state
	let expiryPreset = $state<ExpiryPreset>('never');
	let maxUsesPreset = $state<MaxUsesPreset>('unlimited');
	let customMaxUses = $state('15');
	let pendingLinkAction = $state<PendingLinkAction>(null);

	// QR dialog state
	let qrLink = $state<InviteLinkInfo | null>(null);
	let qrSubtitle = $state('');
	let qrOpen = $state(false);

	// Section DOM refs for focused scroll
	let inviteSectionEl = $state<HTMLElement | null>(null);
	let requestsSectionEl = $state<HTMLElement | null>(null);
	let resetTriggerBtn = $state<HTMLButtonElement | null>(null);
	let approvalSwitchEl = $state<HTMLInputElement | null>(null);

	let loadSeq = 0;

	const canWebShare = $derived(
		typeof navigator !== 'undefined' && typeof navigator.share === 'function'
	);

	const activeLinks = $derived(links.filter((l) => l.status === 'active'));
	const generalLink = $derived(
		activeLinks.find((l) => !l.allowedDids || l.allowedDids.length === 0) ?? null
	);
	const scopedLinks = $derived(
		activeLinks.filter((l) => Boolean(l.allowedDids && l.allowedDids.length > 0))
	);
	const pendingRequests = $derived(joinRequests.filter((r) => r.status === 'pending'));
	const convoRevision = $derived($inviteLinksUi.revisionByConvo[conversation.id] ?? 0);

	function applySwitchAttr(node: HTMLInputElement) {
		node.setAttribute('switch', '');
		return {
			destroy() {}
		};
	}

	function syncOptionsFromLink(link: InviteLinkInfo | null) {
		if (!link) {
			expiryPreset = 'never';
			maxUsesPreset = 'unlimited';
			customMaxUses = '15';
			return;
		}
		expiryPreset = syncExpiryPresetFromLink(link.expiresAt);

		if (link.maxUses == null) {
			maxUsesPreset = 'unlimited';
		} else if (link.maxUses === 5 || link.maxUses === 10 || link.maxUses === 25) {
			maxUsesPreset = String(link.maxUses) as MaxUsesPreset;
		} else {
			maxUsesPreset = 'custom';
			customMaxUses = String(link.maxUses);
		}
	}

	function computeMaxUses(preset: MaxUsesPreset, customValue: string): number | undefined {
		if (preset === 'unlimited') return undefined;
		if (preset === '5' || preset === '10' || preset === '25') {
			return Number(preset);
		}
		const parsed = Number.parseInt(customValue, 10);
		if (!Number.isFinite(parsed) || parsed < 1) return 1;
		return Math.min(100, parsed);
	}

	function formatExpiryLabel(iso?: string | null): string {
		if (!iso) return 'Never expires';
		const ms = Date.parse(iso);
		if (!Number.isFinite(ms)) return 'Expires soon';
		const diffMs = ms - Date.now();
		if (diffMs <= 0) return 'Expired';
		const hours = Math.round(diffMs / 3_600_000);
		if (hours < 24) return `Expires in ${Math.max(1, hours)}h`;
		const days = Math.round(hours / 24);
		return `Expires in ${days}d`;
	}

	function formatUsesLabel(link: InviteLinkInfo): string {
		if (link.maxUses != null) {
			return `${link.useCount} / ${link.maxUses} uses`;
		}
		return `${link.useCount} ${link.useCount === 1 ? 'use' : 'uses'}`;
	}

	function formatShortUrl(url: string): string {
		const hashIndex = url.indexOf('#');
		if (hashIndex === -1) return url;
		const base = url.slice(0, hashIndex + 1);
		const frag = url.slice(hashIndex + 1);
		if (frag.length <= 16) return url;
		return `${base}${frag.slice(0, 10)}...${frag.slice(-4)}`;
	}

	function scopedTargetSummary(allowedDids: string[] | null | undefined): string {
		if (!allowedDids || allowedDids.length === 0) return 'Private invite link';
		const names = allowedDids.slice(0, 2).map((did) => resolveProfileName($profiles.cache, did));
		const rest = allowedDids.length - names.length;
		if (rest > 0) {
			return `For ${names.join(', ')} +${rest}`;
		}
		return `For ${names.join(', ')}`;
	}

	function requesterHandleLabel(did: string): string {
		const bare = stripDidFragment(did);
		const profile = bare ? $profiles.cache.get(bare) : undefined;
		const handle = profile?.handle?.trim();
		if (handle && !handle.startsWith('did:')) {
			return handle.startsWith('@') ? handle : `@${handle}`;
		}
		return shortDid(bare || did);
	}

	function buildInviterHandleHint(): string | undefined {
		const handle = $auth.user?.handle?.trim().replace(/^@+/, '');
		return handle || undefined;
	}

	async function loadData(targetConvoId: string) {
		if (!isAdmin || !targetConvoId) {
			links = [];
			joinRequests = [];
			loading = false;
			loadError = null;
			return;
		}
		const seq = ++loadSeq;
		loading = true;
		loadError = null;
		try {
			const [fetchedLinks, fetchedRequests] = await Promise.all([
				api.listInviteLinks(targetConvoId),
				api.listJoinRequests(targetConvoId)
			]);
			if (seq !== loadSeq || conversation.id !== targetConvoId) return;
			links = fetchedLinks;
			joinRequests = fetchedRequests;

			const pending = fetchedRequests.filter((r) => r.status === 'pending');
			inviteLinksUi.setPendingJoinRequestCount(targetConvoId, pending.length);

			const activeGen =
				fetchedLinks.find(
					(l) => l.status === 'active' && (!l.allowedDids || l.allowedDids.length === 0)
				) ?? null;
			syncOptionsFromLink(activeGen);
			inviteLinksUi.reconcileSoloBanner(targetConvoId, activeGen);

			const didsToResolve = new Set<string>();
			for (const req of pending) {
				if (req.requesterDid) didsToResolve.add(req.requesterDid);
			}
			for (const link of fetchedLinks) {
				if (link.status === 'active' && link.allowedDids) {
					for (const did of link.allowedDids) {
						didsToResolve.add(did);
					}
				}
			}
			if (didsToResolve.size > 0) {
				void profiles.resolveProfiles([...didsToResolve]);
			}
		} catch (err) {
			if (seq !== loadSeq || conversation.id !== targetConvoId) return;
			loadError = describeInviteLinkError(err).message;
		} finally {
			if (seq === loadSeq) {
				loading = false;
			}
		}
	}

	$effect(() => {
		const convoId = conversation.id;
		const admin = isAdmin;
		// React to live updates pushed via `InviteLinksUpdated` / `JoinRequestsUpdated`
		void convoRevision;
		pendingLinkAction = null;
		actionError = null;
		if (admin && convoId) {
			void loadData(convoId);
		} else {
			links = [];
			joinRequests = [];
			loadError = null;
		}
	});

	$effect(() => {
		const target = focusSection;
		if (!target || !isAdmin) return;
		void tick().then(() => {
			const el = target === 'join-requests' ? requestsSectionEl : inviteSectionEl;
			el?.scrollIntoView({ behavior: 'smooth', block: 'start' });
			clearInspectorFocusSection();
		});
	});

	async function handleToggleInviteLink() {
		if (busyAction) return;
		const convoId = conversation.id;
		actionError = null;
		pendingLinkAction = null;
		busyAction = 'toggle-link';
		try {
			if (generalLink) {
				await api.revokeInviteLink(convoId, generalLink.inviteLinkId);
				inviteLinksUi.dismissSoloBanner(convoId);
				showToast({ message: 'Invite link turned off.', tone: 'info' });
			} else {
				await api.createInviteLink({
					conversationId: convoId,
					mode: 'open',
					previewTitle: conversation.displayName.trim() || 'Encrypted Group',
					previewDescription: conversation.description?.trim() || undefined,
					inviterHandle: buildInviterHandleHint()
				});
				showToast({ message: 'Invite link created.', tone: 'success' });
			}
			await loadData(convoId);
		} catch (err) {
			actionError = describeInviteLinkError(err).message;
			announce(actionError, 'assertive');
		} finally {
			busyAction = null;
		}
	}

	function handleApprovalSwitchChange(event: Event) {
		const target = event.currentTarget as HTMLInputElement;
		const currentChecked = generalLink?.mode === 'approvalRequired';
		// Keep the switch visually synced to the active link until the admin confirms
		target.checked = currentChecked;
		if (busyAction || !generalLink) return;
		actionError = null;
		pendingLinkAction = 'toggle-approval';
	}

	async function handleToggleApprovalRequired() {
		if (busyAction || !generalLink) return;
		const convoId = conversation.id;
		const nextMode: InviteLinkMode =
			generalLink.mode === 'approvalRequired' ? 'open' : 'approvalRequired';
		actionError = null;
		busyAction = 'toggle-approval';
		try {
			const replacement = await api.createInviteLink({
				conversationId: convoId,
				mode: nextMode,
				maxUses: generalLink.maxUses,
				expiresAt: generalLink.expiresAt,
				previewTitle: conversation.displayName.trim() || 'Encrypted Group',
				previewDescription: conversation.description?.trim() || undefined,
				inviterHandle: buildInviterHandleHint(),
				replaceInviteLinkId: generalLink.inviteLinkId
			});
			pendingLinkAction = null;
			inviteLinksUi.reconcileSoloBanner(convoId, replacement);
			showToast({
				message:
					nextMode === 'approvalRequired'
						? 'Admin approval enabled. A new invite link has been created.'
						: 'Open invite enabled. A new invite link has been created.',
				tone: 'success'
			});
			await loadData(convoId);
			void focusAfterTick(() => approvalSwitchEl);
		} catch (err) {
			actionError = describeInviteLinkError(err).message;
			announce(actionError, 'assertive');
		} finally {
			busyAction = null;
		}
	}

	async function handleApplyOptions(event: SubmitEvent) {
		event.preventDefault();
		if (busyAction || !generalLink) return;
		const convoId = conversation.id;
		actionError = null;
		let nextExpiresAt: string | undefined;
		try {
			nextExpiresAt = computeInviteLinkExpiresAt(expiryPreset, generalLink.expiresAt);
		} catch (err) {
			actionError =
				err instanceof Error ? err.message : 'Choose a new expiry duration before updating.';
			announce(actionError, 'assertive');
			return;
		}
		pendingLinkAction = null;
		busyAction = 'apply-options';
		try {
			const replacement = await api.createInviteLink({
				conversationId: convoId,
				mode: generalLink.mode,
				maxUses: computeMaxUses(maxUsesPreset, customMaxUses),
				expiresAt: nextExpiresAt,
				previewTitle: conversation.displayName.trim() || 'Encrypted Group',
				previewDescription: conversation.description?.trim() || undefined,
				inviterHandle: buildInviterHandleHint(),
				replaceInviteLinkId: generalLink.inviteLinkId
			});
			inviteLinksUi.reconcileSoloBanner(convoId, replacement);
			showToast({
				message: 'Link options updated. Previous invite link was replaced.',
				tone: 'success'
			});
			await loadData(convoId);
		} catch (err) {
			actionError = describeInviteLinkError(err).message;
			announce(actionError, 'assertive');
		} finally {
			busyAction = null;
		}
	}

	async function handleConfirmResetLink() {
		if (busyAction || !generalLink) return;
		const convoId = conversation.id;
		actionError = null;
		busyAction = 'reset-link';
		try {
			const replaced = await api.createInviteLink({
				conversationId: convoId,
				mode: generalLink.mode,
				maxUses: generalLink.maxUses,
				expiresAt: generalLink.expiresAt,
				previewTitle: conversation.displayName.trim() || 'Encrypted Group',
				previewDescription: conversation.description?.trim() || undefined,
				inviterHandle: buildInviterHandleHint(),
				replaceInviteLinkId: generalLink.inviteLinkId
			});
			pendingLinkAction = null;
			inviteLinksUi.reconcileSoloBanner(convoId, replaced);
			showToast({
				message: 'Invite link reset. The previous link no longer works.',
				tone: 'success'
			});
			await loadData(convoId);
			void focusAfterTick(() => resetTriggerBtn);
		} catch (err) {
			actionError = describeInviteLinkError(err).message;
			announce(actionError, 'assertive');
		} finally {
			busyAction = null;
		}
	}

	async function handleRevokeScoped(link: InviteLinkInfo) {
		if (busyAction) return;
		const convoId = conversation.id;
		actionError = null;
		busyAction = `revoke:${link.inviteLinkId}`;
		try {
			await api.revokeInviteLink(convoId, link.inviteLinkId);
			showToast({ message: 'Private invite link revoked.', tone: 'info' });
			await loadData(convoId);
		} catch (err) {
			actionError = describeInviteLinkError(err).message;
			announce(actionError, 'assertive');
		} finally {
			busyAction = null;
		}
	}

	async function handleResolveRequest(req: JoinRequestInfo, approve: boolean) {
		if (busyAction) return;
		const convoId = conversation.id;
		const requesterName = resolveProfileName($profiles.cache, req.requesterDid);
		actionError = null;
		busyAction = `req:${req.joinRequestId}`;
		try {
			const res = await api.resolveJoinRequest(convoId, req.joinRequestId, approve);
			if (approve) {
				showToast({
					message: res.fulfilledWelcome
						? `Approved ${requesterName} and added them to the group.`
						: `Approved ${requesterName}. Encryption setup will finish automatically.`,
					tone: 'success'
				});
				onMembersChanged?.();
				void conversations.load();
			} else {
				showToast({ message: `Declined join request from ${requesterName}.`, tone: 'info' });
			}
			await loadData(convoId);
		} catch (err) {
			actionError = describeInviteLinkError(err).message;
			announce(actionError, 'assertive');
		} finally {
			busyAction = null;
		}
	}

	async function handleCopyUrl(url?: string | null) {
		if (!url) return;
		try {
			await navigator.clipboard.writeText(url);
			showToast({ message: 'Invite link copied.', tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy invite link.', tone: 'error' });
		}
	}

	async function handleShareUrl(url?: string | null) {
		if (!url || !canWebShare) return;
		try {
			await navigator.share({
				title: conversation.displayName || 'Encrypted Group',
				text: `Join "${conversation.displayName || 'Encrypted Group'}" on Catbird:`,
				url
			});
		} catch (err) {
			if (err instanceof DOMException && err.name === 'AbortError') return;
			await handleCopyUrl(url);
		}
	}

	function openQrForLink(link: InviteLinkInfo, subtitle: string) {
		if (!link.inviteUrl) return;
		qrLink = link;
		qrSubtitle = subtitle;
		qrOpen = true;
	}
</script>

{#if isAdmin}
	<!-- Invite Link Settings -->
	<section
		bind:this={inviteSectionEl}
		id="inspector-invite-links"
		class="inspector-section"
		aria-label="Invite links"
	>
		<div class="section-header-row">
			{#if isModal}
				<h2 class="section-heading">Invite link</h2>
			{:else}
				<h3 class="section-heading">Invite link</h3>
			{/if}
			{#if loading}
				<progress class="catmos-progress section-spinner" aria-label="Loading invite links"
				></progress>
			{/if}
		</div>

		{#if loadError}
			<div class="inline-alert" role="alert">
				<p>{loadError}</p>
				<button
					type="button"
					class="catmos-btn-secondary btn-compact"
					onclick={() => loadData(conversation.id)}
				>
					Retry
				</button>
			</div>
		{/if}

		{#if actionError}
			<div class="inline-alert" role="alert">
				<p>{actionError}</p>
				<button
					type="button"
					class="dismiss-btn"
					aria-label="Dismiss error"
					onclick={() => {
						actionError = null;
					}}
				>
					<Icon name="x" size={14} />
				</button>
			</div>
		{/if}

		<div class="pref-list">
			<label class="pref-row" for="inspector-invite-link-switch">
				<span class="pref-label">
					<Icon name="link" size={16} />
					<span>Allow joining via link</span>
				</span>
				<input
					id="inspector-invite-link-switch"
					type="checkbox"
					role="switch"
					class="catmos-switch"
					use:applySwitchAttr
					checked={Boolean(generalLink)}
					disabled={Boolean(busyAction)}
					onchange={handleToggleInviteLink}
				/>
			</label>
		</div>

		{#if generalLink}
			<div class="active-link-card" data-testid="active-invite-link-card">
				<div class="link-meta-row">
					<span
						class="mode-pill"
						class:mode-pill--approval={generalLink.mode === 'approvalRequired'}
					>
						{generalLink.mode === 'approvalRequired' ? 'Approval required' : 'Open invite'}
					</span>
					<span class="meta-stat tabular-nums">{formatUsesLabel(generalLink)}</span>
					<span class="meta-stat">{formatExpiryLabel(generalLink.expiresAt)}</span>
				</div>

				{#if generalLink.inviteUrl}
					<div class="url-preview-box">
						<code class="mono url-preview-text">{formatShortUrl(generalLink.inviteUrl)}</code>
					</div>

					<div class="link-actions-row">
						<button
							type="button"
							class="catmos-btn-primary btn-compact"
							data-testid="copy-group-invite-link-btn"
							onclick={() => handleCopyUrl(generalLink.inviteUrl)}
						>
							<Icon name="copy" size={14} />
							<span>Copy link</span>
						</button>
						<button
							type="button"
							class="catmos-btn-secondary btn-compact"
							data-testid="show-group-qr-btn"
							onclick={() =>
								openQrForLink(
									generalLink,
									generalLink.mode === 'approvalRequired'
										? 'Scan to request to join this encrypted group'
										: 'Scan to join this encrypted group'
								)}
						>
							<Icon name="qr-code" size={14} />
							<span>QR code</span>
						</button>
						{#if canWebShare}
							<button
								type="button"
								class="catmos-btn-secondary btn-compact"
								onclick={() => handleShareUrl(generalLink.inviteUrl)}
							>
								<Icon name="share" size={14} />
								<span>Share</span>
							</button>
						{/if}
					</div>
				{:else}
					<div class="coadmin-note">
						<p>
							Created on another admin's device. Only that device holds the private invite secret
							needed to copy or display this link.
						</p>
						{#if pendingLinkAction === 'replace-coadmin'}
							<div
								class="reset-confirm-box"
								role="region"
								aria-label="Confirm replacing co-admin invite link"
							>
								<p class="reset-confirm-copy">
									The current link created on another admin's device will stop working immediately
									and a new link will be generated on this device.
								</p>
								<div class="reset-confirm-actions">
									<button
										type="button"
										class="catmos-btn-secondary btn-compact"
										disabled={Boolean(busyAction)}
										onclick={() => {
											pendingLinkAction = null;
										}}
									>
										Cancel
									</button>
									<button
										type="button"
										class="catmos-btn-danger btn-compact"
										data-testid="confirm-replace-coadmin-invite-link-btn"
										disabled={Boolean(busyAction)}
										onclick={handleConfirmResetLink}
									>
										{busyAction === 'reset-link' ? 'Replacing...' : 'Replace link'}
									</button>
								</div>
							</div>
						{:else}
							<button
								type="button"
								class="catmos-btn-secondary btn-compact"
								data-testid="replace-coadmin-invite-link-btn"
								disabled={Boolean(busyAction)}
								onclick={() => {
									actionError = null;
									pendingLinkAction = 'replace-coadmin';
								}}
							>
								<Icon name="refresh" size={14} />
								<span>Replace with your link</span>
							</button>
						{/if}
					</div>
				{/if}

				<!-- Require Admin Approval toggle -->
				<div class="approval-row">
					<label class="pref-row pref-row--compact" for="inspector-approval-switch">
						<span class="pref-label-stack">
							<span class="pref-title">Require admin approval</span>
							<span class="pref-hint">
								Changing this replaces the current link with a new one.
							</span>
						</span>
						<input
							bind:this={approvalSwitchEl}
							id="inspector-approval-switch"
							type="checkbox"
							role="switch"
							class="catmos-switch"
							use:applySwitchAttr
							checked={generalLink.mode === 'approvalRequired'}
							disabled={Boolean(busyAction)}
							onchange={handleApprovalSwitchChange}
						/>
					</label>
					{#if pendingLinkAction === 'toggle-approval'}
						<div class="reset-confirm-box" role="region" aria-label="Confirm approval mode change">
							<p class="reset-confirm-copy">
								{generalLink.mode === 'approvalRequired'
									? 'Turning off admin approval will stop the current link from working immediately and generate a new open invite link.'
									: 'Requiring admin approval will stop the current link from working immediately and generate a new approval-required link.'}
							</p>
							<div class="reset-confirm-actions">
								<button
									type="button"
									class="catmos-btn-secondary btn-compact"
									use:useAutoFocus
									disabled={Boolean(busyAction)}
									onclick={() => {
										pendingLinkAction = null;
										void focusAfterTick(() => approvalSwitchEl);
									}}
								>
									Cancel
								</button>
								<button
									type="button"
									class="catmos-btn-danger btn-compact"
									data-testid="confirm-toggle-approval-btn"
									disabled={Boolean(busyAction)}
									onclick={handleToggleApprovalRequired}
								>
									{busyAction === 'toggle-approval'
										? 'Updating...'
										: generalLink.mode === 'approvalRequired'
											? 'Turn off approval'
											: 'Require approval'}
								</button>
							</div>
						</div>
					{/if}
				</div>

				<!-- Expandable Link Options -->
				<details class="invite-options-details">
					<summary class="invite-options-summary">
						<Icon name="chevron-right" size={14} class="details-chevron" />
						<span>Link options</span>
					</summary>
					<form class="invite-options-body" onsubmit={handleApplyOptions}>
						<div class="option-field">
							<label class="option-label" for="invite-expiry-select">Expires after</label>
							<select
								id="invite-expiry-select"
								class="option-select"
								bind:value={expiryPreset}
								disabled={Boolean(busyAction)}
							>
								{#if generalLink.expiresAt}
									<option value="keep">
										Keep current ({formatExpiryLabel(generalLink.expiresAt)})
									</option>
								{/if}
								<option value="never">Never</option>
								<option value="24h">24 hours</option>
								<option value="7d">7 days</option>
								<option value="30d">30 days</option>
							</select>
							{#if expiryPreset === 'keep' && isInviteLinkExpired(generalLink.expiresAt)}
								<p class="option-warning" role="alert">
									The current expiry has passed. Choose a new duration before updating.
								</p>
							{/if}
						</div>

						<div class="option-field">
							<label class="option-label" for="invite-max-uses-select">Max uses</label>
							<select
								id="invite-max-uses-select"
								class="option-select"
								bind:value={maxUsesPreset}
								disabled={Boolean(busyAction)}
							>
								<option value="unlimited">Unlimited</option>
								<option value="5">5 uses</option>
								<option value="10">10 uses</option>
								<option value="25">25 uses</option>
								<option value="custom">Custom...</option>
							</select>
						</div>

						{#if maxUsesPreset === 'custom'}
							<div class="option-field">
								<label class="option-label" for="invite-custom-max-uses">
									Custom limit (1-100)
								</label>
								<input
									id="invite-custom-max-uses"
									class="option-input"
									type="number"
									min="1"
									max="100"
									bind:value={customMaxUses}
									disabled={Boolean(busyAction)}
								/>
							</div>
						{/if}

						<button
							type="submit"
							class="catmos-btn-secondary btn-compact"
							disabled={Boolean(busyAction)}
						>
							{busyAction === 'apply-options' ? 'Updating...' : 'Apply and replace link'}
						</button>
					</form>
				</details>

				<!-- Reset Link destructive action -->
				<div class="reset-row">
					{#if pendingLinkAction === 'reset'}
						<div class="reset-confirm-box" role="region" aria-label="Confirm link reset">
							<p class="reset-confirm-copy">
								The current link will stop working immediately and a new link will be generated.
							</p>
							<div class="reset-confirm-actions">
								<button
									type="button"
									class="catmos-btn-secondary btn-compact"
									use:useAutoFocus
									disabled={Boolean(busyAction)}
									onclick={() => {
										pendingLinkAction = null;
										void focusAfterTick(() => resetTriggerBtn);
									}}
								>
									Cancel
								</button>
								<button
									type="button"
									class="catmos-btn-danger btn-compact"
									data-testid="confirm-reset-invite-link-btn"
									disabled={Boolean(busyAction)}
									onclick={handleConfirmResetLink}
								>
									{busyAction === 'reset-link' ? 'Resetting...' : 'Reset link'}
								</button>
							</div>
						</div>
					{:else}
						<button
							bind:this={resetTriggerBtn}
							type="button"
							class="reset-trigger-btn"
							data-testid="reset-invite-link-btn"
							disabled={Boolean(busyAction)}
							onclick={() => {
								actionError = null;
								pendingLinkAction = 'reset';
							}}
						>
							<Icon name="refresh" size={14} />
							<span>Reset link</span>
						</button>
					{/if}
				</div>
			</div>
		{/if}

		<!-- Private invite links list (`allowedDids`) -->
		{#if scopedLinks.length > 0}
			<div class="scoped-block" data-testid="scoped-invites-list">
				{#if isModal}
					<h3 class="subsection-heading">Private invite links ({scopedLinks.length})</h3>
				{:else}
					<h4 class="subsection-heading">Private invite links ({scopedLinks.length})</h4>
				{/if}
				<ul class="scoped-list" role="list">
					{#each scopedLinks as scoped (scoped.inviteLinkId)}
						<li class="scoped-row">
							<div class="scoped-info">
								<span class="scoped-target">{scopedTargetSummary(scoped.allowedDids)}</span>
								<span class="scoped-meta">
									{formatUsesLabel(scoped)} · {formatExpiryLabel(scoped.expiresAt)}
								</span>
							</div>
							<div class="scoped-actions">
								{#if scoped.inviteUrl}
									<button
										type="button"
										class="icon-action-btn"
										aria-label="Copy private invite link"
										title="Copy link"
										onclick={() => handleCopyUrl(scoped.inviteUrl)}
									>
										<Icon name="copy" size={14} />
									</button>
									<button
										type="button"
										class="icon-action-btn"
										aria-label="Show QR code for private invite link"
										title="Show QR code"
										onclick={() => openQrForLink(scoped, scopedTargetSummary(scoped.allowedDids))}
									>
										<Icon name="qr-code" size={14} />
									</button>
								{/if}
								<button
									type="button"
									class="revoke-scoped-btn"
									disabled={Boolean(busyAction)}
									onclick={() => handleRevokeScoped(scoped)}
								>
									{busyAction === `revoke:${scoped.inviteLinkId}` ? 'Revoking...' : 'Revoke'}
								</button>
							</div>
						</li>
					{/each}
				</ul>
			</div>
		{/if}
	</section>

	<!-- Join Requests queue -->
	{#if pendingRequests.length > 0 || generalLink?.mode === 'approvalRequired' || focusSection === 'join-requests'}
		<section
			bind:this={requestsSectionEl}
			id="inspector-join-requests"
			class="inspector-section"
			aria-label="Join requests"
			data-testid="join-requests-section"
		>
			<div class="section-header-row">
				{#if isModal}
					<h2 class="section-heading">Join requests</h2>
				{:else}
					<h3 class="section-heading">Join requests</h3>
				{/if}
				{#if pendingRequests.length > 0}
					<span class="requests-badge tabular-nums" data-testid="join-requests-count-badge">
						{pendingRequests.length}
					</span>
				{/if}
			</div>

			{#if pendingRequests.length === 0}
				<p class="empty-requests-note">No pending join requests right now.</p>
			{:else}
				<ul class="requests-list" role="list">
					{#each pendingRequests as req (req.joinRequestId)}
						{@const accountDid = stripDidFragment(req.requesterDid)}
						{@const profile = accountDid ? $profiles.cache.get(accountDid) : undefined}
						{@const displayName = resolveProfileName($profiles.cache, req.requesterDid)}
						{@const handle = requesterHandleLabel(req.requesterDid)}
						{@const isReqBusy = busyAction === `req:${req.joinRequestId}`}
						<li class="request-card" data-testid={`join-request-${req.joinRequestId}`}>
							<div class="request-identity">
								<Avatar
									src={profile?.avatar ?? null}
									name={displayName}
									id={accountDid || req.requesterDid}
									size={36}
									shape="circle"
								/>
								<div class="request-text">
									<span class="request-name">{displayName}</span>
									<span class="request-sub">
										{handle}
										{#if req.requestedAt}
											· {formatSidebarTime(req.requestedAt)}
										{/if}
									</span>
								</div>
							</div>
							<div class="request-actions">
								<button
									type="button"
									class="catmos-btn-secondary btn-compact"
									data-testid={`reject-request-${req.joinRequestId}`}
									disabled={Boolean(busyAction)}
									onclick={() => handleResolveRequest(req, false)}
								>
									Reject
								</button>
								<button
									type="button"
									class="catmos-btn-primary btn-compact"
									data-testid={`approve-request-${req.joinRequestId}`}
									disabled={Boolean(busyAction)}
									onclick={() => handleResolveRequest(req, true)}
								>
									{isReqBusy ? 'Approving...' : 'Approve'}
								</button>
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		</section>
	{/if}

	<InviteQrDialog
		open={qrOpen}
		url={qrLink?.inviteUrl ?? ''}
		title={conversation.displayName || 'Encrypted Group'}
		subtitle={qrSubtitle}
		onClose={() => {
			qrOpen = false;
		}}
	/>
{/if}

<style>
	.inspector-section {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-4);
		border-block-end: 1px solid var(--border);
	}

	.section-header-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.section-heading {
		font-size: var(--text-xs);
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--text-tertiary);
	}

	.subsection-heading {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		margin-block-end: var(--space-2);
	}

	.section-spinner {
		inline-size: 0.95rem;
		block-size: 0.95rem;
	}

	.inline-alert {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--danger-bg);
		color: var(--danger-text);
		font-size: var(--text-xs);
		line-height: 1.4;
	}

	.dismiss-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 1.5rem;
		block-size: 1.5rem;
		border-radius: var(--radius-sm);
		color: inherit;
		flex-shrink: 0;
	}

	.pref-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.pref-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		min-block-size: 2.5rem;
		padding: var(--space-1) var(--space-2);
		border-radius: var(--radius-md);
		cursor: pointer;
	}

	.pref-row:hover {
		background: var(--bg-hover);
	}

	.pref-row--compact {
		padding-inline: 0;
	}

	.pref-row--compact:hover {
		background: transparent;
	}

	.pref-label {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
	}

	.pref-label-stack {
		display: flex;
		flex-direction: column;
		gap: 0.125rem;
		min-inline-size: 0;
	}

	.pref-title {
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
	}

	.pref-hint {
		font-size: var(--text-xs);
		color: var(--text-tertiary);
		line-height: 1.35;
	}

	.active-link-card {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-elevated);
	}

	.link-meta-row {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.mode-pill {
		display: inline-flex;
		align-items: center;
		padding: 0.125rem 0.5rem;
		border-radius: var(--radius-full);
		font-size: 0.72rem;
		font-weight: 600;
		background: var(--bg-selected);
		color: var(--text-link);
	}

	.mode-pill--approval {
		background: var(--warning-bg);
		color: var(--warning-text);
	}

	.meta-stat {
		font-size: var(--text-xs);
		color: var(--text-tertiary);
	}

	.url-preview-box {
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		overflow: hidden;
	}

	.url-preview-text {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		display: block;
	}

	.link-actions-row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.btn-compact {
		min-block-size: 2rem;
		padding: 0 var(--space-3);
		font-size: var(--text-xs);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 0.35rem;
	}

	.coadmin-note {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--bg-surface);
		border: 1px dashed var(--border-strong);
		font-size: var(--text-xs);
		line-height: 1.45;
		color: var(--text-secondary);
	}

	.approval-row {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		border-block-start: 1px solid var(--border);
		padding-block-start: var(--space-2);
	}

	.invite-options-details {
		border-block-start: 1px solid var(--border);
		padding-block-start: var(--space-2);
	}

	.invite-options-summary {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		cursor: pointer;
		list-style: none;
		padding: var(--space-1) 0;
	}

	.invite-options-summary::-webkit-details-marker {
		display: none;
	}

	.invite-options-details[open] :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.invite-options-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding-block-start: var(--space-2);
	}

	.option-field {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
	}

	.option-label {
		font-size: var(--text-xs);
		font-weight: 500;
		color: var(--text-secondary);
	}

	.option-select,
	.option-input {
		min-block-size: 2rem;
		padding: 0 var(--space-2);
		border-radius: var(--radius-sm);
		border: 1px solid var(--border-input);
		background: var(--bg-input);
		color: var(--text-primary);
		font-size: var(--text-xs);
	}

	.option-warning {
		font-size: var(--text-xs);
		color: var(--danger-text);
		line-height: 1.35;
	}

	.reset-row {
		border-block-start: 1px solid var(--border);
		padding-block-start: var(--space-2);
	}

	.reset-trigger-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--danger-text);
		padding: var(--space-1) 0;
	}

	.reset-trigger-btn:hover:not(:disabled) {
		text-decoration: underline;
	}

	.reset-confirm-box {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--danger-bg);
	}

	.reset-confirm-copy {
		font-size: var(--text-xs);
		line-height: 1.4;
		color: var(--text-primary);
	}

	.reset-confirm-actions {
		display: flex;
		justify-content: flex-end;
		gap: var(--space-2);
	}

	.scoped-block {
		margin-block-start: var(--space-1);
	}

	.scoped-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.scoped-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-surface);
	}

	.scoped-info {
		display: flex;
		flex-direction: column;
		gap: 0.125rem;
		min-inline-size: 0;
	}

	.scoped-target {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.scoped-meta {
		font-size: 0.72rem;
		color: var(--text-tertiary);
	}

	.scoped-actions {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
	}

	.icon-action-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 1.75rem;
		block-size: 1.75rem;
		border-radius: var(--radius-sm);
		color: var(--text-secondary);
	}

	.icon-action-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.revoke-scoped-btn {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--danger-text);
		padding: 0.25rem 0.5rem;
		border-radius: var(--radius-sm);
	}

	.revoke-scoped-btn:hover:not(:disabled) {
		background: var(--danger-bg);
	}

	.requests-badge {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: 1.35rem;
		block-size: 1.35rem;
		padding: 0 0.35rem;
		border-radius: var(--radius-full);
		background: var(--accent-fill);
		color: var(--text-on-accent);
		font-size: 0.72rem;
		font-weight: 700;
	}

	.empty-requests-note {
		font-size: var(--text-xs);
		color: var(--text-tertiary);
	}

	.requests-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.request-card {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-elevated);
	}

	.request-identity {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
	}

	.request-text {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}

	.request-name {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.request-sub {
		font-size: var(--text-xs);
		color: var(--text-tertiary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.request-actions {
		display: flex;
		justify-content: flex-end;
		gap: var(--space-2);
	}
</style>
