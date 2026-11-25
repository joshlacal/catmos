/**
 * catmos WASM bridge: unified API surface for Tauri desktop and browser WASM.
 *
 * Detects runtime environment via `__TAURI_INTERNALS__` on window.
 * - Tauri desktop: routes calls through lazy `@tauri-apps/api/core` invoke()
 * - Browser: routes calls through a Web Worker (comlink) so WASM gets OPFS
 *   Synchronous Access Handle for MLS SQLite crypto.
 * - Dev mode (`import.meta.env.DEV` only): optionally delegates to a registered
 *   in-memory DevTransport so UI verification runs interactively without OAuth
 *   or OPFS. All dev hooks are dead-code-eliminated in production builds.
 */

export type {
	Conversation,
	ConversationView,
	ConversationMember,
	Message,
	MessageView,
	MessageStatus,
	ImageAttachment,
	AudioAttachment,
	PreparedImageUpload,
	ReplyReference,
	ReactionView,
	ReactionEvent,
	TypingEvent,
	GroupResetEvent,
	AuthState,
	UserInfo,
	GroupMember,
	MemberView,
	ProfileView,
	SearchResult,
	SearchHit,
	OptInStatus,
	GroupMetadataView,
	BootstrappedGroupMetadata,
	PreparedGatewayRequest,
	GatewayResponse,
	CleanStorageRecord,
	QuarantineReasonTag,
	QuarantineExitTag,
	QuarantineEnteredEvent,
	QuarantineClearedEvent,
	QuarantineState,
	NormalizedWsStatus,
	RawWsStatus
} from './types';

import type {
	Conversation,
	Message,
	ImageAttachment,
	AuthState,
	GroupMember,
	ProfileView,
	SearchResult,
	SearchHit,
	OptInStatus,
	GroupMetadataView,
	BootstrappedGroupMetadata,
	PreparedGatewayRequest,
	GatewayResponse,
	CleanStorageRecord,
	QuarantineState,
	NormalizedWsStatus
} from './types';

import { wrap, proxy, type Remote } from 'comlink';
import type { WorkerApi } from './mls-worker';
import {
	CLEAN_STORAGE_SUFFIX,
	SS_ACTIVE_DID,
	clearAllCursorsForDid,
	setAuthoritativeActiveDid,
	clearAuthoritativeActiveDid
} from './stores/cursors';

// ---------------------------------------------------------------------------
// Environment detection
// ---------------------------------------------------------------------------

declare global {
	interface Window {
		__TAURI_INTERNALS__?: unknown;
	}
}

/**
 * True when running inside Tauri desktop shell.
 * Evaluated once at module load (SSR is disabled).
 */
export const isTauri: boolean =
	typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

// ---------------------------------------------------------------------------
// Nest BFF URL (configurable via VITE_NEST_URL)
// ---------------------------------------------------------------------------

export const NEST_URL: string = (() => {
	const configured =
		typeof import.meta !== 'undefined' && import.meta.env
			? (import.meta.env.VITE_NEST_URL as string | undefined)
			: undefined;
	if (typeof configured === 'string' && configured.trim().length > 0) {
		return configured.trim().replace(/\/+$/, '');
	}
	return 'https://api.catbird.blue';
})();

// ---------------------------------------------------------------------------
// WS status normalization
// ---------------------------------------------------------------------------

export function normalizeWsStatus(raw: unknown): NormalizedWsStatus {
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
			return {
				type: 'disconnected',
				reason: reasonStr ?? (typeof obj.type === 'string' ? obj.type : undefined)
			};
		}
		return {
			type: 'error',
			reason: reasonStr ?? (typeof obj.type === 'string' ? obj.type : 'Connection error')
		};
	}
	return { type: 'error', reason: 'Unknown connection status' };
}

// ---------------------------------------------------------------------------
// Zero-prod-leak DEV transport hook
// ---------------------------------------------------------------------------

export interface CatmosApi {
	initWasm: (did?: string) => Promise<void>;
	startLogin: (identifier: string) => Promise<void>;
	completeLogin: (sessionId: string) => Promise<AuthState>;
	setAuth: (did: string, token: string) => Promise<void>;
	clearAuth: () => Promise<void>;
	tryRestoreSession: () => Promise<AuthState | null>;
	logout: () => Promise<void>;
	resetCleanStorage: (did?: string) => Promise<void>;
	replenishKeyPackages: () => Promise<void>;
	runDeferredRecovery: () => Promise<unknown>;
	stopBackgroundTasks: () => Promise<void>;
	getConversations: () => Promise<Conversation[]>;
	createGroup: (name: string, memberDids: string[], description?: string) => Promise<Conversation>;
	subscribeConversation: (
		conversationId: string,
		onMessage?: (msg: unknown) => void,
		onEvent?: (event: unknown) => void,
		onStatus?: (status: NormalizedWsStatus) => void,
		cursor?: string
	) => Promise<void>;
	unsubscribeConversation: (conversationId: string) => Promise<void>;
	subscribeAllEvents: () => Promise<void>;
	unsubscribeAllEvents: () => Promise<void>;
	sendMessage: (conversationId: string, content: string) => Promise<Message>;
	sendImage: (
		conversationId: string,
		content: string,
		data: Uint8Array,
		contentType: string,
		width: number,
		height: number,
		altText?: string
	) => Promise<Message>;
	getMessages: (conversationId: string, before?: string) => Promise<Message[]>;
	getImageAttachment: (image: ImageAttachment) => Promise<string>;
	fetchNewMessages: (conversationId: string) => Promise<Message[]>;
	sendReaction: (
		conversationId: string,
		messageId: string,
		emoji: string,
		action: 'add' | 'remove'
	) => Promise<void>;
	sendTyping: (conversationId: string, isTyping: boolean) => Promise<void>;
	updateCursor: (conversationId: string, cursor: string) => Promise<void>;
	addGroupMembers: (conversationId: string, memberDids: string[]) => Promise<void>;
	getGroupMembers: (conversationId: string) => Promise<GroupMember[]>;
	promoteMember: (conversationId: string, targetDid: string) => Promise<void>;
	demoteMember: (conversationId: string, targetDid: string) => Promise<void>;
	removeGroupMember: (conversationId: string, targetDid: string) => Promise<void>;
	getProfiles: (dids: string[]) => Promise<ProfileView[]>;
	searchUsers: (query: string) => Promise<SearchResult[]>;
	searchMessages: (query: string) => Promise<SearchHit[]>;
	checkOptInStatus: (dids: string[]) => Promise<OptInStatus[]>;
	getGroupMetadata: (conversationId: string) => Promise<GroupMetadataView | null>;
	bootstrapGroupMetadata: (groupIdHex: string) => Promise<BootstrappedGroupMetadata | null>;
	republishMetadataAfterReset: (
		newGroupIdHex: string,
		resetGeneration?: number,
		conversationId?: string
	) => Promise<unknown>;
	leaveConversation: (conversationId: string) => Promise<void>;
	updateGroupMetadata: (
		conversationId: string,
		name?: string,
		description?: string,
		avatarHash?: string,
		avatarBlobLocator?: string,
		avatarContentType?: string,
		avatarBytes?: Uint8Array
	) => Promise<void>;
	resetGroup: (conversationId: string, reason?: string) => Promise<Record<string, unknown>>;
	reportSpam: (conversationId: string, reportedDid: string, reason?: string) => Promise<void>;
	createBlock: (targetDid: string) => Promise<void>;
	listOwnBlocks: () => Promise<Set<string>>;
	isVoiceSupported: () => Promise<boolean>;
	sendVoice: (
		conversationId: string,
		audioData: Uint8Array,
		contentType: string,
		durationMs: number,
		waveform: number[],
		transcript?: string
	) => Promise<Message>;
	fetchAndDecryptBlob: (
		blobId: string,
		key: Uint8Array,
		iv: Uint8Array,
		sha256: string
	) => Promise<Uint8Array>;
	getQuarantineState: (conversationId: string) => Promise<QuarantineState | null>;
	confirmManualReset: (conversationId: string) => Promise<void>;
}

