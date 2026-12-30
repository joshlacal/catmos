<script lang="ts">
	import { onDestroy } from 'svelte';
	import { isTauri, listOwnBlocks } from '#lib/wasm.ts';
	import { stripDidFragment } from '#lib/did.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { unblockUser } from '#lib/stores/conversations.ts';
	import { profiles, resolveProfileName, shortDid } from '#lib/stores/profiles.ts';
	import {
		preferences,
		systemPrefersDark,
		ACCENT_PALETTES,
		setScheme,
		setAccent,
		setContrast,
		setDensity,
		setNotificationsEnabled,
		setNotificationPreviews,
		setRequireClickToLoadGifs,
		getSystemSchemeLabel,
		resolveEffectiveScheme,
		type ThemeScheme,
		type DensityMode
	} from '#lib/stores/preferences.ts';
	import {
		getNotificationPermission,
		requestNotificationPermission,
		type NotificationPermissionState
	} from '#lib/notifications.ts';
	import { formatShortcut, isApplePlatform } from '#lib/utils/shortcuts.ts';
	import {
		useDialogLightDismiss,
		closeWithReset,
		useDialogSafeAutofocus
	} from '#lib/utils/dialog.ts';
	import { showToast } from '#lib/utils/announcer.ts';
	import { plainBackupMessage } from '#lib/backup-actions.ts';
	import type { SettingsTab } from '#lib/stores/ui.ts';
	import Avatar from './Avatar.svelte';
	import Icon, { type IconName } from './Icon.svelte';
	import BackupSettingsTab from './settings/BackupSettingsTab.svelte';
	import DevicesSettingsTab from './settings/DevicesSettingsTab.svelte';

	let {
		open = false,
		initialTab = 'appearance',
		onClose,
		onRequestSignOut,
		onResetLocalStorage
	}: {
		open: boolean;
		initialTab?: SettingsTab;
		onClose: () => void;
		onRequestSignOut: () => void;
		onResetLocalStorage?: () => Promise<void>;
	} = $props();

	let dialogEl: HTMLDialogElement | null = $state(null);
	let resetConfirmDialogEl: HTMLDialogElement | null = $state(null);

	let activeTab = $state<SettingsTab>('appearance');
	let notificationPermission = $state<NotificationPermissionState>('default');
	let permissionCheckSeq = 0;
	let requestingPermission = $state(false);
	let copiedDid = $state(false);
	let copiedTimer: ReturnType<typeof setTimeout> | null = null;

	let showResetConfirm = $state(false);
	let resetting = $state(false);
	let resetError = $state('');

	let blockedDids = $state<string[]>([]);
	let blocksLoading = $state(false);
	let blocksError = $state('');
	let unblockingDid = $state<string | null>(null);
	let loadBlocksSeq = 0;

	async function loadBlockedAccounts() {
		const seq = ++loadBlocksSeq;
		blocksLoading = true;
		blocksError = '';
		try {
			const set = await listOwnBlocks();
			if (seq !== loadBlocksSeq) return;
			const dids = Array.from(set)
				.map((d) => stripDidFragment(d) || d.trim())
				.filter(Boolean);
			const unique = Array.from(new Set(dids)).sort();
			blockedDids = unique;
			if (unique.length > 0) {
				profiles.resolveProfiles(unique);
			}
		} catch (err) {
			if (seq !== loadBlocksSeq) return;
			blocksError = err instanceof Error ? err.message : 'Could not load blocked accounts.';
		} finally {
			if (seq === loadBlocksSeq) {
				blocksLoading = false;
			}
		}
	}

	async function handleUnblock(targetDid: string) {
		if (unblockingDid) return;
		const label = resolveProfileName($profiles.cache, targetDid);
		unblockingDid = targetDid;
		blocksError = '';
		try {
			await unblockUser(targetDid);
			blockedDids = blockedDids.filter((did) => did !== targetDid);
			showToast({ message: `Unblocked ${label}.`, tone: 'info' });
		} catch (err) {
			blocksError = err instanceof Error ? err.message : 'Could not unblock account.';
		} finally {
			unblockingDid = null;
		}
	}

	$effect(() => {
		if (open && activeTab === 'account' && $auth.user) {
			void loadBlockedAccounts();
		}
	});

	const isMac = isApplePlatform();

	const tabs: ReadonlyArray<{ id: SettingsTab; label: string; icon: IconName }> = [
		{ id: 'appearance', label: 'Appearance', icon: 'contrast' },
		{ id: 'notifications', label: 'Notifications', icon: 'bell' },
		{ id: 'backup', label: 'Backup', icon: 'lock' },
		{ id: 'devices', label: 'Devices', icon: 'link' },
		{ id: 'account', label: 'Account', icon: 'user' },
		{ id: 'shortcuts', label: 'Shortcuts', icon: 'keyboard' }
	];

	async function refreshNotificationPermission(): Promise<void> {
		const seq = ++permissionCheckSeq;
		const status = await getNotificationPermission();
		if (seq === permissionCheckSeq) {
			notificationPermission = status;
		}
	}

	$effect(() => {
		if (open && activeTab === 'notifications') {
			void refreshNotificationPermission();
		}
	});

	$effect(() => {
		if (!dialogEl) return;
		if (open) {
			activeTab = initialTab;
			void refreshNotificationPermission();
			if (!dialogEl.open) {
				resetError = '';
				showResetConfirm = false;
				dialogEl.showModal();
				dialogEl.focus({ preventScroll: true });
			}
		} else {
			showResetConfirm = false;
			if (resetConfirmDialogEl?.open) {
				closeWithReset(resetConfirmDialogEl);
			}
			if (dialogEl.open) {
				closeWithReset(dialogEl);
			}
		}
	});

	$effect(() => {
		if (!open || !dialogEl) return;
		const tabEl = dialogEl.querySelector<HTMLButtonElement>(`#settings-tab-${activeTab}`);
		tabEl?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
	});

	$effect(() => {
		if (!resetConfirmDialogEl) return;
		if (showResetConfirm && !resetConfirmDialogEl.open) {
			resetConfirmDialogEl.showModal();
		} else if (!showResetConfirm && resetConfirmDialogEl.open) {
			closeWithReset(resetConfirmDialogEl);
		}
	});

	const systemLabel = $derived.by(() => {
		void $systemPrefersDark;
		return getSystemSchemeLabel();
	});

	const effectiveScheme = $derived.by(() => {
		void $systemPrefersDark;
		return resolveEffectiveScheme($preferences.scheme);
	});

	const isLightEffective = $derived(effectiveScheme === 'light');

	function swatchCheckColor(hex: string): string {
		const clean = hex.replace('#', '');
		const r = parseInt(clean.slice(0, 2), 16) / 255;
		const g = parseInt(clean.slice(2, 4), 16) / 255;
		const b = parseInt(clean.slice(4, 6), 16) / 255;
		const toLinear = (c: number) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
		const luminance = 0.2126 * toLinear(r) + 0.7152 * toLinear(g) + 0.0722 * toLinear(b);
		// Contrast against white vs #111318
		return luminance > 0.34 ? '#111318' : '#ffffff';
	}

	onDestroy(() => {
		if (copiedTimer) {
			clearTimeout(copiedTimer);
			copiedTimer = null;
		}
	});

	const schemeOptions: ReadonlyArray<{ value: ThemeScheme; label: string }> = [
		{ value: 'system', label: 'System' },
		{ value: 'light', label: 'Light' },
		{ value: 'dim', label: 'Dim' },
		{ value: 'black', label: 'True black' }
	];

	const densityOptions: ReadonlyArray<{ value: DensityMode; label: string }> = [
		{ value: 'comfortable', label: 'Comfortable' },
		{ value: 'compact', label: 'Compact' }
	];

	const shortcutsList = $derived([
		{ keys: formatShortcut('K', isMac), label: 'Open quick switcher and search' },
		{ keys: formatShortcut('N', isMac), label: 'Start a new conversation' },
		{ keys: formatShortcut('B', isMac), label: 'Show or hide the sidebar' },
		{ keys: formatShortcut(',', isMac), label: 'Open settings' },
		{ keys: formatShortcut('I', isMac), label: 'Toggle conversation details' },
		{
			keys: isMac ? '⌥↑ / ⌥↓' : 'Alt+Up / Alt+Down',
			label: 'Move to previous or next conversation'
		},
		{ keys: 'Esc', label: 'Close the current dialog or menu' }
	]);

	const accountDid = $derived(stripDidFragment($auth.user?.did));
	const userDisplayName = $derived(
		$auth.user?.displayName?.trim() || $auth.user?.handle || shortDid(accountDid)
	);
	const userHandle = $derived(
		$auth.user?.handle && !$auth.user.handle.startsWith('did:')
			? `@${$auth.user.handle}`
			: shortDid(accountDid)
	);

	function handleDialogClose() {
		if (dialogEl) {
			dialogEl.returnValue = '';
		}
		showResetConfirm = false;
		if (open) {
			onClose();
		}
	}

	function handleResetConfirmClose() {
		if (resetConfirmDialogEl) {
			resetConfirmDialogEl.returnValue = '';
		}
		if (!resetting) {
			showResetConfirm = false;
			resetError = '';
		}
	}

	function handleTablistKeydown(event: KeyboardEvent) {
		const idx = tabs.findIndex((t) => t.id === activeTab);
		if (idx < 0) return;

		let nextIdx = -1;
		if (event.key === 'ArrowDown' || event.key === 'ArrowRight') {
			nextIdx = (idx + 1) % tabs.length;
		} else if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') {
			nextIdx = (idx - 1 + tabs.length) % tabs.length;
		} else if (event.key === 'Home') {
			nextIdx = 0;
		} else if (event.key === 'End') {
			nextIdx = tabs.length - 1;
		}

		if (nextIdx >= 0) {
			event.preventDefault();
			const targetTab = tabs[nextIdx];
			activeTab = targetTab.id;
			const tabEl = dialogEl?.querySelector<HTMLButtonElement>(`#settings-tab-${targetTab.id}`);
			tabEl?.focus();
		}
	}

	const notificationsUnavailable = $derived(
		notificationPermission === 'denied' || notificationPermission === 'unsupported'
	);

	async function handleEnableNotifications() {
		if (requestingPermission) return;
		requestingPermission = true;
		try {
			const status = await requestNotificationPermission();
			notificationPermission = status;
			if (status === 'granted') {
				setNotificationsEnabled(true);
				showToast({
					message: isTauri ? 'Desktop notifications enabled' : 'Browser notifications enabled',
					tone: 'success'
				});
			} else if (status === 'denied') {
				showToast({
					message: isTauri
						? 'Desktop notifications are blocked in your operating system settings'
						: 'Notifications are blocked in your browser site settings',
					tone: 'warning'
				});
			}
		} finally {
			requestingPermission = false;
		}
	}

	async function handleCopyDid() {
		const did = accountDid;
		if (!did) return;
		try {
			await navigator.clipboard.writeText(did);
			copiedDid = true;
			if (copiedTimer) clearTimeout(copiedTimer);
			copiedTimer = setTimeout(() => {
				copiedDid = false;
			}, 2000);
			showToast({ message: 'Copied DID to clipboard', tone: 'info' });
		} catch {
			showToast({ message: 'Could not copy DID to clipboard', tone: 'error' });
		}
	}

	async function handleConfirmResetStorage() {
		if (resetting) return;
		resetting = true;
		resetError = '';
		try {
			if (onResetLocalStorage) {
				await onResetLocalStorage();
			} else {
				await auth.deleteAccountData(accountDid || undefined);
			}
			resetting = false;
			showResetConfirm = false;
			closeWithReset(resetConfirmDialogEl, 'deleted');
			closeWithReset(dialogEl, 'deleted');
			showToast({ message: 'Encrypted account data deleted', tone: 'info' });
		} catch (err) {
			resetting = false;
			resetError = plainBackupMessage(err, 'Could not delete encrypted account data.');
		}
	}
