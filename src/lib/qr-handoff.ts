import { normalizeAccountDid } from './did.ts';
import {
	clearEncryptedQrHandoffPayload,
	peekEncryptedQrHandoffPayload,
	storeEncryptedQrHandoffPayload,
	takeEncryptedQrHandoffPayloadForDid
} from './webcrypto-keystore.ts';

/**
 * Mirrors `catbird_mls::client::PartridgeAppHandoff` / `PartridgeAppHandoffView`.
 */
export interface PartridgeAppHandoffPayload {
	partridge_epoch_root: string;
	sibling_approve_sig: string;
	sibling_leaf_cert_json: string;
}

/**
 * Confirmed live target device metadata obtained from `listRegisteredLabyrinthDevices`
 * before running `approveDevice` during QR linking.
 */
export interface QrApprovalTargetDevice {
	deviceId: string;
	signaturePublicKey: Uint8Array | number[];
	authGeneration: number;
}

export interface BackupStatusForHandoff {
	backup_enabled?: boolean;
	archive_established?: boolean;
	mailbox_space_uri?: string;
	epoch_seq?: number;
	current_device_id?: string;
	pending_device_ids?: string[];
}

export interface PendingQrHandoff {
	did: string;
	appHandoff: PartridgeAppHandoffPayload;
	requestedJkt?: string | null;
	createdAtMs: number;
	expiresAtMs: number;
}

export type ConsumePendingQrHandoffResult =
	| { status: 'matched'; handoff: PendingQrHandoff }
	| { status: 'none' | 'expired' | 'did_mismatch' };

export interface PendingQrHandoffStorageOptions {
	isTauri?: boolean;
	nowMs?: number;
	ttlMs?: number;
	requestedJkt?: string | null;
}

/**
 * Legacy DOM storage key name — NEVER written. Retained solely for defensive cleanup of any
 * pre-revision entries and regression assertions.
 */
export const PENDING_QR_HANDOFF_STORAGE_KEY = 'catmos_pending_qr_handoff_v1';

/** Maximum lifetime for a QR handoff waiting for Bluesky OAuth completion (10 minutes). */
export const PENDING_QR_HANDOFF_TTL_MS = 10 * 60 * 1000;

let _memoryPendingHandoff: PendingQrHandoff | null = null;

