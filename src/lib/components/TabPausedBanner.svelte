<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';

	interface Props {
		onResume?: () => void;
		resuming?: boolean;
		resumeError?: string | null;
	}

	let { onResume, resuming = false, resumeError = null }: Props = $props();
</script>

<main id="main-thread" tabindex="-1" class="tab-paused-shell">
	<section
		class="tab-paused-banner"
		role="status"
		aria-live="polite"
		aria-labelledby="tab-paused-heading"
	>
		<span class="tab-paused-icon squircle" aria-hidden="true">
			<Icon name="pause" size={26} />
		</span>

		<h1 id="tab-paused-heading" class="tab-paused-heading">Session paused in this tab</h1>

		<p class="tab-paused-body">
			Catbird Chat was moved to another tab so your encrypted local storage stays safe. You can
			resume here anytime without reloading — the other tab will pause automatically.
		</p>

		{#if resumeError}
			<p class="tab-paused-error" role="alert">{resumeError}</p>
		{/if}

		<button
			type="button"
			class="catmos-btn-primary resume-tab-btn"
			disabled={resuming}
			onclick={() => onResume?.()}
		>
			{#if resuming}
				<progress
					class="catmos-progress resume-progress"
					aria-label="Resuming Catbird Chat in this tab"
				></progress>
				<span>Resuming in this tab...</span>
			{:else}
				<span>Resume in this tab</span>
			{/if}
		</button>
	</section>
</main>

<style>
	.tab-paused-shell {
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		align-items: safe center;
		justify-content: center;
		padding: var(--space-6) var(--space-4);
		background: var(--bg-app);
	}

	.tab-paused-banner {
		inline-size: 100%;
		max-inline-size: 27rem;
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

	.tab-paused-icon {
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

	.tab-paused-heading {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
		text-wrap: balance;
	}

	.tab-paused-body {
		font-size: var(--text-sm);
		line-height: 1.5;
		color: var(--text-secondary);
		max-inline-size: 42ch;
		margin-block-end: var(--space-2);
	}

	.tab-paused-error {
		font-size: var(--text-sm);
		line-height: 1.45;
		color: var(--danger-text);
		max-inline-size: 42ch;
	}

	.resume-tab-btn {
		inline-size: 100%;
		min-block-size: 2.75rem;
	}

	.resume-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}
</style>
