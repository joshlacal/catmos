/**
 * catmos WASM bridge — Unified API surface for Tauri desktop and browser WASM.
 *
 * Detects runtime environment via `__TAURI_INTERNALS__` on window.
 * - Tauri desktop: routes calls through `@tauri-apps/api/core` invoke()
 * - Browser: routes calls through a Web Worker (comlink) so that WASM gets
 *   OPFS Synchronous Access Handle for MLS SQLite crypto.
 *
 * Session credentials (did, token) and MLS DB key all live in sessionStorage
 * on the main thread (cleared on tab close to limit XSS exposure).
 * Credential keys are namespaced by DID to prevent data leakage when multiple
 * users log in on the same browser. The Worker receives them via explicit
 * setAuth / init calls.
 */

// Re-export all types from tauri.ts (canonical type definitions)
export type {
	Conversation,
	Message,
	ImageAttachment,
	AudioAttachment,
	PreparedImageUpload,
	ReactionEvent,
	ReplyReference,
	TypingEvent,
	GroupResetEvent,
	AuthState,
	GroupMember,
	ProfileView,
	SearchResult,
	SearchHit,
	OptInStatus,
	GroupMetadataView,
	QuarantineReasonTag,
	QuarantineExitTag,
	QuarantineEnteredEvent,
	QuarantineClearedEvent,
	QuarantineState,
	InviteLinkMode,
	ParsedInviteLink,
	CreateInviteLinkInput,
	InviteLinkInfo,
	InviteLinkPreviewInfo,
	RedeemInviteLinkOutcome,
	JoinRequestInfo,
	OwnJoinRequestInfo,
	RedeemInviteLinkResult,
	ResolveJoinRequestResult,
	InviteLinksUpdatedEvent,
	JoinRequestsUpdatedEvent
} from './tauri.ts';
import { createReplenishGate } from './key-package-replenish.ts';
import {
	buildPartridgeEpochRoot,
	bytesEqual,
	clearPendingQrHandoff,
	consumePendingQrHandoffForDid,
	doesDeviceMatchRequestedJkt,
	isBackupUnlockedForHandoff,
	isCompletePartridgeAppHandoff,
	isPendingApprovalDevice,
	normalizePublicKeyBytes,
	verifyIssuedSiblingLeafApprovalCert,
	type QrApprovalTargetDevice
} from './qr-handoff.ts';

import type {
	Conversation,
	Message,
	ReplyReference,
	AuthState,
	GroupMember,
	ProfileView,
	SearchResult,
	SearchHit,
	OptInStatus,
	GroupMetadataView,
	ParsedInviteLink,
	CreateInviteLinkInput,
	InviteLinkInfo,
	InviteLinkPreviewInfo,
	JoinRequestInfo,
	OwnJoinRequestInfo,
	RedeemInviteLinkResult,
	ResolveJoinRequestResult,
	InviteLinksUpdatedEvent,
	JoinRequestsUpdatedEvent,
	ImageAttachment,
	AudioAttachment,
	SendImageIpcMeta,
	SendVoiceIpcMeta
} from './tauri.ts';

import { wrap, proxy, transfer, type Remote } from 'comlink';
import { writable, type Readable } from 'svelte/store';
import type { BrowserOAuthConfig, WorkerApi } from './mls-worker.ts';
import {
	isSameAccountDid,
	normalizeAccountDid,
	stripDidFragment,
	tryNormalizeAccountDid
} from './did.ts';
import { mediaCache } from './media-cache.ts';
import {
	accountDidHashHex,
	deleteAccountKeyStoreEntries,
	loadOrCreateDbKeyHex,
	loadOrCreateWrappedSecretBytes,
	purgeBrowserOAuthIdb
} from './webcrypto-keystore.ts';
import {
	decodeBase64Bytes,
	encodeBase64Bytes,
	isSafeAttachmentBlobId,
	MAX_IMAGE_ATTACHMENT_BYTES,
	MAX_WAVEFORM_SEND_SAMPLES,
	normalizeWaveform,
	sanitizeAudioMime,
	sanitizeRasterImageMime
} from './message-embed.ts';
import {
	assertCanRevokeLabyrinthDevice,
	CHAT_DATA_GENERATION,
	clearChatDataGenerationForDid,
	evaluateSpacesGateForUi,
	getChatDataGenerationForDid,
	isUnsupportedDataGenerationError,
	REQUIRED_LABYRINTH_OAUTH_SCOPES,
	isMlsOptedInForDid,
	setChatDataGenerationForDid,
	setMlsOptedInForDid
} from './labyrinth-ui.ts';
import {
	chatUsable,
	getChatEnrollment,
	getEnrollmentEpoch,
	resetChatEnrollment,
	setChatEnrollment,
	type ChatEnrollment
} from './stores/enrollment.ts';
import {
	hasLocalStateResetNotice,
	setLocalStateResetNotice,
	setWelcomeDone
} from './onboarding.ts';
import { presentOnboardingError } from './error-presenter.ts';
import { registerWasmErrorTransferHandler } from './wasm-error.ts';
import { humanizeWasmError, isWasmTrap } from './wasm-recovery.ts';
import { isScopeRefusal, SCOPE_REFUSAL_MESSAGE } from './scope-refusal.ts';
import { requestStoragePersistence } from './storage-persistence.ts';

registerWasmErrorTransferHandler();
import {
	hasWorkerMethod,
	resolveRuntimeCapabilities,
	type RuntimeCapabilities
} from './capabilities.ts';
import {
	defaultChannelNotificationMode,
	normalizeChannelNotificationMode,
	requestAtgrpJoin as requestAtgrpJoinToken,
	requestWorkspaceAdmissionToken,
	type CategoryRecordDto,
	type ChannelArchiveFlushReport,
	type ChannelArchiveIndexerConfig,
	type ChannelAuthOutageState,
	type ChannelD1QuarantineRecord,
	type ChannelDelegationLeaseRecord,
	type ChannelEraStateDto,
	type ChannelHistoryVisibilityDto,
	type ChannelNotificationMode,
	type ChannelReconciliationOutcome,
	type ChannelRecordDto,
	type ChannelRosterLeaf,
	type ChannelScrollbackPage,
	type ChannelVerificationProgress,
	type CreateChannelInput,
	type CreateWorkspaceInput,
	type EnableChannelsInput,
	type JoinChannelInput,
	type JoinChannelOd1cInput,
	type JoinedGroupWithoutChannels,
	type MlsSessionRouting,
	type PaginatedRosterPage,
	type PartridgeV2GoldenVectorReport,
	type PostPolicyRejectionRecord,
	type SessionIdentityContext,
	type SetWorkspaceBindingResult,
	type UpdateChannelCategoryInput,
	type VerifiedChannelArchiveMessage,
	type WorkspaceAdmissionOutput,
	type WorkspaceBinding,
	type WorkspaceBindingStatus,
	type WorkspaceDiscoveryResult,
	type WorkspaceDriftReport,
	type WorkspaceJoinRequestOutput,
	type WorkspaceSnapshotDto,
	type WorkspaceSummary
} from './workspaces.ts';

export type {
	CategoryRecordDto,
	ChannelArchiveFlushReport,
	ChannelArchiveIndexerConfig,
	ChannelAuthOutageState,
	ChannelD1QuarantineRecord,
	ChannelDelegationLeaseRecord,
	ChannelEraStateDto,
	ChannelHistoryVisibilityDto,
	ChannelNotificationMode,
	ChannelReconciliationOutcome,
	ChannelRecordDto,
	ChannelRosterLeaf,
	ChannelScrollbackPage,
	ChannelVerificationProgress,
	CreateChannelInput,
	CreateWorkspaceInput,
	EnableChannelsInput,
	JoinChannelInput,
	JoinChannelOd1cInput,
	PaginatedRosterPage,
	PartridgeV2GoldenVectorReport,
	JoinedGroupWithoutChannels,
	MlsSessionRouting,
	PostPolicyRejectionRecord,
	SessionIdentityContext,
	SetWorkspaceBindingResult,
	UpdateChannelCategoryInput,
	VerifiedChannelArchiveMessage,
	WorkspaceAdmissionOutput,
	WorkspaceBinding,
	WorkspaceBindingStatus,
	WorkspaceDiscoveryResult,
	WorkspaceDriftReport,
	WorkspaceSnapshotDto,
	WorkspaceSummary
};

export { resolveRuntimeCapabilities, type RuntimeCapabilities };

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
 * Evaluated once at module load — safe because SSR is disabled (`ssr = false`).
 */
export const isTauri: boolean = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

let _workerRoleManagementSupported = false;
let _workerImageRepliesSupported = false;
let _workerRecoveryAttentionAcknowledgementSupported = false;

function computeRuntimeCapabilities(): RuntimeCapabilities {
	return resolveRuntimeCapabilities({
		isTauri,
		worker: _worker,
		hasRoleManagementExport: _workerRoleManagementSupported,
		hasImageRepliesSupport: _workerImageRepliesSupported,
		hasRecoveryAttentionAcknowledgementSupport: _workerRecoveryAttentionAcknowledgementSupported
	});
}

function runtimeCapabilitiesEqual(a: RuntimeCapabilities, b: RuntimeCapabilities): boolean {
	return (
		a.roleManagement === b.roleManagement &&
		a.encryptionReset === b.encryptionReset &&
		a.manualQuarantineReset === b.manualQuarantineReset &&
		a.inviteLinks === b.inviteLinks &&
		a.imageReplies === b.imageReplies &&
		a.recoveryAttentionAcknowledgement === b.recoveryAttentionAcknowledgement
	);
}

let _runtimeCapabilitiesSnapshot: RuntimeCapabilities = resolveRuntimeCapabilities({
	isTauri,
	worker: null,
	hasRoleManagementExport: _workerRoleManagementSupported,
	hasImageRepliesSupport: _workerImageRepliesSupported,
	hasRecoveryAttentionAcknowledgementSupport: _workerRecoveryAttentionAcknowledgementSupported
});
const _runtimeCapabilitiesStore = writable<RuntimeCapabilities>(_runtimeCapabilitiesSnapshot);

/**
 * Reactive store of runtime capabilities. Updates whenever the browser worker
 * is created, opened, replaced, or terminated.
 */
export const runtimeCapabilities: Readable<RuntimeCapabilities> = {
	subscribe: _runtimeCapabilitiesStore.subscribe
};

function syncRuntimeCapabilities(): void {
	const next = computeRuntimeCapabilities();
	if (!runtimeCapabilitiesEqual(_runtimeCapabilitiesSnapshot, next)) {
		_runtimeCapabilitiesSnapshot = next;
		_runtimeCapabilitiesStore.set(next);
	}
}

/**
 * Return the typed runtime capability manifest for the active environment
 * (Tauri desktop vs. browser WASM / mock worker).
 */
export function getRuntimeCapabilities(): RuntimeCapabilities {
	const next = computeRuntimeCapabilities();
	if (!runtimeCapabilitiesEqual(_runtimeCapabilitiesSnapshot, next)) {
		_runtimeCapabilitiesSnapshot = next;
		_runtimeCapabilitiesStore.set(next);
	}
	return next;
}

// ---------------------------------------------------------------------------
// Backend loaders (lazy, cached)
// ---------------------------------------------------------------------------

type TauriInvokeArgs = Record<string, unknown> | ArrayBuffer | Uint8Array;
interface TauriInvokeOptions {
	headers: HeadersInit;
}

/** Lazily import Tauri invoke — only pulled in when running in Tauri. */
async function tauriInvoke<T>(
	cmd: string,
	args?: TauriInvokeArgs,
	options?: TauriInvokeOptions
): Promise<T> {
	const { invoke } = await import('@tauri-apps/api/core');
	return invoke<T>(cmd, args, options);
}

function encodeIpcMetaHeader(meta: object): string {
	return encodeBase64Bytes(new TextEncoder().encode(JSON.stringify(meta)));
}

function toTransferableBytes(bytes: Uint8Array): Uint8Array {
	if (
		bytes.byteOffset === 0 &&
		bytes.byteLength === bytes.buffer.byteLength &&
		bytes.buffer instanceof ArrayBuffer
	) {
		return bytes;
	}
	return bytes.slice();
}

// ---------------------------------------------------------------------------
// Worker singleton (browser mode)
// ---------------------------------------------------------------------------

let _worker: Remote<WorkerApi> | null = null;
let _rawWorker: { terminate(): void } | null = null;
let _workerDid: string | null = null;
let _wasmReady: Promise<void> | null = null;
let _workerFactory:
	(() => { worker: Remote<WorkerApi>; rawWorker?: { terminate(): void } }) | null = null;

/** Test-only hook allowing Node lifecycle tests to supply a Worker harness. */
export function __setWorkerFactoryForTests(
	factory: (() => { worker: Remote<WorkerApi>; rawWorker?: { terminate(): void } }) | null
): void {
	_activeSubscriptions.clear();
	terminateWorkerInstance();
	_workerFactory = factory;
}

/** Test-only hook returning the active worker DID and readiness state. */
export function __getWorkerStateForTests(): {
	hasWorker: boolean;
	workerDid: string | null;
	hasWasmReady: boolean;
} {
	return {
		hasWorker: _worker !== null,
		workerDid: _workerDid,
		hasWasmReady: _wasmReady !== null
	};
}

function terminateWorkerInstance(): void {
	_lastWarmSendAuthMs = 0;
	_restoreAuthOnNextOpen = false;
	_lastClientOpenResetLocalState = false;
	_openUnifiedClientDid = null;
	_openUnifiedClientWorker = null;
	_openUnifiedClientPromise = null;
	_subscriptionsWorker = null;
	_platformChangeObserverGeneration += 1;
	_platformChangeObserverWorker = null;
	_platformChangeUnsupportedWorker = null;
	_platformChangeObservationStatus = 'unknown';
	if (_rawWorker) {
		try {
			_rawWorker.terminate();
		} catch (e) {
			console.warn('[catmos] Worker termination notice:', e);
		}
		_rawWorker = null;
	}
	_worker = null;
	_workerDid = null;
	_wasmReady = null;
	_workerRoleManagementSupported = false;
	_workerImageRepliesSupported = false;
	_workerRecoveryAttentionAcknowledgementSupported = false;
	syncRuntimeCapabilities();
	cancelDeviceRecordRetry();
}

/**
 * Set after a wasm trap or generation-mismatch teardown replaced the worker: the replacement
 * worker has no OAuth session loaded, so the next worker auth/open call restores it first
 * (a page reload does the same via `tryRestoreSession`).
 */
let _restoreAuthOnNextOpen = false;

/** Set when the most recent `openUnifiedClient` automatically wiped a pre-cutover OPFS DB. */
let _lastClientOpenResetLocalState = false;

/** Set when an auto-reset opened a blank DB under the old device ID and cleanup has not finished yet. */
let _pendingGenerationResetDid: string | null = null;

/** Fast-path cache for the currently open unified browser client on `_worker`. */
let _openUnifiedClientDid: string | null = null;
let _openUnifiedClientWorker: Remote<WorkerApi> | null = null;
let _openUnifiedClientPromise: {
	did: string;
	worker: Remote<WorkerApi> | null;
	promise: Promise<Remote<WorkerApi>>;
} | null = null;

interface ActiveConversationSubscription {
	onMessage?: (msg: unknown) => void;
	onEvent?: (event: unknown) => void;
	onStatus?: (status: unknown) => void;
	cursor?: string;
}

/** Active browser conversation subscriptions preserved across worker trap restarts. */
const _activeSubscriptions = new Map<string, ActiveConversationSubscription>();
let _subscriptionsWorker: Remote<WorkerApi> | null = null;

export type PlatformChangeObservationStatus = 'tauri' | 'unknown' | 'attached' | 'unsupported';

/** Browser-mode event bus listeners registered via `listenForEvent`. */
const _browserEventListeners = new Map<string, Set<(payload: unknown) => void>>();
let _platformChangeObserverWorker: Remote<WorkerApi> | null = null;
let _platformChangeUnsupportedWorker: Remote<WorkerApi> | null = null;
let _platformChangeObservationStatus: PlatformChangeObservationStatus = 'unknown';
let _platformChangeObserverGeneration = 0;

function bindSubscriptionCallback<T>(
	w: Remote<WorkerApi>,
	conversationId: string,
	entry: ActiveConversationSubscription,
	callback?: (value: T) => void
): (value: T) => void {
	if (!callback) return () => {};
	return (value: T) => {
		if (_worker !== w || _activeSubscriptions.get(conversationId) !== entry) {
			return;
		}
		callback(value);
	};
}

export function getPlatformChangeObservationStatus(): PlatformChangeObservationStatus {
	if (isTauri) return 'tauri';
	return _platformChangeObservationStatus;
}

function dispatchBrowserEvent(event: string, payload: unknown): void {
	const listeners = _browserEventListeners.get(event);
	if (!listeners || listeners.size === 0) return;
	for (const listener of Array.from(listeners)) {
		try {
			listener(payload);
		} catch (err) {
			console.warn(`[catmos] Browser event listener for ${event} failed:`, err);
		}
	}
}

async function ensurePlatformChangeObserverAttached(w: Remote<WorkerApi>): Promise<void> {
	const listeners = _browserEventListeners.get('mls://platform-change');
	if (
		!listeners ||
		listeners.size === 0 ||
		_worker !== w ||
		_platformChangeObserverWorker === w ||
		_platformChangeUnsupportedWorker === w
	) {
		return;
	}
	if (typeof w.setPlatformChangeObserver !== 'function') {
		_platformChangeObserverWorker = null;
		_platformChangeUnsupportedWorker = w;
		_platformChangeObservationStatus = 'unsupported';
		console.warn(
			'[catmos] Browser worker does not expose setPlatformChangeObserver; live mls://platform-change events are unavailable.'
		);
		return;
	}
	const generation = ++_platformChangeObserverGeneration;
	_platformChangeObserverWorker = w;
	try {
		const result = await w.setPlatformChangeObserver(
			proxy((payload: unknown) => {
				if (
					_worker !== w ||
					_platformChangeObserverWorker !== w ||
					_platformChangeObserverGeneration !== generation
				) {
					return;
				}
				dispatchBrowserEvent('mls://platform-change', payload);
			})
		);
		if (
			_worker !== w ||
			_platformChangeObserverWorker !== w ||
			_platformChangeObserverGeneration !== generation
		) {
			return;
		}
		const supported =
			result && typeof result === 'object' && 'supported' in result
				? Boolean((result as { supported?: unknown }).supported)
				: true;
		if (!supported) {
			_platformChangeObserverWorker = null;
			_platformChangeUnsupportedWorker = w;
			_platformChangeObservationStatus = 'unsupported';
			console.warn(
				'[catmos] Pinned browser WASM package does not expose WasmMlsClient.setPlatformChangeObserver; live mls://platform-change events are unavailable.'
			);
			return;
		}
		_platformChangeUnsupportedWorker = null;
		_platformChangeObservationStatus = 'attached';
	} catch (err) {
		const isCurrent =
			_worker === w &&
			_platformChangeObserverWorker === w &&
			_platformChangeObserverGeneration === generation;
		if (isCurrent) {
			_platformChangeObserverWorker = null;
		}
		if (isCurrent && resetWorkerAfterWasmTrap(err)) {
			throw err;
		}
		if (isCurrent) {
			console.warn('[catmos] Failed to attach worker platform-change observer:', err);
		}
	}
}

async function restoreActiveSubscriptions(w: Remote<WorkerApi>): Promise<void> {
	if (_activeSubscriptions.size === 0 || _subscriptionsWorker === w) return;
	_subscriptionsWorker = w;
	for (const [conversationId, sub] of Array.from(_activeSubscriptions.entries())) {
		if (_worker !== w || _activeSubscriptions.get(conversationId) !== sub) return;
		try {
			await w.subscribe(
				conversationId,
				proxy(bindSubscriptionCallback(w, conversationId, sub, sub.onMessage)),
				proxy(bindSubscriptionCallback(w, conversationId, sub, sub.onEvent)),
				proxy(bindSubscriptionCallback(w, conversationId, sub, sub.onStatus)),
				sub.cursor
			);
		} catch (err) {
			if (resetWorkerAfterWasmTrap(err)) {
				throw err;
			}
			console.warn(
				`[catmos] Failed to re-establish subscription for conversation ${conversationId}:`,
				err
			);
		}
	}
}

type WorkerCallMode = 'client' | 'auth' | 'raw';

interface WorkerCallOptions {
	mode?: WorkerCallMode;
	did?: string;
	skipTrapReset?: boolean;
}

/**
 * Centralized browser worker call gateway.
 *
 * Ensures OAuth restoration (`ensureWorkerAuthRestored`) and unified client opening
 * (`ensureUnifiedBrowserClientOpen`) after a worker restart, and immediately terminates
 * the poisoned worker via `resetWorkerAfterWasmTrap` whenever any worker call throws a
 * WebAssembly trap. Never auto-retries the failed call.
 */
async function callWorker<T>(
	fn: (w: Remote<WorkerApi>) => Promise<T> | T,
	options?: WorkerCallOptions
): Promise<T> {
	const mode: WorkerCallMode = options?.mode ?? 'client';
	try {
		let w: Remote<WorkerApi>;
		if (options?.did) {
			w = await ensureUnifiedBrowserClientOpen(options.did);
		} else if (mode === 'client') {
			const saved = readBrowserAuth();
			const effectiveDid = resolveEffectiveBrowserMlsDid(saved);
			if (_restoreAuthOnNextOpen) {
				if (effectiveDid) {
					w = await ensureUnifiedBrowserClientOpen(effectiveDid);
				} else {
					w = getWorker();
					await ensureWorkerAuthRestored(w);
				}
			} else if (effectiveDid && (!_worker || _openUnifiedClientWorker !== _worker)) {
				w = await ensureUnifiedBrowserClientOpen(effectiveDid);
			} else {
				w = getWorker();
			}
		} else if (mode === 'auth') {
			w = getWorker();
			await ensureWorkerAuthRestored(w);
		} else {
			w = getWorker();
		}
		return await fn(w);
	} catch (err) {
		if (!options?.skipTrapReset) {
			resetWorkerAfterWasmTrap(err);
		}
		throw err;
	}
}

async function ensureWorkerAuthRestored(w: Remote<WorkerApi>): Promise<void> {
	if (!_restoreAuthOnNextOpen) return;
	if (typeof w.oauthRestoreSession === 'function') {
		await w.oauthRestoreSession(getBrowserOAuthConfig());
	}
	_restoreAuthOnNextOpen = false;
}

/**
 * Cleanly suspend this tab's Dedicated Worker during cooperative tab hand-off:
 * abort in-flight enrollment, close the unified MLS client (releasing the OPFS
 * Web Lock), terminate the Worker instance, and mark OAuth for re-restore if
 * this tab later resumes.
 */
export async function suspendWorkerForTabHandoff(): Promise<void> {
	if (isTauri) return;
	if (_replenishInterval) {
		clearInterval(_replenishInterval);
		_replenishInterval = null;
	}
	_replenishGate.reset();
	resetChatEnrollment();
	await unsubscribeAllEvents().catch(() => {});

	const w = _worker;
	try {
		if (w && typeof w.closeUnifiedClient === 'function') {
			await withBoundedTimeout(
				w.closeUnifiedClient().catch(() => undefined),
				1_500
			);
		}
	} finally {
		terminateWorkerInstance();
		_restoreAuthOnNextOpen = true;
	}
}

/**
 * A Rust panic leaves the wasm instance poisoned (`unreachable` on every later call), so
 * retrying on it can never succeed. Drop the worker; the next call gets a fresh instance.
 * Returns true when `err` was a trap and the worker was reset.
 */
export function resetWorkerAfterWasmTrap(err: unknown): boolean {
	if (isTauri || !isWasmTrap(err)) return false;
	console.warn('[catmos] wasm trap; restarting the encryption worker:', err);
	if (_replenishInterval) {
		clearInterval(_replenishInterval);
		_replenishInterval = null;
	}
	_replenishGate.reset();
	terminateWorkerInstance();
	_restoreAuthOnNextOpen = true;
	return true;
}

/** Test-only: whether the next client open will restore OAuth on a fresh worker first. */
export function __restoreAuthOnNextOpenForTests(): boolean {
	return _restoreAuthOnNextOpen;
}

function getWorker(): Remote<WorkerApi> {
	if (!_worker) {
		if (_workerFactory) {
			const created = _workerFactory();
			_worker = created.worker;
			_rawWorker = created.rawWorker ?? { terminate() {} };
		} else {
			const raw = new Worker(new URL('./mls-worker.ts', import.meta.url), { type: 'module' });
			_rawWorker = raw;
			_worker = wrap<WorkerApi>(raw);
		}
		syncRuntimeCapabilities();
	}
	return _worker;
}

function getWorkerMethod<K extends keyof WorkerApi>(
	w: Remote<WorkerApi>,
	method: K
): ((...args: unknown[]) => Promise<unknown>) | null {
	if (!hasWorkerMethod(w, String(method))) {
		return null;
	}
	const fn = (w as unknown as Record<string, (...args: unknown[]) => Promise<unknown>>)[
		String(method)
	];
	return (...args: unknown[]) => fn.apply(w, args);
}

function requireWorkerMethod<K extends keyof WorkerApi>(
	w: Remote<WorkerApi>,
	method: K
): (...args: unknown[]) => Promise<unknown> {
	const fn = getWorkerMethod(w, method);
	if (!fn) {
		throw new Error(`Worker method "${String(method)}" is not available in this runtime`);
	}
	return fn;
}

// ---------------------------------------------------------------------------
// MLS DB key management: Non-extractable WebCrypto IndexedDB key custody
//
// All 32-byte (256-bit) `sqlite3mc` DB keys and content-root keys are wrapped
// under per-account `extractable: false` AES-GCM-256 `CryptoKey` handles in
// `webcrypto-keystore.ts` (`catbird_mls_webcrypto_v2`) with domain-separated AAD.
// ---------------------------------------------------------------------------

/** Sanitize a DID for deterministic legacy storage filenames when cleaning up. */
export function sanitizeDid(did: string): string {
	const trimmed = stripDidFragment(did);
	if (!trimmed) {
		throw new Error('Cannot derive MLS storage identity from an empty DID');
	}
	return trimmed.replace(/[:.]/g, '_');
}

/** Return the per-DID `dbPrefix` (`catbird_mls_<sanitized_did>`). */
export function mlsDbPrefixForDid(did: string): string {
	return `catbird_mls_${sanitizeDid(did)}`;
}

/** Return the per-DID SQLite database filename (`catbird_mls_<sanitized_did>-app.db`). */
export function mlsDbFileNameForDid(did: string): string {
	return `${mlsDbPrefixForDid(did)}-app.db`;
}

/** Return the per-DID keyring key ID (`mls_db_key_<sanitized_did>`). */
export function mlsKeyIdForDid(did: string): string {
	return `mls_db_key_${sanitizeDid(did)}`;
}

/**
 * Get or create the per-DID 64-character hex MLS DB encryption key backed by
 * non-extractable WebCrypto AES-GCM wrapping in IndexedDB (`webcrypto-keystore.ts`).
 */
