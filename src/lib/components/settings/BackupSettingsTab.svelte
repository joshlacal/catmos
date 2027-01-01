<script lang="ts">
	import { onMount } from 'svelte';
	import FormField from '#lib/components/FormField.svelte';
	import Icon from '#lib/components/Icon.svelte';
	import StatusBannerRegion, {
		type StatusBannerItem
	} from '#lib/components/StatusBannerRegion.svelte';
	import { announce } from '#lib/utils/announcer.ts';
	import { auth } from '#lib/stores/auth.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { chatEnrollment, getChatEnrollment } from '#lib/stores/enrollment.ts';
	import { securityAlerts } from '#lib/stores/security-alerts.ts';
	import { normalizeAccountDid, tryNormalizeAccountDid } from '#lib/did.ts';
	import {
		checkMatchingPasskeyBundlesForRestore,
		plainBackupMessage
	} from '#lib/backup-actions.ts';
	import {
		DEVICE_AWAITING_APPROVAL_COPY,
		PROTECTION_UNAVAILABLE_COPY,
		RESTORED_BUT_AWAITING_APPROVAL_COPY
	} from '#lib/backup-copy.ts';
	import { readStoragePersistence, type StoragePersistence } from '#lib/storage-persistence.ts';
	import {
		acknowledgeRecoveryAttention,
		crossCheckWitness,
		DEVICE_RECORD_PENDING_MESSAGE,
		ensureChatEnrolled,
		getConfiguredWitnessEndpoint,
		getCurrentLabyrinthDeviceId,
		getLabyrinthStatus,
		isLabyrinthDevicePendingApproval,
		isLabyrinthDeviceRecordPending,
		isTauri,
		listRegisteredLabyrinthDevices,
		onDeviceRecordSaved,
		prefetchOpenLabyrinthDevices,
		probePdsSpacesSupport,
		refreshChatEnrollment,
		registerLabyrinthPasskeyPrf,
		restoreArchivedLabyrinthConversations,
		restoreLabyrinthConversationHistory,
		restoreWithLabyrinthPasskeyPrf,
		restoreWithLabyrinthRecoveryCode,
		runtimeCapabilities,
		setWitnessEndpoint,
		setupLabyrinthRecoveryCode,
		supportsLabyrinthArchiveRestore,
		syncLabyrinthBackfill,
		verifyAndReindexLabyrinthHistory,
		type LabyrinthBackupStatusView,
		type LabyrinthDeviceMetadataView,
		type WitnessCrossCheckReportView
	} from '#lib/wasm.ts';
	import {
		createLabyrinthPasskeyUserId,
		deriveBackupHealthSummary,
		deriveLabyrinthPrfSalt,
		detectPasskeyPrfCapability,
		evaluateSpacesGateForUi,
		isMlsOptedInForDid,
		mapWebAuthnErrorToMessage,
		normalizeLabyrinthDeviceList,
		performPasskeyPrfAssertion,
		REQUIRED_LABYRINTH_OAUTH_SCOPES,
		requireBackupEligiblePasskey,
		resolveLabyrinthPasskeyRpId,
		setMlsOptedInForDid
	} from '#lib/labyrinth-ui.ts';
	import { cleanRecoveryCode } from '#lib/components/welcome/welcome-flow.ts';
	import BackupStatusSection from './BackupStatusSection.svelte';
	import BackupProtectionSection from './BackupProtectionSection.svelte';
	import {
		deriveBackupEnrollmentFlags,
		deriveWebBackfillSyncBanners,
		executeRecoveryAttentionAcknowledgement,
		validateRecoveryCodeInput,
		validateReindexConversationId
	} from './backup-settings-helpers.ts';

	const activeDid = $derived($auth.user?.did ? tryNormalizeAccountDid($auth.user.did) : null);
	const grantedScopes = $derived($auth.user?.grantedScopes ?? []);
	const userHandle = $derived(
		$auth.user?.handle && !$auth.user.handle.startsWith('did:')
			? $auth.user.handle
			: (activeDid ?? 'account')
	);

	let pdsSupportsSpaces = $state(false);
	let probingPds = $state(false);
	let optedIn = $state(false);
	let status = $state<LabyrinthBackupStatusView | null>(null);
	let currentDeviceId = $state<string | null>(null);
	let displayedCode = $state<{ did: string; code: string } | null>(null);
	const generatedRecoveryCode = $derived(
		displayedCode?.did === activeDid ? displayedCode.code : null
	);
	let restoreCodeInput = $state('');
	let restoreCodeError = $state<string | null>(null);
	let restoreCodeInputEl = $state<HTMLInputElement | null>(null);
	let hasMatchingRpPasskey = $state(true);
	let witnessEndpointInput = $state(getConfiguredWitnessEndpoint() ?? '');
	let witnessReport = $state<WitnessCrossCheckReportView | null>(null);
	let reindexConversationId = $state('');
	let reindexConversationError = $state<string | null>(null);
	let reindexConvoInputEl = $state<HTMLInputElement | null>(null);
	let devicePendingApproval = $state(false);
	let canRegisterPasskeyPrf = $state(false);
	let passkeyReason = $state<string | null>(null);
	let storagePersistence = $state<StoragePersistence | null>(null);
	let statusBanner = $state<string | null>(null);
	let errorBanner = $state<string | null>(null);
	let busy = $state(false);
	let busyLabel = $state<string | null>(null);
	let initializedForDid = $state<string | null>(null);
	let accountSession = 0;

	const spacesGate = $derived(
		evaluateSpacesGateForUi(pdsSupportsSpaces, grantedScopes, activeDid ?? '')
	);
	const effectiveCurrentDeviceId = $derived(status?.current_device_id ?? currentDeviceId);
	const devices = $derived(normalizeLabyrinthDeviceList(status, effectiveCurrentDeviceId));
	const currentDeviceEntry = $derived(devices.find((d) => d.isCurrent) ?? null);
	const healthSummary = $derived(deriveBackupHealthSummary(status));
	const canAcknowledgeRecoveryAttention = $derived(
		$runtimeCapabilities.recoveryAttentionAcknowledgement
	);
	const preferPasskey = $derived(
		canRegisterPasskeyPrf && (!isTauri || (status?.active_device_ids.length ?? 0) > 1)
	);
	const flags = $derived(
		deriveBackupEnrollmentFlags($chatEnrollment, status, devicePendingApproval, currentDeviceEntry)
	);
	const bannerItems = $derived.by<StatusBannerItem[]>(() => {
		const items: StatusBannerItem[] = [];
		if (busy && busyLabel) {
			items.push({ id: 'busy', tone: 'info', message: busyLabel });
		}
		if ($chatEnrollment.state === 'enrolling') {
			items.push({ id: 'enrolling', tone: 'info', message: 'Setting up encryption…' });
		}
		if (devicePendingApproval || currentDeviceEntry?.status === 'pending_approval') {
			items.push({ id: 'pending-approval', tone: 'warn', message: DEVICE_AWAITING_APPROVAL_COPY });
		}
		if (statusBanner) {
			items.push({ id: 'status', tone: 'ok', message: statusBanner });
		}
		if (errorBanner) {
			items.push({ id: 'error', tone: 'err', message: errorBanner });
		}
		return items;
	});

	function requireAuthenticatedDid(): string {
		if (!activeDid) {
			throw new Error('Sign in to manage your encrypted backup.');
		}
		return normalizeAccountDid(activeDid);
	}

	async function applyAccountStatus(
		did: string,
		session: number,
		next: LabyrinthBackupStatusView | null
	) {
		if (activeDid !== did || session !== accountSession) return false;
		const device = await getCurrentLabyrinthDeviceId(did);
		if (activeDid !== did || session !== accountSession) return false;
		status = next;
		currentDeviceId = device;
		return true;
	}

	async function refreshDeviceIdentityAndStatus(
		did: string,
		prefetchedStatus?: LabyrinthBackupStatusView | null,
		deviceList?: Promise<LabyrinthDeviceMetadataView[] | null>
	) {
		const session = accountSession;
		const [nextDeviceId, nextStatus, pendingApproval, liveDevices, passkeyMatch, witness] =
			await Promise.all([
				getCurrentLabyrinthDeviceId(did),
				prefetchedStatus !== undefined
					? Promise.resolve(prefetchedStatus)
					: getLabyrinthStatus(did),
				isLabyrinthDevicePendingApproval(did).catch(() => false),
				deviceList ?? listRegisteredLabyrinthDevices(did).catch(() => null),
				!isTauri
					? checkMatchingPasskeyBundlesForRestore(did).catch(() => ({
							hasMatchingPasskey: false,
							rpId: 'passkey.catbird.blue',
							allowCredentialIds: []
						}))
					: Promise.resolve({
							hasMatchingPasskey: false,
							rpId: 'passkey.catbird.blue',
							allowCredentialIds: []
						}),
				crossCheckWitness(did).catch(() => null)
			]);
		const resolvedStatus =
			nextStatus && Array.isArray(liveDevices) && liveDevices.length > 0
				? { ...nextStatus, devices: liveDevices }
				: nextStatus;
		if (activeDid !== did || session !== accountSession) return;
		currentDeviceId = nextDeviceId;
		devicePendingApproval = pendingApproval;
		hasMatchingRpPasskey = passkeyMatch.hasMatchingPasskey;
		witnessReport = witness;
		status = resolvedStatus;
		const snapshotDevices =
			Array.isArray(liveDevices) && liveDevices.length > 0
				? liveDevices
				: (resolvedStatus?.devices ?? liveDevices ?? undefined);
		void securityAlerts.refreshDevicesAndWitness(did, {
			currentDeviceId: nextDeviceId,
			devices: snapshotDevices,
			witnessReport: witness
		});
	}

	async function loadAccountLabyrinthState(did: string) {
		probingPds = true;
		const session = accountSession;
		// This browser already has an active, enrolled client. Its device directory
		// read is independent of the fresh Spaces probe. Keep first-time enrollment
		// and recovery on the probe-first path, and never reuse a list across visits.
		const enrollment = getChatEnrollment();
		const deviceList =
			!isTauri &&
			enrollment.did === did &&
			enrollment.state === 'active' &&
			spacesGate.missingScopes.length === 0 &&
			isMlsOptedInForDid(did)
				? prefetchOpenLabyrinthDevices(did)
				: undefined;
		try {
			const supported = await probePdsSpacesSupport();
			if (activeDid !== did || session !== accountSession) return;
			pdsSupportsSpaces = supported;
		} catch (err) {
			if (activeDid === did && session === accountSession) {
				errorBanner = plainBackupMessage(err);
			}
			return;
		} finally {
			if (activeDid === did && session === accountSession) probingPds = false;
		}
		let prefetchedStatus: LabyrinthBackupStatusView | null | undefined = undefined;
		if (isTauri) {
			try {
				const existingStatus = await getLabyrinthStatus(did);
				if (activeDid !== did || session !== accountSession) return;
				prefetchedStatus = existingStatus;
				optedIn = existingStatus !== null;
				setMlsOptedInForDid(did, optedIn);
			} catch {
				optedIn = isMlsOptedInForDid(did);
			}
		} else {
			optedIn = isMlsOptedInForDid(did);
		}
		if (optedIn) {
			try {
				await refreshDeviceIdentityAndStatus(did, prefetchedStatus, deviceList);
				if (activeDid !== did || session !== accountSession) return;
				if (!isTauri && (await isLabyrinthDeviceRecordPending(did))) {
					if (activeDid === did && session === accountSession) {
						errorBanner = DEVICE_RECORD_PENDING_MESSAGE;
					}
				}
			} catch (err) {
				if (activeDid === did && session === accountSession) {
					errorBanner = plainBackupMessage(err);
				}
			}
		} else {
			status = null;
			currentDeviceId = null;
		}
	}

	onMount(() =>
		onDeviceRecordSaved((did) => {
			if (!activeDid || normalizeAccountDid(activeDid) !== did) return;
			if (errorBanner === DEVICE_RECORD_PENDING_MESSAGE) errorBanner = null;
			statusBanner = 'Encrypted backup is on for this device.';
			void refreshDeviceIdentityAndStatus(activeDid).catch(() => {});
			void conversations.load();
		})
	);

	onMount(async () => {
		if (isTauri) {
			canRegisterPasskeyPrf = false;
			passkeyReason =
				'Passkeys work in the Catbird Chat web app. On this device, use a recovery code or approve it from another device.';
		} else {
			const prfCap = await detectPasskeyPrfCapability();
			canRegisterPasskeyPrf = prfCap.canRegisterPasskeyPrf;
			passkeyReason = prfCap.reason;
			storagePersistence = await readStoragePersistence();
		}
	});

	$effect(() => {
		const did = activeDid;
		if (initializedForDid !== did) {
			accountSession += 1;
			displayedCode = null;
			restoreCodeInput = '';
			restoreCodeError = null;
			reindexConversationId = '';
			reindexConversationError = null;
			currentDeviceId = null;
			devicePendingApproval = false;
			pdsSupportsSpaces = false;
			optedIn = false;
			status = null;
			errorBanner = null;
			statusBanner = null;
		}
		if (!did) {
			initializedForDid = null;
			return;
		}
		if (initializedForDid !== did) {
			initializedForDid = did;
			void loadAccountLabyrinthState(did);
		}
	});

	async function handleUpgradeScopes() {
		busy = true;
		errorBanner = null;
		statusBanner = null;
		try {
			requireAuthenticatedDid();
			const targetScopes =
				spacesGate.missingScopes.length > 0
					? spacesGate.missingScopes
					: REQUIRED_LABYRINTH_OAUTH_SCOPES;
			await auth.upgradeScopes(targetScopes, '/settings/backup');
		} catch (err) {
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}

	async function handleRetryEnroll() {
		const session = accountSession;
		busy = true;
		busyLabel = 'Setting up encryption…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			await ensureChatEnrolled(did, grantedScopes);
			if (session !== accountSession) return;
			optedIn = true;
			await refreshDeviceIdentityAndStatus(did);
			await conversations.load();
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	async function handleSyncBackfillNow() {
		const session = accountSession;
		busy = true;
		busyLabel = 'Syncing your history. The first sync can take a minute or two…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			if (supportsLabyrinthArchiveRestore) {
				const summary = await restoreArchivedLabyrinthConversations(did);
				if (activeDid !== did || session !== accountSession) return;
				await refreshDeviceIdentityAndStatus(did);
				if (activeDid !== did || session !== accountSession) return;
				await conversations.load();
				statusBanner = `History synced. Restored ${summary.messagesRestored} message(s) across ${summary.conversationsRestored} conversation(s).`;
				if (summary.errors.length > 0) {
					errorBanner = plainBackupMessage(summary.errors.join(' | '));
				}
			} else {
				const result = await syncLabyrinthBackfill(did);
				if (activeDid !== did || session !== accountSession) return;
				await refreshDeviceIdentityAndStatus(did, result.status);
				if (activeDid !== did || session !== accountSession) return;
				await conversations.load();
				const banners = deriveWebBackfillSyncBanners(result);
				statusBanner = banners.statusBanner;
				errorBanner = banners.errorBanner;
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	async function handleGenerateRecoveryCode() {
		if (flags.protectionBlocked) {
			errorBanner = PROTECTION_UNAVAILABLE_COPY;
			return;
		}
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const session = accountSession;
			displayedCode = null;
			const code = await setupLabyrinthRecoveryCode(did);
			if (activeDid !== did || session !== accountSession) return;
			displayedCode = { did, code };
			await refreshDeviceIdentityAndStatus(did);
			void refreshChatEnrollment(did).catch(() => {});
			statusBanner = 'Recovery code created. Save it somewhere safe before closing.';
		} catch (err) {
			errorBanner = plainBackupMessage(
				err,
				'We could not create a recovery code. Check your connection and try again.'
			);
		} finally {
			busy = false;
		}
	}

	async function handleAcknowledgeRecoveryAttention() {
		if (busy) return;
		const session = accountSession;
		busy = true;
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const outcome = await executeRecoveryAttentionAcknowledgement({
				did,
				canAcknowledge: canAcknowledgeRecoveryAttention,
				acknowledge: acknowledgeRecoveryAttention
			});
			if (activeDid !== did || session !== accountSession) return;
			if (!outcome.ok) {
				errorBanner = outcome.errorBanner;
				return;
			}
			const applied = await applyAccountStatus(did, session, outcome.nextStatus);
			if (!applied) return;
			displayedCode = null;
			statusBanner = outcome.statusBanner;
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}

	function handleDismissRecoveryCode() {
		if (canAcknowledgeRecoveryAttention) {
			void handleAcknowledgeRecoveryAttention();
			return;
		}
		displayedCode = null;
	}

	async function handleRestoreRecoveryCode(event: SubmitEvent) {
		event.preventDefault();
		const cleanedCode = cleanRecoveryCode(restoreCodeInput);
		const validation = validateRecoveryCodeInput(cleanedCode);
		if (!validation.valid) {
			restoreCodeError = validation.errors.restoreCode ?? null;
			if (validation.announcement) {
				announce(validation.announcement, 'assertive');
			}
			restoreCodeInputEl?.focus();
			return;
		}
		restoreCodeError = null;
		const session = accountSession;
		busy = true;
		busyLabel = 'Restoring your history from your recovery code. This can take a few seconds…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const nextStatus = await restoreWithLabyrinthRecoveryCode(did, cleanedCode);
			if (activeDid !== did || session !== accountSession) return;
			await refreshDeviceIdentityAndStatus(did, nextStatus);
			if (activeDid !== did || session !== accountSession) return;
			await refreshChatEnrollment(did);
			await conversations.load();
			restoreCodeInput = '';
			statusBanner = 'Backup restored. Your history is syncing.';
			if (devicePendingApproval) {
				errorBanner = RESTORED_BUT_AWAITING_APPROVAL_COPY;
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(
				err,
				'We could not restore with that code. Check it and try again.'
			);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	async function handleRegisterPasskeyPrf() {
		if (flags.protectionBlocked) {
			errorBanner = PROTECTION_UNAVAILABLE_COPY;
			return;
		}
		const session = accountSession;
		busy = true;
		errorBanner = null;
		try {
			const canonicalDid = requireAuthenticatedDid();
			const challenge = crypto.getRandomValues(new Uint8Array(32));
			const prfSalt = await deriveLabyrinthPrfSalt(canonicalDid);
			const userId = createLabyrinthPasskeyUserId();
			const rpId = resolveLabyrinthPasskeyRpId(
				typeof window !== 'undefined' ? window.location.hostname : undefined
			);

			const cred = (await navigator.credentials.create({
				publicKey: {
					challenge: challenge as BufferSource,
					rp: { name: 'Catbird Chat', id: rpId },
					user: {
						id: userId as BufferSource,
						name: canonicalDid,
						displayName: $auth.user?.displayName ?? $auth.user?.handle ?? canonicalDid
					},
					pubKeyCredParams: [
						{ alg: -7, type: 'public-key' },
						{ alg: -8, type: 'public-key' },
						{ alg: -257, type: 'public-key' }
					],
					authenticatorSelection: {
						authenticatorAttachment: 'platform',
						residentKey: 'required',
						userVerification: 'required'
					},
					extensions: {
						prf: {
							eval: {
								first: prfSalt as BufferSource
							}
						}
					} as AuthenticationExtensionsClientInputs
				}
			})) as PublicKeyCredential | null;

			if (!cred) {
				throw new Error("The passkey didn't finish saving. Try again.");
			}

			await requireBackupEligiblePasskey(
				(cred.response as AuthenticatorAttestationResponse).getAuthenticatorData?.(),
				rpId,
				'registration'
			);
			const ext = cred.getClientExtensionResults() as {
				prf?: { results?: { first?: ArrayBuffer } };
			};
			const prfBytes = ext.prf?.results?.first ? new Uint8Array(ext.prf.results.first) : null;
			if (!prfBytes || prfBytes.byteLength !== 32) {
				throw new Error("This passkey can't unlock your backup. Use a recovery code instead.");
			}

			if (activeDid !== canonicalDid || session !== accountSession) return;
			const nextStatus = await registerLabyrinthPasskeyPrf(
				canonicalDid,
				new Uint8Array(cred.rawId),
				prfBytes,
				rpId
			);
			if (!(await applyAccountStatus(canonicalDid, session, nextStatus))) return;
			void refreshChatEnrollment(canonicalDid).catch(() => {});
			statusBanner = 'Passkey added. It can now unlock your backup.';
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(new Error(mapWebAuthnErrorToMessage(err)));
		} finally {
			busy = false;
		}
	}

	async function handleRestorePasskeyPrf() {
		const session = accountSession;
		busy = true;
		errorBanner = null;
		try {
			const canonicalDid = requireAuthenticatedDid();
			const { rpId, allowCredentialIds } =
				await checkMatchingPasskeyBundlesForRestore(canonicalDid);
			const { credentialId, prfOutput32 } = await performPasskeyPrfAssertion({
				did: canonicalDid,
				rpId,
				allowCredentialIds: allowCredentialIds.length > 0 ? allowCredentialIds : undefined
			});
			if (activeDid !== canonicalDid || session !== accountSession) return;
			const nextStatus = await restoreWithLabyrinthPasskeyPrf(
				canonicalDid,
				credentialId,
				prfOutput32
			);
			if (activeDid !== canonicalDid || session !== accountSession) return;
			await refreshDeviceIdentityAndStatus(canonicalDid, nextStatus);
			if (activeDid !== canonicalDid || session !== accountSession) return;
			await refreshChatEnrollment(canonicalDid);
			await conversations.load();
			statusBanner = 'Backup restored with your passkey. Your history is syncing.';
			if (devicePendingApproval) {
				errorBanner = RESTORED_BUT_AWAITING_APPROVAL_COPY;
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = plainBackupMessage(new Error(mapWebAuthnErrorToMessage(err)));
		} finally {
			busy = false;
		}
	}

	async function handleSaveWitnessEndpoint(event: SubmitEvent) {
		event.preventDefault();
		if (!activeDid) return;
		busy = true;
		errorBanner = null;
		try {
			const clean = witnessEndpointInput.trim() || null;
			await setWitnessEndpoint(activeDid, clean);
			witnessReport = await crossCheckWitness(activeDid);
			void securityAlerts.refreshDevicesAndWitness(activeDid, {
				currentDeviceId: effectiveCurrentDeviceId ?? undefined,
				devices: status?.devices,
				witnessReport
			});
			statusBanner = clean ? 'Witness endpoint saved and checked.' : 'Witness endpoint cleared.';
		} catch (err) {
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}

	async function handleRestoreConversationFromArchive() {
		if (!supportsLabyrinthArchiveRestore) {
			errorBanner = 'Restoring archived conversations is not yet available in browser builds.';
			return;
		}
		const validation = validateReindexConversationId(reindexConversationId);
		if (!validation.valid) {
			reindexConversationError = validation.errors.conversationId ?? null;
			if (validation.announcement) {
				announce(validation.announcement, 'assertive');
			}
			reindexConvoInputEl?.focus();
			return;
		}
		reindexConversationError = null;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const targetConvo = reindexConversationId.trim();
			const restored = await restoreLabyrinthConversationHistory(did, targetConvo);
			await refreshDeviceIdentityAndStatus(did);
			await conversations.load();
			reindexConversationId = '';
			statusBanner = `Restored ${restored} message(s) from your backup.`;
		} catch (err) {
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}

	async function handleVerifyAndReindexHistory(event: SubmitEvent) {
		event.preventDefault();
		const validation = validateReindexConversationId(reindexConversationId);
		if (!validation.valid) {
			reindexConversationError = validation.errors.conversationId ?? null;
			if (validation.announcement) {
				announce(validation.announcement, 'assertive');
			}
			reindexConvoInputEl?.focus();
			return;
		}
		reindexConversationError = null;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const targetConvo = reindexConversationId.trim();
			const reindexed = await verifyAndReindexLabyrinthHistory(did, targetConvo);
			await refreshDeviceIdentityAndStatus(did);
			await conversations.load();
			reindexConversationId = '';
			statusBanner = `Verified and re-indexed ${reindexed} message(s).`;
		} catch (err) {
			errorBanner = plainBackupMessage(err);
		} finally {
			busy = false;
		}
	}
</script>

<div class="panel-stack">
	<StatusBannerRegion items={bannerItems} />

	<BackupStatusSection
		{probingPds}
		needsAttention={flags.needsAttention}
		{spacesGate}
		enrollState={$chatEnrollment.state}
		enrollMessage={$chatEnrollment.message}
		{optedIn}
		{status}
		isProtected={flags.isProtected}
		protectedBy={flags.protectedBy}
		protectionBlocked={flags.protectionBlocked}
		{canRegisterPasskeyPrf}
		{storagePersistence}
		{healthSummary}
		{busy}
		onSyncNow={handleSyncBackfillNow}
		onUpgradeScopes={handleUpgradeScopes}
		onRetryEnroll={handleRetryEnroll}
		onCreateRecoveryCode={handleGenerateRecoveryCode}
		onAddPasskey={handleRegisterPasskeyPrf}
		onAcknowledgeRecoveryAttention={canAcknowledgeRecoveryAttention
			? handleAcknowledgeRecoveryAttention
			: undefined}
	/>

	<BackupProtectionSection
		{optedIn}
		{busy}
		protectionBlocked={flags.protectionBlocked}
		isProtected={flags.isProtected}
		{preferPasskey}
		{canRegisterPasskeyPrf}
		{hasMatchingRpPasskey}
		hasPasskeyPrf={Boolean(status?.has_passkey_prf)}
		{passkeyReason}
		{generatedRecoveryCode}
		{userHandle}
		bind:restoreCodeInput
		{restoreCodeError}
		bind:restoreCodeInputEl
		onClearRestoreCodeError={() => {
			restoreCodeError = null;
		}}
		onRegisterPasskey={handleRegisterPasskeyPrf}
		onGenerateRecoveryCode={handleGenerateRecoveryCode}
		onDismissRecoveryCode={handleDismissRecoveryCode}
		onRestorePasskey={handleRestorePasskeyPrf}
		onRestoreRecoveryCode={handleRestoreRecoveryCode}
	/>

	<details class="settings-card technical-details">
		<summary class="technical-summary">
			<Icon name="chevron-right" size={16} class="details-chevron" />
			<span>Technical details</span>
		</summary>
		<div class="technical-body">
			{#if status}
				<dl class="status-grid">
					<div>
						<dt>Backup space</dt>
						<dd><code class="mono-inline">{status.mailbox_space_uri}</code></dd>
					</div>
					<div>
						<dt>Version (epoch)</dt>
						<dd class="tabular-nums">{status.epoch_seq}</dd>
					</div>
					<div>
						<dt>Recovery code</dt>
						<dd>{status.has_recovery_code ? 'Set' : 'Not set'}</dd>
					</div>
					<div>
						<dt>Passkey</dt>
						<dd>{status.has_passkey_prf ? 'Added' : 'Not added'}</dd>
					</div>
					<div>
						<dt>Device ID</dt>
						<dd><code class="mono-inline">{effectiveCurrentDeviceId ?? '—'}</code></dd>
					</div>
				</dl>
			{/if}
			<p class="hint">
				Cipher suite: MLS_128_MLKEM768X25519_AES128GCM (0x0010), encrypted history archive, CPace +
				ML-KEM-768 device linking.
			</p>
			<form class="inline-form form-divider" onsubmit={handleSaveWitnessEndpoint}>
				<label for="witness-endpoint-input">
					Witness endpoint (optional read-only cross-check)
				</label>
				<div class="input-row">
					<input
						id="witness-endpoint-input"
						type="url"
						autocomplete="off"
						spellcheck="false"
						placeholder="https://witness.example.com"
						bind:value={witnessEndpointInput}
						disabled={!optedIn || busy}
					/>
					<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
						Save &amp; check
					</button>
				</div>
				{#if witnessReport?.witness_available}
					<p class="hint">
						{witnessReport.anomalies_detected
							? `Witness anomaly detected: ${witnessReport.recorded_anomalies.join(', ') || 'device mismatch'}`
							: 'Witness cross-check passed with zero anomalies.'}
					</p>
				{/if}
			</form>
			<form class="inline-form form-divider" onsubmit={handleVerifyAndReindexHistory} novalidate>
				<FormField
					id="reindex-convo-input"
					label="Conversation ID"
					labelClass="inline-form-label"
					error={reindexConversationError}
				>
					{#snippet children(field)}
						<div class="input-row">
							<input
								bind:this={reindexConvoInputEl}
								id={field.id}
								type="text"
								autocomplete="off"
								spellcheck="false"
								placeholder="00000000-0000-4000-8000-000000000000"
								bind:value={reindexConversationId}
								oninput={() => {
									reindexConversationError = null;
								}}
								aria-invalid={field.ariaInvalid}
								aria-describedby={field.describedBy}
								disabled={!optedIn || busy}
							/>
							{#if supportsLabyrinthArchiveRestore}
								<button
									type="button"
									class="catmos-btn-primary"
									disabled={!optedIn || busy}
									onclick={handleRestoreConversationFromArchive}
								>
									Restore from archive
								</button>
							{/if}
							<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
								Verify and re-index
							</button>
						</div>
					{/snippet}
				</FormField>
				{#if !supportsLabyrinthArchiveRestore}
					<p class="hint">
						Restoring archived conversation history from your encrypted backup is currently
						available in the desktop app.
					</p>
				{/if}
			</form>
		</div>
	</details>
</div>

<style>
	.panel-stack {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.settings-card {
		padding: var(--space-4);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
		min-inline-size: 0;
	}

	.technical-summary {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2rem, var(--touch-min));
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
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
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding-block-start: var(--space-4);
		margin-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
	}

	.status-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr));
		gap: var(--space-3) var(--space-4);
	}

	.status-grid dt {
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--text-muted);
	}

	.status-grid dd {
		margin-block-start: 2px;
		font-size: var(--text-sm);
		font-weight: 500;
		color: var(--text-primary);
		word-break: break-word;
	}

	.mono-inline {
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		word-break: break-all;
	}

	.hint {
		font-size: var(--text-xs);
		color: var(--text-muted);
		line-height: 1.48;
		overflow-wrap: anywhere;
	}

	.inline-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.form-divider {
		padding-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
	}

	.inline-form label,
	.inline-form :global(.inline-form-label) {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.input-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.input-row input {
		flex: 1 1 12rem;
		min-inline-size: 0;
		min-block-size: max(2.375rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-radius: var(--radius-md);
		border: 1px solid var(--border-input);
		background: var(--bg-input);
		color: var(--text-primary);
		font-family: var(--font-mono);
		font-size: var(--text-sm);
	}

	.input-row input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: none;
	}
</style>
