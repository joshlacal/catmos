<script lang="ts">
	/**
	 * CSP-compliant SVG QR code renderer built on the zero-dependency ISO/IEC 18004
	 * encoder in `#lib/qr.ts`. Works offline in both Tauri desktop and web builds.
	 */
	import { generateQrMatrix, qrMatrixToSvgPath } from '#lib/qr.ts';

	let {
		value,
		size = 200,
		label = 'QR code'
	}: {
		value: string;
		size?: number;
		label?: string;
	} = $props();

	const encoded = $derived.by(() => {
		const trimmed = value.trim();
		if (!trimmed) return null;
		try {
			const matrix = generateQrMatrix(trimmed);
			return qrMatrixToSvgPath(matrix, 4);
		} catch {
			return null;
		}
	});
</script>

{#if encoded}
	<div class="qr-frame" style:--qr-size="{size}px" data-testid="qr-code-svg">
		<svg
			xmlns="http://www.w3.org/2000/svg"
			viewBox="0 0 {encoded.viewBoxSize} {encoded.viewBoxSize}"
			width={size}
			height={size}
			shape-rendering="crispEdges"
			role="img"
			aria-label={label}
		>
			<rect width={encoded.viewBoxSize} height={encoded.viewBoxSize} fill="#ffffff" />
			<path d={encoded.pathData} fill="#111114" />
		</svg>
	</div>
{/if}

<style>
	.qr-frame {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		padding: var(--space-3);
		border-radius: var(--radius-lg);
		background: #ffffff;
		border: 1px solid var(--border);
		box-shadow: var(--shadow-sm);
		inline-size: fit-content;
		margin-inline: auto;
	}

	.qr-frame svg {
		display: block;
		inline-size: min(var(--qr-size, 200px), 100%);
		block-size: auto;
	}
</style>
