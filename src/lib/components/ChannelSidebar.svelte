<script lang="ts">
	/**
	 * Column 2 Category & `#channel` Sidebar (`Spec §4.1`, `§9.4`).
	 *
	 * Preserves `<aside id="sidebar" tabindex="-1">` so skip-link mobile fallback works identically
	 * in both DMs mode (`Sidebar.svelte`) and Workspace mode (`ChannelSidebar.svelte`).
	 */
	import { auth } from '#lib/stores/auth.ts';
	import { conversations, selectedConversationId } from '#lib/stores/conversations.ts';
	import { preferences } from '#lib/stores/preferences.ts';
	import type { SettingsTab } from '#lib/stores/ui.ts';
	import { workspaces } from '#lib/stores/workspaces.ts';
	import {
		DEFAULT_CHANNEL_ROLLING_DAYS,
		clampChannelRollingDays,
		defaultChannelNotificationMode,
		groupChannelsByCategory,
		hostBadgeLabel,
		isByoHost,
		isChannelAnnouncement,
		isChannelRoleGated,
		normalizeWorkspaceBindingStatus,
		type ChannelHistoryVisibilityMode,
		type ChannelPostPolicy,
		type ChannelRecordDto,
		type WorkspaceSummary
	} from '#lib/workspaces.ts';
	import { describeChatError } from '#lib/chat-errors.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import {
		closeWithReset,
		useDialogLightDismiss,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import { formatShortcut } from '#lib/utils/shortcuts.ts';
	import Icon from './Icon.svelte';

	let {
		workspace,
		onSelectChannel,
		onOpenWorkspaceModal,
		onOpenSettings,
		onToggleCollapse,
		onRequestSignOut
	}: {
		workspace: WorkspaceSummary | null;
		onSelectChannel: (groupDid: string, channel: ChannelRecordDto) => void;
		onOpenWorkspaceModal: (tab?: 'create' | 'enable' | 'join') => void;
		onOpenSettings: (tab?: SettingsTab) => void;
		onToggleCollapse: () => void;
		onRequestSignOut: () => void;
	} = $props();

	let createChannelDialog = $state<HTMLDialogElement | null>(null);
	let createCategoryDialog = $state<HTMLDialogElement | null>(null);

	let newChannelName = $state('');
	let newChannelTopic = $state('');
	let newChannelCategoryRkey = $state<string>('');
	let newChannelPostPolicy = $state<ChannelPostPolicy>('allMembers');
	let newChannelHistoryMode = $state<ChannelHistoryVisibilityMode>('shared');
	let newChannelRollingDays = $state<number>(DEFAULT_CHANNEL_ROLLING_DAYS);
	let newChannelUnlisted = $state(false);
	let newChannelAllowedRoles = $state('moderator');
	let creatingChannel = $state(false);
	let createChannelError = $state<string | null>(null);

	let newCategoryName = $state('');
	let creatingCategory = $state(false);
	let createCategoryError = $state<string | null>(null);

	let enablingActiveGroup = $state(false);
	let enableActiveGroupError = $state<string | null>(null);

	const mutedSet = $derived(new Set($preferences.mutedIds));
	const conversationsById = $derived(new Map($conversations.items.map((c) => [c.id, c])));
	const joiningSet = $derived(new Set($workspaces.joiningChannelConvoIds));

	const collapsedSet = $derived(
		workspace
			? new Set($workspaces.collapsedCategoriesByGroup[workspace.groupDid] ?? [])
			: new Set<string>()
	);

	const sections = $derived(workspace ? groupChannelsByCategory(workspace) : []);
	const isAdmin = $derived(workspace?.viewerMlsRole === 'admin');
	const isAdminOrMod = $derived(
		workspace?.viewerMlsRole === 'admin' || workspace?.viewerMlsRole === 'moderator'
	);
	const hostStatus = $derived(
		workspace
			? ($workspaces.hostStatusByGroup[workspace.groupDid] ?? { status: 'ok' })
			: { status: 'ok' }
	);

	const matchingPendingGroup = $derived.by(() => {
		const gs = $workspaces.activeGroupSession;
		if (workspace || !gs) return null;
		return $workspaces.groupsWithoutChannels.find((g) => g.groupDid === gs.groupDid) ?? null;
	});

	function openCreateChannel(defaultCategoryRkey?: string) {
		if (!workspace) return;
		newChannelName = '';
		newChannelTopic = '';
		newChannelCategoryRkey = defaultCategoryRkey ?? workspace.categories[0]?.rkey ?? '';
		newChannelPostPolicy = 'allMembers';
		newChannelHistoryMode = 'shared';
		newChannelRollingDays = DEFAULT_CHANNEL_ROLLING_DAYS;
		newChannelUnlisted = false;
		newChannelAllowedRoles = 'moderator';
		createChannelError = null;
		createChannelDialog?.showModal();
	}

	function openCreateCategory() {
		if (!workspace) return;
		newCategoryName = '';
		createCategoryError = null;
		createCategoryDialog?.showModal();
	}

	async function handleCreateChannelSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (!workspace || creatingChannel) return;
		creatingChannel = true;
		createChannelError = null;
		try {
			const roles = newChannelUnlisted
				? newChannelAllowedRoles
						.split(',')
						.map((r) => r.trim())
						.filter(Boolean)
				: [];
			await workspaces.createChannel({
				groupDid: workspace.groupDid,
				name: newChannelName,
				topic: newChannelTopic,
				categoryRkey: newChannelCategoryRkey || null,
				postPolicy: newChannelPostPolicy,
				historyPolicy: newChannelHistoryMode === 'fromJoin' ? 'fromJoin' : 'shared',
				historyVisibilityMode: newChannelHistoryMode,
				rollingDays:
					newChannelHistoryMode === 'rollingDays'
						? clampChannelRollingDays(newChannelRollingDays)
						: null,
				unlisted: newChannelUnlisted,
				allowedRoles: roles
			});
			closeWithReset(createChannelDialog, 'created');
			showToast({
				message: `Created #${newChannelName.trim().replace(/^#+/, '')}`,
				tone: 'success'
			});
		} catch (err) {
			createChannelError = describeChatError(err, 'Could not create channel.').message;
		} finally {
			creatingChannel = false;
		}
	}

	async function handleCreateCategorySubmit(event: SubmitEvent) {
		event.preventDefault();
		if (!workspace || creatingCategory) return;
		creatingCategory = true;
		createCategoryError = null;
		try {
			await workspaces.createCategory(workspace.groupDid, newCategoryName);
			closeWithReset(createCategoryDialog, 'created');
			showToast({ message: `Created category "${newCategoryName.trim()}"`, tone: 'success' });
		} catch (err) {
			createCategoryError = describeChatError(err, 'Could not create category.').message;
		} finally {
			creatingCategory = false;
		}
	}

	async function handleCopyWorkspaceHandle() {
		if (!workspace) return;
		const text = `@${workspace.handle.replace(/^@/, '')}`;
		try {
			await navigator.clipboard.writeText(text);
			showToast({ message: `Copied ${text} to clipboard`, tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy workspace handle.', tone: 'error' });
		}
	}

	async function handleEnableActiveGroup() {
		if (!matchingPendingGroup || enablingActiveGroup) return;
		enablingActiveGroup = true;
		enableActiveGroupError = null;
		try {
			await workspaces.enableChannelsForGroup(matchingPendingGroup);
			showToast({
				message: `Enabled channels for ${matchingPendingGroup.displayName}`,
				tone: 'success'
			});
		} catch (err) {
			enableActiveGroupError = describeChatError(err, 'Could not enable channels.').message;
		} finally {
			enablingActiveGroup = false;
		}
	}

	function channelPrefixIcon(ch: ChannelRecordDto): 'lock' | 'megaphone' | 'hash' {
		if (isChannelRoleGated(ch)) return 'lock';
		if (isChannelAnnouncement(ch)) return 'megaphone';
		return 'hash';
	}
</script>

<aside
	id="sidebar"
	tabindex="-1"
	class="channel-sidebar"
	aria-label={workspace ? `${workspace.displayName} channels` : 'Workspace channels'}
	data-testid="channel-sidebar"
>
	{#if workspace}
		<header class="ws-header">
			<div class="ws-header-top">
				<div class="ws-title-row">
					<h1 class="ws-title">{workspace.displayName}</h1>
					{#if isByoHost(workspace.hostOrigin)}
						<span
							class="byo-badge"
							title={`Hosted on ${hostBadgeLabel(workspace.hostOrigin)}`}
							data-testid="ws-byo-badge"
						>
							<Icon name="globe" size={11} />
							<span>BYO</span>
						</span>
					{/if}
				</div>

				<div class="ws-header-actions">
					{#if isAdmin}
						<button
							type="button"
							class="ws-icon-btn"
							onclick={() => openCreateChannel()}
							aria-label="Create channel"
							title="Create channel"
							data-testid="ws-create-channel-btn"
						>
							<Icon name="plus" size={16} />
						</button>
						<button
							type="button"
							class="ws-icon-btn"
							onclick={openCreateCategory}
							aria-label="Create category"
							title="Create category"
							data-testid="ws-create-category-btn"
						>
							<Icon name="folder-plus" size={16} />
						</button>
					{/if}
					<button
						type="button"
						class="ws-icon-btn"
						onclick={handleCopyWorkspaceHandle}
						aria-label="Copy workspace handle"
						title="Copy workspace handle to invite"
					>
						<Icon name="share" size={15} />
					</button>
					<button
						type="button"
						class="ws-icon-btn"
						onclick={() => onOpenWorkspaceModal('enable')}
						aria-label="Workspace directory and settings"
						title="Manage workspaces"
					>
						<Icon name="settings" size={15} />
					</button>
					<button
						type="button"
						class="ws-icon-btn"
						onclick={onToggleCollapse}
						aria-label="Hide sidebar"
						title={`Hide sidebar (${formatShortcut('B')})`}
					>
						<Icon name="sidebar" size={15} />
					</button>
				</div>
			</div>

			<p class="ws-subtitle">
				<span class="ws-handle">@{workspace.handle.replace(/^@/, '')}</span>
				<span aria-hidden="true">&middot;</span>
				<span class="ws-member-count tabular-nums">
					{workspace.memberCount}
					{workspace.memberCount === 1 ? 'member' : 'members'}
				</span>
			</p>
		</header>

		{#if hostStatus.status === 'unreachable'}
			<div class="ws-host-pill" role="status" data-testid="ws-sidebar-host-unreachable">
				<Icon name="wifi-off" size={13} />
				<span>Host unreachable · encrypted chat active</span>
				<button
					type="button"
					class="ws-host-retry"
					onclick={() => void workspaces.refresh({ force: true })}
				>
					Retry
				</button>
			</div>
		{/if}

		<div
			class="ws-tree-scroll"
			role="tree"
			aria-label={`${workspace.displayName} channel categories`}
		>
			{#each sections as section (section.category?.rkey ?? '__uncategorized__')}
				{@const catRkey = section.category?.rkey ?? null}
				{@const isCollapsed = catRkey ? collapsedSet.has(catRkey) : false}
				<section
					class="cat-section"
					role="treeitem"
					aria-expanded={catRkey ? !isCollapsed : true}
					aria-selected="false"
				>
					<div class="cat-header-row">
						{#if section.category}
							<button
								type="button"
								class="cat-toggle"
								aria-expanded={!isCollapsed}
								onclick={() =>
									workspaces.toggleCategory(workspace.groupDid, section.category!.rkey)}
								data-testid={`cat-toggle-${section.category.rkey}`}
							>
								<Icon name={isCollapsed ? 'chevron-right' : 'chevron-down'} size={13} />
								<span class="cat-name">{section.category.name}</span>
							</button>
						{:else}
							<span class="cat-label-static">Channels</span>
						{/if}

						{#if isAdmin}
							<button
								type="button"
								class="cat-add-btn"
								aria-label={section.category
									? `Create channel in ${section.category.name}`
									: 'Create channel'}
								title="Create channel"
								onclick={() => openCreateChannel(section.category?.rkey)}
							>
								<Icon name="plus" size={13} />
							</button>
						{/if}
					</div>

					{#if !isCollapsed}
						<ul class="channel-list" role="group">
							{#each section.channels as ch (ch.conversationId)}
								{@const isSelected = $selectedConversationId === ch.conversationId}
								{@const convo = conversationsById.get(ch.conversationId)}
								{@const unreadCount = convo?.unreadCount ?? 0}
								{@const mentionCount = convo?.mentionCount ?? 0}
								{@const notifMode =
									$workspaces.notificationModeByConvo[ch.conversationId] ??
									defaultChannelNotificationMode(workspace.memberCount)}
								{@const isMuted = mutedSet.has(ch.conversationId) || notifMode === 'muted'}
								{@const isMentionsOnly = !isMuted && notifMode === 'mentions'}
								{@const isJoining = joiningSet.has(ch.conversationId)}
								{@const binding =
									$workspaces.channelBindingStatusByConvo[ch.conversationId] ??
									normalizeWorkspaceBindingStatus(ch.bindingStatus)}
								{@const prefix = channelPrefixIcon(ch)}
								<li role="treeitem" aria-selected={isSelected}>
									<button
										type="button"
										class="channel-row"
										class:is-selected={isSelected}
										class:is-unread={!isSelected && !isMuted && unreadCount > 0}
										class:is-muted={isMuted}
										class:is-archived={ch.archived}
										disabled={isJoining}
										aria-current={isSelected ? 'page' : undefined}
										data-testid={`channel-row-${ch.name}`}
										onclick={() => onSelectChannel(workspace.groupDid, ch)}
									>
										<span class="channel-prefix" aria-hidden="true">
											<Icon name={prefix} size={15} />
										</span>
										<span class="channel-name">{ch.name}</span>
										<span class="channel-badges">
											{#if binding.kind === 'unverified'}
												<span
													class="ch-warn-icon"
													title="Unverified workspace binding"
													aria-label="Unverified workspace binding"
												>
													<Icon name="shield-alert" size={13} />
												</span>
											{/if}
											{#if ch.archived}
												<span class="ch-archived-pill" title="Archived channel">
													<Icon name="archive" size={12} />
												</span>
											{/if}
											{#if isMuted}
												<span class="ch-muted-icon" title="Muted">
													<Icon name="bell-off" size={12} />
												</span>
											{:else if isMentionsOnly}
												<span
													class="ch-mentions-pill"
													title="Mentions only"
													aria-label="Mentions only"
													data-testid={`ch-mentions-only-${ch.name}`}
												>
													@
												</span>
											{/if}
											{#if mentionCount > 0}
												<span class="ch-mention-badge tabular-nums">
													{mentionCount > 99 ? '99+' : mentionCount}
												</span>
											{:else if !isSelected && !isMuted && unreadCount > 0}
												<span class="ch-unread-dot" aria-hidden="true"></span>
											{/if}
										</span>
									</button>
								</li>
							{/each}

							{#if section.channels.length === 0}
								<li class="channel-empty-note">No channels yet</li>
							{/if}
						</ul>
					{/if}
				</section>
			{/each}
		</div>
	{:else if $workspaces.activeGroupSession}
		<header class="ws-header">
			<div class="ws-header-main">
				<h1 class="ws-title">
					{$workspaces.activeGroupSession.groupDisplayName ??
						`@${$workspaces.activeGroupSession.groupHandle.replace(/^@/, '')}`}
				</h1>
				<p class="ws-subtitle">
					Acting via @{(
						$workspaces.activeGroupSession.memberHandle ?? $workspaces.activeGroupSession.memberDid
					).replace(/^@/, '')}
				</p>
			</div>
			<button
				type="button"
				class="ws-icon-btn"
				onclick={onToggleCollapse}
				aria-label="Hide sidebar"
			>
				<Icon name="sidebar" size={15} />
			</button>
		</header>

		<div class="ws-setup-card" data-testid="active-group-enable-card">
			<div class="ws-setup-icon" aria-hidden="true">
				<Icon name="layers" size={20} />
			</div>
			<h2 class="ws-setup-title">Channels aren't enabled yet</h2>
			{#if matchingPendingGroup?.viewerIsAdmin}
				<p class="ws-setup-copy">
					Initialize encrypted MLS channels for this Atmosphere Group. Your personal account handles
					all encryption keys.
				</p>
				{#if enableActiveGroupError}
					<p class="ws-setup-error" role="alert">{enableActiveGroupError}</p>
				{/if}
				<button
					type="button"
					class="catmos-btn-primary ws-setup-btn"
					disabled={enablingActiveGroup || !$workspaces.activeGroupSession.memberAuthenticated}
					onclick={handleEnableActiveGroup}
				>
					{enablingActiveGroup ? 'Enabling channels…' : 'Enable Channels'}
				</button>
			{:else}
				<p class="ws-setup-copy">
					Ask an admin of this Atmosphere Group to enable encrypted channels.
				</p>
			{/if}
		</div>
	{:else}
		<div class="ws-setup-card">
			<p class="ws-setup-copy">Select a workspace or create one to start using channels.</p>
			<button
				type="button"
				class="catmos-btn-primary ws-setup-btn"
				onclick={() => onOpenWorkspaceModal('create')}
			>
				Create or Join Workspace
			</button>
		</div>
	{/if}

	<footer class="ws-footer">
		<div class="ws-footer-user">
			{#if $workspaces.activeGroupSession}
				<span class="ws-footer-identity">
					Acting as @{$workspaces.activeGroupSession.groupHandle.replace(/^@/, '')} via @{(
						$workspaces.activeGroupSession.memberHandle ?? $workspaces.activeGroupSession.memberDid
					).replace(/^@/, '')}
				</span>
			{:else if $auth.user}
				<span class="ws-footer-identity">
					@{$auth.user.handle.replace(/^@/, '')}
				</span>
			{/if}
			{#if workspace && isAdminOrMod}
				<span class="ws-role-chip">{workspace.viewerMlsRole}</span>
			{/if}
		</div>
		<div class="ws-footer-actions">
			<button
				type="button"
				class="ws-icon-btn"
				onclick={() => onOpenSettings('appearance')}
				aria-label="Settings"
				title={`Settings (${formatShortcut(',')})`}
			>
				<Icon name="settings" size={16} />
			</button>
			<button
				type="button"
				class="ws-icon-btn"
				onclick={onRequestSignOut}
				aria-label="Sign out"
				title="Sign out"
			>
				<Icon name="log-out" size={16} />
			</button>
		</div>
	</footer>
</aside>

<dialog
	bind:this={createChannelDialog}
	class="catmos-dialog ws-sub-dialog"
	aria-labelledby="ws-create-channel-title"
	closedby="any"
	use:useDialogLightDismiss
>
	<form class="dialog-inner" onsubmit={handleCreateChannelSubmit}>
		<h1 id="ws-create-channel-title" class="dialog-title">Create channel</h1>
		<div class="field-group">
			<label for="ws-ch-name" class="field-label">Channel name</label>
			<input
				id="ws-ch-name"
				type="text"
				class="catmos-input"
				bind:value={newChannelName}
				placeholder="engineering"
				required
				use:useDialogSafeAutofocus
			/>
		</div>
		<div class="field-group">
			<label for="ws-ch-topic" class="field-label">Topic (optional)</label>
			<input
				id="ws-ch-topic"
				type="text"
				class="catmos-input"
				bind:value={newChannelTopic}
				placeholder="Architecture, PRs, and releases"
			/>
		</div>
		{#if workspace && workspace.categories.length > 0}
			<div class="field-group">
				<label for="ws-ch-category" class="field-label">Category</label>
				<select id="ws-ch-category" class="catmos-input" bind:value={newChannelCategoryRkey}>
					{#each workspace.categories as cat (cat.rkey)}
						<option value={cat.rkey}>{cat.name}</option>
					{/each}
					<option value="">Uncategorized</option>
				</select>
			</div>
		{/if}
		<div class="field-row">
			<div class="field-group">
				<label for="ws-ch-post-policy" class="field-label">Who can post</label>
				<select id="ws-ch-post-policy" class="catmos-input" bind:value={newChannelPostPolicy}>
					<option value="allMembers">All members</option>
					<option value="moderatorsAndAdmins">Moderators & admins</option>
					<option value="adminsOnly">Admins only</option>
				</select>
			</div>
			<div class="field-group">
				<label for="ws-ch-history" class="field-label">
					History for joiners (fixed once created)
				</label>
				<select
					id="ws-ch-history"
					class="catmos-input"
					bind:value={newChannelHistoryMode}
					data-testid="ws-ch-history-select"
				>
					<option value="shared">Shared history</option>
					<option value="rollingDays">Rolling window (days)</option>
					<option value="fromJoin">From join only</option>
				</select>
			</div>
		</div>
		{#if newChannelHistoryMode === 'rollingDays'}
			<div class="field-group">
				<label for="ws-ch-rolling-days" class="field-label">Rolling history window (days)</label>
				<input
					id="ws-ch-rolling-days"
					type="number"
					min="1"
					max="3650"
					step="1"
					class="catmos-input"
					bind:value={newChannelRollingDays}
					data-testid="ws-ch-rolling-days-input"
				/>
			</div>
		{/if}
		<label class="checkbox-row">
			<input type="checkbox" bind:checked={newChannelUnlisted} />
			<span>Private / role-gated channel Space (unlisted)</span>
		</label>
		{#if newChannelUnlisted}
			<div class="field-group">
				<label for="ws-ch-roles" class="field-label">Allowed roles (comma-separated)</label>
				<input
					id="ws-ch-roles"
					type="text"
					class="catmos-input"
					bind:value={newChannelAllowedRoles}
					placeholder="moderator, engineering"
				/>
			</div>
		{/if}
		{#if createChannelError}
			<p class="ws-setup-error" role="alert">{createChannelError}</p>
		{/if}
		<div class="dialog-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				onclick={() => closeWithReset(createChannelDialog, 'cancel')}
			>
				Cancel
			</button>
			<button type="submit" class="catmos-btn-primary" disabled={creatingChannel}>
				{creatingChannel ? 'Creating…' : 'Create channel'}
			</button>
		</div>
	</form>
</dialog>

<dialog
	bind:this={createCategoryDialog}
	class="catmos-dialog ws-sub-dialog"
	aria-labelledby="ws-create-category-title"
	closedby="any"
	use:useDialogLightDismiss
>
	<form class="dialog-inner" onsubmit={handleCreateCategorySubmit}>
		<h1 id="ws-create-category-title" class="dialog-title">Create category</h1>
		<div class="field-group">
			<label for="ws-cat-name" class="field-label">Category name</label>
			<input
				id="ws-cat-name"
				type="text"
				class="catmos-input"
				bind:value={newCategoryName}
				placeholder="Engineering"
				required
				use:useDialogSafeAutofocus
			/>
		</div>
		{#if createCategoryError}
			<p class="ws-setup-error" role="alert">{createCategoryError}</p>
		{/if}
		<div class="dialog-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				onclick={() => closeWithReset(createCategoryDialog, 'cancel')}
			>
				Cancel
			</button>
			<button type="submit" class="catmos-btn-primary" disabled={creatingCategory}>
				{creatingCategory ? 'Creating…' : 'Create category'}
			</button>
		</div>
	</form>
</dialog>

<style>
	.channel-sidebar {
		display: flex;
		flex-direction: column;
		inline-size: 100%;
		block-size: 100%;
		background: var(--bg-sidebar);
		border-inline-end: 1px solid var(--border);
		min-inline-size: 0;
		overflow: hidden;
	}

	.ws-header {
		display: flex;
		flex-direction: column;
		justify-content: center;
		gap: 2px;
		min-block-size: var(--header-height);
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-block-end: 1px solid var(--border);
		flex-shrink: 0;
	}

	.ws-header-top {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		min-inline-size: 0;
	}

	.ws-title-row {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
		flex: 1;
	}

	.ws-title {
		font-size: var(--text-body);
		font-weight: 650;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		margin: 0;
	}

	.byo-badge {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		padding: 1px 6px;
		border-radius: var(--radius-full);
		background: var(--badge-accent-bg);
		color: var(--text-link);
		font-size: 0.6875rem;
		font-weight: 650;
		flex-shrink: 0;
	}

	.ws-subtitle {
		display: flex;
		align-items: center;
		gap: var(--space-1);
		font-size: var(--text-xs);
		color: var(--text-secondary);
		margin: 0;
		min-inline-size: 0;
	}

	.ws-handle {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-inline-size: 0;
	}

	.ws-member-count {
		white-space: nowrap;
		flex-shrink: 0;
	}

	.ws-header-actions {
		display: flex;
		align-items: center;
		gap: 1px;
		flex-shrink: 0;
	}

	.ws-icon-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 26px;
		block-size: 26px;
		border-radius: var(--radius-sm);
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.ws-icon-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.ws-icon-btn:focus-visible {
		outline: 2px solid var(--focus-ring);
		outline-offset: 1px;
	}

	.ws-host-pill {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		background: var(--warning-bg);
		border-block-end: 1px solid color-mix(in oklab, var(--warning-border) 45%, transparent);
		color: var(--warning-text);
		font-size: var(--text-xs);
		font-weight: 500;
	}

	.ws-host-retry {
		margin-inline-start: auto;
		font-size: var(--text-xs);
		font-weight: 650;
		color: var(--warning-text);
		text-decoration: underline;
	}

	.ws-tree-scroll {
		flex: 1;
		min-block-size: 0;
		overflow-y: auto;
		padding: var(--space-2) var(--space-2) var(--space-4);
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.cat-section {
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.cat-header-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding-inline: var(--space-1);
		min-block-size: 26px;
	}

	.cat-toggle {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 0.71875rem;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-muted);
		padding: 3px 4px;
		border-radius: var(--radius-xs);
		min-inline-size: 0;
	}

	.cat-toggle:hover {
		color: var(--text-primary);
	}

	.cat-label-static {
		font-size: 0.71875rem;
		font-weight: 700;
		letter-spacing: 0.04em;
		text-transform: uppercase;
		color: var(--text-muted);
		padding: 3px 4px;
	}

	.cat-name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.cat-add-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 22px;
		block-size: 22px;
		border-radius: var(--radius-xs);
		color: var(--text-muted);
	}

	.cat-add-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.channel-list {
		list-style: none;
		padding: 0;
		margin: 0;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.channel-row {
		inline-size: 100%;
		display: flex;
		align-items: center;
		gap: var(--space-2);
		padding: 7px var(--space-2);
		border-radius: var(--radius-sm);
		color: var(--text-secondary);
		font-size: var(--text-sm);
		font-weight: 500;
		text-align: start;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.channel-row:hover:not(:disabled) {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.channel-row.is-selected {
		background: var(--bg-selected);
		color: var(--text-primary);
		font-weight: 600;
	}

	.channel-row.is-unread {
		color: var(--text-primary);
		font-weight: 650;
	}

	.channel-row.is-muted {
		opacity: 0.62;
	}

	.channel-row.is-archived {
		opacity: 0.7;
		font-style: italic;
	}

	.channel-prefix {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		color: var(--text-muted);
		flex-shrink: 0;
	}

	.channel-row.is-selected .channel-prefix,
	.channel-row.is-unread .channel-prefix {
		color: var(--text-link);
	}

	.channel-name {
		flex: 1;
		min-inline-size: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.channel-badges {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		flex-shrink: 0;
	}

	.ch-warn-icon {
		color: var(--danger-text);
		display: inline-flex;
	}

	.ch-archived-pill,
	.ch-muted-icon {
		color: var(--text-muted);
		display: inline-flex;
	}

	.ch-mentions-pill {
		color: var(--text-muted);
		font-size: 0.6875rem;
		font-weight: 700;
		line-height: 1;
	}

	.ch-unread-dot {
		inline-size: 7px;
		block-size: 7px;
		border-radius: 50%;
		background: var(--accent);
	}

	.ch-mention-badge {
		min-inline-size: 18px;
		block-size: 18px;
		padding-inline: 5px;
		border-radius: var(--radius-full);
		background: var(--danger-fill);
		color: #ffffff;
		font-size: 0.6875rem;
		font-weight: 700;
		display: inline-flex;
		align-items: center;
		justify-content: center;
	}

	.channel-empty-note {
		font-size: var(--text-xs);
		color: var(--text-muted);
		padding: var(--space-1) var(--space-3);
	}

	.ws-setup-card {
		margin: var(--space-4) var(--space-3);
		padding: var(--space-4);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.ws-setup-icon {
		color: var(--accent);
	}

	.ws-setup-title {
		font-size: var(--text-body);
		font-weight: 650;
		color: var(--text-primary);
		margin: 0;
	}

	.ws-setup-copy {
		font-size: var(--text-sm);
		line-height: 1.45;
		color: var(--text-secondary);
		margin: 0;
	}

	.ws-setup-error {
		font-size: var(--text-xs);
		color: var(--danger-text);
		margin: 0;
	}

	.ws-setup-btn {
		margin-block-start: var(--space-2);
		inline-size: 100%;
	}

	.ws-footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		padding: var(--space-2) var(--space-3);
		border-block-start: 1px solid var(--border);
		background: var(--bg-sidebar);
		flex-shrink: 0;
	}

	.ws-footer-user {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-inline-size: 0;
		flex: 1;
	}

	.ws-footer-identity {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.ws-role-chip {
		padding: 1px 6px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-secondary);
		font-size: 0.6875rem;
		font-weight: 600;
		text-transform: capitalize;
		flex-shrink: 0;
	}

	.ws-footer-actions {
		display: flex;
		align-items: center;
		gap: 2px;
	}

	.ws-sub-dialog {
		inline-size: min(28rem, calc(100vw - 2rem));
	}

	.dialog-inner {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-5);
	}

	.dialog-title {
		font-size: var(--text-heading);
		font-weight: 650;
		color: var(--text-primary);
		margin: 0;
	}

	.field-group {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		flex: 1;
	}

	.field-row {
		display: flex;
		gap: var(--space-3);
	}

	.field-label {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
	}

	.catmos-input {
		inline-size: 100%;
		min-block-size: 38px;
		padding: 8px 12px;
		border-radius: var(--radius-md);
		border: 1px solid var(--border-input);
		background: var(--bg-input);
		color: var(--text-primary);
		font-size: var(--text-sm);
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out);
	}

	.catmos-input::placeholder {
		color: var(--text-muted);
	}

	.catmos-input:focus-visible {
		outline: 2px solid var(--focus-ring);
		outline-offset: 1px;
		border-color: var(--accent);
	}

	.checkbox-row {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-primary);
		cursor: pointer;
	}

	.dialog-actions {
		display: flex;
		justify-content: flex-end;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
	}
</style>
