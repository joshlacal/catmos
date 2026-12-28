<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import { STORAGE_NOT_PERSISTENT_COPY } from '#lib/backup-copy.ts';
	import type { ChatEnrollmentState } from '#lib/stores/enrollment.ts';
	import type { StoragePersistence } from '#lib/storage-persistence.ts';
	import type { LabyrinthBackupStatusView } from '#lib/wasm.ts';
	import type { BackupHealthSummary, evaluateSpacesGateForUi } from '#lib/labyrinth-ui.ts';

	let {
		probingPds,
		needsAttention,
		spacesGate,
		enrollState,
		enrollMessage,
		optedIn,
		status,
		isProtected,
		protectedBy,
		protectionBlocked = false,
		canRegisterPasskeyPrf = false,
		storagePersistence,
		healthSummary,
		busy,
		onSyncNow,
		onUpgradeScopes,
		onRetryEnroll,
		onCreateRecoveryCode,
		onAddPasskey,
		onAcknowledgeRecoveryAttention
	}: {
		probingPds: boolean;
		needsAttention: boolean;
		spacesGate: ReturnType<typeof evaluateSpacesGateForUi>;
		enrollState: ChatEnrollmentState;
		enrollMessage?: string;
		optedIn: boolean;
		status: LabyrinthBackupStatusView | null;
		isProtected: boolean;
		protectedBy: string | null;
		protectionBlocked?: boolean;
		canRegisterPasskeyPrf?: boolean;
		storagePersistence: StoragePersistence | null;
		healthSummary: BackupHealthSummary;
		busy: boolean;
		onSyncNow: () => void;
		onUpgradeScopes: () => void;
		onRetryEnroll: () => void;
		onCreateRecoveryCode?: () => void;
		onAddPasskey?: () => void;
		onAcknowledgeRecoveryAttention?: () => void;
	} = $props();

	const showStorageWarning = $derived(
		storagePersistence === 'best_effort' || storagePersistence === 'unsupported'
	);
	const showHealthState = $derived(
		!probingPds && !(needsAttention || !spacesGate.eligible) && optedIn && Boolean(status)
	);
	const statusIconName = $derived(
		healthSummary.level === 'stalled'
			? 'shield-alert'
			: healthSummary.level === 'attention'
				? 'alert-triangle'
				: 'shield-filled'
	);
	const statusIconTone = $derived(
		healthSummary.level === 'stalled' ? 'err' : healthSummary.level === 'attention' ? 'warn' : 'ok'
	);
</script>

<section
	class="settings-card"
	class:settings-card--warn={showHealthState && healthSummary.level === 'attention'}
	class:settings-card--err={showHealthState && healthSummary.level === 'stalled'}
	aria-labelledby="backup-status-heading"
