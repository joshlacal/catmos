<script module lang="ts">
	export interface FormFieldControlProps {
		id: string;
		errorId: string;
		hintId: string | undefined;
		invalid: boolean;
		ariaInvalid: 'true' | 'false';
		describedBy: string | undefined;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import FieldError from './FieldError.svelte';

	const generatedId = $props.id();

	let {
		id = undefined,
		label,
		labelClass = '',
		visuallyHiddenLabel = false,
		error = null,
		errorId = undefined,
		errorClass = '',
		showErrorIcon = false,
		hint = null,
		hintClass = '',
		class: className = '',
		children
	}: {
		id?: string;
		label: string;
		labelClass?: string;
		visuallyHiddenLabel?: boolean;
		error?: string | null;
		errorId?: string;
		errorClass?: string;
		showErrorIcon?: boolean;
		hint?: string | null;
		hintClass?: string;
		class?: string;
		children: Snippet<[FormFieldControlProps]>;
	} = $props();

	const controlId = $derived(id ?? `field-${generatedId}`);
	const resolvedErrorId = $derived(errorId ?? `${controlId}-error`);
	const resolvedHintId = $derived(hint ? `${controlId}-hint` : undefined);
	const invalid = $derived(Boolean(error));
	const describedBy = $derived(
		[resolvedHintId, invalid ? resolvedErrorId : undefined].filter(Boolean).join(' ') || undefined
	);
	const controlProps = $derived<FormFieldControlProps>({
		id: controlId,
		errorId: resolvedErrorId,
		hintId: resolvedHintId,
		invalid,
		ariaInvalid: invalid ? 'true' : 'false',
		describedBy
	});
</script>

<div class={['catmos-form-field', className]}>
	<label for={controlId} class={[visuallyHiddenLabel ? 'visually-hidden' : labelClass]}>
		{label}
	</label>
	{@render children(controlProps)}
	{#if hint}
		<p id={resolvedHintId} class={['catmos-field-hint', hintClass]}>{hint}</p>
	{/if}
	<FieldError id={resolvedErrorId} message={error} class={errorClass} showIcon={showErrorIcon} />
</div>

<style>
	.catmos-form-field {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.catmos-field-hint {
		margin: 0;
		font-size: var(--text-xs);
		color: var(--text-muted);
		line-height: 1.48;
	}
</style>
