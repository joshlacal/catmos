<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';

	// The backup settings moved to /settings/backup.
	onMount(() => {
		void goto('/settings/backup', { replaceState: true });
	});
</script>

<p class="redirect">Taking you to your encrypted backup…</p>
