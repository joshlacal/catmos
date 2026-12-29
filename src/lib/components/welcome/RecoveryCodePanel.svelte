<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import { useAutoFocus } from '#lib/utils/focus.ts';
	import {
		cleanRecoveryCode,
		groupRecoveryCode,
		formatRecoveryCode,
		recoveryFileText,
		recoveryFileName
	} from './welcome-flow.ts';

	let { code, handle, onContinue }: { code: string; handle: string; onContinue: () => void } =
		$props();

	let saved = $state(false);
	let status = $state('');
	const groups = $derived(groupRecoveryCode(code));

	async function copy() {
		try {
			await navigator.clipboard.writeText(formatRecoveryCode(code));
			status = 'Copied to your clipboard.';
		} catch {
			status = 'Copy did not work here. Select the code and copy it by hand.';
		}
	}

	function download() {
		try {
			const blob = new Blob([recoveryFileText(code, handle)], { type: 'text/plain' });
			const url = URL.createObjectURL(blob);
			const a = document.createElement('a');
			a.href = url;
			a.download = recoveryFileName(handle);
			document.body.appendChild(a);
			a.click();
			a.remove();
			setTimeout(() => URL.revokeObjectURL(url), 1000);
			status = 'Saved as a text file.';
		} catch {
			status = 'Download did not work here. Use Copy instead.';
		}
	}
	function handleGridCopy(event: ClipboardEvent) {
		if (!event.clipboardData) return;
		const selection = window.getSelection();
		if (!selection || selection.isCollapsed) return;
		const expected = cleanRecoveryCode(code);
		if (!expected || cleanRecoveryCode(selection.toString()) !== expected) return;
		event.preventDefault();
		event.clipboardData.setData('text/plain', formatRecoveryCode(code));
	}
</script>

<div class="rc">
	<ol
		class="rc-grid"
		aria-label="Your recovery code, 10 groups of 4 characters"
		oncopy={handleGridCopy}
	>
		{#each groups as g, i (i)}
			<li>{g}</li>
		{/each}
	</ol>
	<div class="wl-row">
		<button type="button" class="catmos-btn-secondary" use:useAutoFocus onclick={copy}>
			<Icon name="copy" size={16} /> Copy
		</button>
		<button type="button" class="catmos-btn-secondary" onclick={download}>
			<Icon name="download" size={16} /> Download .txt
		</button>
	</div>
	<p class="wl-note" role="status" aria-live="polite">{status}</p>
	<p class="wl-note">
		Keep it somewhere private, like a password manager. We can't show it again, and we can't recover
		it for you.
	</p>
	<label class="wl-check">
		<input type="checkbox" bind:checked={saved} />
		<span>I saved it</span>
	</label>
	<div class="wl-actions">
		<button type="button" class="catmos-btn-primary" disabled={!saved} onclick={onContinue}>
			Continue
		</button>
	</div>
</div>

<style>
	.rc {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}
	.rc-grid {
		display: grid;
		grid-template-columns: repeat(2, 1fr);
		gap: var(--space-2);
		margin: 0;
		padding: var(--space-3);
		list-style: none;
		background: var(--bg-app);
		border: 1px dashed var(--border-strong);
		border-radius: var(--radius-md);
		font-family: var(--font-mono);
		font-size: 1rem;
		letter-spacing: 0.08em;
		text-align: center;
		color: var(--text-primary);
		user-select: all;
	}
	@media (min-width: 420px) {
		.rc-grid {
			grid-template-columns: repeat(5, 1fr);
		}
	}
</style>
