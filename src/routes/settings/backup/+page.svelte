<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import Icon from '#lib/components/Icon.svelte';
	import QrApprovalSheet from '#lib/components/QrApprovalSheet.svelte';
	import QrCodeSvg from '#lib/components/QrCodeSvg.svelte';
	import QrScannerPanel from '#lib/components/QrScannerPanel.svelte';
	import { useDialogLightDismiss } from '#lib/utils/dialog.ts';
	import { auth, authRestoreSettled } from '#lib/stores/auth.ts';
	import { signedInPageGate } from '#lib/auth-gate.ts';
	import { humanizeWasmError } from '#lib/wasm-recovery.ts';
	import { conversations } from '#lib/stores/conversations.ts';
	import { normalizeAccountDid, tryNormalizeAccountDid } from '#lib/did.ts';
	import { chatEnrollment } from '#lib/stores/enrollment.ts';
	import { securityAlerts } from '#lib/stores/security-alerts.ts';
	import {
		buildPairingUri,
		checkMatchingPasskeyBundlesForRestore,
		parsePairingUri,
		pollDevicePairing
	} from '#lib/backup-actions.ts';
	import {
		DEVICE_AWAITING_APPROVAL_COPY,
		PROTECTION_UNAVAILABLE_COPY,
		REPLACE_RECOVERY_CODE_CONFIRM,
		RESTORED_BUT_AWAITING_APPROVAL_COPY,
		STORAGE_NOT_PERSISTENT_COPY
	} from '#lib/backup-copy.ts';
	import { readStoragePersistence, type StoragePersistence } from '#lib/storage-persistence.ts';
	import {
		approveLabyrinthSiblingDevice,
		cancelOtcPairing,
		completeLabyrinthOtcPairing,
		crossCheckWitness,
		DEVICE_RECORD_PENDING_MESSAGE,
		ensureChatEnrolled,
		getConfiguredWitnessEndpoint,
		getCurrentLabyrinthDeviceId,
		getLabyrinthStatus,
		initiateLabyrinthOtcPairing,
		isLabyrinthDevicePendingApproval,
		isLabyrinthDeviceRecordPending,
		onDeviceRecordSaved,
		isTauri,
		listPendingOtcSessions,
		listRegisteredLabyrinthDevices,
		probePdsSpacesSupport,
		qrRendezvousScanOffer,
		registerLabyrinthPasskeyPrf,
		respondLiveLabyrinthOtcPairing,
		restoreArchivedLabyrinthConversations,
		restoreLabyrinthConversationHistory,
		restoreWithLabyrinthPasskeyPrf,
		restoreWithLabyrinthRecoveryCode,
		revokeRegisteredLabyrinthDeviceLive,
		setWitnessEndpoint,
		setupLabyrinthRecoveryCode,
		startLiveLabyrinthOtcPairing,
		startOtcPairingWithGeneratedCode,
		syncLabyrinthBackfill,
		verifyAndReindexLabyrinthHistory,
		type LabyrinthBackupStatusView,
		type LiveOtcInitiationView,
		type OtcPairingOfferView,
		type PendingOtcSessionView,
		type QrRendezvousConfirmView,
		type QrRendezvousScannedView,
		type WitnessCrossCheckReportView
	} from '#lib/wasm.ts';
	import {
		assertCanRevokeLabyrinthDevice,
		createLabyrinthPasskeyUserId,
		deriveLabyrinthPrfSalt,
		deriveSiblingBackfillSummary,
		detectPasskeyPrfCapability,
		evaluateSpacesGateForUi,
		isMlsOptedInForDid,
		mapWebAuthnErrorToMessage,
		normalizeLabyrinthDeviceList,
		performPasskeyPrfAssertion,
		REQUIRED_LABYRINTH_OAUTH_SCOPES,
		resolveLabyrinthPasskeyRpId,
		requireBackupEligiblePasskey,
		setMlsOptedInForDid
	} from '#lib/labyrinth-ui.ts';

	const activeDid = $derived($auth.user?.did ? tryNormalizeAccountDid($auth.user.did) : null);

	let pdsSupportsSpaces = $state(false);
	let probingPds = $state(false);
	const grantedScopes = $derived($auth.user?.grantedScopes ?? []);
	// Hard load: the layout restores the session after this page mounts; wait for it.
	const authGate = $derived(
		signedInPageGate({
			hasUser: Boolean(activeDid),
			loading: $auth.loading,
			waitingForOAuth: $auth.waitingForOAuth,
			error: $auth.error,
			restoreSettled: $authRestoreSettled
		})
	);
	const spacesGate = $derived(
		evaluateSpacesGateForUi(pdsSupportsSpaces, grantedScopes, activeDid ?? '')
	);

	let optedIn = $state(false);
	let status = $state<LabyrinthBackupStatusView | null>(null);
	let currentDeviceId = $state<string | null>(null);
	let displayedCode = $state<{ did: string; code: string } | null>(null);
	const generatedRecoveryCode = $derived(
		displayedCode?.did === activeDid ? displayedCode?.code : null
	);
	let restoreCodeInput = $state('');
	let otcOffer = $state<OtcPairingOfferView | null>(null);
	let liveOtcSession = $state<LiveOtcInitiationView | null>(null);
	let otcPairingUri = $state('');
	let otcPollTimer: ReturnType<typeof setInterval> | null = null;
	let pendingOtcSessions = $state<PendingOtcSessionView[]>([]);
	let scannedQrOffer = $state<QrRendezvousScannedView | null>(null);
	let hasMatchingRpPasskey = $state(true);
	let witnessEndpointInput = $state(getConfiguredWitnessEndpoint() ?? '');
	let witnessReport = $state<WitnessCrossCheckReportView | null>(null);
	let otcInput = $state('');
	let otcResponderSessionId = $state('');
	let otcResponderCode = $state('');
	let reindexConversationId = $state('');
	let devicePendingApproval = $state(false);
	let canRegisterPasskeyPrf = $state(false);
	let passkeyReason = $state<string | null>(null);
	let storagePersistence = $state<StoragePersistence | null>(null);
	const preferPasskey = $derived(
		canRegisterPasskeyPrf && (!isTauri || (status?.active_device_ids.length ?? 0) > 1)
	);
	let statusBanner = $state<string | null>(null);
	let errorBanner = $state<string | null>(null);
	let busy = $state(false);
	let busyLabel = $state<string | null>(null);
	let initializedForDid = $state<string | null>(null);
	let accountSession = 0;

	let pendingRevokeDeviceId = $state<string | null>(null);
	let revokeDialogEl: HTMLDialogElement | undefined = $state(undefined);
	let deleteAccountDialogEl: HTMLDialogElement | undefined = $state(undefined);

	const effectiveCurrentDeviceId = $derived(status?.current_device_id ?? currentDeviceId);
	const devices = $derived(normalizeLabyrinthDeviceList(status, effectiveCurrentDeviceId));
	const currentDeviceEntry = $derived(devices.find((d) => d.isCurrent) ?? null);
	const backfillSummary = $derived(deriveSiblingBackfillSummary(status));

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

	async function refreshDeviceIdentityAndStatus(did: string) {
		const session = accountSession;
		const nextDeviceId = await getCurrentLabyrinthDeviceId(did);
		const nextStatus = await getLabyrinthStatus(did);
		let pendingApproval = false;
		try {
			pendingApproval = await isLabyrinthDevicePendingApproval(did);
		} catch {
			pendingApproval = false;
		}
		if (nextStatus) {
			try {
				const liveDevices = await listRegisteredLabyrinthDevices(did);
				if (Array.isArray(liveDevices) && liveDevices.length > 0) {
					nextStatus.devices = liveDevices;
				}
			} catch {
				// Keep local status snapshot when offline
			}
		}
		const [pendingSessions, passkeyMatch, witness] = await Promise.all([
			listPendingOtcSessions(did).catch(() => []),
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
		if (activeDid !== did || session !== accountSession) return;
		currentDeviceId = nextDeviceId;
		devicePendingApproval = pendingApproval;
		pendingOtcSessions = pendingSessions;
		hasMatchingRpPasskey = passkeyMatch.hasMatchingPasskey;
		witnessReport = witness;
		status = nextStatus;
		void securityAlerts.refreshDevicesAndWitness(did);
	}

	function stopOtcPolling() {
		if (otcPollTimer !== null) {
			clearInterval(otcPollTimer);
			otcPollTimer = null;
		}
	}

	onDestroy(() => {
		stopOtcPolling();
	});

	async function loadAccountLabyrinthState(did: string) {
		probingPds = true;
		const session = accountSession;
		try {
			const supported = await probePdsSpacesSupport();
			if (activeDid !== did || session !== accountSession) return;
			pdsSupportsSpaces = supported;
		} catch (err) {
			if (activeDid === did && session === accountSession) errorBanner = String(err);
			return;
		} finally {
			if (activeDid === did && session === accountSession) probingPds = false;
		}
		if (isTauri) {
			try {
				const existingStatus = await getLabyrinthStatus(did);
				if (activeDid !== did || session !== accountSession) return;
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
				await refreshDeviceIdentityAndStatus(did);
				if (!isTauri && (await isLabyrinthDeviceRecordPending(did))) {
					if (activeDid === did && session === accountSession) {
						errorBanner = DEVICE_RECORD_PENDING_MESSAGE;
					}
				}
			} catch (err) {
				errorBanner = err instanceof Error ? err.message : String(err);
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
			// Read only: enrollment is what asks the browser to keep the data.
			storagePersistence = await readStoragePersistence();
		}

		// The layout normally runs the restore; only start one if nobody has (e.g. Tauri deep link).
		if (!activeDid && !$auth.loading && !$authRestoreSettled) {
			await auth.tryRestore();
		}
	});

	$effect(() => {
		const did = activeDid;
		if (initializedForDid !== did) {
			accountSession += 1;
			displayedCode = null;
			otcOffer = null;
			liveOtcSession = null;
			otcInput = '';
			otcResponderSessionId = '';
			otcResponderCode = '';
			restoreCodeInput = '';
			reindexConversationId = '';
			pendingRevokeDeviceId = null;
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
			pdsSupportsSpaces = false;
			optedIn = false;
			status = null;
			currentDeviceId = null;
			return;
		}
		if (initializedForDid !== did) {
			initializedForDid = did;
			void loadAccountLabyrinthState(did);
		}
	});

	function formatDeviceTimestamp(iso: string | null): string {
		if (!iso) return '—';
		const parsed = new Date(iso);
		if (Number.isNaN(parsed.getTime())) return iso;
		return parsed.toLocaleString();
	}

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
			errorBanner = err instanceof Error ? err.message : String(err);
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
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	const enrollState = $derived($chatEnrollment.state);
	const needsAttention = $derived(
		enrollState === 'error' || enrollState === 'needs_restore' || enrollState.startsWith('blocked_')
	);
	const protectionBlocked = $derived(
		enrollState === 'needs_restore' ||
			devicePendingApproval ||
			currentDeviceEntry?.status === 'pending_approval'
	);
	const isProtected = $derived(
		Boolean($chatEnrollment.protected || status?.has_recovery_code || status?.has_passkey_prf)
	);
	const protectedBy = $derived(
		status?.has_passkey_prf ? 'a passkey' : status?.has_recovery_code ? 'a recovery code' : null
	);

	async function handleSyncBackfillNow() {
		const session = accountSession;
		busy = true;
		busyLabel = 'Syncing your history. The first sync can take a minute or two…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			if (isTauri) {
				const summary = await restoreArchivedLabyrinthConversations(did);
				const nextStatus = await getLabyrinthStatus(did);
				if (!(await applyAccountStatus(did, session, nextStatus))) return;
				await refreshDeviceIdentityAndStatus(did);
				await conversations.load();
				statusBanner = `History synced. Restored ${summary.messagesRestored} message(s) across ${summary.conversationsRestored} conversation(s).`;
				if (summary.errors.length > 0) {
					errorBanner = summary.errors.join(' | ');
				}
			} else {
				const nextStatus = await syncLabyrinthBackfill(did);
				if (!(await applyAccountStatus(did, session, nextStatus))) return;
				await conversations.load();
				statusBanner = 'History synced.';
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	async function handleGenerateRecoveryCode() {
		if (protectionBlocked) {
			errorBanner = PROTECTION_UNAVAILABLE_COPY;
			return;
		}
		if (
			isProtected &&
			typeof window !== 'undefined' &&
			!window.confirm(REPLACE_RECOVERY_CODE_CONFIRM)
		) {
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
			statusBanner = 'Recovery code created. Save it somewhere safe.';
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleRestoreRecoveryCode(event: SubmitEvent) {
		event.preventDefault();
		if (!restoreCodeInput.trim()) return;
		const session = accountSession;
		busy = true;
		busyLabel = 'Restoring your history from your recovery code. This can take a few seconds…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const nextStatus = await restoreWithLabyrinthRecoveryCode(did, restoreCodeInput.trim());
			if (!(await applyAccountStatus(did, session, nextStatus))) return;
			await refreshDeviceIdentityAndStatus(did);
			await conversations.load();
			restoreCodeInput = '';
			statusBanner = 'Backup restored. Your history is syncing.';
			if (devicePendingApproval) {
				errorBanner = RESTORED_BUT_AWAITING_APPROVAL_COPY;
			}
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	async function handleRegisterPasskeyPrf() {
		if (protectionBlocked) {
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
			statusBanner = 'Passkey added. It can now unlock your backup.';
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = mapWebAuthnErrorToMessage(err);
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
			const { credentialId, prfOutput32 } = await performPasskeyPrfAssertion({
				did: canonicalDid
			});
			if (activeDid !== canonicalDid || session !== accountSession) return;
			const nextStatus = await restoreWithLabyrinthPasskeyPrf(
				canonicalDid,
				credentialId,
				prfOutput32
			);
			if (!(await applyAccountStatus(canonicalDid, session, nextStatus))) return;
			await refreshDeviceIdentityAndStatus(canonicalDid);
			await conversations.load();
			statusBanner = 'Backup restored with your passkey. Your history is syncing.';
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = mapWebAuthnErrorToMessage(err);
		} finally {
			busy = false;
		}
	}

	function generateRandomSixDigitCode(): string {
		const buf = new Uint32Array(1);
		crypto.getRandomValues(buf);
		return String(buf[0] % 1_000_000).padStart(6, '0');
	}

	async function handleOfferOtc() {
		stopOtcPolling();
		busy = true;
		busyLabel = 'Getting a link code ready…';
		errorBanner = null;
		statusBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const session = accountSession;
			try {
				const started = await startOtcPairingWithGeneratedCode(did);
				if (activeDid !== did || session !== accountSession) return;
				liveOtcSession = {
					session_id_hex: started.session_id_hex,
					expires_at_ms: started.expires_at_ms,
					initiator_mlkem768_ek_len: started.initiator_mlkem768_ek_len
				};
				otcOffer = {
					six_digit_code: started.six_digit_code,
					formatted_code:
						started.formatted_code ||
						`${started.six_digit_code.slice(0, 3)} ${started.six_digit_code.slice(3)}`
				};
				otcPairingUri = buildPairingUri(started.session_id_hex, started.six_digit_code);
				otcInput = started.six_digit_code;
				statusBanner =
					'QR & link code ready. Scan or enter it on a device you already use — linking completes automatically.';
				const codeForPoll = started.six_digit_code;
				otcPollTimer = setInterval(async () => {
					if (activeDid !== did || session !== accountSession) {
						stopOtcPolling();
						return;
					}
					try {
						const res = await pollDevicePairing(did, codeForPoll);
						if (res.status === 'completed') {
							stopOtcPolling();
							otcOffer = null;
							liveOtcSession = null;
							otcPairingUri = '';
							await refreshDeviceIdentityAndStatus(did);
							await conversations.load();
							statusBanner = 'Device linked automatically. Your history is syncing.';
						} else if (res.status === 'expired') {
							stopOtcPolling();
							errorBanner = 'Link code expired. Generate a new code to try again.';
						}
					} catch {
						// retry on next poll tick
					}
				}, 2500);
				return;
			} catch (liveErr) {
				if (devicePendingApproval) {
					throw liveErr;
				}
			}
			const sixDigit = generateRandomSixDigitCode();
			try {
				const started = await startLiveLabyrinthOtcPairing(did, sixDigit);
				if (activeDid !== did || session !== accountSession) return;
				liveOtcSession = started;
				otcOffer = {
					six_digit_code: sixDigit,
					formatted_code: `${sixDigit.slice(0, 3)} ${sixDigit.slice(3)}`
				};
				otcPairingUri = buildPairingUri(started.session_id_hex, sixDigit);
				otcInput = sixDigit;
				statusBanner =
					'Link code ready. Enter it on a device you already use, then tap Finish linking here.';
				return;
			} catch (fallbackErr) {
				if (devicePendingApproval) throw fallbackErr;
			}
			const offer = await initiateLabyrinthOtcPairing(did);
			if (activeDid !== did || session !== accountSession) return;
			otcOffer = offer;
			liveOtcSession = null;
			otcPairingUri = '';
			otcInput = offer.six_digit_code;
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
			busyLabel = null;
		}
	}

	async function handleCancelOtc() {
		stopOtcPolling();
		otcOffer = null;
		liveOtcSession = null;
		otcPairingUri = '';
		if (activeDid) {
			await cancelOtcPairing(activeDid).catch(() => {});
		}
	}

	async function handleScannedQrPayload(raw: string) {
		errorBanner = null;
		statusBanner = null;
		const did = requireAuthenticatedDid();
		const parsedPair = parsePairingUri(raw);
		if (parsedPair) {
			busy = true;
			try {
				await respondLiveLabyrinthOtcPairing(did, parsedPair.sessionIdHex, parsedPair.code);
				await refreshDeviceIdentityAndStatus(did);
				statusBanner = 'Approved pairing link. Finish linking on your new device.';
			} catch (err) {
				errorBanner = err instanceof Error ? err.message : String(err);
			} finally {
				busy = false;
			}
			return;
		}
		busy = true;
		try {
			scannedQrOffer = await qrRendezvousScanOffer(raw);
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleQrApproved(_result: QrRendezvousConfirmView) {
		scannedQrOffer = null;
		statusBanner = 'New device approved. Encrypted backup handoff sent.';
		if (activeDid) {
			await refreshDeviceIdentityAndStatus(activeDid);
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
			void securityAlerts.refreshDevicesAndWitness(activeDid);
			statusBanner = clean
				? 'Firehose witness endpoint saved and checked.'
				: 'Firehose witness endpoint cleared.';
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleRespondLiveOtc(event: SubmitEvent) {
		event.preventDefault();
		if (!otcResponderSessionId.trim() || !otcResponderCode.trim()) return;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			await respondLiveLabyrinthOtcPairing(
				did,
				otcResponderSessionId.trim(),
				otcResponderCode.trim()
			);
			await refreshDeviceIdentityAndStatus(did);
			otcResponderSessionId = '';
			otcResponderCode = '';
			statusBanner = 'Link code sent. Finish linking on the new device.';
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleRestoreConversationFromArchive() {
		if (!reindexConversationId.trim()) return;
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
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleVerifyAndReindexHistory(event: SubmitEvent) {
		event.preventDefault();
		if (!reindexConversationId.trim()) return;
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
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleCompleteOtc(event: SubmitEvent) {
		event.preventDefault();
		if (!otcInput.trim()) return;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			await completeLabyrinthOtcPairing(did, otcInput.trim());
			await refreshDeviceIdentityAndStatus(did);
			await conversations.load();
			otcInput = '';
			statusBanner = 'Device linked. Your history is syncing.';
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	async function handleApproveSiblingDevice(deviceId: string) {
		const session = accountSession;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const nextStatus = await approveLabyrinthSiblingDevice(did, deviceId);
			if (!(await applyAccountStatus(did, session, nextStatus))) return;
			statusBanner = 'Device approved.';
		} catch (err) {
			if (session !== accountSession) return;
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	function promptRevokeDevice(deviceId: string) {
		try {
			assertCanRevokeLabyrinthDevice(deviceId, effectiveCurrentDeviceId);
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
			return;
		}
		pendingRevokeDeviceId = deviceId;
		revokeDialogEl?.showModal();
	}

	async function handleRevokeDialogClose() {
		if (revokeDialogEl?.returnValue !== 'confirm' || !pendingRevokeDeviceId) {
			pendingRevokeDeviceId = null;
			return;
		}
		const target = pendingRevokeDeviceId;
		pendingRevokeDeviceId = null;
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			const session = accountSession;
			assertCanRevokeLabyrinthDevice(target, effectiveCurrentDeviceId);
			displayedCode = null;
			const report = await revokeRegisteredLabyrinthDeviceLive(did, target);
			if (activeDid !== did || session !== accountSession) return;
			if (report.rekeyed_recovery_code) displayedCode = { did, code: report.rekeyed_recovery_code };
			await refreshDeviceIdentityAndStatus(did);
			if (activeDid === did) {
				statusBanner = report.labyrinth_rotated
					? 'Device removed and backup keys changed.'
					: 'Device removed.';
			}
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}

	function promptDeleteAccountData() {
		deleteAccountDialogEl?.showModal();
	}

	async function handleDeleteAccountDialogClose() {
		if (deleteAccountDialogEl?.returnValue !== 'confirm') {
			return;
		}
		busy = true;
		errorBanner = null;
		try {
			const did = requireAuthenticatedDid();
			await auth.deleteAccountData(did);
			optedIn = false;
			status = null;
			goto('/');
		} catch (err) {
			errorBanner = err instanceof Error ? err.message : String(err);
		} finally {
			busy = false;
		}
	}
</script>

<div class="backup-page">
	<nav class="backup-topbar" aria-label="Back navigation">
		<div class="backup-topbar-inner">
			<a class="back-btn" href="/">
				<Icon name="chevron-left" size={16} />
				<span>Back to chat</span>
			</a>
		</div>
	</nav>

	<section class="labyrinth-settings" aria-labelledby="labyrinth-page-title">
		<header class="page-header">
			<h1 id="labyrinth-page-title">Encrypted backup</h1>
			<p class="subtitle">
				Encrypted backups on ATProto Spaces. Only your devices can unlock them.
			</p>
		</header>

		{#if authGate === 'restoring'}
			<section class="card gate-loading" role="status" aria-live="polite">
				<progress class="catmos-progress" aria-label="Restoring your session"></progress>
				<p class="gate-copy">Restoring your session…</p>
			</section>
		{:else if authGate === 'restore_failed'}
			<section class="card" aria-labelledby="restore-failed-heading">
				<h2 id="restore-failed-heading">Couldn’t restore your session</h2>
				<p class="gate-copy">{humanizeWasmError($auth.error)}</p>
				<div class="button-row">
					<button type="button" class="catmos-btn-secondary" onclick={() => void auth.tryRestore()}>
						Try again
					</button>
					<a class="catmos-btn-ghost" href="/">Go to sign in</a>
				</div>
			</section>
		{:else if !activeDid}
			<section class="card" aria-labelledby="auth-required-heading">
				<h2 id="auth-required-heading">Sign in first</h2>
				<p class="gate-copy">Sign in with Bluesky to manage your backup and your devices.</p>
				<div class="button-row">
					<a class="catmos-btn-primary" href="/">Go to sign in</a>
				</div>
			</section>
		{:else}
			{#if (busy && busyLabel) || enrollState === 'enrolling' || devicePendingApproval || currentDeviceEntry?.status === 'pending_approval' || statusBanner || errorBanner}
				<div class="banner-stack">
					{#if busy && busyLabel}
						<p class="banner info" role="status">{busyLabel}</p>
					{/if}
					{#if enrollState === 'enrolling'}
						<p class="banner info" role="status">Setting up encryption…</p>
					{/if}
					{#if devicePendingApproval || currentDeviceEntry?.status === 'pending_approval'}
						<p class="banner warn" role="status">{DEVICE_AWAITING_APPROVAL_COPY}</p>
					{/if}
					{#if statusBanner}
						<p class="banner ok" role="status">{statusBanner}</p>
					{/if}
					{#if errorBanner}
						<p class="banner err" role="alert">{errorBanner}</p>
					{/if}
				</div>
			{/if}

			<section class="card summary-card" aria-labelledby="summary-heading">
				<div class="card-head">
					<h2 id="summary-heading">Backup status</h2>
					{#if !probingPds && !(needsAttention || !spacesGate.eligible) && optedIn && status}
						<button
							type="button"
							class="catmos-btn-secondary btn-compact"
							disabled={busy}
							onclick={handleSyncBackfillNow}
						>
							<Icon name="refresh" size={14} />
							<span>Sync now</span>
						</button>
					{/if}
				</div>
				{#if probingPds}
					<p class="gate-copy">Checking your Bluesky server…</p>
				{:else if needsAttention || !spacesGate.eligible}
					<p class="gate-copy">
						{$chatEnrollment.message ?? spacesGate.message}
					</p>
					<div class="button-row">
						{#if spacesGate.missingScopes.length > 0}
							<button
								type="button"
								class="catmos-btn-primary"
								disabled={busy}
								onclick={handleUpgradeScopes}
							>
								Approve backup permission
							</button>
						{/if}
						{#if enrollState === 'error' || enrollState.startsWith('blocked_')}
							<button
								type="button"
								class="catmos-btn-secondary"
								disabled={busy}
								onclick={handleRetryEnroll}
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
						{#if storagePersistence === 'best_effort'}
							<li class="summary-item">
								<span class="summary-icon warn" aria-hidden="true">
									<Icon name="alert-triangle" size={15} />
								</span>
								<span>{STORAGE_NOT_PERSISTENT_COPY}</span>
							</li>
						{/if}
					</ul>
					<p class="summary-meta tabular-nums">
						<span>Last synced {formatDeviceTimestamp(backfillSummary.lastSyncedAt)}</span>
						<span aria-hidden="true">·</span>
						<span>{backfillSummary.label}</span>
					</p>
				{:else}
					<p class="gate-copy">Setting up your backup…</p>
				{/if}
			</section>

			<section class="card" aria-labelledby="recovery-heading">
				<div class="card-intro">
					<h2 id="recovery-heading">Protect your backup</h2>
					<p class="card-desc">
						Add a passkey or save a recovery code to unlock your chat history on a new device.
					</p>
				</div>

				{#snippet registerPasskey()}
					<button
						type="button"
						class={preferPasskey ? 'catmos-btn-primary' : 'catmos-btn-secondary'}
						disabled={!optedIn || !canRegisterPasskeyPrf || busy || protectionBlocked}
						onclick={handleRegisterPasskeyPrf}
					>
						Add a passkey
					</button>
				{/snippet}
				<div class="button-row">
					{#if preferPasskey}{@render registerPasskey()}{/if}
					<button
						type="button"
						class={preferPasskey ? 'catmos-btn-secondary' : 'catmos-btn-primary'}
						disabled={!optedIn || busy || protectionBlocked}
						onclick={handleGenerateRecoveryCode}
					>
						Create a recovery code
					</button>
					{#if !preferPasskey}{@render registerPasskey()}{/if}
					<button
						type="button"
						class="catmos-btn-secondary"
						disabled={!optedIn || !canRegisterPasskeyPrf || !hasMatchingRpPasskey || busy}
						onclick={handleRestorePasskeyPrf}
					>
						Restore with a passkey
					</button>
				</div>

				{#if !isTauri && canRegisterPasskeyPrf && !hasMatchingRpPasskey && status?.has_passkey_prf}
					<p class="hint">
						Your existing passkey was created under another app's domain. Use QR linking or your
						recovery code to restore here.
					</p>
				{/if}

				{#if protectionBlocked}
					<p class="hint">{PROTECTION_UNAVAILABLE_COPY}</p>
				{/if}

				{#if passkeyReason}
					<p class="hint">{passkeyReason}</p>
				{/if}

				{#if generatedRecoveryCode}
					<figure class="recovery-figure">
						<figcaption>
							Save this recovery code in your password manager. We can't recover it for you.
						</figcaption>
						<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
						<pre tabindex="0"><code>{generatedRecoveryCode}</code></pre>
					</figure>
				{/if}

				<form class="inline-form form-divider" onsubmit={handleRestoreRecoveryCode}>
					<label for="restore-code-input">Restore with a recovery code</label>
					<div class="input-row">
						<input
							id="restore-code-input"
							type="text"
							autocomplete="off"
							spellcheck="false"
							placeholder="XXXX-XXXX-XXXX-…"
							bind:value={restoreCodeInput}
							disabled={!optedIn || busy}
						/>
						<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
							Restore history
						</button>
					</div>
				</form>
			</section>

			<section class="card" aria-labelledby="otc-heading">
				<div class="card-intro">
					<h2 id="otc-heading">Link a device</h2>
					<p class="card-desc">
						Scan a QR code from a new device (with 2-digit check-code verification) or use a 6-digit
						code fallback.
					</p>
				</div>

				{#if scannedQrOffer && activeDid}
					<QrApprovalSheet
						did={activeDid}
						scanned={scannedQrOffer}
						onApproved={handleQrApproved}
						onCancel={() => {
							scannedQrOffer = null;
						}}
					/>
				{:else}
					<div class="inline-form">
						<span class="field-heading">Approve a new device via QR code</span>
						<QrScannerPanel
							disabled={!optedIn || busy}
							onPayload={handleScannedQrPayload}
							placeholder="Paste QR payload ({'{"v":1,...}'}) or catbird-pair://v1?s=...&c=..."
						/>
					</div>
				{/if}

				{#if pendingOtcSessions.length > 0}
					<div class="inline-form form-divider">
						<span class="field-heading">Waiting devices discovered in your mailbox</span>
						<ul class="device-list" role="list">
							{#each pendingOtcSessions as pending (pending.session_id_hex)}
								<li class="device-row">
									<div class="device-details">
										<span class="device-name">Pairing request</span>
										<code class="mono-inline">{pending.session_id_hex.slice(0, 16)}…</code>
									</div>
									<button
										type="button"
										class="catmos-btn-secondary btn-compact"
										onclick={() => {
											otcResponderSessionId = pending.session_id_hex;
										}}
									>
										Select
									</button>
								</li>
							{/each}
						</ul>
					</div>
				{/if}

				<div class="button-row form-divider">
					<button
						type="button"
						class="catmos-btn-secondary"
						disabled={!optedIn || busy}
						onclick={handleOfferOtc}
					>
						Show QR &amp; 6-digit code
					</button>
					{#if otcOffer}
						<span class="otc-badge tabular-nums" aria-live="polite">{otcOffer.formatted_code}</span>
						<button type="button" class="catmos-btn-ghost btn-compact" onclick={handleCancelOtc}>
							Cancel
						</button>
					{/if}
				</div>
				{#if otcPairingUri}
					<QrCodeSvg value={otcPairingUri} size={184} label="Scan to pair this device" />
				{/if}
				{#if liveOtcSession}
					<p class="hint">
						Session ID: <code class="mono-inline">{liveOtcSession.session_id_hex}</code>
					</p>
				{/if}

				<form class="inline-form form-divider" onsubmit={handleCompleteOtc}>
					<label for="otc-code-input">Finish linking on this device (6-digit code)</label>
					<div class="input-row">
						<input
							id="otc-code-input"
							type="text"
							inputmode="numeric"
							maxlength="7"
							placeholder="123-456"
							bind:value={otcInput}
							disabled={!optedIn || busy}
						/>
						<button type="submit" class="catmos-btn-primary" disabled={!optedIn || busy}>
							Finish linking
						</button>
					</div>
				</form>

				<form class="inline-form" onsubmit={handleRespondLiveOtc}>
					<label for="otc-session-id-input">
						Approve a new device (session ID and 6-digit code)
					</label>
					<div class="input-row">
						<input
							id="otc-session-id-input"
							type="text"
							autocomplete="off"
							spellcheck="false"
							placeholder="Session ID"
							bind:value={otcResponderSessionId}
							disabled={!optedIn || busy}
						/>
						<label class="visually-hidden" for="otc-responder-code-input">
							6-digit approval code
						</label>
						<input
							id="otc-responder-code-input"
							type="text"
							inputmode="numeric"
							maxlength="7"
							placeholder="123-456"
							bind:value={otcResponderCode}
							disabled={!optedIn || busy}
						/>
						<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
							Send code
						</button>
					</div>
				</form>
			</section>

			<section class="card" aria-labelledby="devices-heading">
				<h2 id="devices-heading">Your devices</h2>
				{#if devices.length > 0}
					<ul class="device-list" role="list">
						{#each devices as device (device.deviceId)}
							<li class="device-row">
								<div class="device-details">
									<div class="device-title-row">
										<span class="device-name">{device.deviceName}</span>
										{#if device.isCurrent}
											<span class="device-pill current">This Device</span>
										{/if}
										{#if device.unrecognized}
											<span class="device-pill danger">Unrecognized</span>
										{/if}
										{#if device.status === 'pds_only'}
											<span class="device-pill danger">PDS Only</span>
										{:else if device.status === 'ds_unavailable'}
											<span class="device-pill pending">DS Unavailable</span>
										{:else if device.status === 'pending_approval'}
											<span class="device-pill pending">Pending Approval</span>
										{:else if device.status === 'dormant'}
											<span class="device-pill dormant">Inactive</span>
										{/if}
									</div>
									<div class="device-meta-row tabular-nums">
										<span>Last active {formatDeviceTimestamp(device.lastActiveAt)}</span>
										{#if device.dormantAt}
											<span>· Inactive since {formatDeviceTimestamp(device.dormantAt)}</span>
										{/if}
									</div>
								</div>
								{#if !device.isCurrent}
									<div class="device-actions">
										{#if device.status === 'pending_approval'}
											<button
												type="button"
												class="catmos-btn-primary btn-compact"
												disabled={busy}
												onclick={() => handleApproveSiblingDevice(device.deviceId)}
											>
												Approve
											</button>
										{/if}
										<button
											type="button"
											class="catmos-btn-danger-soft btn-compact"
											disabled={busy}
											title="Remove this device and change your backup keys"
											onclick={() => promptRevokeDevice(device.deviceId)}
										>
											Revoke
										</button>
									</div>
								{/if}
							</li>
						{/each}
					</ul>
				{:else}
					<p class="hint">No devices yet.</p>
				{/if}
			</section>

			<details class="card advanced-card">
				<summary class="advanced-summary">
					<Icon name="chevron-right" size={16} class="details-chevron" />
					<span>Advanced</span>
				</summary>
				<div class="advanced-body">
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
						Crypto: MLS_128_MLKEM768X25519_AES128GCM (0x0010) messages, Partridge encrypted history,
						CPace + ML-KEM-768 device linking.
					</p>
					<form class="inline-form form-divider" onsubmit={handleSaveWitnessEndpoint}>
						<label for="witness-endpoint-input">
							Firehose witness endpoint (optional read-only cross-check)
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
									: 'Firehose witness cross-check passed with zero anomalies.'}
							</p>
						{/if}
					</form>
					<form class="inline-form form-divider" onsubmit={handleVerifyAndReindexHistory}>
						<label for="reindex-convo-input">Conversation ID</label>
						<div class="input-row">
							<input
								id="reindex-convo-input"
								type="text"
								autocomplete="off"
								spellcheck="false"
								placeholder="00000000-0000-4000-8000-000000000000"
								bind:value={reindexConversationId}
								disabled={!optedIn || busy}
							/>
							<button
								type="button"
								class="catmos-btn-primary"
								disabled={!optedIn || busy || !reindexConversationId.trim()}
								onclick={handleRestoreConversationFromArchive}
							>
								Restore from archive
							</button>
							<button type="submit" class="catmos-btn-secondary" disabled={!optedIn || busy}>
								Verify and re-index
							</button>
						</div>
					</form>
				</div>
			</details>

			<section class="card danger-card" aria-labelledby="delete-account-heading">
				<div class="card-intro">
					<h2 id="delete-account-heading">Delete encrypted data</h2>
					<p class="card-desc">
						Permanently erase your encrypted chats and keys on this device and ask the server to
						delete your encrypted chat account.
					</p>
				</div>
				<div class="button-row">
					<button
						type="button"
						class="catmos-btn-danger-soft"
						disabled={busy}
						onclick={promptDeleteAccountData}
					>
						Delete encrypted data
					</button>
				</div>
			</section>

			<dialog
				bind:this={revokeDialogEl}
				class="catmos-dialog backup-dialog"
				aria-labelledby="revoke-dialog-title"
				closedby="any"
				use:useDialogLightDismiss
				onclose={handleRevokeDialogClose}
			>
				<form method="dialog" class="revoke-dialog-form">
					<h3 id="revoke-dialog-title" class="dialog-title">Remove this device?</h3>
					<p class="dialog-copy">
						This device will stop reading new backups. We change your backup keys so it can't get
						back in.
					</p>
					<div class="dialog-actions">
						<button type="submit" value="cancel" class="catmos-btn-secondary">Cancel</button>
						<button type="submit" value="confirm" class="catmos-btn-danger">Remove device</button>
					</div>
				</form>
			</dialog>

			<dialog
				bind:this={deleteAccountDialogEl}
				class="catmos-dialog backup-dialog"
				aria-labelledby="delete-account-dialog-title"
				closedby="any"
				use:useDialogLightDismiss
				onclose={handleDeleteAccountDialogClose}
			>
				<form method="dialog" class="revoke-dialog-form">
					<h3 id="delete-account-dialog-title" class="dialog-title">Delete encrypted data?</h3>
					<p class="dialog-copy">
						This erases your encrypted messages and keys on this device and asks the server to
						delete your encrypted chat account. You can't undo this.
					</p>
					<div class="dialog-actions">
						<button type="submit" value="cancel" class="catmos-btn-secondary">Cancel</button>
						<button type="submit" value="confirm" class="catmos-btn-danger">Delete</button>
					</div>
				</form>
			</dialog>
		{/if}
	</section>
</div>

<style>
	.backup-page {
		min-block-size: 100%;
		background: var(--bg-app);
	}

	.backup-topbar {
		position: sticky;
		inset-block-start: 0;
		z-index: 15;
		min-block-size: var(--header-height);
		display: flex;
		align-items: center;
		background: var(--glass-bg);
		backdrop-filter: var(--glass-filter);
		-webkit-backdrop-filter: var(--glass-filter);
		border-block-end: 1px solid var(--border);
	}

	.backup-topbar-inner {
		inline-size: 100%;
		max-inline-size: 46rem;
		margin-inline: auto;
		padding-inline: var(--space-5);
		display: flex;
		align-items: center;
	}

	.back-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--space-1);
		min-block-size: max(2.25rem, var(--touch-min));
		padding-inline: var(--space-2) var(--space-3);
		margin-inline-start: calc(var(--space-2) * -1);
		border-radius: var(--radius-full);
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-link);
		text-decoration: none;
		transition: background-color var(--dur-fast) var(--ease-out);
	}

	.back-btn:hover {
		background: var(--bg-hover);
		text-decoration: none;
	}

	.labyrinth-settings {
		max-inline-size: 46rem;
		margin-inline: auto;
		padding-block: var(--space-6) var(--space-8);
		padding-inline: var(--space-5);
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
	}

	.page-header {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		padding-block-end: var(--space-2);
	}

	.page-header h1 {
		font-family: var(--font-display);
		font-size: 1.625rem;
		font-weight: 750;
		letter-spacing: -0.025em;
		line-height: 1.2;
		color: var(--text-primary);
	}

	.subtitle {
		font-size: var(--text-body);
		color: var(--text-secondary);
		line-height: 1.48;
	}

	.banner-stack {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.banner {
		padding: var(--space-3) var(--space-4);
		border-radius: var(--radius-md);
		font-size: var(--text-sm);
		line-height: 1.45;
		overflow-wrap: anywhere;
		word-break: break-word;
		max-block-size: 12rem;
		overflow-y: auto;
	}

	.banner.info {
		background: var(--bg-selected);
		border: 1px solid color-mix(in oklab, var(--accent-fill) 32%, transparent);
		color: var(--text-primary);
	}

	.banner.ok {
		background: color-mix(in oklab, var(--shield) 12%, var(--bg-surface));
		border: 1px solid color-mix(in oklab, var(--shield) 35%, transparent);
		color: var(--text-primary);
	}

	.banner.warn {
		background: var(--warning-bg);
		border: 1px solid color-mix(in oklab, var(--warning-border) 40%, transparent);
		color: var(--text-primary);
	}

	.banner.err {
		background: var(--danger-bg);
		border: 1px solid color-mix(in oklab, var(--danger) 35%, transparent);
		color: var(--danger-text);
	}

	.card {
		padding: var(--space-5);
		background: var(--bg-surface);
		border: 1px solid var(--border);
		border-radius: var(--radius-lg);
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		min-inline-size: 0;
	}

	.card-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		flex-wrap: wrap;
	}

	.card-intro {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.card h2 {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.card-desc,
	.gate-copy {
		font-size: var(--text-sm);
		color: var(--text-secondary);
		line-height: 1.5;
		max-inline-size: 62ch;
	}

	.hint {
		font-size: var(--text-xs);
		color: var(--text-muted);
		line-height: 1.48;
		overflow-wrap: anywhere;
		word-break: break-word;
	}

	.gate-loading {
		align-items: center;
		padding-block: var(--space-8);
	}

	.btn-compact {
		min-block-size: max(2rem, var(--touch-min));
		padding-inline: var(--space-3);
		font-size: var(--text-sm);
	}

	/* Backup summary */
	.summary-list {
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.summary-item {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		font-size: var(--text-body);
		color: var(--text-primary);
	}

	.summary-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		flex-shrink: 0;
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

	/* Actions & forms */
	.button-row,
	.input-row,
	.dialog-actions,
	.device-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.inline-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
	}

	.form-divider {
		padding-block-start: var(--space-4);
		border-block-start: 1px solid var(--border);
	}

	.inline-form label,
	.field-heading {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--text-primary);
	}

	.input-row input {
		flex: 1 1 13rem;
		min-inline-size: 0;
		min-block-size: max(2.5rem, var(--touch-min));
		padding-inline: var(--space-3);
		padding-block: var(--space-2);
		border-radius: var(--radius-md);
		border: 1px solid var(--border);
		background: var(--bg-input);
		color: var(--text-primary);
		font-family: var(--font-mono);
		font-size: var(--text-sm);
		transition:
			border-color var(--dur-fast) var(--ease-out),
			box-shadow var(--dur-fast) var(--ease-out);
	}

	.input-row input::placeholder {
		color: var(--text-muted);
	}

	.input-row input:focus {
		border-color: var(--focus-ring);
		box-shadow: 0 0 0 3px color-mix(in oklab, var(--focus-ring) 14%, transparent);
		outline: none;
	}

	.recovery-figure {
		padding: var(--space-3) var(--space-4);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		border-radius: var(--radius-md);
	}

	.recovery-figure figcaption {
		font-size: var(--text-xs);
		color: var(--text-secondary);
		margin-block-end: var(--space-2);
	}

	.recovery-figure pre {
		padding: var(--space-3);
		overflow-x: auto;
		background: var(--bg-app);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		font-family: var(--font-mono);
		font-size: var(--text-sm);
		color: var(--text-primary);
		user-select: all;
	}

	.otc-badge {
		font-family: var(--font-mono);
		font-size: 1.125rem;
		font-weight: 700;
		letter-spacing: 0.08em;
		padding: 6px 14px;
		border-radius: var(--radius-full);
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		color: var(--text-primary);
	}

	.mono-inline {
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		word-break: break-all;
	}

	/* Hairline-divided device list (no nested card-inside-card boxes) */
	.device-list {
		list-style: none;
		display: flex;
		flex-direction: column;
	}

	.device-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-3);
		padding-block: var(--space-3);
	}

	.device-row:first-child {
		padding-block-start: 0;
	}

	.device-row:last-child {
		padding-block-end: 0;
	}

	.device-row + .device-row {
		border-block-start: 1px solid var(--border);
	}

	.device-details {
		display: flex;
		flex-direction: column;
		gap: 3px;
		min-inline-size: 0;
		flex: 1;
	}

	.device-title-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-2);
	}

	.device-name {
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
	}

	.device-meta-row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1);
		font-size: var(--text-xs);
		color: var(--text-muted);
	}

	.device-pill {
		font-size: 0.6875rem;
		font-weight: 600;
		padding: 2px 8px;
		border-radius: var(--radius-full);
		line-height: 1.35;
	}

	.device-pill.current {
		background: var(--bg-selected);
		color: var(--text-link);
	}

	.device-pill.pending {
		background: var(--warning-bg);
		color: var(--warning-text);
	}

	.device-pill.danger {
		background: var(--danger-bg);
		color: var(--danger-text);
	}

	.device-pill.dormant {
		background: var(--bg-hover);
		color: var(--text-secondary);
	}

	/* Advanced collapsible card */
	.advanced-card {
		gap: 0;
	}

	.advanced-summary {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		min-block-size: max(2rem, var(--touch-min));
		font-size: var(--text-body);
		font-weight: 600;
		color: var(--text-primary);
		cursor: pointer;
		list-style: none;
	}

	.advanced-summary::-webkit-details-marker {
		display: none;
	}

	.advanced-summary :global(.details-chevron) {
		color: var(--text-muted);
		transition: transform var(--dur-fast) var(--ease-out);
	}

	.advanced-card[open] > .advanced-summary :global(.details-chevron) {
		transform: rotate(90deg);
	}

	.advanced-body {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding-block-start: var(--space-4);
		margin-block-start: var(--space-3);
		border-block-start: 1px solid var(--border);
	}

	.status-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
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

	/* Danger zone */
	.danger-card {
		border-color: color-mix(in oklab, var(--danger) 28%, var(--border));
	}

	/* Confirmation modals */
	.backup-dialog {
		inline-size: min(27rem, calc(100vw - 2rem));
	}

	.revoke-dialog-form {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		padding: var(--space-6);
	}

	.dialog-title {
		font-size: var(--text-heading);
		font-weight: 650;
		letter-spacing: -0.015em;
		line-height: 1.3;
		color: var(--text-primary);
	}

	.dialog-copy {
		font-size: var(--text-body);
		line-height: 1.5;
		color: var(--text-secondary);
	}

	.dialog-actions {
		justify-content: flex-end;
		padding-block-start: var(--space-1);
	}

	@media (max-width: 600px) {
		.backup-topbar-inner,
		.labyrinth-settings {
			padding-inline: var(--space-4);
		}

		.device-row {
			flex-direction: column;
			align-items: flex-start;
		}
	}
</style>