</script>

<dialog
	bind:this={dialogEl}
	class="catmos-dialog settings-dialog"
	aria-labelledby="settings-dialog-title"
	tabindex="-1"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleDialogClose}
>
	<header class="dialog-header">
		<h1 id="settings-dialog-title">Settings</h1>
		<button
			type="button"
			class="dialog-close-btn"
			onclick={() => closeWithReset(dialogEl, 'cancel')}
			aria-label="Close settings"
		>
			<Icon name="x" size={18} />
		</button>
	</header>

	<div class="settings-layout">
		<div class="settings-tabs" role="tablist" aria-label="Settings sections">
			{#each tabs as tab (tab.id)}
				{@const isSelected = activeTab === tab.id}
				<button
					id={`settings-tab-${tab.id}`}
					type="button"
					role="tab"
					class="settings-tab"
					aria-selected={isSelected}
					aria-controls={`settings-panel-${tab.id}`}
					tabindex={isSelected ? 0 : -1}
					onkeydown={handleTablistKeydown}
					onclick={() => {
						activeTab = tab.id;
					}}
				>
					<Icon name={tab.icon} size={16} />
					<span>{tab.label}</span>
				</button>
			{/each}
		</div>

		<div
			id="settings-panel-appearance"
			class="settings-panel"
			role="tabpanel"
			aria-labelledby="settings-tab-appearance"
			tabindex="0"
			hidden={activeTab !== 'appearance'}
		>
			<div class="panel-stack">
				<fieldset class="setting-fieldset">
					<legend class="setting-legend">Theme</legend>
					<div class="catmos-segmented theme-segmented">
						{#each schemeOptions as option (option.value)}
							<label>
								<input
									type="radio"
									name="settings-theme"
									value={option.value}
									checked={$preferences.scheme === option.value}
									onchange={() => setScheme(option.value)}
								/>
								<span>{option.label}</span>
							</label>
						{/each}
					</div>
					{#if $preferences.scheme === 'system'}
						<p class="setting-caption">{systemLabel}</p>
					{/if}
				</fieldset>

				<fieldset class="setting-fieldset">
					<legend class="setting-legend">Accent color</legend>
					<div class="accent-grid">
						{#each ACCENT_PALETTES as palette (palette.id)}
							{@const selected = $preferences.accent === palette.id}
							{@const swatchHex = isLightEffective ? palette.swatchLight : palette.swatchDark}
							<label class="accent-option" class:is-selected={selected}>
								<input
									type="radio"
									name="settings-accent"
									value={palette.id}
									checked={selected}
									onchange={() => setAccent(palette.id)}
								/>
								<span
									class="accent-swatch"
									style={`background-color: ${swatchHex}; color: ${swatchCheckColor(swatchHex)};`}
									aria-hidden="true"
								>
									{#if selected}
										<Icon name="check" size={14} class="swatch-check" />
									{/if}
								</span>
								<span class="accent-label">{palette.label}</span>
							</label>
						{/each}
					</div>
				</fieldset>

				<div class="setting-row">
					<label for="settings-contrast-switch" class="setting-row-text">
						<span class="setting-title">Increase contrast</span>
						<span class="setting-desc">
							Use stronger borders and opaque panels instead of translucent blur.
						</span>
					</label>
					<input
						id="settings-contrast-switch"
						type="checkbox"
						role="switch"
						class="catmos-switch"
						checked={$preferences.contrast === 'more'}
						onchange={(e) => setContrast(e.currentTarget.checked ? 'more' : 'system')}
					/>
				</div>

				<fieldset class="setting-fieldset">
					<legend class="setting-legend">Message density</legend>
					<div class="catmos-segmented density-segmented">
						{#each densityOptions as option (option.value)}
							<label>
								<input
									type="radio"
									name="settings-density"
									value={option.value}
									checked={$preferences.density === option.value}
									onchange={() => setDensity(option.value)}
								/>
								<span>{option.label}</span>
							</label>
						{/each}
					</div>
				</fieldset>

				<div class="setting-row">
					<label for="settings-gif-click-to-load" class="setting-row-text">
						<span class="setting-title">Require click to load external GIFs</span>
						<span class="setting-desc">
							Show a placeholder with the host name before fetching any remote GIF, including
							trusted GIF providers.
						</span>
					</label>
					<input
						id="settings-gif-click-to-load"
						type="checkbox"
						role="switch"
						class="catmos-switch"
						checked={$preferences.requireClickToLoadGifs}
						onchange={(e) => setRequireClickToLoadGifs(e.currentTarget.checked)}
					/>
				</div>
			</div>
		</div>

		<div
			id="settings-panel-notifications"
			class="settings-panel"
			role="tabpanel"
			aria-labelledby="settings-tab-notifications"
			tabindex="0"
			hidden={activeTab !== 'notifications'}
		>
			<div class="panel-stack">
				<div class="status-surface">
					<div class="status-surface-text">
						<span class="setting-title">Notification permission</span>
						<span class="setting-desc">
							{#if isTauri}
								{#if notificationPermission === 'granted'}
									Desktop notifications are allowed for Catbird Chat.
								{:else if notificationPermission === 'denied'}
									Desktop notifications are blocked in your operating system settings.
								{:else if notificationPermission === 'unsupported'}
									Desktop notifications are unavailable on this system.
								{:else}
									Enable desktop notifications to get alerts when Catbird Chat is unfocused.
								{/if}
							{:else if notificationPermission === 'granted'}
								Browser notifications are allowed. Web and PWA alerts work while Catbird Chat stays
								open in the background.
							{:else if notificationPermission === 'denied'}
								Browser notifications are blocked in your browser site settings.
							{:else if notificationPermission === 'unsupported'}
								This browser does not support notifications.
							{:else}
								Enable browser notifications to get alerts while Catbird Chat stays open in the
								background.
							{/if}
						</span>
					</div>
					{#if notificationPermission === 'default'}
						<button
							type="button"
							class="catmos-btn-secondary"
							disabled={requestingPermission}
							onclick={handleEnableNotifications}
						>
							{isTauri ? 'Enable desktop notifications' : 'Enable browser notifications'}
						</button>
					{/if}
				</div>

				<div class="setting-row">
					<label for="settings-notif-enabled" class="setting-row-text">
						<span class="setting-title">Enable notifications</span>
						<span class="setting-desc">
							{#if isTauri}
								Alert you when new messages arrive in unmuted conversations while the app is
								unfocused.
							{:else}
								Alert you when new messages arrive in unmuted conversations while Catbird Chat
								remains open in the background.
							{/if}
						</span>
					</label>
					<input
						id="settings-notif-enabled"
						type="checkbox"
						role="switch"
						class="catmos-switch"
						checked={$preferences.notificationsEnabled}
						disabled={notificationsUnavailable}
						onchange={(e) => setNotificationsEnabled(e.currentTarget.checked)}
					/>
				</div>

				<div class="setting-row">
					<label for="settings-notif-previews" class="setting-row-text">
						<span class="setting-title">Show message preview text</span>
						<span class="setting-desc">
							Display decrypted message text inside notification alerts. Turn off for private lock
							screens.
						</span>
					</label>
					<input
						id="settings-notif-previews"
						type="checkbox"
						role="switch"
						class="catmos-switch"
						checked={$preferences.notificationPreviews}
						disabled={notificationsUnavailable || !$preferences.notificationsEnabled}
						onchange={(e) => setNotificationPreviews(e.currentTarget.checked)}
					/>
				</div>
			</div>
		</div>

		<div
			id="settings-panel-backup"
			class="settings-panel"
			role="tabpanel"
			aria-labelledby="settings-tab-backup"
			tabindex="0"
			hidden={activeTab !== 'backup'}
		>
			{#if activeTab === 'backup'}
				<BackupSettingsTab />
			{/if}
		</div>

		<div
			id="settings-panel-devices"
			class="settings-panel"
			role="tabpanel"
			aria-labelledby="settings-tab-devices"
			tabindex="0"
			hidden={activeTab !== 'devices'}
		>
			{#if activeTab === 'devices'}
				<DevicesSettingsTab />
			{/if}
		</div>

		<div
			id="settings-panel-account"
			class="settings-panel"
			role="tabpanel"
			aria-labelledby="settings-tab-account"
			tabindex="0"
			hidden={activeTab !== 'account'}
		>
			<div class="panel-stack">
				<div class="account-summary">
					<Avatar
						src={$auth.user?.avatar ?? null}
						name={userDisplayName}
						id={$auth.user?.did}
						size={48}
						shape="circle"
					/>
					<div class="account-summary-info">
						<span class="account-summary-name">{userDisplayName}</span>
						<span class="account-summary-handle">{userHandle}</span>
					</div>
				</div>

				<div class="labyrinth-section">
					<div class="blocked-header">
						<div class="danger-text-block">
							<span class="setting-title">Blocked accounts</span>
							<span class="setting-desc">
								Accounts blocked on Bluesky and Catbird Chat. Unblocking removes your block record
								without rejoining left conversations.
							</span>
						</div>
						<button
							type="button"
							class="catmos-btn-secondary copy-btn"
							disabled={blocksLoading || unblockingDid !== null}
							onclick={() => void loadBlockedAccounts()}
						>
							{blocksLoading ? 'Loading…' : 'Refresh'}
						</button>
					</div>

					{#if blocksError}
						<p class="blocked-error" role="alert">{blocksError}</p>
					{/if}

					{#if blocksLoading && blockedDids.length === 0}
						<p class="blocked-empty">Loading blocked accounts…</p>
					{:else if blockedDids.length === 0}
						<p class="blocked-empty">No blocked accounts.</p>
					{:else}
						<ul class="blocked-list" aria-label="Blocked accounts">
							{#each blockedDids as did (did)}
								{@const profile = $profiles.cache.get(did)}
								{@const name = resolveProfileName($profiles.cache, did)}
								{@const handle =
									profile?.handle && !profile.handle.startsWith('did:')
										? `@${profile.handle.replace(/^@/, '')}`
										: shortDid(did)}
								<li class="blocked-row">
									<div class="blocked-identity">
										<Avatar src={profile?.avatar ?? null} {name} id={did} size={32} />
										<div class="blocked-meta">
											<span class="blocked-name">{name}</span>
											<span class="blocked-handle">{handle}</span>
										</div>
									</div>
									<button
										type="button"
										class="catmos-btn-secondary copy-btn"
										disabled={unblockingDid === did}
										onclick={() => void handleUnblock(did)}
									>
										{unblockingDid === did ? 'Unblocking…' : 'Unblock'}
									</button>
								</li>
							{/each}
						</ul>
					{/if}
				</div>

				<div class="danger-section">
					<div class="danger-text-block">
						<span class="setting-title">Encrypted account data</span>
						<span class="setting-desc">
							Permanently remove chat history, backups, and keys on this device, then sign out.
						</span>
					</div>
					<div class="account-actions">
						<button
							type="button"
							class="catmos-btn-danger-soft"
							onclick={() => {
								resetError = '';
								showResetConfirm = true;
							}}
						>
							Delete all encrypted account data
						</button>
						<button type="button" class="catmos-btn-secondary" onclick={onRequestSignOut}>
							<Icon name="log-out" size={16} />
							<span>Sign out</span>
						</button>
					</div>
				</div>

				<details class="technical-details">
					<summary class="technical-summary">
						<Icon name="chevron-right" size={15} class="details-chevron" />
						<span>Technical details</span>
					</summary>
					<dl class="account-meta-list technical-body">
						<div class="meta-row">
							<dt>DID</dt>
							<dd class="did-row">
								<code class="mono did-value">{accountDid || 'Not signed in'}</code>
								{#if accountDid}
									<button type="button" class="catmos-btn-ghost copy-btn" onclick={handleCopyDid}>
										<Icon name={copiedDid ? 'check' : 'copy'} size={15} />
										<span>{copiedDid ? 'Copied' : 'Copy'}</span>
									</button>
								{/if}
							</dd>
						</div>

						<div class="meta-row">
							<dt>Runtime</dt>
							<dd>{isTauri ? 'Desktop (Tauri)' : 'Web (WASM + OPFS)'}</dd>
						</div>

						<div class="meta-row">
							<dt>Encryption</dt>
							<dd class="encryption-row">
								<span class="shield-wrap" aria-hidden="true">
									<Icon name="shield-filled" size={15} />
								</span>
								<span>End-to-end encrypted with MLS</span>
							</dd>
						</div>
					</dl>
				</details>
			</div>
		</div>

		<div
			id="settings-panel-shortcuts"
			class="settings-panel"
			role="tabpanel"
			aria-labelledby="settings-tab-shortcuts"
			tabindex="0"
			hidden={activeTab !== 'shortcuts'}
		>
			<div class="panel-stack">
				<dl class="shortcuts-list">
					{#each shortcutsList as item (item.keys)}
						<div class="shortcut-row">
							<dt class="shortcut-desc">{item.label}</dt>
							<dd>
								<kbd class="shortcut-kbd">{item.keys}</kbd>
							</dd>
						</div>
					{/each}
				</dl>
			</div>
		</div>
	</div>
</dialog>

<dialog
	bind:this={resetConfirmDialogEl}
	class="catmos-dialog reset-confirm-dialog"
	aria-labelledby="settings-reset-confirm-title"
	closedby="any"
	use:useDialogLightDismiss
	onclose={handleResetConfirmClose}
>
	<div class="confirm-body">
		<h1 id="settings-reset-confirm-title">Delete all encrypted account data?</h1>
		<p class="confirm-copy">
			This permanently removes your encrypted backup, its keys, and your chats on this device, and
			signs you out. Your Bluesky account stays intact.
		</p>
		{#if resetError}
			<p class="confirm-error" role="alert">{resetError}</p>
		{/if}
		<div class="confirm-actions">
			<button
				type="button"
				class="catmos-btn-secondary"
				use:useDialogSafeAutofocus
				disabled={resetting}
				onclick={() => {
					showResetConfirm = false;
					closeWithReset(resetConfirmDialogEl, 'cancel');
				}}
			>
				Cancel
			</button>
			<button
				type="button"
				class="catmos-btn-danger"
				disabled={resetting}
				onclick={handleConfirmResetStorage}
			>
				{#if resetting}
					<progress class="catmos-progress btn-progress" aria-label="Deleting account data"
					></progress>
					<span>Deleting...</span>
				{:else}
					<span>Delete all encrypted account data</span>
				{/if}
			</button>
		</div>
	</div>
</dialog>

<style>
	.settings-dialog {
		inline-size: min(44rem, calc(100vw - 2rem));
		max-block-size: min(84svh, 42rem);
	}

	.dialog-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-4) var(--space-5);
		border-block-end: 1px solid var(--border);
		flex-shrink: 0;
	}

	.dialog-header h1 {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.dialog-close-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-inline-size: max(2rem, var(--touch-min));
		min-block-size: max(2rem, var(--touch-min));
		border-radius: var(--radius-full);
		color: var(--text-secondary);
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out);
	}

	.dialog-close-btn:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.settings-layout {
		display: grid;
		grid-template-columns: 12.75rem minmax(0, 1fr);
		min-block-size: 0;
		flex: 1;
		overflow: hidden;
	}

	.settings-tabs {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding: var(--space-3);
		border-inline-end: 1px solid var(--border);
		overflow-y: auto;
	}

	.settings-tab {
		position: relative;
		display: flex;
		align-items: center;
		gap: var(--space-2);
		width: 100%;
		min-block-size: max(2.375rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border: 1px solid transparent;
		border-inline-start-width: 3px;
		border-radius: var(--radius-sm);
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-secondary);
		text-align: start;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.settings-tab :global(svg) {
		flex-shrink: 0;
	}

	.settings-tab:hover {
		background: var(--bg-hover);
		color: var(--text-primary);
	}

	.settings-tab[aria-selected='true'] {
		background: var(--bg-selected);
		border-color: var(--border-selected);
		border-inline-start: 3px solid var(--border-selected);
		color: var(--text-on-selected);
		font-weight: 600;
	}

	@media (forced-colors: active) {
		.settings-tab[aria-selected='true'] {
			background: Highlight;
			border-color: Highlight;
			forced-color-adjust: none;
		}

		.settings-tab[aria-selected='true'],
		.settings-tab[aria-selected='true'] * {
			color: HighlightText;
		}
	}

	.settings-panel {
		padding: var(--space-5);
		overflow-y: auto;
		min-block-size: 0;
	}

	.panel-stack {
		display: flex;
		flex-direction: column;
		gap: var(--space-5);
	}

	.setting-fieldset {
		border: none;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.setting-legend {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
		margin-block-end: var(--space-1);
	}

	.theme-segmented {
		display: flex;
		flex-wrap: wrap;
		inline-size: 100%;
		border-radius: var(--radius-lg);
	}

	.theme-segmented label {
		padding-inline: var(--space-2);
	}

	.setting-caption {
		font-size: var(--text-sm);
		color: var(--text-muted);
		line-height: 1.35;
	}

	.density-segmented {
		display: flex;
		flex-wrap: wrap;
		inline-size: 100%;
		max-inline-size: 20rem;
		border-radius: var(--radius-lg);
	}

	.accent-grid {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.accent-option {
		position: relative;
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2.25rem, var(--touch-min));
		padding-block: 5px;
		padding-inline: 7px 14px;
		border-radius: var(--radius-full);
		border: 1px solid var(--border);
		background: var(--bg-surface);
		cursor: pointer;
		transition:
			background-color var(--dur-fast) var(--ease-out),
			border-color var(--dur-fast) var(--ease-out);
	}

	.accent-option:hover {
		background: var(--bg-hover);
		border-color: var(--border-strong);
	}

	.accent-option.is-selected {
		border-color: var(--accent-fill);
		background: var(--bg-selected);
	}

	.accent-option input[type='radio'] {
		position: absolute;
		opacity: 0;
		inset: 0;
		cursor: pointer;
		margin: 0;
	}

	.accent-option:has(input[type='radio']:focus-visible) {
		outline: 2px solid var(--focus-ring);
		outline-offset: 2px;
	}

	.accent-swatch {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		inline-size: 1.375rem;
		block-size: 1.375rem;
		border-radius: var(--radius-full);
		flex-shrink: 0;
		border: 1px solid rgba(0, 0, 0, 0.16);
		color: #ffffff;
	}

	.accent-label {
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
	}

	.accent-option.is-selected .accent-label {
		font-weight: 600;
	}

	.setting-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-4);
		padding-block: var(--space-2);
		border-block-start: 1px solid var(--border);
	}

	.setting-row-text {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-inline-size: 0;
		cursor: pointer;
		max-inline-size: 48ch;
	}

	.setting-title {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
	}

	.setting-desc {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		line-height: 1.4;
	}

	.status-surface {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: var(--space-3);
		padding: var(--space-4);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.status-surface-text {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.account-summary {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
	}

	.account-summary-info {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}

	.account-summary-name {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.account-summary-handle {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.account-meta-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.meta-row {
		display: flex;
		flex-direction: column;
		gap: 4px;
		padding-block-end: var(--space-3);
		border-block-end: 1px solid var(--border);
	}

	.meta-row dt {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-secondary);
	}

	.meta-row dd {
		font-size: var(--text-body);
		color: var(--text-primary);
	}

	.did-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-2);
		flex-wrap: wrap;
	}

	.mono {
		font-family: var(--font-mono);
		font-size: var(--text-sm);
	}

	.did-value {
		word-break: break-all;
		color: var(--text-primary);
		user-select: all;
	}

	.copy-btn {
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-2);
		font-size: var(--text-sm);
	}

	.encryption-row {
		display: inline-flex;
		align-items: center;
		gap: var(--space-2);
	}

	.shield-wrap {
		display: inline-flex;
		color: var(--shield);
	}

	.labyrinth-section {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding-block-end: var(--space-4);
		border-block-end: 1px solid var(--border);
	}

	.blocked-header {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--space-3);
		flex-wrap: wrap;
	}

	.blocked-empty {
		margin: 0;
		font-size: var(--text-sm);
		color: var(--text-secondary);
	}

	.blocked-error {
		margin: 0;
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.blocked-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.blocked-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding: var(--space-2) var(--space-3);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.blocked-identity {
		display: flex;
		align-items: center;
		gap: var(--space-3);
		min-inline-size: 0;
	}

	.blocked-meta {
		display: flex;
		flex-direction: column;
		min-inline-size: 0;
	}

	.blocked-name {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.blocked-handle {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.danger-section {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
	}

	.danger-text-block {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.account-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-2);
	}

	.technical-details {
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		background: var(--bg-surface);
		border: 1px solid var(--border);
	}

	.technical-summary {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2rem, var(--touch-min));
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-secondary);
		cursor: pointer;
		list-style: none;
	}

	.technical-summary::-webkit-details-marker {
		display: none;
	}

	.technical-summary :global(.details-chevron) {
		color: var(--text-muted);
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.technical-details[open] > .technical-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.technical-body {
		padding-block-start: var(--space-3);
		margin-block-start: var(--space-2);
		border-block-start: 1px solid var(--border);
	}

	.technical-body .meta-row:last-child {
		padding-block-end: 0;
		border-block-end: none;
	}

	.shortcuts-list {
		display: flex;
		flex-direction: column;
	}

	.shortcut-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-4);
		padding-block: var(--space-3);
		border-block-end: 1px solid var(--border);
	}

	.shortcut-row:last-child {
		border-block-end: none;
	}

	.shortcut-desc {
		font-size: var(--text-body);
		color: var(--text-primary);
	}

	.shortcut-kbd {
		font-family: var(--font-sans);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-secondary);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: 6px;
		padding: 3px 8px;
		white-space: nowrap;
	}

	.reset-confirm-dialog {
		inline-size: min(27rem, calc(100vw - 2rem));
	}

	.confirm-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		padding: var(--space-6);
	}

	.confirm-body h1 {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.confirm-copy {
		font-size: var(--text-body);
		color: var(--text-secondary);
		max-inline-size: 52ch;
	}

	.confirm-error {
		font-size: var(--text-sm);
		color: var(--danger-text);
	}

	.confirm-actions {
		display: flex;
		justify-content: flex-end;
		flex-wrap: wrap;
		gap: var(--space-2);
		margin-block-start: var(--space-2);
	}

	.btn-progress {
		inline-size: 1rem;
		block-size: 1rem;
		border-width: 2px;
		border-color: rgba(255, 255, 255, 0.35);
		border-top-color: #ffffff;
	}

	@media (max-width: 679px) {
		.settings-layout {
			grid-template-columns: 1fr;
			grid-template-rows: auto minmax(0, 1fr);
		}

		.settings-tabs {
			flex-direction: row;
			flex-wrap: wrap;
			overflow-x: visible;
			overflow-y: visible;
			border-inline-end: none;
			border-block-end: 1px solid var(--border);
			padding: var(--space-2) var(--space-3);
		}

		.settings-tab {
			width: auto;
			flex: 0 1 auto;
			max-inline-size: 100%;
			min-block-size: max(2rem, var(--touch-min));
			padding-inline: var(--space-2);
			padding-block: var(--space-1);
			white-space: normal;
		}

		.settings-panel {
			padding: var(--space-4);
		}
	}
</style>
