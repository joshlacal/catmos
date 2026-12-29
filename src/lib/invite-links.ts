/**
 * Zero-trust cryptographic invite link codec, pre-auth preview decryption (`Spec §5.1–§5.2`,
 * `§6.3`), and OAuth/sessionStorage continuity helpers for Catmos `/join`.
 *
 * Byte-for-byte compatible with `catbird-mls/src/client/invite_link.rs` and
 * `docs/generated-artifacts/chat-invite-link-v1/manifest.json`.
 */

import type { InviteLinkMode, InviteLinkPreviewInfo } from './tauri.ts';

export const CANONICAL_INVITE_URL_PREFIX = 'https://catbird.blue/join#';

export const ACCEPTED_INVITE_URL_PREFIXES = [
	'https://catbird.blue/join#',
	'https://catmos.catbird.blue/join#',
	'blue.catbird://join#'
] as const;

export const INVITE_PREVIEW_KEY_INFO = 'CATBIRD-CHAT-INVITE-LINK-PREVIEW-KEY-V1';
export const INVITE_PREVIEW_AAD_DOMAIN = 'CATBIRD-CHAT-INVITE-PREVIEW\0';
export const INVITE_PREVIEW_PROTOCOL = 'blue.catbird.chat.invitePreview';
export const INVITE_LINK_FORMAT_VERSION = 1;
export const MAX_INVITE_PREVIEW_PLAINTEXT_BYTES = 2048;
export const MAX_INVITE_PREVIEW_CIPHERTEXT_BYTES = 4096;
export const MIN_INVITE_PREVIEW_CIPHERTEXT_BYTES = 16;

export const PENDING_INVITE_LINK_KEY = 'catmos_pending_invite_link';
export const OAUTH_RETURN_TO_KEY = 'catmos_oauth_return_to';
export const PENDING_INVITE_AUTO_REDEEM_KEY = 'catmos_pending_invite_auto_redeem';

const DEFAULT_HOME_DS_ENDPOINT = 'https://chat.catbird.blue';
const UUID_V4_LOWER_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const DID_PLC_RE = /^did:plc:[a-z2-7]{24}$/;
const DID_WEB_RE =
	/^did:web:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$/;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder('utf-8', { fatal: true });

export interface DecodedInviteLinkPayload {
	version: number;
	inviteLinkId: string;
	inviteSecret: Uint8Array;
	sequencerDid: string;
	fragment: string;
	canonicalUrl: string;
}

export interface DecryptedInvitePreviewPlaintext {
	conversationId: string;
	title: string;
	description?: string;
	inviterHandle?: string;
}

export interface StorageLike {
	getItem(key: string): string | null;
	setItem(key: string, value: string): void;
	removeItem(key: string): void;
}

function defaultSessionStorage(): StorageLike | null {
	try {
		return typeof sessionStorage !== 'undefined' ? sessionStorage : null;
	} catch {
		return null;
	}
}

