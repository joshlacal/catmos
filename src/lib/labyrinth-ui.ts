/**
 * Labyrinth 1.1 & Spaces eligibility UI helpers (`I15`, `I16`, `modern-web-guidance: passkey-registration`).
 *
 * Enforces:
 * - Enrolled-on-this-device marker: records that this browser profile finished enrolling for an account
 *   and zero KeyPackage uploads until explicit user opt-in).
 * - `I15`: Spaces-required gate (`pdsSupportsSpaces` + explicit Space & create-only repo scopes).
 * - WebAuthn capability probing, Passkey PRF assertion restore, and multi-device self-revoke guards.
 */

import { normalizeAccountDid, tryNormalizeAccountDid } from './did.ts';

export const REQUIRED_LABYRINTH_OAUTH_SCOPES = [
	'atproto',
	'blob:*/*',
	'repo:blue.catbird.partridge.mailboxKeys',
	'repo:blue.catbird.chat.device?action=create',
	'repo:blue.catbird.chat.deviceRevocation?action=create',
	'space:blue.catbird.partridge.mailbox?action=create&action=delete&action=read&action=update&collection=blue.catbird.partridge.attachmentManifest&collection=blue.catbird.partridge.circleOwnerState&collection=blue.catbird.partridge.device&collection=blue.catbird.partridge.epoch&collection=blue.catbird.partridge.epochMember&collection=blue.catbird.partridge.inviteLinkSecret&collection=blue.catbird.partridge.otcSession&collection=blue.catbird.partridge.ownerBatch&collection=blue.catbird.partridge.readState&collection=blue.catbird.partridge.virtualDevice&manage=create&manage=delete',
	'space:blue.catbird.partridge.conversation?action=create&action=delete&action=read&action=update&authority=*&collection=blue.catbird.partridge.attachmentManifest&collection=blue.catbird.partridge.authorRedaction&collection=blue.catbird.partridge.batch&collection=blue.catbird.partridge.mek'
] as const;

export const UPGRADEABLE_LABYRINTH_OAUTH_SCOPES = REQUIRED_LABYRINTH_OAUTH_SCOPES.filter(
	(scope) => scope !== 'atproto'
);

export const LABYRINTH_PASSKEY_RP_ID = 'passkey.catbird.blue';
export const LABYRINTH_PRF_DOMAIN_PREFIX = 'catbird.labyrinth.passkey-recovery.v1:';

export interface KeyValueStorageLike {
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
	removeItem(key: string): void;
}

export interface SpacesGateUiResult {
	eligible: boolean;
	missingScopes: string[];
	message: string;
}

export interface PasskeyPrfCapabilityResult {
	canRegisterPasskeyPrf: boolean;
	reason: string | null;
}

export interface PublicKeyCredentialStaticLike {
	getClientCapabilities?: () => Promise<Record<string, boolean | undefined>>;
	signalUnknownCredential?: (options: { rpId: string; credentialId: string }) => Promise<void>;
}

export type LabyrinthDeviceLifecycleState =
	'active' | 'pending_approval' | 'dormant' | 'pds_only' | 'ds_unavailable' | 'revoked';

export interface LabyrinthDeviceEntryView {
	deviceId: string;
	deviceName: string;
	isCurrent: boolean;
	status: LabyrinthDeviceLifecycleState;
	/** True when this device is unrecognized locally or reported PDS-only (`P0 S4`). */
	unrecognized: boolean;
	verificationTier?: string | null;
	lastActiveAt: string | null;
	dormantAt: string | null;
}

/**
 * Returns sibling devices that warrant a persistent, non-dismissible security alert banner:
 * unrecognized siblings, PDS-only ghost records, or siblings awaiting approval (`P0 S4`).
 */
export function getSecurityAlertDevices(
	devices: readonly LabyrinthDeviceEntryView[]
): LabyrinthDeviceEntryView[] {
	return devices.filter(
		(device) =>
			!device.isCurrent &&
			device.status !== 'revoked' &&
			(device.unrecognized || device.status === 'pds_only' || device.status === 'pending_approval')
	);
}

export type BackupHealthLevel = 'healthy' | 'attention' | 'stalled';

export type BackupSyncState = 'setting_up' | 'established' | 'pending' | 'stalled';

export interface BackupRotationExclusionSummary {
	device_key_hex?: string | null;
	reason: string;
	recovery_method?: string | null;
}

export interface BackupHealthIssue {
	kind:
		| 'directory_stalled'
		| 'recovery_stale'
		| 'recovery_attention'
		| 'rotation_exclusions'
		| 'directory_pending';
	severity: 'warn' | 'error';
	title: string;
	detail: string;
}

export interface BackupHealthSummary {
	level: BackupHealthLevel;
	headline: string;
	syncState: BackupSyncState;
	syncLabel: string;
	archiveEstablished: boolean;
	recoveryNeedsAttention: boolean;
	recoveryMethodStale: boolean;
	rotationExclusions: BackupRotationExclusionSummary[];
	pendingDirectoryEpoch: number | null;
	directoryPublicationStalled: boolean;
	directoryPublicationRetryCount: number;
	directoryPublicationError: string | null;
	issues: BackupHealthIssue[];
}

