// Runs inside a dedicated Worker with access to OPFS SAH for synchronous SQLite I/O.
import { expose } from 'comlink';
import init, * as wasm from 'catbird-mls-web';
import type { NormalizedWsStatus } from './types';

const wasmExports = wasm as unknown as Record<string, unknown>;

/**
 * Dynamic namespace lookup for optional/newer WASM exports.
 * Indexing through a helper avoids Rollup static missing-export warnings and
 * prevents runtime crashes when running against older `catbird-mls-web` builds.
 */
function getOptionalExport<T extends (...args: never[]) => unknown>(name: string): T | undefined {
	const candidate = wasmExports[name];
	return typeof candidate === 'function' ? (candidate as T) : undefined;
}

// Retryable WASM initialization promise. If init fails transiently (network hiccup,
// temporary compilation issue), the cached promise is cleared so the next call retries.
let wasmReadyPromise: Promise<void> | null = null;

async function ensureWasmReady(): Promise<void> {
	if (!wasmReadyPromise) {
		wasmReadyPromise = init()
			.then(() => undefined)
			.catch((err) => {
				wasmReadyPromise = null;
				throw err;
			});
	}
	return wasmReadyPromise;
}

// Active WebSocket subscriptions keyed by conversation ID.
// WsSubscription structs cannot cross the Worker boundary, so we track them here.
const subscriptions = new Map<string, { close(): void }>();

const closeSubscriptions = () => {
	for (const sub of subscriptions.values()) {
		try {
			sub.close();
		} catch {
			// Ignore close errors during teardown
		}
	}
	subscriptions.clear();
};

// WASM return values may contain non-cloneable JsValue handles.
// Strip them to plain JSON-safe objects for structured clone across Worker boundary.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const plain = (v: any) => (v === undefined || v === null ? v : JSON.parse(JSON.stringify(v)));

/** Normalize both legacy string and structured object WS status payloads. */
function normalizeWsStatus(raw: unknown): NormalizedWsStatus {
	if (typeof raw === 'string') {
		const lower = raw.toLowerCase();
		if (lower === 'connected' || lower === 'open') {
			return { type: 'connected' };
		}
		if (lower === 'disconnected' || lower === 'closed') {
			return { type: 'disconnected', reason: raw };
		}
		return { type: 'error', reason: raw };
	}
	if (raw && typeof raw === 'object') {
		const obj = raw as { type?: unknown; reason?: unknown };
		const typeStr = typeof obj.type === 'string' ? obj.type.toLowerCase() : '';
		const reasonStr = typeof obj.reason === 'string' ? obj.reason : undefined;
		if (typeStr === 'connected' || typeStr === 'open') {
			return { type: 'connected' };
		}
		if (typeStr === 'disconnected' || typeStr === 'closed') {
			return { type: 'disconnected', reason: reasonStr ?? (typeof obj.type === 'string' ? obj.type : undefined) };
		}
		return {
			type: 'error',
			reason: reasonStr ?? (typeof obj.type === 'string' ? obj.type : 'Connection error')
		};
	}
	return { type: 'error', reason: 'Unknown connection status' };
}

type OpfsDirectoryHandleWithEntries = FileSystemDirectoryHandle & {
	entries?: () => AsyncIterable<[string, FileSystemHandle]>;
};

async function getOpfsRoot(): Promise<OpfsDirectoryHandleWithEntries | null> {
	if (typeof navigator === 'undefined' || !navigator.storage?.getDirectory) {
		return null;
	}
	try {
		return (await navigator.storage.getDirectory()) as OpfsDirectoryHandleWithEntries;
	} catch {
		return null;
	}
}

function matchesPrefix(name: string, prefixes: string[]): boolean {
	return prefixes.some((prefix) => prefix.length > 0 && name.startsWith(prefix));
}