function base64UrlEncode(bytes: Uint8Array): string {
	let binary = '';
	for (let i = 0; i < bytes.length; i += 1) {
		binary += String.fromCharCode(bytes[i]);
	}
	return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function base64UrlDecodeStrict(encoded: string): Uint8Array {
	if (!encoded || /[=+/]/.test(encoded) || !/^[A-Za-z0-9_-]+$/.test(encoded)) {
		throw new Error('Invite link fragment must be non-empty unpadded base64url.');
	}
	const padded =
		encoded.replace(/-/g, '+').replace(/_/g, '/') + '='.repeat((4 - (encoded.length % 4)) % 4);
	let binary: string;
	try {
		binary = atob(padded);
	} catch {
		throw new Error('Invalid base64url invite link fragment.');
	}
	const out = new Uint8Array(binary.length);
	for (let i = 0; i < binary.length; i += 1) {
		out[i] = binary.charCodeAt(i);
	}
	if (base64UrlEncode(out) !== encoded) {
		throw new Error('Non-canonical base64url invite link fragment.');
	}
	return out;
}

function base64StandardDecode(raw: string): Uint8Array {
	const cleaned = raw.trim();
	const binary = atob(cleaned);
	const out = new Uint8Array(binary.length);
	for (let i = 0; i < binary.length; i += 1) {
		out[i] = binary.charCodeAt(i);
	}
	return out;
}

function parseBareDidStrict(raw: string, field: string): string {
	if (raw.includes('#') || raw.includes('?') || raw.includes('/')) {
		throw new Error(`Invalid ${field}: must be a bare canonical DID.`);
	}
	if (DID_PLC_RE.test(raw) || DID_WEB_RE.test(raw)) {
		return raw;
	}
	throw new Error(`Invalid ${field}: unsupported or non-canonical DID.`);
}

export function uuidBytesToCanonicalString(bytes: Uint8Array): string {
	if (bytes.length !== 16) {
		throw new Error('UUID must be exactly 16 bytes.');
	}
	const hex: string[] = [];
	for (let i = 0; i < 16; i += 1) {
		hex.push(bytes[i].toString(16).padStart(2, '0'));
	}
	const formatted = `${hex.slice(0, 4).join('')}-${hex.slice(4, 6).join('')}-${hex.slice(6, 8).join('')}-${hex.slice(8, 10).join('')}-${hex.slice(10, 16).join('')}`;
	if (!UUID_V4_LOWER_RE.test(formatted)) {
		throw new Error('UUID bytes are not a canonical RFC 4122 UUIDv4.');
	}
	return formatted;
}

export function canonicalUuidToBytes(uuid: string): Uint8Array {
	const trimmed = uuid.trim();
	if (!UUID_V4_LOWER_RE.test(trimmed)) {
		throw new Error('Expected a canonical lowercase UUIDv4.');
	}
	const hex = trimmed.replace(/-/g, '');
	const out = new Uint8Array(16);
	for (let i = 0; i < 16; i += 1) {
		out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
	}
	return out;
}

// ---------------------------------------------------------------------------
// Strict deterministic RFC 8949 / DAG-CBOR codec (small subset for invite links)
// ---------------------------------------------------------------------------

type CborValue = number | Uint8Array | string | Map<string, CborValue>;

function compareDagCborKeys(a: string, b: string): number {
	const ax = textEncoder.encode(a);
	const bx = textEncoder.encode(b);
	if (ax.length !== bx.length) return ax.length - bx.length;
	for (let i = 0; i < ax.length; i += 1) {
		if (ax[i] !== bx[i]) return ax[i] - bx[i];
	}
	return 0;
}

function encodeCborHeader(major: number, value: number): Uint8Array {
	if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) {
		throw new Error('CBOR unsigned integer out of supported range.');
	}
	const base = major << 5;
	if (value < 24) {
		return new Uint8Array([base | value]);
	}
	if (value <= 0xff) {
		return new Uint8Array([base | 24, value]);
	}
	if (value <= 0xffff) {
		return new Uint8Array([base | 25, (value >>> 8) & 0xff, value & 0xff]);
	}
	return new Uint8Array([
		base | 26,
		(value >>> 24) & 0xff,
		(value >>> 16) & 0xff,
		(value >>> 8) & 0xff,
		value & 0xff
	]);
}

function concatBytes(parts: Uint8Array[]): Uint8Array {
	let total = 0;
	for (const p of parts) total += p.length;
	const out = new Uint8Array(total);
	let offset = 0;
	for (const p of parts) {
		out.set(p, offset);
		offset += p.length;
	}
	return out;
}

export function encodeCanonicalDagCbor(value: CborValue): Uint8Array {
	if (typeof value === 'number') {
		return encodeCborHeader(0, value);
	}
	if (value instanceof Uint8Array) {
		return concatBytes([encodeCborHeader(2, value.length), value]);
	}
	if (typeof value === 'string') {
		const bytes = textEncoder.encode(value);
		return concatBytes([encodeCborHeader(3, bytes.length), bytes]);
	}
	const entries = Array.from(value.entries()).sort(([a], [b]) => compareDagCborKeys(a, b));
	const parts: Uint8Array[] = [encodeCborHeader(5, entries.length)];
	for (const [k, v] of entries) {
		parts.push(encodeCanonicalDagCbor(k));
		parts.push(encodeCanonicalDagCbor(v));
	}
	return concatBytes(parts);
}