function encodeBase64Url(bytes: Uint8Array): string {
	let bin = '';
	for (let i = 0; i < bytes.length; i += 1) {
		bin += String.fromCharCode(bytes[i]);
	}
	const b64 = typeof btoa === 'function' ? btoa(bin) : Buffer.from(bytes).toString('base64');
	return b64.replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function decodeBase64Url(input: string): Uint8Array | null {
	const cleaned = input.trim();
	if (!cleaned || !/^[A-Za-z0-9_-]+$/.test(cleaned)) return null;
	const padded = cleaned.replace(/-/g, '+').replace(/_/g, '/');
	const padLen = (4 - (padded.length % 4)) % 4;
	const b64 = padded + '='.repeat(padLen);
	try {
		if (typeof atob === 'function') {
			const bin = atob(b64);
			const out = new Uint8Array(bin.length);
			for (let i = 0; i < bin.length; i += 1) {
				out[i] = bin.charCodeAt(i);
			}
			return out;
		}
		return new Uint8Array(Buffer.from(b64, 'base64'));
	} catch {
		return null;
	}
}

async function sha256Bytes(data: Uint8Array): Promise<Uint8Array> {
	const copy = new Uint8Array(data.byteLength);
	copy.set(data);
	const digest = await crypto.subtle.digest('SHA-256', copy.buffer);
	return new Uint8Array(digest);
}

function formatUuidV4From16Bytes(bytes: Uint8Array): string {
	const copy = new Uint8Array(16);
	copy.set(bytes.subarray(0, 16));
	// RFC 4122 version 4 and variant 10xx
	copy[6] = (copy[6] & 0x0f) | 0x40;
	copy[8] = (copy[8] & 0x3f) | 0x80;
	const hex = Array.from(copy, (b) => b.toString(16).padStart(2, '0')).join('');
	return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20, 32)}`;
}

/**
 * Returns true only when all three required `PartridgeAppHandoff` fields are non-empty strings.
 */
export function isCompletePartridgeAppHandoff(
	handoff: Partial<PartridgeAppHandoffPayload> | null | undefined
): handoff is PartridgeAppHandoffPayload {
	return Boolean(
		handoff &&
		typeof handoff.partridge_epoch_root === 'string' &&
		handoff.partridge_epoch_root.trim().length > 0 &&
		typeof handoff.sibling_approve_sig === 'string' &&
		handoff.sibling_approve_sig.trim().length > 0 &&
		typeof handoff.sibling_leaf_cert_json === 'string' &&
		handoff.sibling_leaf_cert_json.trim().length > 0
	);
}

/**
 * Returns true when this device has an active, unlocked encrypted Partridge backup capable of
 * constructing and sealing a backup handoff payload for a new device.
 */
export function isBackupUnlockedForHandoff(
	status: BackupStatusForHandoff | null | undefined,
	devicePendingApproval = false
): boolean {
	if (devicePendingApproval || !status || !status.backup_enabled) {
		return false;
	}
	if (status.archive_established === false) {
		return false;
	}
	if (
		status.current_device_id &&
		Array.isArray(status.pending_device_ids) &&
		status.pending_device_ids.includes(status.current_device_id)
	) {
		return false;
	}
	return true;
}

const SIBLING_LEAF_APPROVAL_DOMAIN = new TextEncoder().encode(
	'CATBIRD-CHAT-SIBLING-LEAF-APPROVAL-V1\0'
);

const UUID_V4_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

function decodeBase64Any(input: string): Uint8Array | null {
	const cleaned = input.trim();
	if (!cleaned || !/^[A-Za-z0-9+/_=-]+$/.test(cleaned)) return null;
	const normalized = cleaned.replace(/-/g, '+').replace(/_/g, '/');
	const padLen = (4 - (normalized.length % 4)) % 4;
	const b64 = normalized + '='.repeat(padLen);
	try {
		if (typeof atob === 'function') {
			const bin = atob(b64);
			const out = new Uint8Array(bin.length);
			for (let i = 0; i < bin.length; i += 1) {
				out[i] = bin.charCodeAt(i);
			}
			return out;
		}
		return new Uint8Array(Buffer.from(b64, 'base64'));
	} catch {
		return null;
	}
}

function decodeLexiconBytesField(
	record: Record<string, unknown>,
	field: string
): Uint8Array | null {
	const raw = record[field];
	if (typeof raw === 'string') {
		return decodeBase64Any(raw);
	}
	if (raw && typeof raw === 'object' && '$bytes' in raw) {
		const bytesVal = (raw as { $bytes?: unknown }).$bytes;
		if (typeof bytesVal === 'string') {
			return decodeBase64Any(bytesVal);
		}
	}
	return null;
}

/**
 * Normalizes a 32-byte Ed25519 public key from `Uint8Array` or JSON `number[]`.
 */
export function normalizePublicKeyBytes(
	raw: Uint8Array | number[] | null | undefined
): Uint8Array | null {
	if (!raw) return null;
	const bytes = raw instanceof Uint8Array ? raw : Uint8Array.from(raw);
	return bytes.length === 32 ? bytes : null;
}

/**
 * Constant-time byte array equality check.
 */
export function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
	if (a.length !== b.length) return false;
	let diff = 0;
	for (let i = 0; i < a.length; i += 1) {
		diff |= a[i] ^ b[i];
	}
	return diff === 0;
}

function ctEqString(a: string, b: string): boolean {
	if (a.length !== b.length) return false;
	let diff = 0;
	for (let i = 0; i < a.length; i += 1) {
		diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
	}
	return diff === 0;
}

/**
 * Computes the canonical base64url (no-pad) SHA-256 key identifier (`key_id`) for a 32-byte
 * Ed25519 device signing public key, matching `RegisteredDeviceInfo.key_id` and `QrRendezvousOffer.jkt_new`.
 */
export async function computeDeviceKeyId(
	signaturePublicKey: Uint8Array | number[]
): Promise<string> {
	const pk = normalizePublicKeyBytes(signaturePublicKey);
	if (!pk) {
		throw new Error('Device signaturePublicKey must be 32 bytes.');
	}
	return encodeBase64Url(await sha256Bytes(pk));
}

export interface QrBindableDeviceCandidate {
	device_id: string;
	signature_public_key?: Uint8Array | number[];
	key_id?: string | null;
	auth_generation?: number;
	status?: string;
	is_current?: boolean;
	is_current_device?: boolean;
	pending_approval?: boolean;
}

/**
 * Returns true iff the device's 32-byte `signature_public_key` thumbprint (`base64url(SHA-256(pk))`)
 * matches the QR offer's `requestedJkt` in constant time (and agrees with `device.key_id` when
 * present).
 */
export async function doesDeviceMatchRequestedJkt(
	device: Pick<QrBindableDeviceCandidate, 'signature_public_key' | 'key_id'>,
	requestedJkt: string
): Promise<boolean> {
	const trimmedJkt = requestedJkt.trim();
	const decodedJkt = decodeBase64Url(trimmedJkt);
	if (!decodedJkt || decodedJkt.length !== 32) {
		return false;
	}
	const pk = normalizePublicKeyBytes(device.signature_public_key);
	if (!pk) {
		return false;
	}
	const derivedKeyId = encodeBase64Url(await sha256Bytes(pk));
	if (typeof device.key_id === 'string' && device.key_id.trim().length > 0) {
		if (!ctEqString(device.key_id.trim(), derivedKeyId)) {
			return false;
		}
	}
	return ctEqString(derivedKeyId, trimmedJkt);
}

/**
 * Returns true iff the live device record represents a device currently pending approval.
 * When an explicit `status` string is present, it must equal `'pending_approval'` (so an
 * `'active'` or `'revoked'` device cannot be treated as pending even if a stale boolean is set).
 */
export function isPendingApprovalDevice(
	device: Pick<QrBindableDeviceCandidate, 'status' | 'pending_approval'>
): boolean {
	const status = typeof device.status === 'string' ? device.status.trim() : '';
	if (status.length > 0) {
		return status === 'pending_approval';
	}
	return device.pending_approval === true;
}

/**
 * Resolves the unique pending enrolled sibling device that cryptographically matches a scanned QR
 * offer's `requestedJkt`. Returns `null` if no matching enrolled pending device can be established
 * (keeping ordinary pre-OAuth QR sign-in independent) or if matching is ambiguous.
 */
export async function findMatchingPendingDeviceForOffer(
	devices: readonly QrBindableDeviceCandidate[],
	requestedJkt: string
): Promise<QrApprovalTargetDevice | null> {
	const matches: QrApprovalTargetDevice[] = [];
	for (const dev of devices) {
		if (dev.is_current || dev.is_current_device) continue;
		if (!isPendingApprovalDevice(dev)) continue;
		const pk = normalizePublicKeyBytes(dev.signature_public_key);
		if (!pk) continue;
		if (
			typeof dev.auth_generation !== 'number' ||
			!Number.isInteger(dev.auth_generation) ||
			dev.auth_generation < 1
		) {
			continue;
		}
		if (await doesDeviceMatchRequestedJkt(dev, requestedJkt)) {
			matches.push({
				deviceId: dev.device_id.trim(),
				signaturePublicKey: pk,
				authGeneration: dev.auth_generation
			});
		}
	}
	return matches.length === 1 ? matches[0] : null;
}

/**
 * Builds the canonical `CATBIRD-CHAT-SIBLING-LEAF-APPROVAL-V1\0` transcript bytes matching
 * `catbird_mls::client::chat_wire::sibling_leaf_approval_transcript`.
 */
export function buildSiblingLeafApprovalTranscript(params: {
	requesterDid: string;
	requesterDeviceId: string;
	requesterSigningPublicKey: Uint8Array;
	requesterAuthGeneration: number;
	approverDeviceId: string;
	issuedAt: string;
}): Uint8Array {
	const enc = new TextEncoder();
	const requesterDidBytes = enc.encode(params.requesterDid);
	const requesterDeviceIdBytes = enc.encode(params.requesterDeviceId);
	const approverDeviceIdBytes = enc.encode(params.approverDeviceId);
	const issuedAtBytes = enc.encode(params.issuedAt);
	const totalLen =
		SIBLING_LEAF_APPROVAL_DOMAIN.length +
		4 +
		requesterDidBytes.length +
		4 +
		requesterDeviceIdBytes.length +
		32 +
		8 +
		4 +
		approverDeviceIdBytes.length +
		4 +
		issuedAtBytes.length;
	const out = new Uint8Array(totalLen);
	const view = new DataView(out.buffer);
	let offset = 0;
	out.set(SIBLING_LEAF_APPROVAL_DOMAIN, offset);
	offset += SIBLING_LEAF_APPROVAL_DOMAIN.length;

	const writePrefixed = (bytes: Uint8Array) => {
		view.setUint32(offset, bytes.length, false);
		offset += 4;
		out.set(bytes, offset);
		offset += bytes.length;
	};

	writePrefixed(requesterDidBytes);
	writePrefixed(requesterDeviceIdBytes);
	out.set(params.requesterSigningPublicKey, offset);
	offset += 32;
	view.setBigInt64(offset, BigInt(Math.trunc(params.requesterAuthGeneration)), false);
	offset += 8;
	writePrefixed(approverDeviceIdBytes);
	writePrefixed(issuedAtBytes);
	return out;
}

/**
 * Verifies an issued `blue.catbird.chat.defs#siblingLeafApproval` JSON certificate against the
 * confirmed target device identity, key, generation, account DID, and Ed25519 signature before
 * sealing it into a QR `PartridgeAppHandoff`.
 */