async function hasOrphanedOpfsEntries(prefixes: string[]): Promise<boolean> {
	const root = await getOpfsRoot();
	if (!root?.entries) return false;
	try {
		for await (const [name] of root.entries()) {
			if (matchesPrefix(name, prefixes)) {
				return true;
			}
		}
	} catch {
		// If OPFS enumeration is unavailable, let SQLite open validate cleanly
	}
	return false;
}

async function removeOpfsEntriesByPrefix(prefixes: string[]): Promise<void> {
	const root = await getOpfsRoot();
	if (!root?.entries) return;
	const toRemove: string[] = [];
	try {
		for await (const [name] of root.entries()) {
			if (matchesPrefix(name, prefixes)) {
				toRemove.push(name);
			}
		}
	} catch {
		return;
	}
	for (const name of toRemove) {
		try {
			await root.removeEntry(name, { recursive: true });
		} catch (err) {
			console.warn(`[catmos-worker] Failed to remove OPFS entry ${name}:`, err);
		}
	}
}

async function deleteMatchingIndexedDbs(prefixes: string[]): Promise<void> {
	if (typeof indexedDB === 'undefined' || typeof indexedDB.databases !== 'function') {
		return;
	}
	try {
		const dbs = await indexedDB.databases();
		for (const db of dbs) {
			if (db.name && matchesPrefix(db.name, prefixes)) {
				await new Promise<void>((resolve) => {
					const req = indexedDB.deleteDatabase(db.name!);
					req.onsuccess = () => resolve();
					req.onerror = () => resolve();
					req.onblocked = () => resolve();
				});
			}
		}
	} catch {
		// Best-effort cleanup
	}
}

