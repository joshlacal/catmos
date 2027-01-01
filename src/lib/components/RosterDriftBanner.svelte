<script lang="ts">
	/**
	 * Non-blocking Workspace & Channel Transcript Banners (`Spec §5.3`, `§5.5`, `§9.2`, `§9.4`):
	 * - `"Acting as @group via @member"` routing notice (and `@member` sign-in prompt if unauthenticated)
	 * - `Workspace host unreachable` (non-blocking)
	 * - `Channel unlinked from workspace` (non-blocking)
	 * - `UnverifiedWorkspaceBinding` (fail-closed warning; refuses automatic roster sync)
	 * - Admin / Moderator `GroupRosterReconciler` drift banner with 1-click Reconcile
	 */
	import {
		activeChannelContext,
		workspaces,
		type ActiveGroupSession
	} from '#lib/stores/workspaces.ts';
	import { hasActionableDrift } from '#lib/workspaces.ts';
	import { describeChatError } from '#lib/chat-errors.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import Icon from './Icon.svelte';

	let {
		onSignInAsMember
	}: {
		onSignInAsMember?: (session: ActiveGroupSession) => void;
	} = $props();

	let reconcileError = $state<string | null>(null);

	const ctx = $derived($activeChannelContext);
	const groupSession = $derived($workspaces.activeGroupSession);

	const showDriftBanner = $derived.by(() => {
		if (!ctx) return false;
		const canReconcile =
			ctx.workspace.viewerMlsRole === 'admin' || ctx.workspace.viewerMlsRole === 'moderator';
		return canReconcile && hasActionableDrift(ctx.drift);
	});

	const reconciling = $derived(
		ctx ? Boolean($workspaces.reconcilingByConvo[ctx.channel.conversationId]) : false
	);

	const driftSummary = $derived.by(() => {
		if (!ctx?.drift) return '';
		const d = ctx.drift;
		const parts: string[] = [];
		if (d.membersToRemove.length > 0) {
			parts.push(
				`${d.membersToRemove.length} ${d.membersToRemove.length === 1 ? 'member was' : 'members were'} removed from @${ctx.workspace.handle.replace(/^@/, '')}`
			);
		}
		if (d.roleUpdates.length > 0) {
			parts.push(
				`${d.roleUpdates.length} ${d.roleUpdates.length === 1 ? 'role' : 'roles'} changed`
			);
		}
		if (parts.length === 0 && d.inviteLinkRotationNeeded) {
			parts.push(`#${ctx.channel.name} invite link needs rotation`);
		}
		return parts.join(' · ');
	});

	const driftDetail = $derived.by(() => {
		if (!ctx?.drift) return '';
		const d = ctx.drift;
		const actions: string[] = [];
		if (d.membersToRemove.length > 0) {
			actions.push(`Remove from #${ctx.channel.name}`);
		}
		if (d.roleUpdates.length > 0) {
			actions.push('sync MLS roles');
		}
		if (d.inviteLinkRotationNeeded) {
			actions.push('rotate invite link');
		}
		const base = actions.length > 0 ? `${actions.join(', ')}?` : '';
		if (d.affectedUnjoinedChannels.length > 0) {
			const count = d.affectedUnjoinedChannels.length;
			return `${base} Also rotates ${count} other readable ${count === 1 ? 'channel' : 'channels'}.`;
		}
		return base;
	});

	const hasAnyBanner = $derived(
		Boolean(
			groupSession ||
			ctx?.hostStatus.status === 'unreachable' ||
			ctx?.bindingStatus.kind === 'host_unreachable' ||
			ctx?.bindingStatus.kind === 'channel_unlinked' ||
			ctx?.bindingStatus.kind === 'unverified' ||
			showDriftBanner
		)
	);

	async function handleReconcile() {
		if (!ctx || reconciling) return;
		reconcileError = null;
		try {
			const outcome = await workspaces.reconcileChannel(ctx.workspace.groupDid, ctx.channel);
			const removed = outcome.removedDids.length;
			const rotated = Boolean(outcome.rotatedInviteLinkId);
			showToast({
				message:
					removed > 0 || rotated
						? `Reconciled #${ctx.channel.name}${removed > 0 ? ` (${removed} removed)` : ''}${rotated ? ' · link rotated' : ''}.`
						: `Channel #${ctx.channel.name} is now in sync.`,
				tone: 'success'
			});
		} catch (err) {
			reconcileError = describeChatError(err, 'Could not reconcile channel roster.').message;
		}
	}
</script>

