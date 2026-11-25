<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { auth } from '$lib/stores/auth';
	import { resetCleanStorage } from '$lib/wasm';

	let phase = $state<'loading' | 'error'>('loading');
	let errorMessage = $state('');
	let isStorageError = $state(false);
	let resetting = $state(false);

	function formatOAuthError(code: string, description: string | null): string {
		const trimmedDesc = description?.trim();
		if (trimmedDesc) return trimmedDesc;
		if (code === 'access_denied') {
			return 'Sign-in was cancelled before authorization completed.';
		}
		return `Sign-in failed (${code}).`;
	}

	function looksLikeCleanStorageError(message: string): boolean {
		const lower = message.toLowerCase();
		return (
			lower.includes('clean storage') ||
			lower.includes('explicit reset required') ||
			lower.includes('initialization record')
		);
	}

	async function handleResetStorage() {
		if (resetting) return;
		resetting = true;
		try {
			await resetCleanStorage();
			await goto('/', { replaceState: true });
		} catch (e) {
			errorMessage = e instanceof Error ? e.message : String(e);
			resetting = false;
		}
	}

	onMount(async () => {
		const params = $page.url.searchParams;
		const oauthError = params.get('error');
		const oauthDescription = params.get('error_description');

		if (oauthError) {
			phase = 'error';
			errorMessage = formatOAuthError(oauthError, oauthDescription);
			return;
		}

		const sessionId = params.get('session_id');
		if (!sessionId) {
			phase = 'error';
			errorMessage = 'The sign-in callback is missing a session token. Return to sign in and try again.';
			return;
		}

		try {
			await auth.completeOAuthCallback(sessionId);
			await goto('/', { replaceState: true });
		} catch (e) {
			const msg = e instanceof Error ? e.message : String(e);
			phase = 'error';
			errorMessage = msg || 'Could not complete sign in.';
			isStorageError = looksLikeCleanStorageError(errorMessage);
		}
	});
</script>

<svelte:head>
	<title>Completing sign in · Catmos</title>
</svelte:head>

<main class="callback-shell">
	<section class="callback-card" aria-live="polite">
		{#if phase === 'loading'}
			<div class="callback-loading">
				<progress class="callback-progress" aria-label="Completing sign in"></progress>
				<h1 class="callback-heading">Completing sign in</h1>
				<p class="callback-body">Setting up your encrypted session on this device.</p>
			</div>
		{:else}
			<div class="callback-error" role="alert">
				<h1 class="callback-heading">Could not sign in</h1>
				<p class="callback-message">{errorMessage}</p>
				<div class="callback-actions">
					<a class="callback-primary-link" href="/">Back to sign in</a>
					{#if isStorageError}
						<button
							type="button"
							class="callback-secondary-btn"
							disabled={resetting}
							onclick={handleResetStorage}
						>
							{resetting ? 'Resetting local storage...' : 'Reset local storage'}
						</button>
					{/if}
				</div>
			</div>
		{/if}
	</section>
</main>

<style>
	.callback-shell {
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		align-items: center;
		justify-content: center;
		padding: 1.5rem;
		background: var(--bg-app, #111318);
		color: var(--text-primary, #e6e6ec);
		font-family: var(--font-sans, system-ui, sans-serif);
	}

	.callback-card {
		inline-size: 100%;
		max-inline-size: 25rem;
		padding: 2rem;
		background: var(--bg-surface, #1d1f26);
		border: 1px solid var(--border, rgba(255, 255, 255, 0.1));
		border-radius: var(--radius-lg, 20px);
		text-align: center;
	}

	.callback-loading,
	.callback-error {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 0.75rem;
	}

	.callback-progress {
		inline-size: 10rem;
		block-size: 0.375rem;
		border-radius: var(--radius-full, 9999px);
		accent-color: var(--accent-fill, #005eff);
	}

	.callback-heading {
		margin: 0;
		font-size: var(--text-heading, 1.0625rem);
		font-weight: 650;
		line-height: 1.3;
		color: var(--text-primary, #e6e6ec);
	}

	.callback-body {
		margin: 0;
		font-size: var(--text-sm, 0.8125rem);
		line-height: 1.45;
		color: var(--text-secondary, #a8a8b0);
		max-inline-size: 38ch;
	}

	.callback-message {
		margin: 0;
		font-size: var(--text-body, 0.9375rem);
		line-height: 1.48;
		color: var(--danger-text, #ff6b63);
		word-break: break-word;
		max-inline-size: 40ch;
	}

	.callback-actions {
		margin-block-start: 0.75rem;
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		gap: 0.625rem;
	}

	.callback-primary-link {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: 2.75rem;
		padding: 0.625rem 1.25rem;
		border-radius: var(--radius-sm, 10px);
		background: var(--accent-fill, #005eff);
		color: var(--text-on-accent, #ffffff);
		font-size: var(--text-body, 0.9375rem);
		font-weight: 600;
		text-decoration: none;
		transition: background-color 150ms cubic-bezier(0.22, 1, 0.36, 1);
	}

	.callback-primary-link:hover {
		text-decoration: none;
		background: var(--accent-fill-hover, #004fd6);
	}

	.callback-primary-link:focus-visible,
	.callback-secondary-btn:focus-visible {
		outline: 2px solid var(--focus-ring, #5192ff);
		outline-offset: 2px;
	}

	.callback-secondary-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-block-size: 2.75rem;
		padding: 0.625rem 1.25rem;
		border-radius: var(--radius-sm, 10px);
		border: 1px solid var(--border-strong, rgba(255, 255, 255, 0.22));
		background: transparent;
		color: var(--text-primary, #e6e6ec);
		font-size: var(--text-sm, 0.8125rem);
		font-weight: 600;
		cursor: pointer;
		transition: background-color 150ms cubic-bezier(0.22, 1, 0.36, 1),
			border-color 150ms cubic-bezier(0.22, 1, 0.36, 1);
	}

	.callback-secondary-btn:hover:not(:disabled) {
		background: var(--bg-hover, rgba(255, 255, 255, 0.06));
	}

	.callback-secondary-btn:disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}
</style>
