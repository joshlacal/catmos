/**
 * Encrypted-backup actions shared by the /welcome onboarding flow and the backup settings page.
 *
 * Each function returns a plain result and throws an `Error` whose message is plain English and
 * safe to show to a person. After any success it re-reads the device's enrollment state
 * (`refreshChatEnrollment`) so the app notices a restored or protected account.
 *
 * Identifiers keep their historical `Labyrinth` names (wasm.ts); only user-facing text changes.
 */
import {
	cancelOtcPairing,
	completeLabyrinthOtcPairing,
	initiateLabyrinthOtcPairing,
	listPasskeyBundlesForRpId,
	pollOtcPairing,
	refreshChatEnrollment,
	registerLabyrinthPasskeyPrf,
	restoreWithLabyrinthPasskeyPrf,
	restoreWithLabyrinthRecoveryCode,
	setupLabyrinthRecoveryCode,
	startLiveLabyrinthOtcPairing,
	startOtcPairingWithGeneratedCode,
	type LabyrinthBackupStatusView,
	type OtcPairingPollOutcomeView
} from '#lib/wasm.ts';
import {
	createLabyrinthPasskeyUserId,
	deriveLabyrinthPrfSalt,
	mapWebAuthnErrorToMessage,
	performPasskeyPrfAssertion,
	requireBackupEligiblePasskey,
	resolveLabyrinthPasskeyRpId
} from '#lib/labyrinth-ui.ts';
import { getChatEnrollment } from '#lib/stores/enrollment.ts';
import {
	backupCreationBlockedMessage,
	cleanRecoveryCode
} from '#lib/components/welcome/welcome-flow.ts';

export interface DevicePairingOffer {
	/** Six digits, no separators. */
	code: string;
	/** Same code as `123 456`, for display. */
	formattedCode: string;
	/** Needed by the approving device. Empty when the older pairing path was used. */
	sessionIdHex: string;
	/** Canonical cross-platform QR URI (`catbird-pair://v1?s=<hex>&c=<6digits>`). */
	pairingUri: string;
}

export interface ParsedPairingUri {
	sessionIdHex: string;
	code: string;
}

/** Build the canonical cross-platform `catbird-pair://v1?s=<hex>&c=<6digits>` URI (`A1`). */
export function buildPairingUri(sessionIdHex: string, code: string): string {
	const cleanSession = sessionIdHex.trim().toLowerCase();
	const cleanCode = code.replace(/[^0-9]/g, '');
	if (!cleanSession || cleanCode.length !== 6) return '';
	return `catbird-pair://v1?s=${encodeURIComponent(cleanSession)}&c=${encodeURIComponent(cleanCode)}`;
}

/**
 * Parse a pairing QR URI (accepting canonical `?s=&c=` and legacy `?session=&code=`)
 * into `{ sessionIdHex, code }`, returning `null` if invalid (`A1`).
 */
export function parsePairingUri(raw: string): ParsedPairingUri | null {
	const trimmed = raw.trim();
	if (!trimmed.toLowerCase().startsWith('catbird-pair://')) return null;
	try {
		const parsed = new URL(trimmed);
		const session = (parsed.searchParams.get('s') ?? parsed.searchParams.get('session') ?? '')
			.trim()
			.toLowerCase();
		const code = (parsed.searchParams.get('c') ?? parsed.searchParams.get('code') ?? '').replace(
			/[^0-9]/g,
			''
		);
		if (!/^[0-9a-f]{32,64}$/.test(session) || code.length !== 6) {
			return null;
		}
		return { sessionIdHex: session, code };
	} catch {
		return null;
	}
}

export interface DevicePairingResult {
	epochSeq: number;
}

const GENERIC_FAILURE = 'Something went wrong. Check your connection and try again.';

/** Turn any thrown value into plain English: no protocol names, never empty. */
export function plainBackupMessage(err: unknown, fallback = GENERIC_FAILURE): string {
	const raw =
		typeof err === 'string'
			? err
			: err instanceof Error
				? err.message
				: typeof err === 'object' && err !== null && 'message' in err
					? String((err as { message?: unknown }).message ?? '')
					: '';
	const text = raw.trim();
	if (!text) return fallback;
	if (
		err instanceof TypeError ||
		err instanceof ReferenceError ||
		err instanceof SyntaxError ||
		/\bis not a function\b/i.test(text) ||
		/\bcannot read propert(?:y|ies) of (?:undefined|null)\b/i.test(text) ||
		/\b(?:undefined|null) is not an object\b/i.test(text) ||
		/\b(?:TypeError|ReferenceError|SyntaxError)\b/.test(text) ||
		/\bworker method\b.*\bnot available\b/i.test(text)
	) {
		return fallback;
	}
	const lower = text.toLowerCase();
	if (
		lower.includes('checksum') ||
		lower.includes('invalid recovery code') ||
		lower.includes('bad recovery')
	) {
		return 'That recovery code does not look right. Check it for typos and try again.';
	}
	if (lower.includes('no backup') || lower.includes('no archive')) {
		return 'We could not find a backup that matches. Check that the code is from this Bluesky account.';
	}
	if (lower.includes('expired') || lower.includes('session not found')) {
		return 'That code has expired. Start again to get a new one.';
	}
	if (lower.includes('insufficient_permissions') || lower.includes('insufficient permissions')) {
		return 'Catbird Chat needs one more permission from Bluesky. Sign in again to grant it.';
	}
	return text
		.replace(/\bATProto\s+Spaces\b/gi, 'encrypted storage')
		.replace(/\bLabyrinth\b/gi, 'encrypted backup')
		.replace(/\bPartridge\b/gi, 'encrypted backup')
		.replace(/\bPRF\b/g, 'passkey');
}