export interface PasskeyPrfAssertionResult {
	credentialId: Uint8Array;
	prfOutput32: Uint8Array;
}

export const CHAT_DATA_GENERATION = '2026-12-pq0010';

function defaultPrefStorage(): KeyValueStorageLike | null {
	return typeof localStorage !== 'undefined' ? localStorage : null;
}

function optInPrefKey(did: string): string {
	return `catbird:mls_opted_in:${tryNormalizeAccountDid(did)}`;
}

function dataGenerationPrefKey(did: string): string {
	return `catbird:chat_data_generation:${tryNormalizeAccountDid(did)}`;
}

export function getChatDataGenerationForDid(
	did: string,
	storage: KeyValueStorageLike | null = defaultPrefStorage()
): string | null {
	const trimmed = tryNormalizeAccountDid(did);
	if (!trimmed || !storage) return null;
	const value = storage.getItem(dataGenerationPrefKey(trimmed))?.trim();
	return value ? value : null;
}

export function setChatDataGenerationForDid(
	did: string,
	generation: string,
	storage: KeyValueStorageLike | null = defaultPrefStorage()
): void {
	const trimmed = tryNormalizeAccountDid(did);
	if (!trimmed || !storage) return;
	storage.setItem(dataGenerationPrefKey(trimmed), generation);
}

export function clearChatDataGenerationForDid(
	did: string,
	storage: KeyValueStorageLike | null = defaultPrefStorage()
): void {
	const trimmed = tryNormalizeAccountDid(did);
	if (!trimmed || !storage) return;
	storage.removeItem(dataGenerationPrefKey(trimmed));
}

export function isUnsupportedDataGenerationError(err: unknown): boolean {
	const msg =
		err instanceof Error
			? err.message
			: typeof err === 'string'
				? err
				: err && typeof err === 'object' && 'message' in err
					? String((err as { message?: unknown }).message ?? '')
					: String(err ?? '');
	return (
		msg.includes('Unsupported local chat data generation') ||
		msg.includes('LocalStateFormatUnsupported')
	);
}

/**
 * Returns `true` ONLY once this device has finished enrolling for encrypted chat / Spaces
 * on this browser profile (the enrolled-on-this-device marker; `false` until enrollment finishes).
 */
export function isMlsOptedInForDid(
	did: string,
	storage: KeyValueStorageLike | null = defaultPrefStorage()
): boolean {
	const trimmed = tryNormalizeAccountDid(did);
	if (!trimmed || !storage) return false;
	return storage.getItem(optInPrefKey(trimmed)) === '1';
}

export function setMlsOptedInForDid(
	did: string,
	optedIn: boolean,
	storage: KeyValueStorageLike | null = defaultPrefStorage()
): void {
	const trimmed = tryNormalizeAccountDid(did);
	if (!trimmed || !storage) return;
	if (optedIn) {
		storage.setItem(optInPrefKey(trimmed), '1');
	} else {
		storage.removeItem(optInPrefKey(trimmed));
	}
}

const VALID_REPO_RECORD_ACTIONS = new Set(['create', 'update', 'delete']);
const VALID_SPACE_RECORD_ACTIONS = new Set(['read', 'read_self', 'create', 'update', 'delete']);
const SPACE_DEFAULT_ACTIONS = ['read', 'create', 'update', 'delete'] as const;
const VALID_SPACE_MANAGE_ACTIONS = new Set(['create', 'update', 'delete']);
const VALID_NSID_COLLECTION_RE = /^[A-Za-z0-9.-]+$/;

function decodeScopeParamValue(raw: string): string | null {
	if (!raw.includes('%')) return raw;
	try {
		return decodeURIComponent(raw);
	} catch {
		return null;
	}
}

function splitOnce(input: string, separator: string): [string, string | null] {
	const idx = input.indexOf(separator);
	if (idx < 0) return [input, null];
	return [input.slice(0, idx), input.slice(idx + separator.length)];
}

