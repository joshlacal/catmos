// Runs inside a dedicated Worker — has access to OPFS SAH for synchronous SQLite I/O.
import * as Comlink from 'comlink';
import init, * as wasm from 'catbird-mls-web';
import { registerWasmErrorTransferHandler } from './wasm-error.ts';

registerWasmErrorTransferHandler();
import {
	decodeBase64Bytes,
	extractMessageDetails,
	isSafeAttachmentBlobId,
	MAX_IMAGE_ATTACHMENT_BYTES,
	MAX_WAVEFORM_SEND_SAMPLES,
	normalizeWaveform,
	sanitizeAudioMime,
	sanitizeRasterImageMime
} from './message-embed.ts';
import { bytesToHex, normalizeWasmValue } from './wasm-normalize.ts';
import { createInventoryPoll } from './inventory-poll.ts';
import type { SearchHit } from './tauri.ts';
import { createSerialQueue } from './wasm-recovery.ts';
import {
	captureRoomSnapshots,
	diffChangedRooms,
	roomsHaveComparableMetadata,
	type RawConversationRow,
	type RoomSnapshot
} from './worker-room-snapshot.ts';
import { isSameAccountDid } from './did.ts';
import { encodeUserTextPayloadJson } from './chat-payload.ts';

export const MAX_LIVE_EVENT_FRAME_BYTES = 1_572_864;
export const MAX_LIVE_EVENT_QUEUE_FRAMES = 256;
export const MAX_LIVE_EVENT_QUEUE_BYTES = 16 * 1024 * 1024;
/**
 * Pinned `catbird-mls-web` (`7550e4f7`) exposes a 10-argument
 * `WasmMlsClient.prototype.sendMediaAttachmentMessage` ending at `transcript`.
 * Image replies require the 11-argument signature accepting `reply_js`.
 */
export const MEDIA_ATTACHMENT_REPLY_ARITY = 11;

export function wasmClientSupportsImageReplies(
	client: { sendMediaAttachmentMessage?: unknown } | null | undefined
): boolean {
	return (
		typeof client?.sendMediaAttachmentMessage === 'function' &&
		client.sendMediaAttachmentMessage.length >= MEDIA_ATTACHMENT_REPLY_ARITY
	);
}

function utf8ByteLength(text: string): number {
	let bytes = 0;
	for (let i = 0; i < text.length; i += 1) {
		const code = text.charCodeAt(i);
		if (code < 0x80) {
			bytes += 1;
		} else if (code < 0x800) {
			bytes += 2;
		} else if (code >= 0xd800 && code <= 0xdbff && i + 1 < text.length) {
			const next = text.charCodeAt(i + 1);
			if (next >= 0xdc00 && next <= 0xdfff) {
				bytes += 4;
				i += 1;
			} else {
				bytes += 3;
			}
		} else {
			bytes += 3;
		}
	}
	return bytes;
}

/** One in-flight client open / OAuth bind at a time (they share `unifiedClient` borrows). */
const clientLifecycle = createSerialQueue();

// Initialize the WASM binary when the worker starts.
// Stored as a module-level promise — each exposed method awaits it before calling WASM.
// NOT exposed as a property (Promises can't be structured-cloned across the Worker boundary).
// Runtime returns `InitOutput`, but the worker only awaits readiness — discard the value.
const wasmReady = init().then(() => undefined);

// Active WebSocket subscriptions keyed by conversation ID.
// WsSubscription structs can't cross the Worker boundary, so we track them here.
const subscriptions = new Map<
	string,
	{
		client: wasm.WasmMlsClient;
		storageChanged(changedIds?: string[]): void;
		isWsOpen(): boolean;
		close(): void;
	}
>();

const WS_OPEN_RECONCILE_INTERVAL_MS = 60_000;
const SUBSCRIPTION_POLL_INTERVAL_MS = 3_000;
const WS_OPEN_FALLBACK_POLL_TICKS = Math.max(
	1,
	Math.ceil(WS_OPEN_RECONCILE_INTERVAL_MS / SUBSCRIPTION_POLL_INTERVAL_MS)
);

function hasOpenLiveSocket(): boolean {
	for (const sub of subscriptions.values()) {
		if (sub.isWsOpen()) return true;
	}
	return false;
}

let unifiedClient: wasm.WasmMlsClient | null = null;
let unifiedDeviceId: string | null = null;
let latestAuthToken: string | null = null;
let backgroundSyncTimer: ReturnType<typeof setInterval> | null = null;
let activeQrInitiator: wasm.WasmQrRendezvousInitiator | null = null;
let activeQrResponder: wasm.WasmQrRendezvousResponder | null = null;
let platformChangeHandler: ((event: unknown) => void) | null = null;

export interface PlatformChangeObserverResult {
	supported: boolean;
	attached: boolean;
}

interface WasmMlsClientSecurityExtensions {
	setPlatformChangeObserver?: (callback: ((event: unknown) => void) | null) => void;
	setWitnessEndpoint?: (endpoint: string | null) => void;
	crossCheckWitness?: (
		targetDid?: string | null,
		endpointOverride?: string | null
	) => Promise<unknown>;
}

function hasWasmClientSecurityExport(
	client: wasm.WasmMlsClient | null,
	method: keyof WasmMlsClientSecurityExtensions
): boolean {
	if (client) {
		return typeof (client as unknown as WasmMlsClientSecurityExtensions)[method] === 'function';
	}
	const proto = (wasm.WasmMlsClient as { prototype?: WasmMlsClientSecurityExtensions } | undefined)
		?.prototype;
	return typeof proto?.[method] === 'function';
}

function attachPlatformChangeObserver(
	client: wasm.WasmMlsClient | null
): PlatformChangeObserverResult {
	if (!hasWasmClientSecurityExport(client, 'setPlatformChangeObserver')) {
		return { supported: false, attached: false };
	}
	if (!client) {
		return { supported: true, attached: false };
	}
	const ext = client as unknown as WasmMlsClientSecurityExtensions;
	const handler = platformChangeHandler;
	if (!handler) {
		try {
			ext.setPlatformChangeObserver?.(null);
		} catch {
			// Ignore observer detach errors on closed handles
		}
		return { supported: true, attached: false };
	}
	ext.setPlatformChangeObserver?.((rawEvent: unknown) => {
		let parsed: unknown = rawEvent;
		if (typeof rawEvent === 'string') {
			const trimmed = rawEvent.trim();
			if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
				try {
					parsed = JSON.parse(trimmed);
				} catch {
					parsed = rawEvent;
				}
			}
		}
		const payload = plain(parsed);
		// Dispatch asynchronously so a slow or throwing UI listener never stalls OPFS SQLite
		// transactions or MLS commit processing inside the worker.
		queueMicrotask(() => {
			try {
				void Promise.resolve(handler(payload)).catch(() => {});
			} catch {
				// Swallow listener exceptions
			}
		});
	});
	return { supported: true, attached: true };
}

function detachPlatformChangeObserver(client: wasm.WasmMlsClient | null): void {
	if (!client) return;
	const ext = client as unknown as WasmMlsClientSecurityExtensions;
	if (typeof ext.setPlatformChangeObserver !== 'function') return;
	try {
		ext.setPlatformChangeObserver(null);
	} catch {
		// Ignore observer detach errors on closed handles
	}
}

export interface BrowserOAuthConfig {
	clientId?: string;
	redirectUri?: string;
	cabUrl?: string;
	deliveryServiceDid?: string;
}

export interface BrowserSignedInAccount {
	did: string;
	handle: string;
	pds: string;
	grantedScopes: string[];
}

export interface BrowserPdsExchangeResponse {
	status: number;
	contentType?: string | null;
	headers: Array<[string, string]>;
	body: Uint8Array;
}

let petrelAuthClient: wasm.WasmAuthClient | null = null;
let petrelAuthConfigKey: string | null = null;
let activeOAuthDid: string | null = null;
let activeOAuthPds: string | null = null;

const OAUTH_IDB_NAME = 'catmos-oauth-v1';
const OAUTH_IDB_VERSION = 1;
const OAUTH_SECRETS_STORE = 'secrets';
const OAUTH_DPOP_KEYS_STORE = 'dpop_keys';

let oauthDbPromise: Promise<IDBDatabase> | null = null;

function openOAuthIdb(): Promise<IDBDatabase> {
	if (oauthDbPromise) return oauthDbPromise;
	oauthDbPromise = new Promise<IDBDatabase>((resolve, reject) => {
		const req = indexedDB.open(OAUTH_IDB_NAME, OAUTH_IDB_VERSION);
		req.onupgradeneeded = () => {
			const db = req.result;
			if (!db.objectStoreNames.contains(OAUTH_SECRETS_STORE)) {
				db.createObjectStore(OAUTH_SECRETS_STORE);
			}
			if (!db.objectStoreNames.contains(OAUTH_DPOP_KEYS_STORE)) {
				db.createObjectStore(OAUTH_DPOP_KEYS_STORE);
			}
		};
		req.onsuccess = () => resolve(req.result);
		req.onerror = () => {
			oauthDbPromise = null;
			reject(req.error ?? new Error('Failed to open catmos-oauth-v1 IndexedDB'));
		};
	});
	return oauthDbPromise;
}

function idbRequest<T>(req: IDBRequest<T>): Promise<T> {
	return new Promise<T>((resolve, reject) => {
		req.onsuccess = () => resolve(req.result);
		req.onerror = () => reject(req.error ?? new Error('IndexedDB request failed'));
	});
}

function idbTxComplete(tx: IDBTransaction): Promise<void> {
	return new Promise<void>((resolve, reject) => {
		tx.oncomplete = () => resolve();
		tx.onerror = () => reject(tx.error ?? new Error('IndexedDB transaction failed'));
		tx.onabort = () => reject(tx.error ?? new Error('IndexedDB transaction aborted'));
	});
}

function toUint8ArrayOrNull(value: unknown): Uint8Array | null {
	if (value == null) return null;
	if (value instanceof Uint8Array) return new Uint8Array(value);
	if (value instanceof ArrayBuffer) return new Uint8Array(value);
	if (ArrayBuffer.isView(value)) {
		return new Uint8Array(value.buffer, value.byteOffset, value.byteLength).slice();
	}
	return null;
}

async function oauthSecretDispatch(
	op: string,
	ns: string,
	key: string | null,
	value: Uint8Array | null
): Promise<Uint8Array | null | undefined> {
	const db = await openOAuthIdb();
	const prefix = `${ns}\0`;
	const compoundKey = key != null ? `${prefix}${key}` : '';

	if (op === 'get') {
		const tx = db.transaction(OAUTH_SECRETS_STORE, 'readonly');
		const done = idbTxComplete(tx);
		const raw = await idbRequest(tx.objectStore(OAUTH_SECRETS_STORE).get(compoundKey));
		await done;
		return toUint8ArrayOrNull(raw);
	}
	if (op === 'put') {
		if (!value) throw new Error('OAuth secret store put requires bytes');
		const tx = db.transaction(OAUTH_SECRETS_STORE, 'readwrite');
		const done = idbTxComplete(tx);
		tx.objectStore(OAUTH_SECRETS_STORE).put(new Uint8Array(value), compoundKey);
		await done;
		return undefined;
	}
	if (op === 'delete') {
		const tx = db.transaction(OAUTH_SECRETS_STORE, 'readwrite');
		const done = idbTxComplete(tx);
		tx.objectStore(OAUTH_SECRETS_STORE).delete(compoundKey);
		await done;
		return undefined;
	}
	if (op === 'take') {
		const tx = db.transaction(OAUTH_SECRETS_STORE, 'readwrite');
		const done = idbTxComplete(tx);
		const store = tx.objectStore(OAUTH_SECRETS_STORE);
		const raw = await new Promise<unknown>((resolve, reject) => {
			const req = store.get(compoundKey);
			req.onsuccess = () => {
				const found = req.result;
				if (found !== undefined) {
					store.delete(compoundKey);
				}
				resolve(found);
			};
			req.onerror = () => reject(req.error ?? new Error('IndexedDB take get failed'));
		});
		await done;
		return toUint8ArrayOrNull(raw);
	}
	if (op === 'delete_namespace') {
		const tx = db.transaction(OAUTH_SECRETS_STORE, 'readwrite');
		const done = idbTxComplete(tx);
		const store = tx.objectStore(OAUTH_SECRETS_STORE);
		const range = IDBKeyRange.bound(prefix, `${ns}\x01`, false, true);
		await new Promise<void>((resolve, reject) => {
			const cursorReq = store.openCursor(range);
			cursorReq.onsuccess = () => {
				const cursor = cursorReq.result;
				if (cursor) {
					cursor.delete();
					cursor.continue();
				} else {
					resolve();
				}
			};
			cursorReq.onerror = () => reject(cursorReq.error ?? new Error('Cursor delete failed'));
		});
		await done;
		return undefined;
	}
	throw new Error(`Unsupported OAuth secret store operation: ${op}`);
}

async function oauthDpopKeyDispatch(
	op: string,
	id: string,
	value: { key: CryptoKey; x: string; y: string } | null
): Promise<{ key: CryptoKey; x: string; y: string } | null | undefined> {
	const db = await openOAuthIdb();
	if (op === 'get') {
		const tx = db.transaction(OAUTH_DPOP_KEYS_STORE, 'readonly');
		const done = idbTxComplete(tx);
		const raw = await idbRequest(tx.objectStore(OAUTH_DPOP_KEYS_STORE).get(id));
		await done;
		return raw ?? null;
	}
	if (op === 'put') {
		if (!value) throw new Error('DPoP key store put requires entry');
		const tx = db.transaction(OAUTH_DPOP_KEYS_STORE, 'readwrite');
		const done = idbTxComplete(tx);
		tx.objectStore(OAUTH_DPOP_KEYS_STORE).put({ key: value.key, x: value.x, y: value.y }, id);
		await done;
		return undefined;
	}
	if (op === 'delete') {
		const tx = db.transaction(OAUTH_DPOP_KEYS_STORE, 'readwrite');
		const done = idbTxComplete(tx);
		tx.objectStore(OAUTH_DPOP_KEYS_STORE).delete(id);
		await done;
		return undefined;
	}
	throw new Error(`Unsupported DPoP key store operation: ${op}`);
}

function compareUtf8(a: string, b: string): number {
	const enc = new TextEncoder();
	const x = enc.encode(a);
	const y = enc.encode(b);
	const len = Math.min(x.length, y.length);
	for (let i = 0; i < len; i++) if (x[i] !== y[i]) return x[i] - y[i];
	return x.length - y.length;
}

async function ensurePetrelAuthClient(config?: BrowserOAuthConfig): Promise<wasm.WasmAuthClient> {
	await wasmReady;
	const key = JSON.stringify({
		clientId: config?.clientId ?? null,
		redirectUri: config?.redirectUri ?? null,
		cabUrl: config?.cabUrl ?? null,
		deliveryServiceDid: config?.deliveryServiceDid ?? null
	});
	if (petrelAuthClient && petrelAuthConfigKey === key) {
		return petrelAuthClient;
	}
	if (petrelAuthClient) {
		try {
			petrelAuthClient.free();
		} catch {
			// Ignore free error
		}
		petrelAuthClient = null;
	}
	petrelAuthClient = new wasm.WasmAuthClient(
		config?.clientId ?? null,
		config?.redirectUri ?? null,
		config?.cabUrl ?? null,
		config?.deliveryServiceDid ?? null,
		oauthSecretDispatch as unknown as (...args: unknown[]) => unknown,
		oauthDpopKeyDispatch as unknown as (...args: unknown[]) => unknown
	);
	petrelAuthConfigKey = key;
	return petrelAuthClient;
}

function hasLiveAuth(): boolean {
	return Boolean(activeOAuthDid || latestAuthToken);
}

// WASM return values may contain non-cloneable JsValue handles or BigInt (from Rust i64).
// Normalize in a single pass without JSON.stringify/JSON.parse roundtrips.
const plain = normalizeWasmValue;

const lastAdvancedReadSeq = new Map<string, number>();
const inFlightReadSeq = new Map<string, number>();
const roomHighWaterSeq = new Map<string, number>();
const roomLastMessageId = new Map<string, string>();
const knownConversationIds = new Set<string>();
const MAX_WORKER_MESSAGE_WINDOW_LIMIT = 500;

function syncKnownConversationIds(rows: Array<RawConversationRow & { conversationId?: unknown }>) {
	knownConversationIds.clear();
	for (const row of rows) {
		const cid =
			typeof row?.conversation_id === 'string'
				? row.conversation_id
				: typeof row?.conversationId === 'string'
					? row.conversationId
					: '';
		if (cid) knownConversationIds.add(cid);
	}
}

