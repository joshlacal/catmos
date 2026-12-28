<script lang="ts">
	/**
	 * Layer 3 MLS quarantine banner.
	 * Shown above the message stream when a conversation is paused due to
	 * unverified commits or framing failures.
	 */
	import { confirmManualReset, getRuntimeCapabilities, type QuarantineState } from '#lib/wasm.ts';
	import { describeInspectorError } from '#lib/chat-errors.ts';
	import {
		buildQuarantineDiagnosticsText,
		quarantineReasonCopy,
		resolveQuarantineParticipants
	} from '#lib/stores/quarantine.ts';
	import { profiles } from '#lib/stores/profiles.ts';
	import { formatClockTime, formatSidebarTime } from '#lib/utils/time.ts';
	import {
		closeWithReset,
		useDialogLightDismiss,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import { announce, showToast } from '#lib/utils/announcer.ts';
	import Icon from './Icon.svelte';

	let {
		conversationId,
		state: stateProp,
		quarantineState: quarantineStateProp,
		onResetComplete
	}: {
		conversationId: string;
		state?: QuarantineState;
		quarantineState?: QuarantineState;
		onResetComplete?: () => void;
	} = $props();

	const quarantineState = $derived(stateProp ?? quarantineStateProp ?? null);
	const capabilities = $derived(getRuntimeCapabilities());

	let resetDialog = $state<HTMLDialogElement | null>(null);
	let resetting = $state(false);
	let resetError = $state<string | null>(null);
	let lastAnnouncedQuarantineKey = '';

	$effect(() => {
		if (!quarantineState) {
			lastAnnouncedQuarantineKey = '';
			return;
		}
		const key = `${conversationId}:${quarantineState.reasonTag}:${quarantineState.sinceMs}`;
		if (key !== lastAnnouncedQuarantineKey) {
			lastAnnouncedQuarantineKey = key;
			announce('Conversation paused. Some messages could not be verified.');
		}
	});

	$effect(() => {
		if (quarantineState && quarantineState.suspectedDids.length > 0) {
			profiles.resolveProfiles(quarantineState.suspectedDids);
		}
	});

	$effect(() => {
		// Reset modal state cleanly when switching conversations.
		void conversationId;
		resetError = null;
		if (resetDialog?.open && !resetting) {
			closeWithReset(resetDialog);
		}
	});

	const pausedSinceLabel = $derived.by(() => {
		if (!quarantineState) return '';
		const sidebar = formatSidebarTime(quarantineState.sinceMs);
		const clock = formatClockTime(quarantineState.sinceMs);
		if (!sidebar && !clock) return '';
		if (!sidebar) return clock;
		if (!clock || sidebar === clock) return `Today, ${clock}`;
		return `${sidebar}, ${clock}`;
	});

	const affectedParticipants = $derived(
		quarantineState
			? resolveQuarantineParticipants($profiles.cache, quarantineState.suspectedDids)
			: []
	);

	async function copyDiagnostics() {
		if (!quarantineState) return;
		const text = buildQuarantineDiagnosticsText(conversationId, quarantineState);
		try {
			if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
				await navigator.clipboard.writeText(text);
				showToast({ message: 'Diagnostics copied.', tone: 'success' });
				announce('Diagnostics copied to clipboard');
				return;
			}
			throw new Error('Clipboard unavailable');
		} catch {
			showToast({ message: 'Could not copy diagnostics.', tone: 'error' });
		}
	}

	function openResetDialog() {
		if (!capabilities.manualQuarantineReset) return;
		resetError = null;
		if (resetDialog && !resetDialog.open) {
			resetDialog.showModal();
		}
	}

	function cancelReset() {
		if (resetting) return;
		resetError = null;
		closeWithReset(resetDialog, 'cancel');
	}

	function handleDialogClose() {
		if (resetDialog) {
			resetDialog.returnValue = '';
		}
		if (!resetting) {
			resetError = null;
		}
	}

	async function confirmReset() {
		if (resetting || !capabilities.manualQuarantineReset) return;
		const targetConvoId = conversationId;
		resetting = true;
		resetError = null;
		announce('Resetting conversation...');
		try {
			await confirmManualReset(targetConvoId);
			closeWithReset(resetDialog, 'confirmed');
			onResetComplete?.();
			showToast({
				message: 'Conversation reset requested.',
				tone: 'success'
			});
		} catch (err) {
			resetError = describeInspectorError(
				err,
				'Could not reset this conversation.',
				'quarantine-manual-reset'
			).message;
			announce(`Reset failed: ${resetError}`, 'assertive');
		} finally {
			resetting = false;
		}
	}
</script>

