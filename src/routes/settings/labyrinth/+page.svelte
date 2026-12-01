<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';

	// The backup settings moved to /settings/backup.
	onMount(() => {
		void goto('/settings/backup', { replace: true });
	});
</script>

<p class="redirect">Taking you to your encrypted backup…</p>