export async function getOrCreateMlsDbKey(targetDid?: string): Promise<string> {
	const resolvedDid = stripDidFragment(
		targetDid ??
			(typeof sessionStorage !== 'undefined' ? sessionStorage.getItem(SS_ACTIVE_DID) : null) ??
			''
	);
	if (!resolvedDid) {
		throw new Error('getOrCreateMlsDbKey requires a valid authenticated DID');
	}

	const keyId = mlsKeyIdForDid(resolvedDid);
	const legacySessionKey = didKey(resolvedDid, 'mls_db_key');
	if (typeof sessionStorage !== 'undefined') {
		sessionStorage.removeItem(keyId);
		sessionStorage.removeItem(legacySessionKey);
	}

	const didHash = await accountDidHashHex(resolvedDid);
	return loadOrCreateDbKeyHex(didHash);
}

// ---------------------------------------------------------------------------
// MLS field-level encryption: per-DID content root key (WebCrypto IndexedDB)
//
// Wrapped under the non-extractable AES-GCM CryptoKey in `webcrypto-keystore.ts`
// (`Gate 9` — zero keys in `localStorage` or `sessionStorage`).
// ---------------------------------------------------------------------------

async function loadOrCreateContentRootKey(userDid: string): Promise<Uint8Array> {
	const didHash = await accountDidHashHex(userDid);
	return loadOrCreateWrappedSecretBytes(didHash, 'content');
}

/**
 * Push the per-DID content root key into the WASM module. Called once per
 * session after `setAuth` resolves so that subsequent `setup()` and any
 * message encrypt/decrypt has the key bound.
 *
 * Propagates errors on failure to enforce fail-closed security (no legacy
 * plaintext fallback).
 */
async function installContentRootKey(did: string): Promise<void> {
	const key = await loadOrCreateContentRootKey(did);
	await callWorker(
		(w) =>
			(w as unknown as { setContentRootKey: (k: Uint8Array) => Promise<void> }).setContentRootKey(
				key
			),
		{ mode: 'raw' }
	);
}

// ---------------------------------------------------------------------------
// Direct ATProto OAuth via Petrel Client Assertion Backend (CAB)
// ---------------------------------------------------------------------------

const CATMOS_OAUTH_CLIENT_ID = 'https://catmos.catbird.blue/oauth/client-metadata.json';
const CATMOS_CAB_URL = 'https://api.catbird.blue/cab/catmos';
const HOME_DS_DID = 'did:web:chat.catbird.blue';
const HOME_DS_SERVICE_AUDIENCE = `${HOME_DS_DID}#atproto_mls`;
const HOME_DS_URL = 'https://chat.catbird.blue';

export function getBrowserOAuthConfig(): BrowserOAuthConfig {
	const origin =
		typeof window !== 'undefined' && window.location?.origin
			? window.location.origin
			: 'https://catmos.catbird.blue';
	return {
		clientId: CATMOS_OAUTH_CLIENT_ID,
		redirectUri: `${origin}/auth/callback`,
		cabUrl: CATMOS_CAB_URL,
		deliveryServiceDid: HOME_DS_DID
	};
}
const UUID_V4_LOWER_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

export const BROWSER_DEVICE_ID_PREFIX = 'catmos.mls.deviceId.';
const LEGACY_BROWSER_DEVICE_ID_PREFIX = 'catmos_mls_device_id_';

export function readBrowserDeviceId(didHash: string): string | null {
	const normalizedHash = didHash.trim();
	if (!normalizedHash) return null;
	const canonicalKey = `${BROWSER_DEVICE_ID_PREFIX}${normalizedHash}`;
	const legacyKey = `${LEGACY_BROWSER_DEVICE_ID_PREFIX}${normalizedHash}`;
	try {
		if (typeof localStorage !== 'undefined') {
			const existing = localStorage.getItem(canonicalKey)?.trim().toLowerCase();
			if (existing && UUID_V4_LOWER_RE.test(existing)) {
				return existing;
			}
			const legacy = localStorage.getItem(legacyKey)?.trim().toLowerCase();
			if (legacy && UUID_V4_LOWER_RE.test(legacy)) {
				localStorage.setItem(canonicalKey, legacy);
				localStorage.removeItem(legacyKey);
				return legacy;
			}
		}
	} catch {
		// Ignore storage access errors (private browsing / Node test harness)
	}
	return null;
}

export function wipeBrowserDeviceId(didHash: string): void {
	const normalizedHash = didHash.trim();
	if (!normalizedHash) return;
	try {
		if (typeof localStorage !== 'undefined') {
			localStorage.removeItem(`${BROWSER_DEVICE_ID_PREFIX}${normalizedHash}`);
			localStorage.removeItem(`${LEGACY_BROWSER_DEVICE_ID_PREFIX}${normalizedHash}`);
		}
	} catch {
		// Ignore storage removal errors
	}
}

export function getOrCreateBrowserDeviceId(didHash: string): string {
	const existing = readBrowserDeviceId(didHash);
	if (existing) {
		return existing;
	}
	const generated = crypto.randomUUID().toLowerCase();
	const storageKey = `${BROWSER_DEVICE_ID_PREFIX}${didHash.trim()}`;
	try {
		if (typeof localStorage !== 'undefined') {
			localStorage.setItem(storageKey, generated);
		}
	} catch {
		// Ignore storage write errors
	}
	return generated;
}

interface OpfsFileHandleLike {
	kind?: string;
	name?: string;
	getFile?: () => Promise<{
		slice: (start?: number, end?: number) => { arrayBuffer: () => Promise<ArrayBuffer> };
	}>;
}

interface OpfsDirectoryHandleLike {
	kind?: string;
	name?: string;
	getDirectoryHandle(
		name: string,
		options?: { create?: boolean }
	): Promise<OpfsDirectoryHandleLike>;
	removeEntry(name: string, options?: { recursive?: boolean }): Promise<void>;
	entries?: () => AsyncIterable<[string, OpfsFileHandleLike | OpfsDirectoryHandleLike]>;
	values?: () => AsyncIterable<OpfsFileHandleLike | OpfsDirectoryHandleLike>;
}

function sahPoolHeaderMatchesAccount(
	headerPath: string,
	didHash: string,
	legacyDbBaseName: string | null
): boolean {
	const clean = headerPath.replace(/^\/+/, '').trim();
	if (!clean) return false;
	const targetPrefix = `catbird-mls/${didHash}.db`;
	const barePrefix = `${didHash}.db`;
	if (
		clean === targetPrefix ||
		clean.startsWith(`${targetPrefix}-`) ||
		clean === barePrefix ||
		clean.startsWith(`${barePrefix}-`)
	) {
		return true;
	}
	if (
		legacyDbBaseName &&
		(clean === legacyDbBaseName ||
			clean.startsWith(`${legacyDbBaseName}-`) ||
			clean.endsWith(`/${legacyDbBaseName}`) ||
			clean.includes(`/${legacyDbBaseName}-`))
	) {
		return true;
	}
	return false;
}

async function listDirectoryEntries(
	dir: OpfsDirectoryHandleLike
): Promise<Array<[string, OpfsFileHandleLike | OpfsDirectoryHandleLike]>> {
	const out: Array<[string, OpfsFileHandleLike | OpfsDirectoryHandleLike]> = [];
	if (typeof dir.entries === 'function') {
		for await (const pair of dir.entries()) {
			out.push(pair);
		}
		return out;
	}
	if (typeof dir.values === 'function') {
		for await (const entry of dir.values()) {
			if (entry && typeof entry.name === 'string') {
				out.push([entry.name, entry]);
			}
		}
	}
	return out;
}

function isNotFoundOpfsError(err: unknown): boolean {
	if (!err) return false;
	if (typeof err === 'object') {
		const name = (err as { name?: unknown }).name;
		if (name === 'NotFoundError') return true;
	}
	const msg = err instanceof Error ? err.message : String(err);
	return /notfounderror|not found|does not exist|no such file/i.test(msg);
}

/**
 * Purge an account's SQLite database files from OPFS (both direct files and
 * `sqlite-wasm-vfs` `.opfs-sahpool/.opaque` pool slots matching `<didHash>.db`),
 * leaving any other account's OPFS files untouched.
 *
 * Must be called AFTER `terminateWorkerInstance()` so all `SyncAccessHandle`
 * file locks held by the dedicated Worker have been released.
 *
 * Surfaces non-`NotFoundError` erasure failures (`LocalErasureIncomplete`) after
 * attempting every candidate path (`acf_f2dac9ee`).
 */
export async function purgeAccountOpfsDatabase(
	didHash: string,
	did?: string,
	opfsRootProvider?: () => Promise<OpfsDirectoryHandleLike | null>
): Promise<number> {
	const normalizedHash = didHash.trim();
	if (!normalizedHash) return 0;

	let root: OpfsDirectoryHandleLike | null = null;
	try {
		if (opfsRootProvider) {
			root = await opfsRootProvider();
		} else if (
			typeof navigator !== 'undefined' &&
			navigator.storage &&
			typeof navigator.storage.getDirectory === 'function'
		) {
			root = (await navigator.storage.getDirectory()) as unknown as OpfsDirectoryHandleLike;
		}
	} catch (err) {
		if (isNotFoundOpfsError(err)) return 0;
		throw new Error(
			`LocalErasureIncomplete: failed to open OPFS root during account cleanup: ${
				err instanceof Error ? err.message : String(err)
			}`
		);
	}
	if (!root) return 0;

	const legacyBase = did && stripDidFragment(did) ? mlsDbFileNameForDid(did) : null;
	const suffixes = ['', '-journal', '-wal', '-shm'];
	let removedCount = 0;
	const erasureErrors: unknown[] = [];

	const tryRemoveDirect = async (dir: OpfsDirectoryHandleLike, baseName: string) => {
		for (const suffix of suffixes) {
			try {
				await dir.removeEntry(`${baseName}${suffix}`);
				removedCount += 1;
			} catch (err) {
				if (!isNotFoundOpfsError(err)) {
					erasureErrors.push(err);
				}
			}
		}
	};

	await tryRemoveDirect(root, `${normalizedHash}.db`);
	if (legacyBase) {
		await tryRemoveDirect(root, legacyBase);
	}

	try {
		const subDir = await root.getDirectoryHandle('catbird-mls', { create: false });
		await tryRemoveDirect(subDir, `${normalizedHash}.db`);
		if (legacyBase) {
			await tryRemoveDirect(subDir, legacyBase);
		}
	} catch (err) {
		if (!isNotFoundOpfsError(err)) {
			erasureErrors.push(err);
		}
	}

	// Inspect `sqlite-wasm-vfs` OpfsSAHPool `.opfs-sahpool/.opaque` slot headers (first 512 bytes)
	for (const poolDirName of ['.opfs-sahpool', 'opfs-sahpool']) {
		try {
			const poolDir = await root.getDirectoryHandle(poolDirName, { create: false });
			const opaqueDir = await poolDir.getDirectoryHandle('.opaque', { create: false });
			const entries = await listDirectoryEntries(opaqueDir);
			const decoder = new TextDecoder();
			for (const [slotName, handle] of entries) {
				if (!handle || handle.kind === 'directory') continue;
				const fileHandle = handle as OpfsFileHandleLike;
				if (typeof fileHandle.getFile !== 'function') continue;
				let matchesAccount = false;
				try {
					const file = await fileHandle.getFile();
					const headerBuf = await file.slice(0, 516).arrayBuffer();
					if (headerBuf.byteLength === 0) continue;
					const headerBytes = new Uint8Array(headerBuf, 0, Math.min(512, headerBuf.byteLength));
					const nulIdx = headerBytes.indexOf(0);
					const pathSlice = nulIdx >= 0 ? headerBytes.subarray(0, nulIdx) : headerBytes;
					const associatedPath = decoder.decode(pathSlice);
					matchesAccount = sahPoolHeaderMatchesAccount(associatedPath, normalizedHash, legacyBase);
				} catch (err) {
					if (!isNotFoundOpfsError(err)) {
						erasureErrors.push(err);
					}
					continue;
				}
				if (matchesAccount) {
					try {
						await opaqueDir.removeEntry(slotName);
						removedCount += 1;
					} catch (err) {
						if (!isNotFoundOpfsError(err)) {
							erasureErrors.push(err);
						}
					}
				}
			}
		} catch (err) {
			if (!isNotFoundOpfsError(err)) {
				erasureErrors.push(err);
			}
		}
	}

	if (erasureErrors.length > 0) {
		const first = erasureErrors[0];
		throw new Error(
			`LocalErasureIncomplete: failed to erase ${erasureErrors.length} OPFS storage entry(s): ${
				first instanceof Error ? first.message : String(first)
			}`
		);
	}

	return removedCount;
}

async function mintChatServiceAuthToken(did: string, lxm: string): Promise<string> {
	const token = await callWorker(
		(w) => w.oauthServiceToken(did, HOME_DS_SERVICE_AUDIENCE, lxm, getBrowserOAuthConfig()),
		{ mode: 'auth' }
	);
	if (typeof token !== 'string' || !token.trim()) {
		throw new Error(`getServiceAuth(${lxm}) returned an empty service token`);
	}
	return token;
}

// ---------------------------------------------------------------------------
// Init
// ---------------------------------------------------------------------------

/**
 * Initialize the WASM Worker with per-DID MLS config.
 *
 * Requires a non-empty authenticated `did` — never opens a generic
 * `catbird-mls-app.db` with a generic key. If a Worker was already running for
 * a different DID, terminates it and reinitializes for `did` so the Worker
 * opens `catbird_mls_<sanitized_did>-app.db` with `mls_db_key_<sanitized_did>`.
 */
export async function initWasm(did?: string): Promise<void> {
	if (isTauri) return;

	// Enforce `Session.member` guard unconditionally before returning any cached `_wasmReady`.
	const effectiveSavedDid = resolveEffectiveBrowserMlsDid(readBrowserAuth());
	const resolvedDid = (
		did ??
		effectiveSavedDid ??
		(typeof sessionStorage !== 'undefined' ? sessionStorage.getItem(SS_ACTIVE_DID) : null) ??
		''
	).trim();
	if (!resolvedDid) {
		throw new Error(
			'initWasm requires a non-empty authenticated DID; refusing to open generic un-namespaced storage'
		);
	}

	if (_workerDid && _workerDid !== resolvedDid) {
		terminateWorkerInstance();
	}

	if (_worker && _workerDid === resolvedDid && _wasmReady) {
		return _wasmReady;
	}

	const runInit = (async () => {
		try {
			await ensureUnifiedBrowserClientOpen(resolvedDid);
			_workerDid = resolvedDid;
		} catch (err) {
			const wasTrap = isWasmTrap(err);
			terminateWorkerInstance();
			if (isUnsupportedDataGenerationError(err) || wasTrap) {
				// The replacement worker starts without an OAuth session; restore it before probing/enrolling.
				_restoreAuthOnNextOpen = true;
			}
			throw err;
		}
	})();

	_wasmReady = runInit;
	return runInit;
}

// ---------------------------------------------------------------------------
// Event listeners (Tauri IPC events on desktop, worker-bridged event bus in browser)
// ---------------------------------------------------------------------------

