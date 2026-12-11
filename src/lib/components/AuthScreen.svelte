<script lang="ts">
	import BrandMark from '#lib/components/BrandMark.svelte';
	import Icon from '#lib/components/Icon.svelte';
	import { auth, validateLoginIdentifier } from '#lib/stores/auth.ts';
	import { preferences, setScheme, type ThemeScheme } from '#lib/stores/preferences.ts';

	let identifier = $state('');
	let validationError = $state<string | null>(null);
	let inputEl = $state<HTMLInputElement | null>(null);

	const schemeOptions: readonly { value: ThemeScheme; label: string }[] = [
		{ value: 'system', label: 'System' },
		{ value: 'light', label: 'Light' },
		{ value: 'dim', label: 'Dim' },
		{ value: 'black', label: 'Black' }
	];

	function handleInput() {
		if (validationError) {
			validationError = null;
		}
		if ($auth.error) {
			auth.clearError();
		}
	}

	async function handleSubmit(event: SubmitEvent) {
		event.preventDefault();
		if ($auth.loading) return;

		const result = validateLoginIdentifier(identifier);
		if (!result.ok) {
			validationError = result.error;
			inputEl?.focus();
			return;
		}

		validationError = null;
		await auth.startLogin(result.identifier);
	}

	async function handleRestore() {
		if ($auth.loading) return;
		validationError = null;
		try {
			await auth.tryRestore();
		} catch {
			// Error surfaced via $auth.error
		}
	}

	function handleCancelWaiting() {
		validationError = null;
		void auth.cancelLogin();
	}
</script>

