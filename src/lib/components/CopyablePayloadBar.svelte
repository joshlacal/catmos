<script lang="ts">
	/**
	 * Shared accessible copyable payload bar for QR sign-in and device linking.
	 *
	 * Renders a labeled read-only selectable input, a copy action button, and a
	 * persistent polite live-status line. When `navigator.clipboard.writeText`
	 * is unavailable or rejects, displays a persistent inline error message,
	 * announces the failure, and selects the input text so users without a camera
	 * or clipboard permission can copy it via keyboard shortcuts without manual
	 * transcription (WCAG 2.2 SC 3.3.8 & SC 4.1.3).
	 */
	import { onDestroy } from 'svelte';
	import { announce } from '#lib/utils/announcer.ts';
	import { createCopyPayloadController, type CopyPayloadResult } from './copyable-payload.ts';

	let {
		value,
		label,
		subjectLabel = 'Payload',
		buttonLabel = 'Copy',
		copiedButtonLabel = 'Copied',
		testId = 'copyable-payload'
	}: {
		value: string;
		label: string;
		subjectLabel?: string;
		buttonLabel?: string;
		copiedButtonLabel?: string;
		testId?: string;
	} = $props();

	const inputId = $props.id();
	const statusId = `${inputId}-status`;

	let inputEl = $state<HTMLInputElement | null>(null);
	let statusMessage = $state('');
	let statusTone = $state<'idle' | 'success' | 'error'>('idle');
	let copied = $state(false);

	function applyCopyResult(result: CopyPayloadResult) {
		statusMessage = result.message;
		statusTone = result.tone;
		copied = result.ok;
		if (result.ok) {
			announce(result.message, 'polite');
		} else {
			selectInputText(true);
			announce(result.message, 'assertive');
		}
	}

	const copyController = createCopyPayloadController({
		getValue: () => value,
		onSettled: applyCopyResult
	});

	$effect(() => {
		void value;
		copyController.invalidate();
		statusMessage = '';
		statusTone = 'idle';
		copied = false;
		return () => {
			copyController.invalidate();
		};
	});

	onDestroy(() => {
		copyController.dispose();
	});

	function selectInputText(shouldFocus: boolean) {
		if (!inputEl) return;
		if (shouldFocus) {
			inputEl.focus({ preventScroll: true });
		}
		inputEl.select();
		try {
			inputEl.setSelectionRange(0, inputEl.value.length);
		} catch {
			// Ignore browsers that disallow setSelectionRange on some input states
		}
	}

	async function handleCopy() {
		await copyController.copy(subjectLabel);
	}
</script>

<div class="copyable-payload" data-testid={testId}>
	<label class="payload-label" for={inputId}>{label}</label>
	<div class="payload-row">
		<input
			bind:this={inputEl}
			id={inputId}
			type="text"
			class="payload-input"
			readonly
			spellcheck="false"
			autocomplete="off"
			{value}
			aria-describedby={statusMessage ? statusId : undefined}
			onfocus={() => selectInputText(false)}
			onclick={() => selectInputText(false)}
		/>
		<button
			type="button"
			class="catmos-btn-secondary payload-copy-btn"
			data-testid={`${testId}-copy-btn`}
			disabled={!value.trim()}
			onclick={handleCopy}
		>
			{copied ? copiedButtonLabel : buttonLabel}
		</button>
	</div>
	<p
		id={statusId}
		class="payload-status"
		class:payload-status--success={statusTone === 'success'}
		class:payload-status--error={statusTone === 'error'}
		class:payload-status--empty={!statusMessage}
		role="status"
		aria-live="polite"
		aria-atomic="true"
		data-testid={`${testId}-status`}
	>
		{statusMessage}
	</p>
</div>

<style>
	.copyable-payload {
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		text-align: start;
	}

	.payload-label {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
	}

	.payload-row {
		display: flex;
		align-items: center;
		gap: var(--space-2);
	}

	.payload-input {
		flex: 1 1 0;
		min-inline-size: 0;
		min-block-size: max(2.375rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-radius: var(--radius-md);
		border: 1px solid var(--border-input);
		background: var(--bg-app);
		color: var(--text-primary);
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		line-height: 1.4;
		user-select: all;
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out);
	}

	.payload-input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: 2px solid transparent;
		outline-offset: 2px;
	}

	@media (forced-colors: active) {
		.payload-input:focus {
			outline: 2px solid Highlight;
			outline-offset: 2px;
		}
	}

	.payload-copy-btn {
		flex-shrink: 0;
		min-block-size: max(2.375rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-sm);
	}

	.payload-status {
		margin: 0;
		font-size: var(--text-xs);
		line-height: 1.45;
		color: var(--text-secondary);
	}

	.payload-status--empty {
		min-block-size: 0;
	}

	.payload-status--success {
		color: var(--success-text);
	}

	.payload-status--error {
		color: var(--danger-text);
	}
</style>
