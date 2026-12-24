<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';

	let { onStart }: { onStart: () => void } = $props();
</script>

<div class="wl-step wl-rise done">
	<div class="done-badge" aria-hidden="true">
		<Icon name="check" size={26} />
	</div>
	<div class="wl-head">
		<h1 class="wl-title" tabindex="-1" data-step-heading>You're all set</h1>
		<p class="wl-lede">Start a chat with anyone you follow. Your messages stay between you.</p>
	</div>
	<div class="wl-actions">
		<button type="button" class="catmos-btn-primary" onclick={onStart}>Start chatting</button>
	</div>
</div>

<style>
	.done {
		text-align: center;
		align-items: center;
	}

	.done .wl-head {
		align-items: center;
	}

	.done .wl-actions {
		inline-size: 100%;
	}

	.done-badge {
		inline-size: 3.5rem;
		block-size: 3.5rem;
		border-radius: var(--radius-full);
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: color-mix(in oklab, var(--shield) 14%, transparent);
		border: 1px solid color-mix(in oklab, var(--shield) 28%, transparent);
		color: var(--shield);
	}
</style>
