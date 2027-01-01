<script lang="ts">
	/**
	 * Column 1 Workspace Rail (60px, `Spec §4.1`, `§9.4`):
	 * - Top icon: DMs & Private Groups (`direct` + `group` inbox) with aggregate unread badge.
	 * - Divider.
	 * - Circular chat-enabled Atmosphere Group Workspace icons with unread dot, mention count pill,
	 *   and active selection pill.
	 * - Active `"Acting as @group via @member"` workspace entry even before channels are enabled.
	 * - Bottom `+` button to Create, Enable Channels, or Join a Workspace.
	 */
	import { conversations } from '#lib/stores/conversations.ts';
	import { preferences } from '#lib/stores/preferences.ts';
	import { workspaceConversationIds, workspaces } from '#lib/stores/workspaces.ts';
	import {
		getWorkspaceUnreadStats,
		hostBadgeLabel,
		isByoHost,
		workspaceMonogram,
		type WorkspaceSummary
	} from '#lib/workspaces.ts';
	import Icon from './Icon.svelte';

	let {
		onSelectDms,
		onSelectWorkspace,
		onOpenCreateModal
	}: {
		onSelectDms: () => void;
		onSelectWorkspace: (groupDid: string) => void;
		onOpenCreateModal: () => void;
	} = $props();

	const mutedSet = $derived(new Set($preferences.mutedIds));

	const conversationsById = $derived(new Map($conversations.items.map((c) => [c.id, c])));

	const dmUnreadCount = $derived.by(() => {
		let total = 0;
		for (const convo of $conversations.items) {
			if (convo.conversationKind === 'channel' || $workspaceConversationIds.has(convo.id)) {
				continue;
			}
			if (mutedSet.has(convo.id)) continue;
			total += Math.max(0, convo.unreadCount ?? 0);
		}
		return total;
	});

	const uninitializedActiveGroup = $derived.by(() => {
		const gs = $workspaces.activeGroupSession;
		if (!gs) return null;
		const exists = $workspaces.workspaces.some((w) => w.groupDid === gs.groupDid);
		return exists ? null : gs;
	});

	function workspaceHue(seed: string): number {
		let hash = 0;
		for (let i = 0; i < seed.length; i += 1) {
			hash = (hash * 31 + seed.charCodeAt(i)) >>> 0;
		}
		return hash % 360;
	}

	function workspaceAriaLabel(
		ws: WorkspaceSummary,
		unreadCount: number,
		mentionCount: number
	): string {
		const parts = [ws.displayName];
		if (isByoHost(ws.hostOrigin)) {
			parts.push(`hosted on ${hostBadgeLabel(ws.hostOrigin)}`);
		}
		if (mentionCount > 0) {
			parts.push(`${mentionCount} ${mentionCount === 1 ? 'mention' : 'mentions'}`);
		} else if (unreadCount > 0) {
			parts.push(`${unreadCount} unread`);
		}
		return parts.join(', ');
	}
</script>

