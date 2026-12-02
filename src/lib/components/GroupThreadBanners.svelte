<script lang="ts">
	/**
	 * In-thread banners for encrypted group invite links (`Spec §6.3`, `§7.1`, `§7.4`):
	 * 1. Solo group "Invite people" hero banner (0-member newly created group with auto-minted open link)
	 * 2. Waiting-for-Welcome banner for joining zero-leaf members (auto-clears on Welcome arrival)
	 * 3. Admin pending-knocks pill ("N people requested to join · Review")
	 */
	import { dedupeAccountDids } from '#lib/did.ts';
	import { get } from 'svelte/store';
	import { listInviteLinks, listJoinRequests } from '#lib/wasm.ts';
	import { inviteLinksUi } from '#lib/stores/invite-links.ts';
	import type { Conversation } from '#lib/wasm.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import Icon from './Icon.svelte';
	import InviteQrDialog from './InviteQrDialog.svelte';

	let {
		conversation,
		isAdmin = false,
		refreshPending = false,
		checkingWelcome = false,
		onCheckWelcome,
		onReviewRequests,
		onOpenInviteSettings
	}: {
		conversation: Conversation;
		isAdmin?: boolean;
		refreshPending?: boolean;
		checkingWelcome?: boolean;
		onCheckWelcome?: () => void;
		onReviewRequests?: () => void;
		onOpenInviteSettings?: () => void;
	} = $props();

	let qrOpen = $state(false);

	const canWebShare = $derived(
		typeof navigator !== 'undefined' && typeof navigator.share === 'function'
	);

	const soloBanner = $derived($inviteLinksUi.soloBanners[conversation.id] ?? null);
	const memberCount = $derived(dedupeAccountDids(conversation.members).length);
	const showSoloBanner = $derived(
		Boolean(conversation.isGroup && soloBanner && soloBanner.link.inviteUrl && memberCount <= 1)
	);

	const awaitingEntry = $derived($inviteLinksUi.awaitingWelcome[conversation.id] ?? null);
	const showAwaitingBanner = $derived(Boolean(conversation.awaitingLeaf || awaitingEntry));

	const conversationRevision = $derived($inviteLinksUi.revisionByConvo[conversation.id] ?? 0);
	const pendingCount = $derived($inviteLinksUi.pendingJoinRequestCounts[conversation.id] ?? 0);
	const showPendingPill = $derived(Boolean(conversation.isGroup && isAdmin && pendingCount > 0));

	$effect(() => {
		if (!isAdmin || !refreshPending) return;
		const id = conversation.id;
		void conversationRevision;
		let active = true;
		void listJoinRequests(id).then((requests) => {
			if (active) {
				inviteLinksUi.setPendingJoinRequestCount(
					id,
					requests.filter((request) => request.status === 'pending').length
				);
			}
		}).catch(() => {});
		if (get(inviteLinksUi).soloBanners[id]) {
			void listInviteLinks(id).then((links) => {
				if (!active) return;
				const current = links.find(
					(link) => link.status === 'active' && !link.allowedDids?.length
				);
				inviteLinksUi.reconcileSoloBanner(id, current ?? null);
			}).catch(() => {});
		}
		return () => { active = false; };
	});

	async function handleCopySoloLink() {
		const url = soloBanner?.link.inviteUrl;
		if (!url) return;
		try {
			await navigator.clipboard.writeText(url);
			showToast({ message: 'Invite link copied.', tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy invite link.', tone: 'error' });
		}
	}

	async function handleShareSoloLink() {
		const url = soloBanner?.link.inviteUrl;
		if (!url || !canWebShare) return;
		try {
			await navigator.share({
				title: conversation.displayName || 'Encrypted Group',
				text: `Join "${conversation.displayName || 'Encrypted Group'}" on Catbird:`,
				url
			});
		} catch (err) {
			if (err instanceof DOMException && err.name === 'AbortError') return;
			await handleCopySoloLink();
		}
	}
</script>

{#if showAwaitingBanner}
	<div class="thread-banner thread-banner--waiting" role="status" data-testid="waiting-welcome-banner">
		<div class="banner-icon banner-icon--waiting" aria-hidden="true">
			<Icon name="clock" size={16} />
		</div>
		<div class="banner-copy">
			<p class="banner-title">
				You've joined {conversation.displayName || awaitingEntry?.title || 'this group'}.
			</p>
			<p class="banner-sub">
				Waiting for another member's device to finish setting up encryption. Messages will appear
				automatically once ready.
			</p>
		</div>
		{#if onCheckWelcome}
			<button
				type="button"
				class="catmos-btn-secondary banner-action-btn"
				disabled={checkingWelcome}
				onclick={onCheckWelcome}
			>
				{checkingWelcome ? 'Checking...' : 'Check now'}
			</button>
		{/if}
	</div>
{/if}

{#if showPendingPill}
	<div class="pending-pill-bar">
		<button
			type="button"
			class="pending-knocks-pill"
			data-testid="pending-knocks-pill"
			onclick={() => onReviewRequests?.()}
		>
			<Icon name="user-plus" size={15} />
			<span>
				{pendingCount} {pendingCount === 1 ? 'person' : 'people'} requested to join · Review
			</span>
			<Icon name="chevron-right" size={14} />
		</button>
	</div>
{/if}

{#if showSoloBanner && soloBanner}
	<div class="thread-banner thread-banner--solo" role="region" aria-label="Invite people to this group" data-testid="solo-invite-banner">
		<div class="solo-header">
			<div class="solo-title-group">
				<span class="banner-icon banner-icon--accent" aria-hidden="true">
					<Icon name="link" size={16} />
				</span>
				<div>
					<p class="banner-title">Invite people to {conversation.displayName || 'this group'}</p>
					<p class="banner-sub">
						Share this encrypted invite link or QR code to bring people in.
					</p>
				</div>
			</div>
			<button
				type="button"
				class="banner-dismiss-btn"
				aria-label="Dismiss invite banner"
				onclick={() => inviteLinksUi.dismissSoloBanner(conversation.id)}
			>
				<Icon name="x" size={15} />
			</button>
		</div>
		<div class="solo-actions">
			<button
				type="button"
				class="catmos-btn-primary banner-action-btn"
				data-testid="solo-copy-link-btn"
				onclick={handleCopySoloLink}
			>
				<Icon name="copy" size={14} />
				<span>Copy link</span>
			</button>
			<button
				type="button"
				class="catmos-btn-secondary banner-action-btn"
				data-testid="solo-qr-btn"
				onclick={() => {
					qrOpen = true;
				}}
			>
				<Icon name="qr-code" size={14} />
				<span>Show QR code</span>
			</button>
			{#if canWebShare}
				<button
					type="button"
					class="catmos-btn-secondary banner-action-btn"
					onclick={handleShareSoloLink}
				>
					<Icon name="share" size={14} />
					<span>Share</span>
				</button>
			{/if}
			{#if onOpenInviteSettings}
				<button
					type="button"
					class="catmos-btn-ghost banner-action-btn"
					onclick={onOpenInviteSettings}
				>
					<span>Link settings</span>
				</button>
			{/if}
		</div>
	</div>

	<InviteQrDialog
		open={qrOpen}
		url={soloBanner.link.inviteUrl ?? ''}
		title={conversation.displayName || 'Encrypted Group'}
		subtitle="Scan to join this encrypted group"
		onClose={() => {
			qrOpen = false;
		}}
	/>
{/if}

<style>
	.thread-banner {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-3) var(--space-4);
		border-block-end: 1px solid var(--border);
		background: var(--bg-elevated);
		flex-shrink: 0;
	}

	.thread-banner--waiting {
		background: color-mix(in oklab, var(--accent) 8%, var(--bg-elevated));
	}

	.thread-banner--solo {
		flex-direction: column;
		align-items: stretch;
		gap: var(--space-3);
		background: color-mix(in oklab, var(--accent) 7%, var(--bg-elevated));
	}

	.solo-header {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-3);
	}

	.solo-title-group {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
		min-inline-size: 0;
	}

	.banner-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 2rem;
		block-size: 2rem;
		border-radius: var(--radius-md);
		flex-shrink: 0;
	}

	.banner-icon--waiting {
		background: var(--bg-selected);
		color: var(--text-link);
	}

	.banner-icon--accent {
		background: var(--bg-selected);
		color: var(--text-link);
	}

	.banner-copy {
		display: flex;
		flex-direction: column;
		gap: 0.15rem;
		flex: 1;
		min-inline-size: 0;
	}

	.banner-title {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
		line-height: 1.35;
	}

	.banner-sub {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		line-height: 1.4;
	}

	.banner-dismiss-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 1.75rem;
		block-size: 1.75rem;
		border-radius: var(--radius-sm);
		color: var(--text-tertiary);
		flex-shrink: 0;
	}

	.banner-dismiss-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.solo-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.banner-action-btn {
		min-block-size: 2rem;
		padding: 0 var(--space-3);
		font-size: var(--text-xs);
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		flex-shrink: 0;
	}

	.pending-pill-bar {
		display: flex;
		justify-content: center;
		padding: var(--space-2) var(--space-4);
		border-block-end: 1px solid var(--border);
		background: var(--bg-chat);
		flex-shrink: 0;
	}

	.pending-knocks-pill {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		padding: 0.35rem 0.85rem;
		border-radius: var(--radius-full);
		background: var(--bg-selected);
		color: var(--text-link);
		font-size: var(--text-xs);
		font-weight: 600;
		border: 1px solid color-mix(in oklab, var(--accent) 26%, transparent);
		cursor: pointer;
	}

	.pending-knocks-pill:hover {
		background: color-mix(in oklab, var(--accent) 22%, transparent);
	}
</style>