>
	<div class="card-head">
		<h2 id="backup-status-heading">Backup status</h2>
		{#if showHealthState}
			<button
				type="button"
				class={healthSummary.level === 'stalled'
					? 'catmos-btn-primary btn-compact'
					: 'catmos-btn-secondary btn-compact'}
				disabled={busy}
				onclick={onSyncNow}
			>
				<Icon name="refresh" size={14} />
				<span>{healthSummary.level === 'stalled' ? 'Retry sync' : 'Sync now'}</span>
			</button>
		{/if}
	</div>

	{#if probingPds}
		<p class="card-desc">Checking your Bluesky server…</p>
	{:else if needsAttention || !spacesGate.eligible}
		<p class="card-desc">
			{enrollMessage ?? spacesGate.message}
		</p>
		<div class="button-row">
			{#if spacesGate.missingScopes.length > 0}
				<button type="button" class="catmos-btn-primary" disabled={busy} onclick={onUpgradeScopes}>
					Approve backup permission
				</button>
			{/if}
			{#if enrollState === 'error' || enrollState.startsWith('blocked_')}
				<button type="button" class="catmos-btn-secondary" disabled={busy} onclick={onRetryEnroll}>
					Retry
				</button>
			{/if}
		</div>
	{:else if optedIn && status}
		<ul class="summary-list">
			<li class="summary-item">
				<span class="summary-icon {statusIconTone}" aria-hidden="true">
					<Icon name={statusIconName} size={15} />
				</span>
				<span>{healthSummary.headline}</span>
			</li>
			<li class="summary-item">
				<span
					class="summary-icon {isProtected && !healthSummary.recoveryMethodStale ? 'ok' : 'warn'}"
					aria-hidden="true"
				>
					<Icon
						name={isProtected && !healthSummary.recoveryMethodStale ? 'check' : 'alert-triangle'}
						size={15}
					/>
				</span>
				<span>
					{#if isProtected && !healthSummary.recoveryMethodStale}
						Protected with {protectedBy ?? 'a recovery method'}
					{:else if isProtected && healthSummary.recoveryMethodStale}
						Recovery method needs updating — create a new recovery code or add a passkey below.
					{:else}
						Not protected yet — add a passkey or recovery code below.
					{/if}
				</span>
			</li>
			{#if showStorageWarning}
				<li class="summary-item">
					<span class="summary-icon warn" aria-hidden="true">
						<Icon name="alert-triangle" size={15} />
					</span>
					<span>
						{#if isProtected}
							This browser may clear Catbird Chat data if your device runs low on space. Your backup
							is protected so you can restore your history anytime.
						{:else}
							{STORAGE_NOT_PERSISTENT_COPY}
						{/if}
					</span>
				</li>
			{/if}
		</ul>

		{#if healthSummary.issues.length > 0}
			<div class="issue-stack">
				{#each healthSummary.issues as issue (issue.kind)}
					<div
						class="health-callout {issue.severity === 'error'
							? 'health-callout--err'
							: 'health-callout--warn'}"
						role={issue.severity === 'error' ? 'alert' : 'status'}
					>
						<div class="health-callout-head">
							<span
								class="summary-icon {issue.severity === 'error' ? 'err' : 'warn'}"
								aria-hidden="true"
							>
								<Icon
									name={issue.severity === 'error' ? 'shield-alert' : 'alert-triangle'}
									size={15}
								/>
							</span>
							<div class="health-callout-copy">
								<p class="health-callout-title">{issue.title}</p>
								<p class="health-callout-detail">{issue.detail}</p>
							</div>
						</div>
						<div class="button-row health-callout-actions">
							{#if issue.kind === 'directory_stalled'}
								<button
									type="button"
									class="catmos-btn-primary btn-compact"
									disabled={busy}
									onclick={onSyncNow}
								>
									<Icon name="refresh" size={14} />
									<span>Retry sync</span>
								</button>
							{:else if issue.kind === 'directory_pending'}
								<button
									type="button"
									class="catmos-btn-secondary btn-compact"
									disabled={busy}
									onclick={onSyncNow}
								>
									<Icon name="refresh" size={14} />
									<span>Sync now</span>
								</button>
							{:else if issue.kind === 'recovery_attention'}
								{#if onAcknowledgeRecoveryAttention}
									<button
										type="button"
										class="catmos-btn-primary btn-compact"
										disabled={busy}
										onclick={onAcknowledgeRecoveryAttention}
									>
										I've saved my recovery code
									</button>
								{/if}
								{#if !protectionBlocked && onCreateRecoveryCode}
									<button
										type="button"
										class="catmos-btn-secondary btn-compact"
										disabled={busy}
										onclick={onCreateRecoveryCode}
									>
										Create a new recovery code
									</button>
								{/if}
							{:else if issue.kind === 'recovery_stale' || issue.kind === 'rotation_exclusions'}
								{#if !protectionBlocked && onCreateRecoveryCode}
									<button
										type="button"
										class="catmos-btn-primary btn-compact"
										disabled={busy}
										onclick={onCreateRecoveryCode}
									>
										Create a new recovery code
									</button>
								{/if}
								{#if !protectionBlocked && canRegisterPasskeyPrf && onAddPasskey}
									<button
										type="button"
										class="catmos-btn-secondary btn-compact"
										disabled={busy}
										onclick={onAddPasskey}
									>
										Add a passkey
									</button>
								{/if}
							{/if}
						</div>
					</div>
				{/each}
			</div>
		{/if}

		<p class="summary-meta tabular-nums">
			<span>{healthSummary.syncLabel}</span>
			{#if status.epoch_seq > 0}
				<span aria-hidden="true">·</span>
				<span>Version {status.epoch_seq}</span>
			{/if}
		</p>
	{:else}
		<p class="card-desc">Setting up your backup…</p>
	{/if}
</section>

<style>
	.settings-card {
		padding: var(--space-4);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-inline-size: 0;
	}

	.settings-card--warn {
		border-color: color-mix(in oklab, var(--warning-border) 55%, var(--border));
	}

	.settings-card--err {
		border-color: color-mix(in oklab, var(--danger) 55%, var(--border));
	}

	.card-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		flex-wrap: wrap;
	}

	h2 {
		font-size: var(--text-body);
		font-weight: 650;
		color: var(--text-primary);
	}

	.card-desc {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		line-height: 1.48;
	}

	.btn-compact {
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-sm);
	}

	.button-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.summary-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.summary-item {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		font-size: var(--text-sm);
		color: var(--text-primary);
		line-height: 1.45;
	}

	.summary-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
		margin-block-start: 2px;
	}

	.summary-icon.ok {
		color: var(--shield);
	}

	.summary-icon.warn {
		color: var(--warning-text);
	}

	.summary-icon.err {
		color: var(--danger-text);
	}

	.issue-stack {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.health-callout {
		padding: var(--space-3);
		border-radius: var(--radius-md);
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.health-callout--warn {
		background: var(--warning-bg);
		border: 1px solid color-mix(in oklab, var(--warning-border) 45%, transparent);
	}

	.health-callout--err {
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 40%, transparent);
	}

	.health-callout-head {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
	}

	.health-callout-copy {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-inline-size: 0;
	}

	.health-callout-title {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
		line-height: 1.4;
	}

	.health-callout-detail {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		line-height: 1.45;
		overflow-wrap: anywhere;
	}

	.health-callout-actions {
		padding-inline-start: calc(15px + var(--space-2));
	}

	.summary-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
		padding-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
		font-size: var(--text-xs);
		color: var(--text-muted);
	}
</style>
