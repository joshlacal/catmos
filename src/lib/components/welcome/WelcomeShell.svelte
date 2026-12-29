<script lang="ts">
	import type { Snippet } from 'svelte';
	import BrandMark from '#lib/components/BrandMark.svelte';
	import { preferences, setScheme, type ThemeScheme } from '#lib/stores/preferences.ts';
	import { STEP_LABELS, type WelcomeStep } from './welcome-flow.ts';
	import './welcome.css';

	let {
		plan = [],
		current,
		children
	}: {
		/** Steps to show as progress dots. Empty hides the dots (blocked and error screens). */
		plan?: readonly WelcomeStep[];
		current?: WelcomeStep;
		children: Snippet;
	} = $props();

	const schemeOptions: readonly { value: ThemeScheme; label: string }[] = [
		{ value: 'system', label: 'System' },
		{ value: 'light', label: 'Light' },
		{ value: 'dim', label: 'Dim' },
		{ value: 'black', label: 'Black' }
	];

	const currentIndex = $derived(current ? plan.indexOf(current) : -1);
</script>

<main id="main-thread" tabindex="-1" class="wl-shell">
	<header class="wl-topbar">
		<fieldset class="catmos-segmented theme-switcher">
			<legend class="visually-hidden">Appearance</legend>
			{#each schemeOptions as option (option.value)}
				<label>
					<input
						type="radio"
						name="welcome-theme-scheme"
						value={option.value}
						checked={$preferences.scheme === option.value}
						onchange={() => setScheme(option.value)}
					/>
					<span>{option.label}</span>
				</label>
			{/each}
		</fieldset>
	</header>

	<div class="wl-center">
		<div class="wl-stack">
			<div class="wl-bird">
				<BrandMark size={60} tile />
			</div>

			<section class="wl-card">
				{#if plan.length > 1}
					<ol class="wl-dots" aria-label="Setup progress">
						{#each plan as step, i (step)}
							<li
								class="wl-dot"
								class:done={i < currentIndex}
								aria-current={i === currentIndex ? 'step' : undefined}
							>
								<span class="visually-hidden">{STEP_LABELS[step]}</span>
							</li>
						{/each}
					</ol>
				{/if}
				{@render children()}
			</section>
		</div>
	</div>
</main>

<style>
	.wl-shell {
		flex: 1;
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		padding: max(var(--space-4), env(safe-area-inset-top, 0px)) var(--space-5)
			max(var(--space-6), env(safe-area-inset-bottom, 0px));
		background: var(--bg-app);
		overflow-y: auto;
	}

	.wl-topbar {
		display: flex;
		justify-content: flex-end;
		inline-size: 100%;
		flex-shrink: 0;
	}

	.theme-switcher {
		inline-size: auto;
	}

	.theme-switcher :global(label) {
		min-block-size: max(1.875rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-xs);
	}

	.wl-center {
		flex: 1;
		display: flex;
		align-items: center;
		justify-content: center;
		padding-block: var(--space-5);
	}

	.wl-stack {
		inline-size: 100%;
		max-inline-size: 26.5rem;
		display: flex;
		flex-direction: column;
		align-items: stretch;
		gap: var(--space-4);
	}

	.wl-bird {
		display: flex;
		justify-content: center;
	}

	.wl-card {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
		padding: var(--space-6);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-md);
	}

	.wl-dots {
		display: flex;
		justify-content: center;
		gap: 6px;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.wl-dot {
		inline-size: 0.375rem;
		block-size: 0.375rem;
		border-radius: var(--radius-full);
		background: var(--track-inactive);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			inline-size var(--dur-fast) var(--ease-out);
	}

	.wl-dot.done {
		background: color-mix(in oklab, var(--accent-fill) 45%, transparent);
	}

	.wl-dot[aria-current='step'] {
		inline-size: 1.25rem;
		background: var(--accent-fill);
	}

	@media (forced-colors: active) {
		.wl-dot {
			border: 1px solid ButtonBorder;
		}

		.wl-dot.done,
		.wl-dot[aria-current='step'] {
			background: Highlight;
			border-color: Highlight;
			forced-color-adjust: none;
		}
	}

	@media (max-width: 480px) {
		.wl-topbar {
			justify-content: center;
		}

		.wl-card {
			padding: var(--space-5);
		}
	}
</style>