export type DevTransport = Partial<CatmosApi>;

type DevEventHandler = (payload: unknown) => void;
interface DevSubCallbacks {
	onMessage?: (msg: unknown) => void;
	onEvent?: (event: unknown) => void;
	onStatus?: (status: NormalizedWsStatus) => void;
}

let _devTransport: DevTransport | null = null;
const _devEventListeners = new Map<string, Set<DevEventHandler>>();
const _devSubCallbacks = new Map<string, DevSubCallbacks>();

/**
 * Register a DEV-only transport override.
 * In production builds (`!import.meta.env.DEV`), this is a dead no-op so
 * Rollup tree-shakes 100% of dev harness code.
 */
export function registerDevTransport(transport: DevTransport | null): void {
	if (import.meta.env.DEV) {
		_devTransport = transport;
		if (!transport) {
			_devSubCallbacks.clear();
		}
	}
}

/** Return the active DEV transport override, or `null` in production. */
export function getActiveDevTransport(): DevTransport | null {
	if (import.meta.env.DEV) {
		return _devTransport;
	}
	return null;
}

/**
 * Emit a simulated live event to `listenForEvent` subscribers and active
 * per-conversation subscription callbacks (DEV-only no-op in production).
 */
export function emitDevEvent(name: string, payload: unknown): void {
	if (import.meta.env.DEV) {
		const listeners = _devEventListeners.get(name);
		if (listeners) {
			for (const handler of Array.from(listeners)) {
				try {
					handler(payload);
				} catch (err) {
					console.error(`[catmos:dev] event listener error for "${name}":`, err);
				}
			}
		}

		if (name === 'mls-incoming-message' && payload && typeof payload === 'object') {
			const msg = payload as { conversationId?: string };
			if (msg.conversationId) {
				_devSubCallbacks.get(msg.conversationId)?.onMessage?.(payload);
			}
		} else if (name === 'mls-reaction-event' && payload && typeof payload === 'object') {
			const ev = payload as { conversationId?: string };
			if (ev.conversationId) {
				_devSubCallbacks.get(ev.conversationId)?.onEvent?.({ type: 'reaction', data: payload });
			}
		} else if (name === 'mls-typing-event' && payload && typeof payload === 'object') {
			const ev = payload as { conversationId?: string };
			if (ev.conversationId) {
				_devSubCallbacks.get(ev.conversationId)?.onEvent?.({ type: 'typing', data: payload });
			}
		} else if (name === 'mls-ws-status') {
			const normalized = normalizeWsStatus(payload);
			for (const callbacks of _devSubCallbacks.values()) {
				callbacks.onStatus?.(normalized);
			}
		}
	}
}

// ---------------------------------------------------------------------------
// Backend loaders (lazy, cached)
// ---------------------------------------------------------------------------

/** Lazily import Tauri invoke only when running inside Tauri desktop. */
async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
	const { invoke } = await import('@tauri-apps/api/core');
	return invoke<T>(cmd, args);
}

// ---------------------------------------------------------------------------
// Worker singleton (browser mode)
// ---------------------------------------------------------------------------

let _worker: Remote<WorkerApi> | null = null;
let _rawWorker: Worker | null = null;

function getWorker(): Remote<WorkerApi> {
	if (!_worker) {
		_rawWorker = new Worker(new URL('./mls-worker.ts', import.meta.url), { type: 'module' });
		_worker = wrap<WorkerApi>(_rawWorker);
	}
	return _worker;
}

/** Terminate the MLS worker and drop both handles. */
function terminateWorker(): void {
	_rawWorker?.terminate();
	_rawWorker = null;
	_worker = null;
}

/**
 * Terminate the browser MLS worker immediately (used on tab-lock eviction to
 * prevent split-brain OPFS/MLS writes across tabs).
 */
export function terminateMlsWorker(): void {
	stopKeyPackageReplenishment();
	terminateWorker();
	_activeDid = null;
}

// ---------------------------------------------------------------------------
// Clean storage constants & generation derivation
// ---------------------------------------------------------------------------

export { CLEAN_STORAGE_SUFFIX, SS_ACTIVE_DID };
export const CLEAN_STORAGE_GENERATION_TOKEN = `mls-state${CLEAN_STORAGE_SUFFIX}`;
export const CONTENT_ROOT_PREFIX = 'mls.content.root.';
const LEGACY_CLEAN_STORAGE_SUFFIX = '-clean-v2-openmls-v09';

/**
 * One-shot removal of the previous storage generation's keys.
 */
function purgeLegacyCleanStorage(storage: Storage): void {
	for (let index = storage.length - 1; index >= 0; index -= 1) {
		const key = storage.key(index);
		if (
			key &&
			((key.endsWith(LEGACY_CLEAN_STORAGE_SUFFIX) &&
				(key.startsWith('catbird_mls:') ||
					key.startsWith('catbird_mls_active_did') ||
					key.startsWith(CONTENT_ROOT_PREFIX))) ||
				key.startsWith(`catbird_ws_cursor${LEGACY_CLEAN_STORAGE_SUFFIX}:`))
		) {
			storage.removeItem(key);
		}
	}
}

if (!isTauri && typeof window !== 'undefined') {
	purgeLegacyCleanStorage(localStorage);
	purgeLegacyCleanStorage(sessionStorage);
}

/** Return a per-DID namespaced key for browser storage. */
export function didKey(did: string, suffix: string): string {
	return `catbird_mls:${did}:${suffix}${CLEAN_STORAGE_SUFFIX}`;
}

function localGet(key: string): string | null {
	return typeof window === 'undefined' ? null : localStorage.getItem(key);
}

function isNonEmptyString(value: unknown): boolean {
	return typeof value === 'string' && value.length > 0;
}

export async function sha256Hex(input: string): Promise<string> {
	const bytes = new TextEncoder().encode(input);
	const digest = await crypto.subtle.digest('SHA-256', bytes);
	return Array.from(new Uint8Array(digest))
		.map((b) => b.toString(16).padStart(2, '0'))
		.join('');
}

export async function sha256HexBytes(bytes: Uint8Array): Promise<string> {
	const digest = await crypto.subtle.digest('SHA-256', bytes as BufferSource);
	return Array.from(new Uint8Array(digest))
		.map((b) => b.toString(16).padStart(2, '0'))
		.join('');
}

export async function contentRootStorageKey(userDid: string): Promise<string> {
	const normalizedDid = userDid.trim();
	return `${CONTENT_ROOT_PREFIX}${await sha256Hex(normalizedDid)}${CLEAN_STORAGE_SUFFIX}`;
}