function didTargetRoomAccountForApplied(
	client: wasm.WasmMlsClient,
	conversationId: string,
	applied: number,
	beforeSeq: number | undefined
): boolean {
	if (
		beforeSeq === undefined ||
		!Number.isFinite(beforeSeq) ||
		beforeSeq < 0 ||
		!Number.isFinite(applied) ||
		applied <= 0
	) {
		return false;
	}
	const limit = Math.min(Math.max(20, Math.trunc(applied)), MAX_WORKER_MESSAGE_WINDOW_LIMIT);
	if (applied > limit) return false;
	try {
		const rows = (plain(client.listMessages(conversationId, null, limit)) as unknown[]) ?? [];
		let observedNew = 0;
		const seen = new Set<string>();
		for (const raw of rows) {
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			const row = raw as any;
			const msgId = String(row?.message_id ?? '');
			if (!msgId || seen.has(msgId)) continue;
			seen.add(msgId);
			const seq = Math.max(0, Number(row?.seq ?? 0));
			// Only strictly higher positive sequence numbers prove the row was newly applied
			// after `beforeSeq`. Historical `seq === 0` rows lack a pre-sync watermark, so
			// fall back to conservative unscoped reconciliation when proof is missing.
			if (seq > beforeSeq) {
				observedNew += 1;
			}
		}
		return observedNew >= applied;
	} catch {
		return false;
	}
}

function recordRoomHighWaterSeq(convoId: string, seq: number, lastId?: string) {
	if (!convoId || !Number.isFinite(seq) || seq < 0) return;
	const prev = roomHighWaterSeq.get(convoId) ?? -1;
	if (seq > prev) {
		roomHighWaterSeq.set(convoId, seq);
		if (lastId) roomLastMessageId.set(convoId, lastId);
	} else if (seq === prev && lastId && !roomLastMessageId.has(convoId)) {
		roomLastMessageId.set(convoId, lastId);
	}
}

function resetReadStateWatermarks() {
	lastAdvancedReadSeq.clear();
	inFlightReadSeq.clear();
	roomHighWaterSeq.clear();
	roomLastMessageId.clear();
	knownConversationIds.clear();
}

function clampMessageLimit(limit?: number): number {
	const parsed = typeof limit === 'number' && Number.isFinite(limit) ? Math.trunc(limit) : 50;
	return Math.max(1, Math.min(MAX_WORKER_MESSAGE_WINDOW_LIMIT, parsed));
}

interface RoomWatermark {
	seq: number;
	lastId: string;
}

function captureRoomWatermarks(
	client: wasm.WasmMlsClient,
	extraRoomId?: string
): Map<string, RoomWatermark> {
	const roomIds = new Set<string>();
	if (extraRoomId && extraRoomId !== '*') roomIds.add(extraRoomId);
	for (const cid of roomHighWaterSeq.keys()) {
		if (cid && cid !== '*') roomIds.add(cid);
	}
	for (const subId of subscriptions.keys()) {
		if (subId && subId !== '*') roomIds.add(subId);
	}
	try {
		const rooms =
			(plain(client.listConversations(null, 100)) as { conversation_id?: string }[]) ?? [];
		for (const room of rooms) {
			if (room?.conversation_id) roomIds.add(String(room.conversation_id));
		}
	} catch {
		// Ignore local listing errors during watermark capture
	}

	const watermarks = new Map<string, RoomWatermark>();
	for (const cid of roomIds) {
		try {
			const latestRows = (plain(client.listMessages(cid, null, 1)) as unknown[]) ?? [];
			if (latestRows.length > 0) {
				// eslint-disable-next-line @typescript-eslint/no-explicit-any
				const latest = latestRows[0] as any;
				const seq = Math.max(0, Number(latest?.seq ?? 0));
				const lastId = String(latest?.message_id ?? '');
				watermarks.set(cid, { seq, lastId });
			} else {
				watermarks.set(cid, { seq: 0, lastId: '' });
			}
		} catch {
			// Ignore per-room read errors
		}
	}
	return watermarks;
}

function encodeBase64Bytes(bytes: Uint8Array | number[]): string {
	const arr = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
	let bin = '';
	const chunkSize = 0x8000;
	for (let i = 0; i < arr.length; i += chunkSize) {
		bin += String.fromCharCode(...arr.subarray(i, i + chunkSize));
	}
	return btoa(bin);
}

