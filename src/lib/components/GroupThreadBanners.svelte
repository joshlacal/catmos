<script lang="ts">
	/**
	 * In-thread banners for encrypted group invite links (`Spec §6.3`, `§7.1`, `§7.4`):
	 * 1. Solo group "Invite people" hero banner (0-member newly created group with auto-minted open link)
	 * 2. Waiting-for-Welcome banner for joining zero-leaf members (auto-clears on Welcome arrival)
	 * 3. Admin pending-knocks pill ("N people requested to join · Review")
	 */
	import { dedupeAccountDids, isSameAccountDid, stripDidFragment } from '#lib/did.ts';
	import { get } from 'svelte/store';
	import {
		listInviteLinks,
		listJoinRequests,
		proposePeerRepin,
		repinPeer,
		type Conversation,
		type PeerRepinProposalView
	} from '#lib/wasm.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { inviteLinksUi } from '#lib/stores/invite-links.ts';
	import { profiles, resolveProfileName } from '#lib/stores/profiles.ts';
	import { securityAlerts } from '#lib/stores/security-alerts.ts';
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
	let repinProposal = $state<PeerRepinProposalView | null>(null);
	let repinBusy = $state(false);
	let repinError = $state<string | null>(null);

	const peerNotices = $derived($securityAlerts.noticesByConversation.get(conversation.id) ?? []);
	const affectedPeersForRepin = $derived.by(() => {
		const changed = $securityAlerts.peerKeyChangedDids;
		if (changed.size === 0) return [];
		const myDid = $auth.user?.did;
		return dedupeAccountDids(conversation.members).filter((memberDid) => {
			const bare = stripDidFragment(memberDid);
			return bare && !isSameAccountDid(bare, myDid) && changed.has(bare);
		});
	});

	function hexToBytes(hex: string): Uint8Array {
		const clean = hex.trim().replace(/^0x/i, '');
		const out = new Uint8Array(Math.floor(clean.length / 2));
		for (let i = 0; i < out.length; i += 1) {
			out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16) || 0;
		}
		return out;
	}

	function peerLabel(peerDid?: string): string {
		if (!peerDid) return 'A member';
		return resolveProfileName($profiles.cache, stripDidFragment(peerDid) || peerDid);
	}

	async function handleProposeRepin(peerDid: string) {
		const myDid = $auth.user?.did;
		if (!myDid || repinBusy) return;
		repinBusy = true;
		repinError = null;
		try {
			repinProposal = await proposePeerRepin(myDid, peerDid);
		} catch (err) {
			repinError = err instanceof Error ? err.message : String(err);
		} finally {
			repinBusy = false;
		}
	}

	async function handleConfirmRepin() {
		const myDid = $auth.user?.did;
		if (!myDid || !repinProposal || repinBusy) return;
		repinBusy = true;
		repinError = null;
		try {
			await repinPeer(myDid, repinProposal.did, hexToBytes(repinProposal.offered_head_hex));
			securityAlerts.clearPeerRepin(repinProposal.did);
			showToast({
				message: `Verified and re-pinned safety key for ${peerLabel(repinProposal.did)}.`,
				tone: 'success'
			});
			repinProposal = null;
		} catch (err) {
			repinError = err instanceof Error ? err.message : String(err);
		} finally {
			repinBusy = false;
		}
	}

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
		void listJoinRequests(id)
			.then((requests) => {
				if (active) {
					inviteLinksUi.setPendingJoinRequestCount(
						id,
						requests.filter((request) => request.status === 'pending').length
					);
				}
			})
			.catch(() => {});
		if (get(inviteLinksUi).soloBanners[id]) {
			void listInviteLinks(id)
				.then((links) => {
					if (!active) return;
					const current = links.find(
						(link) => link.status === 'active' && !link.allowedDids?.length
					);
					inviteLinksUi.reconcileSoloBanner(id, current ?? null);
				})
				.catch(() => {});
		}
		return () => {
			active = false;
		};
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