<main id="main-thread" tabindex="-1" class="auth-workspace">
	<header class="auth-topbar">
		<fieldset class="catmos-segmented theme-switcher">
			<legend class="visually-hidden">Appearance</legend>
			{#each schemeOptions as option (option.value)}
				<label>
					<input
						type="radio"
						name="auth-theme-scheme"
						value={option.value}
						checked={$preferences.scheme === option.value}
						onchange={() => setScheme(option.value)}
					/>
					<span>{option.label}</span>
				</label>
			{/each}
		</fieldset>
	</header>

	<div class="auth-center">
		<div class="auth-stack">
			<section class="auth-panel" aria-labelledby="auth-heading">
				<div class="hero">
					<div class="hero-bird">
						<BrandMark size={72} tile />
					</div>
					<p class="brand-wordmark">Catbird Chat</p>
					<h1 id="auth-heading" class="auth-heading">Private messages on Bluesky</h1>
					<p class="auth-subtitle">
						End-to-end encrypted with MLS. Sign in with your handle — no phone number needed.
					</p>
				</div>

				{#if $auth.waitingForOAuth}
					<div class="oauth-waiting" role="status" aria-live="polite">
						<progress class="catmos-progress waiting-progress" aria-label="Signing in"></progress>
						<p class="waiting-text">Finish signing in using the browser window that opened.</p>
						<button
							type="button"
							class="catmos-btn-secondary full-width"
							onclick={handleCancelWaiting}
						>
							Cancel
						</button>
					</div>
				{:else}
					<form class="auth-form" onsubmit={handleSubmit} novalidate>
						<div class="field-group">
							<label class="field-label" for="login-handle">Bluesky handle</label>
							<input
								bind:this={inputEl}
								id="login-handle"
								name="username"
								type="text"
								class="handle-input"
								autocomplete="username"
								autocorrect="off"
								autocapitalize="none"
								spellcheck="false"
								enterkeyhint="go"
								required
								placeholder="alice.bsky.social"
								bind:value={identifier}
								oninput={handleInput}
								aria-invalid={validationError ? 'true' : 'false'}
								aria-describedby={validationError ? 'login-handle-error' : undefined}
							/>
							{#if validationError}
								<p id="login-handle-error" class="field-error" role="alert">
									<Icon name="alert-triangle" size={16} />
									<span>{validationError}</span>
								</p>
							{/if}
						</div>

						{#if $auth.error}
							<div class="auth-error-block" role="alert">
								<div class="auth-error-row">
									<Icon name="shield-alert" size={18} />
									<p class="auth-error-text">{$auth.error}</p>
								</div>
								<button
									type="button"
									class="catmos-btn-secondary full-width"
									disabled={$auth.loading}
									onclick={handleRestore}
								>
									Try restoring previous session
								</button>
							</div>
						{/if}

						<button
							type="submit"
							class="catmos-btn-primary submit-btn full-width"
							disabled={$auth.loading}
						>
							{#if $auth.loading}
								<progress class="catmos-progress btn-progress" aria-hidden="true"></progress>
								<span>Signing in...</span>
							{:else}
								<span>Continue with Bluesky</span>
							{/if}
						</button>
						<a class="catmos-btn-secondary full-width" href="/join">Join with an invite link</a>
					</form>
				{/if}
			</section>

			<p class="auth-footnote">
				<Icon name="shield-filled" size={14} class="footnote-shield" />
				<span>End-to-end encrypted · Backups stored in your Bluesky account</span>
			</p>
		</div>
	</div>
</main>

<style>
	.auth-workspace {
		flex: 1;
		min-block-size: 100dvh;
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		padding: max(var(--space-4), env(safe-area-inset-top, 0px)) var(--space-5)
			max(var(--space-6), env(safe-area-inset-bottom, 0px));
		background: var(--bg-app);
		overflow-y: auto;
	}

	.auth-topbar {
		display: flex;
		justify-content: flex-end;
		inline-size: 100%;
		flex-shrink: 0;
	}

	.theme-switcher {
		inline-size: auto;
	}

	.theme-switcher :global(label) {
		min-block-size: max(1.875rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-xs);
	}

	.auth-center {
		flex: 1;
		display: flex;
		align-items: center;
		justify-content: center;
		padding-block: var(--space-6);
	}

	.auth-stack {
		inline-size: 100%;
		max-inline-size: 25rem;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-4);
	}

	.auth-panel {
		inline-size: 100%;
		display: flex;
		flex-direction: column;
		gap: var(--space-6);
		padding: var(--space-8) var(--space-6) var(--space-6);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-xl);
		box-shadow: var(--shadow-md);
	}

	.hero {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
		text-align: center;
	}

	.hero-bird {
		margin-block-end: var(--space-1);
	}

	.brand-wordmark {
		font-family: var(--font-display);
		font-size: 0.9375rem;
		font-weight: 750;
		font-variation-settings:
			'wdth' 115,
			'wght' 750;
		letter-spacing: -0.01em;
		line-height: 1;
		color: var(--text-secondary);
	}

	.auth-heading {
		font-family: var(--font-display);
		font-size: 1.5rem;
		font-weight: 750;
		letter-spacing: -0.025em;
		line-height: 1.2;
		color: var(--text-primary);
		text-wrap: balance;
		margin-block-start: var(--space-1);
	}

	.auth-subtitle {
		font-size: var(--text-sm);
		line-height: 1.5;
		color: var(--text-secondary);
		max-inline-size: 34ch;
		text-wrap: pretty;
	}

	.auth-footnote {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
		font-size: var(--text-xs);
		color: var(--text-muted);
		text-align: center;
	}

	.auth-footnote :global(.footnote-shield) {
		color: var(--shield);
		flex-shrink: 0;
	}

	.auth-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.field-group {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.field-label {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.handle-input {
		inline-size: 100%;
		min-block-size: 2.75rem;
		padding: var(--space-2) var(--space-3);
		background: var(--bg-input);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		color: var(--text-primary);
		font-size: var(--text-body);
		line-height: 1.4;
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out),
			background-color var(--dur-fast) var(--ease-out);
	}

	.handle-input::placeholder {
		color: var(--text-muted);
	}

	.handle-input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: none;
	}

	.handle-input[aria-invalid='true'] {
		border-color: var(--danger-text);
	}

	.field-error {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		font-size: var(--text-sm);
		line-height: 1.4;
		color: var(--danger-text);
	}

	.auth-error-block {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 35%, transparent);
	}

	.auth-error-row {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		color: var(--danger-text);
	}

	.auth-error-text {
		font-size: var(--text-sm);
		line-height: 1.42;
		color: var(--danger-text);
		word-break: break-word;
	}

	.submit-btn {
		min-block-size: 2.875rem;
		font-size: var(--text-body);
	}

	.full-width {
		inline-size: 100%;
	}

	.btn-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}

	.oauth-waiting {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-4);
		padding-block: var(--space-3);
		text-align: center;
	}

	.waiting-progress {
		inline-size: 1.75rem;
		block-size: 1.75rem;
	}

	.waiting-text {
		font-size: var(--text-body);
		color: var(--text-primary);
		line-height: 1.45;
		max-inline-size: 32ch;
	}

	@media (max-width: 480px) {
		.auth-topbar {
			justify-content: center;
		}

		.auth-panel {
			padding: var(--space-6) var(--space-5);
		}
	}
</style>
