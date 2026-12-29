<script lang="ts">
	import Icon from './Icon.svelte';

	let {
		id,
		message = null,
		showIcon = false,
		class: className = ''
	}: {
		id: string;
		message?: string | null;
		showIcon?: boolean;
		class?: string;
	} = $props();
</script>

{#if message}
	<p {id} class={['catmos-field-error', showIcon && 'has-icon', className]} role="alert">
		{#if showIcon}
			<Icon name="alert-triangle" size={16} />
		{/if}
		<span>{message}</span>
	</p>
{/if}

<style>
	.catmos-field-error {
		margin: 0;
		font-size: var(--text-sm);
		color: var(--danger-text);
		line-height: 1.4;
	}

	.catmos-field-error.has-icon {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
	}
</style>