<nav class="workspace-rail" aria-label="Workspaces" data-testid="workspace-rail">
	<div class="rail-item-wrap" class:is-active={$workspaces.selectedWorkspaceDid === null}>
		<span class="rail-indicator" aria-hidden="true"></span>
		<button
			type="button"
			class="rail-btn rail-btn--dms"
			class:is-active={$workspaces.selectedWorkspaceDid === null}
			aria-label={dmUnreadCount > 0
				? `Direct Messages and Private Groups, ${dmUnreadCount} unread`
				: 'Direct Messages and Private Groups'}
			aria-current={$workspaces.selectedWorkspaceDid === null ? 'page' : undefined}
			title="DMs & Private Groups"
			data-testid="rail-dms-btn"
			onclick={onSelectDms}
		>
			<Icon name="message-circle" size={20} />
			{#if dmUnreadCount > 0}
				<span class="rail-badge tabular-nums" aria-hidden="true">
					{dmUnreadCount > 99 ? '99+' : dmUnreadCount}
				</span>
			{/if}
		</button>
	</div>

	<div class="rail-divider" role="separator" aria-orientation="horizontal"></div>

	<ul class="rail-workspaces" role="list" aria-label="Atmosphere Group workspaces">
		{#if uninitializedActiveGroup}
			{@const active = $workspaces.selectedWorkspaceDid === uninitializedActiveGroup.groupDid}
			<li class="rail-item-wrap" class:is-active={active}>
				<span class="rail-indicator" aria-hidden="true"></span>
				<button
					type="button"
					class="rail-btn rail-btn--workspace rail-btn--setup"
					class:is-active={active}
					style={`--ws-hue: ${workspaceHue(uninitializedActiveGroup.groupDid)};`}
					aria-label={`${uninitializedActiveGroup.groupDisplayName ?? uninitializedActiveGroup.groupHandle}, active group session`}
					aria-current={active ? 'page' : undefined}
					title={`Acting as @${uninitializedActiveGroup.groupHandle} (setup channels)`}
					data-testid={`rail-ws-${uninitializedActiveGroup.groupDid}`}
					onclick={() => onSelectWorkspace(uninitializedActiveGroup.groupDid)}
				>
					<span class="ws-monogram" aria-hidden="true">
						{workspaceMonogram(
							uninitializedActiveGroup.groupDisplayName ?? '',
							uninitializedActiveGroup.groupHandle
						)}
					</span>
					<span class="rail-setup-dot" aria-hidden="true"></span>
				</button>
			</li>
		{/if}

		{#each $workspaces.workspaces as ws (ws.groupDid)}
			{@const isSelected = $workspaces.selectedWorkspaceDid === ws.groupDid}
			{@const stats = getWorkspaceUnreadStats(ws, conversationsById, mutedSet)}
			{@const hostUnreachable =
				$workspaces.hostStatusByGroup[ws.groupDid]?.status === 'unreachable'}
			<li
				class="rail-item-wrap"
				class:is-active={isSelected}
				class:has-unread={!isSelected && stats.hasUnread}
			>
				<span class="rail-indicator" aria-hidden="true"></span>
				<button
					type="button"
					class="rail-btn rail-btn--workspace"
					class:is-active={isSelected}
					style={`--ws-hue: ${workspaceHue(ws.groupDid)};`}
					aria-label={workspaceAriaLabel(ws, stats.unreadCount, stats.mentionCount)}
					aria-current={isSelected ? 'page' : undefined}
					title={isByoHost(ws.hostOrigin)
						? `${ws.displayName} (@${ws.handle} · ${hostBadgeLabel(ws.hostOrigin)})`
						: `${ws.displayName} (@${ws.handle})`}
					data-testid={`rail-ws-${ws.groupDid}`}
					onclick={() => onSelectWorkspace(ws.groupDid)}
				>
					<span class="ws-monogram" aria-hidden="true">
						{workspaceMonogram(ws.displayName, ws.handle)}
					</span>
					{#if stats.mentionCount > 0}
						<span class="rail-badge rail-badge--mention tabular-nums" aria-hidden="true">
							{stats.mentionCount > 99 ? '99+' : stats.mentionCount}
						</span>
					{:else if stats.unreadCount > 0}
						<span class="rail-unread-dot" aria-hidden="true"></span>
					{/if}
					{#if hostUnreachable}
						<span class="rail-offline-dot" aria-hidden="true" title="Workspace host unreachable"
						></span>
					{/if}
				</button>
			</li>
		{/each}
	</ul>

	<div class="rail-footer">
		<button
			type="button"
			class="rail-btn rail-btn--add"
			aria-label="Create or join workspace"
			title="Create, enable, or join workspace"
			data-testid="rail-add-workspace-btn"
			onclick={onOpenCreateModal}
		>
			<Icon name="plus" size={20} />
		</button>
	</div>
</nav>

<style>
	.workspace-rail {
		display: flex;
		flex-direction: column;
		align-items: center;
		inline-size: 60px;
		min-inline-size: 60px;
		block-size: 100%;
		padding-block: var(--space-3);
		gap: var(--space-2);
		background: var(--bg-app);
		border-inline-end: 1px solid var(--border);
		flex-shrink: 0;
		user-select: none;
		z-index: 4;
	}

	.rail-divider {
		inline-size: 28px;
		block-size: 1px;
		background: var(--border-strong);
		margin-block: var(--space-1);
		flex-shrink: 0;
	}

	.rail-workspaces {
		flex: 1;
		min-block-size: 0;
		inline-size: 100%;
		overflow-y: auto;
		overflow-x: hidden;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		list-style: none;
		padding: 0;
		margin: 0;
		scrollbar-width: none;
	}

	.rail-workspaces::-webkit-scrollbar {
		display: none;
	}

	.rail-item-wrap {
		position: relative;
		inline-size: 100%;
		display: flex;
		align-items: center;
		justify-content: center;
	}

	.rail-indicator {
		position: absolute;
		inset-inline-start: 0;
		inline-size: 3px;
		block-size: 0;
		border-start-end-radius: var(--radius-full);
		border-end-end-radius: var(--radius-full);
		background: var(--accent);
		opacity: 0;
		transition:
			block-size var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.rail-item-wrap.has-unread .rail-indicator {
		block-size: 10px;
		opacity: 0.85;
		background: var(--text-primary);
	}

	.rail-item-wrap.is-active .rail-indicator {
		block-size: 26px;
		opacity: 1;
		background: var(--accent);
	}

	.rail-btn {
		position: relative;
		inline-size: 44px;
		block-size: 44px;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		border-radius: 50%;
		border: 1px solid var(--border);
		background: var(--bg-surface);
		color: var(--text-secondary);
		transition:
			border-radius var(--dur-fast) var(--ease-out),
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			transform var(--dur-fast) var(--ease-out);
	}

	.rail-btn:hover {
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border-color: var(--border-strong);
		color: var(--text-primary);
	}

	.rail-btn:focus-visible {
		outline: 2px solid var(--focus-ring);
		outline-offset: 2px;
	}

	.rail-btn.is-active {
		border-radius: var(--radius-md);
		background: var(--accent-fill);
		border-color: transparent;
		color: var(--text-on-accent);
		box-shadow: var(--shadow-sm);
	}

	.rail-btn--workspace:not(.is-active) {
		background: color-mix(in oklab, hsl(var(--ws-hue, 215) 68% 54%) 18%, var(--bg-surface));
		color: var(--text-primary);
		border-color: color-mix(in oklab, hsl(var(--ws-hue, 215) 68% 54%) 35%, var(--border));
	}

	.rail-btn--workspace:not(.is-active):hover {
		background: color-mix(in oklab, hsl(var(--ws-hue, 215) 68% 54%) 28%, var(--bg-elevated));
	}

	.rail-btn--setup {
		border-style: dashed;
	}

	.ws-monogram {
		font-size: var(--text-sm);
		font-weight: 700;
		letter-spacing: -0.02em;
		line-height: 1;
	}

	.rail-btn--add {
		background: transparent;
		border-style: dashed;
		border-color: var(--border-strong);
		color: var(--text-secondary);
	}

	.rail-btn--add:hover {
		border-style: solid;
		border-color: var(--accent);
		color: var(--accent);
		background: color-mix(in oklab, var(--accent) 12%, transparent);
	}

	.rail-badge {
		position: absolute;
		inset-block-end: -3px;
		inset-inline-end: -3px;
		min-inline-size: 18px;
		block-size: 18px;
		padding-inline: 5px;
		border-radius: var(--radius-full);
		background: var(--accent-fill);
		color: var(--text-on-accent);
		border: 2px solid var(--bg-app);
		font-size: 0.6875rem;
		font-weight: 700;
		line-height: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
	}

	.rail-badge--mention {
		background: var(--danger-fill);
		color: #ffffff;
	}

	.rail-unread-dot {
		position: absolute;
		inset-block-end: -1px;
		inset-inline-end: -1px;
		inline-size: 10px;
		block-size: 10px;
		border-radius: 50%;
		background: var(--accent);
		border: 2px solid var(--bg-app);
	}

	.rail-setup-dot {
		position: absolute;
		inset-block-start: -1px;
		inset-inline-end: -1px;
		inline-size: 10px;
		block-size: 10px;
		border-radius: 50%;
		background: var(--warning);
		border: 2px solid var(--bg-app);
	}

	.rail-offline-dot {
		position: absolute;
		inset-block-start: -2px;
		inset-inline-end: -2px;
		inline-size: 11px;
		block-size: 11px;
		border-radius: 50%;
		background: var(--warning);
		border: 2px solid var(--bg-app);
	}

	.rail-footer {
		padding-block-start: var(--space-1);
		flex-shrink: 0;
	}
</style>
