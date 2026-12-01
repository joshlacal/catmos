<script lang="ts">
	import BrandMark from '#lib/components/BrandMark.svelte';

	let { onStart }: { onStart: () => void } = $props();
</script>

<div class="wl-step wl-rise done">
	<div class="party" aria-hidden="true">
		<span class="spark s1"></span><span class="spark s2"></span><span class="spark s3"></span>
		<span class="spark s4"></span>
		<BrandMark size={64} />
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
	.done .wl-actions {
		inline-size: 100%;
	}
	.party {
		position: relative;
		inline-size: 7rem;
		block-size: 5rem;
		display: grid;
		place-items: center;
	}
	.spark {
		position: absolute;
		inline-size: 0.5rem;
		block-size: 0.5rem;
		border-radius: 50%;
		background: var(--accent-fill);
		opacity: 0.7;
	}
	.s1 {
		inset: 0.25rem auto auto 0.5rem;
	}
	.s2 {
		inset: 0.5rem 0.5rem auto auto;
		background: var(--success);
	}
	.s3 {
		inset: auto auto 0.5rem 1rem;
		background: var(--success);
	}
	.s4 {
		inset: auto 0.75rem 0.25rem auto;
	}
	@media (prefers-reduced-motion: no-preference) {
		.spark {
			animation: pop 1.8s ease-in-out infinite;
		}
		.s2 {
			animation-delay: 0.3s;
		}
		.s3 {
			animation-delay: 0.6s;
		}
		.s4 {
			animation-delay: 0.9s;
		}
	}
	@keyframes pop {
		0%,
		100% {
			transform: scale(0.6);
			opacity: 0.3;
		}
		50% {
			transform: scale(1.3);
			opacity: 0.9;
		}
	}
</style>
