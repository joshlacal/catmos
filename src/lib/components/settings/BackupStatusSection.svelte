<script lang="ts">
	import Icon from '#lib/components/Icon.svelte';
	import { STORAGE_NOT_PERSISTENT_COPY } from '#lib/backup-copy.ts';
	import type { ChatEnrollmentState } from '#lib/stores/enrollment.ts';
	import type { StoragePersistence } from '#lib/storage-persistence.ts';
	import type { LabyrinthBackupStatusView } from '#lib/wasm.ts';
	import type { evaluateSpacesGateForUi } from '#lib/labyrinth-ui.ts';
	import { formatDeviceTimestamp } from './backup-settings-helpers.ts';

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
		storagePersistence,
		backfillSummary,
		busy,
		onSyncNow,
		onUpgradeScopes,
		onRetryEnroll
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
		storagePersistence: StoragePersistence | null;
		backfillSummary: { label: string; lastSyncedAt: string | null };
		busy: boolean;
		onSyncNow: () => void;
		onUpgradeScopes: () => void;
		onRetryEnroll: () => void;
	} = $props();

	const showStorageWarning = $derived(
		storagePersistence === 'best_effort' || storagePersistence === 'unsupported'
	);
</script>

<section class="settings-card" aria-labelledby="backup-status-heading">
	<div class="card-head">
		<h2 id="backup-status-heading">Backup status</h2>
		{#if !probingPds && !(needsAttention || !spacesGate.eligible) && optedIn && status}
			<button
				type="button"
				class="catmos-btn-secondary btn-compact"
				disabled={busy}
				onclick={onSyncNow}
			>
				<Icon name="refresh" size={14} />
				<span>Sync now</span>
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
				<button
					type="button"
					class="catmos-btn-primary"
					disabled={busy}
					onclick={onUpgradeScopes}
				>
					Approve backup permission
				</button>
			{/if}
			{#if enrollState === 'error' || enrollState.startsWith('blocked_')}
				<button
					type="button"
					class="catmos-btn-secondary"
					disabled={busy}
					onclick={onRetryEnroll}
				>
					Retry
				</button>
			{/if}
		</div>
	{:else if optedIn && status}
		<ul class="summary-list">
			<li class="summary-item">
				<span class="summary-icon ok" aria-hidden="true">
					<Icon name="shield-filled" size={15} />
				</span>
				<span>Backup is on</span>
			</li>
			<li class="summary-item">
				<span class="summary-icon {isProtected ? 'ok' : 'warn'}" aria-hidden="true">
					<Icon name={isProtected ? 'check' : 'alert-triangle'} size={15} />
				</span>
				<span>
					{#if isProtected}
						Protected with {protectedBy ?? 'a recovery method'}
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
							This browser may clear Catbird Chat data if your device runs low on space. Your
							backup is protected so you can restore your history anytime.
						{:else}
							{STORAGE_NOT_PERSISTENT_COPY}
						{/if}
					</span>
				</li>
			{/if}
		</ul>
		<p class="summary-meta tabular-nums">
			<span>Last synced {formatDeviceTimestamp(backfillSummary.lastSyncedAt)}</span>
			<span aria-hidden="true">·</span>
			<span>{backfillSummary.label}</span>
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