export async function listenForEvent<T>(
	event: string,
	handler: (payload: T) => void
): Promise<() => void> {
	if (isTauri) {
		const { listen } = await import('@tauri-apps/api/event');
		return listen<T>(event, (e) => handler(e.payload));
	}
	let listeners = _browserEventListeners.get(event);
	if (!listeners) {
		listeners = new Set();
		_browserEventListeners.set(event, listeners);
	}
	const wrapped = handler as (payload: unknown) => void;
	listeners.add(wrapped);

	if (event === 'mls://platform-change' && _worker && _platformChangeObserverWorker !== _worker) {
		await ensurePlatformChangeObserverAttached(_worker);
	}

	return () => {
		const current = _browserEventListeners.get(event);
		if (!current) return;
		current.delete(wrapped);
		if (current.size === 0) {
			_browserEventListeners.delete(event);
			if (event === 'mls://platform-change') {
				_platformChangeObserverGeneration += 1;
				if (_worker && _platformChangeObserverWorker === _worker) {
					const activeWorker = _worker;
					_platformChangeObserverWorker = null;
					_platformChangeObservationStatus = 'unknown';
					if (typeof activeWorker.setPlatformChangeObserver === 'function') {
						void activeWorker.setPlatformChangeObserver(null).catch(() => {});
					}
				} else {
					_platformChangeObserverWorker = null;
					_platformChangeUnsupportedWorker = null;
					_platformChangeObservationStatus = 'unknown';
				}
			}
		}
	};
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Browser session storage helpers (per-DID namespace isolation)
// ---------------------------------------------------------------------------

/** Base key — stores only the active account DID for per-DID tab/storage scoping (never tokens). */
const SS_ACTIVE_DID = 'catbird_mls_active_did';

export interface BrowserAuthSessionSummary {
	did: string;
	sessionId: string;
	handle?: string;
	pds?: string;
	grantedScopes?: string[];
	approvingMemberDid?: string | null;
	approvingMemberHandle?: string | null;
	approvingMemberAuthenticated?: boolean;
}

/**
 * Resolve the effective personal MLS account DID from a saved browser session (`Spec §9.2`).
 *
 * When acting as `@group via @member` (`approvingMemberDid` set):
 * - Rejects whenever `approvingMemberAuthenticated === false` (sign in as `@member` first).
 * - Rejects with `GroupSessionMlsForbidden` if `approvingMemberDid` equals `saved.did`.
 * - Returns normalized `approvingMemberDid` so MLS never opens or enrolls `groupDid`.
 */
export function resolveEffectiveBrowserMlsDid(
	saved: BrowserAuthSessionSummary | null
): string | null {
	if (!saved?.did) return null;
	const sessionDid = normalizeAccountDid(saved.did);
	const rawMember = saved.approvingMemberDid?.trim();
	if (rawMember) {
		if (saved.approvingMemberAuthenticated === false) {
			const label = saved.approvingMemberHandle
				? `@${saved.approvingMemberHandle.replace(/^@/, '')}`
				: rawMember;
			throw new Error(
				`Sign in as ${label} on this device to use encrypted chat. Group accounts never hold encryption keys.`
			);
		}
		const memberDid = normalizeAccountDid(rawMember);
		if (memberDid === sessionDid) {
			throw new Error(
				`GroupSessionMlsForbidden: invalid group session where approving member DID equals group DID "${sessionDid}".`
			);
		}
		return memberDid;
	}
	return sessionDid;
}

let _browserSession: BrowserAuthSessionSummary | null = null;

function parseGrantedScopes(raw: unknown): string[] {
	if (!Array.isArray(raw)) return [];
	return raw
		.filter((entry): entry is string => typeof entry === 'string')
		.map((s) => s.trim())
		.filter(Boolean);
}

/** Generate a cryptographically secure 32-byte unpadded base64url challenge nonce (43 chars). */
export function generateBrowserNonce(): string {
	const bytes = new Uint8Array(32);
	crypto.getRandomValues(bytes);
	let binary = '';
	for (let i = 0; i < bytes.length; i++) {
		binary += String.fromCharCode(bytes[i]);
	}
	return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

/** Clear any legacy pending browser OAuth nonce left from prior Nest builds. */
export function clearPendingOAuthLogin(): void {
	if (typeof sessionStorage === 'undefined') return;
	sessionStorage.removeItem('catbird_mls_pending_browser_nonce');
}

/** Return a per-DID namespaced key for legacy browser sessionStorage cleanup. */
function didKey(did: string, suffix: string): string {
	return `catbird_mls:${did}:${suffix}`;
}

/** Record the active authenticated DID (and in-memory PDS/session metadata). */
export function persistBrowserAuth(
	did: string,
	sessionId = 'petrel-oauth',
	meta?: {
		handle?: string;
		pds?: string;
		grantedScopes?: string[];
		approvingMemberDid?: string | null;
		approvingMemberHandle?: string | null;
		approvingMemberAuthenticated?: boolean;
	}
): void {
	const canonicalDid = normalizeAccountDid(did);
	const normalizedMember = meta?.approvingMemberDid?.trim()
		? normalizeAccountDid(meta.approvingMemberDid)
		: null;
	_browserSession = {
		did: canonicalDid,
		sessionId,
		handle: meta?.handle,
		pds: meta?.pds,
		grantedScopes: meta?.grantedScopes,
		...(normalizedMember
			? {
					approvingMemberDid: normalizedMember,
					approvingMemberHandle: meta?.approvingMemberHandle ?? null,
					approvingMemberAuthenticated: meta?.approvingMemberAuthenticated !== false
				}
			: {})
	};
	if (typeof sessionStorage !== 'undefined') {
		sessionStorage.setItem(SS_ACTIVE_DID, canonicalDid);
		sessionStorage.removeItem(didKey(canonicalDid, 'session_id'));
	}
}

/** Read the active browser session summary. Returns null if not signed in. */
export function readBrowserAuth(): BrowserAuthSessionSummary | null {
	if (_browserSession) return _browserSession;
	if (typeof sessionStorage === 'undefined') return null;
	const did = sessionStorage.getItem(SS_ACTIVE_DID);
	if (!did) return null;
	return { did, sessionId: 'petrel-oauth' };
}

/** Clear the active DID's in-memory and sessionStorage markers. */
export function clearBrowserAuth(): void {
	_lastWarmSendAuthMs = 0;
	const prevDid =
		_browserSession?.did ??
		(typeof sessionStorage !== 'undefined' ? sessionStorage.getItem(SS_ACTIVE_DID) : null);
	_browserSession = null;
	if (typeof sessionStorage !== 'undefined') {
		if (prevDid) {
			sessionStorage.removeItem(didKey(prevDid, 'session_id'));
		}
		sessionStorage.removeItem(SS_ACTIVE_DID);
	}
}

/** Abandons a pending sign-in, scrubbing any pending QR handoff so finishing it signs no one in. */
export async function cancelLogin(): Promise<void> {
	await clearPendingQrHandoff();
	if (isTauri) {
		return tauriInvoke('cancel_login');
	}
}

export async function startLogin(identifier: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('start_login', { identifier });
	}
	const authorizeUrl = await callWorker(
		(w) => w.oauthStartLogin(identifier, getBrowserOAuthConfig()),
		{ mode: 'raw' }
	);
	window.location.href = authorizeUrl;
}

/**
 * Probe whether the authenticated account's PDS implements `com.atproto.space.*` (`I15`),
 * matching `catbird-mls/src/client/spaces_gate.rs:272-290` (`getSpace` probe).
 * Sends a direct DPoP-bound XRPC request to the account's PDS via Petrel.
 * Fails closed (`false`) when unauthenticated or on network / 5xx errors.
 */
export async function probePdsSpacesSupport(): Promise<boolean> {
	return (await probePdsSpacesSupportDetailed()) === 'supported';
}

/**
 * Tri-state probe: `unsupported` only on a definitive answer (404, 501, XRPCNotSupported,
 * MethodNotImplemented); `unknown` for network errors, 5xx, auth and worker failures, so callers
 * can offer a retry instead of telling the user their server lacks Spaces.
 */
async function probePdsSpacesSupportDetailed(): Promise<'supported' | 'unsupported' | 'unknown'> {
	if (isTauri) {
		try {
			// The backend reports false for both "unsupported" and "could not ask"; only a thrown
			// error is distinguishable as unknown.
			return (await tauriInvoke<boolean>('labyrinth_probe_pds_spaces'))
				? 'supported'
				: 'unsupported';
		} catch {
			return 'unknown';
		}
	}
	const saved = readBrowserAuth();
	if (!saved) return 'unknown';
	let actorDid: string | null;
	try {
		actorDid = resolveEffectiveBrowserMlsDid(saved);
	} catch {
		return 'unknown';
	}
	if (!actorDid) return 'unknown';
	try {
		const resp = await callWorker(
			(w) =>
				w.oauthPdsExchange(
					actorDid,
					'GET',
					'/xrpc/com.atproto.space.getSpace',
					[],
					null,
					null,
					getBrowserOAuthConfig()
				),
			{ mode: 'auth' }
		);
		let errCode = '';
		try {
			const text = new TextDecoder().decode(resp.body);
			const parsed = JSON.parse(text) as { error?: unknown };
			if (typeof parsed?.error === 'string') {
				errCode = parsed.error;
			}
		} catch {
			// Non-JSON body is acceptable when status indicates support
		}
		const notImplemented =
			resp.status === 404 ||
			resp.status === 501 ||
			errCode === 'XRPCNotSupported' ||
			errCode === 'MethodNotImplemented';
		if (notImplemented) return 'unsupported';
		return resp.status === 200 || resp.status === 400 ? 'supported' : 'unknown';
	} catch {
		return 'unknown';
	}
}

/**
 * Validate the account the desktop backend reports on its `oauth-signed-in`
 * event after it has completed the OAuth flow.
 */
export function parseDesktopSignIn(payload: unknown): AuthState {
	if (typeof payload !== 'object' || payload === null) {
		throw new Error('Invalid desktop sign-in payload');
	}
	const raw = payload as Record<string, unknown>;
	if (typeof raw.did !== 'string') {
		throw new Error('Desktop sign-in payload is missing the account DID');
	}
	const did = normalizeAccountDid(raw.did);
	const handle =
		typeof raw.handle === 'string' && raw.handle.trim() ? raw.handle.trim().slice(0, 253) : did;
	return {
		did,
		handle,
		grantedScopes: parseGrantedScopes(raw.grantedScopes ?? raw.granted_scopes)
	};
}

export const IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR =
	'Signed in with a different Bluesky account. Sign in with the same account to resume, or sign out in Settings to switch accounts.';

export interface CompleteOAuthRedirectOptions {
	expectedDid?: string | null;
}

/**
 * Complete direct Petrel CAB OAuth browser callback (`/auth/callback?code=...&state=...&iss=...`).
 * Respects `ctl #2`: zero MLS DB opens, PDS/DS calls, or KeyPackage uploads on fresh sign-in
 * until explicit opt-in.
 */
export async function completeOAuthRedirect(
	callbackUrl: string,
	options?: CompleteOAuthRedirectOptions
): Promise<AuthState> {
	if (isTauri) {
		throw new Error('The desktop app completes sign-in in its backend.');
	}
	const expectedDid = options?.expectedDid
		? tryNormalizeAccountDid(options.expectedDid) || null
		: null;
	const signedIn = await callWorker(
		(w) =>
			expectedDid
				? w.oauthCompleteLogin(callbackUrl, getBrowserOAuthConfig(), expectedDid)
				: w.oauthCompleteLogin(callbackUrl, getBrowserOAuthConfig()),
		{ mode: 'raw' }
	);
	const did = normalizeAccountDid(signedIn.did);
	if (expectedDid && !isSameAccountDid(did, expectedDid)) {
		throw new Error(IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
	}
	_restoreAuthOnNextOpen = false;
	const handle = signedIn.handle?.trim() || did;
	const pds = signedIn.pds?.trim() || '';
	const grantedScopes = parseGrantedScopes(signedIn.grantedScopes);

	try {
		// Sign-in only persists the session. Chat enrollment runs afterwards from the auth
		// store (`ensureChatEnrolled`) so a slow or failing enrollment never blocks sign-in.
		persistBrowserAuth(did, 'petrel-oauth', { handle, pds, grantedScopes });
		return { did, handle, grantedScopes };
	} catch (error) {
		if (_replenishInterval) {
			clearInterval(_replenishInterval);
			_replenishInterval = null;
		}
		clearBrowserAuth();
		try {
			if (_worker) {
				try {
					await (
						_worker as unknown as { clearContentRootKey: () => Promise<void> }
					).clearContentRootKey();
				} catch (e) {
					console.warn('[catmos] clearContentRootKey failed during activation rollback:', e);
				}
				await _worker.clearAuth();
			}
		} finally {
			terminateWorkerInstance();
		}
		throw error;
	}
}
/**
 * Set auth credentials for the WASM MLS module.
 * Called by catmos's auth store after completing OAuth.
 */
export async function setAuth(did: string, token: string): Promise<void> {
	if (isTauri) return;
	try {
		persistBrowserAuth(did, token);
		await initWasm(did);
		await callWorker((w) => w.setAuth(did, token), { mode: 'raw' });
		// Install the per-DID content root key after auth so the field-level
		// encryption layer is bound before any subsequent message flow.
		await installContentRootKey(did);
	} catch (error) {
		clearBrowserAuth();
		try {
			if (_worker) {
				try {
					await (
						_worker as unknown as { clearContentRootKey: () => Promise<void> }
					).clearContentRootKey();
				} catch (e) {
					console.warn('[catmos] clearContentRootKey failed during setAuth rollback:', e);
				}
				await _worker.clearAuth();
			}
		} finally {
			terminateWorkerInstance();
		}
		throw error;
	}
}

/** Run one deferred reset/history recovery pass in the browser worker. */
export async function runDeferredRecovery(): Promise<unknown> {
	if (isTauri) throw new Error('deferred recovery is owned by the Tauri orchestrator');
	return callWorker((w) => w.runDeferredRecovery());
}

/** Start the crate-owned browser recovery timer after setup/auth. */
export async function startBackgroundRecovery(intervalMs = 30_000): Promise<void> {
	if (isTauri) return;
	await callWorker((w) => w.startBackgroundTasks(intervalMs));
}

/** Stop the crate-owned browser recovery timer before logout/tenant switch. */
export async function stopBackgroundRecovery(): Promise<void> {
	if (isTauri) return;
	if (!_worker) return;
	await callWorker((w) => w.stopBackgroundTasks(), { mode: 'raw' });
}

/**
 * Clear auth credentials from the WASM MLS module.
 */
export async function clearAuth(): Promise<void> {
	if (isTauri) return;
	_activeSubscriptions.clear();
	clearBrowserAuth();
	if (!_worker) return;
	const w = _worker;
	// Drop the in-memory content root key from the WASM layer first; the
	// localStorage entry is intentionally preserved so re-login from the
	// same browser profile resumes the same HMAC chain seed.
	try {
		await (w as unknown as { clearContentRootKey: () => Promise<void> }).clearContentRootKey();
	} catch (e) {
		console.warn('[catmos] clearContentRootKey failed:', e);
	}
	await w.clearAuth();
}

export async function tryRestoreSession(): Promise<AuthState | null> {
	if (isTauri) {
		const raw = await tauriInvoke<(AuthState & { granted_scopes?: unknown }) | null>(
			'try_restore_session'
		);
		if (!raw) return null;
		const grantedScopes = raw.grantedScopes ?? parseGrantedScopes(raw.granted_scopes);
		return {
			...raw,
			did: normalizeAccountDid(raw.did),
			grantedScopes
		};
	}
	try {
		const signedIn = await callWorker((w) => w.oauthRestoreSession(getBrowserOAuthConfig()), {
			mode: 'raw',
			skipTrapReset: true
		});
		_restoreAuthOnNextOpen = false;
		if (!signedIn) {
			clearBrowserAuth();
			return null;
		}
		const restoredDid = normalizeAccountDid(signedIn.did);
		const handle = signedIn.handle?.trim() || restoredDid;
		const pds = signedIn.pds?.trim() || '';
		const grantedScopes = parseGrantedScopes(signedIn.grantedScopes);

		persistBrowserAuth(restoredDid, 'petrel-oauth', { handle, pds, grantedScopes });
		// The reload sequence (open client, content key, setup, KeyPackages, pending device
		// record) now lives in `ensureChatEnrolled`, which the auth store runs after restore.
		return { did: restoredDid, handle, grantedScopes };
	} catch (error) {
		if (_replenishInterval) {
			clearInterval(_replenishInterval);
			_replenishInterval = null;
		}
		clearBrowserAuth();
		try {
			if (_worker) {
				try {
					await (
						_worker as unknown as { clearContentRootKey: () => Promise<void> }
					).clearContentRootKey();
				} catch (e) {
					console.warn('[catmos] clearContentRootKey failed during restore rollback:', e);
				}
				await _worker.clearAuth();
			}
		} finally {
			terminateWorkerInstance();
		}
		// The worker is already gone; just keep raw wasm trap text away from the UI.
		throw isWasmTrap(error) ? new Error(humanizeWasmError(error)) : error;
	}
}

async function withBoundedTimeout<T>(promise: Promise<T>, timeoutMs: number): Promise<T | null> {
	let timer: ReturnType<typeof setTimeout> | null = null;
	try {
		return await Promise.race([
			promise,
			new Promise<null>((resolve) => {
				timer = setTimeout(() => resolve(null), timeoutMs);
			})
		]);
	} finally {
		if (timer !== null) {
			clearTimeout(timer);
		}
	}
}

async function withRequiredTimeout<T>(
	promise: Promise<T>,
	timeoutMs: number,
	operationLabel: string
): Promise<T> {
	let timer: ReturnType<typeof setTimeout> | null = null;
	try {
		return await Promise.race([
			promise,
			new Promise<never>((_, reject) => {
				timer = setTimeout(() => {
					reject(new Error(`${operationLabel} timed out after ${timeoutMs}ms`));
				}, timeoutMs);
			})
		]);
	} finally {
		if (timer !== null) {
			clearTimeout(timer);
		}
	}
}

export interface AccountCleanupOptions {
	opfsRootProvider?: () => Promise<OpfsDirectoryHandleLike | null>;
	retireTimeoutMs?: number;
}

export async function logout(options?: AccountCleanupOptions): Promise<void> {
	_lastWarmSendAuthMs = 0;
	await clearPendingQrHandoff();
	const retireTimeoutMs = options?.retireTimeoutMs ?? 3_000;
	// Sign-out retires and wipes this device, so the enrolled marker no longer describes it.
	forgetChatEnrollment(stripDidFragment(getChatEnrollment().did || readBrowserAuth()?.did || ''));
	if (isTauri) {
		await withBoundedTimeout(
			tauriInvoke('retire_current_device').catch(() => undefined),
			retireTimeoutMs
		);
		return tauriInvoke('logout');
	}

	const activeDid = stripDidFragment(readBrowserAuth()?.did ?? _workerDid ?? '');
	const sanitizedDid = activeDid ? sanitizeDid(activeDid) : undefined;
	_activeSubscriptions.clear();

	// Clear key package replenishment interval before tearing down Worker
	if (_replenishInterval) {
		clearInterval(_replenishInterval);
		_replenishInterval = null;
	}
	_replenishGate.reset();

	// Best-effort bounded device retirement + independent OAuth revocation BEFORE wiping local keys & OPFS DB.
	// Unconditionally purge `catmos-oauth-v1` (+ legacy credentials) in `finally` after worker termination
	// so neither a timed-out `retireCurrentDevice` (`acf_385072e2`) nor a queued worker task (`acf_6f82c856`)
	// can ever leave a restorable browser OAuth session.
	try {
		try {
			const w =
				_worker ??
				(activeDid
					? await callWorker((worker) => worker, { mode: 'raw', skipTrapReset: true })
					: null);
			if (w) {
				await withBoundedTimeout(
					(async () => {
						try {
							await w.stopBackgroundTasks();
						} catch {
							// Ignore timer stop warning
						}
						try {
							await w.retireCurrentDevice();
						} catch (e) {
							console.warn('[catmos] retireCurrentDevice skipped or failed during logout:', e);
						}
					})(),
					retireTimeoutMs
				);

				if (activeDid && typeof w.oauthLogout === 'function') {
					await withBoundedTimeout(
						(async () => {
							try {
								await w.oauthLogout(activeDid, getBrowserOAuthConfig());
							} catch (e) {
								console.warn('[catmos] oauthLogout warning during logout:', e);
							}
						})(),
						retireTimeoutMs
					);
				}

				await withBoundedTimeout(
					(async () => {
						try {
							await w.clearContentRootKey();
						} catch {
							// Ignore root key clear warning
						}
						try {
							await w.clearAuth();
						} catch {
							// Ignore auth clear warning
						}
						try {
							await w.closeUnifiedClient();
						} catch {
							// Ignore close warning
						}
					})(),
					Math.min(retireTimeoutMs, 1_000)
				);
			}
		} finally {
			terminateWorkerInstance();
			clearBrowserAuth();
			if (typeof sessionStorage !== 'undefined') {
				clearPendingOAuthLogin();
			}
		}
	} finally {
		await purgeBrowserOAuthIdb(sanitizedDid);
	}

	if (activeDid) {
		const didHash = await accountDidHashHex(activeDid);
		wipeBrowserDeviceId(didHash);
		await deleteAccountKeyStoreEntries(didHash, sanitizedDid);
		await purgeAccountOpfsDatabase(didHash, activeDid, options?.opfsRootProvider);
	}
}

export async function deleteAccountData(
	did?: string,
	options?: AccountCleanupOptions
): Promise<void> {
	const targetDid = stripDidFragment(did ?? readBrowserAuth()?.did ?? _workerDid ?? '');
	const sanitizedTargetDid = targetDid ? sanitizeDid(targetDid) : undefined;
	const timeoutMs = options?.retireTimeoutMs ?? 5_000;

	if (isTauri) {
		resetChatEnrollment();
		await tauriInvoke('delete_account_data', targetDid ? { did: targetDid } : undefined);
		if (targetDid) {
			setMlsOptedInForDid(targetDid, false);
			clearChatDataGenerationForDid(targetDid);
		}
		return;
	}

	// Fail-closed (`D-3`): remote OwnerMailbox, PDS mailboxKeys, mls-ds, and owned Space
	// deletes MUST succeed before we tear down the worker, opt-in flag, session, or local DB.
	// Any timeout or failure to open the unified worker rejects rather than resolving null.
	const optedIn = Boolean(targetDid && isMlsOptedInForDid(targetDid));
	if (!_worker && optedIn) {
		await withRequiredTimeout(
			ensureUnifiedBrowserClientOpen(targetDid),
			timeoutMs,
			'deleteAccountData(openUnifiedClient)'
		);
	}
	if (optedIn && !_worker) {
		throw new Error(
			'deleteAccountData failed: unified MLS worker unavailable; refusing to wipe local state before remote delete succeeds'
		);
	}
	if (_worker) {
		const w = _worker;
		await withRequiredTimeout(w.deleteAccountData(), timeoutMs, 'deleteAccountData(remoteDelete)');
		try {
			await w.clearContentRootKey?.();
		} catch {
			// Ignore post-delete cleanup warnings
		}
		if (targetDid && typeof w.oauthLogout === 'function') {
			try {
				await withBoundedTimeout(w.oauthLogout(targetDid, getBrowserOAuthConfig()), 3_000);
			} catch {
				// Ignore post-delete upstream revocation warning
			}
		}
		try {
			await w.clearAuth?.();
		} catch {
			// Ignore post-delete cleanup warnings
		}
		try {
			await w.closeUnifiedClient?.();
		} catch {
			// Ignore post-delete cleanup warnings
		}
	}

	try {
		if (_replenishInterval) {
			clearInterval(_replenishInterval);
			_replenishInterval = null;
		}
		_replenishGate.reset();
		_activeSubscriptions.clear();
		terminateWorkerInstance();

		forgetChatEnrollment(targetDid);
		clearBrowserAuth();
		if (typeof sessionStorage !== 'undefined') {
			clearPendingOAuthLogin();
		}
	} finally {
		await purgeBrowserOAuthIdb(sanitizedTargetDid);
	}

	if (targetDid) {
		clearChatDataGenerationForDid(targetDid);
		const didHash = await accountDidHashHex(targetDid);
		wipeBrowserDeviceId(didHash);
		await deleteAccountKeyStoreEntries(didHash, sanitizedTargetDid);
		await purgeAccountOpfsDatabase(didHash, targetDid, options?.opfsRootProvider);
	}
}

// ---------------------------------------------------------------------------
// Key package replenishment (browser only)
// ---------------------------------------------------------------------------

let _replenishInterval: ReturnType<typeof setInterval> | null = null;

const _replenishGate = createReplenishGate({
	run: async () => (await callWorker((w) => w.replenishKeyPackages())) as number | void
});

/**
 * Replenish MLS key packages. No-op in Tauri (desktop has its own monitor). Activation, the
 * timer and group creation all ask; the gate coalesces them, rests after success, stays quiet
 * for hours once the service reports a full inventory, and backs off other failures.
 */
export async function replenishKeyPackages(): Promise<void> {
	if (isTauri) return;
	await _replenishGate.request();
}

/** Start periodic key package replenishment (every 5 minutes). */
function startKeyPackageReplenishment(): void {
	if (_replenishInterval) return;
	_replenishInterval = setInterval(
		() => {
			replenishKeyPackages();
		},
		5 * 60 * 1000
	);
}

// ---------------------------------------------------------------------------
// Conversations
// ---------------------------------------------------------------------------

interface DirectRequestRow {
	request_id: string;
	conversation_id: string;
	sender_did: string;
	recipient_did: string;
	consent: string;
	payload_json: string;
}

export async function listDirectRequests(sync = false): Promise<DirectRequestRow[]> {
	return isTauri
		? await tauriInvoke<DirectRequestRow[]>('list_direct_requests', { sync })
		: ((await callWorker((w) => w.listDirectRequests())) as DirectRequestRow[]);
}

export function projectDirectRequests(
	items: Conversation[],
	rows: DirectRequestRow[]
): Conversation[] {
	// The SDK orders request snapshots newest first. A completed older request
	// must not override the current request for the same conversation.
	const seen = new Set<string>();
	const conversations = new Map<string, Conversation>(
		items.map((item) => {
			if (!item.directRequest) return [item.id, item] as const;
			const { directRequest: _previous, ...conversation } = item;
			return [item.id, conversation] as const;
		})
	);
	for (const row of rows) {
		if (seen.has(row.conversation_id)) continue;
		seen.add(row.conversation_id);
		const consent =
			row.consent === 'incoming_pending'
				? 'incomingPending'
				: row.consent === 'outgoing_pending'
					? 'outgoingPending'
					: row.consent;
		if (['declined', 'closed', 'expired'].includes(consent)) {
			conversations.delete(row.conversation_id);
			continue;
		}
		if (
			consent !== 'incomingPending' &&
			consent !== 'outgoingPending' &&
			consent !== 'openingUnavailable'
		)
			continue;
		const outgoing = consent === 'outgoingPending';
		const conversation = conversations.get(row.conversation_id) ?? {
			id: row.conversation_id,
			displayName: outgoing ? row.recipient_did : row.sender_did,
			members: [row.sender_did, row.recipient_did],
			unreadCount: outgoing ? 0 : 1,
			isGroup: false
		};
		let preview = '';
		try {
			const opening = JSON.parse(row.payload_json);
			if (typeof opening?.text === 'string') preview = opening.text;
		} catch {
			// The opening may be unavailable on this device.
		}
		conversations.set(conversation.id, {
			...conversation,
			directRequest: {
				id: row.request_id,
				consent,
				senderDid: row.sender_did,
				preview
			}
		});
	}
	return [...conversations.values()];
}

export async function resolveDirectRequest(requestId: string, accept: boolean): Promise<void> {
	if (isTauri) {
		return tauriInvoke(accept ? 'accept_direct_request' : 'decline_direct_request', { requestId });
	}
	await callWorker((worker) =>
		accept ? worker.acceptDirectRequest(requestId) : worker.declineDirectRequest(requestId)
	);
}

export async function getConversations(sync = true): Promise<Conversation[]> {
	const [items, requests] = await Promise.all([
		isTauri
			? tauriInvoke<Conversation[]>('get_conversations', { sync })
			: (callWorker((w) => w.listConversations(sync)) as Promise<Conversation[]>),
		listDirectRequests(false)
	]);
	return projectDirectRequests(items, requests);
}

export async function createGroup(
	name: string,
	memberDids: string[],
	description?: string
): Promise<Conversation> {
	let item: Conversation;
	if (isTauri) {
		item = await tauriInvoke<Conversation>('create_group', { name, memberDids, description });
	} else {
		await replenishKeyPackages();
		item = (await callWorker((w) =>
			w.createConversation(name, memberDids, description)
		)) as Conversation;
	}
	if (name.trim() || memberDids.length !== 1) return item;
	const items = projectDirectRequests([item], await listDirectRequests());
	return items.find((conversation) => conversation.id === item.id) ?? item;
}

export async function subscribeConversation(
	conversationId: string,
	onMessage?: (msg: unknown) => void,
	onEvent?: (event: unknown) => void,
	onStatus?: (status: unknown) => void,
	cursor?: string
): Promise<void> {
	if (isTauri) {
		return tauriInvoke('subscribe_conversation', { conversationId, cursor });
	}
	await callWorker(async (w) => {
		const entry: ActiveConversationSubscription = { onMessage, onEvent, onStatus, cursor };
		_activeSubscriptions.set(conversationId, entry);
		await w.subscribe(
			conversationId,
			proxy(bindSubscriptionCallback(w, conversationId, entry, onMessage)),
			proxy(bindSubscriptionCallback(w, conversationId, entry, onEvent)),
			proxy(bindSubscriptionCallback(w, conversationId, entry, onStatus)),
			cursor
		);
		if (_worker === w) {
			_subscriptionsWorker = w;
		}
	});
}

export async function unsubscribeConversation(conversationId: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('unsubscribe_conversation', { conversationId });
	}
	_activeSubscriptions.delete(conversationId);
	if (!_worker) return;
	await callWorker((w) => w.unsubscribe(conversationId), { mode: 'raw' });
}

/**
 * Open a global WebSocket that receives events for every conversation the
 * signed-in user belongs to. On Tauri this invokes the native command; on web
 * it delegates to the worker's wildcard `'*'` subscription. Call once after login.
 */
export async function subscribeAllEvents(
	onMessage?: (msg: unknown) => void,
	onEvent?: (event: unknown) => void,
	onStatus?: (status: unknown) => void,
	cursor?: string
): Promise<void> {
	if (isTauri) {
		return tauriInvoke('subscribe_all_events');
	}
	await callWorker(async (w) => {
		const entry: ActiveConversationSubscription = { onMessage, onEvent, onStatus, cursor };
		_activeSubscriptions.set('*', entry);
		await w.subscribe(
			'*',
			proxy(bindSubscriptionCallback(w, '*', entry, onMessage)),
			proxy(bindSubscriptionCallback(w, '*', entry, onEvent)),
			proxy(bindSubscriptionCallback(w, '*', entry, onStatus)),
			cursor
		);
		if (_worker === w) {
			_subscriptionsWorker = w;
		}
	});
}

export async function unsubscribeAllEvents(): Promise<void> {
	if (isTauri) {
		return tauriInvoke('unsubscribe_all_events');
	}
	_activeSubscriptions.delete('*');
	if (!_worker) return;
	await callWorker((w) => w.unsubscribe('*'), { mode: 'raw' });
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

let _lastWarmSendAuthMs = 0;
const WARM_SEND_AUTH_UI_THROTTLE_MS = 25_000;

/**
 * Pre-warm a bounded 1-slot, single-use (`<40s` max age, never reused — `ENFORCE_JTI=true`
 * compliant) `getServiceAuth(lxm="blue.catbird.chat.sendMessage")` token so the next live
 * message send completes in 1 WAN RTT instead of 2 WAN RTTs (`WP-4`).
 */
export async function warmSendServiceAuth(conversationId?: string): Promise<boolean> {
	const now = Date.now();
	if (_lastWarmSendAuthMs > 0 && now - _lastWarmSendAuthMs < WARM_SEND_AUTH_UI_THROTTLE_MS) {
		return true;
	}
	try {
		if (isTauri) {
			const ok = Boolean(await tauriInvoke('warm_send_service_auth', { conversationId }));
			if (ok) _lastWarmSendAuthMs = Date.now();
			return ok;
		}
		if (!_worker) return false;
		const ok = Boolean(
			await callWorker(
				async (w) => {
					const dyn = w as unknown as { warmSendServiceAuth?: () => Promise<boolean> };
					if (typeof dyn.warmSendServiceAuth !== 'function') return false;
					return dyn.warmSendServiceAuth();
				},
				{ mode: 'raw' }
			)
		);
		if (ok) _lastWarmSendAuthMs = Date.now();
		return ok;
	} catch {
		return false;
	}
}

export async function sendMessage(conversationId: string, content: string): Promise<Message> {
	_lastWarmSendAuthMs = 0;
	if (isTauri) {
		return tauriInvoke('send_message', { conversationId, content });
	}
	return callWorker((w) => w.sendMessage(conversationId, content)) as Promise<Message>;
}

export async function sendImage(
	conversationId: string,
	content: string,
	data: Uint8Array,
	contentType: string,
	width: number,
	height: number,
	altText?: string,
	reply?: ReplyReference
): Promise<Message> {
	_lastWarmSendAuthMs = 0;
	if (isTauri) {
		const meta: SendImageIpcMeta = {
			conversationId,
			content,
			contentType,
			width,
			height,
			altText,
			reply
		};
		return tauriInvoke<Message>('send_image', data, {
			headers: { 'x-catmos-meta': encodeIpcMetaHeader(meta) }
		});
	}
	const transferable = toTransferableBytes(data);
	return callWorker((w) =>
		w.sendImage(
			conversationId,
			content,
			transfer(transferable, [transferable.buffer]),
			contentType,
			width,
			height,
			altText,
			reply
		)
	) as Promise<Message>;
}

export async function getMessages(
	conversationId: string,
	before?: string,
	markRead = true,
	limit?: number
): Promise<Message[]> {
	if (isTauri) {
		return tauriInvoke('get_messages', { conversationId, before, markRead });
	}
	return callWorker((w) =>
		limit === undefined
			? w.getMessages(conversationId, before, markRead)
			: w.getMessages(conversationId, before, markRead, limit)
	) as Promise<Message[]>;
}

export const MAX_CONCURRENT_ATTACHMENT_FETCHES = 4;
let _activeAttachmentFetches = 0;
const _attachmentWaiters: Array<{
	grant: () => void;
	reject: (reason: unknown) => void;
	cleanupAbort?: () => void;
}> = [];

function releaseAttachmentSlot(): void {
	_activeAttachmentFetches = Math.max(0, _activeAttachmentFetches - 1);
	while (
		_attachmentWaiters.length > 0 &&
		_activeAttachmentFetches < MAX_CONCURRENT_ATTACHMENT_FETCHES
	) {
		const next = _attachmentWaiters.shift()!;
		next.cleanupAbort?.();
		_activeAttachmentFetches += 1;
		next.grant();
	}
}

export async function withAttachmentFetchSlot<T>(
	fn: () => Promise<T>,
	signal?: AbortSignal
): Promise<T> {
	if (signal?.aborted) {
		throw signal.reason ?? new DOMException('Attachment fetch aborted', 'AbortError');
	}
	if (_activeAttachmentFetches >= MAX_CONCURRENT_ATTACHMENT_FETCHES) {
		await new Promise<void>((resolve, reject) => {
			const entry: {
				grant: () => void;
				reject: (reason: unknown) => void;
				cleanupAbort?: () => void;
			} = { grant: resolve, reject };
			if (signal) {
				const onAbort = () => {
					const idx = _attachmentWaiters.indexOf(entry);
					if (idx >= 0) {
						_attachmentWaiters.splice(idx, 1);
					}
					reject(signal.reason ?? new DOMException('Attachment fetch aborted', 'AbortError'));
				};
				signal.addEventListener('abort', onAbort, { once: true });
				entry.cleanupAbort = () => signal.removeEventListener('abort', onAbort);
			}
			_attachmentWaiters.push(entry);
		});
	} else {
		_activeAttachmentFetches += 1;
	}
	try {
		if (signal?.aborted) {
			throw signal.reason ?? new DOMException('Attachment fetch aborted', 'AbortError');
		}
		return await fn();
	} finally {
		releaseAttachmentSlot();
	}
}

export async function getImageAttachment(
	image: ImageAttachment,
	signal?: AbortSignal
): Promise<string> {
	if (!isSafeAttachmentBlobId(image.blobId)) {
		throw new Error('Invalid image attachment locator');
	}
	const declaredSize = Number(image.size ?? 0);
	if (Number.isFinite(declaredSize) && declaredSize > MAX_IMAGE_ATTACHMENT_BYTES + 64) {
		throw new Error(
			`Image attachment exceeds maximum allowed size (${declaredSize} > ${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
		);
	}
	return mediaCache.getOrLoad(
		{ blobId: image.blobId, sha256: image.sha256 ?? '' },
		(loadSignal) =>
			withAttachmentFetchSlot(async () => {
				if (!isTauri && image.blobId.startsWith('demo:')) {
					const url = (await callWorker((w) =>
						w.getImageAttachment(
							image.blobId,
							image.keyB64,
							image.ivB64,
							image.sha256,
							sanitizeRasterImageMime(image.contentType)
						)
					)) as string;
					return { url, byteLength: declaredSize > 0 ? declaredSize : url.length };
				}
				const keyBytes = decodeBase64Bytes(image.keyB64);
				const ivBytes = decodeBase64Bytes(image.ivB64);
				const bytes = await fetchAndDecryptBlob(
					image.blobId,
					keyBytes,
					ivBytes,
					image.sha256,
					declaredSize > 0 ? declaredSize : undefined
				);
				if (loadSignal.aborted) {
					throw loadSignal.reason ?? new DOMException('Attachment fetch aborted', 'AbortError');
				}
				const safeMime = sanitizeRasterImageMime(image.contentType);
				const blob = new Blob([bytes as BlobPart], { type: safeMime });
				return {
					url: URL.createObjectURL(blob),
					byteLength: bytes.byteLength
				};
			}, loadSignal),
		signal
	);
}

function resolveAttachmentKeyBytes(
	raw: Uint8Array | number[] | undefined,
	b64?: string
): Uint8Array {
	if (raw instanceof Uint8Array && raw.byteLength > 0) return raw;
	if (Array.isArray(raw) && raw.length > 0) return new Uint8Array(raw);
	return b64 ? decodeBase64Bytes(b64) : new Uint8Array();
}

export async function getAudioAttachment(
	audio: AudioAttachment,
	signal?: AbortSignal
): Promise<string> {
	if (!isSafeAttachmentBlobId(audio.blobId)) {
		throw new Error('Invalid audio attachment locator');
	}
	const declaredSize = Number(audio.size ?? 0);
	if (Number.isFinite(declaredSize) && declaredSize > MAX_IMAGE_ATTACHMENT_BYTES + 64) {
		throw new Error(
			`Voice attachment exceeds maximum allowed size (${declaredSize} > ${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
		);
	}
	return mediaCache.getOrLoad(
		{ blobId: audio.blobId, sha256: audio.sha256 ?? '' },
		(loadSignal) =>
			withAttachmentFetchSlot(async () => {
				const keyBytes = resolveAttachmentKeyBytes(audio.key, audio.keyB64);
				const ivBytes = resolveAttachmentKeyBytes(audio.iv, audio.ivB64);
				const bytes = await fetchAndDecryptBlob(
					audio.blobId,
					keyBytes,
					ivBytes,
					audio.sha256,
					declaredSize > 0 ? declaredSize : undefined
				);
				if (loadSignal.aborted) {
					throw loadSignal.reason ?? new DOMException('Attachment fetch aborted', 'AbortError');
				}
				const safeMime = sanitizeAudioMime(audio.contentType);
				const blob = new Blob([bytes as BlobPart], { type: safeMime });
				return {
					url: URL.createObjectURL(blob),
					byteLength: bytes.byteLength
				};
			}, loadSignal),
		signal
	);
}

export async function fetchNewMessages(conversationId: string, limit?: number): Promise<Message[]> {
	if (isTauri) {
		return tauriInvoke('fetch_new_messages', { conversationId });
	}
	return callWorker((w) =>
		limit === undefined
			? w.fetchNewMessages(conversationId)
			: w.fetchNewMessages(conversationId, limit)
	) as Promise<Message[]>;
}

export async function sendReaction(
	conversationId: string,
	messageId: string,
	emoji: string,
	action: 'add' | 'remove'
): Promise<void> {
	_lastWarmSendAuthMs = 0;
	if (isTauri) {
		return tauriInvoke('send_reaction', { conversationId, messageId, emoji, action });
	}
	return callWorker((w) =>
		w.sendReaction(conversationId, messageId, emoji, action)
	) as Promise<void>;
}

export async function sendTyping(conversationId: string, isTyping: boolean): Promise<void> {
	if (isTauri) {
		return tauriInvoke('send_typing', { conversationId, isTyping });
	}
	return callWorker((w) => w.sendTyping(conversationId, isTyping)) as Promise<void>;
}

export async function updateCursor(conversationId: string, cursor: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('update_cursor', { conversationId, cursor });
	}
	return callWorker((w) => w.updateCursor(conversationId, cursor)) as Promise<void>;
}

// ---------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------

export async function addGroupMembers(conversationId: string, memberDids: string[]): Promise<void> {
	if (isTauri) {
		return tauriInvoke('add_group_members', { conversationId, memberDids });
	}
	return callWorker((w) => w.addGroupMembers(conversationId, memberDids)) as Promise<void>;
}

export async function getGroupMembers(conversationId: string): Promise<GroupMember[]> {
	if (isTauri) {
		return tauriInvoke('get_group_members', { conversationId });
	}
	return callWorker((w) => w.getMembers(conversationId)) as Promise<GroupMember[]>;
}

export async function promoteMember(conversationId: string, targetDid: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('promote_member', { conversationId, targetDid });
	}
	return callWorker((w) => {
		const fn = requireWorkerMethod(w, 'promoteMember');
		return fn(conversationId, targetDid);
	}) as Promise<void>;
}

export async function demoteMember(conversationId: string, targetDid: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('demote_member', { conversationId, targetDid });
	}
	return callWorker((w) => {
		const fn = requireWorkerMethod(w, 'demoteMember');
		return fn(conversationId, targetDid);
	}) as Promise<void>;
}

export async function removeGroupMember(conversationId: string, targetDid: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('remove_group_member', { conversationId, targetDid });
	}
	return callWorker((w) => w.removeParticipants(conversationId, targetDid)) as Promise<void>;
}