export async function verifyIssuedSiblingLeafApprovalCert(
	certJson: string,
	expected: {
		accountDid: string;
		deviceId: string;
		signaturePublicKey: Uint8Array | number[];
		authGeneration: number;
	}
): Promise<{
	signatureBase64Url: string;
	canonicalCertJson: string;
	approverDeviceId: string;
}> {
	const trimmed = certJson.trim();
	if (!trimmed) {
		throw new Error('Issued siblingLeafApproval certificate is empty.');
	}
	let parsed: unknown;
	try {
		parsed = JSON.parse(trimmed);
	} catch {
		throw new Error('Issued siblingLeafApproval certificate is not valid JSON.');
	}
	if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
		throw new Error('Issued siblingLeafApproval certificate must be a JSON object.');
	}
	const rec = parsed as Record<string, unknown>;
	if (rec.$type !== 'blue.catbird.chat.defs#siblingLeafApproval') {
		throw new Error('Issued certificate has unexpected $type.');
	}
	if (Object.keys(rec).length !== 9) {
		throw new Error('Issued siblingLeafApproval certificate has unexpected field count.');
	}

	const expectedDid = normalizeAccountDid(expected.accountDid);
	const expectedDeviceId = expected.deviceId.trim().toLowerCase();
	const expectedPk = normalizePublicKeyBytes(expected.signaturePublicKey);
	if (!expectedPk) {
		throw new Error('Confirmed target device signaturePublicKey must be 32 bytes.');
	}
	if (!Number.isInteger(expected.authGeneration) || expected.authGeneration < 1) {
		throw new Error('Confirmed target device authGeneration must be >= 1.');
	}

	const requesterDeviceId =
		typeof rec.requesterDeviceId === 'string' ? rec.requesterDeviceId.trim() : '';
	if (!requesterDeviceId || requesterDeviceId.toLowerCase() !== expectedDeviceId) {
		throw new Error(
			`Issued siblingLeafApproval requesterDeviceId ${requesterDeviceId || '<missing>'} did not match confirmed target ${expectedDeviceId}.`
		);
	}
	const requesterPk = decodeLexiconBytesField(rec, 'requesterSigningPublicKey');
	if (!requesterPk || requesterPk.length !== 32 || !bytesEqual(requesterPk, expectedPk)) {
		throw new Error(
			'Issued siblingLeafApproval requesterSigningPublicKey did not match confirmed target key.'
		);
	}
	const requesterAuthGen = rec.requesterAuthGeneration;
	if (typeof requesterAuthGen !== 'number' || requesterAuthGen !== expected.authGeneration) {
		throw new Error(
			`Issued siblingLeafApproval requesterAuthGeneration ${String(requesterAuthGen)} did not match confirmed generation ${expected.authGeneration}.`
		);
	}

	const approverDeviceId =
		typeof rec.approverDeviceId === 'string' ? rec.approverDeviceId.trim() : '';
	if (!UUID_V4_RE.test(approverDeviceId)) {
		throw new Error('Issued siblingLeafApproval approverDeviceId must be a UUIDv4.');
	}
	if (approverDeviceId.toLowerCase() === requesterDeviceId.toLowerCase()) {
		throw new Error('Issued siblingLeafApproval approverDeviceId cannot equal requesterDeviceId.');
	}
	const approverPk = decodeLexiconBytesField(rec, 'approverSigningPublicKey');
	if (!approverPk || approverPk.length !== 32) {
		throw new Error('Issued siblingLeafApproval approverSigningPublicKey must be 32 bytes.');
	}
	if (bytesEqual(approverPk, requesterPk)) {
		throw new Error(
			'Issued siblingLeafApproval approverSigningPublicKey cannot equal requesterSigningPublicKey.'
		);
	}
	const approverKeyId = typeof rec.approverKeyId === 'string' ? rec.approverKeyId : '';
	const expectedApproverKeyId = encodeBase64Url(await sha256Bytes(approverPk));
	if (approverKeyId !== expectedApproverKeyId) {
		throw new Error(
			'Issued siblingLeafApproval approverKeyId does not match approverSigningPublicKey.'
		);
	}
	const issuedAt = typeof rec.issuedAt === 'string' ? rec.issuedAt : '';
	if (issuedAt.length !== 24 || !issuedAt.endsWith('Z')) {
		throw new Error('Issued siblingLeafApproval issuedAt is not a canonical UTC datetime.');
	}
	const sigBytes = decodeLexiconBytesField(rec, 'signature');
	if (!sigBytes || sigBytes.length !== 64) {
		throw new Error('Issued siblingLeafApproval signature must be a 64-byte Ed25519 signature.');
	}

	const transcript = buildSiblingLeafApprovalTranscript({
		requesterDid: expectedDid,
		requesterDeviceId,
		requesterSigningPublicKey: requesterPk,
		requesterAuthGeneration: requesterAuthGen,
		approverDeviceId,
		issuedAt
	});
	const approverPkCopy = new Uint8Array(32);
	approverPkCopy.set(approverPk);
	const sigCopy = new Uint8Array(64);
	sigCopy.set(sigBytes);
	const transcriptCopy = new Uint8Array(transcript.byteLength);
	transcriptCopy.set(transcript);

	let verified = false;
	try {
		const verifyKey = await crypto.subtle.importKey(
			'raw',
			approverPkCopy.buffer,
			{ name: 'Ed25519' },
			false,
			['verify']
		);
		verified = await crypto.subtle.verify(
			'Ed25519',
			verifyKey,
			sigCopy.buffer,
			transcriptCopy.buffer
		);
	} catch {
		throw new Error('Issued siblingLeafApproval Ed25519 signature verification failed.');
	}
	if (!verified) {
		throw new Error('Issued siblingLeafApproval Ed25519 signature is invalid.');
	}
	return {
		signatureBase64Url: encodeBase64Url(sigBytes),
		canonicalCertJson: trimmed,
		approverDeviceId
	};
}

