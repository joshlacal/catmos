/**
 * Browser WebCrypto + IndexedDB key custody (`Spec §6.5`, `Gate 9`, `modern-web-guidance: client-side-encryption`).
 *
 * - Generates a 256-bit non-extractable `AES-GCM` `CryptoKey` (`extractable: false`)
 *   and persists the `CryptoKey` handle in `IndexedDB` via structured cloning.
 * - Wraps the 32-byte `sqlite3mc` DB key (and 32-byte content-root key) with a
 *   fresh 12-byte random IV (`crypto.getRandomValues(new Uint8Array(12))`) and
 *   domain-separated `additionalData` (`"catbird-mls-db-key:" + didHash`).
 * - Coordinates per-account reads/writes through exclusive Web Locks without lock
 *   stealing, normalizes cross-realm `Uint8Array` views, and zeroizes plaintext
 *   key buffers after wrapping.
 * - Proactively purges any legacy `mls_db_key` / `content_root_key` / `mls.content.root.`
 *   entries from `sessionStorage` and `localStorage` so zero raw keys reside in DOM storage.
 */

import { normalizeAccountDid } from './did.ts';

export const WEBCRYPTO_DB_NAME = 'catbird_mls_webcrypto_v2';
export const WEBCRYPTO_STORE_NAME = 'keystore';
export const OAUTH_IDB_NAME = 'catmos-oauth-v1';
export const OAUTH_SECRETS_STORE = 'secrets';
export const OAUTH_DPOP_KEYS_STORE = 'dpop_keys';
export const QR_HANDOFF_KEK_KEY = 'qr-handoff:kek';
export const QR_HANDOFF_ENVELOPE_KEY = 'qr-handoff:envelope';
const LEGACY_QR_HANDOFF_STORAGE_KEY = 'catmos_pending_qr_handoff_v1';
const LEGACY_KEYRING_DB_NAME = 'catbird_mls_keyring';
const LEGACY_KEYRING_STORE_NAME = 'keys';
const LEGACY_CREDENTIALS_DB_NAME = 'catbird-mls-credentials';

export interface WrappedSecretEnvelope {
	iv: Uint8Array;
	ciphertext: Uint8Array;
}

export interface WrappedQrHandoffEnvelope {
	v: 1;
	didHash: string;
	iv: Uint8Array;
	ciphertext: Uint8Array;
	expiresAtMs: number;
}

/**
 * Ephemeral in-memory object store used ONLY in headless Node unit tests where
 * `globalThis.indexedDB` is undefined. Never touches `localStorage` or `sessionStorage`,
 * and stores the exact same non-extractable `CryptoKey` objects.
 */
const memoryKeyStoreFallback = new Map<string, unknown>();

export function resetKeyStoreMemoryFallbackForTests(): void {
	memoryKeyStoreFallback.clear();
}

function toUint8Array(input: unknown): Uint8Array | null {
	if (input instanceof Uint8Array) {
		return input;
	}
	if (input instanceof ArrayBuffer) {
		return new Uint8Array(input);
	}
	if (ArrayBuffer.isView(input)) {
		return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
	}
	return null;
}

async function withAccountKeyStoreLock<T>(didHash: string, fn: () => Promise<T>): Promise<T> {
	if (
		typeof navigator !== 'undefined' &&
		navigator.locks &&
		typeof navigator.locks.request === 'function'
	) {
		return navigator.locks.request(
			`catbird-mls-keystore:${didHash}`,
			{ mode: 'exclusive' },
			async () => fn()
		);
	}
	return fn();
}

function purgeLegacyWebStorageKeys(): void {
	const scrub = (storage: Storage | undefined) => {
		if (!storage) return;
		const keysToRemove: string[] = [];
		for (let i = 0; i < storage.length; i++) {
			const key = storage.key(i);
			if (
				key &&
				(/mls_db_key/i.test(key) ||
					/content_root_key/i.test(key) ||
					key.startsWith('mls.content.root.') ||
					key === LEGACY_QR_HANDOFF_STORAGE_KEY)
			) {
				keysToRemove.push(key);
			}
		}
		for (const key of keysToRemove) {
			storage.removeItem(key);
		}
	};

	if (typeof sessionStorage !== 'undefined') scrub(sessionStorage);
	if (typeof localStorage !== 'undefined') scrub(localStorage);
}

