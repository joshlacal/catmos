<script lang="ts">
	import type { Conversation } from '#lib/wasm.ts';
	import { dedupeAccountDids, isSameAccountDid, stripDidFragment } from '#lib/did.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { profiles, resolveProfileName } from '#lib/stores/profiles.ts';
	import { activeChannelContext } from '#lib/stores/workspaces.ts';
	import {
		formatChannelAuthOutageBanner,
		formatVerificationProgressLabel,
		isChannelAnnouncement,
		isChannelRoleGated
	} from '#lib/workspaces.ts';
	import { useRovingMenu } from '#lib/utils/popover.ts';
	import { formatShortcut } from '#lib/utils/shortcuts.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';

	let {
		conversation,
		sidebarCollapsed = false,
		showInspector = false,
		onBack,
		onExpandSidebar,
		onOpenSearch,
		onToggleInspector
	}: {
		conversation: Conversation;
		sidebarCollapsed?: boolean;
		showInspector?: boolean;
		onBack: () => void;
		onExpandSidebar: () => void;
		onOpenSearch: () => void;
		onToggleInspector: () => void;
	} = $props();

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

	let title = $derived.by(() => {
		if (conversation.isGroup) {
			return conversation.displayName.trim() || 'Group conversation';
		}
		if (otherDid) {
			if (otherProfile) {
				return resolveProfileName($profiles.cache, otherDid);
			}
			if (conversation.displayName && !conversation.displayName.startsWith('did:')) {
				return conversation.displayName;
			}
			return resolveProfileName($profiles.cache, otherDid);
		}
		return conversation.displayName || 'Conversation';
	});

	let avatarSrc = $derived.by(() => {
		if (conversation.isGroup) {
			return conversation.avatarDataUrl ?? null;
		}
		return otherProfile?.avatar ?? conversation.avatarDataUrl ?? null;
	});

	let dmHandle = $derived.by(() => {
		if (conversation.isGroup) return null;
		const raw = otherProfile?.handle?.trim();
		if (!raw || raw.startsWith('did:')) return null;
		const clean = raw.startsWith('@') ? raw : `@${raw}`;
		return clean === title ? null : clean;
	});

	let channelCtx = $derived(
		$activeChannelContext?.channel.conversationId === conversation.id ? $activeChannelContext : null
	);
	let d1Badge = $derived(
		channelCtx?.verificationProgress
			? formatVerificationProgressLabel(channelCtx.verificationProgress)
			: null
	);
	let outageBanner = $derived(formatChannelAuthOutageBanner(channelCtx?.outageState));

	let memberCountText = $derived.by(() => {
		const count = dedupeAccountDids(conversation.members).length || conversation.members.length;
		return count === 1 ? '1 member' : `${count} members`;
	});
</script>