function decodeStrictDagCborMap(raw: Uint8Array): Map<string, CborValue> {
	let pos = 0;

	const readUint = (ai: number): number => {
		if (ai < 24) return ai;
		if (ai === 24) {
			if (pos >= raw.length) throw new Error('Truncated CBOR uint8.');
			const v = raw[pos++];
			if (v < 24) throw new Error('Non-canonical CBOR uint8 width.');
			return v;
		}
		if (ai === 25) {
			if (pos + 2 > raw.length) throw new Error('Truncated CBOR uint16.');
			const v = (raw[pos] << 8) | raw[pos + 1];
			pos += 2;
			if (v <= 0xff) throw new Error('Non-canonical CBOR uint16 width.');
			return v;
		}
		if (ai === 26) {
			if (pos + 4 > raw.length) throw new Error('Truncated CBOR uint32.');
			const v =
				((raw[pos] << 24) | (raw[pos + 1] << 16) | (raw[pos + 2] << 8) | raw[pos + 3]) >>> 0;
			pos += 4;
			if (v <= 0xffff) throw new Error('Non-canonical CBOR uint32 width.');
			return v;
		}
		throw new Error('Unsupported or indefinite CBOR integer/length.');
	};

	const readValue = (): CborValue => {
		if (pos >= raw.length) throw new Error('Unexpected end of CBOR input.');
		const head = raw[pos++];
		const major = head >>> 5;
		const ai = head & 0x1f;
		if (major === 0) {
			return readUint(ai);
		}
		if (major === 2) {
			const len = readUint(ai);
			if (pos + len > raw.length) throw new Error('Truncated CBOR byte string.');
			const slice = raw.slice(pos, pos + len);
			pos += len;
			return slice;
		}
		if (major === 3) {
			const len = readUint(ai);
			if (pos + len > raw.length) throw new Error('Truncated CBOR text string.');
			const slice = raw.subarray(pos, pos + len);
			pos += len;
			return textDecoder.decode(slice);
		}
		if (major === 5) {
			const count = readUint(ai);
			const map = new Map<string, CborValue>();
			let prevKey: string | null = null;
			for (let i = 0; i < count; i += 1) {
				const k = readValue();
				if (typeof k !== 'string') {
					throw new Error('DAG-CBOR map keys must be text strings.');
				}
				if (prevKey !== null) {
					const cmp = compareDagCborKeys(prevKey, k);
					if (cmp === 0) throw new Error('Duplicate key in DAG-CBOR map.');
					if (cmp > 0) throw new Error('Non-canonical key order in DAG-CBOR map.');
				}
				prevKey = k;
				const v = readValue();
				map.set(k, v);
			}
			return map;
		}
		throw new Error(`Unsupported CBOR major type ${major}.`);
	};

	const root = readValue();
	if (pos !== raw.length) {
		throw new Error('Trailing bytes after CBOR payload.');
	}
	if (!(root instanceof Map)) {
		throw new Error('Expected DAG-CBOR map.');
	}
	return root;
}

// ---------------------------------------------------------------------------
// Fragment & URL parsing (`Spec §5.1`)
// ---------------------------------------------------------------------------

export function decodeInviteLinkFragment(rawFragment: string): DecodedInviteLinkPayload {
	const trimmed = rawFragment.trim();
	const encoded = trimmed.startsWith('#') ? trimmed.slice(1) : trimmed;
	const cbor = base64UrlDecodeStrict(encoded);
	const map = decodeStrictDagCborMap(cbor);

	if (map.size !== 4) {
		throw new Error('Invite link fragment must contain exactly 4 keys (i, k, s, v).');
	}
	const v = map.get('v');
	if (v !== INVITE_LINK_FORMAT_VERSION) {
		throw new Error('Unsupported or missing invite link version.');
	}
	const rawId = map.get('i');
	if (!(rawId instanceof Uint8Array)) {
		throw new Error('Invite link fragment missing 16-byte inviteLinkId.');
	}
	const inviteLinkId = uuidBytesToCanonicalString(rawId);

	const rawSecret = map.get('k');
	if (!(rawSecret instanceof Uint8Array) || rawSecret.length !== 32) {
		throw new Error('Invite link fragment missing 32-byte inviteSecret.');
	}
	const rawSequencer = map.get('s');
	if (typeof rawSequencer !== 'string') {
		throw new Error('Invite link fragment missing sequencerDid.');
	}
	const sequencerDid = parseBareDidStrict(rawSequencer, 'sequencerDid');

	return {
		version: INVITE_LINK_FORMAT_VERSION,
		inviteLinkId,
		inviteSecret: rawSecret,
		sequencerDid,
		fragment: encoded,
		canonicalUrl: `${CANONICAL_INVITE_URL_PREFIX}${encoded}`
	};
}