const api = {
	// Init & auth
	init: async (config: object) => {
		await ensureWasmReady();
		await wasm.catbird_mls_init(config);
		closeSubscriptions();
	},

	probeFreshCreation: async (storagePrefix: string, dbPrefix: string) => {
		await ensureWasmReady();
		// Read-only OPFS check for orphaned database files before mutating any keys.
		// Do not call `catbird_mls_init` without `mlsDbKey` because current WASM
		// builds require a 64-hex key and have no `probeOnly` flag.
		const orphaned = await hasOrphanedOpfsEntries([dbPrefix, storagePrefix]);
		if (orphaned) {
			throw new Error(
				'Clean storage mixed state: orphaned OPFS database exists without initialization record; explicit reset required'
			);
		}
	},

	setAuth: async (did: string, token: string) => {
		await ensureWasmReady();
		wasm.catbird_mls_set_auth(did, token);
	},

	clearAuth: async () => {
		await ensureWasmReady();
		const stopBg = getOptionalExport<() => void>('catbird_mls_stop_background_tasks');
		stopBg?.();
		try {
			wasm.catbird_mls_clear_auth();
		} catch {
			// Ignore if WASM was not yet initialized
		}
		const clearRootKey = getOptionalExport<() => void>('clearContentRootKey');
		clearRootKey?.();
		const clearSignerBridge = getOptionalExport<() => void>('catbird_mls_clear_signer_bridge');
		clearSignerBridge?.();
		closeSubscriptions();
	},

	close: () => {
		closeSubscriptions();
	},

	stopBackgroundTasks: async () => {
		await ensureWasmReady();
		const stopBg = getOptionalExport<() => void>('catbird_mls_stop_background_tasks');
		stopBg?.();
	},

	runDeferredRecovery: async () => {
		await ensureWasmReady();
		const fn = getOptionalExport<() => Promise<unknown>>('catbird_mls_run_deferred_recovery');
		if (!fn) {
			return { touched: 0, unsupported: true };
		}
		return plain(await fn());
	},

	resetCleanStorage: async (config?: {
		baseUrl?: string;
		storagePrefix?: string;
		dbPrefix?: string;
		boundDid?: string;
	}) => {
		await ensureWasmReady();
		const stopBg = getOptionalExport<() => void>('catbird_mls_stop_background_tasks');
		stopBg?.();
		closeSubscriptions();

		try {
			wasm.catbird_mls_clear_auth();
		} catch {
			// Ignore if uninitialized
		}
		getOptionalExport<() => void>('clearContentRootKey')?.();
		getOptionalExport<() => void>('catbird_mls_clear_signer_bridge')?.();

		// Remove DID-scoped OPFS and IndexedDB files safely without touching other accounts.
		const prefixes = [config?.dbPrefix, config?.storagePrefix].filter(
			(value): value is string => typeof value === 'string' && value.length > 0
		);
		if (prefixes.length > 0) {
			await removeOpfsEntriesByPrefix(prefixes);
			await deleteMatchingIndexedDbs(prefixes);
		}
	},

	// Browser signer bridge. The CryptoKey remains owned by the worker's
	// WebCrypto implementation; only its public key and a callback cross into
	// WASM. Matches browser_transport.rs arity:
	// (callback, key, actor_did, device_id, dpop_jkt, public_key, auth_generation)
	setSignerBridge: async (
		actorDid: string,
		deviceId: string,
		dpopJkt: string,
		publicKey: Uint8Array,
		key: CryptoKey,
		authGeneration?: number
	) => {
		await ensureWasmReady();
		const fn = getOptionalExport<
			(
				callback: (transcript: Uint8Array) => Promise<Uint8Array>,
				key: CryptoKey,
				actorDid: string,
				deviceId: string,
				dpopJkt: string,
				publicKey: Uint8Array,
				authGeneration?: bigint
			) => void
		>('catbird_mls_set_signer_bridge');
		if (!fn) {
			throw new Error('Browser signer bridge is not available in this WASM build.');
		}
		const sign = (transcript: Uint8Array) =>
			crypto.subtle
				.sign({ name: 'Ed25519' }, key, transcript as BufferSource)
				.then((signature) => new Uint8Array(signature));
		fn(
			sign,
			key,
			actorDid,
			deviceId,
			dpopJkt,
			publicKey,
			authGeneration !== undefined ? BigInt(Math.trunc(authGeneration)) : undefined
		);
	},

	hasSignerBridge: async () => {
		await ensureWasmReady();
		const fn = getOptionalExport<() => boolean>('catbird_mls_has_signer_bridge');
		return fn ? Boolean(fn()) : false;
	},

	prepareUnsignedRequest: async (operation: string, requestJson: string) => {
		await ensureWasmReady();
		const fn = getOptionalExport<(operation: string, requestJson: string) => unknown>(
			'catbird_mls_prepare_unsigned_request'
		);
		if (!fn) {
			throw new Error('Unsigned request preparation is not available in this WASM build.');
		}
		return plain(fn(operation, requestJson));
	},

	prepareSignedRequest: async (operation: string, requestJson: string) => {
		await ensureWasmReady();
		const fn = getOptionalExport<(operation: string, requestJson: string) => Promise<unknown>>(
			'catbird_mls_prepare_signed_request'
		);
		if (!fn) {
			throw new Error('Signed request preparation is not available in this WASM build.');
		}
		return plain(await fn(operation, requestJson));
	},

	// Field-level encryption: install or clear the 32-byte per-DID content root key.
	setContentRootKey: async (key: Uint8Array) => {
		await ensureWasmReady();
		const fn = getOptionalExport<(key: Uint8Array) => void>('setContentRootKey');
		fn?.(key);
	},

	clearContentRootKey: async () => {
		await ensureWasmReady();
		const fn = getOptionalExport<() => void>('clearContentRootKey');
		fn?.();
	},

	setup: async () => {
		await ensureWasmReady();
		await wasm.catbird_mls_setup();
		const startBg = getOptionalExport<(intervalMs: number) => void>(
			'catbird_mls_start_background_tasks'
		);
		startBg?.(30_000);
	},

	replenishKeyPackages: async () => {
		await ensureWasmReady();
		await wasm.catbird_mls_replenish_key_packages();
	},

	ping: async () => {
		await ensureWasmReady();
		return wasm.catbird_mls_ping();
	},

	// Conversations
	listConversations: async () => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_list_conversations());
	},

	createConversation: async (name: string, memberDids: string[]) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_create_conversation(name, memberDids));
	},

	joinGroup: async (convoId: string) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_join_group(convoId));
	},

	// Messages
	sendMessage: async (convoId: string, content: string) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_send_message(convoId, content));
	},

	sendImage: async (
		convoId: string,
		content: string,
		data: Uint8Array,
		contentType: string,
		width: number,
		height: number,
		altText?: string
	) => {
		await ensureWasmReady();
		return plain(
			await wasm.catbird_mls_send_image(
				convoId,
				content,
				data,
				contentType,
				width,
				height,
				altText
			)
		);
	},

	getMessages: async (convoId: string, before?: string) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_messages(convoId, before));
	},

	getImageAttachment: async (
		blobId: string,
		keyB64: string,
		ivB64: string,
		sha256: string,
		contentType: string
	) => {
		await ensureWasmReady();
		return wasm.catbird_mls_get_image_attachment(blobId, keyB64, ivB64, sha256, contentType);
	},

	fetchNewMessages: async (convoId: string) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_fetch_new_messages(convoId));
	},

	sendReaction: async (convoId: string, msgId: string, emoji: string, action: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_send_reaction(convoId, msgId, emoji, action);
	},

	updateCursor: async (convoId: string, cursor: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_update_cursor(convoId, cursor);
	},

	// Subscribe with normalized WS status payloads (handles both string and { type } shapes).
	subscribe: async (
		convoId: string,
		onMessage: (data: unknown) => void,
		onEvent: (data: unknown) => void,
		onStatus: (status: NormalizedWsStatus) => void,
		_cursor?: string
	) => {
		await ensureWasmReady();
		subscriptions.get(convoId)?.close();
		subscriptions.delete(convoId);
		const wrappedStatus = (rawStatus: unknown) => {
			onStatus(normalizeWsStatus(rawStatus));
		};
		const sub = await wasm.catbird_mls_subscribe(convoId, onMessage, onEvent, wrappedStatus);
		if (sub) subscriptions.set(convoId, sub);
	},

	unsubscribe: async (convoId: string) => {
		await ensureWasmReady();
		subscriptions.get(convoId)?.close();
		subscriptions.delete(convoId);
	},

	// Members
	getMembers: async (convoId: string) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_get_members(convoId));
	},

	addParticipants: async (convoId: string, did: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_add_participants(convoId, did);
	},

	addGroupMembers: async (convoId: string, memberDids: string[]) => {
		await ensureWasmReady();
		await wasm.catbird_mls_add_group_members(convoId, memberDids);
	},

	demoteMember: async (convoId: string, did: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_demote_member(convoId, did);
	},

	sendTyping: async (convoId: string, isTyping: boolean) => {
		await ensureWasmReady();
		await wasm.catbird_mls_send_typing(convoId, isTyping);
	},

	promoteMember: async (convoId: string, did: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_promote_member(convoId, did);
	},

	removeParticipants: async (convoId: string, did: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_remove_participants(convoId, did);
	},

	leaveConversation: async (convoId: string) => {
		await ensureWasmReady();
		await wasm.catbird_mls_leave_conversation(convoId);
	},

	// Profiles & search
	getProfiles: async (dids: string[]) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_get_profiles(dids));
	},

	searchUsers: async (query: string) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_search_users(query));
	},

	checkOptInStatus: async (dids: string[]) => {
		await ensureWasmReady();
		return plain(await wasm.catbird_mls_check_opt_in_status(dids));
	},

	// Group metadata (encrypted-only)
	getGroupMetadata: async (convoId: string) => {
		await ensureWasmReady();
		const result = wasm.catbird_mls_get_group_metadata(convoId);
		return result ? plain(result) : null;
	},

	updateGroupMetadata: async (
		convoId: string,
		title: string | null,
		description: string | null,
		avatarBlobLocator: string | null,
		avatarContentType: string | null,
		avatarBytes: Uint8Array | null
	) => {
		await ensureWasmReady();
		const result = await wasm.catbird_mls_update_group_metadata(
			convoId,
			title ?? undefined,
			description ?? undefined,
			avatarBlobLocator ?? undefined,
			avatarContentType ?? undefined,
			avatarBytes ?? undefined
		);
		return result ? plain(result) : null;
	},

	bootstrapGroupMetadata: async (groupIdHex: string) => {
		await ensureWasmReady();
		const fn = getOptionalExport<(groupIdHex: string) => Promise<unknown>>(
			'wasm_bootstrap_group_metadata'
		);
		if (!fn) return null;
		const result = await fn(groupIdHex);
		return result ? plain(result) : null;
	},

	republishMetadataAfterReset: async (newGroupIdHex: string, resetGeneration?: number) => {
		await ensureWasmReady();
		const fn = getOptionalExport<
			(newGroupIdHex: string, resetGeneration?: bigint | null) => Promise<unknown>
		>('wasm_republish_metadata_after_reset');
		if (!fn) return null;
		const genBigInt =
			resetGeneration !== undefined && Number.isFinite(resetGeneration)
				? BigInt(Math.trunc(resetGeneration))
				: undefined;
		const result = await fn(newGroupIdHex, genBigInt);
		return result ? plain(result) : null;
	},

	// Voice messages (feature-detected against WASM exports)
	hasVoiceSupport: async () => {
		await ensureWasmReady();
		return Boolean(getOptionalExport('catbird_mls_send_voice'));
	},

	prepareVoice: async (pcmPath: string, sampleRate: number) => {
		await ensureWasmReady();
		const fn = getOptionalExport<(pcmPath: string, sampleRate: number) => Promise<unknown>>(
			'catbird_mls_prepare_voice'
		);
		if (!fn) {
			throw new Error('Voice messages are not yet supported in this browser build.');
		}
		return plain(await fn(pcmPath, sampleRate));
	},

	decodeOpus: async (opusData: Uint8Array) => {
		await ensureWasmReady();
		const fn = getOptionalExport<(opusData: Uint8Array) => Promise<Uint8Array>>(
			'catbird_mls_decode_opus'
		);
		if (!fn) {
			throw new Error('Voice playback decoding is not yet supported in this browser build.');
		}
		return await fn(opusData);
	},

	sendVoice: async (
		convoId: string,
		audioData: Uint8Array,
		contentType: string,
		durationMs: number,
		waveform: number[],
		transcript?: string
	) => {
		await ensureWasmReady();
		const fn = getOptionalExport<
			(
				convoId: string,
				audioData: Uint8Array,
				contentType: string,
				durationMs: number,
				waveform: number[],
				transcript: string | null
			) => Promise<unknown>
		>('catbird_mls_send_voice');
		if (!fn) {
			throw new Error('Voice messages are not yet supported in this browser build.');
		}
		return plain(
			await fn(convoId, audioData, contentType, durationMs, plain(waveform), transcript ?? null)
		);
	},

	fetchAndDecryptBlob: async (
		blobId: string,
		key: Uint8Array,
		iv: Uint8Array,
		sha256: string
	) => {
		await ensureWasmReady();
		const fn = getOptionalExport<
			(blobId: string, key: Uint8Array, iv: Uint8Array, sha256: string) => Promise<Uint8Array>
		>('catbird_mls_fetch_and_decrypt_blob');
		if (!fn) {
			throw new Error('Encrypted media blob fetch is not yet supported in this browser build.');
		}
		return await fn(blobId, key, iv, sha256);
	}
};

export type WorkerApi = typeof api;
expose(api);
