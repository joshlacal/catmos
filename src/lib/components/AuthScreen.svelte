<script lang="ts">
	import { onDestroy } from 'svelte';
	import BrandMark from '#lib/components/BrandMark.svelte';
	import CopyablePayloadBar from '#lib/components/CopyablePayloadBar.svelte';
	import Icon from '#lib/components/Icon.svelte';
	import QrCodeSvg from '#lib/components/QrCodeSvg.svelte';
	import { auth, validateLoginIdentifier } from '#lib/stores/auth.ts';
	import { preferences, setScheme, type ThemeScheme } from '#lib/stores/preferences.ts';
	import { announce } from '#lib/utils/announcer.ts';
	import { focusAfterTick, useAutoFocus } from '#lib/utils/focus.ts';
	import {
		qrRendezvousCancelLogin,
		qrRendezvousPollLogin,
		qrRendezvousStartLogin,
		type QrRendezvousStartView
	} from '#lib/wasm.ts';

	let identifier = $state('');
	let validationError = $state<string | null>(null);
	let inputEl = $state<HTMLInputElement | null>(null);
	let qrTriggerBtn = $state<HTMLButtonElement | null>(null);
	let prevWaitingForOAuth = false;

	let qrMode = $state(false);
	let qrLoading = $state(false);
	let qrError = $state<string | null>(null);
	let qrStart = $state<QrRendezvousStartView | null>(null);
	let qrCheckCode = $state<string | null>(null);
	let qrStatusNote = $state<string | null>(null);
	let qrPollTimer: ReturnType<typeof setInterval> | null = null;

	function stopQrPolling() {
		if (qrPollTimer !== null) {
			clearInterval(qrPollTimer);
			qrPollTimer = null;
		}
	}

	async function startQrLogin() {
		stopQrPolling();
		qrMode = true;
		qrLoading = true;
		qrError = null;
		qrStart = null;
		qrCheckCode = null;
		qrStatusNote = null;
		announce('Preparing secure QR sign-in.');
		try {
			const started = await qrRendezvousStartLogin();
			qrStart = started;
			announce(
				'QR sign-in code is ready. Scan it on an existing device or copy the QR payload below.'
			);
			qrPollTimer = setInterval(() => {
				void pollQrOnce();
			}, 1500);
		} catch (err) {
			qrError = err instanceof Error ? err.message : String(err);
		} finally {
			qrLoading = false;
		}
	}

	async function pollQrOnce() {
		if (!qrMode || !qrStart) return;
		try {
			const res = await qrRendezvousPollLogin();
			if (res.stage === 'check_code' && res.checkCode) {
				const isNewCode = qrCheckCode !== res.checkCode;
				qrCheckCode = res.checkCode;
				qrStatusNote = 'Confirm this 2-digit security code on your existing device to continue.';
				if (isNewCode) {
					announce(
						`Security check code ${res.checkCode}. Confirm this 2-digit code on your existing device.`,
						'assertive'
					);
				}
			} else if (res.stage === 'oauth_required' || res.stage === 'completed') {
				const requestedJkt = qrStart?.jkt ?? null;
				stopQrPolling();
				qrMode = false;
				qrStatusNote = null;
				if (res.did) {
					identifier = res.did;
					await auth.startLogin(res.did, {
						qrHandoff: res.appHandoff ?? null,
						qrRequestedJkt: requestedJkt
					});
				}
			} else if (res.stage === 'expired') {
				stopQrPolling();
				qrError = 'This QR code expired. Generate a new code or sign in with your Bluesky handle.';
			}
		} catch (err) {
			stopQrPolling();
			qrError = err instanceof Error ? err.message : String(err);
		}
	}

	async function cancelQrLogin() {
		stopQrPolling();
		qrMode = false;
		qrStart = null;
		qrCheckCode = null;
		qrError = null;
		qrStatusNote = null;
		announce('Cancelled QR sign-in.');
		void focusAfterTick(() => qrTriggerBtn ?? inputEl);
		await qrRendezvousCancelLogin().catch(() => {});
	}

	onDestroy(() => {
		stopQrPolling();
		if (qrMode) {
			void qrRendezvousCancelLogin().catch(() => {});
		}
	});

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
		void focusAfterTick(() => inputEl);
	}

	$effect(() => {
		const waiting = $auth.waitingForOAuth;
		if (prevWaitingForOAuth && !waiting) {
			void focusAfterTick(() => inputEl);
		}
		prevWaitingForOAuth = waiting;
	});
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
						End-to-end encrypted messaging. Sign in with your handle — no phone number needed.
					</p>
				</div>

				{#if qrMode}
					<div
						class="qr-login-panel"
						role="region"
						aria-label="Sign in with QR code"
						data-testid="auth-qr-login-panel"
					>
						{#if !qrLoading && qrCheckCode}
							<p class="qr-check-label">Security check code</p>
							<p class="qr-check-code" data-testid="auth-qr-check-code" aria-live="assertive">
								{qrCheckCode}
							</p>
						{:else if !qrLoading && qrStart}
							<QrCodeSvg
								value={qrStart.qrJson}
								size={204}
								label="Scan to sign in to Catbird Chat"
							/>
						{/if}

						<div class="qr-status-region" role="status" aria-live="polite" aria-atomic="true">
							{#if qrLoading}
								<progress class="catmos-progress waiting-progress" aria-label="Preparing QR code"
								></progress>
								<p class="waiting-text">Preparing secure QR sign-in…</p>
							{:else if qrCheckCode}
								<p class="waiting-text">
									{qrStatusNote ??
										'Enter this 2-digit code on your existing Catbird device to confirm sign-in.'}
								</p>
							{:else if qrStart}
								<p class="waiting-text">
									Open Catbird on a device you already use → Settings → Devices → Approve another
									device, and scan this QR code.
								</p>
							{/if}
						</div>

						{#if !qrLoading && !qrCheckCode && qrStart}
							<CopyablePayloadBar
								value={qrStart.qrJson}
								label="QR sign-in payload (no camera)"
								subjectLabel="QR payload"
								testId="auth-qr-payload"
							/>
						{/if}

						{#if qrError}
							<div class="auth-error-block" role="alert">
								<div class="auth-error-row">
									<Icon name="shield-alert" size={18} />
									<p class="auth-error-text">{qrError}</p>
								</div>
								<button
									type="button"
									class="catmos-btn-secondary full-width"
									onclick={startQrLogin}
								>
									Generate new QR code
								</button>
							</div>
						{/if}

						<button
							type="button"
							class="catmos-btn-ghost full-width"
							use:useAutoFocus
							onclick={cancelQrLogin}
						>
							Use Bluesky handle instead
						</button>
					</div>
				{:else if $auth.waitingForOAuth}
					<div class="oauth-waiting" role="status" aria-live="polite">
						<progress class="catmos-progress waiting-progress" aria-label="Signing in"></progress>
						<p class="waiting-text">Finish signing in using the browser window that opened.</p>
						<button
							type="button"
							class="catmos-btn-secondary full-width"
							use:useAutoFocus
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
								{#if $auth.restoreFailed}
									<button
										type="button"
										class="catmos-btn-secondary full-width"
										disabled={$auth.loading}
										onclick={handleRestore}
									>
										Try restoring previous session
									</button>
								{/if}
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
						<button
							bind:this={qrTriggerBtn}
							type="button"
							class="catmos-btn-secondary full-width qr-trigger-btn"
							data-testid="auth-qr-login-btn"
							disabled={$auth.loading}
							onclick={startQrLogin}
						>
							<Icon name="qr-code" size={16} />
							<span>Sign in with QR code</span>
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
		align-items: safe center;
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
		border: 1px solid var(--border-input);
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
		outline: 2px solid transparent;
		outline-offset: 2px;
	}

	@media (forced-colors: active) {
		.handle-input:focus {
			outline: 2px solid Highlight;
			outline-offset: 2px;
		}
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

	.qr-trigger-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: var(--space-2);
	}

	.qr-login-panel {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-3);
		text-align: center;
	}

	.qr-status-region {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: var(--space-2);
	}

	.qr-check-label {
		font-size: var(--text-xs);
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.08em;
		color: var(--text-secondary);
	}

	.qr-check-code {
		margin: 0;
		padding: var(--space-3) var(--space-6);
		font-family: var(--font-mono);
		font-size: 2.75rem;
		font-weight: 800;
		letter-spacing: 0.25em;
		color: var(--text-primary);
		background: var(--bg-app);
		border: 2px solid var(--accent);
		border-radius: var(--radius-lg);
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