export function decodeInviteLinkUrl(rawUrl: string): DecodedInviteLinkPayload {
	const trimmed = rawUrl.trim();
	for (const prefix of ACCEPTED_INVITE_URL_PREFIXES) {
		if (trimmed.startsWith(prefix)) {
			const fragment = trimmed.slice(prefix.length);
			if (fragment.startsWith('#')) {
				throw new Error('Invite link URL has a malformed double fragment.');
			}
			return decodeInviteLinkFragment(fragment);
		}
	}
	throw new Error(
		'Invite link URL must use https://catbird.blue/join#, https://catmos.catbird.blue/join#, or blue.catbird://join#.'
	);
}

export function decodeInviteLinkInput(rawUrlOrFragment: string): DecodedInviteLinkPayload {
	const trimmed = rawUrlOrFragment.trim();
	if (trimmed.includes('://')) {
		return decodeInviteLinkUrl(trimmed);
	}
	return decodeInviteLinkFragment(trimmed);
}

// ---------------------------------------------------------------------------
// HKDF-SHA256 + AES-256-GCM Preview Decryption (`Spec §5.2`)
// ---------------------------------------------------------------------------

export async function deriveInvitePreviewKeyBytes(inviteSecret: Uint8Array): Promise<Uint8Array> {
	if (inviteSecret.length !== 32) {
		throw new Error('inviteSecret must be 32 bytes.');
	}
	const keyMaterial = await crypto.subtle.importKey(
		'raw',
		inviteSecret as BufferSource,
		'HKDF',
		false,
		['deriveBits']
	);
	const bits = await crypto.subtle.deriveBits(
		{
			name: 'HKDF',
			hash: 'SHA-256',
			salt: new Uint8Array(0),
			info: textEncoder.encode(INVITE_PREVIEW_KEY_INFO)
		},
		keyMaterial,
		256
	);
	return new Uint8Array(bits);
}

export function buildInvitePreviewAad(inviteLinkId: string, sequencerDid: string): Uint8Array {
	const uuidBytes = canonicalUuidToBytes(inviteLinkId);
	const bareDid = parseBareDidStrict(sequencerDid, 'sequencerDid');
	const map = new Map<string, CborValue>([
		['inviteLinkId', uuidBytes],
		['sequencerDid', bareDid]
	]);
	return concatBytes([textEncoder.encode(INVITE_PREVIEW_AAD_DOMAIN), encodeCanonicalDagCbor(map)]);
}

function charCount(text: string): number {
	return Array.from(text).length;
}

