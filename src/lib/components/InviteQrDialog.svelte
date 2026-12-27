<script lang="ts">
	import { buildQrSvgDocument, generateQrMatrix, qrMatrixToSvgPath } from '#lib/qr.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import { closeWithReset, useDialogLightDismiss } from '#lib/utils/dialog.ts';
	import Icon from './Icon.svelte';

	let {
		open = false,
		url = '',
		title = 'Encrypted Group',
		subtitle = '',
		onClose
	}: {
		open: boolean;
		url: string;
		title?: string;
		subtitle?: string;
		onClose: () => void;
	} = $props();

	let dialogEl: HTMLDialogElement | null = $state(null);

	const qrRender = $derived.by(() => {
		if (!url) return null;
		try {
			const matrix = generateQrMatrix(url);
			return qrMatrixToSvgPath(matrix, 4);
		} catch {
			return null;
		}
	});

	const canWebShare = $derived(
		typeof navigator !== 'undefined' && typeof navigator.share === 'function'
	);

	$effect(() => {
		if (!dialogEl) return;
		if (open && url) {
			if (!dialogEl.open) {
				dialogEl.showModal();
			}
		} else if (dialogEl.open) {
			closeWithReset(dialogEl);
		}
	});

	function handleDialogClose() {
		if (dialogEl) dialogEl.returnValue = '';
		if (open) onClose();
	}

	async function handleCopy() {
		if (!url) return;
		try {
			await navigator.clipboard.writeText(url);
			showToast({ message: 'Invite link copied.', tone: 'success' });
		} catch {
			showToast({ message: 'Could not copy invite link.', tone: 'error' });
		}
	}

	async function handleShare() {
		if (!url || !canWebShare) return;
		try {
			await navigator.share({
				title: `Join ${title} on Catbird Chat`,
				text: `Join "${title}" on Catbird Chat (end-to-end encrypted):`,
				url
			});
		} catch {
			// User cancelled native share sheet
		}
	}

	function handleDownloadSvg() {
		if (!url) return;
		try {
			const svg = buildQrSvgDocument(url, 4);
			const blob = new Blob([svg], { type: 'image/svg+xml;charset=utf-8' });
			const objUrl = URL.createObjectURL(blob);
			const a = document.createElement('a');
			const safeName =
				title
					.toLowerCase()
					.replace(/[^a-z0-9]+/g, '-')
					.replace(/^-|-$/g, '') || 'group';
			a.href = objUrl;
			a.download = `catbird-invite-${safeName}.svg`;
			document.body.appendChild(a);
			a.click();
			a.remove();
			setTimeout(() => URL.revokeObjectURL(objUrl), 2000);
		} catch {
			showToast({ message: 'Could not export QR code.', tone: 'error' });
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	class="catmos-dialog qr-dialog"
	aria-modal="true"
	aria-labelledby="invite-qr-heading"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleDialogClose}
	data-testid="invite-qr-dialog"
>
	<header class="qr-header">
		<div class="qr-header-text">
			<h1 id="invite-qr-heading" class="qr-title">{title}</h1>
			{#if subtitle}
				<p class="qr-subtitle">{subtitle}</p>
			{/if}
		</div>
		<button
			type="button"
			class="qr-close-btn"
			onclick={() => closeWithReset(dialogEl, 'close')}
			aria-label="Close QR code"
		>
			<Icon name="x" size={18} />
		</button>
	</header>

	<div class="qr-body">
		{#if qrRender}
			<div class="qr-frame" role="img" aria-label={`QR code to join ${title}`}>
				<svg
					viewBox={`0 0 ${qrRender.viewBoxSize} ${qrRender.viewBoxSize}`}
					class="qr-svg"
					shape-rendering="crispEdges"
				>
					<rect width={qrRender.viewBoxSize} height={qrRender.viewBoxSize} fill="#ffffff" />
					<path d={qrRender.pathData} fill="#111114" />
				</svg>
			</div>
		{:else}
			<p class="qr-fallback">Could not render QR code for this link.</p>
		{/if}

		<p class="qr-caption">
			Scan with a phone camera to preview and join this end-to-end encrypted group in Catbird or a
			browser.
		</p>

		<div class="qr-url-box">
			<code class="qr-url-text">{url}</code>
		</div>

		<div class="qr-actions">
			<button type="button" class="catmos-btn-primary" onclick={handleCopy}>
				<Icon name="copy" size={16} />
				<span>Copy link</span>
			</button>
			{#if canWebShare}
				<button type="button" class="catmos-btn-secondary" onclick={handleShare}>
					<Icon name="share" size={16} />
					<span>Share</span>
				</button>
			{/if}
			<button type="button" class="catmos-btn-secondary" onclick={handleDownloadSvg}>
				<Icon name="download" size={16} />
				<span>Save SVG</span>
			</button>
		</div>
	</div>
</dialog>

<style>
	.qr-dialog {
		inline-size: min(25rem, calc(100vw - 2rem));
	}

	.qr-header {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-4) var(--space-5);
		border-block-end: 1px solid var(--border);
	}

	.qr-header-text {
		min-inline-size: 0;
	}

	.qr-title {
		font-size: var(--text-heading);
		font-weight: 650;
		line-height: 1.3;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.qr-subtitle {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		margin-block-start: 2px;
	}

	.qr-close-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		flex-shrink: 0;
	}

	.qr-close-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.qr-body {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-4);
		padding: var(--space-5);
		text-align: center;
	}

	.qr-frame {
		inline-size: min(15.5rem, 68vw);
		aspect-ratio: 1 / 1;
		padding: var(--space-3);
		background: #ffffff;
		border-radius: var(--radius-lg);
		border: 1px solid var(--border);
		box-shadow: var(--shadow-sm);
		display: flex;
		align-items: center;
		justify-content: center;
	}

	.qr-svg {
		inline-size: 100%;
		block-size: 100%;
		display: block;
	}

	.qr-caption {
		font-size: var(--text-sm);
		line-height: 1.45;
		color: var(--text-secondary);
		max-inline-size: 34ch;
		margin: 0;
	}

	.qr-url-box {
		inline-size: 100%;
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		overflow: hidden;
	}

	.qr-url-text {
		display: block;
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.qr-actions {
		inline-size: 100%;
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.qr-actions > button {
		flex: 1 1 7.5rem;
		min-block-size: 2.75rem;
	}

	.qr-fallback {
		color: var(--danger-text);
		font-size: var(--text-sm);
	}
</style>