export async function deriveDidStorageCoordinates(did: string): Promise<{
	normalizedDid: string;
	didDigest: string;
	storagePrefix: string;
	dbPrefix: string;
	dbIdentity: string;
	recordKey: string;
	mlsDbKeyLabel: string;
	contentRootKeyLabel: string;
	cursorRegistryKey: string;
}> {
	const normalizedDid = did.trim();
	const didDigest = await sha256Hex(normalizedDid);
	const storagePrefix = `catbird_mls_${didDigest}${CLEAN_STORAGE_SUFFIX}`;
	const dbPrefix = `catbird-mls-${didDigest}${CLEAN_STORAGE_SUFFIX}`;
	const dbIdentity = `${dbPrefix}-app.db`;
	const recordKey = didKey(normalizedDid, 'init_record');
	const mlsDbKeyLabel = didKey(normalizedDid, 'mls_db_key');
	const contentRootKeyLabel = `${CONTENT_ROOT_PREFIX}${didDigest}${CLEAN_STORAGE_SUFFIX}`;
	const cursorRegistryKey = didKey(normalizedDid, 'cursor_registry');

	return {
		normalizedDid,
		didDigest,
		storagePrefix,
		dbPrefix,
		dbIdentity,
		recordKey,
		mlsDbKeyLabel,
		contentRootKeyLabel,
		cursorRegistryKey
	};
}

async function withMlsLock<T>(fn: () => Promise<T>): Promise<T> {
	if (typeof navigator === 'undefined' || !navigator.locks) {
		throw new Error(
			'Web Locks API is required for browser MLS storage coordination; fail closed without mutation'
		);
	}
	const lockName = `catbird_mls_lifecycle_lock${CLEAN_STORAGE_SUFFIX}`;
	return navigator.locks.request(lockName, { mode: 'exclusive' }, fn) as Promise<T>;
}

let _activeDid: string | null = null;
let _lastAttemptedDid: string | null = null;

export async function ensureMlsInitialized(did: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport) return;
	if (isTauri) return;
	const {
		normalizedDid,
		recordKey,
		mlsDbKeyLabel,
		contentRootKeyLabel,
		storagePrefix,
		dbPrefix,
		dbIdentity,
		didDigest
	} = await deriveDidStorageCoordinates(did);

	_lastAttemptedDid = normalizedDid;

	await withMlsLock(async () => {
		if (_activeDid === normalizedDid) return;
		const rawRecord = localGet(recordKey);
		let record: CleanStorageRecord | null = null;
		if (rawRecord !== null) {
			try {
				record = JSON.parse(rawRecord) as CleanStorageRecord;
			} catch {
				throw new Error(
					'Clean storage invalid initialization record format; explicit reset required'
				);
			}
		}

		if (record) {
			if (record.state === 'creating') {
				throw new Error(
					'Clean storage initialization incomplete (creating marker present); explicit reset required'
				);
			}
			if (record.state === 'complete') {
				if (
					record.generation !== CLEAN_STORAGE_GENERATION_TOKEN ||
					record.normalizedDid !== normalizedDid ||
					record.didDigest !== didDigest ||
					record.storagePrefix !== storagePrefix ||
					record.dbPrefix !== dbPrefix ||
					record.dbIdentity !== dbIdentity ||
					record.mlsDbKeyLabel !== mlsDbKeyLabel ||
					record.contentRootKeyLabel !== contentRootKeyLabel ||
					!isNonEmptyString(record.mlsDbKeyVerifier) ||
					!isNonEmptyString(record.contentRootKeyVerifier) ||
					!isNonEmptyString(record.creatorToken) ||
					typeof record.createdAt !== 'number'
				) {
					throw new Error('Clean storage record binding mismatch; explicit reset required');
				}
				const dbKey = localGet(record.mlsDbKeyLabel);
				if (!dbKey || !/^[0-9a-fA-F]{64}$/.test(dbKey)) {
					throw new Error(
						'Clean storage mixed state: complete record but missing or invalid key material; explicit reset required'
					);
				}
				const computedDbKeyVerifier = await sha256Hex(dbKey);
				if (computedDbKeyVerifier !== record.mlsDbKeyVerifier) {
					throw new Error(
						'Clean storage mixed state: database key verifier mismatch; explicit reset required'
					);
				}

				const contentRootB64 = localGet(record.contentRootKeyLabel);
				if (!contentRootB64) {
					throw new Error(
						'Clean storage mixed state: complete record but missing content root key; explicit reset required'
					);
				}
				let contentRootBytes: Uint8Array;
				try {
					contentRootBytes = Uint8Array.from(atob(contentRootB64), (c) => c.charCodeAt(0));
				} catch {
					throw new Error(
						'Clean storage corrupted content root key: fail closed without mutation'
					);
				}
				if (contentRootBytes.length !== 32) {
					throw new Error(`Invalid content root key length: ${contentRootBytes.length}`);
				}
				const computedCrVerifier = await sha256HexBytes(contentRootBytes);
				if (computedCrVerifier !== record.contentRootKeyVerifier) {
					throw new Error(
						'Clean storage mixed state: content root key verifier mismatch; explicit reset required'
					);
				}

				const w = getWorker();
				await w.init({
					baseUrl: NEST_URL,
					storagePrefix: record.storagePrefix,
					dbPrefix: record.dbPrefix,
					mlsDbKey: dbKey,
					initRecord: 'complete',
					actorDid: normalizedDid,
					boundDid: normalizedDid,
					record
				});

				await w.setContentRootKey(contentRootBytes);
				_activeDid = normalizedDid;
				return;
			}
			throw new Error(
				`Clean storage invalid initialization record state: ${String(record.state)}`
			);
		}

		// Record absent: verify no orphaned keys exist
		const existingDbKey = localGet(mlsDbKeyLabel);
		if (existingDbKey !== null) {
			throw new Error(
				'Clean storage mixed state: key material exists without initialization record; explicit reset required'
			);
		}
		const existingCrKey = localGet(contentRootKeyLabel);
		if (existingCrKey !== null) {
			throw new Error(
				'Clean storage mixed state: content root key exists without initialization record; explicit reset required'
			);
		}

		// Read-only preflight probe in worker BEFORE any localStorage/key mutation
		const w = getWorker();
		await w.probeFreshCreation(storagePrefix, dbPrefix);

		// Fresh first creation
		const creatorToken = crypto.randomUUID();

		const dbKeyBytes = new Uint8Array(32);
		crypto.getRandomValues(dbKeyBytes);
		const dbKey = Array.from(dbKeyBytes)
			.map((b) => b.toString(16).padStart(2, '0'))
			.join('');

		const contentRootBytes = new Uint8Array(32);
		crypto.getRandomValues(contentRootBytes);
		const contentRootB64 = btoa(String.fromCharCode(...contentRootBytes));

		const mlsDbKeyVerifier = await sha256Hex(dbKey);
		const contentRootKeyVerifier = await sha256HexBytes(contentRootBytes);

		const newRecord: CleanStorageRecord = {
			generation: CLEAN_STORAGE_GENERATION_TOKEN,
			normalizedDid,
			didDigest,
			storagePrefix,
			dbPrefix,
			dbIdentity,
			mlsDbKeyLabel,
			mlsDbKeyVerifier,
			contentRootKeyLabel,
			contentRootKeyVerifier,
			creatorToken,
			state: 'creating',
			createdAt: Date.now()
		};

		if (typeof window !== 'undefined') {
			localStorage.setItem(recordKey, JSON.stringify(newRecord));
			localStorage.setItem(mlsDbKeyLabel, dbKey);
			localStorage.setItem(contentRootKeyLabel, contentRootB64);
		}

		await w.init({
			baseUrl: NEST_URL,
			storagePrefix,
			dbPrefix,
			mlsDbKey: dbKey,
			initRecord: 'creating',
			creatorToken,
			actorDid: normalizedDid,
			boundDid: normalizedDid,
			record: newRecord
		});

		await w.setContentRootKey(contentRootBytes);

		newRecord.state = 'complete';
		newRecord.completedAt = Date.now();
		if (typeof window !== 'undefined') {
			localStorage.setItem(recordKey, JSON.stringify(newRecord));
		}

		_activeDid = normalizedDid;
	});
}