export async function decryptInvitePreviewCiphertext(params: {
	inviteSecret: Uint8Array;
	inviteLinkId: string;
	sequencerDid: string;
	nonce: Uint8Array;
	ciphertext: Uint8Array;
}): Promise<DecryptedInvitePreviewPlaintext> {
	if (params.nonce.length !== 12) {
		throw new Error('Invite preview nonce must be 12 bytes.');
	}
	if (
		params.ciphertext.length < MIN_INVITE_PREVIEW_CIPHERTEXT_BYTES ||
		params.ciphertext.length > MAX_INVITE_PREVIEW_CIPHERTEXT_BYTES
	) {
		throw new Error('Invite preview ciphertext size out of bounds.');
	}

	const keyBytes = await deriveInvitePreviewKeyBytes(params.inviteSecret);
	const aesKey = await crypto.subtle.importKey(
		'raw',
		keyBytes as BufferSource,
		{ name: 'AES-GCM' },
		false,
		['decrypt']
	);
	const aad = buildInvitePreviewAad(params.inviteLinkId, params.sequencerDid);
	let plaintextBuf: ArrayBuffer;
	try {
		plaintextBuf = await crypto.subtle.decrypt(
			{
				name: 'AES-GCM',
				iv: params.nonce as BufferSource,
				additionalData: aad as BufferSource
			},
			aesKey,
			params.ciphertext as BufferSource
		);
	} catch {
		throw new Error('Could not decrypt invite link preview (key mismatch or tampered data).');
	}

	const plaintext = new Uint8Array(plaintextBuf);
	if (plaintext.length > MAX_INVITE_PREVIEW_PLAINTEXT_BYTES) {
		throw new Error('Decrypted invite preview exceeds 2,048-byte limit.');
	}

	const map = decodeStrictDagCborMap(plaintext);
	const allowedKeys = new Set([
		'protocol',
		'version',
		'conversationId',
		'title',
		'description',
		'inviterHandle'
	]);
	for (const key of map.keys()) {
		if (!allowedKeys.has(key)) {
			throw new Error(`Unexpected field in invite preview plaintext: ${key}`);
		}
	}
	if (map.get('protocol') !== INVITE_PREVIEW_PROTOCOL) {
		throw new Error('Invite preview has wrong protocol tag.');
	}
	if (map.get('version') !== INVITE_LINK_FORMAT_VERSION) {
		throw new Error('Invite preview has unsupported version.');
	}
	const rawCid = map.get('conversationId');
	if (!(rawCid instanceof Uint8Array)) {
		throw new Error('Invite preview missing 16-byte conversationId.');
	}
	const conversationId = uuidBytesToCanonicalString(rawCid);

	const title = map.get('title');
	if (typeof title !== 'string' || charCount(title) < 1 || charCount(title) > 100) {
		throw new Error('Invite preview title must be 1..=100 characters.');
	}

	const rawDesc = map.get('description');
	let description: string | undefined;
	if (rawDesc !== undefined) {
		if (typeof rawDesc !== 'string' || charCount(rawDesc) < 1 || charCount(rawDesc) > 240) {
			throw new Error('Invite preview description must be 1..=240 characters.');
		}
		description = rawDesc;
	}

	const rawHandle = map.get('inviterHandle');
	let inviterHandle: string | undefined;
	if (rawHandle !== undefined) {
		if (
			typeof rawHandle !== 'string' ||
			rawHandle.length < 1 ||
			rawHandle.length > 253 ||
			// eslint-disable-next-line no-control-regex
			!/^[\x00-\x7f]+$/.test(rawHandle)
		) {
			throw new Error('Invite preview inviterHandle must be 1..=253 ASCII characters.');
		}
		inviterHandle = rawHandle;
	}

	return {
		conversationId,
		title,
		description,
		inviterHandle
	};
}

function decodeWireBytesField(raw: unknown, fieldName: string): Uint8Array {
	if (typeof raw === 'string') {
		return base64StandardDecode(raw);
	}
	if (
		raw &&
		typeof raw === 'object' &&
		'$bytes' in raw &&
		typeof (raw as { $bytes?: unknown }).$bytes === 'string'
	) {
		return base64StandardDecode((raw as { $bytes: string }).$bytes);
	}
	throw new Error(`Invite preview response missing valid ${fieldName} bytes.`);
}

export function buildPublicInvitePreviewEndpoint(
	inviteLinkId: string,
	sequencerDid: string,
	fallbackHomeDsEndpoint = DEFAULT_HOME_DS_ENDPOINT
): string {
	const encodedId = encodeURIComponent(inviteLinkId);
	if (sequencerDid.startsWith('did:web:')) {
		const host = sequencerDid.slice('did:web:'.length);
		return `https://${host}/xrpc/blue.catbird.chat.getInviteLinkPreview?inviteLinkId=${encodedId}`;
	}
	const base = fallbackHomeDsEndpoint.replace(/\/+$/, '');
	return `${base}/xrpc/blue.catbird.chat.getInviteLinkPreview?inviteLinkId=${encodedId}&sequencerDid=${encodeURIComponent(sequencerDid)}`;
}

