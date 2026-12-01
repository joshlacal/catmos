<script lang="ts">
	import FollowsOnChat from '#lib/components/FollowsOnChat.svelte';

	let { did, onNext }: { did: string; onNext: () => void } = $props();
</script>

<div class="wl-step wl-rise">
	<div class="wl-head">
		<h1 class="wl-title" tabindex="-1" data-step-heading>
			Your Bluesky follows are your contacts
		</h1>
		<p class="wl-lede">
			No phone number, no new address book. Anyone you follow on Bluesky can be a chat away.
		</p>
	</div>
	<FollowsOnChat {did} variant="onboarding" />
	<div class="wl-actions">
		<button type="button" class="catmos-btn-primary" onclick={onNext}>Continue</button>
	</div>
</div>