// ---------------------------------------------------------------------------
// Init
// ---------------------------------------------------------------------------

/** Initialize the WASM Worker with MLS config and verify clean storage. */
export async function initWasm(did?: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.initWasm) {
		return _devTransport.initWasm(did);
	}
	if (import.meta.env.DEV && _devTransport) return;
	if (isTauri) return;
	if (did) {
		await ensureMlsInitialized(did);
		return;
	}
	const saved = readBrowserAuth();
	if (saved?.did) {
		await ensureMlsInitialized(saved.did);
		return;
	}
	getWorker();
}

// ---------------------------------------------------------------------------
// Event listeners (Tauri IPC events on desktop, DEV event bus in dev mode)
// ---------------------------------------------------------------------------

export async function listenForEvent<T>(
	event: string,
	handler: (payload: T) => void
): Promise<() => void> {
	const cleanups: Array<() => void> = [];

	if (import.meta.env.DEV) {
		const wrapped = handler as DevEventHandler;
		let set = _devEventListeners.get(event);
		if (!set) {
			set = new Set();
			_devEventListeners.set(event, set);
		}
		set.add(wrapped);
		cleanups.push(() => {
			const listeners = _devEventListeners.get(event);
			listeners?.delete(wrapped);
			if (listeners && listeners.size === 0) {
				_devEventListeners.delete(event);
			}
		});
	}

	if (isTauri) {
		const { listen } = await import('@tauri-apps/api/event');
		const unlisten = await listen<T>(event, (e) => handler(e.payload));
		cleanups.push(unlisten);
	}

	return () => {
		for (const cleanup of cleanups) {
			cleanup();
		}
	};
}

// ---------------------------------------------------------------------------
// Browser session storage helpers (per-DID namespace isolation)
// ---------------------------------------------------------------------------

function persistBrowserAuth(did: string, sessionId: string): void {
	sessionStorage.setItem(SS_ACTIVE_DID, did);
	sessionStorage.setItem(didKey(did, 'session_id'), sessionId);
}

function readBrowserAuth(): { did: string; sessionId: string } | null {
	const did = sessionStorage.getItem(SS_ACTIVE_DID);
	if (!did) return null;
	const sessionId = sessionStorage.getItem(didKey(did, 'session_id'));
	if (!sessionId) return null;
	return { did, sessionId };
}

function clearBrowserAuth(): void {
	const did = sessionStorage.getItem(SS_ACTIVE_DID);
	if (did) {
		sessionStorage.removeItem(didKey(did, 'session_id'));
	}
	sessionStorage.removeItem(SS_ACTIVE_DID);
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

export async function startLogin(identifier: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.startLogin) {
		return _devTransport.startLogin(identifier);
	}
	if (isTauri) {
		return tauriInvoke('start_login', { identifier });
	}
	const { hostname, port } = window.location;
	let callbackBase: string;
	if (hostname === 'localhost' || hostname === '127.0.0.1') {
		callbackBase = `http://127.0.0.1:${port || '80'}`;
	} else {
		callbackBase = window.location.origin;
	}
	const redirectTo = `${callbackBase}/auth/callback/`;
	const loginUrl =
		`${NEST_URL}/auth/login` +
		`?identifier=${encodeURIComponent(identifier)}` +
		`&client=catmos` +
		`&redirect_to=${encodeURIComponent(redirectTo)}`;
	window.location.href = loginUrl;
}

export async function completeLogin(sessionId: string): Promise<AuthState> {
	if (import.meta.env.DEV && _devTransport?.completeLogin) {
		const state = await _devTransport.completeLogin(sessionId);
		setAuthoritativeActiveDid(state.did);
		return state;
	}
	if (isTauri) {
		const state = await tauriInvoke<AuthState>('complete_login', { sessionId });
		setAuthoritativeActiveDid(state.did);
		return state;
	}
	const resp = await fetch(`${NEST_URL}/auth/session`, {
		headers: { Authorization: `Bearer ${sessionId}` }
	});
	if (!resp.ok) throw new Error(`Failed to fetch session: ${resp.status}`);
	const info = await resp.json();
	const did: string = info.did;
	const handle: string = info.handle ?? did;

	await ensureMlsInitialized(did);

	const w = getWorker();
	await w.setAuth(did, sessionId);
	await w.setup();

	persistBrowserAuth(did, sessionId);
	replenishKeyPackages();
	startKeyPackageReplenishment();

	return { did, handle };
}

export async function setAuth(did: string, token: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.setAuth) {
		return _devTransport.setAuth(did, token);
	}
	if (isTauri) return;
	await ensureMlsInitialized(did);
	const w = getWorker();
	await w.setAuth(did, token);
	persistBrowserAuth(did, token);
}

export async function installBrowserSigner(params: {
	actorDid: string;
	deviceId: string;
	dpopJkt: string;
	publicKey: Uint8Array;
	key: CryptoKey;
	authGeneration?: number;
}): Promise<void> {
	if (isTauri) {
		throw new Error('browser signer is unsupported in Tauri runtime');
	}
	const w = getWorker();
	await w.setSignerBridge(
		params.actorDid,
		params.deviceId,
		params.dpopJkt,
		params.publicKey,
		params.key,
		params.authGeneration
	);
}

export async function prepareUnsignedRequest(
	operation: string,
	requestJson: string
): Promise<unknown> {
	if (isTauri) throw new Error('browser unsigned preparation is unsupported in Tauri runtime');
	return getWorker().prepareUnsignedRequest(operation, requestJson);
}

export async function prepareSignedRequest(
	operation: string,
	requestJson: string
): Promise<unknown> {
	if (isTauri) throw new Error('browser signed preparation is unsupported in Tauri runtime');
	return getWorker().prepareSignedRequest(operation, requestJson);
}

export async function submitPreparedRequest(
	prepared: PreparedGatewayRequest,
	expectedDid?: string
): Promise<GatewayResponse> {
	if (isTauri) {
		throw new Error('submitPreparedRequest is a browser transport; desktop routes via Rust');
	}
	const saved = readBrowserAuth();
	if (!saved) {
		throw new Error('Not authenticated');
	}
	if (expectedDid && saved.did !== expectedDid) {
		throw new Error('Session changed: prepared request actor DID does not match current session');
	}

	const url = `${NEST_URL}${prepared.path}`;
	const headers: Record<string, string> = {
		Authorization: `Bearer ${saved.sessionId}`,
		'atproto-proxy': 'did:web:chat.catbird.blue#atproto_mls'
	};
	if (prepared.body) {
		headers['Content-Type'] = 'application/json';
	}

	const resp = await fetch(url, {
		method: prepared.method,
		headers,
		body: prepared.body
	});

	const current = readBrowserAuth();
	if (!current || current.did !== saved.did || current.sessionId !== saved.sessionId) {
		throw new Error('Session changed during request execution');
	}

	const bodyText = await resp.text();
	const contentType = resp.headers.get('content-type');

	return {
		status: resp.status,
		contentType,
		body: bodyText
	};
}

export async function clearAuth(): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.clearAuth) {
		return _devTransport.clearAuth();
	}
	if (isTauri) return;
	await getWorker().clearAuth();
	clearBrowserAuth();
}