export async function fetchAndDecryptPublicInvitePreview(
	rawUrlOrFragment: string,
	opts: {
		fetchFn?: typeof fetch;
		fallbackHomeDsEndpoint?: string;
	} = {}
): Promise<InviteLinkPreviewInfo> {
	const parsed = decodeInviteLinkInput(rawUrlOrFragment);
	const endpoint = buildPublicInvitePreviewEndpoint(
		parsed.inviteLinkId,
		parsed.sequencerDid,
		opts.fallbackHomeDsEndpoint ?? DEFAULT_HOME_DS_ENDPOINT
	);
	const fetchImpl = opts.fetchFn ?? fetch;
	const resp = await fetchImpl(endpoint, {
		method: 'GET',
		headers: { Accept: 'application/json' }
	});
	if (!resp.ok) {
		const text = await resp.text().catch(() => '');
		throw new Error(
			`GET blue.catbird.chat.getInviteLinkPreview returned HTTP ${resp.status}: ${text}`
		);
	}
	const val = (await resp.json()) as Record<string, unknown>;
	if (typeof val.active !== 'boolean') {
		throw new Error('getInviteLinkPreview response missing active flag.');
	}
	if (!val.active) {
		return {
			inviteLinkId: parsed.inviteLinkId,
			sequencerDid: parsed.sequencerDid,
			active: false,
			inactiveReason: typeof val.inactiveReason === 'string' ? val.inactiveReason : 'unavailable',
			mode: null,
			conversationId: null,
			title: null,
			description: null,
			inviterHandle: null,
			memberCount: null,
			expiresAt: null,
			restrictedByAllowlist: false
		};
	}

	const ciphertext = decodeWireBytesField(val.encryptedPreview, 'encryptedPreview');
	const nonce = decodeWireBytesField(val.previewNonce, 'previewNonce');
	const decrypted = await decryptInvitePreviewCiphertext({
		inviteSecret: parsed.inviteSecret,
		inviteLinkId: parsed.inviteLinkId,
		sequencerDid: parsed.sequencerDid,
		nonce,
		ciphertext
	});

	const rawMode = val.mode;
	const mode: InviteLinkMode | null =
		rawMode === 'open' || rawMode === 'approvalRequired' ? rawMode : null;
	const memberCount =
		typeof val.memberCount === 'number' && Number.isFinite(val.memberCount)
			? Math.max(0, Math.trunc(val.memberCount))
			: null;

	return {
		inviteLinkId: parsed.inviteLinkId,
		sequencerDid: parsed.sequencerDid,
		active: true,
		inactiveReason: null,
		mode,
		conversationId: decrypted.conversationId,
		title: decrypted.title,
		description: decrypted.description ?? null,
		inviterHandle: decrypted.inviterHandle ?? null,
		memberCount,
		expiresAt: typeof val.expiresAt === 'string' ? val.expiresAt : null,
		restrictedByAllowlist: Boolean(val.restrictedByAllowlist)
	};
}

// ---------------------------------------------------------------------------
// sessionStorage continuity helpers (`Spec §6.3`)
// ---------------------------------------------------------------------------

export function savePendingInviteLink(
	rawUrlOrFragment: string,
	storage: StorageLike | null = defaultSessionStorage()
): string {
	const decoded = decodeInviteLinkInput(rawUrlOrFragment);
	if (storage) {
		try {
			storage.setItem(PENDING_INVITE_LINK_KEY, decoded.canonicalUrl);
		} catch {
			// Ignore quota/private-mode storage failures
		}
	}
	return decoded.canonicalUrl;
}

export function readPendingInviteLink(
	storage: StorageLike | null = defaultSessionStorage()
): string | null {
	if (!storage) return null;
	try {
		const raw = storage.getItem(PENDING_INVITE_LINK_KEY)?.trim();
		return raw || null;
	} catch {
		return null;
	}
}