// ---------------------------------------------------------------------------
// Profiles & Search
// ---------------------------------------------------------------------------

export async function getProfiles(dids: string[]): Promise<ProfileView[]> {
	if (isTauri) {
		return tauriInvoke('get_profiles', { dids });
	}
	return callWorker((w) => w.getProfiles(dids), { mode: 'raw' }) as Promise<ProfileView[]>;
}

export async function searchUsers(query: string): Promise<SearchResult[]> {
	if (isTauri) {
		return tauriInvoke('search_users', { query });
	}
	return callWorker((w) => w.searchUsers(query)) as Promise<SearchResult[]>;
}

async function searchLoadedMessages(query: string): Promise<SearchHit[]> {
	const { get } = await import('svelte/store');
	const { messages } = await import('#lib/stores/messages.ts');
	const { conversations } = await import('#lib/stores/conversations.ts');
	const state = get(messages);
	const convoState = get(conversations);
	const lowerQuery = query.toLowerCase();
	const hits: SearchHit[] = [];

	for (const [conversationId, msgs] of state.byConversation) {
		const convo = convoState.items.find((c) => c.id === conversationId);
		const conversationName = convo?.displayName ?? conversationId;
		for (const msg of msgs) {
			if (msg.content.toLowerCase().includes(lowerQuery)) {
				hits.push({
					messageId: msg.id,
					conversationId,
					conversationName,
					senderDid: msg.senderDid,
					content: msg.content,
					timestamp: msg.timestamp
				});
			}
		}
	}

	return hits.sort((a, b) => new Date(b.timestamp).getTime() - new Date(a.timestamp).getTime());
}

export async function searchMessages(query: string): Promise<SearchHit[]> {
	if (isTauri) {
		return tauriInvoke('search_messages', { query });
	}
	if (!query.trim()) {
		return [];
	}
	const workerHits = await callWorker((w) =>
		typeof w.searchMessages === 'function' ? w.searchMessages(query) : null
	);
	if (workerHits !== null && workerHits !== undefined) {
		return workerHits;
	}
	// Fallback for older WASM bundles where WasmMlsClient.searchMessages is unavailable.
	return searchLoadedMessages(query);
}

export async function checkOptInStatus(dids: string[]): Promise<OptInStatus[]> {
	if (isTauri) {
		return tauriInvoke('check_opt_in_status', { dids });
	}
	const saved = readBrowserAuth();
	return callWorker((w) =>
		w.checkOptInStatus(dids, {
			did: saved?.did,
			homeDsDid: HOME_DS_DID,
			homeDsEndpoint: HOME_DS_URL,
			oauthConfig: getBrowserOAuthConfig()
		})
	) as Promise<OptInStatus[]>;
}

// ---------------------------------------------------------------------------
// Group Metadata
// ---------------------------------------------------------------------------

export async function getGroupMetadata(conversationId: string): Promise<GroupMetadataView | null> {
	if (isTauri) {
		return tauriInvoke('get_group_metadata', { conversationId });
	}
	const result = await callWorker((w) => w.getGroupMetadata(conversationId));
	if (!result) return null;
	const parsed = typeof result === 'string' ? JSON.parse(result) : result;
	// MLS metadata cutover: WASM now returns `title` / `avatarBytesBase64`;
	// remap to the legacy `GroupMetadataView` shape for shared UI compat.
	if (parsed && typeof parsed === 'object') {
		return {
			name: parsed.title ?? parsed.name,
			description: parsed.description,
			avatarHash: parsed.avatarBytesBase64 ?? parsed.avatarHash
		} as GroupMetadataView;
	}
	return parsed;
}

export async function leaveConversation(conversationId: string): Promise<void> {
	if (isTauri) {
		return tauriInvoke('leave_conversation', { conversationId });
	}
	return callWorker((w) => w.leaveConversation(conversationId)) as Promise<void>;
}

export async function updateGroupMetadata(
	conversationId: string,
	name?: string,
	description?: string,
	avatarHash?: string,
	avatarBlobLocator?: string,
	avatarContentType?: string
): Promise<void> {
	if (isTauri) {
		// Tauri now uses Phase A.2 encrypted update — accepts avatar
		// locator + content-type, not a content-addressed hash. Old
		// callers passing only `avatarHash` get null avatar fields
		// (rename / description still work; avatar must be uploaded
		// via a separate flow once available on desktop).
		void avatarHash;
		return tauriInvoke('update_group_metadata', {
			conversationId,
			name,
			description,
			avatarBlobLocator: avatarBlobLocator ?? null,
			avatarContentType: avatarContentType ?? null
		});
	}
	// MLS metadata cutover: WASM `update_group_metadata` takes the richer
	// (title, description, avatarBlobLocator, avatarContentType, avatarBytes)
	// shape. The legacy `avatarHash` arg was a content-addressed locator hint
	// that's no longer meaningful — the encrypted blob path uses fresh UUID
	// locators per upload. We pass it through as the locator so callers
	// that still send a hash work, but new callers should pass the avatar
	// bytes directly via the worker `updateGroupMetadata` method.
	void avatarHash;
	await callWorker((w) =>
		(
			w as unknown as {
				updateGroupMetadata: (
					c: string,
					t: string | null,
					d: string | null,
					al: string | null,
					act: string | null,
					ab: Uint8Array | null
				) => Promise<unknown>;
			}
		).updateGroupMetadata(conversationId, name ?? null, description ?? null, null, null, null)
	);
}

// ---------------------------------------------------------------------------
// Group Reset
// ---------------------------------------------------------------------------

export async function resetGroup(
	conversationId: string,
	reason?: string
): Promise<Record<string, unknown>> {
	void conversationId;
	void reason;
	throw new Error("Group reset isn't needed. Use Verify and re-index in Backup settings instead");
}

// ---------------------------------------------------------------------------
// Spam Reporting
// ---------------------------------------------------------------------------

