<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/state';
	import Icon from '#lib/components/Icon.svelte';
	import { claimChunkReload, reloadTarget } from '#lib/chunk-reload.ts';
	import { settleChatEnrollmentFlights } from '#lib/wasm.ts';

	// Unloading mid-enrollment (it starts right after sign-in) can leave the
	// device marked enrolled but unregistered, so let it settle first.
	const ENROLLMENT_SETTLE_MS = 15_000;

	const isNotFound = $derived(page.status === 404);
	let reloading = $state(false);

	async function reload() {
		if (reloading) return;
		reloading = true;
		await settleChatEnrollmentFlights(ENROLLMENT_SETTLE_MS);
		if (reloadTarget(window.location.pathname) === '/') {
			window.location.replace('/');
		} else {
			window.location.reload();
		}
	}

	$effect(() => {
		const message = page.error?.message;
		let storage: Storage | undefined;
		try {
			storage = typeof sessionStorage === 'undefined' ? undefined : sessionStorage;
		} catch {
			storage = undefined; // site data blocked
		}
		if (claimChunkReload(message, storage)) untrack(() => void reload());
	});
</script>

<svelte:head>
	<title>{isNotFound ? 'Page not found' : 'Something went wrong'} · Catbird Chat</title>
</svelte:head>

<main id="main-thread" tabindex="-1" class="error-shell">
	<section class="error-card" role="alert">
		<span class="error-icon squircle" aria-hidden="true">
			<Icon name={isNotFound ? 'shield-alert' : 'refresh'} size={24} />
		</span>
		<h1 class="error-heading">
			{isNotFound ? 'Page not found' : reloading ? 'Reloading…' : 'Something went wrong'}
		</h1>
		{#if !reloading}
			<p class="error-body">
				{isNotFound
					? 'This page does not exist.'
					: 'Catbird Chat hit an unexpected error. Reloading usually fixes it.'}
			</p>
			{#if page.error?.message && !isNotFound}
				<p class="error-detail">{page.status}: {page.error.message}</p>
			{/if}
			<div class="error-actions">
				{#if !isNotFound}
					<button type="button" class="catmos-btn-primary error-button" onclick={reload}>
						Reload
					</button>
				{/if}
				<a class="catmos-btn-secondary error-button" href="/">Go to Catbird Chat</a>
			</div>
		{:else}
			<div class="error-actions">
				<a class="catmos-btn-secondary error-button" href="/">Go to Catbird Chat</a>
			</div>
		{/if}
	</section>
</main>

<style>
	.error-shell {
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		align-items: safe center;
		justify-content: center;
		padding: var(--space-6) var(--space-4);
		background: var(--bg-app);
		color: var(--text-primary);
	}

	.error-card {
		inline-size: 100%;
		max-inline-size: 25rem;
		padding: var(--space-8) var(--space-6);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-md);
		text-align: center;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-3);
	}

	.error-icon {
		inline-size: 3.25rem;
		block-size: 3.25rem;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		background: var(--danger-bg);
		color: var(--danger-text);
		margin-block-end: var(--space-1);
	}

	.error-heading {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		text-wrap: balance;
	}

	.error-body {
		font-size: var(--text-sm);
		line-height: 1.48;
		color: var(--text-secondary);
		max-inline-size: 38ch;
	}

	.error-detail {
		font-size: var(--text-sm);
		line-height: 1.48;
		color: var(--text-secondary);
		word-break: break-word;
		max-inline-size: 40ch;
	}

	.error-actions {
		margin-block-start: var(--space-2);
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.error-button {
		inline-size: 100%;
		min-block-size: 2.75rem;
	}
</style>