function repoScopeGranted(grantedScopes: readonly string[], required: string): boolean {
	const [reqBase, reqQuery] = splitOnce(required, '?');
	if (!reqBase.startsWith('repo:')) return false;
	const reqNsid = reqBase.slice('repo:'.length);
	if (!reqNsid) return false;

	let reqActions: string[];
	if (reqQuery !== null) {
		if (!reqQuery) return false;
		reqActions = [];
		for (const pair of reqQuery.split('&')) {
			const [key, val] = splitOnce(pair, '=');
			if (key !== 'action' || val === null || !VALID_REPO_RECORD_ACTIONS.has(val)) {
				return false;
			}
			reqActions.push(val);
		}
		if (reqActions.length === 0) return false;
	} else {
		reqActions = ['create', 'update', 'delete'];
	}

	return grantedScopes.some((rawGrant) => {
		const grant = rawGrant.trim();
		const [grantBase, grantQuery] = splitOnce(grant, '?');
		if (!grantBase.startsWith('repo:')) return false;

		const grantedCollections: string[] = [];
		const inlineCollection = grantBase.slice('repo:'.length);
		if (inlineCollection) {
			grantedCollections.push(inlineCollection);
		}

		const grantedActions: string[] = [];
		if (grantQuery !== null) {
			if (!grantQuery) return false;
			for (const pair of grantQuery.split('&')) {
				const [k, v] = splitOnce(pair, '=');
				if (!k || !v) return false;
				if (k === 'action' && VALID_REPO_RECORD_ACTIONS.has(v)) {
					grantedActions.push(v);
				} else if (k === 'collection' && (v === '*' || VALID_NSID_COLLECTION_RE.test(v))) {
					grantedCollections.push(v);
				} else {
					return false;
				}
			}
		}

		if (grantedCollections.length === 0) return false;
		const collectionMatches =
			grantedCollections.includes('*') || grantedCollections.includes(reqNsid);
		if (!collectionMatches) return false;

		if (grantedActions.length === 0) {
			// Unparameterized `repo:<nsid>`, `repo:*`, or `repo:?collection=*` grants create, update, and delete.
			return true;
		}
		return reqActions.every((reqAction) => grantedActions.includes(reqAction));
	});
}

/**
 * Evaluate whether `required` OAuth scope is satisfied by `grantedScopes` using
 * query-parameter subsumption matching `catbird-mls/src/client/spaces_gate.rs`.
 */
export function scopeGranted(
	grantedScopes: readonly string[],
	required: string,
	accountDid = ''
): boolean {
	if (required.startsWith('repo:')) {
		return repoScopeGranted(grantedScopes, required);
	}

	const [family, requiredQuery] = splitOnce(required, '?');
	if (family.startsWith('space:') && requiredQuery !== null) {
		const requiredPairs: Array<[string, string]> = [];
		for (const pair of requiredQuery.split('&')) {
			const [rk, rv] = splitOnce(pair, '=');
			if (rk && rv !== null) {
				requiredPairs.push([rk, rv]);
			}
		}
		const canonicalAccountDid = tryNormalizeAccountDid(accountDid);

		return grantedScopes.some((rawGrant) => {
			const [grantedFamily, query] = splitOnce(rawGrant.trim(), '?');
			if (query === null || !query || grantedFamily !== family) return false;

			const params: Array<[string, string]> = [];
			let authority: string | null = null;
			let skey: string | null = null;
			let hasExplicitAction = false;

			for (const pair of query.split('&')) {
				const [key, rawValue] = splitOnce(pair, '=');
				if (!key || rawValue === null) return false;
				const value = decodeScopeParamValue(rawValue);
				if (!value) return false;
				if (key === 'authority') {
					if (authority !== null) return false;
					authority = value;
				} else if (key === 'skey') {
					if (skey !== null) return false;
					skey = value;
				} else if (key === 'collection') {
					if (value !== '*' && !VALID_NSID_COLLECTION_RE.test(value)) return false;
				} else if (key === 'action') {
					if (!VALID_SPACE_RECORD_ACTIONS.has(value)) return false;
					hasExplicitAction = true;
				} else if (key === 'manage') {
					if (!VALID_SPACE_MANAGE_ACTIONS.has(value)) return false;
				} else {
					return false;
				}
				params.push([key, value]);
			}

			// Per @atproto/oauth-scopes SpacePermission grammar, omitting `action` means
			// the default action set (`read`, `create`, `update`, `delete`); `collection`
			// still defaults to empty (no write collections).
			if (!hasExplicitAction) {
				for (const defaultAction of SPACE_DEFAULT_ACTIONS) {
					params.push(['action', defaultAction]);
				}
			}

			const effectiveAuthority = authority ?? 'self';
			const anyAuthority = requiredPairs.some(
				([reqKey, reqVal]) => reqKey === 'authority' && reqVal === '*'
			);
			const authorityMatches = anyAuthority
				? effectiveAuthority === '*'
				: effectiveAuthority === 'self' ||
					effectiveAuthority === '*' ||
					(canonicalAccountDid !== '' &&
						tryNormalizeAccountDid(effectiveAuthority) === canonicalAccountDid);
			if (!authorityMatches) return false;

			const personal = family === 'space:blue.catbird.partridge.mailbox';
			if (skey !== null && skey !== '*' && !(personal && skey === 'self')) {
				return false;
			}

			return requiredPairs.every(
				([reqKey, reqVal]) =>
					reqKey === 'authority' ||
					params.some(([pk, pv]) => pk === reqKey && pv === reqVal) ||
					(reqKey === 'action' &&
						reqVal === 'read_self' &&
						params.some(([pk, pv]) => pk === 'action' && pv === 'read')) ||
					(reqKey === 'collection' && params.some(([pk, pv]) => pk === 'collection' && pv === '*'))
			);
		});
	}

	return grantedScopes.some((rawGrant) => {
		const grant = rawGrant.trim();
		return (
			grant === required ||
			(required === 'atproto' && grant === 'transition:generic') ||
			(required.startsWith('blob:') && grant === 'blob:*/*')
		);
	});
}

