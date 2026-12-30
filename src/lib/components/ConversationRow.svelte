<script module lang="ts">
	import type { Conversation } from '#lib/wasm.ts';

	export interface ConversationMenuRequest {
		conversation: Conversation;
		pinned: boolean;
		muted: boolean;
		triggerEl: HTMLElement | null;
		point?: { x: number; y: number };
	}
</script>

<script lang="ts">
	import type { ProfileView } from '#lib/wasm.ts';
	import { isSameAccountDid, stripDidFragment } from '#lib/did.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { extractProjectedMessageText } from '#lib/stores/conversations.ts';
	import { drafts } from '#lib/stores/drafts.ts';
	import { typingFor } from '#lib/stores/messages.ts';
	import { formatSidebarTime } from '#lib/utils/time.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';

	let {
		conversation,
		selected = false,
		pinned = false,
		muted = false,
		quarantined = false,
		menuOpen = false,
		otherProfile = null,
		displayName,
		onSelect,
		onOpenMenu
	}: {
		conversation: Conversation;
		selected?: boolean;
		pinned?: boolean;
		muted?: boolean;
		quarantined?: boolean;
		menuOpen?: boolean;
		otherProfile?: ProfileView | null;
		displayName: string;
		onSelect: (convoId: string) => void;
		onOpenMenu: (req: ConversationMenuRequest) => void;
	} = $props();

	let triggerEl: HTMLButtonElement | null = $state(null);

	const draftStore = $derived(drafts.draftFor(conversation.id));
	const typingStore = $derived(typingFor(conversation.id));

	const avatarSrc = $derived(
		conversation.isGroup
			? (conversation.avatarDataUrl ?? null)
			: (otherProfile?.avatar ?? conversation.avatarDataUrl ?? null)
	);
	const avatarId = $derived(
		conversation.isGroup ? conversation.id : stripDidFragment(otherProfile?.did) || conversation.id
	);

	const timeLabel = $derived(formatSidebarTime(conversation.lastMessageAt));
	const trimmedDraft = $derived($draftStore.trim());
	const messagePreview = $derived(extractProjectedMessageText(conversation.lastMessage ?? ''));
	const isTyping = $derived($typingStore.some((did) => !isSameAccountDid(did, $auth.user?.did)));
	const hasUnread = $derived(conversation.unreadCount > 0);

	function handleContextMenu(event: MouseEvent) {
		event.preventDefault();
		onOpenMenu({
			conversation,
			pinned,
			muted,
			triggerEl,
			point: { x: event.clientX, y: event.clientY }
		});
	}

	function handleMoreClick() {
		onOpenMenu({
			conversation,
			pinned,
			muted,
			triggerEl
		});
	}
</script>

<li
	class="convo-row"
	class:selected
	class:muted
	class:menu-open={menuOpen}
	oncontextmenu={handleContextMenu}