export function clearPendingInviteLink(
	storage: StorageLike | null = defaultSessionStorage()
): void {
	if (!storage) return;
	try {
		storage.removeItem(PENDING_INVITE_LINK_KEY);
		storage.removeItem(PENDING_INVITE_AUTO_REDEEM_KEY);
		if (storage.getItem(OAUTH_RETURN_TO_KEY) === '/join') {
			storage.removeItem(OAUTH_RETURN_TO_KEY);
		}
	} catch {
		// Ignore storage failures
	}
}

export function markOAuthReturnToJoin(
	storage: StorageLike | null = defaultSessionStorage(),
	autoRedeemAfterAuth = true
): void {
	if (!storage) return;
	try {
		storage.setItem(OAUTH_RETURN_TO_KEY, '/join');
		if (autoRedeemAfterAuth) {
			storage.setItem(PENDING_INVITE_AUTO_REDEEM_KEY, '1');
		}
	} catch {
		// Ignore storage failures
	}
}

export function consumePendingInviteAutoRedeem(
	storage: StorageLike | null = defaultSessionStorage()
): boolean {
	if (!storage) return false;
	try {
		const flag = storage.getItem(PENDING_INVITE_AUTO_REDEEM_KEY) === '1';
		storage.removeItem(PENDING_INVITE_AUTO_REDEEM_KEY);
		return flag;
	} catch {
		return false;
	}
}

export function resolveOAuthCallbackDestination(
	storage: StorageLike | null = defaultSessionStorage()
): string {
	const destination = '/';
	if (!storage) return destination;
	try {
		const savedReturn = storage.getItem(OAUTH_RETURN_TO_KEY);
		storage.removeItem(OAUTH_RETURN_TO_KEY);
		if (
			savedReturn === '/' ||
			savedReturn === '/join' ||
			savedReturn === '/welcome' ||
			savedReturn === '/settings/backup'
		) {
			return savedReturn;
		}
		// Fallback: if a pending invite link is still staged across OAuth, resume `/join`.
		const pendingInvite = storage.getItem(PENDING_INVITE_LINK_KEY)?.trim();
		if (pendingInvite) {
			return '/join';
		}
	} catch {
		// Ignore storage errors
	}
	return destination;
}

export function inactiveInviteReasonCopy(reason: string | null | undefined): string {
	switch (reason) {
		case 'revoked':
			return 'This invite link was revoked by a group admin.';
		case 'expired':
			return 'This invite link has expired.';
		case 'exhausted':
			return 'This invite link has reached its maximum number of uses.';
		default:
			return 'This invite link is no longer active.';
	}
}

// ---------------------------------------------------------------------------
// Admin invite link options expiry helpers
// ---------------------------------------------------------------------------

export type ExpiryPreset = 'keep' | 'never' | '24h' | '7d' | '30d';

export function syncExpiryPresetFromLink(expiresAt: string | null | undefined): ExpiryPreset {
	return typeof expiresAt === 'string' && expiresAt.trim().length > 0 ? 'keep' : 'never';
}

export function isInviteLinkExpired(
	expiresAt: string | null | undefined,
	nowMs: number = Date.now()
): boolean {
	if (!expiresAt || !expiresAt.trim()) return false;
	const ms = Date.parse(expiresAt);
	return !Number.isFinite(ms) || ms <= nowMs;
}

export function computeInviteLinkExpiresAt(
	preset: ExpiryPreset,
	currentExpiresAt?: string | null,
	nowMs: number = Date.now()
): string | undefined {
	if (preset === 'never') return undefined;
	if (preset === '24h') return new Date(nowMs + 24 * 3_600_000).toISOString();
	if (preset === '7d') return new Date(nowMs + 7 * 24 * 3_600_000).toISOString();
	if (preset === '30d') return new Date(nowMs + 30 * 24 * 3_600_000).toISOString();

	if (!currentExpiresAt || !currentExpiresAt.trim()) {
		throw new Error('Choose a new expiry duration before updating this invite link.');
	}
	const parsedMs = Date.parse(currentExpiresAt);
	if (!Number.isFinite(parsedMs) || parsedMs <= nowMs) {
		throw new Error(
			'The current link expiry has already passed. Choose a new expiry duration before updating.'
		);
	}
	return currentExpiresAt;
}
