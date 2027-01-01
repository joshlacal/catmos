<script lang="ts">
	/**
	 * `+` Workspace Modal (`Spec §4.2`, `§9.4`):
	 * 1. Create Workspace (`groups.catbird.blue` w/ automatic Option 5A admission JWT or BYO host)
	 * 2. Enable Channels on Your Groups (joined external Tidder/ATProtoDrive/BYO groups without
	 *    `blue.catbird.chat.workspace`: 1-tap Enable for admins, ask-admin notice for members)
	 * 3. Join Workspace (handle, DID, or invite link; resolves `#atproto_pds` dynamically)
	 */
	import { get } from 'svelte/store';
	import { workspaces } from '#lib/stores/workspaces.ts';
	import type { WorkspaceModalTab } from '#lib/stores/ui.ts';
	import {
		DEFAULT_GROUP_HOST_ORIGIN,
		hostBadgeLabel,
		normalizeHandleForHost,
		type ChannelHistoryPolicy,
		type JoinedGroupWithoutChannels,
		type WorkspaceJoinPolicy
	} from '#lib/workspaces.ts';
	import { describeChatError } from '#lib/chat-errors.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import {
		closeWithReset,
		useDialogLightDismiss,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import Icon from './Icon.svelte';

	let {
		open = false,
		initialTab = 'create',
		onClose
	}: {
		open: boolean;
		initialTab?: WorkspaceModalTab;
		onClose: () => void;
	} = $props();

	let dialogEl = $state<HTMLDialogElement | null>(null);
	let activeTab = $state<WorkspaceModalTab>('create');

	// Tab 1: Create Workspace
	let hostMode = $state<'catbird' | 'byo'>('catbird');
	let byoHostOrigin = $state('');
	let byoAdmissionToken = $state('');
	let displayName = $state('');
	let handleOrSlug = $state('');
	let description = $state('');
	let joinPolicy = $state<WorkspaceJoinPolicy>('open');
	let defaultHistory = $state<ChannelHistoryPolicy>('shared');
	let creating = $state(false);
	let createError = $state<string | null>(null);

	// Tab 2: Enable Channels on Your Groups
	let enablingGroupDid = $state<string | null>(null);
	let enableError = $state<string | null>(null);

	// Tab 3: Join Workspace
	let joinIdentifier = $state('');
	let joinCustomHost = $state('');
	let joining = $state(false);
	let joinError = $state<string | null>(null);

	const effectiveHostOrigin = $derived(
		hostMode === 'catbird'
			? DEFAULT_GROUP_HOST_ORIGIN
			: byoHostOrigin.trim() || 'https://groups.example.org'
	);
	const handlePreview = $derived(normalizeHandleForHost(handleOrSlug, effectiveHostOrigin));

	$effect(() => {
		const dialog = dialogEl;
		if (!dialog) return;
		if (open) {
			if (!dialog.open) {
				activeTab = initialTab;
				createError = null;
				enableError = null;
				joinError = null;
				dialog.showModal();
				const wsState = get(workspaces);
				if (
					initialTab === 'enable' &&
					!wsState.loading &&
					wsState.groupsWithoutChannels.length === 0
				) {
					void workspaces.optInAndDiscover().catch(() => {});
				}
			}
		} else if (dialog.open) {
			closeWithReset(dialog);
		}
	});

	function handleDialogClose() {
		if (dialogEl) dialogEl.returnValue = '';
		if (open) onClose();
	}

	function switchTab(tab: WorkspaceModalTab) {
		activeTab = tab;
		if (
			tab === 'enable' &&
			$workspaces.groupsWithoutChannels.length === 0 &&
			!$workspaces.loading
		) {
			void workspaces.optInAndDiscover().catch(() => {});
		}
	}

	async function handleCreateSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (creating) return;
		creating = true;
		createError = null;
		try {
			const created = await workspaces.createWorkspace({
				displayName,
				handleOrSlug,
				description,
				hostOrigin: hostMode === 'catbird' ? DEFAULT_GROUP_HOST_ORIGIN : byoHostOrigin.trim(),
				joinPolicy,
				defaultHistoryVisibility: defaultHistory,
				admissionToken: hostMode === 'byo' ? byoAdmissionToken.trim() || null : null
			});
			showToast({ message: `Created workspace ${created.displayName}`, tone: 'success' });
			displayName = '';
			handleOrSlug = '';
			description = '';
			closeWithReset(dialogEl, 'created');
		} catch (err) {
			createError = describeChatError(err, 'Could not create workspace.').message;
		} finally {
			creating = false;
		}
	}

	async function handleEnableGroup(group: JoinedGroupWithoutChannels) {
		if (enablingGroupDid) return;
		enablingGroupDid = group.groupDid;
		enableError = null;
		try {
			await workspaces.enableChannelsForGroup(group);
			showToast({ message: `Enabled channels for ${group.displayName}`, tone: 'success' });
			closeWithReset(dialogEl, 'enabled');
		} catch (err) {
			enableError = describeChatError(err, 'Could not enable channels on this group.').message;
		} finally {
			enablingGroupDid = null;
		}
	}

	async function handleJoinSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (joining) return;
		joining = true;
		joinError = null;
		try {
			const res = await workspaces.joinWorkspace({
				identifierOrInvite: joinIdentifier,
				customHostOrigin: joinCustomHost.trim() || undefined
			});
			joinIdentifier = '';
			joinCustomHost = '';
			if (res.kind === 'pending') {
				showToast({
					message: `Join request sent to @${res.handle}. Waiting for a workspace admin to approve.`,
					tone: 'info'
				});
				closeWithReset(dialogEl, 'pending');
			} else if (res.kind === 'withoutChannels') {
				showToast({
					message: `Joined ${res.group.displayName}. Channels are not enabled yet.`,
					tone: 'info'
				});
				activeTab = 'enable';
			} else {
				showToast({ message: 'Joined workspace', tone: 'success' });
				closeWithReset(dialogEl, 'joined');
			}
		} catch (err) {
			joinError = describeChatError(err, 'Could not join workspace.').message;
		} finally {
			joining = false;
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	class="catmos-dialog workspace-create-dialog"
	aria-labelledby="workspace-create-modal-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleDialogClose}
	data-testid="workspace-create-modal"
>
	<div class="modal-shell">
		<header class="modal-header">
			<div>
				<h1 id="workspace-create-modal-title" class="modal-title">Workspaces</h1>
				<p class="modal-subtitle">Encrypted multi-channel servers powered by Atmosphere Groups.</p>
			</div>
			<button
				type="button"
				class="close-btn"
				onclick={() => closeWithReset(dialogEl, 'cancel')}
				aria-label="Close workspace dialog"
			>
				<Icon name="x" size={18} />
			</button>
		</header>

		<div class="tab-bar" role="tablist" aria-label="Workspace actions">
			<button
				type="button"
				role="tab"
				id="ws-tab-create"
				aria-selected={activeTab === 'create'}
				aria-controls="ws-panel-create"
				class="tab-btn"
				class:is-active={activeTab === 'create'}
				data-testid="ws-modal-tab-create"
				onclick={() => switchTab('create')}
			>
				Create Workspace
			</button>
			<button
				type="button"
				role="tab"
				id="ws-tab-enable"
				aria-selected={activeTab === 'enable'}
				aria-controls="ws-panel-enable"
				class="tab-btn"
				class:is-active={activeTab === 'enable'}
				data-testid="ws-modal-tab-enable"
				onclick={() => switchTab('enable')}
			>
				Enable Channels
				{#if $workspaces.groupsWithoutChannels.length > 0}
					<span class="tab-count tabular-nums">{$workspaces.groupsWithoutChannels.length}</span>
				{/if}
			</button>
			<button
				type="button"
				role="tab"
				id="ws-tab-join"
				aria-selected={activeTab === 'join'}
				aria-controls="ws-panel-join"
				class="tab-btn"
				class:is-active={activeTab === 'join'}
				data-testid="ws-modal-tab-join"
				onclick={() => switchTab('join')}
			>
				Join Workspace
			</button>
		</div>

		{#if activeTab === 'create'}
			<div id="ws-panel-create" role="tabpanel" aria-labelledby="ws-tab-create">
				<form class="tab-panel" onsubmit={handleCreateSubmit}>
					<fieldset class="host-fieldset">
						<legend class="field-label">Group host</legend>
						<div class="host-toggle">
							<button
								type="button"
								class="host-choice"
								class:is-selected={hostMode === 'catbird'}
								onclick={() => (hostMode = 'catbird')}
								data-testid="ws-host-catbird"
							>
								<span class="host-choice-title">groups.catbird.blue</span>
								<span class="host-choice-sub">Automatic 1-tap provisioning</span>
							</button>
							<button
								type="button"
								class="host-choice"
								class:is-selected={hostMode === 'byo'}
								onclick={() => (hostMode = 'byo')}
								data-testid="ws-host-byo"
							>
								<span class="host-choice-title">Bring Your Own Host</span>
								<span class="host-choice-sub">Any group-host v0.16+ server</span>
							</button>
						</div>
					</fieldset>

					{#if hostMode === 'byo'}
						<div class="field-group">
							<label for="ws-byo-origin" class="field-label">Group host URL</label>
							<input
								id="ws-byo-origin"
								type="url"
								class="catmos-input"
								bind:value={byoHostOrigin}
								placeholder="https://groups.example.org"
								required
							/>
						</div>
						<div class="field-group">
							<label for="ws-byo-token" class="field-label">Admission token (optional)</label>
							<input
								id="ws-byo-token"
								type="text"
								class="catmos-input"
								bind:value={byoAdmissionToken}
								placeholder="Optional founder JWT if host requires invites"
							/>
						</div>
					{/if}

					<div class="field-group">
						<label for="ws-display-name" class="field-label">Workspace name</label>
						<input
							id="ws-display-name"
							type="text"
							class="catmos-input"
							bind:value={displayName}
							placeholder="Catbird Engineering"
							required
							use:useDialogSafeAutofocus
						/>
					</div>

					<div class="field-group">
						<label for="ws-handle" class="field-label">Workspace handle</label>
						<input
							id="ws-handle"
							type="text"
							class="catmos-input"
							bind:value={handleOrSlug}
							placeholder={hostMode === 'catbird' ? 'team' : 'team.groups.example.org'}
							required
						/>
						{#if handlePreview}
							<p class="field-hint">Will register as <code>@{handlePreview}</code></p>
						{/if}
					</div>

					<div class="field-group">
						<label for="ws-description" class="field-label">Description (optional)</label>
						<input
							id="ws-description"
							type="text"
							class="catmos-input"
							bind:value={description}
							placeholder="End-to-end encrypted team channels"
						/>
					</div>

					<div class="field-row">
						<div class="field-group">
							<label for="ws-join-policy" class="field-label">Join policy</label>
							<select id="ws-join-policy" class="catmos-input" bind:value={joinPolicy}>
								<option value="open">Open</option>
								<option value="approval">Approval required</option>
								<option value="invite">Invite only</option>
							</select>
						</div>
						<div class="field-group">
							<label for="ws-history-policy" class="field-label">Default channel history</label>
							<select id="ws-history-policy" class="catmos-input" bind:value={defaultHistory}>
								<option value="shared">Shared history</option>
								<option value="fromJoin">From join only</option>
							</select>
						</div>
					</div>

					{#if createError}
						<p class="modal-error" role="alert">{createError}</p>
					{/if}

					<div class="modal-actions">
						<button
							type="button"
							class="catmos-btn-secondary"
							onclick={() => closeWithReset(dialogEl, 'cancel')}
						>
							Cancel
						</button>
						<button
							type="submit"
							class="catmos-btn-primary"
							disabled={creating}
							data-testid="ws-create-submit-btn"
						>
							{creating ? 'Creating workspace…' : 'Create Workspace'}
						</button>
					</div>
				</form>
			</div>
		{:else if activeTab === 'enable'}
			<div id="ws-panel-enable" role="tabpanel" aria-labelledby="ws-tab-enable" class="tab-panel">
				<div class="enable-header">
					<p class="enable-intro">
						Atmosphere Groups you belong to on Tidder, ATProtoDrive, or self-hosted servers that do
						not have encrypted channels yet.
					</p>
					<button
						type="button"
						class="catmos-btn-secondary refresh-groups-btn"
						disabled={$workspaces.loading || $workspaces.refreshing}
						onclick={() => void workspaces.optInAndDiscover()}
					>
						<Icon name="refresh" size={14} />
						<span>{$workspaces.loading || $workspaces.refreshing ? 'Checking…' : 'Refresh'}</span>
					</button>
				</div>

				{#if enableError}
					<p class="modal-error" role="alert">{enableError}</p>
				{/if}

				{#if $workspaces.groupsWithoutChannels.length === 0}
					<div class="empty-groups">
						<Icon name="layers" size={22} />
						<p>
							{$workspaces.loading
								? 'Checking your Atmosphere Groups…'
								: 'No external Atmosphere Groups without channels were found.'}
						</p>
					</div>
				{:else}
					<ul class="external-groups-list" role="list" data-testid="external-groups-list">
						{#each $workspaces.groupsWithoutChannels as grp (grp.groupDid)}
							<li class="external-group-row" data-testid={`external-group-${grp.groupDid}`}>
								<div class="ext-group-info">
									<div class="ext-group-top">
										<span class="ext-group-name">{grp.displayName}</span>
										<span class="ext-host-pill">{hostBadgeLabel(grp.hostOrigin)}</span>
									</div>
									<p class="ext-group-meta">
										@{grp.handle.replace(/^@/, '')} &middot; {grp.memberCount}
										{grp.memberCount === 1 ? 'member' : 'members'}
									</p>
								</div>
								<div class="ext-group-action">
									{#if grp.viewerIsAdmin}
										<button
											type="button"
											class="catmos-btn-primary enable-btn"
											disabled={enablingGroupDid !== null}
											onclick={() => handleEnableGroup(grp)}
											data-testid={`enable-group-btn-${grp.groupDid}`}
										>
											{enablingGroupDid === grp.groupDid ? 'Enabling…' : 'Enable Channels'}
										</button>
									{:else}
										<span class="ask-admin-notice" data-testid={`ask-admin-${grp.groupDid}`}>
											Ask an admin to enable channels
										</span>
									{/if}
								</div>
							</li>
						{/each}
					</ul>
				{/if}
			</div>
		{:else}
			<div id="ws-panel-join" role="tabpanel" aria-labelledby="ws-tab-join">
				<form class="tab-panel" onsubmit={handleJoinSubmit}>
					<div class="field-group">
						<label for="ws-join-input" class="field-label">
							Workspace handle, DID, or invite link
						</label>
						<input
							id="ws-join-input"
							type="text"
							class="catmos-input"
							bind:value={joinIdentifier}
							placeholder="@team.groups.catbird.blue, did:plc:..., or https://catbird.blue/join#..."
							required
							use:useDialogSafeAutofocus
						/>
					</div>

					<div class="field-group">
						<label for="ws-join-host" class="field-label">Custom host URL (optional)</label>
						<input
							id="ws-join-host"
							type="url"
							class="catmos-input"
							bind:value={joinCustomHost}
							placeholder="Resolved automatically from DID document if left blank"
						/>
					</div>

					{#if joinError}
						<p class="modal-error" role="alert">{joinError}</p>
					{/if}

					<div class="modal-actions">
						<button
							type="button"
							class="catmos-btn-secondary"
							onclick={() => closeWithReset(dialogEl, 'cancel')}
						>
							Cancel
						</button>
						<button
							type="submit"
							class="catmos-btn-primary"
							disabled={joining}
							data-testid="ws-join-submit-btn"
						>
							{joining ? 'Joining…' : 'Join Workspace'}
						</button>
					</div>
				</form>
			</div>
		{/if}
	</div>
</dialog>

<style>
	.workspace-create-dialog {
		inline-size: min(35rem, calc(100vw - 2rem));
		max-block-size: min(44rem, calc(100dvh - 2rem));
	}

	.modal-shell {
		display: flex;
		flex-direction: column;
		padding: var(--space-5);
		gap: var(--space-4);
	}

	.modal-header {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-3);
	}

	.modal-title {
		font-size: var(--text-heading);
		font-weight: 650;
		color: var(--text-primary);
		margin: 0;
	}

	.modal-subtitle {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		margin: 4px 0 0;
	}

	.close-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 32px;
		block-size: 32px;
		border-radius: var(--radius-full);
		color: var(--text-secondary);
	}

	.close-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.tab-bar {
		display: flex;
		gap: var(--space-1);
		padding: 4px;
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.tab-btn {
		flex: 1;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 6px;
		padding: 8px var(--space-2);
		border-radius: var(--radius-sm);
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.tab-btn:hover {
		color: var(--text-primary);
	}

	.tab-btn.is-active {
		background: var(--bg-elevated);
		color: var(--text-primary);
		box-shadow: var(--shadow-sm);
	}

	.tab-count {
		padding: 1px 6px;
		border-radius: var(--radius-full);
		background: var(--badge-accent-bg);
		color: var(--text-link);
		font-size: 0.7rem;
		font-weight: 700;
	}

	.tab-panel {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.host-fieldset {
		border: none;
		padding: 0;
		margin: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.host-toggle {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: var(--space-2);
	}

	.host-choice {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 2px;
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		text-align: start;
		transition:
			border-color var(--dur-fast) var(--ease-out),
			background-color var(--dur-fast) var(--ease-out);
	}

	.host-choice.is-selected {
		border-color: var(--accent);
		background: var(--bg-selected);
	}

	.host-choice-title {
		font-size: var(--text-sm);
		font-weight: 650;
		color: var(--text-primary);
	}

	.host-choice-sub {
		font-size: var(--text-xs);
		color: var(--text-secondary);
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

	.field-hint {
		font-size: var(--text-xs);
		color: var(--text-muted);
		margin: 0;
	}

	.field-hint code {
		font-family: var(--font-mono);
		color: var(--text-secondary);
	}

	.enable-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
	}

	.enable-intro {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		line-height: 1.45;
		margin: 0;
	}

	.refresh-groups-btn {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		flex-shrink: 0;
	}

	.empty-groups {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		padding: var(--space-6);
		border-radius: var(--radius-md);
		border: 1px dashed var(--border-strong);
		color: var(--text-secondary);
		text-align: center;
		font-size: var(--text-sm);
	}

	.external-groups-list {
		list-style: none;
		padding: 0;
		margin: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		max-block-size: 18rem;
		overflow-y: auto;
	}

	.external-group-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.ext-group-info {
		min-inline-size: 0;
		flex: 1;
	}

	.ext-group-top {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		flex-wrap: wrap;
	}

	.ext-group-name {
		font-size: var(--text-sm);
		font-weight: 650;
		color: var(--text-primary);
	}

	.ext-host-pill {
		font-size: 0.6875rem;
		font-weight: 600;
		padding: 1px 6px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-secondary);
	}

	.ext-group-meta {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		margin: 2px 0 0;
	}

	.ext-group-action {
		flex-shrink: 0;
	}

	.ask-admin-notice {
		display: inline-block;
		font-size: var(--text-xs);
		color: var(--text-muted);
		font-style: italic;
		max-inline-size: 11rem;
		text-align: end;
	}

	.modal-error {
		font-size: var(--text-sm);
		color: var(--danger-text);
		background: var(--danger-bg);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-sm);
		margin: 0;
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

	.modal-actions {
		display: flex;
		justify-content: flex-end;
		gap: var(--space-2);
		margin-block-start: var(--space-1);
	}
</style>