function passkeyMessage(err: unknown): string {
	return plainBackupMessage(new Error(mapWebAuthnErrorToMessage(err)));
}

function fail(err: unknown, fallback?: string): never {
	throw new Error(plainBackupMessage(err, fallback));
}

/** Never mint new backup protection on a device that must restore the existing backup first. */
function assertCanCreateProtection(): void {
	const blocked = backupCreationBlockedMessage(getChatEnrollment());
	if (blocked) throw new Error(blocked);
}

async function settle(did: string): Promise<void> {
	// refreshChatEnrollment publishes the new state to the enrollment store.
	await refreshChatEnrollment(did);
}

/** Create a passkey that can unlock this account's encrypted backup, then bind it to the backup. */
export async function registerBackupPasskey(
	did: string,
	displayName: string
): Promise<LabyrinthBackupStatusView> {
	assertCanCreateProtection();
	let status: LabyrinthBackupStatusView;
	try {
		if (typeof navigator === 'undefined' || !navigator.credentials) {
			throw new Error('This browser cannot create passkeys. Use a recovery code instead.');
		}
		const challenge = crypto.getRandomValues(new Uint8Array(32));
		const prfSalt = await deriveLabyrinthPrfSalt(did);
		const userId = createLabyrinthPasskeyUserId();
		const rpId = resolveLabyrinthPasskeyRpId(
			typeof window !== 'undefined' ? window.location.hostname : undefined
		);
		const cred = (await navigator.credentials.create({
			publicKey: {
				challenge: challenge as BufferSource,
				rp: { name: 'Catbird', id: rpId },
				user: { id: userId as BufferSource, name: did, displayName: displayName || did },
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
					prf: { eval: { first: prfSalt as BufferSource } }
				} as AuthenticationExtensionsClientInputs
			}
		})) as PublicKeyCredential | null;
		if (!cred) {
			throw new Error('Your device did not create a passkey. Try again, or use a recovery code.');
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
			throw new Error(
				'This passkey cannot protect a backup on this device. Use a recovery code instead.'
			);
		}
		status = await registerLabyrinthPasskeyPrf(did, new Uint8Array(cred.rawId), prfBytes, rpId);
	} catch (err) {
		throw new Error(passkeyMessage(err));
	}
	await settle(did);
	return status;
}

/**
 * Check whether this account has any Passkey PRF virtual-device bundle matching the
 * current WebAuthn `rpId` (`"passkey.catbird.blue"` on web) so incompatible third-party
 * RP IDs never trigger a broken Passkey restore prompt (`P1 U3`).
 */
export async function checkMatchingPasskeyBundlesForRestore(did: string): Promise<{
	hasMatchingPasskey: boolean;
	rpId: string;
	allowCredentialIds: Uint8Array[];
}> {
	let rpId = 'passkey.catbird.blue';
	try {
		rpId = resolveLabyrinthPasskeyRpId(
			typeof window !== 'undefined' ? window.location.hostname : undefined
		);
	} catch {
		return { hasMatchingPasskey: false, rpId, allowCredentialIds: [] };
	}
	try {
		const bundles = await listPasskeyBundlesForRpId(did, rpId);
		const allowCredentialIds = (bundles ?? [])
			.filter((b) => !b.rp_id || b.rp_id === rpId)
			.map((b) => new Uint8Array(b.credential_id ?? []))
			.filter((bytes) => bytes.byteLength > 0);
		return {
			hasMatchingPasskey: allowCredentialIds.length > 0,
			rpId,
			allowCredentialIds
		};
	} catch {
		return { hasMatchingPasskey: false, rpId, allowCredentialIds: [] };
	}
}

/** Unlock this account's backup with a passkey previously added with `registerBackupPasskey`. */
export async function restoreWithBackupPasskey(did: string): Promise<LabyrinthBackupStatusView> {
	let status: LabyrinthBackupStatusView;
	try {
		const { rpId, allowCredentialIds } = await checkMatchingPasskeyBundlesForRestore(did);
		const { credentialId, prfOutput32 } = await performPasskeyPrfAssertion({
			did,
			rpId,
			allowCredentialIds: allowCredentialIds.length > 0 ? allowCredentialIds : undefined
		});
		status = await restoreWithLabyrinthPasskeyPrf(did, credentialId, prfOutput32);
	} catch (err) {
		throw new Error(passkeyMessage(err));
	}
	await settle(did);
	return status;
}