/**
 * Normalize requested scopes for `POST /auth/upgrade` (`additional_scopes`),
 * excluding `'atproto'` (which `nest` carries forward from the active session).
 */
export function buildUpgradeAdditionalScopes(
	requestedScopes: readonly string[] = REQUIRED_LABYRINTH_OAUTH_SCOPES
): string[] {
	const deduped: string[] = [];
	const seen = new Set<string>();
	for (const raw of requestedScopes) {
		const trimmed = raw.trim();
		if (!trimmed || trimmed === 'atproto' || seen.has(trimmed)) continue;
		seen.add(trimmed);
		deduped.push(trimmed);
	}
	return deduped;
}

/** Evaluate `I15` Spaces capability and required OAuth scopes for UI display. */
export function evaluateSpacesGateForUi(
	pdsSupportsSpaces: boolean,
	grantedScopes: readonly string[],
	accountDid = ''
): SpacesGateUiResult {
	const normalizedGrants = grantedScopes.map((s) => s.trim()).filter(Boolean);
	const missingScopes = REQUIRED_LABYRINTH_OAUTH_SCOPES.filter(
		(required) => !scopeGranted(normalizedGrants, required, accountDid)
	);

	if (!pdsSupportsSpaces) {
		return {
			eligible: false,
			missingScopes,
			message:
				"Your Bluesky server doesn't support ATProto Spaces yet. Catbird Chat keeps your encrypted backup in Spaces on your own server, so it needs a server with ATProto Spaces."
		};
	}

	if (missingScopes.length > 0) {
		return {
			eligible: false,
			missingScopes,
			message:
				'Catbird Chat needs permission to store your encrypted backup on your Bluesky account. Approve it to continue.'
		};
	}

	return {
		eligible: true,
		missingScopes: [],
		message: 'Encrypted backup on ATProto Spaces is on.'
	};
}

// The association Worker names catmos.catbird.blue as a WebAuthn related origin.
export function resolveLabyrinthPasskeyRpId(
	hostname?: string | null,
	protocol = typeof window !== 'undefined' ? window.location.protocol : 'https:'
): string {
	const host = hostname?.trim().toLowerCase();
	if (!host) return LABYRINTH_PASSKEY_RP_ID;
	const loopback = host === 'localhost' || host === '127.0.0.1' || host === '[::1]';
	if (loopback && (protocol === 'https:' || protocol === 'http:')) return host;
	if (
		protocol === 'https:' &&
		(host === LABYRINTH_PASSKEY_RP_ID ||
			host.endsWith('.' + LABYRINTH_PASSKEY_RP_ID) ||
			host === 'catmos.catbird.blue')
	)
		return LABYRINTH_PASSKEY_RP_ID;
	throw new Error('Passkeys work in the Catbird Chat web app; on this device use a recovery code.');
}

export async function requireBackupEligiblePasskey(
	data: ArrayBuffer | undefined,
	rpId: string,
	ceremony: 'registration' | 'assertion'
): Promise<void> {
	const bytes = data ? new Uint8Array(data) : null;
	// WebAuthn authenticator data contains a 32-byte RP hash, flags, then a 32-bit counter.
	// Require user presence (0x01), verification (0x04) and backup eligibility (0x08).
	// Registration also carries the attested credential data flag.
	const requiredFlags = ceremony === 'registration' ? 0x4d : 0x0d;
	if (!bytes || bytes.length < 37 || (bytes[32] & requiredFlags) !== requiredFlags) {
		throw new Error('Use a passkey that syncs across your devices, or use a recovery code.');
	}
	const rpHash = new Uint8Array(
		await crypto.subtle.digest('SHA-256', new TextEncoder().encode(rpId))
	);
	if (!rpHash.every((byte, index) => bytes[index] === byte)) {
		throw new Error("This passkey wasn't made for Catbird Chat.");
	}
}

/** An opaque, independent user handle for each WebAuthn registration. */
export function createLabyrinthPasskeyUserId(): Uint8Array {
	return crypto.getRandomValues(new Uint8Array(32));
}

/**
 * Derive the deterministic 32-byte WebAuthn PRF evaluation salt
 * (`SHA-256("catbird.labyrinth.passkey-recovery.v1:" + canonicalDid)`),
 * matching iOS `LabyrinthSettingsAndRestoreView.swift` and Android `LabyrinthPasskeyManager.kt`.
 */
export async function deriveLabyrinthPrfSalt(did: string): Promise<Uint8Array> {
	const canonicalDid = normalizeAccountDid(did);
	const digest = await crypto.subtle.digest(
		'SHA-256',
		new TextEncoder().encode(`${LABYRINTH_PRF_DOMAIN_PREFIX}${canonicalDid}`)
	);
	return new Uint8Array(digest);
}

/**
 * Execute a WebAuthn `navigator.credentials.get` PRF assertion ceremony to
 * recover the 32-byte Labyrinth PRF secret for an existing passkey wrap.
 */