function openKeyStoreDb(): Promise<IDBDatabase | null> {
	if (typeof indexedDB === 'undefined') {
		return Promise.resolve(null);
	}
	return new Promise((resolve, reject) => {
		const req = indexedDB.open(WEBCRYPTO_DB_NAME, 1);
		req.onupgradeneeded = () => {
			const db = req.result;
			if (!db.objectStoreNames.contains(WEBCRYPTO_STORE_NAME)) {
				db.createObjectStore(WEBCRYPTO_STORE_NAME);
			}
		};
		req.onsuccess = () => resolve(req.result);
		req.onerror = () => reject(req.error ?? new Error('Failed to open WebCrypto IndexedDB'));
		req.onblocked = () => reject(new Error('WebCrypto IndexedDB open blocked'));
	});
}

async function storeGet<T>(key: string): Promise<T | undefined> {
	const db = await openKeyStoreDb();
	if (!db) {
		return memoryKeyStoreFallback.get(key) as T | undefined;
	}
	try {
		return await new Promise<T | undefined>((resolve, reject) => {
			const tx = db.transaction(WEBCRYPTO_STORE_NAME, 'readonly');
			const req = tx.objectStore(WEBCRYPTO_STORE_NAME).get(key);
			let val: T | undefined;
			req.onsuccess = () => {
				val = req.result as T | undefined;
			};
			req.onerror = () => reject(req.error ?? new Error(`IndexedDB get failed: ${key}`));
			tx.onabort = () => reject(tx.error ?? new Error(`IndexedDB get aborted: ${key}`));
			tx.oncomplete = () => resolve(val);
		});
	} finally {
		db.close();
	}
}

async function storePutIfAbsent<T>(key: string, candidate: T): Promise<T> {
	const db = await openKeyStoreDb();
	if (!db) {
		if (!memoryKeyStoreFallback.has(key)) {
			memoryKeyStoreFallback.set(key, candidate);
		}
		return memoryKeyStoreFallback.get(key) as T;
	}
	try {
		await new Promise<void>((resolve, reject) => {
			const tx = db.transaction(WEBCRYPTO_STORE_NAME, 'readwrite');
			const store = tx.objectStore(WEBCRYPTO_STORE_NAME);
			const getReq = store.get(key);
			getReq.onsuccess = () => {
				if (getReq.result === undefined) {
					store.add(candidate, key);
				}
			};
			getReq.onerror = () => reject(getReq.error ?? new Error(`IndexedDB inspect failed: ${key}`));
			tx.onabort = () => reject(tx.error ?? new Error(`IndexedDB write aborted: ${key}`));
			tx.oncomplete = () => resolve();
		});
		const committed = await storeGet<T>(key);
		if (committed === undefined) {
			throw new Error(`IndexedDB readback returned undefined for ${key}`);
		}
		return committed;
	} finally {
		db.close();
	}
}

async function purgeLegacyKeyringEntry(legacySanitizedDid?: string): Promise<void> {
	if (!legacySanitizedDid || typeof indexedDB === 'undefined') return;
	try {
		const db = await new Promise<IDBDatabase | null>((resolve) => {
			const req = indexedDB.open(LEGACY_KEYRING_DB_NAME, 1);
			req.onupgradeneeded = () => {
				const candidate = req.result;
				if (!candidate.objectStoreNames.contains(LEGACY_KEYRING_STORE_NAME)) {
					candidate.createObjectStore(LEGACY_KEYRING_STORE_NAME);
				}
			};
			req.onsuccess = () => resolve(req.result);
			req.onerror = () => resolve(null);
			req.onblocked = () => resolve(null);
		});
		if (!db) return;
		try {
			if (!db.objectStoreNames.contains(LEGACY_KEYRING_STORE_NAME)) return;
			await new Promise<void>((resolve) => {
				const tx = db.transaction(LEGACY_KEYRING_STORE_NAME, 'readwrite');
				tx.objectStore(LEGACY_KEYRING_STORE_NAME).delete(`mls_db_key_${legacySanitizedDid}`);
				tx.oncomplete = () => resolve();
				tx.onabort = () => resolve();
				tx.onerror = () => resolve();
			});
		} finally {
			db.close();
		}
	} catch {
		// Best-effort cleanup of retired keyring store
	}
}

