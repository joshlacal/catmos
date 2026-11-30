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

<main id="main-thread" class="wl-shell">
	<div class="wl-stack">
		<div class="wl-bird">
			<BrandMark size={72} />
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

		<footer class="wl-footer">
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
		</footer>
	</div>
</main>

<style>
	.wl-shell {
		flex: 1;
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		align-items: center;
		justify-content: center;
		padding: max(var(--space-6), env(safe-area-inset-top, 0px)) var(--space-4)
			max(var(--space-6), env(safe-area-inset-bottom, 0px));
		background:
			radial-gradient(
				ellipse 90% 55% at 50% 0%,
				color-mix(in oklab, var(--accent) 20%, transparent),
				transparent 70%
			),
			var(--bg-app);
		overflow-y: auto;
	}

	.wl-stack {
		inline-size: 100%;
		max-inline-size: 27rem;
		display: flex;
		flex-direction: column;
		align-items: stretch;
		gap: var(--space-5);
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
		border-radius: var(--radius-lg);
		box-shadow: var(--shadow-md);
	}

	.wl-dots {
		display: flex;
		justify-content: center;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.wl-dot {
		inline-size: 0.5rem;
		block-size: 0.5rem;
		border-radius: var(--radius-full);
		background: var(--border-strong);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			inline-size var(--dur-fast) var(--ease-out);
	}

	.wl-dot.done {
		background: color-mix(in oklab, var(--accent) 55%, transparent);
	}

	.wl-dot[aria-current='step'] {
		inline-size: 1.5rem;
		background: var(--accent-fill);
	}

	.wl-footer {
		display: flex;
		justify-content: center;
	}

	@media (prefers-reduced-motion: no-preference) {
		.wl-bird {
			animation: wl-float 5s ease-in-out infinite;
		}
	}

	@keyframes wl-float {
		0%,
		100% {
			transform: translateY(0);
		}
		50% {
			transform: translateY(-4px);
		}
	}

	@media (max-width: 400px) {
		.wl-card {
			padding: var(--space-5);
		}
	}
</style>