export async function performPasskeyPrfAssertion(params: {
	did: string;
	rpId?: string;
	allowCredentialIds?: readonly Uint8Array[];
	credentialsContainer?: {
		get: (options: CredentialRequestOptions) => Promise<Credential | null>;
	};
}): Promise<PasskeyPrfAssertionResult> {
	const container =
		params.credentialsContainer ??
		(typeof navigator !== 'undefined' ? navigator.credentials : undefined);
	if (!container || typeof container.get !== 'function') {
		throw new Error('WebAuthn credentials API is unavailable in this environment.');
	}

	const prfSalt = await deriveLabyrinthPrfSalt(params.did);
	const challenge = crypto.getRandomValues(new Uint8Array(32));
	const rpId =
		params.rpId ??
		resolveLabyrinthPasskeyRpId(
			typeof window !== 'undefined' ? window.location?.hostname : undefined
		);

	const allowCredentials: PublicKeyCredentialDescriptor[] | undefined =
		params.allowCredentialIds && params.allowCredentialIds.length > 0
			? params.allowCredentialIds.map((id) => ({
					type: 'public-key' as const,
					id: new Uint8Array(id) as BufferSource
				}))
			: undefined;

	const assertion = (await container.get({
		publicKey: {
			challenge: challenge as BufferSource,
			rpId,
			userVerification: 'required',
			allowCredentials,
			extensions: {
				prf: {
					eval: {
						first: prfSalt as BufferSource
					}
				}
			} as AuthenticationExtensionsClientInputs
		}
	})) as PublicKeyCredential | null;

	if (!assertion) {
		throw new Error("The passkey didn't respond. Try again.");
	}

	await requireBackupEligiblePasskey(
		(assertion.response as AuthenticatorAssertionResponse).authenticatorData,
		rpId,
		'assertion'
	);
	const ext = assertion.getClientExtensionResults() as {
		prf?: { results?: { first?: BufferSource } };
	};
	const firstOut = ext.prf?.results?.first;
	if (!firstOut) {
		throw new Error("This passkey can't unlock your backup. Use your recovery code instead.");
	}

	const prfOutput32 =
		firstOut instanceof ArrayBuffer
			? new Uint8Array(firstOut)
			: ArrayBuffer.isView(firstOut)
				? new Uint8Array(firstOut.buffer, firstOut.byteOffset, firstOut.byteLength)
				: new Uint8Array(0);
	if (prfOutput32.byteLength !== 32) {
		throw new Error("This passkey can't unlock your backup. Use your recovery code instead.");
	}

	return {
		credentialId: new Uint8Array(assertion.rawId),
		prfOutput32
	};
}

export function isCurrentLabyrinthDevice(
	deviceId: string | null | undefined,
	currentDeviceId: string | null | undefined
): boolean {
	const left = (deviceId ?? '').trim().toLowerCase();
	const right = (currentDeviceId ?? '').trim().toLowerCase();
	if (!left || !right) return false;
	return left === right;
}

export function assertCanRevokeLabyrinthDevice(
	targetDeviceId: string,
	currentDeviceId: string | null | undefined
): void {
	const trimmedTarget = (targetDeviceId ?? '').trim();
	if (!trimmedTarget) {
		throw new Error('Target device identifier is required for revocation.');
	}
	if (isCurrentLabyrinthDevice(trimmedTarget, currentDeviceId)) {
		throw new Error(
			'Cannot revoke this device from itself; sign out to retire this device instead.'
		);
	}
}

function coerceOptionalIsoTimestamp(value: unknown): string | null {
	if (typeof value === 'string' && value.trim()) {
		return value.trim();
	}
	if (typeof value === 'number' && Number.isFinite(value) && value > 0) {
		const ms = value > 1e12 ? value : value * 1000;
		return new Date(ms).toISOString();
	}
	return null;
}