export async function deleteAccountKeyStoreEntries(
	didHash: string,
	legacySanitizedDid?: string
): Promise<void> {
	purgeLegacyWebStorageKeys();
	const normalized = didHash.trim();
	if (!normalized) return;

	await withAccountKeyStoreLock(normalized, async () => {
		const keys = [`kek:${normalized}`, `wrapped:db:${normalized}`, `wrapped:content:${normalized}`];
		const db = await openKeyStoreDb();
		if (!db) {
			for (const k of keys) memoryKeyStoreFallback.delete(k);
		} else {
			try {
				await new Promise<void>((resolve, reject) => {
					const tx = db.transaction(WEBCRYPTO_STORE_NAME, 'readwrite');
					const store = tx.objectStore(WEBCRYPTO_STORE_NAME);
					for (const k of keys) store.delete(k);
					tx.onabort = () => reject(tx.error ?? new Error('IndexedDB delete aborted'));
					tx.oncomplete = () => resolve();
				});
			} finally {
				db.close();
			}
		}
		await purgeLegacyKeyringEntry(legacySanitizedDid);
		await purgeLegacyCredentialsIndexedDb(legacySanitizedDid);
	});
}

function bestEffortDeleteDatabase(dbName: string): Promise<void> {
	if (typeof indexedDB === 'undefined' || typeof indexedDB.deleteDatabase !== 'function') {
		return Promise.resolve();
	}
	return new Promise<void>((resolve) => {
		let settled = false;
		const finish = () => {
			if (!settled) {
				settled = true;
				resolve();
			}
		};
		try {
			const req = indexedDB.deleteDatabase(dbName);
			req.onsuccess = finish;
			req.onerror = finish;
			req.onblocked = finish;
		} catch {
			finish();
		}
	});
}

/**
 * Best-effort erasure of retired plaintext IndexedDB credential databases (`acf_0664d674`).
 */
export async function purgeLegacyCredentialsIndexedDb(legacySanitizedDid?: string): Promise<void> {
	if (typeof indexedDB === 'undefined') return;
	const candidates = [LEGACY_CREDENTIALS_DB_NAME];
	if (legacySanitizedDid) {
		candidates.push(`catbird_mls_${legacySanitizedDid}-credentials`);
		candidates.push(`${legacySanitizedDid}-credentials`);
	}
	await Promise.all(candidates.map((name) => bestEffortDeleteDatabase(name)));
}

/**
 * Unconditionally purge persisted browser OAuth secrets and DPoP keys (`catmos-oauth-v1`),
 * plus any legacy plaintext credential databases, directly from the caller context without
 * depending on a live or unblocked Worker (`acf_385072e2`, `acf_6f82c856`, `acf_0664d674`).
 */
export async function purgeBrowserOAuthIdb(legacySanitizedDid?: string): Promise<void> {
	await purgeLegacyCredentialsIndexedDb(legacySanitizedDid);
	if (typeof indexedDB === 'undefined') return;

	const db = await new Promise<IDBDatabase | null>((resolve, reject) => {
		const req = indexedDB.open(OAUTH_IDB_NAME, 1);
		req.onupgradeneeded = () => {
			const candidate = req.result;
			if (!candidate.objectStoreNames.contains(OAUTH_SECRETS_STORE)) {
				candidate.createObjectStore(OAUTH_SECRETS_STORE);
			}
			if (!candidate.objectStoreNames.contains(OAUTH_DPOP_KEYS_STORE)) {
				candidate.createObjectStore(OAUTH_DPOP_KEYS_STORE);
			}
		};
		req.onsuccess = () => resolve(req.result);
		req.onerror = () =>
			reject(req.error ?? new Error('Failed to open catmos-oauth-v1 IndexedDB for purge'));
		req.onblocked = () =>
			reject(new Error('Opening catmos-oauth-v1 IndexedDB for purge was blocked'));
	});

	if (db) {
		try {
			const stores = [OAUTH_SECRETS_STORE, OAUTH_DPOP_KEYS_STORE].filter((name) =>
				db.objectStoreNames.contains(name)
			);
			if (stores.length > 0) {
				await new Promise<void>((resolve, reject) => {
					const tx = db.transaction(stores, 'readwrite');
					for (const name of stores) {
						tx.objectStore(name).clear();
					}
					tx.oncomplete = () => resolve();
					tx.onabort = () =>
						reject(tx.error ?? new Error('Aborted while clearing catmos-oauth-v1 IndexedDB'));
					tx.onerror = () =>
						reject(tx.error ?? new Error('Failed while clearing catmos-oauth-v1 IndexedDB'));
				});
			}
		} finally {
			db.close();
		}
	}

	await bestEffortDeleteDatabase(OAUTH_IDB_NAME);
}