export async function tryRestoreSession(): Promise<AuthState | null> {
	if (import.meta.env.DEV && _devTransport?.tryRestoreSession) {
		const state = await _devTransport.tryRestoreSession();
		if (state?.did) {
			setAuthoritativeActiveDid(state.did);
		} else {
			clearAuthoritativeActiveDid();
		}
		return state;
	}
	if (isTauri) {
		const state = await tauriInvoke<AuthState | null>('try_restore_session');
		if (state?.did) {
			setAuthoritativeActiveDid(state.did);
		} else {
			clearAuthoritativeActiveDid();
		}
		return state;
	}
	const saved = readBrowserAuth();
	if (!saved) return null;
	const { sessionId } = saved;

	const resp = await fetch(`${NEST_URL}/auth/session`, {
		headers: { Authorization: `Bearer ${sessionId}` }
	});
	if (!resp.ok) {
		if (resp.status === 401 || resp.status === 403) {
			clearBrowserAuth();
			return null;
		}
		throw new Error(`Failed to restore session: ${resp.status}`);
	}
	const info = await resp.json();

	await ensureMlsInitialized(info.did);

	const w = getWorker();
	await w.setAuth(info.did, sessionId);
	await w.setup();

	replenishKeyPackages();
	startKeyPackageReplenishment();

	return { did: info.did, handle: info.handle ?? info.did };
}

export async function logout(): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.logout) {
		clearBrowserAuth();
		clearAuthoritativeActiveDid();
		return _devTransport.logout();
	}
	if (isTauri) {
		clearAuthoritativeActiveDid();
		return tauriInvoke('logout');
	}

	stopKeyPackageReplenishment();
	try {
		if (_worker) {
			await _worker.stopBackgroundTasks().catch(() => {});
			await _worker.clearAuth();
		}
	} finally {
		// clearBrowserAuth() looks the credential key up via SS_ACTIVE_DID, so the
		// credential must be cleared before the active DID is dropped.
		clearBrowserAuth();
		clearAuthoritativeActiveDid();
		terminateWorker();
		_activeDid = null;
	}
}

export async function resetCleanStorage(did?: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.resetCleanStorage) {
		return _devTransport.resetCleanStorage(did);
	}
	if (isTauri) return;

	const restartReplenishmentOnFailure = stopKeyPackageReplenishment();

	const targetDid =
		did ??
		_lastAttemptedDid ??
		_activeDid ??
		readBrowserAuth()?.did ??
		(typeof window !== 'undefined' ? sessionStorage.getItem(SS_ACTIVE_DID) : null);
	if (!targetDid) {
		terminateWorker();
		_activeDid = null;
		_lastAttemptedDid = null;
		return;
	}

	const {
		normalizedDid,
		recordKey,
		mlsDbKeyLabel,
		contentRootKeyLabel,
		storagePrefix,
		dbPrefix
	} = await deriveDidStorageCoordinates(targetDid);

	await withMlsLock(async () => {
		const w = getWorker();
		try {
			await w.resetCleanStorage({
				baseUrl: NEST_URL,
				storagePrefix,
				dbPrefix,
				boundDid: normalizedDid
			});
		} catch (error) {
			if (restartReplenishmentOnFailure) startKeyPackageReplenishment();
			throw error;
		}

		terminateWorker();
		_activeDid = null;
		_lastAttemptedDid = null;

		if (typeof window !== 'undefined') {
			localStorage.removeItem(contentRootKeyLabel);
			localStorage.removeItem(mlsDbKeyLabel);
			localStorage.removeItem(didKey(normalizedDid, 'session_id'));
			sessionStorage.removeItem(didKey(normalizedDid, 'session_id'));
			sessionStorage.removeItem(didKey(normalizedDid, 'mls_db_key'));

			clearAllCursorsForDid(normalizedDid);

			if (sessionStorage.getItem(SS_ACTIVE_DID) === normalizedDid) {
				sessionStorage.removeItem(SS_ACTIVE_DID);
			}

			// Remove initialization record marker LAST
			localStorage.removeItem(recordKey);
		}
	});
}

// ---------------------------------------------------------------------------
// Background tasks, deferred recovery & key package replenishment
// ---------------------------------------------------------------------------

let _replenishInterval: ReturnType<typeof setInterval> | null = null;

export async function replenishKeyPackages(): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.replenishKeyPackages) {
		return _devTransport.replenishKeyPackages();
	}
	if (import.meta.env.DEV && _devTransport) return;
	if (isTauri) return;
	const w = getWorker();
	try {
		await w.replenishKeyPackages();
	} catch (e) {
		console.warn('[catmos] key package replenishment failed:', e);
	}
}

function startKeyPackageReplenishment(): void {
	if (_replenishInterval) return;
	_replenishInterval = setInterval(() => {
		replenishKeyPackages();
	}, 5 * 60 * 1000);
}

function stopKeyPackageReplenishment(): boolean {
	if (!_replenishInterval) return false;
	clearInterval(_replenishInterval);
	_replenishInterval = null;
	return true;
}

/**
 * Run an on-demand deferred-recovery pass (e.g. on `visibilitychange === 'visible'`).
 */
export async function runDeferredRecovery(): Promise<unknown> {
	if (import.meta.env.DEV && _devTransport?.runDeferredRecovery) {
		return _devTransport.runDeferredRecovery();
	}
	if (import.meta.env.DEV && _devTransport) {
		return { touched: 0 };
	}
	if (isTauri) {
		return { touched: 0 };
	}
	if (!_worker) return { touched: 0 };
	return _worker.runDeferredRecovery();
}

/** Stop crate-owned background tasks in the browser worker (no-op in Tauri). */
export async function stopBackgroundTasks(): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.stopBackgroundTasks) {
		return _devTransport.stopBackgroundTasks();
	}
	if (isTauri) return;
	if (!_worker) return;
	await _worker.stopBackgroundTasks();
}

// ---------------------------------------------------------------------------
// Conversations
// ---------------------------------------------------------------------------

export async function getConversations(): Promise<Conversation[]> {
	if (import.meta.env.DEV && _devTransport?.getConversations) {
		return _devTransport.getConversations();
	}
	if (isTauri) {
		return tauriInvoke('get_conversations');
	}
	const w = getWorker();
	return w.listConversations() as Promise<Conversation[]>;
}

export async function createGroup(
	name: string,
	memberDids: string[],
	description?: string
): Promise<Conversation> {
	if (import.meta.env.DEV && _devTransport?.createGroup) {
		return _devTransport.createGroup(name, memberDids, description);
	}
	if (isTauri) {
		return tauriInvoke('create_group', { name, memberDids, description });
	}
	await replenishKeyPackages();
	const w = getWorker();
	const created = (await w.createConversation(name, memberDids)) as Conversation;
	const trimmedDesc = description?.trim();
	if (trimmedDesc && created?.id) {
		try {
			await w.updateGroupMetadata(created.id, name, trimmedDesc, null, null, null);
		} catch (err) {
			console.warn('[catmos] Failed to persist initial group description:', err);
		}
		return { ...created, description: created.description ?? trimmedDesc };
	}
	return created;
}