/** Create the 40-character recovery code. Returns it ungrouped; show it and make the person save it. */
export async function createRecoveryCode(did: string): Promise<string> {
	assertCanCreateProtection();
	let code: string;
	try {
		code = await setupLabyrinthRecoveryCode(did);
	} catch (err) {
		fail(err, 'We could not create a recovery code. Check your connection and try again.');
	}
	if (!code || !code.trim()) {
		fail(null, 'We could not create a recovery code. Try again.');
	}
	// The code exists now and the person has not seen it. A failed status refresh must not hide it,
	// so refresh in the background; refreshChatEnrollment publishes its own error state.
	void settle(did).catch(() => {});
	return code;
}

/** Unlock the backup with a recovery code. Legacy group labels, spaces, and dashes are ignored. */
export async function restoreWithRecoveryCode(
	did: string,
	code: string
): Promise<LabyrinthBackupStatusView> {
	const cleaned = cleanRecoveryCode(code);
	if (!cleaned) {
		throw new Error('Enter your recovery code.');
	}
	let status: LabyrinthBackupStatusView;
	try {
		status = await restoreWithLabyrinthRecoveryCode(did, cleaned);
	} catch (err) {
		fail(err, 'We could not restore with that code. Check it and try again.');
	}
	await settle(did);
	return status;
}

function randomSixDigitCode(): string {
	const buf = new Uint32Array(1);
	crypto.getRandomValues(buf);
	return String(buf[0] % 1_000_000).padStart(6, '0');
}

/** Start linking this device to one you already use. Show QR + 6-digit `code`; poll or finish. */
export async function startDevicePairing(did: string): Promise<DevicePairingOffer> {
	try {
		const started = await startOtcPairingWithGeneratedCode(did);
		return {
			code: started.six_digit_code,
			formattedCode:
				started.formatted_code ||
				`${started.six_digit_code.slice(0, 3)} ${started.six_digit_code.slice(3)}`,
			sessionIdHex: started.session_id_hex,
			pairingUri: buildPairingUri(started.session_id_hex, started.six_digit_code)
		};
	} catch (genErr) {
		try {
			const code = randomSixDigitCode();
			const started = await startLiveLabyrinthOtcPairing(did, code);
			return {
				code,
				formattedCode: `${code.slice(0, 3)} ${code.slice(3)}`,
				sessionIdHex: started.session_id_hex,
				pairingUri: buildPairingUri(started.session_id_hex, code)
			};
		} catch (liveErr) {
			if (getChatEnrollment().state === 'needs_restore') {
				fail(liveErr ?? genErr, 'We could not start linking. Check your connection and try again.');
			}
			try {
				const offer = await initiateLabyrinthOtcPairing(did);
				return {
					code: offer.six_digit_code,
					formattedCode: offer.formatted_code,
					sessionIdHex: '',
					pairingUri: ''
				};
			} catch {
				fail(liveErr ?? genErr, 'We could not start linking. Check your connection and try again.');
			}
		}
	}
}

export type PollDevicePairingResult =
	| { status: 'waiting' }
	| { status: 'expired' }
	| { status: 'wrong_code' }
	| { status: 'completed'; epochSeq: number };

/** Poll OwnerMailbox once for a responder reply to the active live OTC session. */
export async function pollDevicePairing(
	did: string,
	code: string
): Promise<PollDevicePairingResult> {
	const raw: OtcPairingPollOutcomeView = await pollOtcPairing(did, code.trim());
	if (raw === 'WaitingForApproval') return { status: 'waiting' };
	if (raw === 'Expired') return { status: 'expired' };
	if (raw === 'WrongCode') return { status: 'wrong_code' };
	if (typeof raw === 'object' && raw !== null) {
		if ('Completed' in raw) {
			await settle(did);
			return { status: 'completed', epochSeq: raw.Completed.new_epoch_seq };
		}
		if ('status' in raw) {
			if (raw.status === 'completed' && 'completion' in raw) {
				await settle(did);
				return { status: 'completed', epochSeq: raw.completion.new_epoch_seq };
			}
			if (raw.status === 'expired') return { status: 'expired' };
			if (raw.status === 'wrong_code') return { status: 'wrong_code' };
		}
	}
	return { status: 'waiting' };
}

/** Cancel any local pending OTC pairing session. */
export async function cancelDevicePairing(did: string): Promise<void> {
	await cancelOtcPairing(did).catch(() => {});
}

/** Finish linking after the code has been entered on the other device. */
export async function completeDevicePairing(
	did: string,
	code: string
): Promise<DevicePairingResult> {
	let result: Awaited<ReturnType<typeof completeLabyrinthOtcPairing>>;
	try {
		result = await completeLabyrinthOtcPairing(did, code.trim());
	} catch (err) {
		fail(
			err,
			'Linking did not finish. Make sure your other device is open and unlocked, then try again.'
		);
	}
	await settle(did);
	return { epochSeq: result.new_epoch_seq };
}
