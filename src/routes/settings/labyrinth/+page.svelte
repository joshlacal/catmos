<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';

	// Backup settings live inside the Settings modal; /settings/backup opens it on the Backup tab.
	onMount(() => {
		void goto('/settings/backup', { replaceState: true });
	});
</script>

<svelte:head>
	<title>Encrypted backup · Catbird Chat</title>
</svelte:head>

<p class="redirect">Taking you to your encrypted backup…</p>
