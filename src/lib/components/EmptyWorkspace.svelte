<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import BrandMark from '#lib/components/BrandMark.svelte';
	import { auth } from '#lib/stores/auth.ts';
	import { chatEnrollment, chatUsable } from '#lib/stores/enrollment.ts';
	import { formatShortcut } from '#lib/utils/shortcuts.ts';
	import * as api from '#lib/wasm.ts';

	let {
		onOpenNewConversation,
		onOpenCommandPalette
	}: {
		onOpenNewConversation: () => void;
		onOpenCommandPalette: () => void;
	} = $props();

	const shortcutLabel = formatShortcut('K');

	const enrollState = $derived($chatEnrollment.state);
	const needsFinish = $derived(
		enrollState === 'needs_restore' || enrollState.startsWith('blocked_')
	);
	const showProtect = $derived(chatUsable($chatEnrollment) && !$chatEnrollment.protected);
	let retrying = $state(false);

	async function retryEnrollment() {
		const user = $auth.user;
		if (!user?.did || retrying) return;
		// Spec §9.2: never enroll a Group DID in MLS (`Session.member != nil`).
		if (user.approvingMemberDid && user.approvingMemberAuthenticated === false) return;
		const effectiveDid = user.approvingMemberDid || user.did;
		retrying = true;
		try {
			await api.ensureChatEnrolled(effectiveDid, user.grantedScopes ?? []);
		} finally {
			retrying = false;
		}
	}
</script>

<section class="empty-workspace" aria-labelledby="empty-workspace-heading">
	<div class="empty-inner">
		<BrandMark size={64} tile />

		<h1 id="empty-workspace-heading" class="empty-heading">Start a conversation</h1>
		<p class="empty-subtitle">Private messages for the people you follow on Bluesky.</p>
		<p class="empty-e2e">
			<Icon name="shield-filled" size={13} class="shield-glyph" />
			<span>End-to-end encrypted with MLS</span>
		</p>

		{#if enrollState === 'enrolling'}
			<p class="empty-status" role="status">Setting up encryption…</p>
		{:else if enrollState === 'error'}
			<p class="empty-status" role="alert">
				{$chatEnrollment.message ?? 'Encryption setup hit a snag.'}
				<button
					type="button"
					class="catmos-btn-secondary"
					disabled={retrying}
					onclick={retryEnrollment}
				>
					Retry
				</button>
			</p>
		{:else if needsFinish}
			<p class="empty-status"><a href="/welcome">Finish setting up</a></p>
		{:else if showProtect}
			<p class="empty-status"><a href="/welcome?step=protect">Protect your history</a></p>
		{/if}

		<div class="empty-actions">
			<button type="button" class="catmos-btn-primary primary-cta" onclick={onOpenNewConversation}>
				<Icon name="plus" size={16} />
				<span>New conversation</span>
			</button>

			<button type="button" class="catmos-btn-ghost secondary-cta" onclick={onOpenCommandPalette}>
				<Icon name="search" size={15} />
				<span>Search messages</span>
				<kbd class="shortcut-hint tabular-nums" aria-hidden="true">{shortcutLabel}</kbd>
			</button>
		</div>
	</div>
</section>

<style>
	.empty-workspace {
		flex: 1;
		display: flex;
		align-items: center;
		justify-content: center;
		padding: var(--space-8) var(--space-6);
		background: var(--bg-chat);
	}

	.empty-inner {
		inline-size: 100%;
		max-inline-size: 23rem;
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		gap: var(--space-2);
	}

	.empty-heading {
		font-size: 1.125rem;
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
		margin-block-start: var(--space-3);
	}

	.empty-subtitle {
		font-size: var(--text-sm);
		line-height: 1.48;
		color: var(--text-secondary);
		max-inline-size: 32ch;
		text-wrap: balance;
	}

	.empty-e2e {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 6px;
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.empty-e2e :global(.shield-glyph) {
		color: var(--shield);
		flex-shrink: 0;
	}

	.empty-status {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		margin-block-start: var(--space-1);
	}

	.empty-status a {
		color: var(--text-link);
		font-weight: 600;
	}

	.empty-actions {
		margin-block-start: var(--space-4);
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		inline-size: 100%;
	}

	.primary-cta {
		min-inline-size: 13.5rem;
		min-block-size: 2.75rem;
	}

	.secondary-cta {
		color: var(--text-secondary);
		font-size: var(--text-sm);
		font-weight: 500;
		min-block-size: 2.25rem;
		padding-inline: var(--space-4);
	}

	.secondary-cta:hover {
		color: var(--text-primary);
	}

	.shortcut-hint {
		font-family: var(--font-sans);
		color: var(--text-muted);
		font-size: var(--text-xs);
		font-weight: 600;
		padding: 1px 6px;
		border-radius: var(--radius-xs);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		margin-inline-start: var(--space-1);
	}
</style>
