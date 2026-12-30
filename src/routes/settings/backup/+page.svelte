<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { signedInPageGate } from '#lib/auth-gate.ts';
	import { auth, authRestoreSettled } from '#lib/stores/auth.ts';
	import { openSettings } from '#lib/stores/ui.ts';
	import { tryNormalizeAccountDid } from '#lib/did.ts';

	const activeDid = $derived($auth.user?.did ? tryNormalizeAccountDid($auth.user.did) : null);
	const gate = $derived(
		signedInPageGate({
			hasUser: Boolean(activeDid),
			loading: $auth.loading,
			waitingForOAuth: $auth.waitingForOAuth,
			error: $auth.error,
			restoreSettled: $authRestoreSettled
		})
	);
	let redirected = $state(false);

	onMount(async () => {
		if (!activeDid && !$auth.loading && !$authRestoreSettled) {
			await auth.tryRestore();
		}
	});

	$effect(() => {
		if (redirected || gate === 'restoring') return;
		if (gate === 'signed_in') {
			redirected = true;
			openSettings('backup');
			void goto('/', { replaceState: true });
			return;
		}
		redirected = true;
		void goto('/', { replaceState: true });
	});
</script>

<svelte:head>
	<title>Encrypted backup · Catbird Chat</title>
</svelte:head>

<div class="redirect-shell" role="status" aria-live="polite">
	<progress class="catmos-progress" aria-label="Opening backup settings"></progress>
	<p class="redirect-copy">Opening backup settings…</p>
</div>

<style>
	.redirect-shell {
		min-block-size: 100%;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--space-3);
		padding: var(--space-6);
		background: var(--bg-app);
	}

	.redirect-copy {
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}
</style>
