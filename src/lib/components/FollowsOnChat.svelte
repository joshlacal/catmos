<script lang="ts">
	import { onMount } from 'svelte';
	import {
		loadFollowsOnChat,
		openInvite,
		type FollowProfile,
		type FollowsOnChatResult
	} from '#lib/graph.ts';
	import { stripDidFragment } from '#lib/did.ts';
	import Avatar from './Avatar.svelte';
	import Icon from './Icon.svelte';

	let {
		did,
		variant,
		onSelect,
		selectedDids = [],
		excludeDids = []
	}: {
		did: string;
		variant: 'onboarding' | 'picker';
		onSelect?: (profile: FollowProfile) => void;
		selectedDids?: string[];
		excludeDids?: string[];
	} = $props();

	const MAX_SHOWN_ONBOARDING = 12;

	let loading = $state(true);
	let loadError = $state('');
	let inviteError = $state('');
	let checked = $state(0);
	let onChat = $state<FollowProfile[]>([]);
	let result = $state<FollowsOnChatResult | null>(null);
	let runId = 0;

	const excludeSet = $derived(new Set(excludeDids.map((d) => stripDidFragment(d))));
	const visible = $derived(onChat.filter((p) => !excludeSet.has(stripDidFragment(p.did))));
	const shown = $derived(
		variant === 'onboarding' ? visible.slice(0, MAX_SHOWN_ONBOARDING) : visible
	);
	const extra = $derived(Math.max(0, visible.length - shown.length));
	const presenceMostlyUnknown = $derived(
		!!result && result.sampled > 0 && result.presenceUnknown * 2 >= result.sampled
	);

	async function load() {
		const run = ++runId;
		loading = true;
		loadError = '';
		checked = 0;
		onChat = [];
		result = null;
		try {
			const r = await loadFollowsOnChat(did, {
				onProgress: (p) => {
					if (run !== runId) return;
					checked = p.checked;
					onChat = p.onChat;
				}
			});
			if (run !== runId) return;
			result = r;
			onChat = r.onChat;
		} catch (err) {
			if (run !== runId) return;
			loadError =
				err instanceof Error && err.message
					? err.message
					: 'Could not load the people you follow. Try again.';
		} finally {
			if (run === runId) loading = false;
		}
	}

	onMount(() => {
		void load();
		return () => {
			runId++;
		};
	});

	async function invite() {
		inviteError = '';
		try {
			await openInvite();
		} catch (err) {
			inviteError =
				err instanceof Error && err.message
					? err.message
					: 'Could not open Bluesky to send the invite.';
		}
	}

	function isSelected(p: FollowProfile): boolean {
		return selectedDids.some((d) => stripDidFragment(d) === stripDidFragment(p.did));
	}

	function label(p: FollowProfile): string {
		return p.displayName || p.handle;
	}
</script>