{#if peerNotices.length > 0}
	{#each peerNotices as notice (notice.id)}
		<div
			class="thread-banner"
			class:thread-banner--security-warn={notice.kind === 'unexpected_own_leaf'}
			class:thread-banner--security-info={notice.kind !== 'unexpected_own_leaf'}
			role="status"
			data-testid="peer-security-notice"
		>
			<div class="banner-icon banner-icon--waiting" aria-hidden="true">
				<Icon name={notice.kind === 'unexpected_own_leaf' ? 'shield-alert' : 'shield'} size={16} />
			</div>
			<div class="banner-copy">
				<p class="banner-title">
					{#if notice.kind === 'peer_device_added'}
						{peerLabel(notice.peerDid)} {notice.message}
					{:else if notice.kind === 'peer_key_changed'}
						{peerLabel(notice.peerDid)}'s safety key changed
					{:else}
						{notice.message}
					{/if}
				</p>
			</div>
			{#if notice.kind !== 'unexpected_own_leaf'}
				<button
					type="button"
					class="banner-dismiss-btn"
					aria-label="Dismiss notice"
					onclick={() => securityAlerts.dismissPeerNotice(conversation.id, notice.id)}
				>
					<Icon name="x" size={14} />
				</button>
			{/if}
		</div>
	{/each}
{/if}

{#if affectedPeersForRepin.length > 0}
	<div class="thread-banner thread-banner--repin" role="status" data-testid="peer-repin-banner">
		<div class="banner-icon banner-icon--repin" aria-hidden="true">
			<Icon name="shield-alert" size={16} />
		</div>
		<div class="banner-copy">
			<p class="banner-title">
				{affectedPeersForRepin.length === 1
					? `${peerLabel(affectedPeersForRepin[0])}'s safety key changed`
					: `${affectedPeersForRepin.length} members' safety keys changed`}
			</p>
			<p class="banner-sub">
				You can keep messaging. Verify their safety number out-of-band before re-pinning their
				backup chain.
			</p>
			{#if repinProposal}
				<div class="repin-details">
					<p class="repin-row">
						<span>Previous safety number (epoch {repinProposal.previous_seq}):</span>
						<code>{repinProposal.old_safety_number}</code>
					</p>
					<p class="repin-row">
						<span>New safety number (epoch {repinProposal.offered_seq}):</span>
						<code>{repinProposal.safety_number}</code>
					</p>
					{#if repinProposal.hold_remaining_ms > 0}
						<p class="banner-sub">
							72-hour security hold active ({Math.ceil(
								repinProposal.hold_remaining_ms / 3_600_000
							)}h remaining before re-pin can complete).
						</p>
					{/if}
					<div class="solo-actions">
						<button
							type="button"
							class="catmos-btn-primary banner-action-btn"
							data-testid="confirm-peer-repin-btn"
							disabled={repinBusy || repinProposal.hold_remaining_ms > 0}
							onclick={handleConfirmRepin}
						>
							{repinBusy ? 'Re-pinning…' : 'Confirm & re-pin'}
						</button>
						<button
							type="button"
							class="catmos-btn-ghost banner-action-btn"
							disabled={repinBusy}
							onclick={() => {
								repinProposal = null;
								repinError = null;
							}}
						>
							Cancel
						</button>
					</div>
				</div>
			{:else}
				<div class="solo-actions">
					{#each affectedPeersForRepin as peerDid (peerDid)}
						<button
							type="button"
							class="catmos-btn-secondary banner-action-btn"
							data-testid="review-peer-repin-btn"
							disabled={repinBusy}
							onclick={() => handleProposeRepin(peerDid)}
						>
							Review safety key ({peerLabel(peerDid)})
						</button>
					{/each}
				</div>
			{/if}
			{#if repinError}
				<p class="repin-error" role="alert">{repinError}</p>
			{/if}
		</div>
	</div>
{/if}

{#if showAwaitingBanner}
	<div
		class="thread-banner thread-banner--waiting"
		role="status"
		data-testid="waiting-welcome-banner"
	>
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
				{pendingCount}
				{pendingCount === 1 ? 'person' : 'people'} requested to join · Review
			</span>
			<Icon name="chevron-right" size={14} />
		</button>
	</div>
{/if}

{#if showSoloBanner && soloBanner}
	<div
		class="thread-banner thread-banner--solo"
		role="region"
		aria-label="Invite people to this group"
		data-testid="solo-invite-banner"
	>
		<div class="solo-header">
			<div class="solo-title-group">
				<span class="banner-icon banner-icon--accent" aria-hidden="true">
					<Icon name="link" size={16} />
				</span>
				<div>
					<p class="banner-title">Invite people to {conversation.displayName || 'this group'}</p>
					<p class="banner-sub">Share this encrypted invite link or QR code to bring people in.</p>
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

	.thread-banner--security-info {
		background: color-mix(in oklab, var(--accent) 6%, var(--bg-elevated));
	}

	.thread-banner--security-warn {
		background: var(--danger-bg);
	}

	.thread-banner--repin {
		align-items: flex-start;
		background: color-mix(in oklab, var(--accent) 10%, var(--bg-elevated));
	}

	.banner-icon--repin {
		background: color-mix(in oklab, var(--danger) 18%, transparent);
		color: var(--danger-text);
	}

	.repin-details {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.repin-row {
		display: flex;
		flex-direction: column;
		gap: 0.15rem;
		font-size: var(--text-xs);
		color: var(--text-secondary);
	}

	.repin-row code {
		font-family: var(--font-mono);
		color: var(--text-primary);
		overflow-wrap: anywhere;
	}

	.repin-error {
		font-size: var(--text-xs);
		color: var(--danger-text);
		margin-block-start: var(--space-1);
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
