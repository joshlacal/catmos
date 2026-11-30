<script lang="ts">
	let {
		name,
		busy,
		onNext
	}: { name: string; busy: boolean; onNext: () => void } = $props();
</script>

<div class="wl-step wl-rise">
	<div class="wl-head">
		<h1 class="wl-title" tabindex="-1" data-step-heading>Hi, {name}!</h1>
		<p class="wl-lede">
			You're in. Catbird Chat is private messaging for the people you follow on Bluesky.
		</p>
	</div>
	<div class="wl-progress" role="status" aria-live="polite">
		{#if busy}
			<progress class="catmos-progress" aria-label="Setting up encryption"></progress>
			<span>Setting up encryption on this device…</span>
		{:else}
			<span>Encryption is ready on this device.</span>
		{/if}
	</div>
	<div class="wl-actions">
		<button type="button" class="catmos-btn-primary" disabled={busy} onclick={onNext}>
			{busy ? 'Setting up…' : 'Get started'}
		</button>
	</div>
</div>