export async function reportSpam(
	conversationId: string,
	reportedDid: string,
	reason?: string
): Promise<void> {
	if (isTauri) {
		return tauriInvoke('report_spam', { conversationId, reportedDid, reason });
	}
	const saved = readBrowserAuth();
	const actorDid = resolveEffectiveBrowserMlsDid(saved);
	if (!actorDid) throw new Error('Not authenticated');
	const body: Record<string, string> = { convoId: conversationId, reportedDid };
	if (reason) body.reason = reason;
	const serviceJwt = await mintChatServiceAuthToken(actorDid, 'blue.catbird.chat.reportSpam');
	const resp = await fetch(`${HOME_DS_URL}/xrpc/blue.catbird.chat.reportSpam`, {
		method: 'POST',
		headers: {
			'Content-Type': 'application/json',
			Authorization: `Bearer ${serviceJwt}`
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
//
// Both runtimes call `com.atproto.repo.createRecord` / `listRecords` directly
// against the user's PDS with DPoP-bound OAuth credentials via Petrel.
// ---------------------------------------------------------------------------

import { deleteBlockViaPdsExchange, extractBlockRecordKey } from './blocks.ts';
import {
	addBlockedDidToCache,
	getBlockCacheActiveDid,
	getBlockCacheSessionGeneration,
	readCachedBlocks,
	removeBlockedDidFromCache,
	writeCachedBlocks
} from './block-cache.ts';

export { extractBlockRecordKey };

/** The account whose block list applies: the approving member in a group session, else the signed-in account. */
function browserBlockAccountDid(): string | null {
	const saved = readBrowserAuth();
	return stripDidFragment(saved?.approvingMemberDid || saved?.did) || null;
}

function resolveActiveBlockAccountDid(): string | null {
	return getBlockCacheActiveDid() ?? browserBlockAccountDid();
}

function isSameBlockCacheSession(expectedDid: string | null, expectedGen: number): boolean {
	if (!expectedDid) return false;
	return (
		getBlockCacheSessionGeneration() === expectedGen &&
		resolveActiveBlockAccountDid() === expectedDid
	);
}

/**
 * Publish an `app.bsky.graph.block` record for `targetDid`.
 */
export async function createBlock(targetDid: string): Promise<void> {
	if (isTauri) {
		const activeDid = resolveActiveBlockAccountDid();
		const sessionGen = getBlockCacheSessionGeneration();
		await tauriInvoke<string>('create_block', { subjectDid: targetDid });
		if (isSameBlockCacheSession(activeDid, sessionGen)) {
			addBlockedDidToCache(activeDid, targetDid);
		}
		return;
	}
	const saved = readBrowserAuth();
	if (!saved) throw new Error('Not authenticated');
	const actorDid = resolveEffectiveBrowserMlsDid(saved);
	if (!actorDid) throw new Error('Not authenticated');
	const savedBareDid = stripDidFragment(actorDid) || null;
	const sessionGen = getBlockCacheSessionGeneration();
	const body = {
		repo: actorDid,
		collection: 'app.bsky.graph.block',
		record: {
			$type: 'app.bsky.graph.block',
			subject: targetDid,
			createdAt: new Date().toISOString()
		}
	};
	const resp = await callWorker(
		(w) =>
			w.oauthPdsExchange(
				actorDid,
				'POST',
				'/xrpc/com.atproto.repo.createRecord',
				[],
				new TextEncoder().encode(JSON.stringify(body)),
				'application/json',
				getBrowserOAuthConfig()
			),
		{ mode: 'auth' }
	);
	if (resp.status < 200 || resp.status >= 300) {
		const text = new TextDecoder().decode(resp.body);
		throw new Error(`createBlock failed: ${resp.status} ${text}`);
	}
	if (
		isSameBlockCacheSession(savedBareDid, sessionGen) &&
		browserBlockAccountDid() === savedBareDid
	) {
		addBlockedDidToCache(savedBareDid, targetDid);
	}
}

/**
 * List every DID currently blocked by the authenticated user by paginating
 * `com.atproto.repo.listRecords` over the `app.bsky.graph.block` collection.
 * Returns a unique Set of subject DIDs, serving fresh per-account in-memory
 * cached results within the block-cache TTL unless `forceRefresh` is requested.
 */
export async function listOwnBlocks(opts?: { forceRefresh?: boolean }): Promise<Set<string>> {
	const activeDid = resolveActiveBlockAccountDid();
	const sessionGen = getBlockCacheSessionGeneration();
	if (!opts?.forceRefresh && activeDid) {
		const cached = readCachedBlocks(activeDid);
		if (cached.status === 'fresh') {
			return cached.blocks;
		}
	}

	const blocked = new Set<string>();
	if (isTauri) {
		const dids = await tauriInvoke<string[]>('list_own_blocks');
		for (const d of dids) blocked.add(d);
		if (isSameBlockCacheSession(activeDid, sessionGen)) {
			writeCachedBlocks(activeDid, blocked);
		}
		return blocked;
	}
	const saved = readBrowserAuth();
	if (!saved) return blocked;
	const actorDid = resolveEffectiveBrowserMlsDid(saved);
	if (!actorDid) return blocked;
	const savedBareDid = stripDidFragment(actorDid) || null;

	let cursor: string | undefined;
	// Safety cap to prevent runaway pagination (1000 entries * 100 per page = 100k DIDs).
	for (let page = 0; page < 1000; page++) {
		const params = new URLSearchParams({
			repo: actorDid,
			collection: 'app.bsky.graph.block',
			limit: '100'
		});
		if (cursor) params.set('cursor', cursor);
		const resp = await callWorker(
			(w) =>
				w.oauthPdsExchange(
					actorDid,
					'GET',
					`/xrpc/com.atproto.repo.listRecords?${params.toString()}`,
					[],
					null,
					null,
					getBrowserOAuthConfig()
				),
			{ mode: 'auth' }
		);
		if (resp.status < 200 || resp.status >= 300) {
			const text = new TextDecoder().decode(resp.body);
			throw new Error(`listOwnBlocks failed: ${resp.status} ${text}`);
		}
		const data = JSON.parse(new TextDecoder().decode(resp.body)) as {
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
	if (
		isSameBlockCacheSession(savedBareDid, sessionGen) &&
		browserBlockAccountDid() === savedBareDid
	) {
		writeCachedBlocks(savedBareDid, blocked);
	}
	return blocked;
}

/**
 * Remove all `app.bsky.graph.block` records authored by the authenticated user
 * whose `subject` matches `targetDid`. Returns the count of deleted records.
 */
export async function deleteBlock(targetDid: string): Promise<number> {
	const cleanTarget = stripDidFragment(targetDid) || targetDid.trim();
	if (!cleanTarget) throw new Error('Invalid target DID');
	if (isTauri) {
		const activeDid = resolveActiveBlockAccountDid();
		const sessionGen = getBlockCacheSessionGeneration();
		const deleted = await tauriInvoke<number>('delete_block', { subjectDid: cleanTarget });
		if (isSameBlockCacheSession(activeDid, sessionGen)) {
			removeBlockedDidFromCache(activeDid, cleanTarget);
		}
		return deleted;
	}
	const saved = readBrowserAuth();
	if (!saved) throw new Error('Not authenticated');
	const actorDid = resolveEffectiveBrowserMlsDid(saved);
	if (!actorDid) throw new Error('Not authenticated');
	const savedBareDid = stripDidFragment(actorDid) || null;
	const sessionGen = getBlockCacheSessionGeneration();
	const cfg = getBrowserOAuthConfig();
	const deleted = await deleteBlockViaPdsExchange(
		actorDid,
		cleanTarget,
		(method, path, body, contentType) =>
			callWorker((w) => w.oauthPdsExchange(actorDid, method, path, [], body, contentType, cfg), {
				mode: 'auth'
			})
	);
	if (
		isSameBlockCacheSession(savedBareDid, sessionGen) &&
		browserBlockAccountDid() === savedBareDid
	) {
		removeBlockedDidFromCache(savedBareDid, cleanTarget);
	}
	return deleted;
}

// ---------------------------------------------------------------------------
// Voice Messages
// ---------------------------------------------------------------------------

export async function sendVoice(
	conversationId: string,
	audioData: Uint8Array,
	contentType: string,
	durationMs: number,
	waveform: number[],
	transcript?: string
): Promise<Message> {
	_lastWarmSendAuthMs = 0;
	const boundedWaveform = normalizeWaveform(waveform, MAX_WAVEFORM_SEND_SAMPLES);
	if (isTauri) {
		const meta: SendVoiceIpcMeta = {
			conversationId,
			durationMs,
			waveform: boundedWaveform,
			contentType,
			transcript
		};
		return tauriInvoke<Message>('send_voice', audioData, {
			headers: { 'x-catmos-meta': encodeIpcMetaHeader(meta) }
		});
	}
	const transferable = toTransferableBytes(audioData);
	return callWorker((w) =>
		w.sendVoice(
			conversationId,
			transfer(transferable, [transferable.buffer]),
			contentType,
			durationMs,
			boundedWaveform,
			transcript
		)
	) as Promise<Message>;
}

export async function fetchAndDecryptBlob(
	blobId: string,
	key: Uint8Array | number[],
	iv: Uint8Array | number[],
	sha256: string,
	declaredSize?: number
): Promise<Uint8Array> {
	if (!isSafeAttachmentBlobId(blobId)) {
		throw new Error('Invalid attachment locator');
	}
	const normalizedDeclared =
		typeof declaredSize === 'number' && Number.isFinite(declaredSize) && declaredSize > 0
			? Math.trunc(declaredSize)
			: 0;
	if (normalizedDeclared > MAX_IMAGE_ATTACHMENT_BYTES + 64) {
		throw new Error(
			`Attachment exceeds maximum allowed size (${normalizedDeclared} > ${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
		);
	}
	const keyBytes = key instanceof Uint8Array ? key : new Uint8Array(key);
	const ivBytes = iv instanceof Uint8Array ? iv : new Uint8Array(iv);
	let out: Uint8Array;
	if (isTauri) {
		const raw = await tauriInvoke<ArrayBuffer | Uint8Array>('fetch_and_decrypt_blob', {
			blobId,
			keyB64: encodeBase64Bytes(keyBytes),
			ivB64: encodeBase64Bytes(ivBytes),
			sha256,
			declaredSize: normalizedDeclared > 0 ? normalizedDeclared : undefined
		});
		out = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
	} else {
		const keyTransfer = keyBytes.slice();
		const ivTransfer = ivBytes.slice();
		out = (await callWorker((w) =>
			w.fetchAndDecryptBlob(
				blobId,
				transfer(keyTransfer, [keyTransfer.buffer]),
				transfer(ivTransfer, [ivTransfer.buffer]),
				sha256,
				normalizedDeclared
			)
		)) as Uint8Array;
	}
	if (out.byteLength > MAX_IMAGE_ATTACHMENT_BYTES) {
		throw new Error(
			`Decrypted attachment exceeds maximum allowed size (${out.byteLength} > ${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
		);
	}
	if (normalizedDeclared > 0 && out.byteLength > normalizedDeclared) {
		throw new Error(
			`Decrypted attachment (${out.byteLength} bytes) exceeds declared size (${normalizedDeclared} bytes)`
		);
	}
	return out;
}

// ---------------------------------------------------------------------------
// Layer 3 quarantine (Tauri-only; catbird-mls-web hasn't shipped this surface)
// ---------------------------------------------------------------------------

import type { QuarantineState } from './tauri';

/**
 * Snapshot quarantine state for a conversation, used by the conversation
 * view to gate the composer + show the banner on first paint after restart.
 * Returns `null` when the conversation is not quarantined.
 *
 * Browser/WASM: returns `null` until catbird-mls-web exposes the same
 * surface — quarantine cascades cannot harm a browser tab today since the
 * WASM client doesn't run the orchestrator (catmos web uses a thinner facade).
 */
export async function getQuarantineState(conversationId: string): Promise<QuarantineState | null> {
	void conversationId;
	return null;
}

/**
 * User-confirmed manual reset. Reports the deliberate vote to the server's
 * A7 reset pyramid AND clears local quarantine state. The follow-up
 * server-pushed `groupResetEvent` is handled by the existing
 * `mls:group-reset` listener in `+page.svelte`.
 */
export async function confirmManualReset(conversationId: string): Promise<void> {
	void conversationId;
	throw new Error('confirmManualReset is not yet implemented in this build');
}

// ---------------------------------------------------------------------------
// Unified Clean-Slate Labyrinth 1.1 & Spaces Eligibility (`Spec §6.3`, `D4`, `I15`, `I16`)
// ---------------------------------------------------------------------------

export interface LabyrinthDeviceMetadataView {
	device_id: string;
	device_name?: string;
	signature_public_key?: number[] | Uint8Array;
	key_id?: string;
	auth_generation?: number;
	status?: 'active' | 'pending_approval' | 'dormant' | 'pds_only' | 'ds_unavailable' | 'revoked';
	pending_approval?: boolean;
	is_current?: boolean;
	/** The name `RegisteredDeviceInfo` (catbird-mls) serializes. */
	is_current_device?: boolean;
	/** True when the device is unrecognized locally or present only on the PDS (`P0 S4`). */
	unrecognized?: boolean;
	verification_tier?: string | null;
	last_active_at?: string | null;
	dormant_at?: string | null;
}

export interface PasskeyBundleView {
	virtual_device_id?: string;
	credential_id: number[];
	rp_id?: string | null;
	created_at?: string | null;
}

export interface OtcInitiatedPairingView {
	session_id_hex: string;
	six_digit_code: string;
	formatted_code: string;
	expires_at_ms: number;
	initiator_mlkem768_ek_len: number;
}

export type OtcPairingPollOutcomeView =
	| 'WaitingForApproval'
	| 'Expired'
	| 'WrongCode'
	| { Completed: OtcPairingCompletionView }
	| { status: 'waiting_for_approval' | 'expired' | 'wrong_code' }
	| { status: 'completed'; completion: OtcPairingCompletionView };

export interface PendingOtcSessionView {
	session_id_hex: string;
	initiator_device_key_pubkey: number[];
	created_at_ms: number;
	expires_at_ms: number;
}

export interface PeerRepinProposalView {
	did: string;
	previous_seq: number;
	old_safety_number: string;
	offered_seq: number;
	offered_head_hex: string;
	safety_number: string;
	eligible_at_ms: number;
	hold_remaining_ms: number;
}

export interface WitnessCrossCheckReportView {
	witness_available: boolean;
	anomalies_detected: boolean;
	missing_from_pds_devices: string[];
	divergent_device_keys: string[];
	recorded_anomalies: string[];
}

export interface PartridgeAppHandoffView {
	partridge_epoch_root: string;
	sibling_approve_sig: string;
	sibling_leaf_cert_json: string;
}

export interface QrRendezvousStartView {
	channelUrl: string;
	qrJson: string;
	expiresIn: number;
	jkt: string;
}

export interface QrRendezvousPollView {
	stage: 'waiting' | 'check_code' | 'completed' | 'oauth_required' | 'expired';
	checkCode?: string | null;
	did?: string | null;
	appHandoff?: PartridgeAppHandoffView | null;
}

export interface QrRendezvousScannedView {
	channelUrl: string;
	checkCode: string;
	deviceLabel?: string | null;
	requestedJkt: string;
}

export interface QrRendezvousConfirmView {
	channelUrl: string;
	handoffSent: boolean;
}

export interface LabyrinthRotationExclusionView {
	device_key_hex?: string | null;
	reason: string;
	recovery_method?: string | null;
}

export interface LabyrinthBackupStatusView {
	backup_enabled: boolean;
	mailbox_space_uri: string;
	has_recovery_code: boolean;
	has_passkey_prf: boolean;
	epoch_seq: number;
	active_device_ids: string[];
	pending_device_ids?: string[];
	current_device_id?: string;
	devices?: LabyrinthDeviceMetadataView[];
	/**
	 * Fields the Rust `LabyrinthBackupStatus` (catbird-mls `client/mod.rs`) serializes and that
	 * the UI reads. Optional so older cached snapshots and Tauri responses parse safely.
	 * `archive_established`: this device has opened or created the archive (false right after a
	 * fresh enroll). `recovery_needs_attention`: a rotation minted a replacement recovery code
	 * that still has to be saved.
	 */
	archive_established?: boolean;
	recovery_needs_attention?: boolean;
	recovery_generation?: number;
	recovery_method_stale?: boolean;
	rotation_exclusions?: LabyrinthRotationExclusionView[];
	pending_directory_epoch?: number | null;
	directory_publication_stalled?: boolean;
	directory_publication_retry_count?: number;
	directory_publication_error?: string | null;
}

export interface LabyrinthRecoveryPresenceView {
	local_state: boolean;
	mailbox_epoch: boolean;
	pds_head: boolean;
	ds_head: boolean;
	archive_exists: boolean;
	requires_recovery: boolean;
	has_recovery_code: boolean;
	has_passkey_prf: boolean;
	recovery_methods: string[];
}

export interface LabyrinthRevocationOutcomeView {
	status: LabyrinthBackupStatusView;
	rekeyed_recovery_code?: string | null;
	rekeyed_passkey_ids: number[][];
}

export interface DeviceRevocationReportView {
	target_device_id: string;
	ds_revoked: boolean;
	labyrinth_rotated: boolean;
	new_epoch_seq?: number | null;
	rekeyed_recovery_code?: string | null;
}

export interface OtcPairingOfferView {
	six_digit_code: string;
	formatted_code: string;
}

export interface OtcPairingCompletionView {
	session_id: number[];
	initiator_mlkem768_ek_len: number;
	responder_mlkem768_ct_len: number;
	new_epoch_seq: number;
}

async function ensureUnifiedBrowserClientOpen(did: string): Promise<Remote<WorkerApi>> {
	const accountDid = normalizeAccountDid(did);
	const savedAuth = readBrowserAuth();
	if (savedAuth) {
		const effectiveSavedDid = resolveEffectiveBrowserMlsDid(savedAuth);
		if (savedAuth.approvingMemberDid && accountDid === normalizeAccountDid(savedAuth.did)) {
			throw new Error(
				`GroupSessionMlsForbidden: cannot open encrypted chat client for group DID "${accountDid}"; route through approving member "${effectiveSavedDid}".`
			);
		}
		if (effectiveSavedDid && effectiveSavedDid !== accountDid) {
			throw new Error('The signed-in account changed before the encrypted chat client opened.');
		}
	}
	if (
		_worker &&
		_openUnifiedClientWorker === _worker &&
		_openUnifiedClientDid === accountDid &&
		!_restoreAuthOnNextOpen
	) {
		return _worker;
	}
	if (
		_openUnifiedClientPromise &&
		_openUnifiedClientPromise.did === accountDid &&
		_openUnifiedClientPromise.worker === _worker
	) {
		return _openUnifiedClientPromise.promise;
	}
	const runOpen = (async (): Promise<Remote<WorkerApi>> => {
		const didHash = await accountDidHashHex(accountDid);
		const dbKeyHex = await loadOrCreateDbKeyHex(didHash);
		const authToken =
			savedAuth?.sessionId && savedAuth.sessionId !== 'petrel-oauth' ? savedAuth.sessionId : null;
		const w = getWorker();
		try {
			await ensureWorkerAuthRestored(w);
			// Always open WasmMlsClient strictly on the personal `@member` DID (never `groupDid`).
			// Pass `approvingMemberDid` only as metadata when distinct from `accountDid` (never equal
			// to `accountDid`, which Rust `resolve_mls_actor_identity` forbids).
			const openResult = await w.openUnifiedClient({
				accountDid,
				deviceId: getOrCreateBrowserDeviceId(didHash),
				homeDsDid: HOME_DS_DID,
				homeDsEndpoint: HOME_DS_URL,
				pdsEndpoint: savedAuth?.pds ?? '',
				dbKeyHex,
				authToken,
				oauthConfig: getBrowserOAuthConfig(),
				approvingMemberDid: null
			});
			_lastClientOpenResetLocalState = Boolean(
				(openResult as { localStateWasReset?: boolean } | null | undefined)?.localStateWasReset
			);
			if (_worker === w) {
				_workerRoleManagementSupported = Boolean(
					(openResult as { roleManagementSupported?: boolean } | null | undefined)
						?.roleManagementSupported
				);
				_workerImageRepliesSupported = Boolean(
					(openResult as { supportsImageReplies?: boolean } | null | undefined)
						?.supportsImageReplies
				);
				_workerRecoveryAttentionAcknowledgementSupported = Boolean(
					(openResult as { supportsRecoveryAttentionAcknowledgement?: boolean } | null | undefined)
						?.supportsRecoveryAttentionAcknowledgement
				);
				syncRuntimeCapabilities();
			}
			if (!_lastClientOpenResetLocalState && _worker === w) {
				_openUnifiedClientDid = accountDid;
				_openUnifiedClientWorker = w;
				_workerDid = accountDid;
				await restoreActiveSubscriptions(w);
				await ensurePlatformChangeObserverAttached(w);
			} else {
				_openUnifiedClientDid = null;
				_openUnifiedClientWorker = null;
			}
			return w;
		} catch (err) {
			resetWorkerAfterWasmTrap(err);
			throw err;
		}
	})();
	const entry = { did: accountDid, worker: _worker, promise: runOpen };
	_openUnifiedClientPromise = entry;
	try {
		return await runOpen;
	} finally {
		if (_openUnifiedClientPromise === entry) {
			_openUnifiedClientPromise = null;
		}
	}
}

export async function enableMlsAndEnroll(
	did: string,
	pdsSupportsSpaces = false,
	grantedScopes: readonly string[] = []
): Promise<LabyrinthBackupStatusView> {
	const accountDid = normalizeAccountDid(did);
	const plainScopes = Array.from(grantedScopes, (s) => String(s).trim()).filter(Boolean);
	if (isTauri) {
		const status = await tauriInvoke<LabyrinthBackupStatusView>('labyrinth_enable_and_enroll', {
			did: accountDid,
			grantedScopes: plainScopes
		});
		setMlsOptedInForDid(accountDid, true);
		return status;
	}
	const gate = evaluateSpacesGateForUi(Boolean(pdsSupportsSpaces), plainScopes, accountDid);
	if (!gate.eligible) {
		throw new Error(gate.message);
	}
	cancelDeviceRecordRetry();
	// Sign-out moves the epoch on and clears the marker before it retires and wipes this
	// device; an enrollment that finishes after that must not write the marker back.
	const epoch = getEnrollmentEpoch();
	const signedOutSince = (): boolean => getEnrollmentEpoch() !== epoch;
	try {
		const assertStillSignedIn = (): void => {
			if (signedOutSince()) throw new StaleEnrollmentError();
		};
		try {
			await ensureUnifiedBrowserClientOpen(accountDid);
		} catch (openErr) {
			if (!isUnsupportedDataGenerationError(openErr)) throw openErr;
			await resetStaleWebChatGeneration(accountDid, assertStillSignedIn);
			await ensureUnifiedBrowserClientOpen(accountDid);
		}
		if (_lastClientOpenResetLocalState || _pendingGenerationResetDid === accountDid) {
			_pendingGenerationResetDid = accountDid;
			await resetStaleWebChatGeneration(accountDid, assertStillSignedIn);
			await ensureUnifiedBrowserClientOpen(accountDid);
		}
		await callWorker(
			async (worker) => {
				await worker.enrollUnifiedDevice(Boolean(pdsSupportsSpaces), plainScopes);
			},
			{ did: accountDid }
		);
		if (signedOutSince()) throw new StaleEnrollmentError();
		// The marker means "enrolled on this browser", and a set marker skips enrollment on the
		// next load. Write it only once enrollment has succeeded: a tab closed mid-enrollment
		// must leave it unset so the next load enrolls again (enrollDevice resumes a half-done
		// attempt: it adopts a device the chat service already holds and finishes its records).
		setMlsOptedInForDid(accountDid, true);
		setChatDataGenerationForDid(accountDid, CHAT_DATA_GENERATION);
		startKeyPackageReplenishment();
		return (await callWorker(
			async (worker) => {
				await worker.startBackgroundTasks(30_000);
				return worker.labyrinthStatus();
			},
			{ did: accountDid }
		)) as LabyrinthBackupStatusView;
	} catch (err) {
		if (signedOutSince()) throw err;
		// The chat service already holds this device: dropping the opt-in would strand it there
		// with no PDS record, and phone approval would keep failing. Keep it and keep retrying.
		if (await deviceRecordPending(accountDid)) {
			console.warn('[catmos] device record write failed; retrying in the background:', err);
			// Set before scheduling: the retry gives up when the marker is unset.
			setMlsOptedInForDid(accountDid, true);
			scheduleDeviceRecordRetry(accountDid, Boolean(pdsSupportsSpaces), plainScopes, 0);
			throw new DeviceRecordPendingError();
		}
		setMlsOptedInForDid(accountDid, false);
		throw err;
	}
}

export const DEVICE_RECORD_PENDING_MESSAGE =
	'This device is registered for Catbird Chat, but saving its record to your account server failed. Catbird Chat will keep retrying. You can approve this device from your phone once the record is saved.';

/**
 * Thrown by `enableMlsAndEnroll` when the chat service enrolled this device but its
 * `blue.catbird.chat.device` record could not be saved to the account's PDS. The opt-in is kept
 * and the write is retried in the background and after a reload.
 */
export class DeviceRecordPendingError extends Error {
	constructor() {
		super(DEVICE_RECORD_PENDING_MESSAGE);
		this.name = 'DeviceRecordPendingError';
	}
}

const DEVICE_RECORD_RETRY_DELAYS_MS: readonly number[] = [5_000, 15_000, 45_000, 120_000, 300_000];
let _deviceRecordRetryDelays = DEVICE_RECORD_RETRY_DELAYS_MS;
let _deviceRecordRetryTimer: ReturnType<typeof setTimeout> | null = null;
const _deviceRecordSavedListeners = new Set<(did: string) => void>();

/** Test-only hook replacing the background retry waits (`null` restores the defaults). */
export function __setDeviceRecordRetryDelaysForTests(delays: readonly number[] | null): void {
	_deviceRecordRetryDelays = delays ?? DEVICE_RECORD_RETRY_DELAYS_MS;
}

/** Calls `listener` when a background retry has saved the device record. Returns unsubscribe. */
export function onDeviceRecordSaved(listener: (did: string) => void): () => void {
	_deviceRecordSavedListeners.add(listener);
	return () => {
		_deviceRecordSavedListeners.delete(listener);
	};
}

function cancelDeviceRecordRetry(): void {
	if (_deviceRecordRetryTimer) clearTimeout(_deviceRecordRetryTimer);
	_deviceRecordRetryTimer = null;
}

/**
 * Whether the chat service holds this device while its PDS record is unwritten. `unknown` is the
 * answer when the worker cannot say.
 */
async function deviceRecordPending(accountDid: string, unknown = false): Promise<boolean> {
	try {
		return Boolean(await callWorker((w) => w.isDeviceRecordPending(), { did: accountDid }));
	} catch {
		return unknown;
	}
}

/** `true` while this browser still owes the account's PDS its device record. */
export async function isLabyrinthDeviceRecordPending(did: string): Promise<boolean> {
	if (isTauri || !isMlsOptedInForDid(did)) return false;
	return deviceRecordPending(normalizeAccountDid(did));
}

function scheduleDeviceRecordRetry(
	accountDid: string,
	pdsSupportsSpaces: boolean,
	grantedScopes: readonly string[],
	attempt: number,
	delayMs?: number
): void {
	cancelDeviceRecordRetry();
	const delays = _deviceRecordRetryDelays;
	const wait = delayMs ?? delays[Math.min(attempt, delays.length - 1)];
	_deviceRecordRetryTimer = setTimeout(() => {
		_deviceRecordRetryTimer = null;
		void retryDeviceRecord(accountDid, pdsSupportsSpaces, grantedScopes, attempt);
	}, wait);
}

async function retryDeviceRecord(
	accountDid: string,
	pdsSupportsSpaces: boolean,
	grantedScopes: readonly string[],
	attempt: number
): Promise<void> {
	let effectiveSavedDid: string | null = null;
	try {
		effectiveSavedDid = resolveEffectiveBrowserMlsDid(readBrowserAuth());
	} catch {
		return;
	}
	if (!effectiveSavedDid || effectiveSavedDid !== accountDid) return;
	if (!isMlsOptedInForDid(accountDid)) return;
	try {
		await callWorker(
			async (w) => {
				await w.enrollUnifiedDevice(pdsSupportsSpaces, [...grantedScopes]);
				startKeyPackageReplenishment();
				await w.startBackgroundTasks(30_000);
			},
			{ did: accountDid }
		);
	} catch (err) {
		// A worker that cannot answer counts as still pending: never drop the opt-in on a guess.
		if (await deviceRecordPending(accountDid, true)) {
			console.warn('[catmos] device record retry failed; will retry:', err);
			scheduleDeviceRecordRetry(accountDid, pdsSupportsSpaces, grantedScopes, attempt + 1);
			return;
		}
		// Nothing is owed any more, yet enrollment failed for good (for example the PDS holds
		// this device ID under another key): same outcome as a failed first enrollment.
		console.error('[catmos] device enrollment failed after the device record retry:', err);
		setMlsOptedInForDid(accountDid, false);
		return;
	}
	for (const listener of _deviceRecordSavedListeners) listener(accountDid);
}

/**
 * After a reload: if an earlier enrollment left the PDS device record unwritten, retry at once.
 * The marker is only ever set after this device passed the Spaces gate, hence `true`.
 */
async function resumePendingDeviceRecord(
	did: string,
	grantedScopes: readonly string[]
): Promise<void> {
	const accountDid = normalizeAccountDid(did);
	if (_deviceRecordRetryTimer || !(await deviceRecordPending(accountDid))) return;
	scheduleDeviceRecordRetry(accountDid, true, grantedScopes, 0, 0);
}

// ---------------------------------------------------------------------------
// Catbird Chat enrollment (automatic; runs in the background after sign-in)
// ---------------------------------------------------------------------------

const _enrollmentFlights = new Map<string, { epoch: number; promise: Promise<ChatEnrollment> }>();
/** Last scopes each DID signed in with, so a retry can re-run enrollment. */
const _enrollmentScopes = new Map<string, string[]>();

/**
 * Resolves once every in-flight enrollment has settled, or after `timeoutMs`.
 * Call before reloading the document so a reload does not cut enrollment short
 * (the next load would then have to enroll again).
 */
export async function settleChatEnrollmentFlights(timeoutMs: number): Promise<void> {
	const flights = [..._enrollmentFlights.values()].map((f) => f.promise);
	if (flights.length === 0) return;
	let timer: ReturnType<typeof setTimeout> | undefined;
	const timeout = new Promise<void>((resolve) => {
		timer = setTimeout(resolve, timeoutMs);
	});
	await Promise.race([Promise.allSettled(flights), timeout]);
	clearTimeout(timer);
}

class StaleEnrollmentError extends Error {
	constructor() {
		super('enrollment superseded by sign-out');
	}
}

const PROBE_FAILED_MESSAGE =
	'Catbird Chat could not check whether your server supports Spaces. Check your connection and try again.';

function normalizeOrSelf(did: string): string {
	try {
		return normalizeAccountDid(did);
	} catch {
		return did;
	}
}

/** Drops a DID's enrolled marker, retry timer, welcome flag and published state (sign-out/delete). */
function forgetChatEnrollment(did: string): void {
	cancelDeviceRecordRetry();
	_enrollmentFlights.clear();
	if (did) {
		const normalized = normalizeOrSelf(did);
		_enrollmentScopes.delete(normalized);
		if (_pendingGenerationResetDid === normalized) _pendingGenerationResetDid = null;
		setMlsOptedInForDid(did, false);
		setWelcomeDone(did, false);
		setLocalStateResetNotice(did, false);
	}
	resetChatEnrollment();
}

/** Publishes `next` unless the store was reset (sign-out) or moved to another DID meanwhile. */
function publishEnrollment(next: ChatEnrollment): ChatEnrollment {
	const normalized = scopeRefusalAsSignInAgain(next);
	if (getChatEnrollment().did === normalized.did) setChatEnrollment(normalized);
	return normalized;
}

/**
 * An `error` whose message is the core's scope refusal is really "sign in again": republish it
 * as `blocked_scopes`, whichever call produced it, so the raw refusal never reaches a screen.
 */
export function scopeRefusalAsSignInAgain(next: ChatEnrollment): ChatEnrollment {
	if (next.state !== 'error' || !isScopeRefusal(next.message)) return next;
	return {
		did: next.did,
		state: 'blocked_scopes',
		message: SCOPE_REFUSAL_MESSAGE,
		missingScopes: [...REQUIRED_LABYRINTH_OAUTH_SCOPES]
	};
}

function describeEnrollmentError(err: unknown): string {
	return presentOnboardingError(err).message;
}

/** Another device can approve this one. */
const NEEDS_APPROVAL_MESSAGE =
	'Catbird Chat is set up on another of your devices. Approve this one from there, or unlock your backup with your recovery code.';
/**
 * No other device can approve this one. The browser cannot tell from here whether a backup exists,
 * so the message covers both: unlock it if there is one, start over if there never was.
 */
const NEEDS_UNLOCK_MESSAGE =
	'This account used Catbird Chat on a device that is now signed out. Unlock your backup with your recovery code or passkey. If you never set one up, sign out and sign back in to start fresh.';

/**
 * Reads the backup status, device list, and (when `archive_established === false` and
 * `activeCount <= 1`) remote recovery presence, then turns them into a store state.
 *
 * `needs_restore`: this device is pending approval, or other active devices exist (or a remote
 * archive already exists) while this device explicitly has not opened the archive
 * (`archive_established === false`) and holds no local conversations. `firstDevice`: no pending
 * approval, no other active device, and no remote archive requiring recovery.
 */
async function classifyEnrollment(
	accountDid: string,
	recordPending: boolean
): Promise<ChatEnrollment> {
	const status = await getLabyrinthStatus(accountDid);
	if (!status) {
		return {
			did: accountDid,
			state: 'error',
			message: 'Catbird Chat could not read its backup status.'
		};
	}
	let pending = Boolean(
		status.current_device_id && status.pending_device_ids?.includes(status.current_device_id)
	);
	if (!pending) {
		try {
			pending = await isLabyrinthDevicePendingApproval(accountDid);
		} catch (err) {
			console.warn('[catmos] pending-approval check failed; using backup status:', err);
		}
	}
	let activeCount = status.active_device_ids?.length ?? 0;
	// Devices other than this one that could approve it (active or dormant, never pending).
	let otherApprovers = (status.active_device_ids ?? []).filter(
		(id) => id !== status.current_device_id
	).length;
	try {
		const devices = await listRegisteredLabyrinthDevices(accountDid);
		if (Array.isArray(devices) && devices.length > 0) {
			activeCount = devices.filter(
				(d) => !d.pending_approval && (d.status ?? 'active') === 'active'
			).length;
			// getOwnDevices also lists revoked (signed-out) devices; only a live one can approve.
			otherApprovers = devices.filter((d) => {
				const state = String(d.status ?? 'active');
				return (
					!d.is_current &&
					!d.is_current_device &&
					d.device_id !== status.current_device_id &&
					!d.pending_approval &&
					(state === 'active' || state === 'dormant')
				);
			}).length;
		}
	} catch (err) {
		console.warn('[catmos] device list failed; using backup status:', err);
	}
	let recoveryPresence: LabyrinthRecoveryPresenceView | undefined;
	if (status.archive_established === false && activeCount <= 1) {
		try {
			const probed = await getLabyrinthRecoveryPresence(accountDid);
			if (probed) recoveryPresence = probed;
		} catch (err) {
			console.warn(
				'[catmos] remote recovery presence check failed; falling back to device list:',
				err
			);
		}
	}
	const remoteArchiveRequiresRecovery = Boolean(
		recoveryPresence &&
		!recoveryPresence.local_state &&
		(recoveryPresence.requires_recovery ||
			recoveryPresence.archive_exists ||
			recoveryPresence.mailbox_epoch ||
			recoveryPresence.pds_head ||
			recoveryPresence.ds_head)
	);
	let hasLocalConversations = false;
	if (
		status.archive_established === false &&
		!pending &&
		(activeCount > 1 || remoteArchiveRequiresRecovery)
	) {
		try {
			hasLocalConversations = ((await getConversations(false)) ?? []).length > 0;
		} catch {
			// Client not readable: fall back to the backup status alone.
		}
	}
	const base = {
		did: accountDid,
		status,
		protected: Boolean(
			status.has_recovery_code ||
			status.has_passkey_prf ||
			recoveryPresence?.has_recovery_code ||
			recoveryPresence?.has_passkey_prf
		),
		localStateWasReset: hasLocalStateResetNotice(accountDid),
		...(recoveryPresence ? { recoveryPresence } : {})
	};
	// Blocks chat only when this device awaits approval, or the backup status says outright (false,
	// not merely absent) that this device never opened the archive and it holds no conversations.
	if (
		pending ||
		((activeCount > 1 || remoteArchiveRequiresRecovery) &&
			status.archive_established === false &&
			!hasLocalConversations)
	) {
		const approverAvailable = otherApprovers > 0;
		return {
			...base,
			state: 'needs_restore',
			message: approverAvailable ? NEEDS_APPROVAL_MESSAGE : NEEDS_UNLOCK_MESSAGE,
			firstDevice: false,
			approverAvailable
		};
	}
	const firstDevice = activeCount <= 1;
	if (recordPending) {
		return {
			...base,
			state: 'record_pending',
			message: DEVICE_RECORD_PENDING_MESSAGE,
			firstDevice
		};
	}
	return { ...base, state: 'active', firstDevice };
}

/**
 * Browser reload-equivalent activation: open client, content key, setup, KeyPackages.
 * Returns `true` when opening the client automatically wiped a pre-cutover OPFS database
 * (caller must rotate the device ID and re-enroll instead of continuing activation).
 */
async function activateWebClient(accountDid: string, check: () => void): Promise<boolean> {
	check();
	await initWasm(accountDid);
	if (_lastClientOpenResetLocalState) {
		_lastClientOpenResetLocalState = false;
		_pendingGenerationResetDid = accountDid;
		return true;
	}
	check();
	await installContentRootKey(accountDid);
	check();
	await callWorker((w) => w.setup(), { mode: 'raw' });
	check();
	replenishKeyPackages();
	startKeyPackageReplenishment();
	return false;
}

function blockedFromGate(
	accountDid: string,
	gate: ReturnType<typeof evaluateSpacesGateForUi>,
	supported: boolean
): ChatEnrollment {
	return {
		did: accountDid,
		state: supported ? 'blocked_scopes' : 'blocked_spaces',
		message: gate.message,
		missingScopes: [...gate.missingScopes]
	};
}

function blockedOrProbeError(
	accountDid: string,
	probe: 'supported' | 'unsupported' | 'unknown',
	scopes: readonly string[]
): ChatEnrollment | null {
	if (probe === 'unknown') {
		return { did: accountDid, state: 'error', message: PROBE_FAILED_MESSAGE };
	}
	const supported = probe === 'supported';
	const gate = evaluateSpacesGateForUi(supported, scopes, accountDid);
	return gate.eligible ? null : blockedFromGate(accountDid, gate, supported);
}

/** An account that was set up before the welcome flow existed skips it (flag is backfilled). */
function backfillWelcomeIfEstablished(accountDid: string, established: boolean): void {
	if (established) setWelcomeDone(accountDid, true);
}

async function backfillWelcomeFromConversations(accountDid: string): Promise<void> {
	try {
		if (((await getConversations(false)) ?? []).length > 0) setWelcomeDone(accountDid, true);
	} catch {
		// Not readable yet; the flag stays as it was.
	}
}

async function resetStaleWebChatGeneration(accountDid: string, check: () => void): Promise<void> {
	console.warn(
		'[catmos] resetting pre-cutover local chat database for PQ 0x0010 generation',
		CHAT_DATA_GENERATION
	);
	await callWorker((w) => w.resetLocalDatabase(accountDid), { mode: 'raw' });
	_workerDid = null;
	_wasmReady = null;
	_openUnifiedClientDid = null;
	_openUnifiedClientWorker = null;
	_lastClientOpenResetLocalState = false;
	if (_pendingGenerationResetDid === accountDid) _pendingGenerationResetDid = null;
	check();
	const didHash = await accountDidHashHex(accountDid);
	check();
	wipeBrowserDeviceId(didHash);
	setMlsOptedInForDid(accountDid, false);
	setWelcomeDone(accountDid, false);
	setLocalStateResetNotice(accountDid, true);
	setChatDataGenerationForDid(accountDid, CHAT_DATA_GENERATION);
}

async function runEnrollment(
	accountDid: string,
	scopes: readonly string[],
	check: () => void
): Promise<ChatEnrollment> {
	if (isTauri) {
		const existing = await getLabyrinthStatus(accountDid);
		check();
		if (existing) {
			await applyPendingQrHandoff(accountDid);
			check();
			backfillWelcomeIfEstablished(accountDid, true);
			return publishEnrollment(await classifyEnrollment(accountDid, false));
		}
		const probe = await probePdsSpacesSupportDetailed();
		check();
		const stop = blockedOrProbeError(accountDid, probe, scopes);
		if (stop) return publishEnrollment(stop);
		publishEnrollment({ did: accountDid, state: 'enrolling' });
		await enableMlsAndEnroll(accountDid, true, scopes);
		check();
		await applyPendingQrHandoff(accountDid);
		check();
		return publishEnrollment(await classifyEnrollment(accountDid, false));
	}

	const recordedGeneration = getChatDataGenerationForDid(accountDid);
	if (
		_pendingGenerationResetDid === accountDid ||
		(recordedGeneration && recordedGeneration !== CHAT_DATA_GENERATION)
	) {
		await resetStaleWebChatGeneration(accountDid, check);
	} else if (isMlsOptedInForDid(accountDid)) {
		// Fast path: already enrolled on this browser. No probe, no enrollment call.
		const gate = evaluateSpacesGateForUi(true, scopes, accountDid);
		if (!gate.eligible) return publishEnrollment(blockedFromGate(accountDid, gate, true));
		let resetForGeneration = false;
		try {
			resetForGeneration = await activateWebClient(accountDid, check);
			if (resetForGeneration) {
				await resetStaleWebChatGeneration(accountDid, check);
			}
		} catch (err) {
			if (isUnsupportedDataGenerationError(err)) {
				await resetStaleWebChatGeneration(accountDid, check);
				resetForGeneration = true;
			} else {
				throw err;
			}
		}
		if (!resetForGeneration) {
			setChatDataGenerationForDid(accountDid, CHAT_DATA_GENERATION);
			void resumePendingDeviceRecord(accountDid, scopes);
			await applyPendingQrHandoff(accountDid);
			check();
			const owed = await deviceRecordPending(accountDid);
			check();
			const result = await classifyEnrollment(accountDid, owed);
			check();
			return publishEnrollment(result);
		}
	}

	const probe = await probePdsSpacesSupportDetailed();
	check();
	const stop = blockedOrProbeError(accountDid, probe, scopes);
	if (stop) return publishEnrollment(stop);
	publishEnrollment({ did: accountDid, state: 'enrolling' });
	let owed = false;
	try {
		await enableMlsAndEnroll(accountDid, true, scopes);
	} catch (err) {
		if (!(err instanceof DeviceRecordPendingError)) throw err;
		owed = true;
	}
	check();
	// enableMlsAndEnroll opens the client but skips what a reload does: finish it here.
	await activateWebClient(accountDid, check);
	await applyPendingQrHandoff(accountDid);
	check();
	const result = await classifyEnrollment(accountDid, owed);
	check();
	return publishEnrollment(result);
}

/**
 * The Rust core's own scope check can refuse a sign-in the UI check accepted. That refusal
 * still means "sign in again to approve backups", so show the sign-in-again card, not an error.
 */
export function enrollmentFailure(accountDid: string, err: unknown): ChatEnrollment {
	// Tauri IPC rejects with the bare `Insufficient permissions: …` string, the browser worker
	// with an Error: `isScopeRefusal` reads both.
	if (isScopeRefusal(err)) {
		return {
			did: accountDid,
			state: 'blocked_scopes',
			message: SCOPE_REFUSAL_MESSAGE,
			missingScopes: [...REQUIRED_LABYRINTH_OAUTH_SCOPES]
		};
	}
	return { did: accountDid, state: 'error', message: describeEnrollmentError(err) };
}

/**
 * Enrolls this device in Catbird Chat in the background after sign-in. Single-flight per DID,
 * never throws; the outcome lands in the `chatEnrollment` store. Safe to call again after
 * `blocked_*`/`error` (it re-evaluates); already-enrolled devices make no enrollment call.
 */
export function ensureChatEnrolled(
	did: string,
	grantedScopes: readonly string[]
): Promise<ChatEnrollment> {
	let accountDid: string;
	try {
		accountDid = normalizeAccountDid(did);
	} catch (err) {
		return Promise.resolve({ did, state: 'error', message: describeEnrollmentError(err) });
	}
	const epoch = getEnrollmentEpoch();
	const inflight = _enrollmentFlights.get(accountDid);
	if (inflight && inflight.epoch === epoch) {
		// A reused flight must still be visible in the store (it was reset after the flight began).
		if (getChatEnrollment().did !== accountDid) {
			setChatEnrollment({ did: accountDid, state: 'checking' });
		}
		return inflight.promise;
	}
	const scopes = Array.from(grantedScopes, (s) => String(s).trim()).filter(Boolean);
	_enrollmentScopes.set(accountDid, scopes);
	// Already enrolled on this browser before this sign-in: an established user, not a new one.
	if (!isTauri && isMlsOptedInForDid(accountDid)) backfillWelcomeIfEstablished(accountDid, true);
	setChatEnrollment({ did: accountDid, state: 'checking' });
	const check = (): void => {
		if (getEnrollmentEpoch() !== epoch) throw new StaleEnrollmentError();
	};
	const flight = runEnrollment(accountDid, scopes, check)
		.then(async (result) => {
			// This browser now holds chat data: ask it not to evict it. Not awaited.
			if (!isTauri && (chatUsable(result) || result.state === 'needs_restore')) {
				void requestStoragePersistence();
			}
			if (chatUsable(result)) await backfillWelcomeFromConversations(accountDid);
			return result;
		})
		.catch((err): ChatEnrollment => {
			if (err instanceof StaleEnrollmentError || getEnrollmentEpoch() !== epoch) {
				return { did: accountDid, state: 'idle' };
			}
			console.error('[catmos] Catbird Chat enrollment failed:', err);
			// Retry must not reuse a poisoned wasm instance.
			resetWorkerAfterWasmTrap(err);
			return publishEnrollment(enrollmentFailure(accountDid, err));
		})
		.finally(() => {
			if (_enrollmentFlights.get(accountDid)?.promise === flight) {
				_enrollmentFlights.delete(accountDid);
			}
		});
	_enrollmentFlights.set(accountDid, { epoch, promise: flight });
	return flight;
}

/** Re-classifies an already-enrolled account (after restore, approval or a saved device record). */
export async function refreshChatEnrollment(did: string): Promise<ChatEnrollment> {
	const accountDid = normalizeAccountDid(did);
	const current = getChatEnrollment();
	const enrolled = isTauri
		? current.did === accountDid && current.status !== undefined
		: isMlsOptedInForDid(accountDid);
	if (!enrolled) {
		// Not enrolled (probe failed, hard failure cleared the marker): run enrollment again.
		return ensureChatEnrolled(accountDid, _enrollmentScopes.get(accountDid) ?? []);
	}
	try {
		const owed = isTauri ? false : await deviceRecordPending(accountDid);
		return publishEnrollment(await classifyEnrollment(accountDid, owed));
	} catch (err) {
		console.error('[catmos] Catbird Chat enrollment refresh failed:', err);
		return publishEnrollment(enrollmentFailure(accountDid, err));
	}
}

// A background retry that finally saved the device record moves record_pending to active.
onDeviceRecordSaved((did) => {
	const current = getChatEnrollment();
	if (current.did === did && current.state === 'record_pending') void refreshChatEnrollment(did);
});

export async function getLabyrinthStatus(did: string): Promise<LabyrinthBackupStatusView | null> {
	if (isTauri) {
		return tauriInvoke('labyrinth_status', { did });
	}
	if (!isMlsOptedInForDid(did)) return null;
	return (await callWorker((w) => w.labyrinthStatus(), { did })) as LabyrinthBackupStatusView;
}

const DEFAULT_RECOVERY_PRESENCE_TIMEOUT_MS = 8_000;
let _recoveryPresenceTimeoutMs = DEFAULT_RECOVERY_PRESENCE_TIMEOUT_MS;

/** Test-only hook replacing the remote recovery presence timeout (`null` restores the default). */
export function __setRecoveryPresenceTimeoutMsForTests(timeoutMs: number | null): void {
	_recoveryPresenceTimeoutMs = timeoutMs ?? DEFAULT_RECOVERY_PRESENCE_TIMEOUT_MS;
}

export async function getLabyrinthRecoveryPresence(
	did: string
): Promise<LabyrinthRecoveryPresenceView | null> {
	if (isTauri) return null;
	if (!isMlsOptedInForDid(did)) return null;
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		const timeout = new Promise<never>((_, reject) => {
			timer = setTimeout(
				() => reject(new Error('Remote recovery presence probe timed out')),
				_recoveryPresenceTimeoutMs
			);
		});
		const result = await Promise.race([
			callWorker((w) => w.labyrinthRecoveryPresence(), { did }),
			timeout
		]);
		return (result as LabyrinthRecoveryPresenceView | null) ?? null;
	} finally {
		if (timer !== undefined) clearTimeout(timer);
	}
}

export async function setupLabyrinthRecoveryCode(did: string): Promise<string> {
	if (isTauri) {
		return tauriInvoke('labyrinth_setup_recovery_code', { did });
	}
	return callWorker((w) => w.setupRecoveryCode(), { did });
}

export const RECOVERY_ATTENTION_ACK_UNSUPPORTED_MESSAGE =
	'Confirming a saved recovery code is not supported on this build yet.';

export async function acknowledgeRecoveryAttention(
	did: string
): Promise<LabyrinthBackupStatusView> {
	if (isTauri) {
		throw new Error(RECOVERY_ATTENTION_ACK_UNSUPPORTED_MESSAGE);
	}
	const nextStatus = (await callWorker(
		(w) => {
			if (!getRuntimeCapabilities().recoveryAttentionAcknowledgement) {
				throw new Error(RECOVERY_ATTENTION_ACK_UNSUPPORTED_MESSAGE);
			}
			return requireWorkerMethod(
				w,
				'acknowledgeRecoveryAttention'
			)() as Promise<LabyrinthBackupStatusView>;
		},
		{ did }
	)) as LabyrinthBackupStatusView | null | undefined;
	if (!nextStatus || nextStatus.recovery_needs_attention) {
		throw new Error(
			'Your backup status still needs recovery code confirmation. Save your code and try again.'
		);
	}
	return nextStatus;
}

export async function restoreWithLabyrinthRecoveryCode(
	did: string,
	recoveryCodeInput: string
): Promise<LabyrinthBackupStatusView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_restore_recovery_code', { did, recoveryCodeInput });
	}
	return (await callWorker((w) => w.restoreWithRecoveryCode(recoveryCodeInput), {
		did
	})) as LabyrinthBackupStatusView;
}

export async function getCurrentLabyrinthDeviceId(did: string): Promise<string | null> {
	const accountDid = stripDidFragment(did);
	if (!accountDid) return null;
	if (isTauri) {
		try {
			const id = await tauriInvoke<string | null>('labyrinth_current_device_id', {
				did: accountDid
			});
			return id ? id.trim() : null;
		} catch {
			return null;
		}
	}
	const didHash = await accountDidHashHex(accountDid);
	const stored = readBrowserDeviceId(didHash);
	if (stored) return stored;
	if (_worker) {
		try {
			return await callWorker((w) => w.currentDeviceId(), { mode: 'raw' });
		} catch {
			return null;
		}
	}
	return null;
}

export async function registerLabyrinthPasskeyPrf(
	did: string,
	credentialId: Uint8Array,
	prfOutput32: Uint8Array,
	rpId: string | null = 'passkey.catbird.blue'
): Promise<LabyrinthBackupStatusView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_register_passkey_prf', {
			did,
			credentialId: Array.from(credentialId),
			prfOutput32: Array.from(prfOutput32),
			rpId
		});
	}
	return (await callWorker((w) => w.registerPasskeyPrf(credentialId, prfOutput32, rpId), {
		did
	})) as LabyrinthBackupStatusView;
}

export async function listPasskeyBundlesForRpId(
	did: string,
	rpId = 'passkey.catbird.blue'
): Promise<PasskeyBundleView[]> {
	if (isTauri) {
		return tauriInvoke('list_passkey_bundles_for_rp_id', { did, rpId });
	}
	return (await callWorker((w) => w.listPasskeyBundlesForRpId(rpId), {
		did
	})) as PasskeyBundleView[];
}

export async function restoreWithLabyrinthPasskeyPrf(
	did: string,
	credentialId: Uint8Array,
	prfOutput32: Uint8Array
): Promise<LabyrinthBackupStatusView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_restore_passkey_prf', {
			did,
			credentialId: Array.from(credentialId),
			prfOutput32: Array.from(prfOutput32)
		});
	}
	return (await callWorker((w) => w.restoreWithPasskeyPrf(credentialId, prfOutput32), {
		did
	})) as LabyrinthBackupStatusView;
}