export async function subscribeConversation(
	conversationId: string,
	onMessage?: (msg: unknown) => void,
	onEvent?: (event: unknown) => void,
	onStatus?: (status: NormalizedWsStatus) => void,
	cursor?: string
): Promise<void> {
	const wrappedStatus = onStatus
		? (raw: unknown) => onStatus(normalizeWsStatus(raw))
		: undefined;

	if (import.meta.env.DEV && _devTransport) {
		_devSubCallbacks.set(conversationId, {
			onMessage,
			onEvent,
			onStatus: wrappedStatus
		});
		if (_devTransport.subscribeConversation) {
			return _devTransport.subscribeConversation(
				conversationId,
				onMessage,
				onEvent,
				wrappedStatus,
				cursor
			);
		}
		wrappedStatus?.({ type: 'connected' });
		return;
	}
	if (isTauri) {
		return tauriInvoke('subscribe_conversation', { conversationId, cursor });
	}
	const w = getWorker();
	await w.subscribe(
		conversationId,
		proxy(onMessage ?? (() => {})),
		proxy(onEvent ?? (() => {})),
		proxy(wrappedStatus ?? (() => {})),
		cursor
	);
}

export async function unsubscribeConversation(conversationId: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport) {
		_devSubCallbacks.delete(conversationId);
		if (_devTransport.unsubscribeConversation) {
			return _devTransport.unsubscribeConversation(conversationId);
		}
		return;
	}
	if (isTauri) {
		return tauriInvoke('unsubscribe_conversation', { conversationId });
	}
	if (!_worker) return;
	await _worker.unsubscribe(conversationId);
}

export async function subscribeAllEvents(): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.subscribeAllEvents) {
		return _devTransport.subscribeAllEvents();
	}
	if (import.meta.env.DEV && _devTransport) return;
	if (isTauri) {
		return tauriInvoke('subscribe_all_events');
	}
}

export async function unsubscribeAllEvents(): Promise<void> {
	if (import.meta.env.DEV && _devTransport) {
		_devSubCallbacks.clear();
		if (_devTransport.unsubscribeAllEvents) {
			return _devTransport.unsubscribeAllEvents();
		}
		return;
	}
	if (isTauri) {
		return tauriInvoke('unsubscribe_all_events');
	}
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

export async function sendMessage(conversationId: string, content: string): Promise<Message> {
	if (import.meta.env.DEV && _devTransport?.sendMessage) {
		return _devTransport.sendMessage(conversationId, content);
	}
	if (isTauri) {
		return tauriInvoke('send_message', { conversationId, content });
	}
	const w = getWorker();
	return w.sendMessage(conversationId, content) as Promise<Message>;
}

export async function sendImage(
	conversationId: string,
	content: string,
	data: Uint8Array,
	contentType: string,
	width: number,
	height: number,
	altText?: string
): Promise<Message> {
	if (import.meta.env.DEV && _devTransport?.sendImage) {
		return _devTransport.sendImage(
			conversationId,
			content,
			data,
			contentType,
			width,
			height,
			altText
		);
	}
	if (isTauri) {
		return tauriInvoke('send_image', {
			conversationId,
			content,
			data: Array.from(data),
			contentType,
			width,
			height,
			altText
		});
	}
	const w = getWorker();
	return w.sendImage(
		conversationId,
		content,
		data,
		contentType,
		width,
		height,
		altText
	) as Promise<Message>;
}

export async function getMessages(conversationId: string, before?: string): Promise<Message[]> {
	if (import.meta.env.DEV && _devTransport?.getMessages) {
		return _devTransport.getMessages(conversationId, before);
	}
	if (isTauri) {
		return tauriInvoke('get_messages', { conversationId, before });
	}
	const w = getWorker();
	return w.getMessages(conversationId, before) as Promise<Message[]>;
}

export async function getImageAttachment(image: ImageAttachment): Promise<string> {
	if (import.meta.env.DEV && _devTransport?.getImageAttachment) {
		return _devTransport.getImageAttachment(image);
	}
	if (image.localUrl) {
		return image.localUrl;
	}
	if (isTauri) {
		return tauriInvoke('get_image_attachment', {
			blobId: image.blobId,
			keyB64: image.keyB64,
			ivB64: image.ivB64,
			sha256: image.sha256,
			contentType: image.contentType
		});
	}
	const w = getWorker();
	return w.getImageAttachment(
		image.blobId,
		image.keyB64,
		image.ivB64,
		image.sha256,
		image.contentType
	) as Promise<string>;
}

export async function fetchNewMessages(conversationId: string): Promise<Message[]> {
	if (import.meta.env.DEV && _devTransport?.fetchNewMessages) {
		return _devTransport.fetchNewMessages(conversationId);
	}
	if (isTauri) {
		return tauriInvoke('fetch_new_messages', { conversationId });
	}
	const w = getWorker();
	return w.fetchNewMessages(conversationId) as Promise<Message[]>;
}

export async function sendReaction(
	conversationId: string,
	messageId: string,
	emoji: string,
	action: 'add' | 'remove'
): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.sendReaction) {
		return _devTransport.sendReaction(conversationId, messageId, emoji, action);
	}
	if (isTauri) {
		return tauriInvoke('send_reaction', { conversationId, messageId, emoji, action });
	}
	const w = getWorker();
	return w.sendReaction(conversationId, messageId, emoji, action) as Promise<void>;
}

export async function sendTyping(conversationId: string, isTyping: boolean): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.sendTyping) {
		return _devTransport.sendTyping(conversationId, isTyping);
	}
	if (isTauri) {
		return tauriInvoke('send_typing', { conversationId, isTyping });
	}
	const w = getWorker();
	return w.sendTyping(conversationId, isTyping) as Promise<void>;
}

export async function updateCursor(conversationId: string, cursor: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.updateCursor) {
		return _devTransport.updateCursor(conversationId, cursor);
	}
	if (isTauri) {
		return tauriInvoke('update_cursor', { conversationId, cursor });
	}
	const w = getWorker();
	return w.updateCursor(conversationId, cursor) as Promise<void>;
}

// ---------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------

export async function addGroupMembers(conversationId: string, memberDids: string[]): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.addGroupMembers) {
		return _devTransport.addGroupMembers(conversationId, memberDids);
	}
	if (isTauri) {
		return tauriInvoke('add_group_members', { conversationId, memberDids });
	}
	const w = getWorker();
	return w.addGroupMembers(conversationId, memberDids) as Promise<void>;
}

export async function getGroupMembers(conversationId: string): Promise<GroupMember[]> {
	if (import.meta.env.DEV && _devTransport?.getGroupMembers) {
		return _devTransport.getGroupMembers(conversationId);
	}
	if (isTauri) {
		return tauriInvoke('get_group_members', { conversationId });
	}
	const w = getWorker();
	return w.getMembers(conversationId) as Promise<GroupMember[]>;
}

export async function promoteMember(conversationId: string, targetDid: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.promoteMember) {
		return _devTransport.promoteMember(conversationId, targetDid);
	}
	if (isTauri) {
		return tauriInvoke('promote_member', { conversationId, targetDid });
	}
	const w = getWorker();
	return w.promoteMember(conversationId, targetDid) as Promise<void>;
}

export async function demoteMember(conversationId: string, targetDid: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.demoteMember) {
		return _devTransport.demoteMember(conversationId, targetDid);
	}
	if (isTauri) {
		return tauriInvoke('demote_member', { conversationId, targetDid });
	}
	const w = getWorker();
	return w.demoteMember(conversationId, targetDid) as Promise<void>;
}

export async function removeGroupMember(
	conversationId: string,
	targetDid: string
): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.removeGroupMember) {
		return _devTransport.removeGroupMember(conversationId, targetDid);
	}
	if (isTauri) {
		return tauriInvoke('remove_group_member', { conversationId, targetDid });
	}
	const w = getWorker();
	return w.removeParticipants(conversationId, targetDid) as Promise<void>;
}