function decodeSha256Bytes(sha256: string): Uint8Array | null {
	const trimmed = sha256.trim();
	if (!trimmed) return null;
	if (/^[0-9a-fA-F]{64}$/.test(trimmed)) {
		const out = new Uint8Array(32);
		for (let i = 0; i < 32; i += 1) {
			out[i] = Number.parseInt(trimmed.slice(i * 2, i * 2 + 2), 16);
		}
		return out;
	}
	try {
		const decoded = decodeBase64Bytes(trimmed);
		return decoded.byteLength === 32 ? decoded : null;
	} catch {
		return null;
	}
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function mapMessageRowToUi(rawRow: any, alreadyNormalized = false, collapsedByLocalBlock = false) {
	const row = alreadyNormalized ? rawRow : plain(rawRow);
	const { messageType, content, image, audio, embed, reaction, reply, edit, tombstone } =
		extractMessageDetails(String(row.plaintext_json ?? ''));
	const createdMs = Number(row.created_at_ms ?? Date.now());
	const isOwn = Boolean(row.is_own);
	return {
		id: String(row.message_id ?? ''),
		conversationId: String(row.conversation_id ?? ''),
		senderDid: String(row.sender_did ?? ''),
		senderHandle: '',
		content,
		timestamp: new Date(createdMs).toISOString(),
		sequenceNumber: Math.max(0, Number(row.seq ?? 0)),
		status: isOwn ? 'sent' : 'delivered',
		isOwn,
		messageType,
		...(reaction ? { reaction } : {}),
		...(edit ? { edit } : {}),
		...(tombstone ? { tombstone } : {}),
		...(reply ? { reply } : {}),
		...(image ? { image } : {}),
		...(audio ? { audio, audioAttachment: audio } : {}),
		...(embed ? { embed } : {}),
		...(collapsedByLocalBlock ? { collapsedByLocalBlock: true } : {})
	};
}

function listMessagesWithOptionalBlockFlags(
	client: wasm.WasmMlsClient,
	convoId: string,
	beforeSeq: bigint | null,
	limit: number
) {
	const dyn = client as unknown as {
		listChannelMessagesWithBlockFlags?: (
			conversationId: string,
			beforeSeq: bigint | null,
			limit: number
		) => unknown;
	};
	if (typeof dyn.listChannelMessagesWithBlockFlags === 'function') {
		const rawRows =
			(plain(dyn.listChannelMessagesWithBlockFlags(convoId, beforeSeq, limit)) as unknown[]) ?? [];
		return rawRows.map((entry) => {
			const record = entry as { message?: unknown; collapsedByLocalBlock?: unknown };
			if (record && typeof record === 'object' && 'message' in record && record.message) {
				return mapMessageRowToUi(record.message, true, Boolean(record.collapsedByLocalBlock));
			}
			return mapMessageRowToUi(entry, true, false);
		});
	}
	const rows = (plain(client.listMessages(convoId, beforeSeq, limit)) as unknown[]) ?? [];
	return rows.map((r) => mapMessageRowToUi(r, true, false));
}

function bestEffortAdvanceReadState(convoId: string, maxSeq: number) {
	if (!unifiedClient || !hasLiveAuth() || maxSeq < 1) return;
	const targetSeq = Math.trunc(maxSeq);
	if (
		targetSeq <= (lastAdvancedReadSeq.get(convoId) ?? 0) ||
		targetSeq <= (inFlightReadSeq.get(convoId) ?? 0)
	) {
		return;
	}
	inFlightReadSeq.set(convoId, targetSeq);
	unifiedClient
		.advanceReadState(convoId, BigInt(targetSeq))
		.then((res) => {
			const record = res as { readThroughSeq?: unknown; read_through_seq?: unknown } | null;
			const resolvedSeq = Number(record?.readThroughSeq ?? record?.read_through_seq ?? targetSeq);
			const prev = lastAdvancedReadSeq.get(convoId) ?? 0;
			lastAdvancedReadSeq.set(
				convoId,
				Math.max(prev, Number.isFinite(resolvedSeq) ? resolvedSeq : targetSeq)
			);
		})
		.catch(() => {})
		.finally(() => {
			if (inFlightReadSeq.get(convoId) === targetSeq) {
				inFlightReadSeq.delete(convoId);
			}
		});
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function mapSearchHitToUi(item: any): SearchHit {
	const conversationId = String(item?.conversationId ?? item?.conversation_id ?? '');
	const rawName = item?.conversationName ?? item?.conversation_name;
	const conversationName = typeof rawName === 'string' && rawName.trim() ? rawName : conversationId;
	const rawTimestamp = item?.timestamp;
	const createdAtMs = Number(item?.createdAtMs ?? item?.created_at_ms);
	const timestamp =
		typeof rawTimestamp === 'string' && rawTimestamp
			? rawTimestamp
			: Number.isFinite(createdAtMs)
				? new Date(createdAtMs).toISOString()
				: new Date(0).toISOString();
	return {
		messageId: String(item?.messageId ?? item?.message_id ?? ''),
		conversationId,
		conversationName,
		senderDid: String(item?.senderDid ?? item?.sender_did ?? ''),
		content: String(item?.content ?? ''),
		timestamp
	};
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function mapDetailedConversationToUi(item: any) {
	const members = Array.isArray(item.members) ? (item.members as string[]) : [];
	const metaTitle =
		typeof item.metaTitle === 'string' && item.metaTitle.trim() ? item.metaTitle : null;
	const rowTitle = typeof item.title === 'string' && item.title.trim() ? item.title : null;
	const id = String(item.conversationId ?? '');
	const displayName = metaTitle ?? rowTitle ?? (members.length > 0 ? members.join(', ') : id);
	const description =
		typeof item.metaDescription === 'string' && item.metaDescription.trim()
			? item.metaDescription
			: undefined;
	let lastMessage: string | undefined;
	let lastMessageAt: string | undefined;
	if (typeof item.lastMessagePlaintextJson === 'string') {
		lastMessage = extractMessageDetails(item.lastMessagePlaintextJson).content;
		lastMessageAt = new Date(Number(item.lastMessageCreatedAtMs ?? Date.now())).toISOString();
	}
	const conversationKind =
		item.conversationKind === 'channel' || item.conversation_kind === 'channel'
			? ('channel' as const)
			: item.conversationKind === 'group' || item.conversation_kind === 'group'
				? ('group' as const)
				: item.conversationKind === 'direct' || item.conversation_kind === 'direct'
					? ('direct' as const)
					: undefined;
	return {
		id,
		groupId: String(item.groupIdHex ?? ''),
		displayName,
		description,
		members,
		lastMessage,
		lastMessageAt,
		unreadCount: Math.max(0, Number(item.unreadCount ?? 0)),
		isGroup:
			conversationKind === 'channel' ||
			members.length > 2 ||
			members.length <= 1 ||
			Boolean(item.hasMetadata),
		...(conversationKind ? { conversationKind } : {})
	};
}

function mapConversationRowToUi(
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	rawRow: any,
	members: string[],
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	rawMeta: any,
	// eslint-disable-next-line @typescript-eslint/no-explicit-any
	rawLastMsg: any,
	alreadyNormalized = false
) {
	const row = alreadyNormalized ? rawRow : plain(rawRow);
	const meta = rawMeta ? (alreadyNormalized ? rawMeta : plain(rawMeta)) : null;
	const lastMsg = rawLastMsg ? (alreadyNormalized ? rawLastMsg : plain(rawLastMsg)) : null;
	const metaTitle = typeof meta?.title === 'string' && meta.title.trim() ? meta.title : null;
	const rowTitle = typeof row?.title === 'string' && row.title.trim() ? row.title : null;
	const displayName =
		metaTitle ??
		rowTitle ??
		(members.length > 0 ? members.join(', ') : String(row.conversation_id ?? ''));
	const description =
		typeof meta?.description === 'string' && meta.description.trim() ? meta.description : undefined;
	let lastMessage: string | undefined;
	let lastMessageAt: string | undefined;
	if (lastMsg) {
		lastMessage = extractMessageDetails(String(lastMsg.plaintext_json ?? '')).content;
		lastMessageAt = new Date(Number(lastMsg.created_at_ms ?? Date.now())).toISOString();
	}
	return {
		id: String(row.conversation_id ?? ''),
		groupId: bytesToHex(row.group_id),
		displayName,
		description,
		members,
		lastMessage,
		lastMessageAt,
		unreadCount: Math.max(0, Number(row.unread_count ?? 0)),
		isGroup: members.length > 2 || members.length <= 1 || meta !== null
	};
}

type RoleTransitionClient = wasm.WasmMlsClient & {
	promoteMember?: (conversationId: string, targetDid: string) => Promise<void>;
	demoteMember?: (conversationId: string, targetDid: string) => Promise<void>;
};

type TypingClient = wasm.WasmMlsClient & {
	sendTyping?: (conversationId: string, isTyping: boolean) => Promise<void>;
};

export const EDIT_MESSAGE_UNSUPPORTED_ERROR =
	'Editing messages is not supported in this browser runtime.';

export const DELETE_FOR_EVERYONE_UNSUPPORTED_ERROR =
	'Deleting messages for everyone is not supported in this browser runtime.';

export const LOCAL_DELETE_UNSUPPORTED_ERROR =
	'Deleting messages from this device is not supported in this browser runtime.';

function hasWasmRoleManagementSupport(client: wasm.WasmMlsClient | null): boolean {
	const target = (client ?? wasm.WasmMlsClient?.prototype) as
		{ promoteMember?: unknown; demoteMember?: unknown } | undefined;
	return typeof target?.promoteMember === 'function' && typeof target?.demoteMember === 'function';
}

export function hasWasmMessageEditSupport(client: wasm.WasmMlsClient | null): boolean {
	const target = (client ?? wasm.WasmMlsClient?.prototype) as { sendEdit?: unknown } | undefined;
	return typeof target?.sendEdit === 'function';
}

export function hasWasmDeleteForEveryoneSupport(client: wasm.WasmMlsClient | null): boolean {
	const target = (client ?? wasm.WasmMlsClient?.prototype) as
		{ sendTombstone?: unknown } | undefined;
	return typeof target?.sendTombstone === 'function';
}

export function hasWasmLocalDeleteSupport(client: wasm.WasmMlsClient | null): boolean {
	const target = (client ?? wasm.WasmMlsClient?.prototype) as
		{ deleteLocalMessage?: unknown } | undefined;
	return typeof target?.deleteLocalMessage === 'function';
}

function hasWasmRecoveryAttentionAcknowledgementSupport(
	client: wasm.WasmMlsClient | null
): boolean {
	const target = (client ?? wasm.WasmMlsClient?.prototype) as
		{ acknowledgeRecoveryAttention?: unknown } | undefined;
	return typeof target?.acknowledgeRecoveryAttention === 'function';
}

function requireUnified(): wasm.WasmMlsClient {
	if (!unifiedClient) {
		throw new Error('WasmMlsClient is not open');
	}
	return unifiedClient;
}

function notifyStorageChanges(client: wasm.WasmMlsClient, changed?: string | string[]) {
	if (unifiedClient !== client) return;
	const normalized =
		typeof changed === 'string'
			? changed
				? [changed]
				: undefined
			: Array.isArray(changed) && changed.length > 0
				? changed
				: undefined;
	for (const sub of subscriptions.values()) {
		if (sub.client !== client) continue;
		try {
			sub.storageChanged(normalized);
		} catch (error) {
			console.warn('[catmos] subscription storage read warning:', error);
		}
	}
}

const syncAccount = createInventoryPoll();

async function syncMessages(client: wasm.WasmMlsClient, conversationId?: string, periodic = false) {
	const targeted = Boolean(conversationId && typeof client.syncConversation === 'function');
	const targetedKnownRoom = Boolean(
		targeted && conversationId && knownConversationIds.has(conversationId)
	);
	let beforeTargetSeq: number | undefined;
	if (targetedKnownRoom) {
		beforeTargetSeq = roomHighWaterSeq.get(conversationId!);
		if (beforeTargetSeq === undefined) {
			try {
				const latestRows =
					(plain(client.listMessages(conversationId!, null, 1)) as unknown[]) ?? [];
				if (latestRows.length > 0) {
					// eslint-disable-next-line @typescript-eslint/no-explicit-any
					const latest = latestRows[0] as any;
					const latestSeq = Math.max(0, Number(latest?.seq ?? 0));
					if (latestSeq > 0) {
						beforeTargetSeq = latestSeq;
					}
				} else {
					beforeTargetSeq = 0;
				}
			} catch {
				// Leave undefined so post-sync verification falls back to unscoped reconciliation
			}
		}
	}
	// Only fall back to per-room `listMessages(cid, null, 1)` watermark diffing for untargeted
	// syncs when `listConversations` rows lack comparable metadata (e.g. minimal rows without
	// `updated_at_ms`/`unread_count`/`last_seq`/`epoch`). When metadata is present, wildcard
	// `storageChanged(undefined)` diffs `roomSnapshots` in a single `listConversations` call
	// with zero per-room `listMessages` scans.
	let beforeWatermarks: Map<string, RoomWatermark> | null = null;
	if (!targeted) {
		try {
			const rooms = (plain(client.listConversations(null, 100)) as RawConversationRow[]) ?? [];
			syncKnownConversationIds(rooms);
			if (!roomsHaveComparableMetadata(rooms)) {
				beforeWatermarks = captureRoomWatermarks(client, conversationId);
				for (const [cid, wm] of beforeWatermarks) {
					recordRoomHighWaterSeq(cid, wm.seq, wm.lastId || undefined);
				}
			}
		} catch {
			// Fall back to unscoped snapshot diffing on listing errors
		}
	}
	let applied: number | undefined;
	try {
		applied = targeted
			? await client.syncConversation(conversationId!)
			: await syncAccount(client, periodic);
		return applied;
	} finally {
		// A rejected sync can still have committed a deletion or an earlier room's entries,
		// and `sync_conversation_impl` in WASM falls back to full `sync_impl()` when the target
		// conversation is unknown or retired — which can apply messages to other rooms even on
		// a successful call. Only use the scoped single-room fast path when `conversationId` is a
		// known local room whose new messages account for all `applied` entries; otherwise fall
		// back to unscoped notification so all affected rooms surface.
		if (applied === undefined || applied > 0) {
			if (
				targetedKnownRoom &&
				applied !== undefined &&
				didTargetRoomAccountForApplied(client, conversationId!, applied, beforeTargetSeq)
			) {
				notifyStorageChanges(client, conversationId);
			} else if (beforeWatermarks) {
				const afterWatermarks = captureRoomWatermarks(client, conversationId);
				const changedIds: string[] = [];
				for (const [cid, after] of afterWatermarks) {
					const prev = beforeWatermarks.get(cid);
					if (!prev || after.seq !== prev.seq || after.lastId !== prev.lastId) {
						changedIds.push(cid);
					}
				}
				for (const cid of beforeWatermarks.keys()) {
					if (!afterWatermarks.has(cid)) {
						changedIds.push(cid);
					}
				}
				if (changedIds.length > 0) {
					notifyStorageChanges(client, changedIds);
				} else if (conversationId) {
					notifyStorageChanges(client, [conversationId]);
				} else {
					// Out-of-order lower-seq arrival or mid-history deletion when applied > 0 / error.
					notifyStorageChanges(client);
				}
				for (const [cid, after] of afterWatermarks) {
					recordRoomHighWaterSeq(cid, after.seq, after.lastId || undefined);
				}
			} else {
				notifyStorageChanges(client);
			}
		}
	}
}

async function ingestAndNotify(client: wasm.WasmMlsClient, eventJson: string) {
	const outcome = plain(await client.ingestLiveEvent(eventJson));
	if (Number(outcome?.applied) > 0) {
		notifyStorageChanges(
			client,
			typeof outcome.conversationId === 'string' ? outcome.conversationId : undefined
		);
	}
	return outcome;
}

const api = {
	// Keep background orchestration in the worker that owns the WASM instance.
	runDeferredRecovery: async () => {
		await wasmReady;
		if (unifiedClient) {
			return syncMessages(unifiedClient);
		}
		return 0;
	},
	startBackgroundTasks: async (intervalMs: number) => {
		await wasmReady;
		if (backgroundSyncTimer) {
			clearInterval(backgroundSyncTimer);
		}
		const effectiveIntervalMs = Math.max(5_000, intervalMs);
		const liveReconcileEveryTicks = Math.max(
			2,
			Math.ceil(WS_OPEN_RECONCILE_INTERVAL_MS / effectiveIntervalMs)
		);
		let bgTickCount = 0;
		backgroundSyncTimer = setInterval(() => {
			bgTickCount += 1;
			if (unifiedClient) {
				// Keep a slow reconciliation sync (~60s) even while a live WebSocket is open so
				// half-open sockets after sleep/network switches recover and pending browser group
				// leaves (`fulfill_pending_group_leave_for_conversation` inside `sync()`) complete.
				if (!hasOpenLiveSocket() || bgTickCount % liveReconcileEveryTicks === 0) {
					syncMessages(unifiedClient, undefined, true).catch((e) =>
						console.warn('[catmos] background sync warning:', e)
					);
				}
				unifiedClient
					.flushLabyrinthQueue()
					.catch((e) => console.warn('[catmos] background labyrinth flush warning:', e));
			}
		}, effectiveIntervalMs);
	},
	stopBackgroundTasks: async () => {
		await wasmReady;
		if (backgroundSyncTimer) {
			clearInterval(backgroundSyncTimer);
			backgroundSyncTimer = null;
		}
	},
	// Petrel direct OAuth via Client Assertion Backend (CAB)
	oauthStartLogin: async (identifier: string, config?: BrowserOAuthConfig): Promise<string> => {
		const client = await ensurePetrelAuthClient(config);
		return client.startLogin(identifier);
	},
	// Login/restore/logout and openUnifiedClient all mutate the OAuth binding on the unified
	// client; `clientLifecycle` keeps them from interleaving at await points (I-B QA fix).
	oauthCompleteLogin: (
		callbackUrl: string,
		config?: BrowserOAuthConfig,
		expectedDid?: string
	): Promise<BrowserSignedInAccount> =>
		clientLifecycle(async () => {
			const client = await ensurePetrelAuthClient(config);
			const result = plain(await client.completeLogin(callbackUrl)) as BrowserSignedInAccount;
			if (expectedDid && !isSameAccountDid(result.did, expectedDid)) {
				return result;
			}
			activeOAuthDid = result.did;
			activeOAuthPds = result.pds;
			if (unifiedClient && unifiedClient.accountDid() === result.did.trim().toLowerCase()) {
				unifiedClient.bindPetrelAuth(client);
			}
			return result;
		}),
	oauthRestoreSession: (config?: BrowserOAuthConfig): Promise<BrowserSignedInAccount | null> =>
		clientLifecycle(async () => {
			const client = await ensurePetrelAuthClient(config);
			const raw = await client.restoreSession();
			if (!raw) {
				activeOAuthDid = null;
				activeOAuthPds = null;
				return null;
			}
			const result = plain(raw) as BrowserSignedInAccount;
			activeOAuthDid = result.did;
			activeOAuthPds = result.pds;
			if (unifiedClient && unifiedClient.accountDid() === result.did.trim().toLowerCase()) {
				unifiedClient.bindPetrelAuth(client);
			}
			return result;
		}),
	oauthLogout: async (did: string, config?: BrowserOAuthConfig): Promise<void> => {
		// Do NOT queue on `clientLifecycle`: a hung `oauthRestoreSession` or `openUnifiedClient`
		// must never block sign-out from revoking/erasing `catmos-oauth-v1` (`acf_6f82c856`).
		activeOAuthDid = null;
		activeOAuthPds = null;
		if (unifiedClient) {
			try {
				unifiedClient.clearPetrelAuth();
			} catch {
				// Ignore borrow/closed handle warning during teardown
			}
		}
		try {
			const client = await ensurePetrelAuthClient(config);
			await client.logout(did);
		} finally {
			if (typeof indexedDB !== 'undefined') {
				try {
					const db = await openOAuthIdb();
					const stores = [OAUTH_SECRETS_STORE, OAUTH_DPOP_KEYS_STORE].filter((name) =>
						db.objectStoreNames.contains(name)
					);
					if (stores.length > 0) {
						const tx = db.transaction(stores, 'readwrite');
						const done = idbTxComplete(tx);
						for (const name of stores) {
							tx.objectStore(name).clear();
						}
						await done;
					}
					db.close();
				} catch {
					// Main-thread `purgeBrowserOAuthIdb` enforces final deletion after worker termination.
				} finally {
					oauthDbPromise = null;
				}
			}
		}
	},
	oauthServiceToken: async (
		did: string,
		audience: string,
		method: string,
		config?: BrowserOAuthConfig
	): Promise<string> => {
		const client = await ensurePetrelAuthClient(config);
		return client.serviceToken(did, audience, method);
	},
	oauthPdsExchange: async (
		did: string,
		method: string,
		path: string,
		headers?: Array<[string, string]>,
		body?: Uint8Array | null,
		contentType?: string | null,
		config?: BrowserOAuthConfig
	): Promise<BrowserPdsExchangeResponse> => {
		const client = await ensurePetrelAuthClient(config);
		const raw = (await client.pdsExchange(
			did,
			method,
			path,
			headers ?? null,
			body ?? null,
			contentType ?? null
		)) as {
			status: number;
			contentType?: string | null;
			headers?: Array<[string, string]>;
			body?: number[] | Uint8Array;
		};
		const bodyBytes =
			raw.body instanceof Uint8Array
				? raw.body
				: new Uint8Array(Array.isArray(raw.body) ? raw.body : []);
		return {
			status: Number(raw.status),
			contentType: raw.contentType ?? null,
			headers: Array.isArray(raw.headers) ? raw.headers : [],
			body: bodyBytes
		};
	},
	// Init & auth — void returns, discard WASM internals
	init: async (_config: object) => {
		await wasmReady;
	},
	setAuth: (_did: string, token: string) => {
		latestAuthToken = token;
		if (unifiedClient) {
			unifiedClient.setAuthToken(token);
		}
	},
	clearAuth: () => {
		latestAuthToken = null;
		activeOAuthDid = null;
		activeOAuthPds = null;
		resetReadStateWatermarks();
		if (backgroundSyncTimer) {
			clearInterval(backgroundSyncTimer);
			backgroundSyncTimer = null;
		}
		if (unifiedClient) {
			unifiedClient.setAuthToken(null);
			unifiedClient.clearPetrelAuth();
		}
	},
	setContentRootKey: async (key: Uint8Array) => {
		await wasmReady;
		const mod = wasm as unknown as { setContentRootKey?: (k: Uint8Array) => void };
		mod.setContentRootKey?.(key);
	},
	clearContentRootKey: async () => {
		await wasmReady;
		const mod = wasm as unknown as { clearContentRootKey?: () => void };
		mod.clearContentRootKey?.();
	},
	setup: async () => {
		await wasmReady;
		if (unifiedClient) {
			try {
				await syncMessages(unifiedClient);
			} catch (e) {
				console.warn('[catmos] initial unified sync warning:', e);
			}
		}
	},
	replenishKeyPackages: async () => {
		await wasmReady;
		if (unifiedClient) {
			// 0 = the service already holds a full inventory for this device.
			return await unifiedClient.replenishKeyPackages(10);
		}
		return undefined;
	},
	ping: () => wasm.catbird_mls_ping(),

	// Conversations — unified WasmMlsClient (`Spec §4` single DB)
	listConversations: async (sync = true) => {
		await wasmReady;
		if (!unifiedClient) return [];
		if (sync) {
			try {
				await syncMessages(unifiedClient, undefined, true);
			} catch (e) {
				console.warn('[catmos] listConversations sync warning:', e);
			}
		}
		const dynamicClient = unifiedClient as unknown as {
			listConversationsDetailed?: (beforeUpdatedMs: bigint | null, limit: number) => unknown[];
		};
		if (typeof dynamicClient.listConversationsDetailed === 'function') {
			const detailed = plain(dynamicClient.listConversationsDetailed(null, 100)) as unknown[];
			syncKnownConversationIds(
				(detailed ?? []) as Array<RawConversationRow & { conversationId?: unknown }>
			);
			return (detailed ?? []).map(mapDetailedConversationToUi);
		}
		const rows = (plain(unifiedClient.listConversations(null, 100)) as unknown[]) ?? [];
		syncKnownConversationIds(rows as RawConversationRow[]);
		return rows.map((row) => {
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			const convoId = String((row as any).conversation_id ?? '');
			const rawMembers = (plain(unifiedClient!.listMembers(convoId)) as unknown[]) ?? [];
			const members = rawMembers
				// eslint-disable-next-line @typescript-eslint/no-explicit-any
				.map((m: any) => (typeof m === 'string' ? m : String(m?.did ?? '')))
				.filter((d) => d.length > 0);
			const meta = plain(unifiedClient!.getGroupMetadata(convoId));
			const msgs = (plain(unifiedClient!.listMessages(convoId, null, 1)) as unknown[]) ?? [];
			const lastMsg = msgs.length > 0 ? msgs[0] : null;
			return mapConversationRowToUi(row, members, meta, lastMsg, true);
		});
	},
	createConversation: async (name: string, memberDids: string[], description?: string) => {
		await wasmReady;
		const client = requireUnified();
		const convoId = crypto.randomUUID().toLowerCase();
		const titleOpt = name.trim() ? name : null;
		const descOpt = description && description.trim() ? description : null;
		const row = await client.createGroup(
			convoId,
			client.homeDsDid(),
			memberDids,
			titleOpt,
			descOpt
		);
		const rawMembers = (plain(client.listMembers(convoId)) as unknown[]) ?? [];
		const members = rawMembers
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			.map((m: any) => (typeof m === 'string' ? m : String(m?.did ?? '')))
			.filter((d) => d.length > 0);
		const meta = client.getGroupMetadata(convoId);
		return mapConversationRowToUi(row, members, meta, null);
	},
	joinGroup: async (convoId: string) => {
		await wasmReady;
		const client = requireUnified();
		await syncMessages(client);
		const rows = (plain(client.listConversations(null, 100)) as unknown[]) ?? [];
		// eslint-disable-next-line @typescript-eslint/no-explicit-any
		const found = rows.find((r: any) => r.conversation_id === convoId);
		if (!found) throw new Error(`Conversation ${convoId} not found after sync`);
		const rawMembers = (plain(client.listMembers(convoId)) as unknown[]) ?? [];
		const members = rawMembers
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			.map((m: any) => (typeof m === 'string' ? m : String(m?.did ?? '')))
			.filter((d) => d.length > 0);
		const meta = client.getGroupMetadata(convoId);
		return mapConversationRowToUi(found, members, meta, null);
	},

	// Messages
	warmSendServiceAuth: async (): Promise<boolean> => {
		await wasmReady;
		if (!unifiedClient || !hasLiveAuth()) return false;
		const dyn = unifiedClient as unknown as {
			warmSendServiceAuth?: () => Promise<boolean>;
		};
		if (typeof dyn.warmSendServiceAuth !== 'function') return false;
		try {
			return Boolean(await dyn.warmSendServiceAuth());
		} catch {
			return false;
		}
	},
	ingestLiveEvent: async (eventJson: string) => {
		await wasmReady;
		if (!unifiedClient || !hasLiveAuth()) return null;
		if (typeof unifiedClient.ingestLiveEvent !== 'function') return null;
		return ingestAndNotify(unifiedClient, eventJson);
	},
	sendMessage: async (convoId: string, content: string) => {
		await wasmReady;
		const client = requireUnified();
		const msgId = crypto.randomUUID().toLowerCase();
		const encodedContent = encodeUserTextPayloadJson(content);
		const row = await client.sendMessage(convoId, msgId, encodedContent);
		(client as unknown as { warmSendServiceAuth?: () => Promise<boolean> })
			.warmSendServiceAuth?.()
			.catch(() => {});
		client.flushLabyrinthQueue().catch(() => {});
		return mapMessageRowToUi(row);
	},
	sendImage: async (
		convoId: string,
		content: string,
		data: Uint8Array,
		contentType: string,
		width: number,
		height: number,
		altText?: string,
		reply?: { messageId: string; senderDid: string; preview: string }
	) => {
		await wasmReady;
		const client = requireUnified();
		if (reply && !wasmClientSupportsImageReplies(client)) {
			throw new Error('Image replies are not supported by this browser MLS client.');
		}
		const uploaded = await client.uploadConversationAttachment(
			convoId,
			data,
			contentType || 'image/jpeg'
		);
		const msgId = crypto.randomUUID().toLowerCase();
		const row = reply
			? await (Reflect.apply(client.sendMediaAttachmentMessage, client, [
					convoId,
					msgId,
					content,
					uploaded,
					width,
					height,
					altText ?? null,
					null,
					null,
					null,
					reply
				]) as Promise<unknown>)
			: await client.sendMediaAttachmentMessage(
					convoId,
					msgId,
					content,
					uploaded,
					width,
					height,
					altText ?? null,
					null,
					null,
					null
				);
		(client as unknown as { warmSendServiceAuth?: () => Promise<boolean> })
			.warmSendServiceAuth?.()
			.catch(() => {});
		client.flushLabyrinthQueue().catch(() => {});
		return mapMessageRowToUi(row);
	},
	getMessages: async (convoId: string, before?: string, markRead = true, limit = 50) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const beforeSeq = before && /^\d+$/.test(before) ? BigInt(before) : null;
		const boundedLimit = clampMessageLimit(limit);
		const mapped = listMessagesWithOptionalBlockFlags(
			unifiedClient,
			convoId,
			beforeSeq,
			boundedLimit
		);
		mapped.sort((a, b) => a.sequenceNumber - b.sequenceNumber);
		const latestMsg = mapped.length > 0 ? mapped[mapped.length - 1] : null;
		const maxSeq = latestMsg ? latestMsg.sequenceNumber : 0;
		if (!before) recordRoomHighWaterSeq(convoId, maxSeq, latestMsg?.id);
		if (markRead && !before) bestEffortAdvanceReadState(convoId, maxSeq);
		return mapped;
	},
	getImageAttachment: async (
		blobId: string,
		keyB64: string,
		ivB64: string,
		sha256: string,
		contentType: string,
		_convoId = '',
		declaredSize = 0
	) => {
		await wasmReady;
		if (!isSafeAttachmentBlobId(blobId)) {
			throw new Error('Invalid attachment locator');
		}
		if (declaredSize > MAX_IMAGE_ATTACHMENT_BYTES + 64) {
			throw new Error(
				`Attachment exceeds maximum allowed size (${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
			);
		}
		const client = requireUnified();
		const keyBytes = decodeBase64Bytes(keyB64);
		const ivBytes = decodeBase64Bytes(ivB64);
		const shaBytes = decodeSha256Bytes(sha256);
		const bytes = await client.downloadConversationAttachment(blobId, keyBytes, ivBytes, shaBytes);
		if (bytes.byteLength > MAX_IMAGE_ATTACHMENT_BYTES) {
			throw new Error(`Decrypted attachment exceeds maximum size (${bytes.byteLength} bytes)`);
		}
		if (declaredSize > 0 && bytes.byteLength > declaredSize) {
			throw new Error(
				`Decrypted attachment (${bytes.byteLength} bytes) exceeds declared size (${declaredSize} bytes)`
			);
		}
		const mime = sanitizeRasterImageMime(contentType);
		return `data:${mime};base64,${encodeBase64Bytes(bytes)}`;
	},
	fetchNewMessages: async (convoId: string, limit = 50) => {
		await wasmReady;
		if (!unifiedClient) return [];
		try {
			await syncMessages(unifiedClient, convoId);
		} catch (e) {
			console.warn('[catmos] fetchNewMessages sync warning:', e);
		}
		const boundedLimit = clampMessageLimit(limit);
		const mapped = listMessagesWithOptionalBlockFlags(unifiedClient, convoId, null, boundedLimit);
		mapped.sort((a, b) => a.sequenceNumber - b.sequenceNumber);
		const latestMsg = mapped.length > 0 ? mapped[mapped.length - 1] : null;
		const maxSeq = latestMsg ? latestMsg.sequenceNumber : 0;
		recordRoomHighWaterSeq(convoId, maxSeq, latestMsg?.id);
		bestEffortAdvanceReadState(convoId, maxSeq);
		return mapped;
	},
	sendReaction: async (convoId: string, msgId: string, emoji: string, action: string) => {
		await wasmReady;
		const client = requireUnified();
		const reactionMsgId = crypto.randomUUID().toLowerCase();
		const normalizedAction = action === 'remove' ? 'remove' : 'add';
		const typedClient = client as unknown as {
			sendReaction?: (
				convoId: string,
				messageId: string,
				targetMessageId: string,
				emoji: string,
				action: string
			) => Promise<unknown>;
		};
		if (typeof typedClient.sendReaction === 'function') {
			await typedClient.sendReaction(convoId, reactionMsgId, msgId, emoji, normalizedAction);
		} else {
			// Include `text: ''` only in the legacy fallback so pinned catbird-mls-web's
			// `canonical_labyrinth_frame_for_text` recognizes the structured frame instead of
			// double-wrapping it as plain text for other clients.
			const payload = JSON.stringify({
				version: 1,
				messageType: 'reaction',
				text: '',
				reaction: {
					messageId: msgId,
					emoji,
					action: normalizedAction
				}
			});
			await client.sendMessage(convoId, reactionMsgId, payload);
		}
		(client as unknown as { warmSendServiceAuth?: () => Promise<boolean> })
			.warmSendServiceAuth?.()
			.catch(() => {});
		client.flushLabyrinthQueue().catch(() => {});
	},
	editMessage: async (
		convoId: string,
		targetMessageId: string,
		replacementText: string,
		targetSeq?: number
	) => {
		await wasmReady;
		const client = requireUnified();
		const editMsgId = crypto.randomUUID().toLowerCase();
		const typedClient = client as unknown as {
			sendEdit?: (
				convoId: string,
				messageId: string,
				targetMessageId: string,
				replacementText: string,
				targetSeq?: bigint | null
			) => Promise<unknown>;
		};
		if (typeof typedClient.sendEdit !== 'function') {
			throw new Error(EDIT_MESSAGE_UNSUPPORTED_ERROR);
		}
		if (targetSeq !== undefined) {
			if (!Number.isSafeInteger(targetSeq) || targetSeq < 1) {
				throw new Error(
					`targetSeq ${targetSeq} is out of range (expected 1..=${Number.MAX_SAFE_INTEGER})`
				);
			}
		}
		const seqBigInt = targetSeq !== undefined ? BigInt(targetSeq) : null;
		await typedClient.sendEdit(convoId, editMsgId, targetMessageId, replacementText, seqBigInt);
		(client as unknown as { warmSendServiceAuth?: () => Promise<boolean> })
			.warmSendServiceAuth?.()
			.catch(() => {});
		client.flushLabyrinthQueue().catch(() => {});
	},
	deleteMessageForEveryone: async (
		convoId: string,
		targetMessageId: string,
		targetSeq?: number
	) => {
		await wasmReady;
		const client = requireUnified();
		const tombstoneMsgId = crypto.randomUUID().toLowerCase();
		const typedClient = client as unknown as {
			sendTombstone?: (
				convoId: string,
				messageId: string,
				targetMessageId: string,
				targetSeq?: bigint | null
			) => Promise<unknown>;
		};
		if (typeof typedClient.sendTombstone !== 'function') {
			throw new Error(DELETE_FOR_EVERYONE_UNSUPPORTED_ERROR);
		}
		if (targetSeq !== undefined) {
			if (!Number.isSafeInteger(targetSeq) || targetSeq < 1) {
				throw new Error(
					`targetSeq ${targetSeq} is out of range (expected 1..=${Number.MAX_SAFE_INTEGER})`
				);
			}
		}
		const seqBigInt = targetSeq !== undefined ? BigInt(targetSeq) : null;
		await typedClient.sendTombstone(convoId, tombstoneMsgId, targetMessageId, seqBigInt);
		(client as unknown as { warmSendServiceAuth?: () => Promise<boolean> })
			.warmSendServiceAuth?.()
			.catch(() => {});
		client.flushLabyrinthQueue().catch(() => {});
	},
	deleteMessageLocally: async (convoId: string, messageId: string) => {
		await wasmReady;
		const client = requireUnified();
		const typedClient = client as unknown as {
			deleteLocalMessage?: (convoId: string, messageId: string) => Promise<void> | void;
		};
		if (typeof typedClient.deleteLocalMessage !== 'function') {
			throw new Error(LOCAL_DELETE_UNSUPPORTED_ERROR);
		}
		await typedClient.deleteLocalMessage(convoId, messageId);
	},
	updateCursor: async (convoId: string, cursor: string) => {
		await wasmReady;
		if (!unifiedClient) return;
		const trimmed = cursor.trim();
		if (/^\d+$/.test(trimmed)) {
			const seq = BigInt(trimmed);
			if (seq >= 1n) {
				await unifiedClient.acknowledgeEntriesUpTo(convoId, seq);
				bestEffortAdvanceReadState(convoId, Number(seq));
			}
		} else {
			const rows = (plain(unifiedClient.listMessages(convoId, null, 1)) as unknown[]) ?? [];
			if (rows.length > 0) {
				// eslint-disable-next-line @typescript-eslint/no-explicit-any
				const latestSeq = Number((rows[0] as any)?.seq ?? 0);
				bestEffortAdvanceReadState(convoId, latestSeq);
			}
		}
	},

	subscribe: async (
		convoId: string,
		onMessage: (data: unknown) => void,
		onEvent: (data: unknown) => void,
		onStatus: (status: unknown) => void,
		_cursor?: string
	) => {
		await wasmReady;
		subscriptions.get(convoId)?.close();
		subscriptions.delete(convoId);
		if (!unifiedClient) return;

		const client = unifiedClient;
		const seenIds = new Set<string>();
		// Baseline sequence watermark captured before live updates for each room so pre-existing
		// history does not fire `onMessage` without running a 50-row seed read, while newer
		// out-of-order lower-sequence messages still deliver via `seenIds`.
		const seedHighWaterSeq = new Map<string, number>();
		// Lightweight per-room metadata snapshot for wildcard subscriptions so unscoped syncs
		// only scan rooms whose timestamp, unread counter, sequence, or epoch actually changed.
		const roomSnapshots = new Map<string, RoomSnapshot>();

		const ensureHighWaterSeeded = (cid: string): number => {
			const existing = seedHighWaterSeq.get(cid);
			if (existing !== undefined) return existing;
			const cached = roomHighWaterSeq.get(cid);
			if (cached !== undefined) {
				seedHighWaterSeq.set(cid, cached);
				return cached;
			}
			let seq = 0;
			try {
				const latestRows = (plain(client.listMessages(cid, null, 1)) as unknown[]) ?? [];
				if (latestRows.length > 0) {
					// eslint-disable-next-line @typescript-eslint/no-explicit-any
					const latest = latestRows[0] as any;
					seq = Math.max(0, Number(latest?.seq ?? 0));
					const latestId = String(latest?.message_id ?? '');
					if (latestId) seenIds.add(`${cid}:${latestId}`);
				}
			} catch {
				// Ignore seeding errors on empty/unjoined conversations
			}
			seedHighWaterSeq.set(cid, seq);
			recordRoomHighWaterSeq(cid, seq);
			return seq;
		};

		if (convoId !== '*') {
			ensureHighWaterSeeded(convoId);
		} else {
			try {
				const rooms = (plain(client.listConversations(null, 100)) as RawConversationRow[]) ?? [];
				syncKnownConversationIds(rooms);
				const initialSeqs = captureRoomSnapshots(rooms, roomSnapshots);
				for (const [cid, seq] of initialSeqs) {
					seedHighWaterSeq.set(cid, seq);
					recordRoomHighWaterSeq(cid, seq);
				}
			} catch {
				// Ignore seeding errors if local DB has no conversations yet
			}
		}

		let closed = false;
		let running = false;
		let catchupQueued = false;
		let tickCount = 0;
		let liveOpenTicks = 0;
		let ws: WebSocket | null = null;
		let wsOpen = false;
		let disconnectReported = false;
		const pendingFrames: Array<{ raw: string; bytes: number }> = [];
		let queuedBytes = 0;
		let drainingWs = false;

		const reportDisconnect = (type: 'disconnected' | 'error', reason: string) => {
			if (closed || unifiedClient !== client || disconnectReported) return;
			disconnectReported = true;
			wsOpen = false;
			liveOpenTicks = 0;
			onStatus({ type, reason });
		};

		const triggerCatchupSync = () => {
			if (closed || unifiedClient !== client) return;
			if (running) {
				catchupQueued = true;
				return;
			}
			running = true;
			catchupQueued = false;
			const room = convoId !== '*' ? convoId : undefined;
			syncMessages(client, room)
				.catch((err) => {
					console.warn('[catmos] live event catch-up sync warning:', err);
				})
				.finally(() => {
					running = false;
					if (catchupQueued && !closed && unifiedClient === client) {
						catchupQueued = false;
						triggerCatchupSync();
					}
				});
		};

		const drainLiveFrames = async () => {
			if (drainingWs) return;
			drainingWs = true;
			try {
				while (!closed && unifiedClient === client && pendingFrames.length > 0) {
					const next = pendingFrames.shift()!;
					queuedBytes = Math.max(0, queuedBytes - next.bytes);
					try {
						const outcome = await ingestAndNotify(client, next.raw);
						if (closed || unifiedClient !== client || !outcome) continue;
						const evType = String(outcome.eventType ?? '');
						const evCid =
							typeof outcome.conversationId === 'string' ? outcome.conversationId : null;
						if (evType.endsWith('typingEvent') && evCid && (convoId === '*' || evCid === convoId)) {
							const expiresAt =
								typeof outcome.expiresAt === 'string' && outcome.expiresAt.trim()
									? outcome.expiresAt
									: undefined;
							onEvent({
								type: 'typing',
								data: {
									conversationId: evCid,
									senderDid: String(outcome.typingSenderDid ?? ''),
									isTyping: Boolean(outcome.isTyping),
									...(expiresAt ? { expiresAt } : {})
								}
							});
							continue;
						}
						if (evType.endsWith('joinRequestEvent') && evCid) {
							onEvent({
								type: 'joinRequestsUpdated',
								data: {
									conversationId: evCid,
									kind: String(outcome.joinRequestKind ?? ''),
									joinRequestId: String(outcome.joinRequestId ?? ''),
									requesterDid:
										typeof outcome.requesterDid === 'string' ? outcome.requesterDid : null
								}
							});
							if (Number(outcome.applied) > 0) {
								onEvent({
									type: 'inviteLinksUpdated',
									data: { conversationId: evCid }
								});
							}
							continue;
						}
						if (
							evCid &&
							(evType.endsWith('conversationChangedEvent') ||
								evType.endsWith('inviteLinkCreatedEntry') ||
								evType.endsWith('inviteLinkRevokedEntry'))
						) {
							onEvent({
								type: 'inviteLinksUpdated',
								data: { conversationId: evCid }
							});
						}
					} catch (err) {
						console.warn('[catmos] live event ingest failed; scheduling catch-up sync:', err);
						triggerCatchupSync();
					}
				}
			} finally {
				drainingWs = false;
				if (!closed && unifiedClient === client && pendingFrames.length > 0) {
					void drainLiveFrames();
				}
			}
		};

		const emitUnseenMessages = (targetIds: string[]) => {
			for (const cid of targetIds) {
				let baseline = seedHighWaterSeq.get(cid);
				if (baseline === undefined) {
					baseline = roomHighWaterSeq.get(cid) ?? 0;
					seedHighWaterSeq.set(cid, baseline);
				}
				const rows = (plain(client.listMessages(cid, null, 20)) as unknown[]) ?? [];
				const ordered = rows
					.map((r) => mapMessageRowToUi(r, true))
					.sort((a, b) => a.sequenceNumber - b.sequenceNumber);
				for (const msg of ordered) {
					const key = `${cid}:${msg.id}`;
					if (!msg.id) continue;
					if (msg.sequenceNumber > 0) {
						recordRoomHighWaterSeq(cid, msg.sequenceNumber);
						if (msg.sequenceNumber <= baseline || seenIds.has(key)) continue;
						seenIds.add(key);
						onMessage(msg);
					} else if (!seenIds.has(key)) {
						seenIds.add(key);
						onMessage(msg);
					}
				}
			}
		};

		const storageChanged = (changedIds?: string[]) => {
			if (changedIds && changedIds.length > 0) {
				const relevant =
					convoId !== '*' ? (changedIds.includes(convoId) ? [convoId] : []) : changedIds;
				if (relevant.length === 0) return;
				try {
					emitUnseenMessages(relevant);
				} finally {
					for (const cid of relevant) {
						onEvent({ type: 'messagesChanged', conversationId: cid });
					}
				}
				return;
			}
			try {
				if (convoId !== '*') {
					emitUnseenMessages([convoId]);
				} else {
					const rooms = (plain(client.listConversations(null, 100)) as RawConversationRow[]) ?? [];
					syncKnownConversationIds(rooms);
					const changedIds = diffChangedRooms(rooms, roomSnapshots);
					if (changedIds.length > 0) emitUnseenMessages(changedIds);
				}
			} finally {
				onEvent({ type: 'messagesChanged' });
			}
		};

		// Connect live `subscribeEvents` WebSocket (`WP-1` 0-RTT inline push) when available,
		// keeping the periodic delta sync below as a resilient fallback during outages.
		const dynStreamClient = unifiedClient as unknown as {
			prepareSubscriptionTicket?: () => Promise<unknown>;
			ingestLiveEvent?: (raw: string) => Promise<unknown>;
		};
		const canLiveStream =
			typeof WebSocket !== 'undefined' &&
			hasLiveAuth() &&
			typeof dynStreamClient.prepareSubscriptionTicket === 'function' &&
			typeof dynStreamClient.ingestLiveEvent === 'function';

		if (canLiveStream) {
			onStatus('connecting');
			void dynStreamClient.prepareSubscriptionTicket!()
				.then((rawTicket) => {
					if (closed || unifiedClient !== client) return;
					// eslint-disable-next-line @typescript-eslint/no-explicit-any
					const ticketObj = plain(rawTicket) as any;
					const endpoint = String(ticketObj?.endpoint ?? '');
					const ticket = String(ticketObj?.ticket ?? '');
					if (!endpoint || !ticket) {
						reportDisconnect('error', 'Subscription ticket missing endpoint or token');
						return;
					}
					let socket: WebSocket;
					try {
						const url = new URL(endpoint);
						url.searchParams.set('ticket', ticket);
						if (typeof ticketObj?.eventCursor === 'string' && ticketObj.eventCursor) {
							url.searchParams.set('cursor', ticketObj.eventCursor);
						}
						socket = new WebSocket(url.toString());
					} catch (err) {
						reportDisconnect(
							'error',
							err instanceof Error ? err.message : String(err || 'Failed to open WebSocket')
						);
						return;
					}
					ws = socket;
					socket.onopen = () => {
						if (closed || ws !== socket || unifiedClient !== client) return;
						wsOpen = true;
						disconnectReported = false;
						onStatus('connected');
					};
					socket.onerror = () => {
						if (closed || ws !== socket || unifiedClient !== client) return;
						wsOpen = false;
						reportDisconnect('error', 'WebSocket connection error');
					};
					socket.onclose = (ev) => {
						if (closed || ws !== socket || unifiedClient !== client) return;
						ws = null;
						wsOpen = false;
						const reason =
							ev?.reason || (ev?.code ? `WebSocket closed (${ev.code})` : 'WebSocket closed');
						reportDisconnect('disconnected', reason);
					};
					socket.onmessage = (ev) => {
						if (closed || ws !== socket || typeof ev.data !== 'string') return;
						const rawFrame = ev.data;
						// Quick upper-bound check before exact UTF-8 byte scan (`max 4 bytes/UTF-16 code unit`).
						const frameBytes =
							rawFrame.length > MAX_LIVE_EVENT_FRAME_BYTES
								? rawFrame.length
								: utf8ByteLength(rawFrame);
						if (
							frameBytes > MAX_LIVE_EVENT_FRAME_BYTES ||
							pendingFrames.length >= MAX_LIVE_EVENT_QUEUE_FRAMES ||
							queuedBytes + frameBytes > MAX_LIVE_EVENT_QUEUE_BYTES
						) {
							pendingFrames.length = 0;
							queuedBytes = 0;
							wsOpen = false;
							if (ws === socket) {
								ws = null;
							}
							try {
								socket.close(1008, 'Live event buffer exceeded');
							} catch {
								// Ignore WebSocket close error
							}
							triggerCatchupSync();
							reportDisconnect('disconnected', 'Live event buffer exceeded');
							return;
						}
						pendingFrames.push({ raw: rawFrame, bytes: frameBytes });
						queuedBytes += frameBytes;
						void drainLiveFrames();
					};
				})
				.catch((err) => {
					if (closed || unifiedClient !== client) return;
					const reason =
						err instanceof Error
							? err.message
							: String(err || 'Subscription ticket request failed');
					reportDisconnect('error', reason);
				});
		} else {
			// Offline, mock, or demo environments without live WebSocket auth rely on the fallback timer.
			onStatus('connected');
		}

		const timer = setInterval(async () => {
			if (closed || running || unifiedClient !== client) return;
			if (wsOpen) {
				// While the live WebSocket is open, skip aggressive 3s polling. If no background
				// task timer is running to perform the ~60s reconciliation sync, reconcile here.
				liveOpenTicks += 1;
				if (backgroundSyncTimer !== null || liveOpenTicks < WS_OPEN_FALLBACK_POLL_TICKS) {
					return;
				}
				liveOpenTicks = 0;
				running = true;
				try {
					await syncMessages(client, undefined, true);
				} catch (err) {
					console.warn('[catmos] unified subscription reconciliation sync warning:', err);
				} finally {
					running = false;
				}
				return;
			}
			liveOpenTicks = 0;
			running = true;
			tickCount += 1;
			try {
				const room = convoId !== '*' && tickCount % 5 !== 0 ? convoId : undefined;
				await syncMessages(client, room, true);
			} catch (err) {
				console.warn('[catmos] unified subscription sync warning:', err);
			} finally {
				running = false;
			}
		}, SUBSCRIPTION_POLL_INTERVAL_MS);

		subscriptions.set(convoId, {
			client,
			storageChanged,
			isWsOpen: () => !closed && wsOpen,
			close() {
				closed = true;
				wsOpen = false;
				pendingFrames.length = 0;
				queuedBytes = 0;
				clearInterval(timer);
				if (ws) {
					const socket = ws;
					ws = null;
					socket.onopen = null;
					socket.onerror = null;
					socket.onclose = null;
					socket.onmessage = null;
					try {
						socket.close();
					} catch {
						// Ignore WebSocket close error
					}
				}
			}
		});
	},
	unsubscribe: (convoId: string) => {
		subscriptions.get(convoId)?.close();
		subscriptions.delete(convoId);
	},

	// Members
	getMembers: async (convoId: string) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const rawMembers = (plain(unifiedClient.listMembers(convoId)) as unknown[]) ?? [];
		// eslint-disable-next-line @typescript-eslint/no-explicit-any
		return rawMembers.map((m: any) =>
			typeof m === 'string'
				? {
						did: m,
						handle: '',
						displayName: undefined,
						role: 'Member',
						status: 'active' as const
					}
				: {
						did: String(m?.did ?? ''),
						handle: typeof m?.handle === 'string' ? m.handle : '',
						displayName:
							typeof m?.displayName === 'string' && m.displayName ? m.displayName : undefined,
						role: typeof m?.role === 'string' && m.role ? m.role : 'Member',
						status:
							typeof m?.status === 'string' && m.status.toLowerCase() === 'pending'
								? ('pending' as const)
								: ('active' as const)
					}
		);
	},
	addParticipants: async (convoId: string, did: string) => {
		await wasmReady;
		const client = requireUnified();
		await client.addGroupMembers(convoId, [did]);
	},
	addGroupMembers: async (convoId: string, memberDids: string[]) => {
		await wasmReady;
		const client = requireUnified();
		await client.addGroupMembers(convoId, memberDids);
	},
	demoteMember: async (convoId: string, did: string) => {
		await wasmReady;
		const client = requireUnified() as RoleTransitionClient;
		if (typeof client.demoteMember !== 'function') {
			throw new Error('Member role demotion is not supported by this browser WASM build.');
		}
		await client.demoteMember(convoId, did);
	},
	sendTyping: async (convoId: string, isTyping: boolean) => {
		await wasmReady;
		const client = unifiedClient as TypingClient | null;
		if (!client || typeof client.sendTyping !== 'function') return;
		try {
			await client.sendTyping(convoId, isTyping);
		} catch (err) {
			console.debug('[mls-worker] Best-effort sendTyping failed:', err);
		}
	},
	promoteMember: async (convoId: string, did: string) => {
		await wasmReady;
		const client = requireUnified() as RoleTransitionClient;
		if (typeof client.promoteMember !== 'function') {
			throw new Error('Member role promotion is not supported by this browser WASM build.');
		}
		await client.promoteMember(convoId, did);
	},
	removeParticipants: async (convoId: string, did: string) => {
		await wasmReady;
		const client = requireUnified();
		const selfDid = String(client.accountDid() ?? '')
			.trim()
			.toLowerCase();
		let isCallerAdmin = false;

		try {
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			const rawMeta = plain(client.getGroupMetadata(convoId)) as any;
			const metaJson =
				typeof rawMeta?.metadata_json === 'string' && rawMeta.metadata_json.trim()
					? JSON.parse(rawMeta.metadata_json)
					: rawMeta;
			if (metaJson && typeof metaJson === 'object') {
				const roster = metaJson.roster;
				if (roster && typeof roster === 'object' && !Array.isArray(roster)) {
					for (const [memberDid, entry] of Object.entries(roster as Record<string, unknown>)) {
						if (memberDid.trim().toLowerCase() !== selfDid || !entry || typeof entry !== 'object') {
							continue;
						}
						const rec = entry as Record<string, unknown>;
						const status = String(rec.status ?? 'active').toLowerCase();
						const role = String(rec.role ?? '').toLowerCase();
						isCallerAdmin = status === 'active' && (role === 'admin' || role === 'owner');
						break;
					}
				} else if (Array.isArray(metaJson.admin_dids ?? metaJson.admins)) {
					const adminList = (metaJson.admin_dids ?? metaJson.admins) as unknown[];
					isCallerAdmin = adminList.some(
						(entry) =>
							String(entry ?? '')
								.trim()
								.toLowerCase() === selfDid
					);
				}
			}
		} catch {
			// Fall back to member roster role projection below.
		}

		if (!isCallerAdmin) {
			const rawMembers = (plain(client.listMembers(convoId)) as unknown[]) ?? [];
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			const selfEntry = rawMembers.find((m: any) => {
				if (!m || typeof m !== 'object') return false;
				return (
					String(m.did ?? '')
						.trim()
						.toLowerCase() === selfDid
				);
			}) as Record<string, unknown> | undefined;
			if (selfEntry) {
				const role = String(selfEntry.role ?? '').toLowerCase();
				isCallerAdmin = role === 'admin' || role === 'owner' || selfEntry.is_admin === true;
			}
		}

		await client.removeGroupMember(isCallerAdmin, convoId, did);
	},
	leaveConversation: async (convoId: string) => {
		await wasmReady;
		const client = requireUnified();
		const requests = (plain(client.listRequests(null)) as unknown[]) ?? [];
		// eslint-disable-next-line @typescript-eslint/no-explicit-any
		const pending = requests.find((r: any) => {
			const matchesId = r?.conversation_id === convoId || r?.request_id === convoId;
			const consent = String(r?.consent ?? '');
			const isPending =
				consent === 'incomingPending' ||
				consent === 'outgoingPending' ||
				consent === 'incoming_pending' ||
				consent === 'outgoing_pending';
			return matchesId && isPending;
		});
		if (pending) {
			// eslint-disable-next-line @typescript-eslint/no-explicit-any
			await client.declineDirectRequest(String((pending as any).request_id));
		} else {
			await client.leaveConversation(convoId);
			knownConversationIds.delete(convoId);
		}
	},

	// Profiles & search
	getProfiles: async (dids: string[]) => {
		await wasmReady;
		return plain(await wasm.catbird_mls_get_profiles(dids));
	},
	searchUsers: async (query: string) => {
		await wasmReady;
		return plain(await wasm.catbird_mls_search_users(query));
	},
	searchMessages: async (query: string): Promise<SearchHit[] | null> => {
		await wasmReady;
		if (!query.trim() || !unifiedClient) return [];
		const dynamicClient = unifiedClient as unknown as {
			searchMessages?: (query: string) => unknown[];
		};
		if (typeof dynamicClient.searchMessages !== 'function') {
			return null;
		}
		const hits = (plain(dynamicClient.searchMessages(query)) as unknown[]) ?? [];
		return hits.map(mapSearchHitToUi);
	},
	checkOptInStatus: async (
		dids: string[],
		opts?: {
			did?: string;
			homeDsDid?: string;
			homeDsEndpoint?: string;
			oauthConfig?: BrowserOAuthConfig;
		}
	) => {
		await wasmReady;
		const actorDid = opts?.did ?? activeOAuthDid;
		const deviceId = unifiedDeviceId;
		// Not signed in, or this device is not enrolled yet: nobody is reachable
		// from here, so answer "unknown" (empty) instead of failing.
		if (!actorDid || !deviceId || !(petrelAuthClient || opts?.oauthConfig)) return [];
		const targets = [...new Set(dids.map((d) => d.split('#')[0].trim()).filter(Boolean))].sort(
			compareUtf8
		);
		if (targets.length === 0) return [];
		const client = await ensurePetrelAuthClient(opts?.oauthConfig);
		const dsDid = (opts?.homeDsDid ?? 'did:web:chat.catbird.blue').split('#')[0];
		const endpoint = (opts?.homeDsEndpoint ?? 'https://chat.catbird.blue').replace(/\/+$/, '');
		const method = 'blue.catbird.chat.getDevices';
		const present = new Set<string>();
		// The delivery service accepts 1 to 5 sorted DIDs per call.
		for (let i = 0; i < targets.length; i += 5) {
			const chunk = targets.slice(i, i + 5);
			const token = await client.serviceToken(actorDid, `${dsDid}#atproto_mls`, method);
			const query = new URLSearchParams({ actorDeviceId: deviceId });
			for (const did of chunk) query.append('userDids', did);
			const response = await fetch(`${endpoint}/xrpc/${method}?${query.toString()}`, {
				headers: { Authorization: `Bearer ${token}` }
			});
			if (!response.ok) {
				throw new Error(`Chat availability check failed (${response.status}).`);
			}
			const body = (await response.json()) as { devices?: Array<{ userDid?: string }> };
			for (const device of body.devices ?? []) {
				if (typeof device.userDid === 'string') present.add(device.userDid);
			}
		}
		return targets.map((did) => ({ did, optedIn: present.has(did) }));
	},

	// Group metadata
	getGroupMetadata: async (convoId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const result = unifiedClient.getGroupMetadata(convoId);
		return result ? plain(result) : null;
	},
	updateGroupMetadata: async (
		convoId: string,
		title: string | null,
		description: string | null,
		_avatarBlobLocator: string | null,
		_avatarContentType: string | null,
		_avatarBytes: Uint8Array | null
	) => {
		await wasmReady;
		const client = requireUnified();
		const existing = client.getGroupMetadata(convoId);
		const existingPlain = existing ? plain(existing) : null;
		const nextTitle = title ?? existingPlain?.title ?? '';
		const nextDesc = description ?? existingPlain?.description ?? '';
		const result = await client.updateGroupMetadata(convoId, nextTitle, nextDesc);
		return result ? plain(result) : null;
	},

	// Voice messages
	sendVoice: async (
		convoId: string,
		audioData: Uint8Array,
		contentType: string,
		durationMs: number,
		waveform: number[],
		transcript?: string
	) => {
		await wasmReady;
		if (audioData.byteLength > MAX_IMAGE_ATTACHMENT_BYTES) {
			throw new Error(
				`Voice message exceeds maximum allowed size (${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
			);
		}
		const client = requireUnified();
		const mime = sanitizeAudioMime(contentType);
		const boundedWaveform = normalizeWaveform(waveform, MAX_WAVEFORM_SEND_SAMPLES);
		const uploaded = await client.uploadConversationAttachment(convoId, audioData, mime);
		const msgId = crypto.randomUUID().toLowerCase();
		const row = await client.sendMediaAttachmentMessage(
			convoId,
			msgId,
			'',
			uploaded,
			null,
			null,
			null,
			BigInt(Math.max(1, Math.round(durationMs))),
			boundedWaveform,
			transcript ?? null
		);
		client.flushLabyrinthQueue().catch(() => {});
		return mapMessageRowToUi(row);
	},
	fetchAndDecryptBlob: async (
		blobId: string,
		key: Uint8Array | number[],
		iv: Uint8Array | number[],
		sha256: string,
		declaredSize = 0
	) => {
		await wasmReady;
		if (!isSafeAttachmentBlobId(blobId)) {
			throw new Error('Invalid attachment locator');
		}
		if (declaredSize > MAX_IMAGE_ATTACHMENT_BYTES + 64) {
			throw new Error(
				`Attachment exceeds maximum allowed size (${MAX_IMAGE_ATTACHMENT_BYTES} bytes)`
			);
		}
		const client = requireUnified();
		const keyBytes = key instanceof Uint8Array ? key : new Uint8Array(key);
		const ivBytes = iv instanceof Uint8Array ? iv : new Uint8Array(iv);
		const shaBytes = decodeSha256Bytes(sha256);
		const bytes = await client.downloadConversationAttachment(blobId, keyBytes, ivBytes, shaBytes);
		if (bytes.byteLength > MAX_IMAGE_ATTACHMENT_BYTES) {
			throw new Error(`Decrypted attachment exceeds maximum size (${bytes.byteLength} bytes)`);
		}
		if (declaredSize > 0 && bytes.byteLength > declaredSize) {
			throw new Error(
				`Decrypted attachment (${bytes.byteLength} bytes) exceeds declared size (${declaredSize} bytes)`
			);
		}
		const transferable =
			bytes.byteOffset === 0 &&
			bytes.byteLength === bytes.buffer.byteLength &&
			bytes.buffer instanceof ArrayBuffer
				? bytes
				: bytes.slice();
		return typeof Comlink.transfer === 'function'
			? Comlink.transfer(transferable, [transferable.buffer])
			: transferable;
	},

	// -----------------------------------------------------------------------
	// Unified Clean-Slate WasmMlsClient (`catbird-mls/<did_hash>.db`, `G2`, `D4`, `I15`, `I16`)
	// -----------------------------------------------------------------------
	openUnifiedClient: async (params: {
		accountDid: string;
		deviceId: string;
		homeDsDid: string;
		homeDsEndpoint: string;
		pdsEndpoint: string;
		dbKeyHex: string;
		authToken?: string | null;
		oauthConfig?: BrowserOAuthConfig;
		approvingMemberDid?: string | null;
	}): Promise<{
		accountDid: string;
		accountDidHash: string;
		localStateWasReset?: boolean;
		roleManagementSupported?: boolean;
		supportsImageReplies?: boolean;
		messageEditSupported?: boolean;
		deleteForEveryoneSupported?: boolean;
		localDeleteSupported?: boolean;
		supportsRecoveryAttentionAcknowledgement?: boolean;
	}> =>
		clientLifecycle(async () => {
			await wasmReady;
			if (params.authToken !== undefined) {
				latestAuthToken = params.authToken;
			}
			const effectivePds = params.pdsEndpoint.trim() || activeOAuthPds || '';
			const authClient =
				petrelAuthClient ??
				(params.oauthConfig ? await ensurePetrelAuthClient(params.oauthConfig) : null);
			const normalizedTarget = params.accountDid.trim().toLowerCase();
			const normalizedApprovingMember = params.approvingMemberDid?.trim().toLowerCase() || null;
			// Only attach `session_member_did` on WasmMlsClient when opening a distinct Group DID
			// session; when already routed to the personal `@member` DID, pass `null` so
			// `resolve_mls_actor_identity` treats it as the personal account (`member_did != session_did`).
			const distinctApprovingMember =
				normalizedApprovingMember && normalizedApprovingMember !== normalizedTarget
					? params.approvingMemberDid!.trim()
					: null;
			if (unifiedClient && unifiedClient.accountDid() === normalizedTarget) {
				unifiedDeviceId = params.deviceId;
				const sessionClient = unifiedClient as unknown as {
					setSessionMemberDid?: (did?: string | null) => void;
				};
				if (
					params.approvingMemberDid !== undefined &&
					typeof sessionClient.setSessionMemberDid === 'function'
				) {
					sessionClient.setSessionMemberDid(distinctApprovingMember);
				}
				if (authClient && activeOAuthDid?.trim().toLowerCase() === normalizedTarget) {
					unifiedClient.bindPetrelAuth(authClient);
				}
				if (latestAuthToken !== null) {
					unifiedClient.setAuthToken(latestAuthToken);
				}
				attachPlatformChangeObserver(unifiedClient);
				return {
					accountDid: unifiedClient.accountDid(),
					accountDidHash: unifiedClient.accountDidHash(),
					localStateWasReset: false,
					roleManagementSupported: hasWasmRoleManagementSupport(unifiedClient),
					supportsImageReplies: wasmClientSupportsImageReplies(unifiedClient),
					messageEditSupported: hasWasmMessageEditSupport(unifiedClient),
					deleteForEveryoneSupported: hasWasmDeleteForEveryoneSupport(unifiedClient),
					localDeleteSupported: hasWasmLocalDeleteSupport(unifiedClient),
					supportsRecoveryAttentionAcknowledgement:
						hasWasmRecoveryAttentionAcknowledgementSupport(unifiedClient)
				};
			}
			if (unifiedClient) {
				detachPlatformChangeObserver(unifiedClient);
				try {
					unifiedClient.close();
				} catch {
					// Ignore prior handle close
				}
				unifiedClient = null;
				unifiedDeviceId = null;
			}
			resetReadStateWatermarks();
			const staticOpenClient = wasm.WasmMlsClient as unknown as {
				openForSessionAsync?: (
					accountDid: string,
					deviceId: string,
					homeDsDid: string,
					homeDsEndpoint: string,
					pdsEndpoint: string,
					dbKeyHex: string,
					approvingMemberDid?: string | null
				) => Promise<wasm.WasmMlsClient>;
			};
			if (distinctApprovingMember && typeof staticOpenClient.openForSessionAsync === 'function') {
				unifiedClient = await staticOpenClient.openForSessionAsync(
					params.accountDid,
					params.deviceId,
					params.homeDsDid,
					params.homeDsEndpoint,
					effectivePds,
					params.dbKeyHex,
					distinctApprovingMember
				);
			} else {
				unifiedClient = await wasm.WasmMlsClient.openAsync(
					params.accountDid,
					params.deviceId,
					params.homeDsDid,
					params.homeDsEndpoint,
					effectivePds,
					params.dbKeyHex
				);
			}
			const clientWithResetFlag = unifiedClient as unknown as {
				localStateWasReset?: () => boolean;
			};
			const localStateWasReset =
				typeof clientWithResetFlag.localStateWasReset === 'function'
					? Boolean(clientWithResetFlag.localStateWasReset())
					: false;
			unifiedDeviceId = params.deviceId;
			if (authClient && activeOAuthDid?.trim().toLowerCase() === normalizedTarget) {
				unifiedClient.bindPetrelAuth(authClient);
			}
			if (latestAuthToken !== null) {
				unifiedClient.setAuthToken(latestAuthToken);
			}
			attachPlatformChangeObserver(unifiedClient);
			return {
				accountDid: unifiedClient.accountDid(),
				accountDidHash: unifiedClient.accountDidHash(),
				localStateWasReset,
				roleManagementSupported: hasWasmRoleManagementSupport(unifiedClient),
				supportsImageReplies: wasmClientSupportsImageReplies(unifiedClient),
				messageEditSupported: hasWasmMessageEditSupport(unifiedClient),
				deleteForEveryoneSupported: hasWasmDeleteForEveryoneSupport(unifiedClient),
				localDeleteSupported: hasWasmLocalDeleteSupport(unifiedClient),
				supportsRecoveryAttentionAcknowledgement:
					hasWasmRecoveryAttentionAcknowledgementSupport(unifiedClient)
			};
		}),
	resetLocalDatabase: async (accountDid: string) =>
		clientLifecycle(async () => {
			await wasmReady;
			const normalizedTarget = accountDid.trim().toLowerCase();
			if (unifiedClient && unifiedClient.accountDid() === normalizedTarget) {
				detachPlatformChangeObserver(unifiedClient);
				try {
					unifiedClient.close();
				} catch {
					// Ignore prior handle close
				}
				unifiedClient = null;
				unifiedDeviceId = null;
			}
			resetReadStateWatermarks();
			const staticClient = wasm.WasmMlsClient as unknown as {
				resetLocalDatabase: (did: string) => Promise<void>;
			};
			await staticClient.resetLocalDatabase(accountDid);
		}),
	chatDataGeneration: async () => {
		await wasmReady;
		const dynWasm = wasm as unknown as {
			catbird_mls_chat_data_generation: () => string;
		};
		return dynWasm.catbird_mls_chat_data_generation();
	},
	currentDeviceId: async () => {
		await wasmReady;
		if (unifiedClient) {
			const dynamicClient = unifiedClient as unknown as { deviceId?: () => string };
			if (typeof dynamicClient.deviceId === 'function') {
				return dynamicClient.deviceId();
			}
		}
		return unifiedDeviceId;
	},
	syncUnified: async () => {
		await wasmReady;
		if (!unifiedClient) return 0;
		return syncMessages(unifiedClient);
	},
	evaluateSpacesEligibility: async (pdsSupportsSpaces: boolean, grantedScopes: string[]) => {
		await wasmReady;
		if (!unifiedClient) throw new Error('WasmMlsClient is not open');
		return plain(unifiedClient.evaluateSpacesEligibility(pdsSupportsSpaces, grantedScopes));
	},
	enrollUnifiedDevice: async (pdsSupportsSpaces: boolean, grantedScopes: string[]) => {
		await wasmReady;
		if (!unifiedClient) throw new Error('WasmMlsClient is not open');
		return plain(await unifiedClient.enrollDevice(pdsSupportsSpaces, grantedScopes));
	},
	labyrinthStatus: async () => {
		await wasmReady;
		if (!unifiedClient) throw new Error('WasmMlsClient is not open');
		return plain(unifiedClient.labyrinthStatus());
	},
	labyrinthRecoveryPresence: async () => {
		await wasmReady;
		if (!unifiedClient) throw new Error('WasmMlsClient is not open');
		const clientWithPresence = unifiedClient as unknown as {
			labyrinthRecoveryPresence?: () => Promise<unknown>;
		};
		if (typeof clientWithPresence.labyrinthRecoveryPresence !== 'function') {
			return null;
		}
		return plain(await clientWithPresence.labyrinthRecoveryPresence());
	},
	enableLabyrinthLive: async () => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.enableLabyrinthLive());
	},
	isDevicePendingApproval: async () => {
		await wasmReady;
		return requireUnified().isDevicePendingApproval();
	},
	isDeviceRecordPending: async () => {
		await wasmReady;
		return requireUnified().isDeviceRecordPending();
	},
	setupRecoveryCode: async () => {
		await wasmReady;
		const client = requireUnified();
		return client.createRecoveryCodeLive();
	},
	acknowledgeRecoveryAttention: async () => {
		await wasmReady;
		const client = requireUnified();
		if (typeof client.acknowledgeRecoveryAttention !== 'function') {
			throw new Error('Confirming a saved recovery code is not supported on this build yet.');
		}
		return plain(client.acknowledgeRecoveryAttention());
	},
	restoreWithRecoveryCode: async (recoveryCodeInput: string) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.restoreWithRecoveryCodeLive(recoveryCodeInput));
	},
	registerPasskeyPrf: async (
		credentialId: Uint8Array,
		prfOutput32: Uint8Array,
		rpId?: string | null
	) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.registerPasskeyPrfLive(credentialId, prfOutput32, rpId ?? undefined));
	},
	listPasskeyBundlesForRpId: async (rpId: string) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.listPasskeyBundlesForRpId(rpId));
	},
	restoreWithPasskeyPrf: async (credentialId: Uint8Array, prfOutput32: Uint8Array) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.restoreWithPasskeyPrf(credentialId, prfOutput32));
	},
	approveSiblingDevice: async (targetDeviceId: string) => {
		await wasmReady;
		const client = requireUnified();
		await client.approveDevice(targetDeviceId);
		return plain(client.labyrinthStatus());
	},
	listRegisteredDevices: async () => {
		await wasmReady;
		return plain(await requireUnified().listDevices());
	},
	revokeRegisteredDevice: async (targetDeviceId: string) => {
		await wasmReady;
		return plain(await requireUnified().revokeDevice(targetDeviceId));
	},
	retireCurrentDevice: async () => {
		await wasmReady;
		if (!unifiedClient) return false;
		await unifiedClient.retireCurrentDevice();
		return true;
	},
	deleteAccountData: async () => {
		await wasmReady;
		const client = requireUnified();
		await client.deleteAccountData();
		if (backgroundSyncTimer) {
			clearInterval(backgroundSyncTimer);
			backgroundSyncTimer = null;
		}
		for (const sub of subscriptions.values()) {
			sub.close();
		}
		subscriptions.clear();
		try {
			client.close();
		} catch {
			// Ignore handle close failure after wipe
		}
		unifiedClient = null;
		unifiedDeviceId = null;
		latestAuthToken = null;
		return true;
	},
	initiateOtcPairing: async () => {
		await wasmReady;
		return plain(await requireUnified().initiateOtcPairing());
	},
	startLiveOtcPairing: async (sixDigitCode: string) => {
		await wasmReady;
		return plain(await requireUnified().startOtcPairing(sixDigitCode));
	},
	startOtcPairingWithGeneratedCode: async () => {
		await wasmReady;
		return plain(await requireUnified().startOtcPairingWithGeneratedCode());
	},
	pollOtcPairing: async (sixDigitCode: string) => {
		await wasmReady;
		return plain(await requireUnified().pollOtcPairing(sixDigitCode));
	},
	listPendingOtcSessions: async () => {
		await wasmReady;
		return plain(await requireUnified().listPendingOtcSessions());
	},
	cancelOtcPairing: async () => {
		await wasmReady;
		requireUnified().cancelOtcPairing();
	},
	respondLiveOtcPairing: async (sessionIdHex: string, sixDigitCode?: string | null) => {
		await wasmReady;
		await requireUnified().respondOtcPairing(sessionIdHex, sixDigitCode ?? null);
	},
	completeLiveOtcPairing: async (sixDigitCode: string) => {
		await wasmReady;
		return plain(await requireUnified().completeLiveOtcPairing(sixDigitCode));
	},
	proposePeerRepin: async (peerDid: string) => {
		await wasmReady;
		return plain(await requireUnified().proposePeerRepin(peerDid));
	},
	repinPeer: async (peerDid: string, confirmedHead: Uint8Array) => {
		await wasmReady;
		await requireUnified().repinPeer(peerDid, confirmedHead);
	},
	setPlatformChangeObserver: async (
		handler: ((event: unknown) => void) | null
	): Promise<PlatformChangeObserverResult> => {
		await wasmReady;
		if (!hasWasmClientSecurityExport(unifiedClient, 'setPlatformChangeObserver')) {
			platformChangeHandler = null;
			return { supported: false, attached: false };
		}
		platformChangeHandler = handler;
		return attachPlatformChangeObserver(unifiedClient);
	},
	setWitnessEndpoint: async (endpoint: string | null): Promise<boolean> => {
		await wasmReady;
		const ext = requireUnified() as unknown as WasmMlsClientSecurityExtensions;
		if (typeof ext.setWitnessEndpoint !== 'function') {
			return false;
		}
		ext.setWitnessEndpoint(endpoint);
		return true;
	},
	crossCheckWitness: async (
		targetDid?: string | null,
		endpointOverride?: string | null
	): Promise<object | null> => {
		await wasmReady;
		const ext = requireUnified() as unknown as WasmMlsClientSecurityExtensions;
		if (typeof ext.crossCheckWitness !== 'function') {
			return null;
		}
		return plain(await ext.crossCheckWitness(targetDid ?? null, endpointOverride ?? null)) as
			object | null;
	},
	signSiblingLeafApproval: async (
		targetDeviceId: string,
		targetSignaturePublicKey: Uint8Array,
		targetAuthGeneration: number
	) => {
		await wasmReady;
		return requireUnified().signSiblingLeafApproval(
			targetDeviceId,
			targetSignaturePublicKey,
			BigInt(Math.trunc(targetAuthGeneration))
		);
	},
	issuedSiblingLeafApproval: async (targetDeviceId: string) => {
		await wasmReady;
		return requireUnified().issuedSiblingLeafApproval(targetDeviceId) ?? null;
	},
	storeOwnAdmissionProof: async (proofJson: string) => {
		await wasmReady;
		requireUnified().storeOwnAdmissionProof(proofJson);
	},
	parseQrRendezvousPayload: async (qrJson: string) => {
		await wasmReady;
		return plain(wasm.parseQrRendezvousPayload(qrJson));
	},
	qrRendezvousStart: async (
		jktNew: string,
		clientId?: string | null,
		deviceLabel?: string | null
	) => {
		await wasmReady;
		if (activeQrInitiator) {
			try {
				activeQrInitiator.free();
			} catch {
				// ignore
			}
			activeQrInitiator = null;
		}
		activeQrInitiator = new wasm.WasmQrRendezvousInitiator(
			jktNew,
			clientId ?? undefined,
			deviceLabel ?? undefined
		);
		return activeQrInitiator.offerBytes();
	},
	qrRendezvousQrPayloadJson: async (channelUrl: string) => {
		await wasmReady;
		if (!activeQrInitiator) throw new Error('No active QR rendezvous initiator');
		return activeQrInitiator.qrPayloadJson(channelUrl);
	},
	qrRendezvousAcceptKemReply: async (kemAcceptBytes: Uint8Array) => {
		await wasmReady;
		if (!activeQrInitiator) throw new Error('No active QR rendezvous initiator');
		return activeQrInitiator.acceptKemReply(kemAcceptBytes);
	},
	qrRendezvousFinishHandoff: async (handoffFrameBytes: Uint8Array) => {
		await wasmReady;
		if (!activeQrInitiator) throw new Error('No active QR rendezvous initiator');
		const inst = activeQrInitiator;
		activeQrInitiator = null;
		try {
			return plain(inst.finishHandoff(handoffFrameBytes));
		} finally {
			try {
				inst.free();
			} catch {
				// ignore
			}
		}
	},
	qrRendezvousCancelInitiator: async () => {
		if (activeQrInitiator) {
			try {
				activeQrInitiator.free();
			} catch {
				// ignore
			}
			activeQrInitiator = null;
		}
	},
	qrRendezvousScanOffer: async (qrJson: string, offerBytes: Uint8Array) => {
		await wasmReady;
		if (activeQrResponder) {
			try {
				activeQrResponder.free();
			} catch {
				// ignore
			}
			activeQrResponder = null;
		}
		activeQrResponder = new wasm.WasmQrRendezvousResponder(qrJson, offerBytes);
		return {
			kemAcceptBytes: activeQrResponder.kemAcceptBytes(),
			checkCode: activeQrResponder.checkCode(),
			requestedJkt: activeQrResponder.requestedJkt(),
			deviceLabel: activeQrResponder.deviceLabel() ?? null
		};
	},
	qrRendezvousSealHandoff: async (enteredCheckCode: string, bundle: unknown) => {
		await wasmReady;
		if (!activeQrResponder) throw new Error('No active QR rendezvous responder');
		const inst = activeQrResponder;
		activeQrResponder = null;
		try {
			return inst.sealConfirmedHandoff(enteredCheckCode, bundle);
		} finally {
			try {
				inst.free();
			} catch {
				// ignore
			}
		}
	},
	qrRendezvousCancelResponder: async () => {
		if (activeQrResponder) {
			try {
				activeQrResponder.free();
			} catch {
				// ignore
			}
			activeQrResponder = null;
		}
	},
	revokeLabyrinthDevice: async (targetDeviceId: string) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.revokeLabyrinthDevice(targetDeviceId));
	},
	flushLabyrinthQueue: async () => {
		await wasmReady;
		return Number(await requireUnified().flushLabyrinthQueue());
	},
	verifyAndReindexHistory: async (conversationId: string) => {
		await wasmReady;
		return Number(await requireUnified().verifyAndReindexHistory(conversationId));
	},
	getReadState: async (conversationId: string) => {
		await wasmReady;
		return plain(await requireUnified().getReadState(conversationId));
	},
	advanceReadState: async (conversationId: string, candidateSeq: number) => {
		await wasmReady;
		return plain(
			await requireUnified().advanceReadState(
				conversationId,
				BigInt(Math.max(0, Math.trunc(candidateSeq)))
			)
		);
	},
	listReadStates: async () => {
		await wasmReady;
		return plain(await requireUnified().listReadStates());
	},
	listDirectRequests: async (consentFilter?: string | null) => {
		await wasmReady;
		if (!unifiedClient) return [];
		return plain(unifiedClient.listRequests(consentFilter ?? null));
	},
	acceptDirectRequest: async (requestId: string) => {
		await wasmReady;
		const client = requireUnified();
		await client.acceptDirectRequest(requestId);
	},
	declineDirectRequest: async (requestId: string) => {
		await wasmReady;
		const client = requireUnified();
		await client.declineDirectRequest(requestId);
	},

	// -----------------------------------------------------------------------
	// First-Class Group Invite Links & Join Requests (`Spec §5.1–§5.6`)
	// -----------------------------------------------------------------------
	parseInviteLinkUrl: async (rawUrlOrFragment: string) => {
		await wasmReady;
		return plain(wasm.parseInviteLinkUrl(rawUrlOrFragment));
	},
	createInviteLink: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.createInviteLink(input));
	},
	revokeInviteLink: async (conversationId: string, inviteLinkId: string) => {
		await wasmReady;
		const client = requireUnified();
		await client.revokeInviteLink(conversationId, inviteLinkId);
	},
	previewInviteLink: async (rawUrlOrFragment: string) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.previewInviteLink(rawUrlOrFragment));
	},
	listInviteLinks: async (conversationId: string, includeRevoked = false) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.listInviteLinks(conversationId, Boolean(includeRevoked)));
	},
	redeemInviteLink: async (rawUrlOrFragment: string) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.redeemInviteLink(rawUrlOrFragment));
	},
	resolveJoinRequest: async (conversationId: string, joinRequestId: string, approve: boolean) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.resolveJoinRequest(conversationId, joinRequestId, Boolean(approve)));
	},
	withdrawJoinRequest: async (
		conversationId: string,
		sequencerDid: string,
		joinRequestId: string
	) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.withdrawJoinRequest(conversationId, sequencerDid, joinRequestId));
	},
	listJoinRequests: async (conversationId: string) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.listJoinRequests(conversationId));
	},
	listOwnJoinRequests: async (includeResolved = false) => {
		await wasmReady;
		const client = requireUnified();
		return plain(await client.listOwnJoinRequests(Boolean(includeResolved)));
	},

	// -----------------------------------------------------------------------
	// Atmosphere Groups Workspaces & MLS Channels (`Phase 1`, `Spec §4–§5`, `§9`)
	// -----------------------------------------------------------------------
	resolveMlsActorIdentity: async (session: unknown) => {
		await wasmReady;
		const dyn = wasm as unknown as { resolveMlsActorIdentity?: (session: unknown) => unknown };
		if (typeof dyn.resolveMlsActorIdentity !== 'function') {
			throw new Error('resolveMlsActorIdentity is not available in this WASM build');
		}
		return plain(dyn.resolveMlsActorIdentity(session));
	},
	requirePersonalMlsIdentity: async (session: unknown) => {
		await wasmReady;
		const dyn = wasm as unknown as {
			requirePersonalMlsIdentity?: (session: unknown) => string;
		};
		if (typeof dyn.requirePersonalMlsIdentity !== 'function') {
			throw new Error('requirePersonalMlsIdentity is not available in this WASM build');
		}
		return dyn.requirePersonalMlsIdentity(session);
	},
	validateWorkspaceBinding: async (binding: unknown) => {
		await wasmReady;
		const dyn = wasm as unknown as { validateWorkspaceBinding?: (binding: unknown) => void };
		if (typeof dyn.validateWorkspaceBinding !== 'function') {
			throw new Error('validateWorkspaceBinding is not available in this WASM build');
		}
		dyn.validateWorkspaceBinding(binding);
	},
	verifyTwoWayWorkspaceBinding: async (input: unknown) => {
		await wasmReady;
		const dyn = wasm as unknown as {
			verifyTwoWayWorkspaceBinding?: (input: unknown) => unknown;
		};
		if (typeof dyn.verifyTwoWayWorkspaceBinding !== 'function') {
			throw new Error('verifyTwoWayWorkspaceBinding is not available in this WASM build');
		}
		return plain(dyn.verifyTwoWayWorkspaceBinding(input));
	},
	workspaceSpaceUri: async (groupDid: string) => {
		await wasmReady;
		const dyn = wasm as unknown as { workspaceSpaceUri?: (groupDid: string) => string };
		if (typeof dyn.workspaceSpaceUri !== 'function') {
			return `at:space/${groupDid}/blue.catbird.chat.workspace/self`;
		}
		return dyn.workspaceSpaceUri(groupDid);
	},
	channelsSpaceUri: async (groupDid: string, skey: string) => {
		await wasmReady;
		const dyn = wasm as unknown as {
			channelsSpaceUri?: (groupDid: string, skey: string) => string;
		};
		if (typeof dyn.channelsSpaceUri !== 'function') {
			return `at:space/${groupDid}/blue.catbird.chat.channels/${skey}`;
		}
		return dyn.channelsSpaceUri(groupDid, skey);
	},
	setSessionMemberDid: async (approvingMemberDid: string | null) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setSessionMemberDid?: (did?: string | null) => void;
		};
		if (typeof client.setSessionMemberDid === 'function') {
			client.setSessionMemberDid(approvingMemberDid);
		}
	},
	sessionMlsRouting: async () => {
		await wasmReady;
		const client = requireUnified() as unknown as { sessionMlsRouting?: () => unknown };
		if (typeof client.sessionMlsRouting !== 'function') {
			return { PersonalAccount: { actor_did: requireUnified().accountDid() } };
		}
		return plain(client.sessionMlsRouting());
	},
	isGroupSession: async () => {
		await wasmReady;
		const client = requireUnified() as unknown as { isGroupSession?: () => boolean };
		return typeof client.isGroupSession === 'function' ? Boolean(client.isGroupSession()) : false;
	},
	setLocalBlockedDids: async (blockedDids: string[]) => {
		await wasmReady;
		if (!unifiedClient) return;
		const client = unifiedClient as unknown as {
			setLocalBlockedDids?: (dids: string[]) => void;
		};
		if (typeof client.setLocalBlockedDids === 'function') {
			client.setLocalBlockedDids(blockedDids);
		}
	},
	listLocalBlockedDids: async () => {
		await wasmReady;
		if (!unifiedClient) return [];
		const client = unifiedClient as unknown as { listLocalBlockedDids?: () => unknown };
		if (typeof client.listLocalBlockedDids !== 'function') return [];
		return plain(client.listLocalBlockedDids()) as string[];
	},
	isSenderLocallyBlockedInChannel: async (conversationId: string, senderDid: string) => {
		await wasmReady;
		if (!unifiedClient) return false;
		const client = unifiedClient as unknown as {
			isSenderLocallyBlockedInChannel?: (convoId: string, senderDid: string) => boolean;
		};
		if (typeof client.isSenderLocallyBlockedInChannel !== 'function') return false;
		return Boolean(client.isSenderLocallyBlockedInChannel(conversationId, senderDid));
	},
	listChannelMessagesWithBlockFlags: async (
		conversationId: string,
		before?: string,
		limit = 50
	) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const beforeSeq = before && /^\d+$/.test(before) ? BigInt(before) : null;
		return listMessagesWithOptionalBlockFlags(unifiedClient, conversationId, beforeSeq, limit);
	},
	listPostPolicyRejections: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const client = unifiedClient as unknown as {
			listPostPolicyRejections?: (convoId: string) => unknown;
		};
		if (typeof client.listPostPolicyRejections !== 'function') return [];
		return plain(client.listPostPolicyRejections(conversationId));
	},
	cacheWorkspaceHostHint: async (groupDid: string, hostOrigin: string, hostDid: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			cacheWorkspaceHostHint?: (groupDid: string, hostOrigin: string, hostDid: string) => void;
		};
		if (typeof client.cacheWorkspaceHostHint === 'function') {
			client.cacheWorkspaceHostHint(groupDid, hostOrigin, hostDid);
		}
	},
	discoverJoinedGroupsPartitioned: async () => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			discoverJoinedGroupsPartitioned?: () => Promise<unknown>;
		};
		if (typeof client.discoverJoinedGroupsPartitioned !== 'function') {
			return { workspaces: [], withoutChannels: [] };
		}
		return plain(await client.discoverJoinedGroupsPartitioned());
	},
	listWorkspaces: async () => {
		await wasmReady;
		const client = requireUnified() as unknown as { listWorkspaces?: () => Promise<unknown> };
		if (typeof client.listWorkspaces !== 'function') return [];
		return plain(await client.listWorkspaces());
	},
	listJoinedGroupsWithoutChannels: async () => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			listJoinedGroupsWithoutChannels?: () => Promise<unknown>;
		};
		if (typeof client.listJoinedGroupsWithoutChannels !== 'function') return [];
		return plain(await client.listJoinedGroupsWithoutChannels());
	},
	createWorkspace: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			createWorkspace?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.createWorkspace !== 'function') {
			throw new Error('Workspaces are not supported by this browser MLS build.');
		}
		return plain(await client.createWorkspace(input));
	},
	enableChannelsForGroup: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			enableChannelsForGroup?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.enableChannelsForGroup !== 'function') {
			throw new Error('Workspaces are not supported by this browser MLS build.');
		}
		return plain(await client.enableChannelsForGroup(input));
	},
	initializeWorkspaceSpaces: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			initializeWorkspaceSpaces?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.initializeWorkspaceSpaces !== 'function') {
			throw new Error('Workspaces are not supported by this browser MLS build.');
		}
		return plain(await client.initializeWorkspaceSpaces(input));
	},
	createCategory: async (
		groupDid: string,
		hostOrigin: string,
		hostDid: string,
		name: string,
		order: number,
		collapsedByDefault: boolean
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			createCategory?: (
				groupDid: string,
				hostOrigin: string,
				hostDid: string,
				name: string,
				order: bigint,
				collapsedByDefault: boolean
			) => Promise<unknown>;
		};
		if (typeof client.createCategory !== 'function') {
			throw new Error('Workspace categories are not supported by this browser MLS build.');
		}
		return plain(
			await client.createCategory(
				groupDid,
				hostOrigin,
				hostDid,
				name,
				BigInt(Math.trunc(order)),
				Boolean(collapsedByDefault)
			)
		);
	},
	createChannel: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			createChannel?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.createChannel !== 'function') {
			throw new Error('Workspace channels are not supported by this browser MLS build.');
		}
		return plain(await client.createChannel(input));
	},
	joinChannel: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			joinChannel?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.joinChannel !== 'function') {
			throw new Error('Workspace channels are not supported by this browser MLS build.');
		}
		return plain(await client.joinChannel(input));
	},
	updateChannelCategory: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			updateChannelCategory?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.updateChannelCategory !== 'function') {
			throw new Error('Workspace channels are not supported by this browser MLS build.');
		}
		return plain(await client.updateChannelCategory(input));
	},
	fetchWorkspaceSnapshot: async (
		hostOrigin: string,
		hostDid: string,
		groupDid: string,
		extraChannelSpaceUris: string[] = []
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			fetchWorkspaceSnapshot?: (
				hostOrigin: string,
				hostDid: string,
				groupDid: string,
				extraUris: string[]
			) => Promise<unknown>;
		};
		if (typeof client.fetchWorkspaceSnapshot !== 'function') {
			throw new Error('Workspace snapshots are not supported by this browser MLS build.');
		}
		return plain(
			await client.fetchWorkspaceSnapshot(hostOrigin, hostDid, groupDid, extraChannelSpaceUris)
		);
	},
	inspectWorkspaceChannelDrift: async (
		groupDid: string,
		hostOrigin: string,
		hostDid: string,
		channelSpaceUri: string,
		channelRkey: string,
		conversationId: string
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			inspectWorkspaceChannelDrift?: (
				groupDid: string,
				hostOrigin: string,
				hostDid: string,
				channelSpaceUri: string,
				channelRkey: string,
				conversationId: string
			) => Promise<unknown>;
		};
		if (typeof client.inspectWorkspaceChannelDrift !== 'function') {
			throw new Error('Workspace roster inspection is not supported by this browser MLS build.');
		}
		return plain(
			await client.inspectWorkspaceChannelDrift(
				groupDid,
				hostOrigin,
				hostDid,
				channelSpaceUri,
				channelRkey,
				conversationId
			)
		);
	},
	reconcileWorkspaceChannel: async (
		groupDid: string,
		hostOrigin: string,
		hostDid: string,
		channelSpaceUri: string,
		channelRkey: string,
		conversationId: string
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			reconcileWorkspaceChannel?: (
				groupDid: string,
				hostOrigin: string,
				hostDid: string,
				channelSpaceUri: string,
				channelRkey: string,
				conversationId: string
			) => Promise<unknown>;
		};
		if (typeof client.reconcileWorkspaceChannel !== 'function') {
			throw new Error('Workspace reconciliation is not supported by this browser MLS build.');
		}
		return plain(
			await client.reconcileWorkspaceChannel(
				groupDid,
				hostOrigin,
				hostDid,
				channelSpaceUri,
				channelRkey,
				conversationId
			)
		);
	},
	reconcileWorkspaceEjection: async (
		groupDid: string,
		hostOrigin: string,
		hostDid: string,
		ejectedDid: string,
		ejectedPriorRoles: string[] | null = null
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			reconcileWorkspaceEjection?: (
				groupDid: string,
				hostOrigin: string,
				hostDid: string,
				ejectedDid: string,
				ejectedPriorRoles: string[] | null
			) => Promise<unknown>;
		};
		if (typeof client.reconcileWorkspaceEjection !== 'function') {
			throw new Error('Workspace reconciliation is not supported by this browser MLS build.');
		}
		return plain(
			await client.reconcileWorkspaceEjection(
				groupDid,
				hostOrigin,
				hostDid,
				ejectedDid,
				ejectedPriorRoles
			)
		);
	},
	createChannelConversation: async (
		conversationId: string,
		sequencerDid: string,
		memberDids: string[],
		title: string | null,
		description: string | null,
		workspaceBinding: unknown
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			createChannelConversation?: (
				conversationId: string,
				sequencerDid: string,
				memberDids: string[],
				title: string | null,
				description: string | null,
				workspaceBinding: unknown
			) => Promise<unknown>;
		};
		if (typeof client.createChannelConversation !== 'function') {
			throw new Error('Channel conversations are not supported by this browser MLS build.');
		}
		return plain(
			await client.createChannelConversation(
				conversationId,
				sequencerDid,
				memberDids,
				title,
				description,
				workspaceBinding
			)
		);
	},
	updateChannelWorkspaceBinding: async (conversationId: string, binding: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			updateChannelWorkspaceBinding?: (
				conversationId: string,
				binding: unknown
			) => Promise<unknown>;
		};
		if (typeof client.updateChannelWorkspaceBinding !== 'function') {
			throw new Error('Channel bindings are not supported by this browser MLS build.');
		}
		return plain(await client.updateChannelWorkspaceBinding(conversationId, binding));
	},
	changeParticipantRole: async (conversationId: string, targetDid: string, role: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			changeParticipantRole?: (
				conversationId: string,
				targetDid: string,
				role: string
			) => Promise<void>;
		};
		if (typeof client.changeParticipantRole !== 'function') {
			throw new Error('Channel role updates are not supported by this browser MLS build.');
		}
		await client.changeParticipantRole(conversationId, targetDid, role);
	},
	getConversationRosterPage: async (
		conversationId: string,
		cursor: string | null = null,
		limit: number | null = null,
		rosterVersion: number | null = null
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			getConversationRosterPage?: (
				conversationId: string,
				cursor?: string | null,
				limit?: number | null,
				rosterVersion?: number | null
			) => Promise<unknown>;
		};
		if (typeof client.getConversationRosterPage !== 'function') {
			throw new Error('Paginated channel rosters are not supported by this browser MLS build.');
		}
		return plain(
			await client.getConversationRosterPage(
				conversationId,
				cursor ?? undefined,
				limit ?? undefined,
				rosterVersion ?? undefined
			)
		);
	},
	fetchCompleteConversationRoster: async (conversationId: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			fetchCompleteConversationRoster?: (conversationId: string) => Promise<unknown>;
		};
		if (typeof client.fetchCompleteConversationRoster !== 'function') {
			throw new Error('Paginated channel rosters are not supported by this browser MLS build.');
		}
		return plain(await client.fetchCompleteConversationRoster(conversationId));
	},
	getChannelVerificationProgress: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelVerificationProgress?: (conversationId: string) => unknown;
		};
		if (typeof client.getChannelVerificationProgress !== 'function') return null;
		return plain(client.getChannelVerificationProgress(conversationId));
	},
	advanceChannelD1VerificationBacklog: async (
		conversationId: string,
		maxDids: number | null = null
	) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			advanceChannelD1VerificationBacklog?: (
				conversationId: string,
				maxDids?: number | null
			) => Promise<unknown>;
		};
		if (typeof client.advanceChannelD1VerificationBacklog !== 'function') return null;
		return plain(
			await client.advanceChannelD1VerificationBacklog(conversationId, maxDids ?? undefined)
		);
	},
	listChannelD1QuarantinedEntries: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const client = unifiedClient as unknown as {
			listChannelD1QuarantinedEntries?: (conversationId: string) => unknown;
		};
		if (typeof client.listChannelD1QuarantinedEntries !== 'function') return [];
		return plain(client.listChannelD1QuarantinedEntries(conversationId));
	},
	getChannelNotificationMode: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelNotificationMode?: (conversationId: string) => string;
		};
		if (typeof client.getChannelNotificationMode !== 'function') return null;
		return client.getChannelNotificationMode(conversationId);
	},
	setChannelNotificationMode: async (conversationId: string, mode: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setChannelNotificationMode?: (conversationId: string, mode: string) => Promise<string>;
		};
		if (typeof client.setChannelNotificationMode !== 'function') {
			throw new Error('Channel notification modes are not supported by this browser MLS build.');
		}
		return await client.setChannelNotificationMode(conversationId, mode);
	},
	fetchChannelNotificationMode: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			fetchChannelNotificationMode?: (conversationId: string) => Promise<string>;
		};
		if (typeof client.fetchChannelNotificationMode !== 'function') return null;
		return await client.fetchChannelNotificationMode(conversationId);
	},
	listDormantChannelLeaves: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const client = unifiedClient as unknown as {
			listDormantChannelLeaves?: (conversationId: string) => Promise<unknown>;
		};
		if (typeof client.listDormantChannelLeaves !== 'function') return [];
		return plain(await client.listDormantChannelLeaves(conversationId));
	},
	cleanupDormantChannelLeaves: async (conversationId: string, maxRemovals: number) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			cleanupDormantChannelLeaves?: (
				conversationId: string,
				maxRemovals: number
			) => Promise<number>;
		};
		if (typeof client.cleanupDormantChannelLeaves !== 'function') {
			throw new Error('Dormant leaf cleanup is not supported by this browser MLS build.');
		}
		return await client.cleanupDormantChannelLeaves(conversationId, maxRemovals);
	},
	autoRotateChannelInviteLinksIfNeeded: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return [];
		const client = unifiedClient as unknown as {
			autoRotateChannelInviteLinksIfNeeded?: (conversationId: string) => Promise<unknown>;
		};
		if (typeof client.autoRotateChannelInviteLinksIfNeeded !== 'function') return [];
		return plain(await client.autoRotateChannelInviteLinksIfNeeded(conversationId));
	},
	committerFulfillmentDelayMs: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return 0;
		const client = unifiedClient as unknown as {
			committerFulfillmentDelayMs?: (conversationId: string) => bigint | number;
		};
		if (typeof client.committerFulfillmentDelayMs !== 'function') return 0;
		return Number(client.committerFulfillmentDelayMs(conversationId));
	},
	runChannelMaintenanceIfDue: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return false;
		const client = unifiedClient as unknown as {
			runChannelMaintenanceIfDue?: (conversationId: string) => Promise<boolean>;
		};
		if (typeof client.runChannelMaintenanceIfDue !== 'function') return false;
		return Boolean(await client.runChannelMaintenanceIfDue(conversationId));
	},
	// Wave 3: Partridge v2 O(1) Channel Archives & 1-request Scrollback
	verifyPartridgeV2GoldenVectors: async (vectorsJson: string) => {
		await wasmReady;
		const wasmMod = wasm as unknown as {
			verifyPartridgeV2GoldenVectors?: (json: string) => unknown;
		};
		if (typeof wasmMod.verifyPartridgeV2GoldenVectors !== 'function') {
			throw new Error(
				'Partridge v2 golden vector verification is not supported by this browser MLS build.'
			);
		}
		return plain(wasmMod.verifyPartridgeV2GoldenVectors(vectorsJson));
	},
	getChannelEraState: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelEraState?: (conversationId: string) => unknown;
		};
		if (typeof client.getChannelEraState !== 'function') return null;
		return plain(client.getChannelEraState(conversationId));
	},
	setChannelHistoryVisibility: async (conversationId: string, visibility: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setChannelHistoryVisibility?: (conversationId: string, visibility: unknown) => void;
		};
		if (typeof client.setChannelHistoryVisibility !== 'function') {
			throw new Error('Channel history visibility is not supported by this browser MLS build.');
		}
		client.setChannelHistoryVisibility(conversationId, visibility);
	},
	getChannelHistoryVisibility: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelHistoryVisibility?: (conversationId: string) => unknown;
		};
		if (typeof client.getChannelHistoryVisibility !== 'function') return null;
		return plain(client.getChannelHistoryVisibility(conversationId));
	},
	setChannelArchiveIndexerConfig: async (
		conversationId: string,
		archiveIndexerDid: string | null = null,
		archiveIndexerEndpoint: string | null = null
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setChannelArchiveIndexerConfig?: (
				conversationId: string,
				archiveIndexerDid?: string | null,
				archiveIndexerEndpoint?: string | null
			) => void;
		};
		if (typeof client.setChannelArchiveIndexerConfig !== 'function') {
			throw new Error('Channel archive indexer config is not supported by this browser MLS build.');
		}
		client.setChannelArchiveIndexerConfig(
			conversationId,
			archiveIndexerDid ?? undefined,
			archiveIndexerEndpoint ?? undefined
		);
	},
	getChannelArchiveIndexerConfig: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelArchiveIndexerConfig?: (conversationId: string) => unknown;
		};
		if (typeof client.getChannelArchiveIndexerConfig !== 'function') return null;
		return plain(client.getChannelArchiveIndexerConfig(conversationId));
	},
	requestChannelEraRoll: async (conversationId: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			requestChannelEraRoll?: (conversationId: string) => Promise<unknown>;
		};
		if (typeof client.requestChannelEraRoll !== 'function') {
			throw new Error('Channel era roll is not supported by this browser MLS build.');
		}
		return plain(await client.requestChannelEraRoll(conversationId));
	},
	flushChannelArchiveV2: async (conversationId: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			flushChannelArchiveV2?: (conversationId: string) => Promise<unknown>;
		};
		if (typeof client.flushChannelArchiveV2 !== 'function') {
			throw new Error(
				'Partridge v2 channel archive flush is not supported by this browser MLS build.'
			);
		}
		return plain(await client.flushChannelArchiveV2(conversationId));
	},
	flushChannelKeyringToMailbox: async (conversationId: string, force = false) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			flushChannelKeyringToMailbox?: (conversationId: string, force: boolean) => Promise<number>;
		};
		if (typeof client.flushChannelKeyringToMailbox !== 'function') return 0;
		return Number(await client.flushChannelKeyringToMailbox(conversationId, force));
	},
	restoreChannelKeyringFromMailbox: async (conversationId: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			restoreChannelKeyringFromMailbox?: (conversationId: string) => Promise<number>;
		};
		if (typeof client.restoreChannelKeyringFromMailbox !== 'function') return 0;
		return Number(await client.restoreChannelKeyringFromMailbox(conversationId));
	},
	fetchChannelScrollbackPage: async (
		conversationId: string,
		beforeSeq: number | null = null,
		afterSeq: number | null = null,
		eraId: number | null = null,
		limit: number | null = null
	) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			fetchChannelScrollbackPage?: (
				conversationId: string,
				beforeSeq?: number | null,
				afterSeq?: number | null,
				eraId?: number | null,
				limit?: number | null
			) => Promise<unknown>;
		};
		if (typeof client.fetchChannelScrollbackPage !== 'function') return null;
		return plain(
			await client.fetchChannelScrollbackPage(
				conversationId,
				beforeSeq ?? undefined,
				afterSeq ?? undefined,
				eraId ?? undefined,
				limit ?? undefined
			)
		);
	},
	// Wave 4: OD-1C Delegation-Token Auth, setWorkspaceBinding, Static inviteSecret Stripping & Policy B Outage
	setOd1cEnforcementEnabled: async (enabled: boolean) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setOd1cEnforcementEnabled?: (enabled: boolean) => void;
		};
		if (typeof client.setOd1cEnforcementEnabled !== 'function') {
			throw new Error('OD-1C delegation enforcement is not supported by this browser MLS build.');
		}
		client.setOd1cEnforcementEnabled(enabled);
	},
	isOd1cEnforcementEnabled: async () => {
		await wasmReady;
		if (!unifiedClient) return false;
		const client = unifiedClient as unknown as {
			isOd1cEnforcementEnabled?: () => boolean;
		};
		if (typeof client.isOd1cEnforcementEnabled !== 'function') return false;
		return Boolean(client.isOd1cEnforcementEnabled());
	},
	setChannelOd1cEnabled: async (conversationId: string, enabled: boolean) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setChannelOd1cEnabled?: (conversationId: string, enabled: boolean) => void;
		};
		if (typeof client.setChannelOd1cEnabled !== 'function') {
			throw new Error('Channel OD-1C toggle is not supported by this browser MLS build.');
		}
		client.setChannelOd1cEnabled(conversationId, enabled);
	},
	isChannelOd1cEnabled: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return false;
		const client = unifiedClient as unknown as {
			isChannelOd1cEnabled?: (conversationId: string) => boolean;
		};
		if (typeof client.isChannelOd1cEnabled !== 'function') return false;
		return Boolean(client.isChannelOd1cEnabled(conversationId));
	},
	setWorkspaceBinding: async (conversationId: string, binding: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			setWorkspaceBinding?: (conversationId: string, binding: unknown) => Promise<unknown>;
		};
		if (typeof client.setWorkspaceBinding !== 'function') {
			throw new Error('setWorkspaceBinding is not supported by this browser MLS build.');
		}
		return plain(await client.setWorkspaceBinding(conversationId, binding));
	},
	joinChannelWithDelegation: async (input: unknown) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			joinChannelWithDelegation?: (input: unknown) => Promise<unknown>;
		};
		if (typeof client.joinChannelWithDelegation !== 'function') {
			throw new Error('OD-1C delegation channel join is not supported by this browser MLS build.');
		}
		return plain(await client.joinChannelWithDelegation(input));
	},
	mintChannelDelegationToken: async (channelSpaceUri: string, groupDid: string) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			mintChannelDelegationToken?: (channelSpaceUri: string, groupDid: string) => Promise<string>;
		};
		if (typeof client.mintChannelDelegationToken !== 'function') {
			throw new Error('Channel delegation tokens are not supported by this browser MLS build.');
		}
		return await client.mintChannelDelegationToken(channelSpaceUri, groupDid);
	},
	stripChannelInviteSecret: async (
		groupDid: string,
		hostOrigin: string,
		hostDid: string,
		channelSpaceUri: string,
		channelRkey: string
	) => {
		await wasmReady;
		const client = requireUnified() as unknown as {
			stripChannelInviteSecret?: (
				groupDid: string,
				hostOrigin: string,
				hostDid: string,
				channelSpaceUri: string,
				channelRkey: string
			) => Promise<unknown>;
		};
		if (typeof client.stripChannelInviteSecret !== 'function') {
			throw new Error(
				'Stripping static invite secrets is not supported by this browser MLS build.'
			);
		}
		return plain(
			await client.stripChannelInviteSecret(
				groupDid,
				hostOrigin,
				hostDid,
				channelSpaceUri,
				channelRkey
			)
		);
	},
	getChannelDelegationLease: async (channelSpaceUri: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelDelegationLease?: (channelSpaceUri: string) => unknown;
		};
		if (typeof client.getChannelDelegationLease !== 'function') return null;
		return plain(client.getChannelDelegationLease(channelSpaceUri) ?? null);
	},
	getSpaceAuthOutageState: async (channelSpaceUri: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getSpaceAuthOutageState?: (channelSpaceUri: string) => unknown;
		};
		if (typeof client.getSpaceAuthOutageState !== 'function') return null;
		return plain(client.getSpaceAuthOutageState(channelSpaceUri));
	},
	getChannelAuthOutageState: async (conversationId: string) => {
		await wasmReady;
		if (!unifiedClient) return null;
		const client = unifiedClient as unknown as {
			getChannelAuthOutageState?: (conversationId: string) => unknown;
		};
		if (typeof client.getChannelAuthOutageState !== 'function') return null;
		return plain(client.getChannelAuthOutageState(conversationId));
	},
	listActiveChannelAuthOutages: async () => {
		await wasmReady;
		if (!unifiedClient) return [];
		const client = unifiedClient as unknown as {
			listActiveChannelAuthOutages?: () => unknown;
		};
		if (typeof client.listActiveChannelAuthOutages !== 'function') return [];
		return plain(client.listActiveChannelAuthOutages());
	},
	closeUnifiedClient: () =>
		clientLifecycle(async () => {
			await wasmReady;
			for (const sub of subscriptions.values()) {
				sub.close();
			}
			subscriptions.clear();
			resetReadStateWatermarks();
			if (unifiedClient) {
				detachPlatformChangeObserver(unifiedClient);
				unifiedClient.close();
				unifiedClient = null;
			}
			unifiedDeviceId = null;
			const staticClient = wasm.WasmMlsClient as unknown as {
				releaseOpfsLock?: () => void;
			};
			if (typeof staticClient?.releaseOpfsLock === 'function') {
				try {
					staticClient.releaseOpfsLock();
				} catch {
					// Ignore release warning if OPFS was never initialized or already released
				}
			}
		})
};

export type WorkerApi = typeof api;
Comlink.expose(api);
