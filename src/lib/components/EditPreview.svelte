<script lang="ts">
	import type { Message } from '#lib/wasm.ts';
	import { extractProjectedMessageText } from '#lib/stores/conversations.ts';
	import Icon from './Icon.svelte';

	let {
		message,
		onCancel
	}: {
		message: Message;
		onCancel: () => void;
	} = $props();

	let previewText = $derived.by(() => {
		const plain = extractProjectedMessageText(message.content);
		if (!plain) return 'Message';
		return plain.length > 140 ? `${plain.slice(0, 140)}...` : plain;
	});
</script>

<div class="edit-preview" role="region" aria-label="Editing message">
	<span class="edit-bar" aria-hidden="true"></span>
	<div class="edit-content">
		<span class="edit-heading">
			<Icon name="edit" size={14} />
			<span>Editing message</span>
		</span>
		<span class="edit-text">{previewText}</span>
	</div>
	<button
		type="button"
		class="edit-cancel"
		onclick={onCancel}
		aria-label="Cancel editing"
		aria-keyshortcuts="Escape"
		title="Cancel editing (Esc)"
	>
		Cancel
	</button>
</div>

<style>
	.edit-preview {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding-block: var(--space-2);
		padding-inline: var(--space-3);
		background: color-mix(in oklab, var(--bg-surface) 68%, transparent);
		border-block-end: 1px solid var(--border);
	}

	.edit-bar {
		inline-size: 2.5px;
		align-self: stretch;
		min-block-size: 1.75rem;
		border-radius: var(--radius-full);
		background: var(--accent-fill);
		flex-shrink: 0;
	}

	.edit-content {
		flex: 1;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}

	.edit-heading {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		font-size: var(--text-xs);
		font-weight: 600;
		line-height: 1.35;
		color: var(--text-link);
	}

	.edit-text {
		font-size: var(--text-sm);
		line-height: 1.38;
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.edit-cancel {
		flex-shrink: 0;
		min-block-size: max(1.75rem, var(--touch-min));
		padding-inline: var(--space-2);
		border-radius: var(--radius-sm);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.edit-cancel:hover {
		color: var(--text-primary);
		background: var(--bg-hover);
	}
</style>