// ---------------------------------------------------------------------------
// Profiles & Search
// ---------------------------------------------------------------------------

export async function getProfiles(dids: string[]): Promise<ProfileView[]> {
	if (import.meta.env.DEV && _devTransport?.getProfiles) {
		return _devTransport.getProfiles(dids);
	}
	if (isTauri) {
		return tauriInvoke('get_profiles', { dids });
	}
	const w = getWorker();
	return w.getProfiles(dids) as Promise<ProfileView[]>;
}

export async function searchUsers(query: string): Promise<SearchResult[]> {
	if (import.meta.env.DEV && _devTransport?.searchUsers) {
		return _devTransport.searchUsers(query);
	}
	if (isTauri) {
		return tauriInvoke('search_users', { query });
	}
	const w = getWorker();
	return w.searchUsers(query) as Promise<SearchResult[]>;
}

function extractPlainSearchText(raw: string): string {
	if (!raw) return '';
	const trimmed = raw.trim();
	if (trimmed.startsWith('{')) {
		try {
			const parsed = JSON.parse(trimmed) as { text?: unknown };
			if (typeof parsed.text === 'string') return parsed.text;
		} catch {
			// Not JSON
		}
	}
	return raw;
}

export async function searchMessages(query: string): Promise<SearchHit[]> {
	if (import.meta.env.DEV && _devTransport?.searchMessages) {
		return _devTransport.searchMessages(query);
	}
	if (isTauri) {
		return tauriInvoke('search_messages', { query });
	}
	const { get } = await import('svelte/store');
	const { messages } = await import('$lib/stores/messages');
	const { conversations } = await import('$lib/stores/conversations');
	const state = get(messages);
	const convoState = get(conversations);
	const lowerQuery = query.trim().toLowerCase();
	if (!lowerQuery) return [];
	const hits: SearchHit[] = [];

	for (const [conversationId, msgs] of state.byConversation) {
		const convo = convoState.items.find((c) => c.id === conversationId);
		const conversationName = convo?.displayName ?? conversationId;
		for (const msg of msgs) {
			const plainContent = extractPlainSearchText(msg.content);
			if (plainContent.toLowerCase().includes(lowerQuery)) {
				hits.push({
					messageId: msg.id,
					conversationId,
					conversationName,
					senderDid: msg.senderDid,
					content: plainContent,
					timestamp: msg.timestamp
				});
			}
		}
	}

	return hits.sort(
		(a, b) => new Date(b.timestamp).getTime() - new Date(a.timestamp).getTime()
	);
}

export async function checkOptInStatus(dids: string[]): Promise<OptInStatus[]> {
	if (import.meta.env.DEV && _devTransport?.checkOptInStatus) {
		return _devTransport.checkOptInStatus(dids);
	}
	if (isTauri) {
		return tauriInvoke('check_opt_in_status', { dids });
	}
	const w = getWorker();
	return w.checkOptInStatus(dids) as Promise<OptInStatus[]>;
}

// ---------------------------------------------------------------------------
// Group Metadata
// ---------------------------------------------------------------------------

export async function getGroupMetadata(
	conversationId: string
): Promise<GroupMetadataView | null> {
	if (import.meta.env.DEV && _devTransport?.getGroupMetadata) {
		return _devTransport.getGroupMetadata(conversationId);
	}
	if (isTauri) {
		return tauriInvoke('get_group_metadata', { conversationId });
	}
	const w = getWorker();
	const result = await w.getGroupMetadata(conversationId);
	if (!result) return null;
	const parsed = typeof result === 'string' ? JSON.parse(result) : result;
	if (parsed && typeof parsed === 'object') {
		return {
			name: parsed.title ?? parsed.name,
			description: parsed.description,
			avatarHash: parsed.avatarBytesBase64 ?? parsed.avatarHash
		} as GroupMetadataView;
	}
	return parsed;
}

export async function bootstrapGroupMetadata(
	groupIdHex: string
): Promise<BootstrappedGroupMetadata | null> {
	if (import.meta.env.DEV && _devTransport?.bootstrapGroupMetadata) {
		return _devTransport.bootstrapGroupMetadata(groupIdHex);
	}
	if (isTauri) {
		return null;
	}
	const w = getWorker();
	return (await w.bootstrapGroupMetadata(groupIdHex)) as BootstrappedGroupMetadata | null;
}

export async function republishMetadataAfterReset(
	newGroupIdHex: string,
	resetGeneration?: number,
	conversationId?: string
): Promise<unknown> {
	if (import.meta.env.DEV && _devTransport?.republishMetadataAfterReset) {
		return _devTransport.republishMetadataAfterReset(
			newGroupIdHex,
			resetGeneration,
			conversationId
		);
	}
	if (isTauri) {
		if (!conversationId) return null;
		return tauriInvoke('republish_group_metadata', {
			conversationId,
			newGroupId: newGroupIdHex,
			resetGeneration: resetGeneration ?? 0
		});
	}
	const w = getWorker();
	return w.republishMetadataAfterReset(newGroupIdHex, resetGeneration);
}

export async function leaveConversation(conversationId: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.leaveConversation) {
		return _devTransport.leaveConversation(conversationId);
	}
	if (isTauri) {
		return tauriInvoke('leave_conversation', { conversationId });
	}
	const w = getWorker();
	return w.leaveConversation(conversationId) as Promise<void>;
}

export async function updateGroupMetadata(
	conversationId: string,
	name?: string,
	description?: string,
	avatarHash?: string,
	avatarBlobLocator?: string,
	avatarContentType?: string,
	avatarBytes?: Uint8Array
): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.updateGroupMetadata) {
		return _devTransport.updateGroupMetadata(
			conversationId,
			name,
			description,
			avatarHash,
			avatarBlobLocator,
			avatarContentType,
			avatarBytes
		);
	}
	if (isTauri) {
		void avatarHash;
		void avatarBytes;
		return tauriInvoke('update_group_metadata', {
			conversationId,
			name,
			description,
			avatarBlobLocator: avatarBlobLocator ?? null,
			avatarContentType: avatarContentType ?? null
		});
	}
	const w = getWorker();
	const effectiveLocator = avatarBlobLocator ?? avatarHash ?? null;
	await w.updateGroupMetadata(
		conversationId,
		name ?? null,
		description ?? null,
		effectiveLocator,
		avatarContentType ?? null,
		avatarBytes ?? null
	);
}

// ---------------------------------------------------------------------------
// Group Reset
// ---------------------------------------------------------------------------

export async function resetGroup(
	conversationId: string,
	reason?: string
): Promise<Record<string, unknown>> {
	if (import.meta.env.DEV && _devTransport?.resetGroup) {
		return _devTransport.resetGroup(conversationId, reason);
	}
	if (isTauri) {
		return tauriInvoke('reset_group', { conversationId, reason });
	}
	const saved = readBrowserAuth();
	if (!saved) throw new Error('Not authenticated');

	const w = getWorker();
	const hasSigner = await w.hasSignerBridge().catch(() => false);
	if (!hasSigner) {
		throw new Error(
			'Group reset requires an active browser signer, which is not available in this browser build.'
		);
	}

	const requestJson = JSON.stringify({
		convoId: conversationId,
		reason: reason ?? undefined
	});
	const prepared = (await prepareSignedRequest(
		'requestReset',
		requestJson
	)) as PreparedGatewayRequest;
	const resp = await submitPreparedRequest(prepared, saved.did);
	if (resp.status < 200 || resp.status >= 300) {
		throw new Error(`Reset group failed: ${resp.status} ${resp.body}`);
	}
	return resp.body ? JSON.parse(resp.body) : {};
}

