<script lang="ts">
	let { size = 44, tile = false }: { size?: number; tile?: boolean } = $props();
</script>

<span
	class="brand-mark"
	class:tile
	style:--brand-mark-size="{size}px"
	aria-hidden="true"
>
	<img
		src="/brand/bird-256.webp"
		srcset="/brand/bird-256.webp 1x, /brand/bird-512.webp 2x"
		width={size}
		height={size}
		alt=""
		decoding="async"
		draggable="false"
	/>
</span>

<style>
	.brand-mark {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: var(--brand-mark-size);
		block-size: var(--brand-mark-size);
		flex-shrink: 0;
	}

	.brand-mark img {
		inline-size: 100%;
		block-size: 100%;
		object-fit: contain;
		user-select: none;
		-webkit-user-drag: none;
	}

	.brand-mark.tile {
		background: linear-gradient(
			155deg,
			color-mix(in oklab, var(--accent) 22%, var(--bg-elevated)) 0%,
			color-mix(in oklab, var(--accent) 10%, var(--bg-surface)) 100%
		);
		border: 1px solid color-mix(in oklab, var(--accent) 22%, var(--border));
		border-radius: 26%;
		/* Percentage padding resolves against the parent's width, so size it from the mark. */
		padding: calc(var(--brand-mark-size) * 0.11);
		box-sizing: border-box;
		box-shadow:
			inset 0 1px 0 rgba(255, 255, 255, 0.18),
			var(--shadow-sm);
	}

	:global([data-theme='light']) .brand-mark.tile {
		background: linear-gradient(
			155deg,
			color-mix(in oklab, var(--accent) 18%, #ffffff) 0%,
			color-mix(in oklab, var(--accent) 10%, #f2f2f7) 100%
		);
		border-color: color-mix(in oklab, var(--accent) 24%, rgba(17, 19, 24, 0.08));
	}

	@supports (corner-shape: squircle) {
		.brand-mark.tile {
			corner-shape: squircle;
		}
	}
</style>