>
	<button
		type="button"
		class="convo-main-btn"
		aria-current={selected ? 'true' : undefined}
		onclick={() => onSelect(conversation.id)}
	>
		<Avatar
			src={avatarSrc}
			name={displayName}
			id={avatarId}
			size={40}
			shape={conversation.isGroup ? 'squircle' : 'circle'}
		/>
		<span class="convo-body">
			<span class="convo-top-row">
				<span class="convo-name-group">
					<span class="convo-name" class:unread-name={hasUnread}>{displayName}</span>
					{#if quarantined}
						<span class="status-icon status-icon--warning" title="Conversation paused">
							<Icon name="alert-triangle" size={13} label="Conversation paused" />
						</span>
					{/if}
					{#if pinned}
						<span class="status-icon" title="Pinned">
							<Icon name="pin" size={13} label="Pinned" />
						</span>
					{/if}
					{#if muted}
						<span class="status-icon" title="Muted">
							<Icon name="bell-off" size={13} label="Muted" />
						</span>
					{/if}
				</span>
				{#if timeLabel}
					<time class="convo-time tabular-nums" datetime={conversation.lastMessageAt}>
						{timeLabel}
					</time>
				{/if}
			</span>

			<span class="convo-bottom-row">
				{#if isTyping}
					<span class="convo-preview preview-typing">Typing...</span>
				{:else if trimmedDraft}
					<span class="convo-preview">
						<span class="preview-draft-prefix">Draft:</span>
						{trimmedDraft}
					</span>
				{:else if messagePreview}
					<span class="convo-preview" class:unread-preview={hasUnread}>{messagePreview}</span>
				{:else}
					<span class="convo-preview preview-empty">No messages yet</span>
				{/if}

				{#if hasUnread}
					<span class="unread-badge tabular-nums" class:unread-badge--muted={muted}>
						<span aria-hidden="true">
							{conversation.unreadCount > 99 ? '99+' : conversation.unreadCount}
						</span>
						<span class="visually-hidden"> {conversation.unreadCount} unread</span>
					</span>
				{/if}
			</span>
		</span>
	</button>

	<button
		bind:this={triggerEl}
		type="button"
		class="convo-more-btn"
		aria-haspopup="menu"
		aria-expanded={menuOpen ? 'true' : 'false'}
		aria-label={`More actions for ${displayName}`}
		title="Conversation actions"
		onclick={handleMoreClick}
	>
		<Icon name="more-horizontal" size={16} />
	</button>
</li>

<style>
	.convo-row {
		position: relative;
		display: flex;
		align-items: center;
		gap: 2px;
		border: 1px solid transparent;
		border-inline-start-width: 3px;
		border-radius: var(--radius-md);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.convo-row:hover {
		background: var(--bg-hover);
	}

	.convo-row.selected {
		background: var(--bg-selected);
		border-color: var(--border-selected);
		border-inline-start: 3px solid var(--border-selected);
	}

	.convo-main-btn {
		flex: 1;
		min-inline-size: 0;
		display: flex;
		align-items: center;
		gap: 0.625rem;
		padding-block: var(--density-row-py);
		padding-inline: 0.625rem 2px;
		border-radius: var(--radius-md);
		text-align: start;
	}

	.convo-body {
		flex: 1;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.convo-top-row {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 8px;
	}

	.convo-name-group {
		display: flex;
		align-items: center;
		gap: 4px;
		min-inline-size: 0;
		flex: 1;
	}

	.convo-name {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.3;
	}

	.convo-name.unread-name {
		font-weight: 700;
	}

	.status-icon {
		display: inline-flex;
		align-items: center;
		color: var(--text-muted);
		flex-shrink: 0;
	}

	.status-icon--warning {
		color: var(--warning-text);
	}

	.convo-time {
		font-size: var(--text-xs);
		color: var(--text-muted);
		flex-shrink: 0;
		line-height: 1.3;
	}

	.convo-row.selected .convo-name {
		color: var(--text-on-selected);
	}

	.convo-row.selected .convo-time {
		color: var(--text-on-selected-muted);
	}

	.convo-row.selected .status-icon {
		color: var(--text-on-selected-muted);
	}

	.convo-bottom-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		min-inline-size: 0;
	}

	.convo-preview {
		flex: 1;
		min-inline-size: 0;
		font-size: var(--text-sm);
		color: var(--text-secondary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		line-height: 1.35;
	}

	.convo-preview.unread-preview {
		color: var(--text-primary);
		font-weight: 500;
	}

	.convo-preview.preview-typing {
		color: var(--text-link);
		font-weight: 500;
	}

	.preview-draft-prefix {
		color: var(--text-link);
		font-weight: 600;
		margin-inline-end: 4px;
	}

	.convo-preview.preview-empty {
		color: var(--text-muted);
	}

	.convo-row.selected .convo-preview,
	.convo-row.selected .convo-preview.preview-empty {
		color: var(--text-on-selected-muted);
	}

	.convo-row.selected .convo-preview.unread-preview {
		color: var(--text-on-selected);
	}

	.convo-row.selected .convo-preview.preview-typing,
	.convo-row.selected .preview-draft-prefix {
		color: var(--text-link-on-selected);
	}

	@media (forced-colors: active) {
		.convo-row.selected {
			background: Highlight;
			border-color: Highlight;
			forced-color-adjust: none;
		}

		.convo-row.selected,
		.convo-row.selected * {
			color: HighlightText;
		}
	}

	.unread-badge {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: 1.25rem;
		min-block-size: 1.25rem;
		padding-inline: 0.375rem;
		border-radius: var(--radius-full);
		background: var(--accent-fill);
		color: var(--text-on-accent);
		font-size: var(--text-xs);
		font-weight: 700;
		line-height: 1;
		flex-shrink: 0;
	}

	.unread-badge--muted {
		background: var(--bg-surface);
		color: var(--text-secondary);
		border: 1px solid var(--border-strong);
	}

	.convo-more-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(1.75rem, var(--touch-min));
		min-block-size: max(1.75rem, var(--touch-min));
		margin-inline-end: 4px;
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		opacity: 0.78;
		flex-shrink: 0;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.convo-row:hover .convo-more-btn,
	.convo-row:focus-within .convo-more-btn,
	.convo-row.menu-open .convo-more-btn {
		opacity: 1;
	}

	.convo-more-btn:hover {
		background: var(--bg-active);
		color: var(--text-primary);
	}
</style>