/**
 * Legacy helper that deterministically maps a QR `requestedJkt` to a provisional UUIDv4 + 32-byte
 * key. MUST NEVER be passed into trust-persisting flows (`approveDevice`, `signSiblingLeafApproval`,
 * or `recognized_own_device`) because `requestedJkt` is unverified until DS/PDS enrollment.
 */
export async function deriveProvisionalDeviceIdentity(
	requestedJkt: string
): Promise<{ deviceId: string; signaturePublicKey: Uint8Array }> {
	const trimmed = requestedJkt.trim();
	if (!trimmed) {
		throw new Error('QR rendezvous offer is missing a provisional device key (requestedJkt).');
	}
	const encoder = new TextEncoder();
	const decoded = decodeBase64Url(trimmed);
	const signaturePublicKey =
		decoded && decoded.length === 32
			? decoded
			: await sha256Bytes(encoder.encode(`catbird:qr-provisional-key:v1:${trimmed}`));
	const idDigest = await sha256Bytes(encoder.encode(`catbird:qr-provisional-device:v1:${trimmed}`));
	return {
		deviceId: formatUuidV4From16Bytes(idDigest),
		signaturePublicKey
	};
}

/**
 * Extracts the signature string from a signed `#siblingLeafApproval` JSON payload, falling back
 * to a deterministic SHA-256 base64url digest of the canonical JSON when no nested `signature`
 * field is present.
 */