export async function approveLabyrinthSiblingDevice(
	did: string,
	targetDeviceId: string
): Promise<LabyrinthBackupStatusView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_approve_device', { did, targetDeviceId });
	}
	return (await callWorker((w) => w.approveSiblingDevice(targetDeviceId), {
		did
	})) as LabyrinthBackupStatusView;
}

export async function approveLabyrinthSiblingDeviceWithKey(
	did: string,
	targetDeviceId: string,
	targetSignaturePublicKey: Uint8Array,
	targetAuthGeneration: number
): Promise<LabyrinthBackupStatusView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_approve_device', { did, targetDeviceId });
	}
	return (await callWorker(
		(w) =>
			w.approveSiblingDeviceWithKey(targetDeviceId, targetSignaturePublicKey, targetAuthGeneration),
		{ did }
	)) as LabyrinthBackupStatusView;
}

export const supportsLabyrinthArchiveRestore = isTauri;

export async function flushLabyrinthQueue(did: string): Promise<number> {
	if (isTauri) {
		return 0;
	}
	return callWorker((w) => requireWorkerMethod(w, 'flushLabyrinthQueue')() as Promise<number>, {
		did
	});
}

export interface LabyrinthBackfillSyncResult {
	status: LabyrinthBackupStatusView | null;
	queueFlushed: boolean;
	flushError: string | null;
}

export async function syncLabyrinthBackfill(did: string): Promise<LabyrinthBackfillSyncResult> {
	if (isTauri) {
		const status = await tauriInvoke<LabyrinthBackupStatusView>('labyrinth_sync_backfill', { did });
		return { status, queueFlushed: true, flushError: null };
	}
	return callWorker(
		async (w) => {
			await w.syncUnified();
			let queueFlushed = true;
			let flushError: string | null = null;
			const flushFn = getWorkerMethod(w, 'flushLabyrinthQueue');
			if (!flushFn) {
				queueFlushed = false;
				console.warn(
					'[catmos] syncLabyrinthBackfill flush warning: flushLabyrinthQueue is not available on worker'
				);
			} else {
				try {
					await flushFn();
				} catch (err) {
					queueFlushed = false;
					flushError = err instanceof Error ? err.message : String(err);
					console.warn('[catmos] syncLabyrinthBackfill flush warning:', err);
				}
			}
			const status = (await w.labyrinthStatus()) as LabyrinthBackupStatusView | null;
			return { status, queueFlushed, flushError };
		},
		{ did }
	);
}

export async function initiateLabyrinthOtcPairing(did: string): Promise<OtcPairingOfferView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_initiate_otc', { did });
	}
	return (await callWorker((w) => w.initiateOtcPairing(), { did })) as OtcPairingOfferView;
}

export async function completeLabyrinthOtcPairing(
	did: string,
	sixDigitCode: string
): Promise<OtcPairingCompletionView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_complete_otc', { did, sixDigitCode });
	}
	return (await callWorker((w) => w.completeLiveOtcPairing(sixDigitCode), {
		did
	})) as OtcPairingCompletionView;
}

export async function startOtcPairingWithGeneratedCode(
	did: string
): Promise<OtcInitiatedPairingView> {
	if (isTauri) {
		return tauriInvoke('start_otc_with_generated_code', { did });
	}
	return (await callWorker((w) => w.startOtcPairingWithGeneratedCode(), {
		did
	})) as OtcInitiatedPairingView;
}

export async function pollOtcPairing(
	did: string,
	sixDigitCode: string
): Promise<OtcPairingPollOutcomeView> {
	if (isTauri) {
		return tauriInvoke('poll_otc', { did, sixDigitCode });
	}
	return (await callWorker((w) => w.pollOtcPairing(sixDigitCode), {
		did
	})) as OtcPairingPollOutcomeView;
}

export async function listPendingOtcSessions(did: string): Promise<PendingOtcSessionView[]> {
	if (isTauri) {
		return tauriInvoke('list_pending_otc', { did });
	}
	return (await callWorker((w) => w.listPendingOtcSessions(), {
		did
	})) as PendingOtcSessionView[];
}

export async function cancelOtcPairing(did: string): Promise<void> {
	if (isTauri) {
		await tauriInvoke('cancel_otc', { did });
		return;
	}
	await callWorker((w) => w.cancelOtcPairing(), { did });
}

export async function proposePeerRepin(
	did: string,
	peerDid: string
): Promise<PeerRepinProposalView> {
	if (isTauri) {
		return tauriInvoke('propose_peer_repin', { did, peerDid });
	}
	return (await callWorker((w) => w.proposePeerRepin(peerDid), {
		did
	})) as PeerRepinProposalView;
}

export async function repinPeer(
	did: string,
	peerDid: string,
	confirmedHead: Uint8Array
): Promise<void> {
	if (isTauri) {
		await tauriInvoke('repin_peer', {
			did,
			peerDid,
			confirmedHead: Array.from(confirmedHead)
		});
		return;
	}
	await callWorker((w) => w.repinPeer(peerDid, confirmedHead), { did });
}

const WITNESS_ENDPOINT_STORAGE_KEY = 'catbird:witness_endpoint';

export function getConfiguredWitnessEndpoint(): string | null {
	if (typeof localStorage === 'undefined') return null;
	const raw = localStorage.getItem(WITNESS_ENDPOINT_STORAGE_KEY)?.trim();
	return raw ? raw : null;
}

export async function setWitnessEndpoint(did: string, endpoint: string | null): Promise<void> {
	const cleaned = endpoint?.trim().replace(/\/+$/, '') || null;
	if (typeof localStorage !== 'undefined') {
		if (cleaned) localStorage.setItem(WITNESS_ENDPOINT_STORAGE_KEY, cleaned);
		else localStorage.removeItem(WITNESS_ENDPOINT_STORAGE_KEY);
	}
	if (isTauri) {
		await tauriInvoke('set_witness_endpoint', { did, endpoint: cleaned });
		return;
	}
	if (did.trim()) {
		try {
			await callWorker(
				async (w) => {
					if (typeof w.setWitnessEndpoint === 'function') {
						await w.setWitnessEndpoint(cleaned);
					}
				},
				{ did }
			);
		} catch {
			// Best-effort worker persistence; localStorage remains authoritative for browser calls.
		}
	}
}

const UNAVAILABLE_WITNESS_REPORT: WitnessCrossCheckReportView = {
	witness_available: false,
	anomalies_detected: false,
	missing_from_pds_devices: [],
	divergent_device_keys: [],
	recorded_anomalies: []
};

function normalizeWitnessCrossCheckReport(raw: unknown): WitnessCrossCheckReportView {
	if (!raw || typeof raw !== 'object') {
		return { ...UNAVAILABLE_WITNESS_REPORT };
	}
	const r = raw as Partial<WitnessCrossCheckReportView>;
	const witnessAvailable = Boolean(r.witness_available);
	if (!witnessAvailable) {
		return { ...UNAVAILABLE_WITNESS_REPORT };
	}
	const missing = Array.isArray(r.missing_from_pds_devices)
		? r.missing_from_pds_devices.map(String).filter(Boolean)
		: [];
	const divergent = Array.isArray(r.divergent_device_keys)
		? r.divergent_device_keys.map(String).filter(Boolean)
		: [];
	const recorded = Array.isArray(r.recorded_anomalies)
		? r.recorded_anomalies.map(String).filter(Boolean)
		: [];
	return {
		witness_available: true,
		anomalies_detected:
			Boolean(r.anomalies_detected) ||
			missing.length > 0 ||
			divergent.length > 0 ||
			recorded.length > 0,
		missing_from_pds_devices: missing,
		divergent_device_keys: divergent,
		recorded_anomalies: recorded
	};
}

async function crossCheckWitnessViaBrowserFetch(
	subjectDid: string,
	endpoint: string
): Promise<WitnessCrossCheckReportView> {
	try {
		const url = `${endpoint.replace(/\/+$/, '')}/witness/v1/actor?did=${encodeURIComponent(subjectDid)}`;
		const resp = await fetch(url, { headers: { Accept: 'application/json' } });
		if (!resp.ok) {
			return { ...UNAVAILABLE_WITNESS_REPORT };
		}
		const snapshot = (await resp.json()) as {
			anomalies?: Array<{ kind?: string; anomalyKind?: string }>;
			devices?: Array<{
				rkey?: string;
				deviceId?: string;
				revoked?: boolean;
				revokedAt?: string | null;
			}>;
		};
		const recorded = (snapshot.anomalies ?? [])
			.map((a) => String(a.kind ?? a.anomalyKind ?? '').trim())
			.filter(Boolean);
		return {
			witness_available: true,
			anomalies_detected: recorded.length > 0,
			missing_from_pds_devices: [],
			divergent_device_keys: [],
			recorded_anomalies: recorded
		};
	} catch {
		return { ...UNAVAILABLE_WITNESS_REPORT };
	}
}

export async function crossCheckWitness(
	did: string,
	targetDid?: string
): Promise<WitnessCrossCheckReportView> {
	const subjectDid = normalizeAccountDid(targetDid ?? did);
	if (isTauri) {
		return tauriInvoke('cross_check_witness', { did, targetDid: subjectDid });
	}
	const endpoint = getConfiguredWitnessEndpoint();
	if (!endpoint) {
		return { ...UNAVAILABLE_WITNESS_REPORT };
	}
	try {
		const raw = await callWorker(
			async (w) => {
				if (typeof w.crossCheckWitness !== 'function') {
					return null;
				}
				return w.crossCheckWitness(subjectDid, endpoint);
			},
			{ did }
		);
		if (raw === null || raw === undefined) {
			return crossCheckWitnessViaBrowserFetch(subjectDid, endpoint);
		}
		return normalizeWitnessCrossCheckReport(raw);
	} catch {
		return { ...UNAVAILABLE_WITNESS_REPORT };
	}
}

export async function storeOwnAdmissionProof(did: string, proofJson: string): Promise<void> {
	if (isTauri) {
		await tauriInvoke('store_own_admission_proof', { did, proofJson });
		return;
	}
	await callWorker((w) => w.storeOwnAdmissionProof(proofJson), { did });
}

export async function signSiblingLeafApproval(
	did: string,
	targetDeviceId: string,
	targetSignaturePublicKey: Uint8Array,
	targetAuthGeneration: number
): Promise<string> {
	if (isTauri) {
		return tauriInvoke<string>('sign_sibling_leaf_approval', {
			did,
			targetDeviceId,
			targetSignaturePublicKey: Array.from(targetSignaturePublicKey),
			targetAuthGeneration
		});
	}
	return callWorker(
		(w) =>
			w.signSiblingLeafApproval(targetDeviceId, targetSignaturePublicKey, targetAuthGeneration),
		{ did }
	);
}

export async function issuedSiblingLeafApproval(
	did: string,
	targetDeviceId: string
): Promise<string | null> {
	if (isTauri) {
		return tauriInvoke<string | null>('issued_sibling_leaf_approval', {
			did,
			targetDeviceId
		});
	}
	return callWorker((w) => w.issuedSiblingLeafApproval(targetDeviceId), { did });
}

export type { QrApprovalTargetDevice };

/**
 * Approves a confirmed live pending device on the delivery service (cross-verifying against PDS
 * via `approveLabyrinthSiblingDevice`), reads back the persisted `#siblingLeafApproval`
 * certificate, verifies its target fields and Ed25519 signature, and builds a
 * `PartridgeAppHandoffView`.
 *
 * Fails closed if backup is locked, if the live device key or `auth_generation` changed since
 * confirmation, if PDS verification or `approveDevice` fails, or if no valid issued certificate
 * was persisted. Never derives a trusted sibling identity from unverified `requestedJkt` values.
 */
export async function buildQrPartridgeHandoff(
	did: string,
	target: QrApprovalTargetDevice,
	requestedJkt = ''
): Promise<PartridgeAppHandoffView> {
	const accountDid = normalizeAccountDid(did);
	const canonicalTarget = target.deviceId.trim();
	if (!canonicalTarget) {
		throw new Error('Target device ID is required to approve a sibling device.');
	}
	const expectedPk = normalizePublicKeyBytes(target.signaturePublicKey);
	if (!expectedPk) {
		throw new Error('Target device signaturePublicKey must be a 32-byte Ed25519 key.');
	}
	if (!Number.isInteger(target.authGeneration) || target.authGeneration < 1) {
		throw new Error('Target device authGeneration must be >= 1.');
	}
	const canonicalRequestedJkt = requestedJkt.trim();
	if (!canonicalRequestedJkt) {
		throw new Error('QR offer requestedJkt is required to bind sibling device approval.');
	}

	const preStatus = await getLabyrinthStatus(accountDid);
	if (!preStatus) {
		throw new Error('Backup status is unavailable on this device.');
	}
	const prePendingApproval = await isLabyrinthDevicePendingApproval(accountDid);
	if (
		!isBackupUnlockedForHandoff(preStatus, prePendingApproval) ||
		!preStatus.mailbox_space_uri?.trim()
	) {
		throw new Error('Encrypted backup is not unlocked on this device.');
	}

	// Re-verify live DS device identity, key, generation, pending status, and cryptographic
	// binding to the scanned QR offer's requestedJkt BEFORE submitting approveDevice.
	const liveDevices = await listRegisteredLabyrinthDevices(accountDid);
	const liveTarget = liveDevices.find(
		(d) => d.device_id.trim().toLowerCase() === canonicalTarget.toLowerCase()
	);
	if (!liveTarget) {
		throw new Error(`Target device ${canonicalTarget} is no longer present in the device list.`);
	}
	if (liveTarget.is_current || liveTarget.is_current_device) {
		throw new Error(`Target device ${canonicalTarget} cannot be the current approving device.`);
	}
	if (!isPendingApprovalDevice(liveTarget)) {
		throw new Error(`Target device ${canonicalTarget} is not pending approval.`);
	}
	const livePk = normalizePublicKeyBytes(liveTarget.signature_public_key);
	if (!livePk || !bytesEqual(livePk, expectedPk)) {
		throw new Error(
			`Live target device ${canonicalTarget} signing public key changed since confirmation.`
		);
	}
	const liveAuthGen = liveTarget.auth_generation;
	if (typeof liveAuthGen !== 'number' || liveAuthGen !== target.authGeneration) {
		throw new Error(
			`Live target device ${canonicalTarget} authGeneration ${String(liveAuthGen)} changed from confirmed ${target.authGeneration}.`
		);
	}
	const matchesOffer = await doesDeviceMatchRequestedJkt(liveTarget, canonicalRequestedJkt);
	if (!matchesOffer) {
		throw new Error(
			`Target device ${canonicalTarget} does not match the QR offer's requesting device (requestedJkt).`
		);
	}

	await approveLabyrinthSiblingDeviceWithKey(
		accountDid,
		canonicalTarget,
		expectedPk,
		target.authGeneration
	);

	// Re-fetch fresh post-approval backup status so partridge_epoch_root never uses stale state.
	const freshStatus = await getLabyrinthStatus(accountDid);
	if (!freshStatus) {
		throw new Error('Backup status is unavailable after approving the device.');
	}
	const postPendingApproval = await isLabyrinthDevicePendingApproval(accountDid);
	if (
		!isBackupUnlockedForHandoff(freshStatus, postPendingApproval) ||
		!freshStatus.mailbox_space_uri?.trim()
	) {
		throw new Error('Encrypted backup is not ready after approving the device.');
	}
	if (Number(freshStatus.epoch_seq ?? 0) < Number(preStatus.epoch_seq ?? 0)) {
		throw new Error('Backup status is stale (epoch regressed after approval).');
	}
	if (freshStatus.mailbox_space_uri.trim() !== preStatus.mailbox_space_uri.trim()) {
		throw new Error('Backup mailbox space changed unexpectedly during approval.');
	}

	const siblingLeafCertJson = await issuedSiblingLeafApproval(accountDid, canonicalTarget);
	if (!siblingLeafCertJson?.trim()) {
		throw new Error(
			`Device ${canonicalTarget} was approved but no issued siblingLeafApproval certificate was persisted.`
		);
	}
	const verified = await verifyIssuedSiblingLeafApprovalCert(siblingLeafCertJson, {
		accountDid,
		deviceId: canonicalTarget,
		signaturePublicKey: expectedPk,
		authGeneration: target.authGeneration
	});
	const partridgeEpochRoot = buildPartridgeEpochRoot(
		freshStatus,
		canonicalRequestedJkt,
		verified.approverDeviceId
	);
	const handoff: PartridgeAppHandoffView = {
		partridge_epoch_root: partridgeEpochRoot,
		sibling_approve_sig: verified.signatureBase64Url,
		sibling_leaf_cert_json: verified.canonicalCertJson
	};
	if (!isCompletePartridgeAppHandoff(handoff)) {
		throw new Error('Constructed PartridgeAppHandoff is incomplete.');
	}
	return handoff;
}

export type ApplyPendingQrHandoffOutcome =
	| { applied: true; did: string }
	| { applied: false; reason: 'none' | 'expired' | 'did_mismatch' | 'error' };

/**
 * Consumes any pending post-OAuth QR backup handoff for `accountDid`, verifying an exact DID
 * match and TTL before storing the admission proof and unlocking backup state. Always scrubs
 * the stored handoff immediately and never throws so standard Bluesky OAuth sign-in / `/welcome`
 * restore is never blocked.
 */
export async function applyPendingQrHandoff(
	accountDid: string
): Promise<ApplyPendingQrHandoffOutcome> {
	const consumed = await consumePendingQrHandoffForDid(accountDid, { isTauri });
	if (consumed.status !== 'matched') {
		if (consumed.status === 'did_mismatch') {
			console.warn('[catmos] Discarded pending QR backup handoff due to DID mismatch after OAuth.');
		} else if (consumed.status === 'expired') {
			console.warn('[catmos] Discarded expired pending QR backup handoff after OAuth.');
		}
		return { applied: false, reason: consumed.status };
	}
	try {
		await storeOwnAdmissionProof(accountDid, consumed.handoff.appHandoff.sibling_leaf_cert_json);
		if (isTauri) {
			await tauriInvoke('labyrinth_sync_backfill', { did: accountDid }).catch((err) => {
				console.warn('[catmos] Post-QR desktop backup unlock sync failed; continuing:', err);
			});
		} else {
			await callWorker(
				async (w) => {
					await w.enableLabyrinthLive();
					await w.syncUnified().catch(() => 0);
				},
				{ did: accountDid }
			).catch((err) => {
				console.warn('[catmos] Post-QR web backup unlock failed; continuing:', err);
			});
		}
		return { applied: true, did: consumed.handoff.did };
	} catch (err) {
		console.warn(
			'[catmos] Could not apply pending QR backup handoff; falling back to standard restore:',
			err
		);
		await clearPendingQrHandoff();
		return { applied: false, reason: 'error' };
	}
}

