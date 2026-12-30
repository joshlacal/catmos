<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import { containsRawTechnicalDetails, presentOnboardingError } from '#lib/error-presenter.ts';

	let {
		kind,
		host,
		message,
		busy = false,
		error = '',
		onSignOut,
		onUpgrade,
		onRetry
	}: {
		kind: 'blocked_spaces' | 'blocked_scopes' | 'error';
		host: string | null;
		message?: string;
		busy?: boolean;
		error?: string;
		onSignOut: () => void;
		onUpgrade: () => void;
		onRetry: () => void;
	} = $props();

	const hostNote = $derived(host ? ` (${host})` : '');
	const safeMessage = $derived.by(() => {
		const trimmed = message?.trim();
		if (!trimmed) {
			return 'We could not finish setting up Catbird Chat. Check your connection and try again.';
		}
		return containsRawTechnicalDetails(trimmed) ? presentOnboardingError(trimmed).message : trimmed;
	});
	const safeError = $derived.by(() => {
		const trimmed = error?.trim();
		if (!trimmed) return '';
		return containsRawTechnicalDetails(trimmed) ? presentOnboardingError(trimmed).message : trimmed;
	});
</script>

<div class="wl-step wl-rise">
	{#if kind === 'blocked_spaces'}
		<div class="wl-head">
			<h1 class="wl-title" tabindex="-1" data-step-heading>
				Your Bluesky server can't store encrypted backups yet
			</h1>
			<p class="wl-lede">
				Catbird Chat stores your encrypted backup on your Bluesky account's server. Yours{hostNote}
				doesn't support encrypted backups yet. Once it does, sign in again and you're good to go.
			</p>
		</div>
		<div class="wl-actions">
			<button type="button" class="catmos-btn-primary" disabled={busy} onclick={onRetry}>
				<Icon name="refresh" size={16} />
				{busy ? 'Checking…' : 'Check again'}
			</button>
			<button type="button" class="catmos-btn-secondary" onclick={onSignOut}>
				<Icon name="log-out" size={16} /> Sign out
			</button>
		</div>
	{:else if kind === 'blocked_scopes'}
		<div class="wl-head">
			<h1 class="wl-title" tabindex="-1" data-step-heading>One more permission</h1>
			<p class="wl-lede">
				Catbird Chat needs permission to keep your encrypted backup in your Bluesky account.
			</p>
		</div>
		<div class="wl-actions">
			<button type="button" class="catmos-btn-primary" disabled={busy} onclick={onUpgrade}>
				<Icon name="external-link" size={16} />
				{busy ? 'Opening Bluesky…' : 'Continue to Bluesky'}
			</button>
			<button type="button" class="catmos-btn-ghost" onclick={onSignOut}>Sign out</button>
		</div>
	{:else}
		<div class="wl-head">
			<h1 class="wl-title" tabindex="-1" data-step-heading>Setup hit a snag</h1>
			<p class="wl-lede">
				{safeMessage}
			</p>
		</div>
		<div class="wl-actions">
			<button type="button" class="catmos-btn-primary" disabled={busy} onclick={onRetry}>
				<Icon name="refresh" size={16} />
				{busy ? 'Trying again…' : 'Retry'}
			</button>
			<button type="button" class="catmos-btn-ghost" onclick={onSignOut}>Sign out</button>
		</div>
	{/if}
	<div role="status" aria-live="polite">
		{#if safeError}<p class="wl-error"><span>{safeError}</span></p>{/if}
	</div>
</div>