export async function extractApprovalSignature(certJson: string): Promise<string> {
	const trimmed = certJson.trim();
	if (!trimmed) {
		throw new Error('Empty sibling approval certificate.');
	}
	try {
		const parsed = JSON.parse(trimmed) as Record<string, unknown>;
		const sigField = parsed.signature ?? parsed.sig;
		if (typeof sigField === 'string' && sigField.trim().length > 0) {
			return sigField.trim();
		}
		if (sigField && typeof sigField === 'object' && '$bytes' in sigField) {
			const bytesVal = (sigField as { $bytes?: unknown }).$bytes;
			if (typeof bytesVal === 'string' && bytesVal.trim().length > 0) {
				return bytesVal.trim();
			}
		}
	} catch {
		// Fall through to deterministic digest
	}
	const digest = await sha256Bytes(new TextEncoder().encode(trimmed));
	return encodeBase64Url(digest);
}

/**
 * Builds the canonical `partridge_epoch_root` payload bound to the approving device's current
 * backup epoch and the initiating device's QR provisional key (`requestedJkt`).
 */
export function buildPartridgeEpochRoot(
	status: BackupStatusForHandoff,
	requestedJkt: string,
	approverDeviceId?: string | null
): string {
	const resolvedApproverDeviceId =
		approverDeviceId?.trim() || status.current_device_id?.trim() || null;
	const payload = JSON.stringify({
		v: 1,
		mailboxSpaceUri: status.mailbox_space_uri ?? '',
		epochSeq: Number(status.epoch_seq ?? 0),
		approverDeviceId: resolvedApproverDeviceId,
		requestedJkt: requestedJkt.trim()
	});
	return encodeBase64Url(new TextEncoder().encode(payload));
}