<section class="follows variant-{variant}" aria-busy={loading}>
	{#if variant === 'onboarding'}
		<h2 class="headline">
			{#if loading && visible.length === 0}
				Finding your people...
			{:else if visible.length > 0}
				{visible.length === 1
					? '1 person you follow is'
					: `${visible.length} people you follow are`}
				already here
			{:else if presenceMostlyUnknown}
				Couldn't check who's here right now
			{:else}
				None of the people you follow are here yet
			{/if}
		</h2>
	{:else}
		<h3 class="picker-title">People you follow on Catbird Chat</h3>
	{/if}

	<p class="sr-only" role="status" aria-live="polite">
		{#if loading}
			Finding people you follow on Catbird Chat.
		{:else if loadError}
			{loadError}
		{:else if presenceMostlyUnknown && visible.length === 0}
			Couldn't check who's here right now.
		{:else}
			{visible.length} of the people you follow are on Catbird Chat.
		{/if}
	</p>

	{#if loadError}
		<div class="notice" role="alert">
			<span>{loadError}</span>
			<button type="button" class="catmos-btn-secondary" onclick={() => void load()}>
				Try again
			</button>
		</div>
	{:else if loading && visible.length === 0}
		<ul class="skeleton-row" aria-hidden="true">
			{#each Array(variant === 'onboarding' ? 6 : 4) as _, i (i)}
				<li class="skeleton-item">
					<span class="skeleton-dot"></span><span class="skeleton-line"></span>
				</li>
			{/each}
		</ul>
	{:else if visible.length === 0 && presenceMostlyUnknown}
		<div class="notice" role="status">
			<span>Couldn't check who's here right now.</span>
			<button type="button" class="catmos-btn-secondary" onclick={() => void load()}>
				Try again
			</button>
		</div>
	{:else if visible.length === 0}
		<p class="empty">
			{variant === 'onboarding'
				? 'Be the first. Invite them and start the conversation.'
				: 'None of the people you follow are here yet.'}
		</p>
	{:else if variant === 'onboarding'}
		<ul class="grid">
			{#each shown as p (p.did)}
				<li class="grid-item">
					<Avatar src={p.avatar ?? null} name={label(p)} id={p.did} size={48} />
					<span class="grid-name">{label(p)}</span>
				</li>
			{/each}
			{#if extra > 0}
				<li class="grid-item more"><span class="more-count">+{extra}</span></li>
			{/if}
		</ul>
	{:else}
		<ul class="rows">
			{#each shown as p (p.did)}
				{@const active = isSelected(p)}
				<li>
					<button
						type="button"
						class="row"
						class:active
						aria-pressed={active}
						onclick={() => onSelect?.(p)}
					>
						<Avatar src={p.avatar ?? null} name={label(p)} id={p.did} size={36} />
						<span class="row-info">
							<span class="row-name">{label(p)}</span>
							<span class="row-handle">@{p.handle}</span>
						</span>
						{#if active}
							<span class="row-check" aria-hidden="true"><Icon name="check" size={16} /></span>
						{/if}
					</button>
				</li>
			{/each}
		</ul>
	{/if}

	{#if loading && visible.length > 0}
		<p class="progress-note" aria-hidden="true">Still checking... {checked} so far</p>
	{/if}

	{#if variant === 'onboarding'}
		<div class="actions">
			<button type="button" class="catmos-btn-secondary" onclick={() => void invite()}>
				Invite friends from Bluesky
			</button>
			{#if inviteError}
				<p class="invite-error" role="alert">{inviteError}</p>
			{/if}
		</div>
	{:else if !loading && !loadError}
		<div class="actions actions-picker">
			<button type="button" class="invite-inline-btn" onclick={() => void invite()}>
				<Icon name="user-plus" size={15} />
				<span>Invite friends from Bluesky</span>
			</button>
			{#if inviteError}
				<p class="invite-error" role="alert">{inviteError}</p>
			{/if}
		</div>
	{/if}
</section>

<style>
	.follows {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-inline-size: 0;
	}

	.headline {
		font-size: var(--text-heading);
		font-weight: 650;
		color: var(--text-primary);
	}

	.picker-title {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		padding-inline: var(--space-2);
	}

	.sr-only {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
	}

	ul {
		list-style: none;
		margin: 0;
		padding: 0;
	}

	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(5rem, 1fr));
		gap: var(--space-3);
	}

	.grid-item {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-1);
		min-inline-size: 0;
	}

	.grid-name {
		max-inline-size: 100%;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.more {
		justify-content: center;
	}

	.more-count {
		font-weight: 600;
		color: var(--text-secondary);
	}

	.rows {
		display: flex;
		flex-direction: column;
		gap: var(--space-fine);
		max-block-size: 16rem;
		overflow-y: auto;
	}

	.row {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		inline-size: 100%;
		min-block-size: max(2.75rem, var(--touch-min));
		padding: var(--space-1) var(--space-2);
		border-radius: var(--radius-sm);
		text-align: start;
		color: var(--text-primary);
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.row:hover {
		background: var(--bg-hover);
	}

	.row.active {
		background: var(--bg-selected);
	}

	.row-info {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
		flex: 1;
	}

	.row-name,
	.row-handle {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.row-name {
		font-weight: 600;
	}

	.row-handle {
		font-size: var(--text-xs);
		color: var(--text-secondary);
	}

	.row-check {
		color: var(--accent);
	}

	.actions-picker {
		padding-block-start: var(--space-1);
		border-block-start: 1px solid var(--border);
	}

	.invite-inline-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2.25rem, var(--touch-min));
		padding-inline: var(--space-2);
		border-radius: var(--radius-sm);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-link);
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.invite-inline-btn:hover {
		background: var(--bg-hover);
	}

	.empty,
	.progress-note {
		font-size: var(--text-body);
		color: var(--text-secondary);
	}

	.notice {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-3);
		color: var(--text-secondary);
	}

	.invite-error {
		margin-block-start: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.skeleton-row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-3);
	}

	.skeleton-item {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-1);
		inline-size: 4rem;
	}

	.skeleton-dot,
	.skeleton-line {
		background: var(--bg-hover);
		border-radius: var(--radius-full);
		animation: pulse 1.4s ease-in-out infinite;
	}

	.skeleton-dot {
		inline-size: 3rem;
		block-size: 3rem;
	}

	.skeleton-line {
		inline-size: 3rem;
		block-size: 0.6rem;
	}

	@keyframes pulse {
		50% {
			opacity: 0.5;
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.skeleton-dot,
		.skeleton-line {
			animation: none;
		}
	}
</style>