interface WebQrInitiatorSession {
	channelUrl: string;
	lastEtag: string;
	checkCode: string | null;
}

interface WebQrResponderSession {
	channelUrl: string;
	checkCode: string;
	requestedJkt: string;
	deviceLabel: string | null;
}

let _webQrInitiator: WebQrInitiatorSession | null = null;
let _webQrResponder: WebQrResponderSession | null = null;

function randomBase64Url32(): string {
	const bytes = new Uint8Array(32);
	crypto.getRandomValues(bytes);
	let bin = '';
	for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
	return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function defaultWebDeviceLabel(): string {
	if (typeof navigator === 'undefined') return 'Catbird Chat Web';
	const ua = navigator.userAgent || '';
	if (/Mac/i.test(ua)) return 'Catbird Chat Web (macOS)';
	if (/Windows/i.test(ua)) return 'Catbird Chat Web (Windows)';
	if (/Linux/i.test(ua)) return 'Catbird Chat Web (Linux)';
	if (/iPhone|iPad/i.test(ua)) return 'Catbird Chat Web (iOS)';
	if (/Android/i.test(ua)) return 'Catbird Chat Web (Android)';
	return 'Catbird Chat Web';
}

function ctEqCheckCode(a: string, b: string): boolean {
	const left = a.trim();
	const right = b.trim();
	if (left.length !== right.length) return false;
	let diff = 0;
	for (let i = 0; i < left.length; i += 1) {
		diff |= left.charCodeAt(i) ^ right.charCodeAt(i);
	}
	return diff === 0;
}

/** Maximum response body size accepted from the QR rendezvous relay (64 KiB). */
export const QR_RELAY_MAX_RESPONSE_BYTES = 64 * 1024;
const QR_CHANNEL_ID_RE = /^[A-Za-z0-9_-]{1,256}$/;

function parseHttpsQrOrigin(raw: string): { parsed: URL; origin: string } {
	const trimmed = raw.trim();
	if (!trimmed) {
		throw new Error('QR rendezvous URL must not be empty.');
	}
	if (/\s/.test(trimmed)) {
		throw new Error('QR rendezvous URL must not contain whitespace.');
	}
	if (trimmed.includes('\\') || trimmed.includes('?') || trimmed.includes('#')) {
		throw new Error('QR rendezvous URL must not contain query strings, fragments, or backslashes.');
	}
	const schemeIdx = trimmed.indexOf('://');
	if (schemeIdx !== -1) {
		const afterScheme = trimmed.slice(schemeIdx + 3);
		const slashIdx = afterScheme.indexOf('/');
		const authority = slashIdx === -1 ? afterScheme : afterScheme.slice(0, slashIdx);
		if (authority.includes('@')) {
			throw new Error('QR rendezvous URL must not contain userinfo.');
		}
	}
	let parsed: URL;
	try {
		parsed = new URL(trimmed);
	} catch {
		throw new Error('QR rendezvous URL is not a valid URL.');
	}
	if (parsed.protocol !== 'https:') {
		throw new Error('QR rendezvous URL must use the https scheme.');
	}
	if (parsed.username !== '' || parsed.password !== '') {
		throw new Error('QR rendezvous URL must not contain userinfo.');
	}
	if (parsed.search !== '' || parsed.hash !== '') {
		throw new Error('QR rendezvous URL must not contain query strings or fragments.');
	}
	if (!parsed.hostname) {
		throw new Error('QR rendezvous URL must include a host.');
	}
	return { parsed, origin: parsed.origin };
}

function assertSafeRawQrPath(trimmed: string): void {
	const schemeIdx = trimmed.indexOf('://');
	if (schemeIdx === -1) return;
	const afterScheme = trimmed.slice(schemeIdx + 3);
	const slashIdx = afterScheme.indexOf('/');
	if (slashIdx === -1) return;
	const rawPath = afterScheme.slice(slashIdx);
	const lower = rawPath.toLowerCase();
	if (lower.includes('/xrpc/') || lower.endsWith('/xrpc')) {
		throw new Error('QR rendezvous URL must not target /xrpc/ endpoints.');
	}
	if (lower.includes('%2e') || lower.includes('%2f') || lower.includes('%5c')) {
		throw new Error(
			'QR rendezvous URL must not contain encoded path traversal or separator characters.'
		);
	}
	if (rawPath.split('/').some((seg) => seg === '.' || seg === '..')) {
		throw new Error('QR rendezvous URL must not contain path traversal segments.');
	}
}

export function getAllowedQrRelayOrigins(): string[] {
	return [new URL(HOME_DS_URL).origin];
}

function normalizeAllowedQrRelayOrigins(allowedOrigins?: readonly string[]): Set<string> {
	const set = new Set<string>();
	for (const candidate of allowedOrigins ?? getAllowedQrRelayOrigins()) {
		try {
			const { origin } = parseHttpsQrOrigin(candidate);
			set.add(origin);
		} catch {
			// Ignore invalid or non-HTTPS allowlist entries.
		}
	}
	return set;
}

export function validateQrRelayBaseUrl(
	rawUrl: string,
	allowedOrigins?: readonly string[]
): { baseUrl: string; origin: string } {
	const trimmed = rawUrl.trim();
	const { parsed, origin } = parseHttpsQrOrigin(trimmed);
	assertSafeRawQrPath(trimmed);
	const allowed = normalizeAllowedQrRelayOrigins(allowedOrigins);
	if (!allowed.has(origin)) {
		throw new Error('QR rendezvous relay origin is not in the trusted allowlist.');
	}
	if (parsed.pathname !== '' && parsed.pathname !== '/') {
		throw new Error('QR rendezvous relay base URL must not include a path.');
	}
	return { baseUrl: trimmed.replace(/\/+$/, ''), origin };
}

export function validateQrChannelUrl(
	rawUrl: string,
	allowedOrigins?: readonly string[],
	expectedOrigin?: string
): string {
	const trimmed = rawUrl.trim();
	const { parsed, origin } = parseHttpsQrOrigin(trimmed);
	assertSafeRawQrPath(trimmed);
	const allowed = normalizeAllowedQrRelayOrigins(allowedOrigins);
	if (!allowed.has(origin)) {
		throw new Error('QR rendezvous channel origin is not in the trusted allowlist.');
	}
	if (expectedOrigin !== undefined && origin !== expectedOrigin) {
		throw new Error('QR rendezvous channel origin does not match the requested relay origin.');
	}
	if (!parsed.pathname.startsWith('/rendezvous/')) {
		throw new Error('QR rendezvous channel URL must use the /rendezvous/<id> path format.');
	}
	const channelId = parsed.pathname.slice('/rendezvous/'.length);
	if (!QR_CHANNEL_ID_RE.test(channelId)) {
		throw new Error('QR rendezvous channel URL contains an invalid channel identifier.');
	}
	return trimmed;
}

export async function readBoundedResponseBytes(
	resp: Response,
	maxBytes: number = QR_RELAY_MAX_RESPONSE_BYTES
): Promise<Uint8Array> {
	const contentLengthHeader = resp.headers?.get?.('content-length');
	if (contentLengthHeader) {
		const declaredLength = Number(contentLengthHeader);
		if (Number.isFinite(declaredLength) && declaredLength > maxBytes) {
			await resp.body?.cancel().catch(() => {});
			throw new Error(`QR rendezvous relay response exceeded ${maxBytes}-byte limit.`);
		}
	}
	if (resp.body) {
		const reader = resp.body.getReader();
		const chunks: Uint8Array[] = [];
		let total = 0;
		try {
			while (true) {
				const { done, value } = await reader.read();
				if (done) break;
				if (!value) continue;
				total += value.byteLength;
				if (total > maxBytes) {
					await reader.cancel().catch(() => {});
					throw new Error(`QR rendezvous relay response exceeded ${maxBytes}-byte limit.`);
				}
				chunks.push(value);
			}
		} finally {
			reader.releaseLock();
		}
		const merged = new Uint8Array(total);
		let offset = 0;
		for (const chunk of chunks) {
			merged.set(chunk, offset);
			offset += chunk.byteLength;
		}
		return merged;
	}
	const bytes = new Uint8Array(await resp.arrayBuffer());
	if (bytes.byteLength > maxBytes) {
		throw new Error(`QR rendezvous relay response exceeded ${maxBytes}-byte limit.`);
	}
	return bytes;
}

async function fetchQrRelay(url: string, init: RequestInit): Promise<Response> {
	const resp = await fetch(url, {
		...init,
		redirect: 'error',
		credentials: 'omit'
	});
	if (resp.status >= 300 && resp.status < 400 && resp.status !== 304) {
		await resp.body?.cancel().catch(() => {});
		throw new Error(`QR rendezvous relay returned disallowed redirect (HTTP ${resp.status}).`);
	}
	return resp;
}

function deleteQrRelayChannelBestEffort(rawChannelUrl: string): void {
	try {
		const channelUrl = validateQrChannelUrl(rawChannelUrl);
		void fetchQrRelay(channelUrl, { method: 'DELETE' }).catch(() => {});
	} catch {
		// Never send DELETE to an invalid or non-allowlisted channel URL.
	}
}

export async function qrRendezvousStartLogin(
	relayUrl?: string,
	deviceLabel?: string
): Promise<QrRendezvousStartView> {
	if (isTauri) {
		return tauriInvoke('qr_rendezvous_start_login', {
			relayUrl: relayUrl ?? null,
			deviceLabel: deviceLabel ?? null
		});
	}
	const allowedOrigins = getAllowedQrRelayOrigins();
	const { baseUrl: relayBase, origin: relayOrigin } = validateQrRelayBaseUrl(
		relayUrl?.trim() || HOME_DS_URL,
		allowedOrigins
	);
	await qrRendezvousCancelLogin();
	const jkt = randomBase64Url32();
	const label = deviceLabel?.trim() || defaultWebDeviceLabel();
	const clientId =
		getBrowserOAuthConfig().clientId ?? 'https://catmos.catbird.blue/oauth/client-metadata.json';
	const offerBytes = await callWorker((w) => w.qrRendezvousStart(jkt, clientId, label), {
		mode: 'raw'
	});
	const resp = await fetchQrRelay(`${relayBase}/rendezvous`, {
		method: 'POST',
		headers: {
			'Content-Type': 'application/octet-stream',
			Accept: 'application/json'
		},
		body: new Uint8Array(offerBytes)
	});
	if (!resp.ok) {
		await callWorker((w) => w.qrRendezvousCancelInitiator(), { mode: 'raw' });
		throw new Error(`Could not open QR rendezvous channel (HTTP ${resp.status}).`);
	}
	let created: {
		id: string;
		url: string;
		expires_in: number;
		etag: string;
	};
	let validatedChannelUrl: string;
	try {
		const rawBody = await readBoundedResponseBytes(resp);
		created = JSON.parse(new TextDecoder().decode(rawBody)) as {
			id: string;
			url: string;
			expires_in: number;
			etag: string;
		};
		validatedChannelUrl = validateQrChannelUrl(created?.url ?? '', allowedOrigins, relayOrigin);
	} catch (err) {
		await callWorker((w) => w.qrRendezvousCancelInitiator(), { mode: 'raw' }).catch(() => {});
		throw err;
	}
	const qrJson = await callWorker((w) => w.qrRendezvousQrPayloadJson(validatedChannelUrl), {
		mode: 'raw'
	});
	_webQrInitiator = {
		channelUrl: validatedChannelUrl,
		lastEtag: created.etag || '"1"',
		checkCode: null
	};
	return {
		channelUrl: validatedChannelUrl,
		qrJson,
		expiresIn: created.expires_in ?? 180,
		jkt
	};
}

export async function qrRendezvousPollLogin(): Promise<QrRendezvousPollView> {
	if (isTauri) {
		return tauriInvoke('qr_rendezvous_poll_login');
	}
	if (!_webQrInitiator) {
		return { stage: 'expired' };
	}
	const current = _webQrInitiator;
	const channelUrl = validateQrChannelUrl(current.channelUrl);
	const resp = await fetchQrRelay(channelUrl, {
		method: 'GET',
		headers: { 'If-None-Match': current.lastEtag }
	});
	if (resp.status === 304) {
		return {
			stage: current.checkCode ? 'check_code' : 'waiting',
			checkCode: current.checkCode
		};
	}
	if (resp.status === 404) {
		await qrRendezvousCancelLogin();
		return { stage: 'expired' };
	}
	if (!resp.ok) {
		throw new Error(`QR rendezvous poll failed (HTTP ${resp.status}).`);
	}
	const etag = resp.headers.get('etag') || (current.checkCode ? '"3"' : '"2"');
	const body = await readBoundedResponseBytes(resp);
	if (!current.checkCode) {
		const code = await callWorker((w) => w.qrRendezvousAcceptKemReply(body), { mode: 'raw' });
		current.lastEtag = etag;
		current.checkCode = code;
		return { stage: 'check_code', checkCode: code };
	}
	_webQrInitiator = null;
	deleteQrRelayChannelBestEffort(channelUrl);
	const bundle = (await callWorker((w) => w.qrRendezvousFinishHandoff(body), { mode: 'raw' })) as {
		did: string;
		app_handoff?: PartridgeAppHandoffView | null;
	};
	const signedInDid = readBrowserAuth()?.did;
	if (signedInDid && normalizeAccountDid(signedInDid) === normalizeAccountDid(bundle.did)) {
		if (bundle.app_handoff?.sibling_leaf_cert_json?.trim()) {
			await storeOwnAdmissionProof(bundle.did, bundle.app_handoff.sibling_leaf_cert_json).catch(
				() => {}
			);
		}
		return {
			stage: 'completed',
			checkCode: current.checkCode,
			did: bundle.did,
			appHandoff: bundle.app_handoff ?? null
		};
	}
	return {
		stage: 'oauth_required',
		checkCode: current.checkCode,
		did: bundle.did,
		appHandoff: bundle.app_handoff ?? null
	};
}

export async function qrRendezvousCancelLogin(): Promise<void> {
	await clearPendingQrHandoff();
	if (isTauri) {
		await tauriInvoke('qr_rendezvous_cancel_login');
		return;
	}
	const prev = _webQrInitiator;
	_webQrInitiator = null;
	if (prev) {
		deleteQrRelayChannelBestEffort(prev.channelUrl);
	}
	if (_worker) {
		await _worker.qrRendezvousCancelInitiator().catch(() => {});
	}
}

export async function qrRendezvousScanOffer(qrJson: string): Promise<QrRendezvousScannedView> {
	if (isTauri) {
		return tauriInvoke('qr_rendezvous_scan_offer', { qrJson });
	}
	const parsed = (await callWorker((w) => w.parseQrRendezvousPayload(qrJson), { mode: 'raw' })) as {
		v: number;
		r: string;
		k: string;
	};
	if (parsed.r.startsWith('at:space/')) {
		throw new Error(
			'OwnerMailbox QR payload detected — use the 6-digit pairing or Space link flow.'
		);
	}
	const channelUrl = validateQrChannelUrl(parsed.r);
	const getResp = await fetchQrRelay(channelUrl, { method: 'GET' });
	if (!getResp.ok) {
		throw new Error('QR code expired or was not found on the relay.');
	}
	const offerBytes = await readBoundedResponseBytes(getResp);
	const scanned = await callWorker((w) => w.qrRendezvousScanOffer(qrJson, offerBytes), {
		mode: 'raw'
	});
	const putResp = await fetchQrRelay(channelUrl, {
		method: 'PUT',
		headers: {
			'Content-Type': 'application/octet-stream',
			'If-Match': '"1"'
		},
		body: new Uint8Array(scanned.kemAcceptBytes)
	});
	if (!putResp.ok) {
		await callWorker((w) => w.qrRendezvousCancelResponder(), { mode: 'raw' }).catch(() => {});
		throw new Error(`Could not accept QR offer (HTTP ${putResp.status}).`);
	}
	_webQrResponder = {
		channelUrl,
		checkCode: scanned.checkCode,
		requestedJkt: scanned.requestedJkt,
		deviceLabel: scanned.deviceLabel
	};
	return {
		channelUrl,
		checkCode: scanned.checkCode,
		deviceLabel: scanned.deviceLabel,
		requestedJkt: scanned.requestedJkt
	};
}

export interface QrRendezvousConfirmOptions {
	/**
	 * Confirmed live enrolled target device to approve on the delivery service AFTER the 2-digit
	 * check code matches. Must cryptographically match the scanned offer's `requestedJkt`. Omit for
	 * pre-OAuth QR offers (delivers Bluesky sign-in only without persisting any provisional sibling
	 * trust).
	 */
	targetDevice?: QrApprovalTargetDevice | null;
}

export async function qrRendezvousConfirmHandoff(
	did: string,
	enteredCheckCode: string,
	options?: QrRendezvousConfirmOptions | null
): Promise<QrRendezvousConfirmView> {
	const targetDevice = options?.targetDevice ?? null;
	if (isTauri) {
		const targetPk = targetDevice ? normalizePublicKeyBytes(targetDevice.signaturePublicKey) : null;
		return tauriInvoke('qr_rendezvous_confirm_handoff', {
			enteredCheckCode,
			targetDeviceId: targetDevice?.deviceId ?? null,
			expectedSignaturePublicKey: targetPk ? Array.from(targetPk) : null,
			expectedAuthGeneration: targetDevice?.authGeneration ?? null
		});
	}
	const active = _webQrResponder;
	_webQrResponder = null;
	if (!active) {
		throw new Error('No pending QR approval session.');
	}
	const channelUrl = validateQrChannelUrl(active.channelUrl);
	// Verify the 2-digit check code in constant time BEFORE any status check, device list,
	// PDS/DS approval, or signing runs. On mismatch, immediately destroy the relay channel.
	if (!ctEqCheckCode(enteredCheckCode, active.checkCode)) {
		deleteQrRelayChannelBestEffort(channelUrl);
		if (_worker) await _worker.qrRendezvousCancelResponder().catch(() => {});
		throw new Error(
			'The 2-digit security check code did not match. Approval aborted for your safety.'
		);
	}

	let completeHandoff: PartridgeAppHandoffView | null = null;
	if (targetDevice) {
		try {
			completeHandoff = await buildQrPartridgeHandoff(did, targetDevice, active.requestedJkt);
		} catch (err) {
			deleteQrRelayChannelBestEffort(channelUrl);
			if (_worker) await _worker.qrRendezvousCancelResponder().catch(() => {});
			throw err;
		}
	}

	const bundle = {
		v: 1,
		did: normalizeAccountDid(did),
		issuer: null,
		token_endpoint: null,
		delegated_auth_code: null,
		scope: null,
		app_handoff: completeHandoff
	};
	let sealed: Uint8Array;
	try {
		sealed = await callWorker((w) => w.qrRendezvousSealHandoff(enteredCheckCode, bundle), {
			mode: 'raw'
		});
	} catch (err) {
		deleteQrRelayChannelBestEffort(channelUrl);
		if (_worker) await _worker.qrRendezvousCancelResponder().catch(() => {});
		throw err;
	}
	let putResp: Response;
	try {
		putResp = await fetchQrRelay(channelUrl, {
			method: 'PUT',
			headers: {
				'Content-Type': 'application/octet-stream',
				'If-Match': '"2"'
			},
			body: new Uint8Array(sealed)
		});
	} catch (err) {
		deleteQrRelayChannelBestEffort(channelUrl);
		if (_worker) await _worker.qrRendezvousCancelResponder().catch(() => {});
		throw err;
	}
	if (!putResp.ok) {
		deleteQrRelayChannelBestEffort(channelUrl);
		if (_worker) await _worker.qrRendezvousCancelResponder().catch(() => {});
		throw new Error(`Could not deliver encrypted QR handoff (HTTP ${putResp.status}).`);
	}
	return {
		channelUrl,
		handoffSent: completeHandoff !== null
	};
}

export async function qrRendezvousAbortResponder(): Promise<void> {
	if (isTauri) {
		await tauriInvoke('qr_rendezvous_abort_responder');
		return;
	}
	const prev = _webQrResponder;
	_webQrResponder = null;
	if (prev) {
		deleteQrRelayChannelBestEffort(prev.channelUrl);
	}
	if (_worker) {
		await _worker.qrRendezvousCancelResponder().catch(() => {});
	}
}

export async function revokeLabyrinthDevice(
	did: string,
	targetDeviceId: string
): Promise<LabyrinthRevocationOutcomeView> {
	const currentDeviceId = await getCurrentLabyrinthDeviceId(did);
	assertCanRevokeLabyrinthDevice(targetDeviceId, currentDeviceId);
	if (isTauri) {
		return tauriInvoke('labyrinth_revoke_device', { did, targetDeviceId });
	}
	return (await callWorker((w) => w.revokeLabyrinthDevice(targetDeviceId), {
		did
	})) as LabyrinthRevocationOutcomeView;
}

/**
 * catbird-mls `OtcInitiatedSession`, as both Tauri and the browser worker return it. It does not
 * echo the six-digit code: the caller generated that code and must keep it.
 */
export interface LiveOtcInitiationView {
	session_id_hex: string;
	expires_at_ms?: number;
	initiator_mlkem768_ek_len?: number;
}

export interface ReadStateView {
	conversation_id: string;
	last_read_seq: number;
	updated_at?: string;
}

export async function isLabyrinthDevicePendingApproval(did: string): Promise<boolean> {
	if (isTauri) {
		return tauriInvoke('labyrinth_is_device_pending_approval', { did });
	}
	if (!isMlsOptedInForDid(did)) return false;
	return callWorker((w) => w.isDevicePendingApproval(), { did });
}

export async function listRegisteredLabyrinthDevices(
	did: string
): Promise<LabyrinthDeviceMetadataView[]> {
	if (isTauri) {
		return tauriInvoke('labyrinth_list_devices', { did });
	}
	return (await callWorker((w) => w.listRegisteredDevices(), {
		did
	})) as LabyrinthDeviceMetadataView[];
}

export async function revokeRegisteredLabyrinthDeviceLive(
	did: string,
	targetDeviceId: string
): Promise<DeviceRevocationReportView> {
	const currentDeviceId = await getCurrentLabyrinthDeviceId(did);
	assertCanRevokeLabyrinthDevice(targetDeviceId, currentDeviceId);
	if (isTauri) {
		return tauriInvoke('labyrinth_revoke_device_live', { did, targetDeviceId });
	}
	return (await callWorker((w) => w.revokeRegisteredDevice(targetDeviceId), {
		did
	})) as DeviceRevocationReportView;
}

export async function startLiveLabyrinthOtcPairing(
	did: string,
	sixDigitCode: string
): Promise<LiveOtcInitiationView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_start_otc', { did, sixDigitCode });
	}
	return (await callWorker((w) => w.startLiveOtcPairing(sixDigitCode), {
		did
	})) as LiveOtcInitiationView;
}

export async function respondLiveLabyrinthOtcPairing(
	did: string,
	sessionIdHex: string,
	sixDigitCode?: string
): Promise<void> {
	if (isTauri) {
		await tauriInvoke('labyrinth_respond_otc', {
			did,
			sessionIdHex,
			sixDigitCode: sixDigitCode ?? null
		});
		return;
	}
	await callWorker((w) => w.respondLiveOtcPairing(sessionIdHex, sixDigitCode ?? null), { did });
}

export interface LabyrinthArchiveRestoreSummary {
	conversationsDiscovered: number;
	conversationsRestored: number;
	messagesRestored: number;
	errors: string[];
}

export async function restoreArchivedLabyrinthConversations(
	did: string
): Promise<LabyrinthArchiveRestoreSummary> {
	if (isTauri) {
		return tauriInvoke('labyrinth_restore_archived_conversations', { did });
	}
	throw new Error('Archive restore is not yet available in browser builds.');
}

export async function restoreLabyrinthConversationHistory(
	did: string,
	conversationId: string
): Promise<number> {
	if (isTauri) {
		return tauriInvoke('labyrinth_restore_conversation_history', { did, conversationId });
	}
	void did;
	void conversationId;
	throw new Error('Conversation archive restore is not yet available in browser builds.');
}

export async function verifyAndReindexLabyrinthHistory(
	did: string,
	conversationId: string
): Promise<number> {
	if (isTauri) {
		return tauriInvoke('labyrinth_verify_and_reindex_history', { did, conversationId });
	}
	return callWorker((w) => w.verifyAndReindexHistory(conversationId), { did });
}

export async function getReadState(
	did: string,
	conversationId: string
): Promise<ReadStateView | null> {
	if (isTauri) {
		return tauriInvoke('labyrinth_get_read_state', { did, conversationId });
	}
	return (await callWorker((w) => w.getReadState(conversationId), { did })) as ReadStateView | null;
}

export async function advanceReadState(
	did: string,
	conversationId: string,
	candidateSeq: number
): Promise<ReadStateView> {
	if (isTauri) {
		return tauriInvoke('labyrinth_advance_read_state', { did, conversationId, candidateSeq });
	}
	return (await callWorker((w) => w.advanceReadState(conversationId, candidateSeq), {
		did
	})) as ReadStateView;
}

export async function listReadStates(did: string): Promise<ReadStateView[]> {
	if (isTauri) {
		return tauriInvoke('labyrinth_list_read_states', { did });
	}
	return (await callWorker((w) => w.listReadStates(), { did })) as ReadStateView[];
}

// ---------------------------------------------------------------------------
// First-Class Group Invite Links & Join Requests (`Spec §5.1–§5.6`)
// ---------------------------------------------------------------------------

const _inviteLinkListeners = new Set<(event: InviteLinksUpdatedEvent) => void>();
const _joinRequestListeners = new Set<(event: JoinRequestsUpdatedEvent) => void>();

export function emitInviteLinksUpdated(event: InviteLinksUpdatedEvent): void {
	for (const listener of _inviteLinkListeners) {
		try {
			listener(event);
		} catch (err) {
			console.warn('[catmos] inviteLinksUpdated listener error:', err);
		}
	}
}

export function emitJoinRequestsUpdated(event: JoinRequestsUpdatedEvent): void {
	for (const listener of _joinRequestListeners) {
		try {
			listener(event);
		} catch (err) {
			console.warn('[catmos] joinRequestsUpdated listener error:', err);
		}
	}
}

export function onInviteLinksUpdated(
	listener: (event: InviteLinksUpdatedEvent) => void
): () => void {
	_inviteLinkListeners.add(listener);
	return () => {
		_inviteLinkListeners.delete(listener);
	};
}