function parsePendingHandoff(raw: unknown): PendingQrHandoff | null {
	if (!raw || typeof raw !== 'object') return null;
	const rec = raw as Record<string, unknown>;
	if (typeof rec.did !== 'string' || !rec.did.trim()) return null;
	let normalizedDid: string;
	try {
		normalizedDid = normalizeAccountDid(rec.did);
	} catch {
		return null;
	}
	const candidateHandoff = rec.appHandoff as Partial<PartridgeAppHandoffPayload> | null | undefined;
	if (!isCompletePartridgeAppHandoff(candidateHandoff)) {
		return null;
	}
	const createdAtMs = typeof rec.createdAtMs === 'number' ? rec.createdAtMs : Number.NaN;
	const expiresAtMs = typeof rec.expiresAtMs === 'number' ? rec.expiresAtMs : Number.NaN;
	if (!Number.isFinite(createdAtMs) || !Number.isFinite(expiresAtMs)) return null;
	return {
		did: normalizedDid,
		appHandoff: {
			partridge_epoch_root: candidateHandoff.partridge_epoch_root.trim(),
			sibling_approve_sig: candidateHandoff.sibling_approve_sig.trim(),
			sibling_leaf_cert_json: candidateHandoff.sibling_leaf_cert_json.trim()
		},
		requestedJkt: typeof rec.requestedJkt === 'string' ? rec.requestedJkt : null,
		createdAtMs,
		expiresAtMs
	};
}

/**
 * Scrubs any pending QR handoff from in-memory desktop state, protected browser IndexedDB
 * keystore (both envelope and ephemeral non-extractable wrapping key), and any legacy DOM storage.
 */
export async function clearPendingQrHandoff(): Promise<void> {
	_memoryPendingHandoff = null;
	await clearEncryptedQrHandoffPayload();
}

/**
 * Persists a QR backup handoff across Bluesky OAuth without ever writing plaintext to DOM storage:
 * - On web (`!isTauri`): seals in IndexedDB (`catbird_mls_webcrypto_v2`) under a fresh ephemeral
 *   non-extractable `AES-GCM-256` `CryptoKey` with a 12-byte random IV and DID-bound AAD.
 *   Never writes to `sessionStorage` or `localStorage`. Fails closed (returns `null`) if WebCrypto
 *   or protected IndexedDB storage is unavailable so standard OAuth + `/welcome` recovery proceeds.
 * - On desktop (`isTauri`): stores in process memory only.
 */