export function normalizeLabyrinthDeviceList(
	rawStatus: unknown,
	currentDeviceId: string | null | undefined
): LabyrinthDeviceEntryView[] {
	if (typeof rawStatus !== 'object' || rawStatus === null) return [];
	const statusObj = rawStatus as Record<string, unknown>;
	const byId = new Map<string, LabyrinthDeviceEntryView>();

	const rawDevices = Array.isArray(statusObj.devices) ? statusObj.devices : [];
	for (const item of rawDevices) {
		if (typeof item !== 'object' || item === null) continue;
		const rec = item as Record<string, unknown>;
		const deviceId = String(rec.device_id ?? rec.deviceId ?? '').trim();
		if (!deviceId) continue;
		const rawName = String(rec.device_name ?? rec.deviceName ?? '').trim();
		const isCurrent =
			Boolean(rec.is_current ?? rec.isCurrent ?? rec.is_current_device ?? rec.isCurrentDevice) ||
			isCurrentLabyrinthDevice(deviceId, currentDeviceId);
		const dormantAt = coerceOptionalIsoTimestamp(rec.dormant_at ?? rec.dormantAt);
		const lastActiveAt = coerceOptionalIsoTimestamp(rec.last_active_at ?? rec.lastActiveAt);
		const rawLifecycle = String(rec.status ?? rec.state ?? '')
			.trim()
			.toLowerCase();
		const isPending =
			Boolean(rec.pending_approval ?? rec.pendingApproval) ||
			rawLifecycle === 'pending_approval' ||
			rawLifecycle === 'pending';
		const lifecycle: LabyrinthDeviceLifecycleState =
			rawLifecycle === 'pds_only'
				? 'pds_only'
				: rawLifecycle === 'ds_unavailable'
					? 'ds_unavailable'
					: rawLifecycle === 'revoked'
						? 'revoked'
						: isPending
							? 'pending_approval'
							: dormantAt || rawLifecycle === 'dormant'
								? 'dormant'
								: 'active';
		const unrecognized =
			lifecycle === 'revoked' || isCurrent
				? false
				: Boolean(rec.unrecognized) || lifecycle === 'pds_only';
		const verificationTierRaw = rec.verification_tier ?? rec.verificationTier;
		const verificationTier =
			typeof verificationTierRaw === 'string' && verificationTierRaw.trim()
				? verificationTierRaw.trim()
				: null;

		byId.set(deviceId.toLowerCase(), {
			deviceId,
			deviceName:
				rawName ||
				(isCurrent
					? 'This device'
					: lifecycle === 'pds_only'
						? 'Unrecognized PDS device'
						: 'Another device'),
			isCurrent,
			status: lifecycle,
			unrecognized,
			verificationTier,
			lastActiveAt,
			dormantAt
		});
	}

	const activeIds = Array.isArray(statusObj.active_device_ids) ? statusObj.active_device_ids : [];
	for (const rawId of activeIds) {
		const deviceId = String(rawId ?? '').trim();
		if (!deviceId) continue;
		const key = deviceId.toLowerCase();
		if (byId.has(key)) continue;
		const isCurrent = isCurrentLabyrinthDevice(deviceId, currentDeviceId);
		byId.set(key, {
			deviceId,
			deviceName: isCurrent ? 'This device' : 'Another device',
			isCurrent,
			status: 'active',
			unrecognized: false,
			verificationTier: null,
			lastActiveAt: null,
			dormantAt: null
		});
	}

	const pendingIds = Array.isArray(statusObj.pending_device_ids)
		? statusObj.pending_device_ids
		: [];
	for (const rawId of pendingIds) {
		const deviceId = String(rawId ?? '').trim();
		if (!deviceId) continue;
		const key = deviceId.toLowerCase();
		const isCurrent = isCurrentLabyrinthDevice(deviceId, currentDeviceId);
		const existing = byId.get(key);
		byId.set(key, {
			deviceId,
			deviceName: existing?.deviceName ?? (isCurrent ? 'This device' : 'Another device'),
			isCurrent,
			status: 'pending_approval',
			unrecognized: existing?.unrecognized ?? false,
			verificationTier: existing?.verificationTier ?? null,
			lastActiveAt: existing?.lastActiveAt ?? null,
			dormantAt: existing?.dormantAt ?? null
		});
	}

	const priority = (d: LabyrinthDeviceEntryView): number => {
		if (d.isCurrent) return 0;
		if (d.status === 'pds_only' || d.unrecognized) return 1;
		if (d.status === 'pending_approval') return 2;
		if (d.status === 'ds_unavailable') return 3;
		if (d.status === 'active') return 4;
		if (d.status === 'dormant') return 5;
		return 6;
	};
	const entries = Array.from(byId.values());
	entries.sort((a, b) => {
		const pa = priority(a);
		const pb = priority(b);
		if (pa !== pb) return pa - pb;
		return a.deviceId.localeCompare(b.deviceId);
	});
	return entries;
}

const MAX_HEALTH_ERROR_LEN = 180;

function sanitizeStatusMessage(raw: unknown): string | null {
	if (typeof raw !== 'string') return null;
	const collapsed = raw.replace(/\s+/g, ' ').trim();
	if (!collapsed) return null;
	// Redact recovery-code-like sequences or long hex/base32 secrets if they ever appear in error text.
	const redacted = collapsed
		.replace(/\b(?:[A-Z0-9]{4}-){4,}[A-Z0-9]{4}\b/gi, '[redacted]')
		.replace(/\b[0-9a-f]{32,}\b/gi, '[redacted]');
	if (redacted.length <= MAX_HEALTH_ERROR_LEN) return redacted;
	return `${redacted.slice(0, MAX_HEALTH_ERROR_LEN - 1)}…`;
}

function normalizeRotationExclusions(raw: unknown): BackupRotationExclusionSummary[] {
	if (!Array.isArray(raw)) return [];
	const out: BackupRotationExclusionSummary[] = [];
	for (const entry of raw) {
		if (typeof entry !== 'object' || entry === null) continue;
		const obj = entry as Record<string, unknown>;
		const reason = sanitizeStatusMessage(obj.reason) ?? 'Excluded during key rotation';
		const deviceKeyHex =
			typeof obj.device_key_hex === 'string' && obj.device_key_hex.trim()
				? obj.device_key_hex.trim()
				: null;
		const recoveryMethod =
			typeof obj.recovery_method === 'string' && obj.recovery_method.trim()
				? obj.recovery_method.trim()
				: null;
		out.push({
			device_key_hex: deviceKeyHex,
			reason,
			recovery_method: recoveryMethod
		});
	}
	return out;
}