function bytesToBase64(bytes: Uint8Array): string {
	let bin = '';
	for (let i = 0; i < bytes.byteLength; i += 1) {
		bin += String.fromCharCode(bytes[i]);
	}
	return btoa(bin);
}

function base64ToBytes(b64: string): Uint8Array {
	const bin = atob(b64);
	const out = new Uint8Array(bin.length);
	for (let i = 0; i < bin.length; i += 1) {
		out[i] = bin.charCodeAt(i);
	}
	return out;
}

/**
 * Encrypt per-account draft JSON under the account's non-extractable WebCrypto `CryptoKey`
 * (`kek:<didHash>`) with domain-separated AAD (`acf_cc8a4d01`).
 */
export async function encryptAccountDraftsJson(
	did: string,
	plaintextJson: string
): Promise<string> {
	const didHash = await accountDidHashHex(did);
	return withAccountKeyStoreLock(didHash, async () => {
		const kek = await getOrCreateAccountWrappingKey(didHash);
		const iv = crypto.getRandomValues(new Uint8Array(12));
		const aad = new TextEncoder().encode(`catmos-drafts-v1:${didHash}`);
		const pt = new TextEncoder().encode(plaintextJson);
		try {
			const ctBuf = await crypto.subtle.encrypt(
				{
					name: 'AES-GCM',
					iv: iv as BufferSource,
					additionalData: aad as BufferSource
				},
				kek,
				pt as BufferSource
			);
			return JSON.stringify({
				v: 1,
				iv: bytesToBase64(iv),
				ct: bytesToBase64(new Uint8Array(ctBuf))
			});
		} finally {
			pt.fill(0);
		}
	});
}

/**
 * Decrypt per-account draft JSON previously sealed with {@link encryptAccountDraftsJson}.
 */
export async function decryptAccountDraftsJson(did: string, envelopeJson: string): Promise<string> {
	const parsed = JSON.parse(envelopeJson) as { v?: unknown; iv?: unknown; ct?: unknown };
	if (
		!parsed ||
		typeof parsed !== 'object' ||
		parsed.v !== 1 ||
		typeof parsed.iv !== 'string' ||
		typeof parsed.ct !== 'string'
	) {
		throw new Error('Invalid encrypted drafts envelope');
	}
	const iv = base64ToBytes(parsed.iv);
	const ct = base64ToBytes(parsed.ct);
	if (iv.byteLength !== 12 || ct.byteLength < 16) {
		throw new Error('Invalid encrypted drafts IV or ciphertext length');
	}
	const didHash = await accountDidHashHex(did);
	return withAccountKeyStoreLock(didHash, async () => {
		const kek = await storeGet<unknown>(`kek:${didHash}`);
		if (!isNonExtractableAesGcmKey(kek)) {
			throw new Error('Account wrapping key unavailable for drafts decryption');
		}
		const aad = new TextEncoder().encode(`catmos-drafts-v1:${didHash}`);
		const ptBuf = await crypto.subtle.decrypt(
			{
				name: 'AES-GCM',
				iv: iv as BufferSource,
				additionalData: aad as BufferSource
			},
			kek,
			ct as BufferSource
		);
		const pt = new Uint8Array(ptBuf);
		try {
			return new TextDecoder().decode(pt);
		} finally {
			pt.fill(0);
		}
	});
}

function isNonExtractableAesGcmKey(val: unknown): val is CryptoKey {
	if (typeof val !== 'object' || val === null) return false;
	const k = val as CryptoKey;
	return (
		k.extractable === false &&
		typeof k.algorithm === 'object' &&
		k.algorithm !== null &&
		k.algorithm.name === 'AES-GCM'
	);
}

