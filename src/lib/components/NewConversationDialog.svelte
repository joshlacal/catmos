<script lang="ts">
	import { onDestroy } from 'svelte';
	import { describeCreateConversationError } from '#lib/chat-errors.ts';
	import { stripDidFragment } from '#lib/did.ts';
	import {
		generateAutoGroupTitle,
		resolveSmartSplitPlan,
		type SmartSplitPlan
	} from '#lib/smart-split.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { inviteLinksUi } from '#lib/stores/invite-links.ts';
	import type { NewConversationInitialConfig } from '#lib/stores/ui.ts';
	import type { InviteLinkInfo, SearchResult } from '#lib/wasm.ts';
	import * as api from '#lib/wasm.ts';
	import {
		announce,
		announceStatus,
		cancelStatusAnnouncement,
		showToast
	} from '#lib/utils/announcer.ts';
	import { closeWithReset, useDialogLightDismiss } from '#lib/utils/dialog.ts';
	import { useAutoFocus } from '#lib/utils/focus.ts';
	import FieldError from './FieldError.svelte';
	import Icon from './Icon.svelte';
	import InviteQrDialog from './InviteQrDialog.svelte';
	import UserSearch from './UserSearch.svelte';

	type CreationMode = 'direct' | 'group';

	interface ScopedInviteHandoff {
		conversationId: string;
		groupTitle: string;
		directCount: number;
		scopedRecipients: SearchResult[];
		excludedCount: number;
		link: InviteLinkInfo;
	}

	let {
		open = false,
		initialConfig = null,
		onClose,
		onCreated
	}: {
		open: boolean;
		initialConfig?: NewConversationInitialConfig | null;
		onClose: () => void;
		onCreated?: (convoId: string) => void;
	} = $props();

	let dialogEl: HTMLDialogElement | null = $state(null);

	let mode = $state<CreationMode>('direct');
	let introText = $state('');
	let groupName = $state('');
	let groupDescription = $state('');
	let selectedMembers = $state<SearchResult[]>([]);
	let creating = $state(false);
	let formGeneration = 0;
	let destroyed = false;
	let membersError = $state('');
	let submitError = $state('');

	// Viewer-aware Smart Split (`2a`) live state
	let splitLoading = $state(false);
	let splitPlan = $state<SmartSplitPlan<SearchResult> | null>(null);
	let splitSeq = 0;

	const smartSplitStatusMessage = $derived.by(() => {
		if (!open || mode !== 'group' || selectedMembers.length === 0) return '';
		if (splitLoading) return 'Checking invite eligibility…';
		if (!splitPlan) return '';
		const parts: string[] = [];
		if (splitPlan.direct.length > 0) {
			parts.push(
				`${splitPlan.direct.length} direct invite${splitPlan.direct.length === 1 ? '' : 's'}`
			);
		}
		if (splitPlan.scopedLink.length > 0) {
			parts.push(
				`${splitPlan.scopedLink.length} private invite link${splitPlan.scopedLink.length === 1 ? '' : 's'}`
			);
		}
		if (splitPlan.excludedNotAccepting.length > 0) {
			parts.push(`${splitPlan.excludedNotAccepting.length} not accepting invites`);
		}
		if (splitPlan.excludedBlocked.length > 0) {
			parts.push(`${splitPlan.excludedBlocked.length} blocked`);
		}
		return parts.length > 0
			? `Invite eligibility updated: ${parts.join(', ')}.`
			: 'Invite eligibility updated.';
	});

	$effect(() => {
		if (!smartSplitStatusMessage) {
			cancelStatusAnnouncement('new-convo-smart-split');
			return;
		}
		announceStatus('new-convo-smart-split', smartSplitStatusMessage, {
			delayMs: splitLoading ? 150 : 120
		});
	});

	onDestroy(() => {
		destroyed = true;
		formGeneration += 1;
		cancelStatusAnnouncement('new-convo-smart-split');
	});

	// Post-creation handoff state for `allowedDids`-scoped invite links (`Spec §7.1`)
	let handoff = $state<ScopedInviteHandoff | null>(null);
	let qrOpen = $state(false);

	const canWebShare = $derived(
		typeof navigator !== 'undefined' && typeof navigator.share === 'function'
	);

	function resetForm() {
		formGeneration += 1;
		mode = initialConfig?.mode ?? 'direct';
		groupName = initialConfig?.groupName ?? '';
		groupDescription = '';
		introText = '';
		selectedMembers = initialConfig?.members ? [...initialConfig.members] : [];
		creating = false;
		membersError = '';
		submitError = '';
		splitLoading = false;
		splitPlan = null;
		handoff = null;
		qrOpen = false;
	}

	$effect(() => {
		if (!dialogEl) return;
		if (open) {
			if (!dialogEl.open) {
				resetForm();
				dialogEl.showModal();
				requestAnimationFrame(() => {
					const input = dialogEl?.querySelector<HTMLInputElement>('#new-convo-user-search');
					input?.focus();
				});
			}
			// A cleared conversation list belongs to a new scope. Dismiss the
			// previous form immediately, even if the worker never replies.
			const isCurrent = conversations.currentUntilReset();
			return conversations.subscribe(() => {
				if (isCurrent() || !dialogEl?.open) return;
				formGeneration += 1;
				closeWithReset(dialogEl, 'cancel');
			});
		} else if (dialogEl.open) {
			closeWithReset(dialogEl);
		}
	});

	// Run viewer-aware Smart Split whenever selected members change in group mode (`2a`).
	$effect(() => {
		if (!open || mode !== 'group') {
			splitSeq += 1;
			splitPlan = null;
			splitLoading = false;
			return;
		}
		const currentMembers = [...selectedMembers];
		if (currentMembers.length === 0) {
			splitSeq += 1;
			splitPlan = null;
			splitLoading = false;
			return;
		}
		const seq = ++splitSeq;
		splitPlan = null;
		splitLoading = true;
		const viewerDid = $auth.user?.did;
		void resolveSmartSplitPlan(viewerDid, currentMembers)
			.then((plan) => {
				if (seq !== splitSeq) return;
				splitPlan = plan;
			})
			.catch(() => {
				if (seq !== splitSeq) return;
				splitPlan = null;
			})
			.finally(() => {
				if (seq === splitSeq) {
					splitLoading = false;
				}
			});
	});

	function handleModeChange(nextMode: CreationMode) {
		mode = nextMode;
		membersError = '';
		submitError = '';
		if (nextMode === 'direct' && selectedMembers.length > 1) {
			selectedMembers = selectedMembers.slice(0, 1);
		}
	}

	function handleDialogClose() {
		if (dialogEl?.open) return;
		if (dialogEl) {
			dialogEl.returnValue = '';
		}
		if (open) {
			onClose();
		}
	}

	function requestClose() {
		if (creating) {
			closeWithReset(dialogEl, 'hidden');
			return;
		}
		if (handoff) {
			const convoId = handoff.conversationId;
			handoff = null;
			closeWithReset(dialogEl, 'created');
			onCreated?.(convoId);
			return;
		}
		closeWithReset(dialogEl, 'cancel');
	}

	const excludedDids = $derived(
		$auth.user?.did ? [stripDidFragment($auth.user.did)].filter(Boolean) : []
	);

	const previewAutoTitle = $derived.by(() => {
		if (groupName.trim()) return groupName.trim();
		const eligibleUsers = splitPlan
			? [...splitPlan.direct.map((c) => c.user), ...splitPlan.scopedLink.map((c) => c.user)]
			: selectedMembers;
		return generateAutoGroupTitle(eligibleUsers);
	});

	const groupPrimaryCta = $derived.by(() => {
		if (selectedMembers.length === 0) {
			return 'Create empty group & get link';
		}
		if (splitPlan) {
			const directCount = splitPlan.direct.length;
			const scopedCount = splitPlan.scopedLink.length;
			if (scopedCount > 0) {
				return directCount > 0 ? 'Create group & invite link' : 'Create group & get private link';
			}
		}
		return 'Create group';
	});

	function memberDisplayLabel(user: SearchResult): string {
		return user.displayName?.trim() || `@${user.handle}`;
	}

	async function copyHandoffLink() {
		const url = handoff?.link.inviteUrl;
		if (!url) return;
		try {
			await navigator.clipboard.writeText(url);
			showToast({ message: 'Private invite link copied.', tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy invite link.', tone: 'error' });
		}
	}

	async function shareHandoffLink() {
		const current = handoff;
		const url = current?.link.inviteUrl;
		if (!current || !url || !canWebShare) return;
		try {
			await navigator.share({
				title: `Join "${current.groupTitle}" on Catbird Chat`,
				text: `Join our encrypted group "${current.groupTitle}" on Catbird Chat:`,
				url
			});
		} catch {
			// User cancelled native share sheet
		}
	}

	function finishHandoff() {
		if (!handoff) return;
		const convoId = handoff.conversationId;
		handoff = null;
		closeWithReset(dialogEl, 'created');
		onCreated?.(convoId);
	}

	async function handleSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (creating || (mode === 'group' && splitLoading)) return;

		// Hiding leaves the submitted request running. Only its own open form
		// may navigate, and a sidebar reset invalidates even background results.
		const submittedForm = formGeneration;
		const sameList = conversations.currentUntilReset();
		const interrupted = () => destroyed || !sameList();
		const ownsForm = () => submittedForm === formGeneration && open && dialogEl?.open;
		function finish(id: string) {
			if (!ownsForm()) return;
			creating = false;
			closeWithReset(dialogEl, 'created');
			onCreated?.(id);
		}
		function inviteUnavailable(id: string, message: string, tone: 'info' | 'error') {
			if (ownsForm()) {
				showToast({ message, tone });
				finish(id);
			} else {
				showToast({
					message: 'Group created, but the invite link is unavailable. Check Group Settings.',
					tone: 'warning',
					actionLabel: 'Open group',
					onAction: () => {
						if (!interrupted()) onCreated?.(id);
					}
				});
			}
		}
		function fail(message: string, kind: CreationMode) {
			if (ownsForm()) {
				creating = false;
				submitError = message;
			} else {
				// Toasts are hidden behind other dialogs. Keep the failure available
				// until dismissed without showing the old form's private details.
				showToast({
					message:
						kind === 'group'
							? 'Could not confirm group creation. Check your chats before trying again.'
							: 'Could not confirm the message request. Check your chats before trying again.',
					tone: 'error',
					durationMs: 0
				});
			}
		}

		membersError = '';
		submitError = '';

		if (mode === 'direct') {
			if (selectedMembers.length === 0) {
				membersError = 'Select a Bluesky account to start a direct message.';
				const searchInput = dialogEl?.querySelector<HTMLInputElement>('#new-convo-user-search');
				searchInput?.focus();
				return;
			}
			creating = true;
			try {
				const recipient = selectedMembers[0];
				const recipientDid = stripDidFragment(recipient.did) || recipient.did;
				const recipientName = memberDisplayLabel(recipient);
				const existingId = conversations.findDirectConversation(recipientDid);
				if (existingId) {
					conversations.select(existingId);
					creating = false;
					closeWithReset(dialogEl, 'created');
					announce(`Opened existing conversation with ${recipientName}`);
					onCreated?.(existingId);
					return;
				}
				const created = await conversations.createGroup(
					'',
					[recipientDid],
					introText.trim() || undefined,
					{ select: false }
				);
				if (interrupted() || !created) return;
				showToast({ message: `Sent a message request to ${recipientName}`, tone: 'success' });
				finish(created.id);
				return;
			} catch (err) {
				if (interrupted()) return;
				console.error('[catmos] create direct conversation failed', err);
				fail(describeCreateConversationError(err, 'direct').message, 'direct');
				return;
			}
		}

		// Group mode (`Spec §7.1`): 0-member solo creation, optional name, Smart Split `2a`
		creating = true;
		try {
			const groupMembers = [...selectedMembers];
			const title = groupName.trim();
			const trimmedDesc = groupDescription.trim() || undefined;
			const inviterHandle = $auth.user?.handle?.replace(/^@/, '') || undefined;

			// Compute authoritative Smart Split plan if members are selected
			const plan =
				groupMembers.length > 0 ? await resolveSmartSplitPlan($auth.user?.did, groupMembers) : null;
			if (interrupted()) return;

			const directDids = plan ? plan.direct.map((c) => c.did) : [];
			const scopedCandidates = plan ? plan.scopedLink : [];
			const scopedDids = scopedCandidates.map((c) => c.did);
			if (groupMembers.length > 0 && directDids.length === 0 && scopedDids.length === 0) {
				if (!ownsForm()) {
					showToast({
						message: 'Group not created. Review the selected contacts and try again.',
						tone: 'error',
						durationMs: 0
					});
					return;
				}
				membersError =
					'Select someone who accepts invites, or remove the contacts to create an empty group.';
				creating = false;
				return;
			}
			const excludedCount = plan
				? plan.excludedBlocked.length + plan.excludedNotAccepting.length
				: 0;

			const eligibleMembers = plan
				? [...plan.direct.map((c) => c.user), ...plan.scopedLink.map((c) => c.user)]
				: [];
			const effectiveTitle = title || generateAutoGroupTitle(eligibleMembers);

			const created = await conversations.createGroup(effectiveTitle, directDids, trimmedDesc, {
				select: false
			});
			if (interrupted() || !created) return;

			// Case 1: Solo creation (0 direct, 0 scoped) -> auto-mint default open invite link + in-thread banner
			if (directDids.length === 0 && scopedDids.length === 0) {
				let linkCreated = false;
				try {
					const openLink = await api.createInviteLink({
						conversationId: created.id,
						mode: 'open',
						previewTitle: effectiveTitle,
						previewDescription: trimmedDesc ?? null,
						inviterHandle: inviterHandle ?? null
					});
					if (interrupted()) return;
					linkCreated = Boolean(openLink.inviteUrl);
					if (linkCreated) inviteLinksUi.setSoloBanner(created.id, effectiveTitle, openLink);
				} catch (linkErr) {
					if (interrupted()) return;
					console.warn('[catmos] auto-mint solo invite link warning:', linkErr);
				}
				if (!linkCreated) {
					inviteUnavailable(
						created.id,
						`Created "${effectiveTitle}". Create an invite link from Group Settings.`,
						'info'
					);
					return;
				}
				showToast({ message: `Created "${effectiveTitle}" with an invite link.`, tone: 'success' });
				finish(created.id);
				return;
			}

			// Case 2: >=1 scoped invite link recipients -> mint allowedDids-scoped open link (+14d, maxUses = count)
			if (scopedDids.length > 0) {
				const expiresAt = new Date(Date.now() + 14 * 24 * 60 * 60 * 1000).toISOString();
				const scopedLink = await api
					.createInviteLink({
						conversationId: created.id,
						mode: 'open',
						allowedDids: scopedDids,
						maxUses: scopedDids.length,
						expiresAt,
						previewTitle: effectiveTitle,
						previewDescription: trimmedDesc ?? null,
						inviterHandle: inviterHandle ?? null
					})
					.catch(() => null);
				if (interrupted()) return;
				if (!scopedLink?.inviteUrl) {
					inviteUnavailable(
						created.id,
						`Created "${effectiveTitle}", but the private invite link could not be shared.`,
						'error'
					);
					return;
				}
				if (!ownsForm()) {
					showToast({
						message: `Created "${effectiveTitle}". Share the private invite link from Group Settings.`,
						tone: 'info'
					});
					return;
				}
				creating = false;
				handoff = {
					conversationId: created.id,
					groupTitle: effectiveTitle,
					directCount: directDids.length,
					scopedRecipients: scopedCandidates.map((c) => c.user),
					excludedCount,
					link: scopedLink
				};
				announce(`Created "${effectiveTitle}" and private invite link.`);
				return;
			}

			// Case 3: All eligible contacts in Direct Native Invite
			showToast({ message: `Created group "${effectiveTitle}"`, tone: 'success' });
			finish(created.id);
		} catch (err) {
			if (interrupted()) return;
			console.error('[catmos] create group failed', err);
			fail(describeCreateConversationError(err, 'group').message, 'group');
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	class="catmos-dialog new-convo-dialog"
	aria-modal="true"
	aria-labelledby="new-convo-heading"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleDialogClose}
>
	<header class="dialog-header">
		<h1 id="new-convo-heading">
			{handoff ? 'Share private invite link' : 'New conversation'}
		</h1>
		{#if creating}
			<button type="button" class="catmos-btn-secondary" onclick={requestClose}>Hide</button>
		{:else}
			<button
				type="button"
				class="dialog-close-btn"
				onclick={requestClose}
				aria-label="Close dialog"
			>
				<Icon name="x" size={18} />
			</button>
		{/if}
	</header>

	{#if handoff}
		<div class="dialog-scroll" data-testid="scoped-invite-handoff">
			<div class="handoff-summary">
				<span class="handoff-icon" aria-hidden="true">
					<Icon name="link" size={18} />
				</span>
				<div class="handoff-summary-copy">
					<strong>{handoff.groupTitle} is ready</strong>
					<p>
						{#if handoff.directCount > 0}
							{handoff.directCount}
							{handoff.directCount === 1 ? 'person was' : 'people were'} added directly.
						{/if}
						Share this private link with
						{handoff.scopedRecipients.length}
						{handoff.scopedRecipients.length === 1 ? 'person' : 'people'} — only they can redeem it, and
						it expires in 14 days.
					</p>
				</div>
			</div>

			<ul class="handoff-recipients" role="list" aria-label="Invited via private link">
				{#each handoff.scopedRecipients as recipient (recipient.did)}
					<li class="handoff-recipient-pill">
						<span>{memberDisplayLabel(recipient)}</span>
						<small>@{recipient.handle}</small>
					</li>
				{/each}
			</ul>

			{#if handoff.link.inviteUrl}
				<div class="handoff-url-box">
					<code class="handoff-url-code">{handoff.link.inviteUrl}</code>
				</div>

				<div class="handoff-actions">
					<button
						type="button"
						class="catmos-btn-primary"
						use:useAutoFocus
						onclick={copyHandoffLink}
						data-testid="handoff-copy-link"
					>
						<Icon name="copy" size={16} />
						<span>Copy link</span>
					</button>
					<button
						type="button"
						class="catmos-btn-secondary"
						onclick={() => {
							qrOpen = true;
						}}
						data-testid="handoff-show-qr"
					>
						<Icon name="qr-code" size={16} />
						<span>Show QR code</span>
					</button>
					{#if canWebShare}
						<button type="button" class="catmos-btn-secondary" onclick={shareHandoffLink}>
							<Icon name="share" size={16} />
							<span>Share</span>
						</button>
					{/if}
				</div>
			{/if}
		</div>

		<footer class="dialog-footer">
			<button
				type="button"
				class="catmos-btn-primary"
				use:useAutoFocus={!handoff.link.inviteUrl}
				onclick={finishHandoff}
				data-testid="handoff-open-group"
			>
				Open group
			</button>
		</footer>
	{:else}
		<form class="dialog-form" onsubmit={handleSubmit} novalidate>
			<div class="dialog-scroll">
				<fieldset class="catmos-segmented mode-switch" disabled={creating}>
					<legend class="visually-hidden">Conversation type</legend>
					<label>
						<input
							type="radio"
							name="new-convo-mode"
							value="direct"
							checked={mode === 'direct'}
							onchange={() => handleModeChange('direct')}
						/>
						<span>Direct message</span>
					</label>
					<label>
						<input
							type="radio"
							name="new-convo-mode"
							value="group"
							checked={mode === 'group'}
							onchange={() => handleModeChange('group')}
						/>
						<span>Group chat</span>
					</label>
				</fieldset>

				{#if mode === 'group'}
					<div class="field-group">
						<label for="new-group-name" class="field-label">Group name (optional)</label>
						<input
							id="new-group-name"
							type="text"
							class="field-input"
							bind:value={groupName}
							disabled={creating}
							maxlength={100}
							placeholder={previewAutoTitle}
						/>
					</div>

					<div class="field-group">
						<label for="new-group-desc" class="field-label">Description (optional)</label>
						<input
							id="new-group-desc"
							type="text"
							class="field-input"
							bind:value={groupDescription}
							disabled={creating}
							maxlength={240}
							placeholder="Topic or purpose for this group"
						/>
					</div>
				{/if}

				<fieldset class="field-group" disabled={creating} aria-labelledby="new-convo-members-label">
					<label id="new-convo-members-label" for="new-convo-user-search" class="field-label">
						{mode === 'direct' ? 'Recipient' : 'Members (optional)'}
					</label>
					<UserSearch
						bind:selected={selectedMembers}
						mode={mode === 'direct' ? 'single' : 'multiple'}
						inputId="new-convo-user-search"
						placeholder={mode === 'group'
							? 'Add Bluesky people, or leave blank to get a link…'
							: 'Search by Bluesky name or handle...'}
						excludeDids={excludedDids}
						followsDid={$auth.user?.did ? stripDidFragment($auth.user.did) : null}
						invalid={Boolean(membersError)}
						describedBy={membersError ? 'new-convo-members-error' : undefined}
					/>
					<FieldError id="new-convo-members-error" message={membersError} class="field-error" />
				</fieldset>

				{#if mode === 'direct' && selectedMembers.length > 0 && !conversations.findDirectConversation(selectedMembers[0].did)}
					<div class="field-group">
						<label class="field-label" for="direct-intro">First message (optional)</label>
						<textarea
							class="field-input"
							id="direct-intro"
							bind:value={introText}
							disabled={creating}
							placeholder="👋"
							rows="2"></textarea>
					</div>
				{/if}

				{#if mode === 'group' && selectedMembers.length === 0}
					<div class="solo-hint" data-testid="solo-group-hint">
						<Icon name="link" size={15} />
						<span>
							Start an empty encrypted group now and get a shareable invite link &amp; QR code right
							away.
						</span>
					</div>
				{:else if mode === 'group' && selectedMembers.length > 0}
					<section
						class="smart-split-card"
						aria-label="Invite eligibility breakdown"
						data-testid="smart-split-preview"
					>
						<div class="smart-split-header">
							<span class="smart-split-title">How everyone will join</span>
							{#if splitLoading}
								<span class="smart-split-checking">Checking…</span>
							{/if}
						</div>

						{#if splitPlan}
							{#if splitPlan.direct.length > 0}
								<div class="split-bucket" data-testid="split-bucket-direct">
									<div class="split-bucket-head">
										<span class="split-badge split-badge--direct">
											<Icon name="check" size={12} />
											Direct invite ({splitPlan.direct.length})
										</span>
									</div>
									<ul class="split-list" role="list">
										{#each splitPlan.direct as item (item.did)}
											<li class="split-item">
												<span class="split-name">{memberDisplayLabel(item.user)}</span>
												<span class="split-reason">{item.reason}</span>
											</li>
										{/each}
									</ul>
								</div>
							{/if}

							{#if splitPlan.scopedLink.length > 0}
								<div class="split-bucket" data-testid="split-bucket-scoped">
									<div class="split-bucket-head">
										<span class="split-badge split-badge--scoped">
											<Icon name="link" size={12} />
											Private invite link ({splitPlan.scopedLink.length})
										</span>
									</div>
									<ul class="split-list" role="list">
										{#each splitPlan.scopedLink as item (item.did)}
											<li class="split-item">
												<span class="split-name">{memberDisplayLabel(item.user)}</span>
												<span class="split-reason">{item.reason}</span>
											</li>
										{/each}
									</ul>
								</div>
							{/if}

							{#if splitPlan.excludedNotAccepting.length > 0}
								<div class="split-bucket" data-testid="split-bucket-not-accepting">
									<div class="split-bucket-head">
										<span class="split-badge split-badge--excluded">
											<Icon name="shield-alert" size={12} />
											Not accepting invites ({splitPlan.excludedNotAccepting.length})
										</span>
									</div>
									<ul class="split-list" role="list">
										{#each splitPlan.excludedNotAccepting as item (item.did)}
											<li class="split-item split-item--muted">
												<span class="split-name">{memberDisplayLabel(item.user)}</span>
												<span class="split-reason">{item.reason}</span>
											</li>
										{/each}
									</ul>
								</div>
							{/if}

							{#if splitPlan.excludedBlocked.length > 0}
								<div class="split-bucket" data-testid="split-bucket-blocked">
									<div class="split-bucket-head">
										<span class="split-badge split-badge--blocked">
											<Icon name="ban" size={12} />
											Blocked ({splitPlan.excludedBlocked.length})
										</span>
									</div>
									<ul class="split-list" role="list">
										{#each splitPlan.excludedBlocked as item (item.did)}
											<li class="split-item split-item--muted">
												<span class="split-name">{memberDisplayLabel(item.user)}</span>
												<span class="split-reason">{item.reason}</span>
											</li>
										{/each}
									</ul>
								</div>
							{/if}
						{/if}
					</section>
				{/if}

				{#if submitError}
					<div
						class="submit-error"
						role="alert"
						tabindex="-1"
						{@attach (node) => useAutoFocus(node).destroy}
					>
						<Icon name="alert-triangle" size={16} />
						<span>{submitError}</span>
					</div>
				{/if}

				<div class="visually-hidden" role="status" aria-live="polite" aria-atomic="true">
					{smartSplitStatusMessage}
				</div>
			</div>

			<footer class="dialog-footer">
				{#if creating}
					<span class="pending-note" role="status">Hiding keeps this request running.</span>
				{:else}
					<a class="catmos-btn-ghost invite-link-entry" href="/join">Join with an invite link</a>
				{/if}
				<button
					type="button"
					class="catmos-btn-secondary"
					onclick={requestClose}
					disabled={creating}
				>
					Cancel
				</button>
				<button
					type="submit"
					class="catmos-btn-primary"
					disabled={creating || (mode === 'group' && splitLoading)}
					data-testid="new-convo-submit"
				>
					{#if creating}
						<progress class="catmos-progress btn-progress" aria-label="Creating conversation"
						></progress>
						<span>Creating...</span>
					{:else}
						<span>{mode === 'direct' ? 'Start chat' : groupPrimaryCta}</span>
					{/if}
				</button>
			</footer>
		</form>
	{/if}
</dialog>

{#if handoff?.link.inviteUrl}
	<InviteQrDialog
		open={qrOpen}
		url={handoff.link.inviteUrl}
		title={handoff.groupTitle}
		subtitle={`Private link for ${handoff.scopedRecipients.length} ${handoff.scopedRecipients.length === 1 ? 'person' : 'people'}`}
		onClose={() => {
			qrOpen = false;
		}}
	/>
{/if}

<style>
	.new-convo-dialog {
		inline-size: min(33rem, calc(100vw - 2rem));
		/* Keep the header above the form during the native exit transition. */
		flex-direction: column;
	}

	.dialog-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-4) var(--space-5);
		border-block-end: 1px solid var(--border);
		flex-shrink: 0;
	}

	.dialog-header h1 {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.dialog-close-btn {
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

	.dialog-close-btn:hover:not(:disabled) {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.dialog-form {
		display: flex;
		flex-direction: column;
		min-block-size: 0;
		flex: 1;
	}

	.dialog-scroll {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding: var(--space-5);
		overflow-y: auto;
		min-block-size: 0;
		flex: 1;
	}

	fieldset.field-group {
		min-inline-size: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}

	.mode-switch {
		width: 100%;
	}

	.field-group {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.field-label {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.field-input {
		display: block;
		width: 100%;
		min-block-size: max(2.5rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		background: var(--bg-input);
		border: 1px solid var(--border-input);
		border-radius: var(--radius-md);
		color: var(--text-primary);
		font-size: var(--text-body);
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out);
	}

	.field-input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: none;
	}

	.field-input::placeholder {
		color: var(--text-muted);
	}

	.field-group :global(.field-error) {
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.solo-hint {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: color-mix(in oklab, var(--accent-fill) 10%, var(--bg-elevated));
		border: 1px solid color-mix(in oklab, var(--accent-fill) 24%, var(--border));
		color: var(--text-secondary);
		font-size: var(--text-sm);
		line-height: 1.45;
	}

	.smart-split-card {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
	}

	.smart-split-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
	}

	.smart-split-title {
		font-size: var(--text-xs);
		font-weight: 700;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--text-muted);
	}

	.smart-split-checking {
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.split-bucket {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.split-bucket-head {
		display: flex;
		align-items: center;
	}

	.split-badge {
		display: inline-flex;
		align-items: center;
		gap: 0.3rem;
		padding: 0.15rem 0.55rem;
		border-radius: var(--radius-full);
		font-size: var(--text-xs);
		font-weight: 600;
	}

	.split-badge--direct {
		background: var(--badge-success-bg);
		color: var(--success-text);
	}

	.split-badge--scoped {
		background: var(--badge-accent-bg);
		color: var(--text-link);
	}

	.split-badge--excluded {
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-muted);
	}

	.split-badge--blocked {
		background: var(--danger-bg);
		color: var(--danger-text);
	}

	.split-list {
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		margin: 0;
		padding: 0;
	}

	.split-item {
		display: flex;
		flex-direction: column;
		padding: 0.25rem var(--space-2);
		border-radius: var(--radius-sm);
		font-size: var(--text-sm);
	}

	.split-name {
		font-weight: 600;
		color: var(--text-primary);
	}

	.split-reason {
		font-size: var(--text-xs);
		color: var(--text-secondary);
	}

	.split-item--muted .split-name {
		color: var(--text-secondary);
	}

	.split-item--muted .split-reason {
		color: var(--text-muted);
	}

	.handoff-summary {
		display: flex;
		align-items: flex-start;
		gap: var(--space-3);
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		background: color-mix(in oklab, var(--accent-fill) 10%, var(--bg-elevated));
		border: 1px solid color-mix(in oklab, var(--accent-fill) 28%, var(--border));
	}

	.handoff-icon {
		color: var(--text-link);
		margin-block-start: 2px;
	}

	.handoff-summary-copy {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.handoff-summary-copy strong {
		color: var(--text-primary);
	}

	.handoff-summary-copy p {
		margin: 0;
		line-height: 1.45;
	}

	.handoff-recipients {
		list-style: none;
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
	}

	.handoff-recipient-pill {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		padding: 0.3rem 0.65rem;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-primary);
	}

	.handoff-recipient-pill small {
		font-weight: 400;
		color: var(--text-secondary);
	}

	.handoff-url-box {
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-input);
		border: 1px solid var(--border);
		overflow: hidden;
	}

	.handoff-url-code {
		display: block;
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.handoff-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.handoff-actions > button {
		flex: 1 1 8rem;
		min-block-size: 2.75rem;
	}

	.submit-error {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--danger-bg);
		border: 1px solid var(--danger-text);
		color: var(--danger-text);
		font-size: var(--text-sm);
	}

	.dialog-footer {
		display: flex;
		justify-content: flex-end;
		flex-wrap: wrap;
		gap: var(--space-2);
		padding: var(--space-4) var(--space-5);
		border-block-start: 1px solid var(--border);
		flex-shrink: 0;
	}

	.invite-link-entry {
		margin-inline-end: auto;
	}

	.pending-note {
		flex: 1 1 11rem;
		align-self: center;
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.btn-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-width: 2px;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}
</style>