function formatExclusionMethodLabel(method: string | null | undefined): string | null {
	if (!method) return null;
	const normalized = method.trim().toLowerCase();
	if (normalized === 'passkey_prf' || normalized === 'passkey') return 'passkey';
	if (normalized === 'recovery_code') return 'recovery code';
	return normalized.replace(/_/g, ' ');
}

export function deriveBackupHealthSummary(rawStatus: unknown): BackupHealthSummary {
	if (typeof rawStatus !== 'object' || rawStatus === null) {
		return {
			level: 'healthy',
			headline: 'Backup is on',
			syncState: 'setting_up',
			syncLabel: 'Setting up your backup…',
			archiveEstablished: false,
			recoveryNeedsAttention: false,
			recoveryMethodStale: false,
			rotationExclusions: [],
			pendingDirectoryEpoch: null,
			directoryPublicationStalled: false,
			directoryPublicationRetryCount: 0,
			directoryPublicationError: null,
			issues: []
		};
	}

	const statusObj = rawStatus as Record<string, unknown>;
	const epochSeq =
		typeof statusObj.epoch_seq === 'number' && Number.isFinite(statusObj.epoch_seq)
			? Math.max(0, Math.floor(statusObj.epoch_seq))
			: 0;
	const archiveEstablished =
		typeof statusObj.archive_established === 'boolean'
			? statusObj.archive_established
			: epochSeq > 0;
	const recoveryNeedsAttention = Boolean(statusObj.recovery_needs_attention);
	const recoveryMethodStale = Boolean(statusObj.recovery_method_stale);
	const rotationExclusions = normalizeRotationExclusions(statusObj.rotation_exclusions);
	const rawPendingEpoch = statusObj.pending_directory_epoch;
	const pendingDirectoryEpoch =
		typeof rawPendingEpoch === 'number' && Number.isFinite(rawPendingEpoch)
			? Math.max(0, Math.floor(rawPendingEpoch))
			: null;
	const directoryPublicationStalled = Boolean(statusObj.directory_publication_stalled);
	const rawRetryCount = statusObj.directory_publication_retry_count;
	const directoryPublicationRetryCount =
		typeof rawRetryCount === 'number' && Number.isFinite(rawRetryCount)
			? Math.max(0, Math.floor(rawRetryCount))
			: 0;
	const directoryPublicationError = sanitizeStatusMessage(statusObj.directory_publication_error);

	const issues: BackupHealthIssue[] = [];

	if (directoryPublicationStalled) {
		const retryPart =
			directoryPublicationRetryCount > 0
				? ` after ${directoryPublicationRetryCount} ${directoryPublicationRetryCount === 1 ? 'retry' : 'retries'}`
				: '';
		const errorPart = directoryPublicationError ? `: ${directoryPublicationError}` : '.';
		issues.push({
			kind: 'directory_stalled',
			severity: 'error',
			title: 'Directory sync is stalled',
			detail: `Backup directory publication stalled${retryPart}${errorPart} Retry sync to finish publishing.`
		});
	}

	if (recoveryMethodStale) {
		issues.push({
			kind: 'recovery_stale',
			severity: 'warn',
			title: 'Recovery method is out of date',
			detail:
				'Your backup keys changed. Create a new recovery code or add a passkey so you can restore your history on a new device.'
		});
	}

	if (recoveryNeedsAttention) {
		issues.push({
			kind: 'recovery_attention',
			severity: 'warn',
			title: 'Confirm your recovery code',
			detail:
				'A recovery code was created or rotated and still needs to be saved and confirmed so you do not lose access to your backup.'
		});
	}

	if (rotationExclusions.length > 0) {
		const count = rotationExclusions.length;
		const methods = Array.from(
			new Set(
				rotationExclusions
					.map((ex) => formatExclusionMethodLabel(ex.recovery_method))
					.filter((m): m is string => Boolean(m))
			)
		);
		const firstReason = rotationExclusions[0]?.reason;
		const subject =
			methods.length > 0
				? `${count} recovery ${count === 1 ? 'method' : 'methods'} (${methods.join(', ')})`
				: `${count} ${count === 1 ? 'device or recovery method' : 'devices or recovery methods'}`;
		issues.push({
			kind: 'rotation_exclusions',
			severity: 'warn',
			title: 'Some recovery methods were excluded during key rotation',
			detail: firstReason
				? `${subject} could not be updated (${firstReason}). Re-add a passkey or create a new recovery code.`
				: `${subject} could not be updated during key rotation. Re-add a passkey or create a new recovery code.`
		});
	}

	if (!directoryPublicationStalled && pendingDirectoryEpoch !== null) {
		issues.push({
			kind: 'directory_pending',
			severity: 'warn',
			title: 'Directory update pending',
			detail: `Backup version ${pendingDirectoryEpoch} is waiting to finish publishing. Sync now to complete it.`
		});
	}

	const level: BackupHealthLevel = directoryPublicationStalled
		? 'stalled'
		: issues.length > 0
			? 'attention'
			: 'healthy';

	const headline =
		level === 'stalled'
			? 'Backup sync stalled'
			: level === 'attention'
				? 'Backup needs attention'
				: 'Backup is on';

	let syncState: BackupSyncState;
	let syncLabel: string;
	if (directoryPublicationStalled) {
		syncState = 'stalled';
		syncLabel =
			directoryPublicationRetryCount > 0
				? `Directory sync stalled (${directoryPublicationRetryCount} ${directoryPublicationRetryCount === 1 ? 'retry' : 'retries'})`
				: 'Directory sync stalled';
	} else if (pendingDirectoryEpoch !== null) {
		syncState = 'pending';
		syncLabel = `Directory update pending (version ${pendingDirectoryEpoch})`;
	} else if (archiveEstablished) {
		syncState = 'established';
		syncLabel = 'Archive established';
	} else {
		syncState = 'setting_up';
		syncLabel = 'Setting up your backup…';
	}

	return {
		level,
		headline,
		syncState,
		syncLabel,
		archiveEstablished,
		recoveryNeedsAttention,
		recoveryMethodStale,
		rotationExclusions,
		pendingDirectoryEpoch,
		directoryPublicationStalled,
		directoryPublicationRetryCount,
		directoryPublicationError,
		issues
	};
}