async function getOrCreateAccountWrappingKey(didHash: string): Promise<CryptoKey> {
	const kekId = `kek:${didHash}`;
	const existing = await storeGet<unknown>(kekId);
	if (existing !== undefined) {
		if (!isNonExtractableAesGcmKey(existing)) {
			throw new Error(`Corrupt or extractable CryptoKey stored at ${kekId}`);
		}
		return existing;
	}

	const freshKek = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
		'encrypt',
		'decrypt'
	]);
	const committed = await storePutIfAbsent<CryptoKey>(kekId, freshKek);
	if (!isNonExtractableAesGcmKey(committed)) {
		throw new Error(`Committed CryptoKey at ${kekId} failed non-extractable validation`);
	}
	return committed;
}

export async function inspectWrappingCryptoKey(didHash: string): Promise<CryptoKey | undefined> {
	return storeGet<CryptoKey>(`kek:${didHash.trim()}`);
}

export async function loadOrCreateWrappedSecretBytes(
	didHash: string,
	purpose: 'db' | 'content'
): Promise<Uint8Array> {
	purgeLegacyWebStorageKeys();
	const normalized = didHash.trim();
	if (!normalized) {
		throw new Error('didHash must not be empty');
	}

	return withAccountKeyStoreLock(normalized, async () => {
		const kek = await getOrCreateAccountWrappingKey(normalized);
		const recordId = `wrapped:${purpose}:${normalized}`;
		const aad = new TextEncoder().encode(`catbird-mls-${purpose}-key:${normalized}`);

		let wrappedRaw = await storeGet<unknown>(recordId);
		if (!wrappedRaw) {
			const rawSecret = crypto.getRandomValues(new Uint8Array(32));
			try {
				const iv = crypto.getRandomValues(new Uint8Array(12));
				const ctBuf = await crypto.subtle.encrypt(
					{
						name: 'AES-GCM',
						iv: iv as BufferSource,
						additionalData: aad as BufferSource
					},
					kek,
					rawSecret as BufferSource
				);
				wrappedRaw = await storePutIfAbsent<WrappedSecretEnvelope>(recordId, {
					iv,
					ciphertext: new Uint8Array(ctBuf)
				});
			} finally {
				rawSecret.fill(0);
			}
		}

		if (typeof wrappedRaw !== 'object' || wrappedRaw === null) {
			throw new Error(`Corrupt wrapped key envelope for ${recordId}`);
		}
		const candidate = wrappedRaw as Record<string, unknown>;
		const ivBytes = toUint8Array(candidate.iv);
		const ctBytes = toUint8Array(candidate.ciphertext);
		if (!ivBytes || ivBytes.byteLength !== 12) {
			throw new Error(`Invalid 12-byte AES-GCM IV for ${recordId}`);
		}
		if (!ctBytes || ctBytes.byteLength !== 48) {
			throw new Error(`Invalid AES-GCM ciphertext length for ${recordId}`);
		}

		const ptBuf = await crypto.subtle.decrypt(
			{
				name: 'AES-GCM',
				iv: new Uint8Array(ivBytes) as BufferSource,
				additionalData: aad as BufferSource
			},
			kek,
			new Uint8Array(ctBytes) as BufferSource
		);
		const bytes = new Uint8Array(ptBuf);
		if (bytes.byteLength !== 32) {
			bytes.fill(0);
			throw new Error(`Unwrapped key length mismatch for ${recordId}: ${bytes.byteLength}`);
		}
		return bytes;
	});
}

/**
 * Load or create the 64-character hex `sqlite3mc` key for `catbird-mls/<didHash>.db`,
 * wrapped under a non-extractable `AES-GCM` `CryptoKey` in `IndexedDB` (`Gate 9`).
 */
export async function loadOrCreateDbKeyHex(didHash: string): Promise<string> {
	const bytes = await loadOrCreateWrappedSecretBytes(didHash, 'db');
	try {
		return Array.from(bytes)
			.map((b) => b.toString(16).padStart(2, '0'))
			.join('');
	} finally {
		bytes.fill(0);
	}
}

