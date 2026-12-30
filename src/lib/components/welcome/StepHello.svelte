<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';

	let {
		name,
		busy,
		needsRestore = false,
		localStateWasReset = false,
		onNext,
		onSignOut
	}: {
		name: string;
		busy: boolean;
		needsRestore?: boolean;
		localStateWasReset?: boolean;
		onNext: () => void;
		onSignOut?: () => void;
	} = $props();
</script>

<div class="wl-step wl-rise">
	<div class="wl-head">
		{#if needsRestore}
			<h1 class="wl-title" tabindex="-1" data-step-heading>Welcome back, {name}</h1>
			<p class="wl-lede">
				We found an existing encrypted backup for your account. Next, we'll help you unlock your
				chat history on this device.
			</p>
		{:else}
			<h1 class="wl-title" tabindex="-1" data-step-heading>Hi, {name}!</h1>
			<p class="wl-lede">
				You're in. Catbird Chat is private messaging for the people you follow on Bluesky.
			</p>
		{/if}
	</div>
	{#if localStateWasReset}
		<div class="wl-notice" role="status" data-testid="local-reset-notice">
			<Icon name="refresh" size={16} />
			<div class="wl-notice-body">
				<strong>Local chat storage was cleared for an upgrade</strong>
				<span>
					This browser cleared older local chat data to switch to a newer encryption format. If you
					have an encrypted backup, you can restore your chat history in the next step, or continue
					cleanly with a fresh device.
				</span>
			</div>
		</div>
	{/if}
	<div class="wl-progress" role="status" aria-live="polite">
		{#if busy}
			<progress class="catmos-progress" aria-label="Setting up encryption"></progress>
			<span>Setting up encryption on this device…</span>
		{:else}
			<Icon name="shield-filled" size={16} class="wl-ready-shield" />
			<span>Encryption is ready on this device.</span>
		{/if}
	</div>
	<div class="wl-actions">
		<button type="button" class="catmos-btn-primary" disabled={busy} onclick={onNext}>
			{busy ? 'Setting up…' : needsRestore ? 'Continue to restore' : 'Get started'}
		</button>
		{#if onSignOut}
			<button type="button" class="catmos-btn-ghost" onclick={onSignOut}>Sign out</button>
		{/if}
	</div>
</div>