/**
 * Feature-detect Passkey PRF platform support via `PublicKeyCredential.getClientCapabilities()`
 * per `modern-web-guidance: passkey-registration`.
 */
export async function detectPasskeyPrfCapability(
	pkc: PublicKeyCredentialStaticLike | undefined = typeof window !== 'undefined'
		? (
				window as unknown as {
					PublicKeyCredential?: PublicKeyCredentialStaticLike;
				}
			).PublicKeyCredential
		: undefined,
	location: Pick<Location, 'hostname' | 'protocol'> | undefined = typeof window !== 'undefined'
		? window.location
		: undefined
): Promise<PasskeyPrfCapabilityResult> {
	if (location) {
		try {
			resolveLabyrinthPasskeyRpId(location.hostname, location.protocol);
		} catch (error) {
			return { canRegisterPasskeyPrf: false, reason: String((error as Error).message) };
		}
	}
	if (!pkc || typeof pkc.getClientCapabilities !== 'function') {
		return {
			canRegisterPasskeyPrf: false,
			reason: "This browser can't use passkeys for backup. Use a recovery code."
		};
	}

	try {
		const caps = await pkc.getClientCapabilities();
		const hasPlatform = Boolean(caps.passkeyPlatformAuthenticator);
		const hasConditional = Boolean(caps.conditionalGet);
		if (!hasPlatform || !hasConditional) {
			return {
				canRegisterPasskeyPrf: false,
				reason: "Passkeys aren't available on this device. Use a recovery code instead."
			};
		}
		return {
			canRegisterPasskeyPrf: true,
			reason: null
		};
	} catch {
		return {
			canRegisterPasskeyPrf: false,
			reason: "Couldn't check passkey support. Use a recovery code instead."
		};
	}
}

/** Map WebAuthn `navigator.credentials.create` / `.get` exceptions to actionable guidance. */
export function mapWebAuthnErrorToMessage(err: unknown): string {
	const name =
		typeof err === 'object' && err !== null && 'name' in err
			? String((err as { name?: unknown }).name)
			: '';
	switch (name) {
		case 'InvalidStateError':
			return 'You already added a passkey here.';
		case 'NotAllowedError':
			return 'Passkey prompt was cancelled or denied.';
		case 'SecurityError':
			return "Passkeys only work on Catbird Chat's official web address.";
		case 'AbortError':
			return 'Another passkey request replaced this one. Try again.';
		default: {
			// The WASM client throws plain strings, and a failure after the passkey prompt
			// (saving the recovery key to the PDS) arrives here too. Show what it said.
			const detail =
				typeof err === 'string'
					? err
					: typeof err === 'object' && err !== null && 'message' in err
						? (err as { message?: unknown }).message
						: null;
			return typeof detail === 'string' && detail.trim()
				? detail.trim()
				: 'Passkey operation failed.';
		}
	}
}

function bytesToBase64Url(bytes: Uint8Array): string {
	const bin = Array.from(bytes, (b) => String.fromCharCode(b)).join('');
	const b64 = typeof btoa === 'function' ? btoa(bin) : Buffer.from(bytes).toString('base64');
	return b64.replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/g, '');
}

/** Notify platform password managers when a revoked passkey credential is no longer valid. */
export async function signalUnknownPasskeyCredential(
	rpId: string,
	credentialIdBytes: Uint8Array,
	pkc: PublicKeyCredentialStaticLike | undefined = typeof window !== 'undefined'
		? (
				window as unknown as {
					PublicKeyCredential?: PublicKeyCredentialStaticLike;
				}
			).PublicKeyCredential
		: undefined
): Promise<void> {
	if (pkc && typeof pkc.signalUnknownCredential === 'function') {
		await pkc.signalUnknownCredential({
			rpId,
			credentialId: bytesToBase64Url(credentialIdBytes)
		});
	}
}