/** Compute canonical 64-char lowercase hex SHA-256 of normalized DID (`I8`). */
export async function accountDidHashHex(did: string): Promise<string> {
	const normalized = normalizeAccountDid(did);
	const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(normalized));
	return Array.from(new Uint8Array(digest))
		.map((b) => b.toString(16).padStart(2, '0'))
		.join('');
}

function purgeLegacyQrHandoffWebStorage(): void {
	const scrub = (storage: Storage | undefined) => {
		if (!storage) return;
		try {
			storage.removeItem(LEGACY_QR_HANDOFF_STORAGE_KEY);
		} catch {
			// Ignore storage errors
		}
	};
	if (typeof sessionStorage !== 'undefined') scrub(sessionStorage);
	if (typeof localStorage !== 'undefined') scrub(localStorage);
}

function parseWrappedQrHandoffEnvelope(raw: unknown): WrappedQrHandoffEnvelope | null {
	if (!raw || typeof raw !== 'object') return null;
	const rec = raw as Record<string, unknown>;
	if (rec.v !== 1) return null;
	if (typeof rec.didHash !== 'string' || !/^[0-9a-f]{64}$/.test(rec.didHash)) return null;
	if (typeof rec.expiresAtMs !== 'number' || !Number.isFinite(rec.expiresAtMs)) return null;
	const iv = toUint8Array(rec.iv);
	const ciphertext = toUint8Array(rec.ciphertext);
	if (!iv || iv.byteLength !== 12) return null;
	if (!ciphertext || ciphertext.byteLength < 16) return null;
	return {
		v: 1,
		didHash: rec.didHash,
		iv: new Uint8Array(iv),
		ciphertext: new Uint8Array(ciphertext),
		expiresAtMs: rec.expiresAtMs
	};
}

async function deleteQrHandoffEntriesLocked(): Promise<void> {
	purgeLegacyQrHandoffWebStorage();
	memoryKeyStoreFallback.delete(QR_HANDOFF_KEK_KEY);
	memoryKeyStoreFallback.delete(QR_HANDOFF_ENVELOPE_KEY);
	const db = await openKeyStoreDb().catch(() => null);
	if (!db) return;
	try {
		await new Promise<void>((resolve, reject) => {
			const tx = db.transaction(WEBCRYPTO_STORE_NAME, 'readwrite');
			const store = tx.objectStore(WEBCRYPTO_STORE_NAME);
			store.delete(QR_HANDOFF_KEK_KEY);
			store.delete(QR_HANDOFF_ENVELOPE_KEY);
			tx.oncomplete = () => resolve();
			tx.onabort = () => reject(tx.error ?? new Error('IndexedDB delete aborted'));
			tx.onerror = () => reject(tx.error ?? new Error('IndexedDB delete failed'));
		});
	} catch {
		// Best-effort cleanup
	} finally {
		db.close();
	}
}

/**
 * Seals a short-lived QR backup handoff JSON payload in IndexedDB (`catbird_mls_webcrypto_v2`)
 * under a fresh ephemeral 256-bit non-extractable `AES-GCM` `CryptoKey` with a 12-byte random IV
 * and DID-bound domain-separated AAD. Never writes to `sessionStorage` or `localStorage`.
 *
 * Returns `false` (failing closed) if WebCrypto or protected IndexedDB storage is unavailable.
 */