// ---------------------------------------------------------------------------
// Spam Reporting
// ---------------------------------------------------------------------------

export async function reportSpam(
	conversationId: string,
	reportedDid: string,
	reason?: string
): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.reportSpam) {
		return _devTransport.reportSpam(conversationId, reportedDid, reason);
	}
	if (isTauri) {
		return tauriInvoke('report_spam', { conversationId, reportedDid, reason });
	}
	const saved = readBrowserAuth();
	if (!saved) throw new Error('Not authenticated');
	const body: Record<string, string> = { convoId: conversationId, reportedDid };
	if (reason) body.reason = reason;
	const resp = await fetch(`${NEST_URL}/xrpc/blue.catbird.chat.reportSpam`, {
		method: 'POST',
		headers: {
			'Content-Type': 'application/json',
			Authorization: `Bearer ${saved.sessionId}`,
			'atproto-proxy': 'did:web:chat.catbird.blue#atproto_mls'
		},
		body: JSON.stringify(body)
	});
	if (!resp.ok) {
		const text = await resp.text();
		throw new Error(`Report spam failed: ${resp.status} ${text}`);
	}
}

// ---------------------------------------------------------------------------
// Blocks (app.bsky.graph.block)
// ---------------------------------------------------------------------------

export async function createBlock(targetDid: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.createBlock) {
		return _devTransport.createBlock(targetDid);
	}
	if (isTauri) {
		await tauriInvoke<string>('create_block', { subjectDid: targetDid });
		return;
	}
	const saved = readBrowserAuth();
	if (!saved) throw new Error('Not authenticated');
	const body = {
		repo: saved.did,
		collection: 'app.bsky.graph.block',
		record: {
			$type: 'app.bsky.graph.block',
			subject: targetDid,
			createdAt: new Date().toISOString()
		}
	};
	const resp = await fetch(`${NEST_URL}/xrpc/com.atproto.repo.createRecord`, {
		method: 'POST',
		headers: {
			'Content-Type': 'application/json',
			Authorization: `Bearer ${saved.sessionId}`
		},
		body: JSON.stringify(body)
	});
	if (!resp.ok) {
		const text = await resp.text();
		throw new Error(`createBlock failed: ${resp.status} ${text}`);
	}
}

export async function listOwnBlocks(): Promise<Set<string>> {
	if (import.meta.env.DEV && _devTransport?.listOwnBlocks) {
		return _devTransport.listOwnBlocks();
	}
	const blocked = new Set<string>();
	if (isTauri) {
		const dids = await tauriInvoke<string[]>('list_own_blocks');
		for (const d of dids) blocked.add(d);
		return blocked;
	}
	const saved = readBrowserAuth();
	if (!saved) return blocked;

	let cursor: string | undefined;
	for (let page = 0; page < 1000; page++) {
		const params = new URLSearchParams({
			repo: saved.did,
			collection: 'app.bsky.graph.block',
			limit: '100'
		});
		if (cursor) params.set('cursor', cursor);
		const resp = await fetch(
			`${NEST_URL}/xrpc/com.atproto.repo.listRecords?${params.toString()}`,
			{ headers: { Authorization: `Bearer ${saved.sessionId}` } }
		);
		if (!resp.ok) {
			const text = await resp.text();
			throw new Error(`listOwnBlocks failed: ${resp.status} ${text}`);
		}
		const data = (await resp.json()) as {
			records?: Array<{ value?: { subject?: string } }>;
			cursor?: string;
		};
		for (const rec of data.records ?? []) {
			const subj = rec.value?.subject;
			if (typeof subj === 'string') blocked.add(subj);
		}
		if (!data.cursor || (data.records?.length ?? 0) === 0) break;
		cursor = data.cursor;
	}
	return blocked;
}

// ---------------------------------------------------------------------------
// Voice Messages
// ---------------------------------------------------------------------------

/** Check whether the active runtime supports sending encrypted voice messages. */
export async function isVoiceSupported(): Promise<boolean> {
	if (import.meta.env.DEV && _devTransport) {
		if (_devTransport.isVoiceSupported) {
			return _devTransport.isVoiceSupported();
		}
		return Boolean(_devTransport.sendVoice);
	}
	if (isTauri) {
		// Tauri desktop voice IPC commands are not yet registered in src-tauri/src/lib.rs.
		return false;
	}
	try {
		return await getWorker().hasVoiceSupport();
	} catch {
		return false;
	}
}

export async function catbird_mls_prepare_voice(pcmPath: string, sampleRate: number): Promise<unknown> {
	if (isTauri) {
		return tauriInvoke('prepare_voice_message', { pcmPath, sampleRate });
	}
	const w = getWorker();
	return w.prepareVoice(pcmPath, sampleRate);
}

export async function catbird_mls_decode_opus(opusData: Uint8Array): Promise<Uint8Array> {
	if (isTauri) {
		return tauriInvoke('decode_opus_to_pcm', { opusData: Array.from(opusData) });
	}
	const w = getWorker();
	return w.decodeOpus(opusData) as Promise<Uint8Array>;
}

export async function sendVoice(
	conversationId: string,
	audioData: Uint8Array,
	contentType: string,
	durationMs: number,
	waveform: number[],
	transcript?: string
): Promise<Message> {
	if (import.meta.env.DEV && _devTransport?.sendVoice) {
		return _devTransport.sendVoice(
			conversationId,
			audioData,
			contentType,
			durationMs,
			waveform,
			transcript
		);
	}
	if (isTauri) {
		return tauriInvoke('send_voice', {
			conversationId,
			audioData: Array.from(audioData),
			contentType,
			durationMs,
			waveform,
			transcript
		});
	}
	const w = getWorker();
	return w.sendVoice(
		conversationId,
		audioData,
		contentType,
		durationMs,
		waveform,
		transcript
	) as Promise<Message>;
}

export async function fetchAndDecryptBlob(
	blobId: string,
	key: Uint8Array,
	iv: Uint8Array,
	sha256: string
): Promise<Uint8Array> {
	if (import.meta.env.DEV && _devTransport?.fetchAndDecryptBlob) {
		return _devTransport.fetchAndDecryptBlob(blobId, key, iv, sha256);
	}
	if (isTauri) {
		return tauriInvoke('fetch_and_decrypt_blob', {
			blobId,
			key: Array.from(key),
			iv: Array.from(iv),
			sha256
		});
	}
	const w = getWorker();
	return w.fetchAndDecryptBlob(blobId, key, iv, sha256) as Promise<Uint8Array>;
}

// ---------------------------------------------------------------------------
// Layer 3 quarantine
// ---------------------------------------------------------------------------

export async function getQuarantineState(
	conversationId: string
): Promise<QuarantineState | null> {
	if (import.meta.env.DEV && _devTransport?.getQuarantineState) {
		return _devTransport.getQuarantineState(conversationId);
	}
	if (isTauri) {
		return tauriInvoke('get_quarantine_state', { conversationId });
	}
	return null;
}

export async function confirmManualReset(conversationId: string): Promise<void> {
	if (import.meta.env.DEV && _devTransport?.confirmManualReset) {
		return _devTransport.confirmManualReset(conversationId);
	}
	if (isTauri) {
		return tauriInvoke('confirm_manual_reset', { conversationId });
	}
	throw new Error('Manual reset confirmation is not yet available in browser builds.');
}
