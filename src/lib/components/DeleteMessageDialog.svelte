<script lang="ts">
	import type { Message } from '#lib/wasm.ts';
	import { useDialogLightDismiss } from '#lib/utils/dialog.ts';

	let {
		message = null,
		isOwn = false,
		allowDeleteForEveryone = true,
		canDeleteForMe = true,
		busy = false,
		onDeleteForEveryone,
		onDeleteForMe,
		onClose
	}: {
		message: Message | null;
		isOwn?: boolean;
		allowDeleteForEveryone?: boolean;
		canDeleteForMe?: boolean;
		busy?: boolean;
		onDeleteForEveryone: (message: Message) => void;
		onDeleteForMe: (message: Message) => void;
		onClose: () => void;
	} = $props();

	let dialogEl: HTMLDialogElement | undefined = $state();

	let canDeleteForEveryone = $derived(
		allowDeleteForEveryone &&
			Boolean(
				message &&
				isOwn &&
				!message.deleted &&
				message.status !== 'sending' &&
				message.status !== 'failed'
			)
	);

	$effect(() => {
		const el = dialogEl;
		if (!el) return;
		if (message) {
			if (!el.open && typeof el.showModal === 'function') {
				el.showModal();
			}
		} else if (el.open) {
			el.close();
		}
	});

	function handleDialogClose() {
		if (message) {
			onClose();
		}
	}

	function handleDeleteForEveryone() {
		if (!message || busy) return;
		onDeleteForEveryone(message);
	}

	function handleDeleteForMe() {
		if (!message || busy || !canDeleteForMe) return;
		onDeleteForMe(message);
	}
</script>

<dialog
	bind:this={dialogEl}
	class="catmos-dialog delete-message-dialog"
	aria-labelledby="delete-message-dialog-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleDialogClose}
>
	<div class="delete-dialog-body">
		<h3 id="delete-message-dialog-title" class="dialog-title">Delete message?</h3>
		{#if canDeleteForEveryone && canDeleteForMe}
			<p class="dialog-copy">
				Delete for everyone replaces this message with a deleted notice for all members in this
				conversation. Delete for me removes it only from this device.
			</p>
		{:else if canDeleteForEveryone}
			<p class="dialog-copy">
				Delete for everyone replaces this message with a deleted notice for all members in this
				conversation.
			</p>
		{:else if canDeleteForMe}
			<p class="dialog-copy">
				This removes the message from this device only. Other members will still see it in their
				conversation.
			</p>
		{:else}
			<p class="dialog-copy">
				Deleting messages only from this device is not supported in this browser runtime.
			</p>
		{/if}
		<div class="dialog-actions">
			<button type="button" class="catmos-btn-secondary" disabled={busy} onclick={onClose}>
				Cancel
			</button>
			{#if canDeleteForEveryone}
				{#if canDeleteForMe}
					<button
						type="button"
						class="catmos-btn-secondary"
						disabled={busy}
						onclick={handleDeleteForMe}
					>
						Delete for me
					</button>
				{/if}
				<button
					type="button"
					class="catmos-btn-danger"
					disabled={busy}
					onclick={handleDeleteForEveryone}
				>
					Delete for everyone
				</button>
			{:else}
				<button
					type="button"
					class="catmos-btn-danger"
					disabled={busy || !canDeleteForMe}
					onclick={handleDeleteForMe}
				>
					Delete for me
				</button>
			{/if}
		</div>
	</div>
</dialog>

<style>
	.delete-message-dialog {
		max-inline-size: 27rem;
		inline-size: min(27rem, calc(100vw - 2rem));
		padding: var(--space-5);
	}

	.delete-dialog-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.dialog-title {
		margin: 0;
		font-size: var(--text-lg, 1.0625rem);
		font-weight: 650;
		color: var(--text-primary);
	}

	.dialog-copy {
		margin: 0;
		font-size: var(--text-sm);
		line-height: 1.48;
		color: var(--text-secondary);
	}

	.dialog-actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
	}
</style>