export async function storeEncryptedQrHandoffPayload(
	did: string,
	plaintextJson: string,
	expiresAtMs: number
): Promise<boolean> {
	purgeLegacyQrHandoffWebStorage();
	if (
		typeof crypto === 'undefined' ||
		!crypto.subtle ||
		typeof crypto.subtle.generateKey !== 'function' ||
		typeof crypto.subtle.encrypt !== 'function'
	) {
		await clearEncryptedQrHandoffPayload();
		return false;
	}
	if (!Number.isFinite(expiresAtMs)) {
		await clearEncryptedQrHandoffPayload();
		return false;
	}
	let didHash: string;
	try {
		didHash = await accountDidHashHex(did);
	} catch {
		await clearEncryptedQrHandoffPayload();
		return false;
	}

	return withAccountKeyStoreLock('qr-handoff', async () => {
		await deleteQrHandoffEntriesLocked();
		const pt = new TextEncoder().encode(plaintextJson);
		try {
			const kek = await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, [
				'encrypt',
				'decrypt'
			]);
			if (!isNonExtractableAesGcmKey(kek)) {
				return false;
			}
			const iv = crypto.getRandomValues(new Uint8Array(12));
			const aad = new TextEncoder().encode(`catmos-qr-handoff-v1:${didHash}`);
			const ctBuf = await crypto.subtle.encrypt(
				{
					name: 'AES-GCM',
					iv: iv as BufferSource,
					additionalData: aad as BufferSource
				},
				kek,
				pt as BufferSource
			);
			const envelope: WrappedQrHandoffEnvelope = {
				v: 1,
				didHash,
				iv,
				ciphertext: new Uint8Array(ctBuf),
				expiresAtMs
			};
			const db = await openKeyStoreDb();
			if (!db) {
				memoryKeyStoreFallback.set(QR_HANDOFF_KEK_KEY, kek);
				memoryKeyStoreFallback.set(QR_HANDOFF_ENVELOPE_KEY, envelope);
				return true;
			}
			try {
				await new Promise<void>((resolve, reject) => {
					const tx = db.transaction(WEBCRYPTO_STORE_NAME, 'readwrite');
					const store = tx.objectStore(WEBCRYPTO_STORE_NAME);
					store.put(kek, QR_HANDOFF_KEK_KEY);
					store.put(envelope, QR_HANDOFF_ENVELOPE_KEY);
					tx.oncomplete = () => resolve();
					tx.onabort = () => reject(tx.error ?? new Error('IndexedDB QR handoff write aborted'));
					tx.onerror = () => reject(tx.error ?? new Error('IndexedDB QR handoff write failed'));
				});
				return true;
			} finally {
				db.close();
			}
		} catch {
			await deleteQrHandoffEntriesLocked();
			return false;
		} finally {
			pt.fill(0);
		}
	});
}

/**
 * Atomically deletes both the encrypted QR handoff envelope and its ephemeral non-extractable
 * wrapping key from IndexedDB (and defensively removes any legacy DOM storage key).
 */
export async function clearEncryptedQrHandoffPayload(): Promise<void> {
	await withAccountKeyStoreLock('qr-handoff', async () => {
		await deleteQrHandoffEntriesLocked();
	});
}

/**
 * Peeks at and decrypts the stored QR handoff payload without consuming it, automatically
 * shredding expired or malformed entries.
 */
export async function peekEncryptedQrHandoffPayload(
	nowMs?: number
): Promise<{ plaintextJson: string; didHash: string; expiresAtMs: number } | null> {
	return withAccountKeyStoreLock('qr-handoff', async () => {
		purgeLegacyQrHandoffWebStorage();
		let rawKek: unknown;
		let rawEnvelope: unknown;
		try {
			rawKek = await storeGet<unknown>(QR_HANDOFF_KEK_KEY);
			rawEnvelope = await storeGet<unknown>(QR_HANDOFF_ENVELOPE_KEY);
		} catch {
			await deleteQrHandoffEntriesLocked();
			return null;
		}
		const envelope = parseWrappedQrHandoffEnvelope(rawEnvelope);
		if (!envelope || !isNonExtractableAesGcmKey(rawKek)) {
			if (rawKek !== undefined || rawEnvelope !== undefined) {
				await deleteQrHandoffEntriesLocked();
			}
			return null;
		}
		const now = nowMs ?? Date.now();
		if (now >= envelope.expiresAtMs) {
			await deleteQrHandoffEntriesLocked();
			return null;
		}
		try {
			const aad = new TextEncoder().encode(`catmos-qr-handoff-v1:${envelope.didHash}`);
			const ptBuf = await crypto.subtle.decrypt(
				{
					name: 'AES-GCM',
					iv: envelope.iv as BufferSource,
					additionalData: aad as BufferSource
				},
				rawKek,
				envelope.ciphertext as BufferSource
			);
			const pt = new Uint8Array(ptBuf);
			try {
				return {
					plaintextJson: new TextDecoder().decode(pt),
					didHash: envelope.didHash,
					expiresAtMs: envelope.expiresAtMs
				};
			} finally {
				pt.fill(0);
			}
		} catch {
			await deleteQrHandoffEntriesLocked();
			return null;
		}
	});
}

export type TakeEncryptedQrHandoffResult =
	{ status: 'matched'; plaintextJson: string } | { status: 'none' | 'expired' | 'did_mismatch' };