{#if hasAnyBanner}
	<section class="ws-banners" aria-label="Workspace channel status" data-testid="workspace-banners">
		{#if groupSession}
			<div
				class="ws-banner"
				class:ws-banner--warning={!groupSession.memberAuthenticated}
				class:ws-banner--info={groupSession.memberAuthenticated}
				role="status"
				data-testid="group-session-banner"
			>
				<span class="ws-banner-icon" aria-hidden="true">
					<Icon name={groupSession.memberAuthenticated ? 'shield' : 'shield-alert'} size={16} />
				</span>
				<div class="ws-banner-copy">
					<p class="ws-banner-title">
						Acting as @{groupSession.groupHandle.replace(/^@/, '')} via @{(
							groupSession.memberHandle ?? groupSession.memberDid
						).replace(/^@/, '')}
					</p>
					<p class="ws-banner-sub">
						{#if groupSession.memberAuthenticated}
							Encrypted messages and device keys stay strictly on your personal account.
						{:else}
							Sign in as @{(groupSession.memberHandle ?? groupSession.memberDid).replace(/^@/, '')}
							on this device to unlock encrypted chat. Group accounts never hold encryption keys.
						{/if}
					</p>
				</div>
				{#if !groupSession.memberAuthenticated && onSignInAsMember}
					<button
						type="button"
						class="catmos-btn-primary ws-banner-btn"
						data-testid="sign-in-as-member-btn"
						onclick={() => onSignInAsMember?.(groupSession)}
					>
						Sign in as @{(groupSession.memberHandle ?? groupSession.memberDid).replace(/^@/, '')}
					</button>
				{/if}
			</div>
		{/if}

		{#if ctx}
			{#if ctx.hostStatus.status === 'unreachable' || ctx.bindingStatus.kind === 'host_unreachable'}
				<div
					class="ws-banner ws-banner--warning"
					role="status"
					data-testid="banner-host-unreachable"
				>
					<span class="ws-banner-icon" aria-hidden="true">
						<Icon name="wifi-off" size={16} />
					</span>
					<div class="ws-banner-copy">
						<p class="ws-banner-title">Workspace host unreachable</p>
						<p class="ws-banner-sub">
							Existing encrypted messaging continues normally. Roster sync will resume when
							{ctx.workspace.hostOrigin.replace(/^https?:\/\//, '')} responds.
						</p>
					</div>
					<button
						type="button"
						class="catmos-btn-secondary ws-banner-btn"
						onclick={() => void workspaces.refresh({ force: true })}
					>
						Retry
					</button>
				</div>
			{:else if ctx.bindingStatus.kind === 'channel_unlinked'}
				<div class="ws-banner ws-banner--info" role="status" data-testid="banner-channel-unlinked">
					<span class="ws-banner-icon" aria-hidden="true">
						<Icon name="link" size={16} />
					</span>
					<div class="ws-banner-copy">
						<p class="ws-banner-title">Channel unlinked from workspace</p>
						<p class="ws-banner-sub">
							The directory entry for #{ctx.channel.name} was removed from the workspace host. Existing
							members keep access to this encrypted room.
						</p>
					</div>
				</div>
			{:else if ctx.bindingStatus.kind === 'unverified'}
				<div
					class="ws-banner ws-banner--danger"
					role="alert"
					data-testid="banner-unverified-binding"
				>
					<span class="ws-banner-icon" aria-hidden="true">
						<Icon name="shield-alert" size={16} />
					</span>
					<div class="ws-banner-copy">
						<p class="ws-banner-title">Unverified workspace binding</p>
						<p class="ws-banner-sub">
							{ctx.bindingStatus.reason ??
								"This channel's signed MLS metadata does not match the workspace directory. Automatic roster sync is paused."}
						</p>
					</div>
				</div>
			{/if}

			{#if showDriftBanner}
				<div class="ws-banner ws-banner--warning" role="status" data-testid="roster-drift-banner">
					<span class="ws-banner-icon" aria-hidden="true">
						<Icon name="users" size={16} />
					</span>
					<div class="ws-banner-copy">
						<p class="ws-banner-title">{driftSummary}</p>
						{#if driftDetail}
							<p class="ws-banner-sub">{driftDetail}</p>
						{/if}
						{#if reconcileError}
							<p class="ws-banner-error" role="alert">{reconcileError}</p>
						{/if}
					</div>
					<button
						type="button"
						class="catmos-btn-primary ws-banner-btn"
						disabled={reconciling}
						data-testid="reconcile-drift-btn"
						onclick={handleReconcile}
					>
						{reconciling ? 'Reconciling…' : 'Reconcile'}
					</button>
				</div>
			{/if}
		{/if}
	</section>
{/if}

<style>
	.ws-banners {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-4) 0;
		flex-shrink: 0;
	}

	.ws-banner {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-surface);
	}

	.ws-banner--info {
		background: var(--badge-accent-bg);
		border-color: color-mix(in oklab, var(--accent) 30%, transparent);
	}

	.ws-banner--warning {
		background: var(--warning-bg);
		border-color: color-mix(in oklab, var(--warning-border) 50%, transparent);
	}

	.ws-banner--danger {
		background: var(--danger-bg);
		border-color: color-mix(in oklab, var(--danger) 45%, transparent);
	}

	.ws-banner-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		color: var(--text-link);
	}

	.ws-banner--warning .ws-banner-icon {
		color: var(--warning-text);
	}

	.ws-banner--danger .ws-banner-icon {
		color: var(--danger-text);
	}

	.ws-banner-copy {
		flex: 1;
		min-inline-size: 0;
	}

	.ws-banner-title {
		font-size: var(--text-sm);
		font-weight: 650;
		color: var(--text-primary);
		margin: 0;
	}

	.ws-banner-sub {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		line-height: 1.4;
		margin: 2px 0 0;
	}

	.ws-banner-error {
		font-size: var(--text-xs);
		color: var(--danger-text);
		margin: 4px 0 0;
	}

	.ws-banner-btn {
		flex-shrink: 0;
		font-size: var(--text-xs);
		padding-block: 6px;
		padding-inline: var(--space-3);
	}
</style>
