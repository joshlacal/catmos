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
		background: linear-gradient(160deg, #dcebff 0%, #b9d6ff 100%);
		border-radius: 24%;
		/* Percentage padding resolves against the parent's width, so size it from the mark. */
		padding: calc(var(--brand-mark-size) * 0.1);
		box-sizing: border-box;
	}
</style>