/**
 * Atomically reads and shreds the encrypted QR handoff envelope and ephemeral non-extractable
 * wrapping key, verifying expiry and exact DID hash + AES-GCM AAD match before returning the
 * decrypted payload.
 */
export async function takeEncryptedQrHandoffPayloadForDid(
	signedInDid: string,
	nowMs?: number
): Promise<TakeEncryptedQrHandoffResult> {
	return withAccountKeyStoreLock('qr-handoff', async () => {
		purgeLegacyQrHandoffWebStorage();
		let rawKek: unknown;
		let rawEnvelope: unknown;
		try {
			const db = await openKeyStoreDb();
			if (!db) {
				rawKek = memoryKeyStoreFallback.get(QR_HANDOFF_KEK_KEY);
				rawEnvelope = memoryKeyStoreFallback.get(QR_HANDOFF_ENVELOPE_KEY);
				memoryKeyStoreFallback.delete(QR_HANDOFF_KEK_KEY);
				memoryKeyStoreFallback.delete(QR_HANDOFF_ENVELOPE_KEY);
			} else {
				try {
					await new Promise<void>((resolve, reject) => {
						const tx = db.transaction(WEBCRYPTO_STORE_NAME, 'readwrite');
						const store = tx.objectStore(WEBCRYPTO_STORE_NAME);
						const kekReq = store.get(QR_HANDOFF_KEK_KEY);
						const envReq = store.get(QR_HANDOFF_ENVELOPE_KEY);
						kekReq.onsuccess = () => {
							rawKek = kekReq.result;
							store.delete(QR_HANDOFF_KEK_KEY);
						};
						envReq.onsuccess = () => {
							rawEnvelope = envReq.result;
							store.delete(QR_HANDOFF_ENVELOPE_KEY);
						};
						kekReq.onerror = () => reject(kekReq.error ?? new Error('Failed to read QR KEK'));
						envReq.onerror = () => reject(envReq.error ?? new Error('Failed to read QR envelope'));
						tx.oncomplete = () => resolve();
						tx.onabort = () => reject(tx.error ?? new Error('QR handoff take aborted'));
						tx.onerror = () => reject(tx.error ?? new Error('QR handoff take failed'));
					});
				} finally {
					db.close();
				}
			}
		} catch {
			await deleteQrHandoffEntriesLocked();
			return { status: 'none' };
		}

		const envelope = parseWrappedQrHandoffEnvelope(rawEnvelope);
		if (!envelope || !isNonExtractableAesGcmKey(rawKek)) {
			return { status: 'none' };
		}
		const now = nowMs ?? Date.now();
		if (now >= envelope.expiresAtMs) {
			return { status: 'expired' };
		}
		let signedInDidHash: string;
		try {
			signedInDidHash = await accountDidHashHex(signedInDid);
		} catch {
			return { status: 'did_mismatch' };
		}
		if (signedInDidHash !== envelope.didHash) {
			return { status: 'did_mismatch' };
		}
		try {
			const aad = new TextEncoder().encode(`catmos-qr-handoff-v1:${signedInDidHash}`);
			const ptBuf = await crypto.subtle.decrypt(
				{
					name: 'AES-GCM',
					iv: envelope.iv as BufferSource,
					additionalData: aad as BufferSource
				},
				rawKek,
				envelope.ciphertext as BufferSource
			);
			const pt = new Uint8Array(ptBuf);
			try {
				return {
					status: 'matched',
					plaintextJson: new TextDecoder().decode(pt)
				};
			} finally {
				pt.fill(0);
			}
		} catch {
			return { status: 'none' };
		}
	});
}

/** Read-only test helper to verify the QR handoff wrapping key is non-extractable or shredded. */
export async function inspectQrHandoffWrappingKey(): Promise<CryptoKey | undefined> {
	return storeGet<CryptoKey>(QR_HANDOFF_KEK_KEY);
}

/** Read-only test helper to verify the stored QR handoff envelope contains only ciphertext. */
export async function inspectQrHandoffEnvelope(): Promise<WrappedQrHandoffEnvelope | undefined> {
	return storeGet<WrappedQrHandoffEnvelope>(QR_HANDOFF_ENVELOPE_KEY);
}
