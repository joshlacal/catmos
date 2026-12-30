<script module lang="ts">
	export type StatusBannerTone = 'info' | 'ok' | 'warn' | 'err';

	export interface StatusBannerItem {
		id?: string;
		tone: StatusBannerTone;
		message: string;
		testId?: string;
	}
</script>

<script lang="ts">
	let {
		items = [],
		class: className = ''
	}: {
		items: StatusBannerItem[];
		class?: string;
	} = $props();

	const politeItems = $derived(
		items.filter((item) => item.tone !== 'err' && item.message.trim().length > 0)
	);
	const assertiveItems = $derived(
		items.filter((item) => item.tone === 'err' && item.message.trim().length > 0)
	);
	const hasBanners = $derived(politeItems.length > 0 || assertiveItems.length > 0);
	const hasBoth = $derived(politeItems.length > 0 && assertiveItems.length > 0);
</script>

<div
	class={['banner-region', className]}
	class:is-empty={!hasBanners}
	class:has-both={hasBoth}
	data-testid="status-banner-region"
>
	<div class="banner-live-group" role="status" aria-live="polite" aria-atomic="false">
		{#each politeItems as item, index (item.id ?? `${item.tone}-${index}-${item.message}`)}
			<p class="banner {item.tone}" data-testid={item.testId}>{item.message}</p>
		{/each}
	</div>
	<div class="banner-live-group" role="alert" aria-live="assertive" aria-atomic="true">
		{#each assertiveItems as item, index (item.id ?? `${item.tone}-${index}-${item.message}`)}
			<p class="banner err" data-testid={item.testId}>{item.message}</p>
		{/each}
	</div>
</div>

<style>
	.banner-region {
		display: flex;
		flex-direction: column;
		gap: 0;
	}

	.banner-region.has-both {
		gap: var(--space-2);
	}

	.banner-region.is-empty {
		position: absolute;
		inline-size: 1px;
		block-size: 1px;
		padding: 0;
		margin: 0;
		overflow: hidden;
		clip-path: inset(50%);
		white-space: nowrap;
		pointer-events: none;
	}

	.banner-live-group {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.banner-live-group:empty {
		gap: 0;
	}

	.banner {
		margin: 0;
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		font-size: var(--text-sm);
		line-height: 1.45;
		overflow-wrap: anywhere;
		word-break: break-word;
	}

	.banner.info {
		background: var(--bg-selected);
		border: 1px solid color-mix(in oklab, var(--accent-fill) 32%, transparent);
		color: var(--text-primary);
	}

	.banner.ok {
		background: color-mix(in oklab, var(--shield) 12%, var(--bg-surface));
		border: 1px solid color-mix(in oklab, var(--shield) 35%, transparent);
		color: var(--text-primary);
	}

	.banner.warn {
		background: var(--warning-bg);
		border: 1px solid color-mix(in oklab, var(--warning-border) 40%, transparent);
		color: var(--text-primary);
	}

	.banner.err {
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 35%, transparent);
		color: var(--danger-text);
	}
</style>