export function onJoinRequestsUpdated(
	listener: (event: JoinRequestsUpdatedEvent) => void
): () => void {
	_joinRequestListeners.add(listener);
	return () => {
		_joinRequestListeners.delete(listener);
	};
}

async function callInviteWorker<T>(fn: (w: Remote<WorkerApi>) => Promise<T>): Promise<T> {
	if (_worker && _workerDid && !_restoreAuthOnNextOpen) {
		return callWorker(fn, { mode: 'raw' });
	}
	const saved = readBrowserAuth();
	if (!saved?.did) {
		throw new Error('Not authenticated');
	}
	return callWorker(fn, { did: saved.did });
}

export async function getDesktopContactInvitePolicy(
	did: string
): Promise<'all' | 'none' | 'following' | null> {
	return tauriInvoke('get_contact_invite_policy', { did });
}

export async function parseInviteLinkUrl(rawUrlOrFragment: string): Promise<ParsedInviteLink> {
	if (isTauri) {
		return tauriInvoke('parse_invite_link_url', { rawUrlOrFragment });
	}
	return (await callWorker((w) => requireWorkerMethod(w, 'parseInviteLinkUrl')(rawUrlOrFragment), {
		mode: 'raw'
	})) as ParsedInviteLink;
}

export async function createInviteLink(input: CreateInviteLinkInput): Promise<InviteLinkInfo> {
	const result = isTauri
		? await tauriInvoke<InviteLinkInfo>('create_invite_link', { input })
		: ((await callInviteWorker((w) =>
				requireWorkerMethod(w, 'createInviteLink')(input)
			)) as InviteLinkInfo);
	emitInviteLinksUpdated({ conversationId: result.conversationId });
	return result;
}

export async function revokeInviteLink(
	conversationId: string,
	inviteLinkId: string
): Promise<void> {
	if (isTauri) {
		await tauriInvoke('revoke_invite_link', { conversationId, inviteLinkId });
	} else {
		await callInviteWorker((w) =>
			requireWorkerMethod(w, 'revokeInviteLink')(conversationId, inviteLinkId)
		);
	}
	emitInviteLinksUpdated({ conversationId });
}

export async function previewInviteLink(rawUrlOrFragment: string): Promise<InviteLinkPreviewInfo> {
	if (isTauri) {
		return tauriInvoke('preview_invite_link', { rawUrlOrFragment });
	}
	if (_worker && _workerDid && !_restoreAuthOnNextOpen) {
		const preview = (await callWorker(
			(w) => {
				const fn = getWorkerMethod(w, 'previewInviteLink');
				return fn ? fn(rawUrlOrFragment) : null;
			},
			{ mode: 'raw' }
		)) as InviteLinkPreviewInfo | null;
		if (preview) {
			return preview;
		}
	}
	const saved = readBrowserAuth();
	if (saved?.did && isMlsOptedInForDid(saved.did)) {
		const preview = (await callWorker(
			(w) => {
				const fn = getWorkerMethod(w, 'previewInviteLink');
				return fn ? fn(rawUrlOrFragment) : null;
			},
			{ did: saved.did }
		)) as InviteLinkPreviewInfo | null;
		if (preview) {
			return preview;
		}
	}
	const { fetchAndDecryptPublicInvitePreview } = await import('./invite-links.ts');
	return fetchAndDecryptPublicInvitePreview(rawUrlOrFragment);
}

export async function listInviteLinks(
	conversationId: string,
	includeRevoked = false
): Promise<InviteLinkInfo[]> {
	if (isTauri) {
		return tauriInvoke('list_invite_links', { conversationId, includeRevoked });
	}
	return (await callInviteWorker((w) =>
		requireWorkerMethod(w, 'listInviteLinks')(conversationId, includeRevoked)
	)) as InviteLinkInfo[];
}

export async function redeemInviteLink(rawUrlOrFragment: string): Promise<RedeemInviteLinkResult> {
	const result = isTauri
		? await tauriInvoke<RedeemInviteLinkResult>('redeem_invite_link', { rawUrlOrFragment })
		: ((await callInviteWorker((w) =>
				requireWorkerMethod(w, 'redeemInviteLink')(rawUrlOrFragment)
			)) as RedeemInviteLinkResult);
	if (result.outcome === 'joinRequested' && result.joinRequest) {
		emitJoinRequestsUpdated({
			conversationId: result.conversationId,
			kind: 'requested',
			joinRequestId: result.joinRequest.joinRequestId
		});
	}
	return result;
}

export async function resolveJoinRequest(
	conversationId: string,
	joinRequestId: string,
	approve: boolean
): Promise<ResolveJoinRequestResult> {
	const result = isTauri
		? await tauriInvoke<ResolveJoinRequestResult>('resolve_join_request', {
				conversationId,
				joinRequestId,
				approve
			})
		: ((await callInviteWorker((w) =>
				requireWorkerMethod(w, 'resolveJoinRequest')(conversationId, joinRequestId, approve)
			)) as ResolveJoinRequestResult);
	emitJoinRequestsUpdated({
		conversationId,
		kind: approve ? 'approved' : 'rejected',
		joinRequestId
	});
	if (approve) {
		emitInviteLinksUpdated({ conversationId });
	}
	return result;
}

export async function withdrawJoinRequest(
	conversationId: string,
	sequencerDid: string,
	joinRequestId: string
): Promise<OwnJoinRequestInfo> {
	const result = isTauri
		? await tauriInvoke<OwnJoinRequestInfo>('withdraw_join_request', {
				conversationId,
				sequencerDid,
				joinRequestId
			})
		: ((await callInviteWorker((w) =>
				requireWorkerMethod(w, 'withdrawJoinRequest')(conversationId, sequencerDid, joinRequestId)
			)) as OwnJoinRequestInfo);
	emitJoinRequestsUpdated({
		conversationId,
		kind: 'withdrawn',
		joinRequestId
	});
	return result;
}

export async function listJoinRequests(conversationId: string): Promise<JoinRequestInfo[]> {
	if (isTauri) {
		return tauriInvoke('list_join_requests', { conversationId });
	}
	return (await callInviteWorker((w) =>
		requireWorkerMethod(w, 'listJoinRequests')(conversationId)
	)) as JoinRequestInfo[];
}

export async function listOwnJoinRequests(includeResolved = false): Promise<OwnJoinRequestInfo[]> {
	if (isTauri) {
		return tauriInvoke('list_own_join_requests', { includeResolved });
	}
	return (await callInviteWorker((w) =>
		requireWorkerMethod(w, 'listOwnJoinRequests')(includeResolved)
	)) as OwnJoinRequestInfo[];
}

// ---------------------------------------------------------------------------
// Atmosphere Groups Workspaces & MLS Channels (`Phase 1`, `Spec §4–§5`, `§9`)
// ---------------------------------------------------------------------------

const LEGACY_TAURI_WORKSPACES_UNSUPPORTED =
	'Workspaces and channels are available in Catmos Web and Catmos GPUI desktop, not the legacy Tauri shell.';

/**
 * Request an Option 5A founder admission JWT from Nest (`POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission`,
 * defaulting to `https://api.catbird.blue` with PDS `ServiceJWT` `aud=did:web:api.catbird.blue#atproto_gateway`,
 * env-overridable via `VITE_CATMOS_ADMISSION_ENDPOINT` / `CATMOS_ADMISSION_ENDPOINT` and
 * `VITE_CATMOS_ADMISSION_DID` / `CATMOS_ADMISSION_DID`).
 */
export async function requestWorkspaceAdmission(options?: {
	actorDid?: string;
	groupHostDid?: string | null;
	endpoint?: string | null;
	admissionDid?: string | null;
	fetchFn?: typeof fetch;
}): Promise<WorkspaceAdmissionOutput> {
	const saved = readBrowserAuth();
	const effectiveSavedDid = resolveEffectiveBrowserMlsDid(saved);
	const actorDid = stripDidFragment(options?.actorDid ?? effectiveSavedDid ?? '');
	if (!actorDid.startsWith('did:')) {
		throw new Error('Sign in with your personal Bluesky account to create a workspace.');
	}
	return requestWorkspaceAdmissionToken({
		actorDid,
		groupHostDid: options?.groupHostDid ?? null,
		endpoint: options?.endpoint ?? null,
		admissionDid: options?.admissionDid ?? null,
		fetchFn: options?.fetchFn,
		mintServiceToken: async (did, audience, lxm) => {
			if (isTauri) {
				throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
			}
			return callWorker((w) => w.oauthServiceToken(did, audience, lxm, getBrowserOAuthConfig()), {
				mode: 'auth'
			});
		}
	});
}

/**
 * Call `POST ${hostOrigin}/xrpc/org.atgrp.requestJoin` against the target `group-host`
 * with a PDS `ServiceJWT` (`aud = ${hostDid}#atgrp`, `lxm = org.atgrp.requestJoin`).
 */
export async function requestAtgrpJoin(options: {
	actorDid?: string;
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
	inviteUri?: string | null;
	message?: string | null;
	fetchFn?: typeof fetch;
}): Promise<WorkspaceJoinRequestOutput> {
	const saved = readBrowserAuth();
	const effectiveSavedDid = resolveEffectiveBrowserMlsDid(saved);
	const actorDid = stripDidFragment(options.actorDid ?? effectiveSavedDid ?? '');
	if (!actorDid.startsWith('did:')) {
		throw new Error('Sign in with your personal Bluesky account to join a workspace.');
	}
	return requestAtgrpJoinToken({
		actorDid,
		groupDid: options.groupDid,
		hostOrigin: options.hostOrigin,
		hostDid: options.hostDid,
		inviteUri: options.inviteUri ?? null,
		message: options.message ?? null,
		fetchFn: options.fetchFn,
		mintServiceToken: async (did, audience, lxm) => {
			if (isTauri) {
				throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
			}
			return callWorker((w) => w.oauthServiceToken(did, audience, lxm, getBrowserOAuthConfig()), {
				mode: 'auth'
			});
		}
	});
}

export async function setSessionMemberDid(approvingMemberDid: string | null): Promise<void> {
	if (isTauri) return;
	await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'setSessionMemberDid');
			return fn ? fn(approvingMemberDid) : undefined;
		},
		{ mode: 'client' }
	);
}

export async function getSessionMlsRouting(): Promise<MlsSessionRouting> {
	if (isTauri) {
		const saved = readBrowserAuth();
		return { PersonalAccount: { actor_did: saved?.did ?? '' } };
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'sessionMlsRouting')()
	)) as MlsSessionRouting;
}

export async function setLocalBlockedDids(blockedDids: string[]): Promise<void> {
	if (isTauri) return;
	if (!_worker && !readBrowserAuth()?.did) return;
	await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'setLocalBlockedDids');
			return fn ? fn(blockedDids) : undefined;
		},
		{ mode: 'client' }
	);
}

export async function listLocalBlockedDids(): Promise<string[]> {
	if (isTauri) return [];
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'listLocalBlockedDids');
			return fn ? fn() : [];
		},
		{ mode: 'client' }
	);
	return Array.isArray(res) ? (res as string[]) : [];
}

export async function listPostPolicyRejections(
	conversationId: string
): Promise<PostPolicyRejectionRecord[]> {
	if (isTauri) return [];
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'listPostPolicyRejections');
			return fn ? fn(conversationId) : [];
		},
		{ mode: 'client' }
	);
	return Array.isArray(res) ? (res as PostPolicyRejectionRecord[]) : [];
}

export async function cacheWorkspaceHostHint(
	groupDid: string,
	hostOrigin: string,
	hostDid: string
): Promise<void> {
	if (isTauri) return;
	await callWorker((w) => {
		const fn = getWorkerMethod(w, 'cacheWorkspaceHostHint');
		return fn ? fn(groupDid, hostOrigin, hostDid) : undefined;
	});
}

export async function discoverJoinedGroupsPartitioned(): Promise<WorkspaceDiscoveryResult> {
	if (isTauri) {
		return { workspaces: [], withoutChannels: [] };
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'discoverJoinedGroupsPartitioned')()
	)) as WorkspaceDiscoveryResult;
}

export async function listWorkspaces(): Promise<WorkspaceSummary[]> {
	if (isTauri) {
		return [];
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'listWorkspaces')()
	)) as WorkspaceSummary[];
}

export async function listJoinedGroupsWithoutChannels(): Promise<JoinedGroupWithoutChannels[]> {
	if (isTauri) {
		return [];
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'listJoinedGroupsWithoutChannels')()
	)) as JoinedGroupWithoutChannels[];
}

export async function createWorkspace(input: CreateWorkspaceInput): Promise<WorkspaceSummary> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'createWorkspace')(input)
	)) as WorkspaceSummary;
}

export async function enableChannelsForGroup(
	input: EnableChannelsInput
): Promise<WorkspaceSummary> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'enableChannelsForGroup')(input)
	)) as WorkspaceSummary;
}

export async function createCategory(
	groupDid: string,
	hostOrigin: string,
	hostDid: string,
	name: string,
	order: number,
	collapsedByDefault = false
): Promise<CategoryRecordDto> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'createCategory')(
			groupDid,
			hostOrigin,
			hostDid,
			name,
			order,
			collapsedByDefault
		)
	)) as CategoryRecordDto;
}

export async function createChannel(input: CreateChannelInput): Promise<ChannelRecordDto> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'createChannel')(input)
	)) as ChannelRecordDto;
}

export async function joinChannel(input: JoinChannelInput): Promise<RedeemInviteLinkResult> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'joinChannel')(input)
	)) as RedeemInviteLinkResult;
}

export async function updateChannelCategory(
	input: UpdateChannelCategoryInput
): Promise<ChannelRecordDto> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'updateChannelCategory')(input)
	)) as ChannelRecordDto;
}

export async function fetchWorkspaceSnapshot(
	hostOrigin: string,
	hostDid: string,
	groupDid: string,
	extraChannelSpaceUris: string[] = []
): Promise<WorkspaceSnapshotDto> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'fetchWorkspaceSnapshot')(
			hostOrigin,
			hostDid,
			groupDid,
			extraChannelSpaceUris
		)
	)) as WorkspaceSnapshotDto;
}

export async function inspectWorkspaceChannelDrift(
	groupDid: string,
	hostOrigin: string,
	hostDid: string,
	channelSpaceUri: string,
	channelRkey: string,
	conversationId: string
): Promise<WorkspaceDriftReport> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'inspectWorkspaceChannelDrift')(
			groupDid,
			hostOrigin,
			hostDid,
			channelSpaceUri,
			channelRkey,
			conversationId
		)
	)) as WorkspaceDriftReport;
}

export async function reconcileWorkspaceChannel(
	groupDid: string,
	hostOrigin: string,
	hostDid: string,
	channelSpaceUri: string,
	channelRkey: string,
	conversationId: string
): Promise<ChannelReconciliationOutcome> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'reconcileWorkspaceChannel')(
			groupDid,
			hostOrigin,
			hostDid,
			channelSpaceUri,
			channelRkey,
			conversationId
		)
	)) as ChannelReconciliationOutcome;
}

export async function reconcileWorkspaceEjection(
	groupDid: string,
	hostOrigin: string,
	hostDid: string,
	ejectedDid: string,
	ejectedPriorRoles: string[] | null = null
): Promise<ChannelReconciliationOutcome[]> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'reconcileWorkspaceEjection')(
			groupDid,
			hostOrigin,
			hostDid,
			ejectedDid,
			ejectedPriorRoles
		)
	)) as ChannelReconciliationOutcome[];
}

export async function updateChannelWorkspaceBinding(
	conversationId: string,
	binding: WorkspaceBinding
): Promise<unknown> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return callWorker((w) =>
		requireWorkerMethod(w, 'updateChannelWorkspaceBinding')(conversationId, binding)
	);
}

export async function changeChannelParticipantRole(
	conversationId: string,
	targetDid: string,
	role: 'admin' | 'moderator' | 'member'
): Promise<void> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	await callWorker((w) =>
		requireWorkerMethod(w, 'changeParticipantRole')(conversationId, targetDid, role)
	);
}

// ---------------------------------------------------------------------------
// Wave 2 Scalable MLS Channels Bridge (`Spec §6.4–§6.5`, `OQ-7`)
// ---------------------------------------------------------------------------

export async function getConversationRosterPage(
	conversationId: string,
	options: {
		cursor?: string | null;
		limit?: number | null;
		rosterVersion?: number | null;
	} = {}
): Promise<PaginatedRosterPage> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'getConversationRosterPage')(
			conversationId,
			options.cursor ?? null,
			options.limit ?? null,
			options.rosterVersion ?? null
		)
	)) as PaginatedRosterPage;
}

export async function fetchCompleteConversationRoster(
	conversationId: string
): Promise<PaginatedRosterPage> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'fetchCompleteConversationRoster')(conversationId)
	)) as PaginatedRosterPage;
}

export async function getChannelVerificationProgress(
	conversationId: string
): Promise<ChannelVerificationProgress | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelVerificationProgress');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelVerificationProgress) : null;
}

export async function advanceChannelD1VerificationBacklog(
	conversationId: string,
	maxDids?: number | null
): Promise<ChannelVerificationProgress | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'advanceChannelD1VerificationBacklog');
			return fn ? fn(conversationId, maxDids ?? null) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelVerificationProgress) : null;
}

export async function listChannelD1QuarantinedEntries(
	conversationId: string
): Promise<ChannelD1QuarantineRecord[]> {
	if (isTauri) return [];
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'listChannelD1QuarantinedEntries');
			return fn ? fn(conversationId) : [];
		},
		{ mode: 'client' }
	);
	return Array.isArray(res) ? (res as ChannelD1QuarantineRecord[]) : [];
}

export async function getChannelNotificationMode(
	conversationId: string,
	fallbackMemberCount = 0
): Promise<ChannelNotificationMode> {
	if (isTauri) {
		return defaultChannelNotificationMode(fallbackMemberCount);
	}
	const raw = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelNotificationMode');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return normalizeChannelNotificationMode(raw, fallbackMemberCount);
}

export async function setChannelNotificationMode(
	conversationId: string,
	mode: ChannelNotificationMode
): Promise<ChannelNotificationMode> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	const saved = await callWorker((w) =>
		requireWorkerMethod(w, 'setChannelNotificationMode')(conversationId, mode)
	);
	return normalizeChannelNotificationMode(saved);
}

export async function fetchChannelNotificationMode(
	conversationId: string,
	fallbackMemberCount = 0
): Promise<ChannelNotificationMode> {
	if (isTauri) {
		return defaultChannelNotificationMode(fallbackMemberCount);
	}
	const raw = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'fetchChannelNotificationMode');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return normalizeChannelNotificationMode(raw, fallbackMemberCount);
}

export async function listDormantChannelLeaves(
	conversationId: string
): Promise<ChannelRosterLeaf[]> {
	if (isTauri) return [];
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'listDormantChannelLeaves');
			return fn ? fn(conversationId) : [];
		},
		{ mode: 'client' }
	);
	return Array.isArray(res) ? (res as ChannelRosterLeaf[]) : [];
}

export async function cleanupDormantChannelLeaves(
	conversationId: string,
	maxRemovals = 30
): Promise<number> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	const count = await callWorker((w) =>
		requireWorkerMethod(w, 'cleanupDormantChannelLeaves')(conversationId, maxRemovals)
	);
	return Number(count ?? 0);
}

export async function autoRotateChannelInviteLinksIfNeeded(
	conversationId: string
): Promise<InviteLinkInfo[]> {
	if (isTauri) return [];
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'autoRotateChannelInviteLinksIfNeeded');
			return fn ? fn(conversationId) : [];
		},
		{ mode: 'client' }
	);
	return Array.isArray(res) ? (res as InviteLinkInfo[]) : [];
}

export async function committerFulfillmentDelayMs(conversationId: string): Promise<number> {
	if (isTauri) return 0;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'committerFulfillmentDelayMs');
			return fn ? fn(conversationId) : 0;
		},
		{ mode: 'client' }
	);
	return Number(res ?? 0);
}

export async function runChannelMaintenanceIfDue(conversationId: string): Promise<boolean> {
	if (isTauri) return false;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'runChannelMaintenanceIfDue');
			return fn ? fn(conversationId) : false;
		},
		{ mode: 'client' }
	);
	return Boolean(res);
}

// ---------------------------------------------------------------------------
// Wave 3: Partridge v2 O(1) Channel Archives & 1-request Scrollback
// ---------------------------------------------------------------------------

export async function verifyPartridgeV2GoldenVectors(
	vectorsJson: string
): Promise<PartridgeV2GoldenVectorReport> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	const res = await callWorker(
		(w) => requireWorkerMethod(w, 'verifyPartridgeV2GoldenVectors')(vectorsJson),
		{ mode: 'raw' }
	);
	return res as PartridgeV2GoldenVectorReport;
}

export async function getChannelEraState(
	conversationId: string
): Promise<ChannelEraStateDto | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelEraState');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelEraStateDto) : null;
}

export async function setChannelHistoryVisibility(
	conversationId: string,
	visibility: ChannelHistoryVisibilityDto
): Promise<void> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	await callWorker((w) =>
		requireWorkerMethod(w, 'setChannelHistoryVisibility')(conversationId, visibility)
	);
}

export async function getChannelHistoryVisibility(
	conversationId: string
): Promise<ChannelHistoryVisibilityDto | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelHistoryVisibility');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return (res as ChannelHistoryVisibilityDto | null) ?? null;
}

export async function setChannelArchiveIndexerConfig(
	conversationId: string,
	archiveIndexerDid?: string | null,
	archiveIndexerEndpoint?: string | null
): Promise<void> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	await callWorker((w) =>
		requireWorkerMethod(w, 'setChannelArchiveIndexerConfig')(
			conversationId,
			archiveIndexerDid ?? null,
			archiveIndexerEndpoint ?? null
		)
	);
}

export async function getChannelArchiveIndexerConfig(
	conversationId: string
): Promise<ChannelArchiveIndexerConfig | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelArchiveIndexerConfig');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelArchiveIndexerConfig) : null;
}

export async function requestChannelEraRoll(conversationId: string): Promise<ChannelEraStateDto> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'requestChannelEraRoll')(conversationId)
	)) as ChannelEraStateDto;
}

export async function flushChannelArchiveV2(
	conversationId: string
): Promise<ChannelArchiveFlushReport> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'flushChannelArchiveV2')(conversationId)
	)) as ChannelArchiveFlushReport;
}

export async function flushChannelKeyringToMailbox(
	conversationId: string,
	force = false
): Promise<number> {
	if (isTauri) return 0;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'flushChannelKeyringToMailbox');
			return fn ? fn(conversationId, force) : 0;
		},
		{ mode: 'client' }
	);
	return Number(res ?? 0);
}

export async function restoreChannelKeyringFromMailbox(conversationId: string): Promise<number> {
	if (isTauri) return 0;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'restoreChannelKeyringFromMailbox');
			return fn ? fn(conversationId) : 0;
		},
		{ mode: 'client' }
	);
	return Number(res ?? 0);
}

export async function fetchChannelScrollbackPage(
	conversationId: string,
	options: {
		beforeSeq?: number | null;
		afterSeq?: number | null;
		eraId?: number | null;
		limit?: number | null;
	} = {}
): Promise<ChannelScrollbackPage | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'fetchChannelScrollbackPage');
			return fn
				? fn(
						conversationId,
						options.beforeSeq ?? null,
						options.afterSeq ?? null,
						options.eraId ?? null,
						options.limit ?? null
					)
				: null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelScrollbackPage) : null;
}

// ---------------------------------------------------------------------------
// Wave 4: OD-1C Delegation-Token Auth, setWorkspaceBinding & Outage Signals
// ---------------------------------------------------------------------------

export async function setOd1cEnforcementEnabled(enabled: boolean): Promise<void> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	await callWorker((w) => requireWorkerMethod(w, 'setOd1cEnforcementEnabled')(enabled));
}

export async function isOd1cEnforcementEnabled(): Promise<boolean> {
	if (isTauri) return false;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'isOd1cEnforcementEnabled');
			return fn ? fn() : false;
		},
		{ mode: 'client' }
	);
	return Boolean(res);
}

export async function setChannelOd1cEnabled(
	conversationId: string,
	enabled: boolean
): Promise<void> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	await callWorker((w) => requireWorkerMethod(w, 'setChannelOd1cEnabled')(conversationId, enabled));
}

export async function isChannelOd1cEnabled(conversationId: string): Promise<boolean> {
	if (isTauri) return false;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'isChannelOd1cEnabled');
			return fn ? fn(conversationId) : false;
		},
		{ mode: 'client' }
	);
	return Boolean(res);
}

export async function setWorkspaceBinding(
	conversationId: string,
	binding: WorkspaceBinding
): Promise<SetWorkspaceBindingResult> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'setWorkspaceBinding')(conversationId, binding)
	)) as SetWorkspaceBindingResult;
}

export async function joinChannelWithDelegation(
	input: JoinChannelOd1cInput
): Promise<RedeemInviteLinkResult> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'joinChannelWithDelegation')(input)
	)) as RedeemInviteLinkResult;
}

export async function mintChannelDelegationToken(
	channelSpaceUri: string,
	groupDid: string
): Promise<string> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return String(
		await callWorker((w) =>
			requireWorkerMethod(w, 'mintChannelDelegationToken')(channelSpaceUri, groupDid)
		)
	);
}

export async function stripChannelInviteSecret(
	groupDid: string,
	hostOrigin: string,
	hostDid: string,
	channelSpaceUri: string,
	channelRkey: string
): Promise<ChannelRecordDto> {
	if (isTauri) {
		throw new Error(LEGACY_TAURI_WORKSPACES_UNSUPPORTED);
	}
	return (await callWorker((w) =>
		requireWorkerMethod(w, 'stripChannelInviteSecret')(
			groupDid,
			hostOrigin,
			hostDid,
			channelSpaceUri,
			channelRkey
		)
	)) as ChannelRecordDto;
}

export async function getChannelDelegationLease(
	channelSpaceUri: string
): Promise<ChannelDelegationLeaseRecord | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelDelegationLease');
			return fn ? fn(channelSpaceUri) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelDelegationLeaseRecord) : null;
}

export async function getSpaceAuthOutageState(
	channelSpaceUri: string
): Promise<ChannelAuthOutageState | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getSpaceAuthOutageState');
			return fn ? fn(channelSpaceUri) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelAuthOutageState) : null;
}

export async function getChannelAuthOutageState(
	conversationId: string
): Promise<ChannelAuthOutageState | null> {
	if (isTauri) return null;
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'getChannelAuthOutageState');
			return fn ? fn(conversationId) : null;
		},
		{ mode: 'client' }
	);
	return res ? (res as ChannelAuthOutageState) : null;
}

export async function listActiveChannelAuthOutages(): Promise<ChannelAuthOutageState[]> {
	if (isTauri) return [];
	const res = await callWorker(
		(w) => {
			const fn = getWorkerMethod(w, 'listActiveChannelAuthOutages');
			return fn ? fn() : [];
		},
		{ mode: 'client' }
	);
	return Array.isArray(res) ? (res as ChannelAuthOutageState[]) : [];
}