<header class="chat-header" class:has-outage-banner={outageBanner.visible}>
	<div class="chat-header-row">
		<div class="chat-header-left">
			<button
				type="button"
				class="header-nav-btn mobile-back-btn"
				onclick={onBack}
				aria-label="Back to conversations"
				title="Back to conversations"
			>
				<Icon name="chevron-left" size={20} />
			</button>

			{#if sidebarCollapsed}
				<button
					type="button"
					class="header-nav-btn desktop-expand-btn"
					onclick={onExpandSidebar}
					aria-label="Show conversations sidebar"
					title={`Show sidebar (${formatShortcut('B')})`}
				>
					<Icon name="sidebar" size={18} />
				</button>
			{/if}

			{#if channelCtx}
				<span class="channel-header-badge" aria-hidden="true">
					<Icon
						name={isChannelRoleGated(channelCtx.channel)
							? 'lock'
							: isChannelAnnouncement(channelCtx.channel)
								? 'megaphone'
								: 'hash'}
						size={17}
					/>
				</span>
			{:else}
				<Avatar
					src={avatarSrc}
					name={title}
					id={otherDid ?? conversation.id}
					size={34}
					shape={conversation.isGroup ? 'squircle' : 'circle'}
				/>
			{/if}

			<div class="chat-header-info">
				<div class="chat-title-row">
					<h1 class="chat-title">
						{channelCtx ? `#${channelCtx.channel.name}` : title}
					</h1>
					{#if channelCtx?.channel.archived}
						<span class="header-policy-pill" data-testid="header-archived-pill">Archived</span>
					{:else if channelCtx?.channel.postPolicy === 'adminsOnly'}
						<span class="header-policy-pill" data-testid="header-post-policy-pill">
							Admins only
						</span>
					{:else if channelCtx?.channel.postPolicy === 'moderatorsAndAdmins'}
						<span class="header-policy-pill" data-testid="header-post-policy-pill">
							Mods & admins
						</span>
					{/if}
					{#if d1Badge && d1Badge.tone !== 'verified'}
						<button
							type="button"
							class="header-verify-pill"
							class:is-warning={d1Badge.tone === 'warning'}
							title={d1Badge.detail}
							data-testid="header-d1-verification-pill"
							onclick={onToggleInspector}
						>
							<Icon name={d1Badge.tone === 'warning' ? 'shield-alert' : 'shield'} size={11} />
							<span>{d1Badge.label}</span>
						</button>
					{/if}
				</div>
				<p class="chat-meta">
					<span class="encryption-status">
						<Icon name="shield-filled" size={12} class="encryption-shield" />
						<span>Encrypted</span>
					</span>

					{#if channelCtx}
						<span class="meta-dot" aria-hidden="true">&middot;</span>
						<span class="meta-detail">{channelCtx.workspace.displayName}</span>
						{#if channelCtx.channel.topic}
							<span class="meta-dot meta-description-sep" aria-hidden="true">&middot;</span>
							<span class="meta-description">{channelCtx.channel.topic}</span>
						{/if}
					{:else if conversation.isGroup}
						<span class="meta-dot" aria-hidden="true">&middot;</span>
						<span class="meta-detail tabular-nums">{memberCountText}</span>
						{#if conversation.description}
							<span class="meta-dot meta-description-sep" aria-hidden="true">&middot;</span>
							<span class="meta-description">{conversation.description}</span>
						{/if}
					{:else if dmHandle}
						<span class="meta-dot" aria-hidden="true">&middot;</span>
						<span class="meta-detail">{dmHandle}</span>
					{/if}
				</p>
			</div>
		</div>

		<div
			class="chat-header-actions"
			role="toolbar"
			aria-label="Conversation actions"
			use:useRovingMenu={{ role: 'toolbar', orientation: 'horizontal' }}
		>
			<button
				type="button"
				class="toolbar-btn"
				onclick={onOpenSearch}
				aria-label="Search messages"
				title={`Search messages (${formatShortcut('K')})`}
			>
				<Icon name="search" size={18} />
			</button>

			<button
				type="button"
				class="toolbar-btn"
				aria-pressed={showInspector}
				onclick={onToggleInspector}
				aria-label="Conversation details"
				title={`Conversation details (${formatShortcut('I')})`}
			>
				<Icon name="info" size={18} />
			</button>
		</div>
	</div>

	{#if outageBanner.visible}
		<div
			class="channel-outage-banner"
			role="status"
			aria-live="polite"
			data-testid="channel-auth-outage-banner"
		>
			<Icon name="alert-triangle" size={14} class="channel-outage-icon" />
			<div class="channel-outage-copy">
				<strong class="channel-outage-headline">{outageBanner.headline}</strong>
				<span class="channel-outage-detail">{outageBanner.detail}</span>
			</div>
		</div>
	{/if}
</header>

<style>
	.chat-header {
		min-block-size: var(--header-height);
		padding-inline: var(--space-4);
		padding-block: var(--space-2);
		display: flex;
		flex-direction: column;
		justify-content: center;
		gap: var(--space-2);
		border-block-end: 1px solid var(--border);
		background: var(--bg-sidebar);
		flex-shrink: 0;
		position: sticky;
		inset-block-start: 0;
		z-index: 5;
	}

	.chat-header-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		min-inline-size: 0;
		inline-size: 100%;
	}

	.channel-outage-banner {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-primary);
		font-size: var(--text-sm);
		line-height: 1.35;
	}

	.channel-outage-banner :global(.channel-outage-icon) {
		color: var(--danger-text);
		flex-shrink: 0;
		margin-block-start: 2px;
	}

	.channel-outage-copy {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-inline-size: 0;
	}

	.channel-outage-headline {
		font-weight: 600;
		color: var(--text-primary);
	}

	.channel-outage-detail {
		color: var(--text-secondary);
	}

	@supports (backdrop-filter: blur(1px)) {
		.chat-header {
			background: var(--glass-bg);
			backdrop-filter: var(--glass-filter);
			-webkit-backdrop-filter: var(--glass-filter);
		}
	}

	.chat-header-left {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-inline-size: 0;
		flex: 1;
	}

	.header-nav-btn,
	.toolbar-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2.125rem, var(--touch-min));
		min-block-size: max(2.125rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.header-nav-btn:hover,
	.toolbar-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.header-nav-btn:active,
	.toolbar-btn:active {
		background: var(--bg-active);
	}

	.toolbar-btn[aria-pressed='true'] {
		background: var(--bg-selected);
		color: var(--text-link);
	}

	.mobile-back-btn {
		display: none;
		min-inline-size: 44px;
		min-block-size: 44px;
		margin-inline-start: calc(var(--space-2) * -1);
		color: var(--text-link);
	}

	.desktop-expand-btn {
		display: inline-flex;
	}

	.chat-header-info {
		min-inline-size: 0;
		flex: 1;
		display: flex;
		flex-direction: column;
		gap: 1px;
	}

	.channel-header-badge {
		inline-size: 34px;
		block-size: 34px;
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		color: var(--text-link);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
	}

	.chat-title-row {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
	}

	.header-policy-pill {
		padding: 1px 7px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-secondary);
		font-size: 0.6875rem;
		font-weight: 600;
		flex-shrink: 0;
	}

	.header-verify-pill {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		padding: 1px 7px;
		border-radius: var(--radius-full);
		background: var(--badge-accent-bg);
		border: 1px solid var(--border);
		color: var(--text-link);
		font-size: 0.6875rem;
		font-weight: 600;
		flex-shrink: 0;
		cursor: pointer;
	}

	.header-verify-pill.is-warning {
		background: var(--danger-bg);
		border-color: var(--danger-text);
		color: var(--danger-text);
	}

	.chat-title {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.chat-meta {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		font-size: var(--text-sm);
		line-height: 1.38;
		color: var(--text-secondary);
		min-inline-size: 0;
	}

	.encryption-status {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		flex-shrink: 0;
		color: var(--text-secondary);
	}

	.encryption-status :global(.encryption-shield) {
		color: var(--shield);
	}

	.meta-dot {
		color: var(--text-muted);
		flex-shrink: 0;
	}

	.meta-detail {
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.meta-description {
		color: var(--text-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-inline-size: 0;
	}

	.chat-header-actions {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		flex-shrink: 0;
	}

	@media (max-width: 767px) {
		.chat-header {
			padding-inline: var(--space-3);
		}

		.chat-header-left {
			gap: var(--space-2);
		}

		.mobile-back-btn {
			display: inline-flex;
		}

		.desktop-expand-btn {
			display: none;
		}

		.meta-description,
		.meta-description-sep {
			display: none;
		}
	}
</style>