export async function storePendingQrHandoff(
	did: string,
	appHandoff: Partial<PartridgeAppHandoffPayload> | null | undefined,
	opts: PendingQrHandoffStorageOptions = {}
): Promise<PendingQrHandoff | null> {
	await clearPendingQrHandoff();
	if (!isCompletePartridgeAppHandoff(appHandoff)) {
		return null;
	}
	let normalizedDid: string;
	try {
		normalizedDid = normalizeAccountDid(did);
	} catch {
		return null;
	}
	const nowMs = opts.nowMs ?? Date.now();
	const ttlMs = opts.ttlMs ?? PENDING_QR_HANDOFF_TTL_MS;
	const record: PendingQrHandoff = {
		did: normalizedDid,
		appHandoff: {
			partridge_epoch_root: appHandoff.partridge_epoch_root.trim(),
			sibling_approve_sig: appHandoff.sibling_approve_sig.trim(),
			sibling_leaf_cert_json: appHandoff.sibling_leaf_cert_json.trim()
		},
		requestedJkt: opts.requestedJkt?.trim() || null,
		createdAtMs: nowMs,
		expiresAtMs: nowMs + ttlMs
	};
	if (opts.isTauri) {
		_memoryPendingHandoff = record;
		return record;
	}
	const stored = await storeEncryptedQrHandoffPayload(
		normalizedDid,
		JSON.stringify(record),
		record.expiresAtMs
	);
	return stored ? record : null;
}

/**
 * Peeks at a stored pending QR handoff without consuming it, automatically scrubbing expired or
 * malformed entries.
 */
export async function peekPendingQrHandoff(
	opts: Pick<PendingQrHandoffStorageOptions, 'isTauri' | 'nowMs'> = {}
): Promise<PendingQrHandoff | null> {
	const nowMs = opts.nowMs ?? Date.now();
	if (opts.isTauri) {
		const record = _memoryPendingHandoff;
		if (!record || nowMs >= record.expiresAtMs) {
			await clearPendingQrHandoff();
			return null;
		}
		return record;
	}
	const peeked = await peekEncryptedQrHandoffPayload(nowMs);
	if (!peeked) {
		return null;
	}
	let record: PendingQrHandoff | null = null;
	try {
		record = parsePendingHandoff(JSON.parse(peeked.plaintextJson));
	} catch {
		record = null;
	}
	if (!record || nowMs >= record.expiresAtMs) {
		await clearPendingQrHandoff();
		return null;
	}
	return record;
}

/**
 * Atomically reads and ALWAYS scrubs/shreds the stored pending QR handoff (including its ephemeral
 * non-extractable wrapping key on web), verifying TTL and exact DID match against the post-OAuth
 * signed-in DID before returning `{ status: 'matched', handoff }`.
 */
export async function consumePendingQrHandoffForDid(
	signedInDid: string,
	opts: Pick<PendingQrHandoffStorageOptions, 'isTauri' | 'nowMs'> = {}
): Promise<ConsumePendingQrHandoffResult> {
	const nowMs = opts.nowMs ?? Date.now();
	if (opts.isTauri) {
		const record = _memoryPendingHandoff;
		await clearPendingQrHandoff();
		if (!record) {
			return { status: 'none' };
		}
		if (nowMs >= record.expiresAtMs) {
			return { status: 'expired' };
		}
		let normalizedSignedInDid: string;
		try {
			normalizedSignedInDid = normalizeAccountDid(signedInDid);
		} catch {
			return { status: 'did_mismatch' };
		}
		if (normalizedSignedInDid !== record.did) {
			return { status: 'did_mismatch' };
		}
		return { status: 'matched', handoff: record };
	}

	_memoryPendingHandoff = null;
	const taken = await takeEncryptedQrHandoffPayloadForDid(signedInDid, nowMs);
	if (taken.status !== 'matched') {
		return taken;
	}
	let record: PendingQrHandoff | null = null;
	try {
		record = parsePendingHandoff(JSON.parse(taken.plaintextJson));
	} catch {
		return { status: 'none' };
	}
	if (!record) {
		return { status: 'none' };
	}
	if (nowMs >= record.expiresAtMs) {
		return { status: 'expired' };
	}
	let normalizedSignedInDid: string;
	try {
		normalizedSignedInDid = normalizeAccountDid(signedInDid);
	} catch {
		return { status: 'did_mismatch' };
	}
	if (normalizedSignedInDid !== record.did) {
		return { status: 'did_mismatch' };
	}
	return { status: 'matched', handoff: record };
}
