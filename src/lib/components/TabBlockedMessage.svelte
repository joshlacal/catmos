<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import { TAB_WAITING_MESSAGE } from '#lib/tab-lock.ts';

	interface Props {
		onTakeover?: () => void;
		takingOver?: boolean;
		takeoverError?: string | null;
	}

	let { onTakeover, takingOver = false, takeoverError = null }: Props = $props();
</script>

<main id="main-thread" tabindex="-1" class="tab-blocked-shell">
	<section
		class="tab-blocked-panel"
		role="status"
		aria-live="polite"
		aria-labelledby="tab-blocked-heading"
	>
		<span class="tab-blocked-icon squircle" aria-hidden="true">
			<Icon name="lock" size={26} />
		</span>

		<h1 id="tab-blocked-heading" class="tab-blocked-heading">{TAB_WAITING_MESSAGE}</h1>

		<p class="tab-blocked-body">
			Catbird Chat can only be active in one tab at a time to protect your encrypted local storage.
			You can switch your session here — the other tab will pause automatically.
		</p>

		{#if takeoverError}
			<p class="tab-blocked-error" role="alert">{takeoverError}</p>
		{/if}

		<button
			type="button"
			class="catmos-btn-primary takeover-tab-btn"
			disabled={takingOver}
			onclick={() => onTakeover?.()}
		>
			{#if takingOver}
				<progress
					class="catmos-progress takeover-progress"
					aria-label="Switching Catbird Chat to this tab"
				></progress>
				<span>Switching to this tab...</span>
			{:else}
				<span>Use Catbird Chat here</span>
			{/if}
		</button>
	</section>
</main>

<style>
	.tab-blocked-shell {
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		align-items: safe center;
		justify-content: center;
		padding: var(--space-6) var(--space-4);
		background: var(--bg-app);
	}

	.tab-blocked-panel {
		inline-size: 100%;
		max-inline-size: 26rem;
		display: flex;
		flex-direction: column;
		align-items: center;
		text-align: center;
		gap: var(--space-3);
		padding: var(--space-8) var(--space-6);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-md);
	}

	.tab-blocked-icon {
		inline-size: 3.5rem;
		block-size: 3.5rem;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-primary);
		margin-block-end: var(--space-1);
	}

	.tab-blocked-heading {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
		text-wrap: balance;
	}

	.tab-blocked-body {
		font-size: var(--text-sm);
		line-height: 1.5;
		color: var(--text-secondary);
		max-inline-size: 40ch;
		margin-block-end: var(--space-2);
	}

	.tab-blocked-error {
		font-size: var(--text-sm);
		line-height: 1.45;
		color: var(--danger-text);
		max-inline-size: 40ch;
	}

	.takeover-tab-btn {
		inline-size: 100%;
		min-block-size: 2.75rem;
	}

	.takeover-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}
</style>