{#if quarantineState}
	<section class="quarantine-banner" aria-label="Conversation paused notice">
		<div class="banner-header">
			<span class="banner-icon" aria-hidden="true">
				<Icon name="shield-alert" size={18} />
			</span>
			<div class="banner-copy">
				<p class="banner-title">Conversation paused</p>
				<p class="banner-subtitle">
					Some messages could not be verified, so messaging is paused to protect this chat.
					Resetting starts a fresh secure session while keeping your message history.
				</p>
			</div>
			{#if capabilities.manualQuarantineReset}
				<button type="button" class="reset-trigger" onclick={openResetDialog} disabled={resetting}>
					Reset conversation
				</button>
			{/if}
		</div>

		<details class="banner-details">
			<summary class="details-summary">
				<Icon name="chevron-right" size={14} class="details-chevron" />
				<span>What happened</span>
			</summary>
			<div class="details-body">
				<p class="reason-copy">{quarantineReasonCopy(quarantineState.reasonTag)}</p>
				<dl class="details-grid">
					{#if pausedSinceLabel}
						<dt>Paused since</dt>
						<dd class="tabular-nums">{pausedSinceLabel}</dd>
					{/if}
					<dt>Affected participants</dt>
					<dd>
						{#if affectedParticipants.length === 0}
							<span class="details-muted">
								No specific participant identified. This is usually caused by a temporary connection
								or app issue.
							</span>
						{:else}
							<ul class="suspected-list" role="list">
								{#each affectedParticipants as participant (participant.key)}
									<li class="suspected-item">
										<span class="suspected-name">{participant.name}</span>
										{#if participant.handle}
											<span class="suspected-handle">{participant.handle}</span>
										{/if}
									</li>
								{/each}
							</ul>
						{/if}
					</dd>
				</dl>

				<details class="diagnostics-details">
					<summary class="diagnostics-summary">
						<Icon name="chevron-right" size={13} class="details-chevron" />
						<span>Advanced diagnostics</span>
					</summary>
					<div class="diagnostics-body">
						<dl class="details-grid">
							<dt>Diagnostic tag</dt>
							<dd><code class="mono">{quarantineState.reasonTag}</code></dd>
							<dt>Device IDs</dt>
							<dd>
								{#if quarantineState.suspectedDids.length === 0}
									<span class="details-muted">None recorded</span>
								{:else}
									<ul class="suspected-list" role="list">
										{#each quarantineState.suspectedDids as did (did)}
											<li><code class="mono">{did}</code></li>
										{/each}
									</ul>
								{/if}
							</dd>
						</dl>
						<button type="button" class="copy-diagnostics-btn" onclick={copyDiagnostics}>
							<Icon name="copy" size={14} />
							<span>Copy diagnostics</span>
						</button>
					</div>
				</details>
			</div>
		</details>
	</section>
{/if}

<dialog
	bind:this={resetDialog}
	class="catmos-dialog reset-dialog"
	aria-labelledby="quarantine-reset-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleDialogClose}
>
	<div class="dialog-inner">
		<h1 id="quarantine-reset-title" class="dialog-title">Reset this conversation?</h1>
		<p class="dialog-description">
			Resetting starts a fresh secure session for everyone in this chat so messaging can resume.
			Your previous messages stay in your local history.
		</p>

		<div class="dialog-busy-region" role="status" aria-live="polite" aria-atomic="true">
			{#if resetting}
				<div class="dialog-busy">
					<progress class="catmos-progress" aria-label="Resetting conversation"></progress>
					<span>Resetting conversation...</span>
				</div>
			{/if}
		</div>

		{#if resetError}
			<div class="dialog-error" role="alert">
				<Icon name="alert-triangle" size={16} />
				<span>{resetError}</span>
			</div>
		{/if}

		<div class="dialog-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				use:useDialogSafeAutofocus
				disabled={resetting}
				onclick={cancelReset}
			>
				Cancel
			</button>
			<button type="button" class="catmos-btn-primary" disabled={resetting} onclick={confirmReset}>
				{resetting ? 'Resetting...' : 'Reset conversation'}
			</button>
		</div>
	</div>
</dialog>

<style>
	.quarantine-banner {
		background: var(--warning-bg);
		border-inline-start: 3px solid var(--warning-border);
		border-block-end: 1px solid var(--border);
		padding-block: var(--space-3);
		padding-inline: var(--space-4);
		color: var(--warning-text);
	}

	.banner-header {
		display: flex;
		align-items: flex-start;
		flex-wrap: wrap;
		gap: var(--space-3);
	}

	.banner-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		color: var(--warning-text);
		padding-block-start: 0.125rem;
		flex-shrink: 0;
	}

	.banner-copy {
		flex: 1 1 14rem;
		min-inline-size: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-fine);
	}

	.banner-title {
		font-size: var(--text-body);
		font-weight: 650;
		line-height: 1.3;
		color: var(--warning-text);
	}

	.banner-subtitle {
		font-size: var(--text-sm);
		line-height: 1.4;
		color: var(--text-primary);
		max-inline-size: 65ch;
	}

	.reset-trigger {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		min-block-size: max(2.25rem, var(--touch-min));
		padding-inline: var(--space-4);
		padding-block: var(--space-2);
		border-radius: var(--radius-full);
		background: var(--warning-btn-bg);
		color: var(--warning-btn-fg);
		font-size: var(--text-sm);
		font-weight: 600;
		line-height: 1.2;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			opacity var(--dur-fast) var(--ease-out);
	}

	.reset-trigger:hover:not(:disabled) {
		background: var(--warning-btn-hover);
	}

	.reset-trigger:disabled {
		opacity: 0.6;
		cursor: not-allowed;
	}

	.banner-details {
		margin-block-start: var(--space-2);
		padding-inline-start: calc(18px + var(--space-3));
	}

	.details-summary {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(1.75rem, var(--touch-min));
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--warning-text);
		cursor: pointer;
		list-style: none;
	}

	.details-summary::-webkit-details-marker {
		display: none;
	}

	.details-summary :global(.details-chevron) {
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.banner-details[open] > .details-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.details-summary:hover {
		text-decoration: underline;
	}

	.details-body {
		margin-block-start: var(--space-2);
		padding-block-start: var(--space-2);
		border-block-start: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		color: var(--text-primary);
		font-size: var(--text-sm);
	}

	.reason-copy {
		color: var(--text-primary);
		line-height: 1.45;
		max-inline-size: 65ch;
	}

	.details-grid {
		display: grid;
		grid-template-columns: max-content minmax(0, 1fr);
		gap: var(--space-1) var(--space-4);
	}

	.details-grid dt {
		font-weight: 600;
		color: var(--text-secondary);
	}

	.details-grid dd {
		min-inline-size: 0;
		color: var(--text-primary);
	}

	.details-muted {
		color: var(--text-secondary);
	}

	.suspected-list {
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.suspected-item {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: var(--space-2);
	}

	.suspected-name {
		font-weight: 600;
		color: var(--text-primary);
	}

	.suspected-handle {
		font-size: var(--text-xs);
		color: var(--text-secondary);
	}

	.diagnostics-details {
		margin-block-start: var(--space-1);
		padding-block-start: var(--space-2);
		border-block-start: 1px dashed var(--border);
	}

	.diagnostics-summary {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(1.75rem, var(--touch-min));
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		cursor: pointer;
		list-style: none;
	}

	.diagnostics-summary::-webkit-details-marker {
		display: none;
	}

	.diagnostics-summary :global(.details-chevron) {
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.diagnostics-details[open] > .diagnostics-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.diagnostics-summary:hover {
		color: var(--text-primary);
		text-decoration: underline;
	}

	.diagnostics-body {
		margin-block-start: var(--space-2);
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-2);
	}

	.copy-diagnostics-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		border-radius: var(--radius-sm);
		border: 1px solid var(--border-strong);
		background: var(--bg-surface);
		color: var(--text-primary);
		font-size: var(--text-xs);
		font-weight: 600;
	}

	.copy-diagnostics-btn:hover {
		background: var(--bg-hover);
	}

	.mono {
		font-family: var(--font-mono);
		font-size: var(--text-sm);
		word-break: break-all;
		color: var(--text-primary);
	}

	.reset-dialog {
		inline-size: min(28rem, calc(100vw - 2rem));
	}

	.dialog-inner {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding: var(--space-6);
	}

	.dialog-title {
		font-size: var(--text-heading);
		font-weight: 650;
		line-height: 1.3;
		letter-spacing: -0.015em;
		color: var(--text-primary);
	}

	.dialog-description {
		font-size: var(--text-body);
		line-height: 1.5;
		color: var(--text-secondary);
		max-inline-size: 65ch;
	}

	.dialog-busy-region:empty {
		display: contents;
	}

	.dialog-busy {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.dialog-error {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		padding: var(--space-3);
		border-radius: var(--radius-sm);
		background: var(--danger-bg);
		color: var(--danger-text);
		font-size: var(--text-sm);
		line-height: 1.4;
	}

	.dialog-actions {
		display: flex;
		justify-content: flex-end;
		flex-wrap: wrap;
		gap: var(--space-2);
		padding-block-start: var(--space-1);
	}

	@media (max-width: 600px) {
		.banner-details {
			padding-inline-start: 0;
		}

		.details-grid {
			grid-template-columns: 1fr;
		}

		.details-grid dt {
			margin-block-start: var(--space-1);
		}
	}

	@media (forced-colors: active) {
		.quarantine-banner {
			border: 1px solid CanvasText;
			border-inline-start-width: 4px;
		}

		.reset-trigger {
			border: 1px solid ButtonText;
		}
	}
</style>
