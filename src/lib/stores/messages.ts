import { get, writable, type Readable } from 'svelte/store';
import type {
	Message,
	AudioAttachment,
	PreparedImageUpload,
	ReactionEvent,
	ReplyReference,
	TypingEvent
} from '#lib/tauri.ts';
import { applyReactionToMap, stripDidFragment } from '#lib/did.ts';
import { describeChatError } from '#lib/chat-errors.ts';
import { mediaCache } from '#lib/media-cache.ts';
import {
	computeMessageWindowLimit,
	DEFAULT_MESSAGE_PAGE_SIZE,
	MAX_MESSAGE_PAGE_READS,
	extractRawPageCursor,
	foldMessageMutations,
	hasCursorAdvanced,
	isControlMutationRow,
	isHiddenRow,
	readMessageWindowWithMeta,
	reconcileCommittedSend,
	reconcileMessages,
	type RawPageCursor
} from '../message-window.ts';
import { verifiedArchiveMessageToMessage, type ChannelScrollbackSource } from '#lib/workspaces.ts';
import { conversations } from './conversations.ts';
import { workspaceConversationIds, workspaces } from './workspaces.ts';
import * as api from '#lib/wasm.ts';

export interface MessagesStore {
	byConversation: Map<string, Message[]>;
	typingByConversation: Map<string, string[]>;
	hasMoreByConversation: Map<string, boolean>;
	loadingOlderByConversation: Map<string, boolean>;
	failedOlderByConversation: Set<string>;
	errorByConversation: Map<string, string | null>;
	scrollbackSourceByConversation: Map<string, ChannelScrollbackSource>;
	scrollbackFallbackByConversation: Map<string, string | null>;
	loading: boolean;
}

const DEFAULT_PAGE_SIZE = DEFAULT_MESSAGE_PAGE_SIZE;
export const ROOM_SYNC_STALENESS_MS = 60_000;
export const TYPING_TTL_MS = 8_000;

export function resolveTypingTtlMs(expiresAt?: string, nowMs = Date.now()): number {
	if (!expiresAt) return TYPING_TTL_MS;
	const parsed = Date.parse(expiresAt);
	if (!Number.isFinite(parsed)) return TYPING_TTL_MS;
	const remaining = parsed - nowMs;
	if (remaining <= 0) return 0;
	return Math.min(remaining, TYPING_TTL_MS);
}

const EMPTY_TYPING_DIDS: string[] = [];

type TypingSubscriber = (dids: string[]) => void;

function createTypingStore() {
	const map = new Map<string, string[]>();
	const mapStore = writable<Map<string, string[]>>(new Map());
	const roomSubscribers = new Map<string, Set<TypingSubscriber>>();
	const timers = new Map<string, Map<string, ReturnType<typeof setTimeout>>>();
	const activeExpiresAt = new Map<string, Map<string, number>>();
	let epoch = Symbol();

	function notifyRoom(cid: string) {
		const subs = roomSubscribers.get(cid);
		if (!subs || subs.size === 0) return;
		const dids = map.get(cid) ?? EMPTY_TYPING_DIDS;
		for (const run of subs) {
			run(dids);
		}
	}

	function notifyAllRooms() {
		for (const [cid, subs] of roomSubscribers) {
			const dids = map.get(cid) ?? EMPTY_TYPING_DIDS;
			for (const run of subs) {
				run(dids);
			}
		}
	}

	function clearTimer(conversationId: string, senderDid: string) {
		const roomTimers = timers.get(conversationId);
		if (roomTimers) {
			const existing = roomTimers.get(senderDid);
			if (existing !== undefined) {
				clearTimeout(existing);
				roomTimers.delete(senderDid);
			}
			if (roomTimers.size === 0) {
				timers.delete(conversationId);
			}
		}
		const roomExpiries = activeExpiresAt.get(conversationId);
		if (roomExpiries) {
			roomExpiries.delete(senderDid);
			if (roomExpiries.size === 0) {
				activeExpiresAt.delete(conversationId);
			}
		}
	}

	function clearAllTimers() {
		for (const roomTimers of timers.values()) {
			for (const timer of roomTimers.values()) {
				clearTimeout(timer);
			}
		}
		timers.clear();
		activeExpiresAt.clear();
	}

	function removeSender(conversationId: string, senderDid: string) {
		clearTimer(conversationId, senderDid);
		const existing = map.get(conversationId);
		if (!existing || existing.length === 0) return;
		const next = existing
			.map((did) => stripDidFragment(did))
			.filter((did) => did && did !== senderDid);
		if (next.length === existing.length && next.every((did, i) => did === existing[i])) {
			return;
		}
		if (next.length > 0) {
			map.set(conversationId, next);
		} else {
			map.delete(conversationId);
		}
		mapStore.set(new Map(map));
		notifyRoom(conversationId);
	}

	function applyTyping(event: TypingEvent) {
		const accountDidStr = stripDidFragment(event.senderDid);
		if (!accountDidStr || !event.conversationId) return;

		const nowMs = Date.now();
		const ttlMs = resolveTypingTtlMs(event.expiresAt, nowMs);
		if (ttlMs <= 0) return;

		if (!event.isTyping) {
			removeSender(event.conversationId, accountDidStr);
			return;
		}

		const nextExpiresAtMs = nowMs + ttlMs;
		const currentExpiresAtMs = activeExpiresAt.get(event.conversationId)?.get(accountDidStr);
		if (currentExpiresAtMs !== undefined && nextExpiresAtMs <= currentExpiresAtMs) {
			return;
		}

		clearTimer(event.conversationId, accountDidStr);
		const owner = epoch;
		const timer = setTimeout(() => {
			if (owner !== epoch) return;
			removeSender(event.conversationId, accountDidStr);
		}, ttlMs);
		if (typeof timer === 'object' && timer !== null && 'unref' in timer) {
			(timer as { unref?: () => void }).unref?.();
		}
		let roomTimers = timers.get(event.conversationId);
		if (!roomTimers) {
			roomTimers = new Map();
			timers.set(event.conversationId, roomTimers);
		}
		roomTimers.set(accountDidStr, timer);

		let roomExpiries = activeExpiresAt.get(event.conversationId);
		if (!roomExpiries) {
			roomExpiries = new Map();
			activeExpiresAt.set(event.conversationId, roomExpiries);
		}
		roomExpiries.set(accountDidStr, nextExpiresAtMs);

		const existing = map.get(event.conversationId) ?? EMPTY_TYPING_DIDS;
		const next = existing.map((did) => stripDidFragment(did)).filter(Boolean);
		if (!next.includes(accountDidStr)) {
			next.push(accountDidStr);
		}

		// Skip notification if the typing set for this room is unchanged
		if (next.length === existing.length && next.every((did, i) => did === existing[i])) {
			return;
		}

		map.set(event.conversationId, next);
		mapStore.set(new Map(map));
		notifyRoom(event.conversationId);
	}

	function clearTyping(conversationId: string, senderDid: string) {
		const accountDidStr = stripDidFragment(senderDid);
		if (!accountDidStr || !conversationId) return;
		removeSender(conversationId, accountDidStr);
	}

	function clear() {
		epoch = Symbol();
		clearAllTimers();
		if (map.size === 0) return;
		map.clear();
		mapStore.set(new Map());
		notifyAllRooms();
	}

	function forConversation(conversationId: string): Readable<string[]> {
		return {
			subscribe(run: TypingSubscriber) {
				run(map.get(conversationId) ?? EMPTY_TYPING_DIDS);
				let subs = roomSubscribers.get(conversationId);
				if (!subs) {
					subs = new Set();
					roomSubscribers.set(conversationId, subs);
				}
				subs.add(run);
				return () => {
					const current = roomSubscribers.get(conversationId);
					if (!current) return;
					current.delete(run);
					if (current.size === 0) {
						roomSubscribers.delete(conversationId);
					}
				};
			}
		};
	}

	return {
		subscribe: mapStore.subscribe,
		forConversation,
		applyTyping,
		clearTyping,
		clear
	};
}

const typingStore = createTypingStore();

export const typingByConversation: Readable<Map<string, string[]>> = {
	subscribe: typingStore.subscribe
};

export function typingFor(conversationId: string): Readable<string[]> {
	return typingStore.forConversation(conversationId);
}

interface RetryAction {
	kind: 'text' | 'image' | 'voice';
	content: string;
	upload?: PreparedImageUpload;
	uploadBlob?: Blob;
	reply?: ReplyReference;
	audioData?: Uint8Array;
	audioBlob?: Blob;
	previewUrl?: string;
	durationMs?: number;
	waveform?: number[];
	contentType?: string;
	transcript?: string;
}

function createInitialState(): MessagesStore {
	return {
		byConversation: new Map(),
		typingByConversation: new Map(),
		hasMoreByConversation: new Map(),
		loadingOlderByConversation: new Map(),
		failedOlderByConversation: new Set(),
		errorByConversation: new Map(),
		scrollbackSourceByConversation: new Map(),
		scrollbackFallbackByConversation: new Map(),
		loading: false
	};
}

function createMessagesStore() {
	const store = writable<MessagesStore>(createInitialState());

	const { subscribe, update } = store;
	const latest = new Map<string, symbol>();
	const inFlightLocal = new Map<string, Promise<void>>();
	const inFlightLocalSameTick = new Set<string>();
	const pendingLocalRerun = new Map<string, Promise<void>>();
	const retryPayloads = new Map<string, RetryAction>();
	const sendQueues = new Map<string, Promise<void>>();
	const settledByRoom = new Map<string, Set<string>>();
	const controlsByRoom = new Map<string, Map<string, Message>>();
	const oldestFetchedSeqByRoom = new Map<string, number>();
	const oldestFetchedCursorByRoom = new Map<string, string>();
	const lastSyncedAtByRoom = new Map<string, number>();
	const dirtyRooms = new Set<string>();
	let accountDid: string | undefined;
	let session = Symbol();

	function resolveBeforeCursor(conversationId: string, existing: Message[]): RawPageCursor | null {
		const oldestVisible = existing.find((m) => !m.id.startsWith('temp-'));
		const oldestVisibleSeq =
			oldestVisible?.sequenceNumber && oldestVisible.sequenceNumber > 0
				? oldestVisible.sequenceNumber
				: Infinity;
		const oldestFetchedSeq = oldestFetchedSeqByRoom.get(conversationId) ?? Infinity;
		const effectiveBeforeSeq = Math.min(oldestVisibleSeq, oldestFetchedSeq);
		if (Number.isFinite(effectiveBeforeSeq)) {
			return { cursor: String(effectiveBeforeSeq), seq: effectiveBeforeSeq };
		}
		const rawCursor = oldestFetchedCursorByRoom.get(conversationId) ?? oldestVisible?.id ?? null;
		return rawCursor ? { cursor: rawCursor, seq: null } : null;
	}

	function recordRoomControls(cid: string, rows: Message[]) {
		const normalizedCid = cid.trim().toLowerCase();
		let roomControls = controlsByRoom.get(cid);
		for (let i = 0; i < rows.length; i += 1) {
			const row = rows[i];
			if (!isControlMutationRow(row)) continue;
			const rowCid = row.conversationId?.trim().toLowerCase() ?? '';
			if (rowCid && normalizedCid && rowCid !== normalizedCid) continue;
			if (!roomControls) {
				roomControls = new Map();
				controlsByRoom.set(cid, roomControls);
			}
			roomControls.set(row.id, row);
		}
		const pageCursor = extractRawPageCursor(rows);
		if (pageCursor) {
			if (pageCursor.seq !== null) {
				const existingSeq = oldestFetchedSeqByRoom.get(cid) ?? Infinity;
				if (pageCursor.seq < existingSeq) {
					oldestFetchedSeqByRoom.set(cid, pageCursor.seq);
					oldestFetchedCursorByRoom.set(cid, pageCursor.cursor);
				}
			} else if (!oldestFetchedSeqByRoom.has(cid)) {
				oldestFetchedCursorByRoom.set(cid, pageCursor.cursor);
			}
		}
	}

	function withRetainedRoomControls(cid: string, rows: Message[]): Message[] {
		const roomControls = controlsByRoom.get(cid);
		if (!roomControls || roomControls.size === 0) return rows;
		const seen = new Set<string>();
		for (let i = 0; i < rows.length; i += 1) {
			seen.add(rows[i].id);
		}
		let extra: Message[] | null = null;
		for (const ctrl of roomControls.values()) {
			if (!seen.has(ctrl.id)) {
				if (!extra) extra = [...rows];
				extra.push(ctrl);
			}
		}
		return extra ?? rows;
	}

	function rowsReferenceEqual(a: Message[], b: Message[]): boolean {
		if (a === b) return true;
		if (a.length !== b.length) return false;
		for (let i = 0; i < a.length; i += 1) {
			if (a[i] !== b[i]) return false;
		}
		return true;
	}

	function updateRoom(
		cid: string,
		apply: (rows: Message[]) => Message[],
		opts?: { loading?: boolean; error?: string | null; hasMore?: boolean }
	) {
		update((s) => {
			const prevRows = s.byConversation.get(cid);
			const nextRows = apply(prevRows ?? []);
			const nextLoading = opts?.loading ?? s.loading;
			const hasErrorOpt = Boolean(opts && 'error' in opts);
			const nextError = hasErrorOpt ? (opts?.error ?? null) : s.errorByConversation.get(cid);
			const hasMoreOpt = Boolean(opts && typeof opts.hasMore === 'boolean');
			const nextHasMore = hasMoreOpt ? opts!.hasMore! : s.hasMoreByConversation.get(cid);

			if (
				prevRows !== undefined &&
				rowsReferenceEqual(prevRows, nextRows) &&
				nextLoading === s.loading &&
				(!hasErrorOpt || s.errorByConversation.get(cid) === nextError) &&
				(!hasMoreOpt || s.hasMoreByConversation.get(cid) === nextHasMore)
			) {
				return s;
			}

			const byConversation = new Map(s.byConversation);
			byConversation.set(cid, nextRows);
			const errorByConversation = hasErrorOpt
				? new Map(s.errorByConversation).set(cid, nextError ?? null)
				: s.errorByConversation;
			const hasMoreByConversation = hasMoreOpt
				? new Map(s.hasMoreByConversation).set(cid, nextHasMore!)
				: s.hasMoreByConversation;
			return {
				...s,
				byConversation,
				errorByConversation,
				hasMoreByConversation,
				loading: nextLoading
			};
		});
	}

	function reconcileRoom(cid: string, rows: Message[], stored: Message[]) {
		recordRoomControls(cid, stored);
		const settled = settledByRoom.get(cid);
		const current = settled ? rows.filter((row) => !settled.has(row.id)) : rows;
		const reconciled = reconcileMessages(current, withRetainedRoomControls(cid, stored));
		settledByRoom.delete(cid);
		return reconciled;
	}

	function refresh(
		conversationId: string,
		source: 'local' | 'open' | 'server',
		bypassLocalCoalesce = false
	): Promise<void> {
		if (source === 'local' && !bypassLocalCoalesce && !settledByRoom.get(conversationId)?.size) {
			const existing = inFlightLocal.get(conversationId);
			if (existing) {
				// Coalesce synchronous same-turn bursts (e.g. onMessage + messagesChanged from the
				// same storage commit) onto the single RPC. For a later-turn arrival while a read
				// is already in flight, queue one trailing read so a newer SQLite commit is never
				// dropped behind a stale snapshot.
				if (inFlightLocalSameTick.has(conversationId)) {
					return existing;
				}
				const queued = pendingLocalRerun.get(conversationId);
				if (queued) return queued;
				const owner = session;
				const rerun = existing
					.catch(() => {})
					.then(() => {
						if (pendingLocalRerun.get(conversationId) === rerun) {
							pendingLocalRerun.delete(conversationId);
						}
						if (owner !== session) return;
						return refresh(conversationId, 'local', true);
					});
				pendingLocalRerun.set(conversationId, rerun);
				return rerun;
			}
		}
		const holder: { run?: Promise<void> } = {};
		const run = (async () => {
			const owner = session;
			const request = Symbol();
			latest.set(conversationId, request);
			const previous = get(store).byConversation.get(conversationId) ?? [];
			const windowLimit = computeMessageWindowLimit(previous);
			if (source === 'open') update((s) => (s.loading ? s : { ...s, loading: true }));
			try {
				const page =
					source === 'server'
						? await api.fetchNewMessages(conversationId, windowLimit)
						: await api.getMessages(
								conversationId,
								undefined,
								source === 'open',
								windowLimit === DEFAULT_PAGE_SIZE ? undefined : windowLimit
							);
				if (source === 'local' && inFlightLocal.get(conversationId) === holder.run) {
					inFlightLocal.delete(conversationId);
					inFlightLocalSameTick.delete(conversationId);
				}
				const windowResult = await readMessageWindowWithMeta(
					previous,
					page,
					async (before, limit) => {
						if (latest.get(conversationId) !== request) return [];
						return api.getMessages(
							conversationId,
							before,
							false,
							limit === DEFAULT_PAGE_SIZE ? undefined : limit
						);
					}
				);
				if (latest.get(conversationId) !== request) {
					// A parallel local read may have completed before the server sync committed.
					if (owner === session && source === 'server')
						await refresh(conversationId, 'local', true);
					return;
				}
				const stored = windowResult.rows;
				recordRoomControls(conversationId, stored);

				dirtyRooms.delete(conversationId);
				if (source === 'server') {
					lastSyncedAtByRoom.set(conversationId, Date.now());
				}
				const existingHasMore = get(store).hasMoreByConversation.get(conversationId);
				const hasMore =
					windowResult.cursorStalled || windowResult.exhausted
						? source === 'open' || previous.length === 0 || windowResult.paged
							? false
							: undefined
						: source === 'open'
							? previous.length === 0 || existingHasMore === undefined
								? true
								: existingHasMore
							: previous.length === 0 && windowResult.paged
								? true
								: undefined;
				updateRoom(conversationId, (rows) => reconcileRoom(conversationId, rows, stored), {
					loading: false,
					error: null,
					hasMore
				});
			} catch (error) {
				if (latest.get(conversationId) !== request) return;
				console.warn('[catmos] Could not refresh room messages', error);
				const errMsg = describeChatError(error, 'Could not load messages.').message;
				// Preserve already-rendered messages while surfacing a retryable plain-language banner.
				updateRoom(conversationId, (rows) => rows, {
					loading: false,
					error: errMsg
				});
			} finally {
				if (source === 'local' && inFlightLocal.get(conversationId) === holder.run) {
					inFlightLocal.delete(conversationId);
					inFlightLocalSameTick.delete(conversationId);
				}
			}
		})();
		holder.run = run;
		if (source === 'local' && !bypassLocalCoalesce) {
			inFlightLocal.set(conversationId, run);
			inFlightLocalSameTick.add(conversationId);
			queueMicrotask(() => {
				if (inFlightLocal.get(conversationId) === run) {
					inFlightLocalSameTick.delete(conversationId);
				}
			});
		}
		return run;
	}

	function isCompleteCommittedMessage(
		committed: Message | undefined | null,
		optimistic: Message
	): committed is Message {
		if (!committed || typeof committed !== 'object') return false;
		if (typeof committed.id !== 'string' || !committed.id || committed.id.startsWith('temp-')) {
			return false;
		}
		if (isHiddenRow(committed)) return false;
		if (optimistic.messageType === 'image' && !committed.image) return false;
		if (optimistic.messageType === 'voice' && !committed.audio && !committed.audioAttachment) {
			return false;
		}
		return true;
	}

	async function submit(
		optimistic: Message,
		send: () => Promise<Message>,
		retryAction: RetryAction,
		onCommitted?: (committed: Message) => void
	) {
		const owner = session;
		const cid = optimistic.conversationId;
		retryPayloads.set(optimistic.id, retryAction);
		updateRoom(cid, (rows) => [...rows, optimistic]);
		conversations.applyMessageActivity(cid, {
			text:
				optimistic.content ||
				(optimistic.messageType === 'image'
					? 'Photo'
					: optimistic.messageType === 'voice'
						? 'Voice message'
						: ''),
			timestamp: optimistic.timestamp,
			isOwn: true,
			isSelected: true,
			isSilent: false,
			isProjected: true
		});

		const priorSend = sendQueues.get(cid) ?? Promise.resolve();
		let releaseTurn!: () => void;
		const currentTurn = new Promise<void>((resolve) => {
			releaseTurn = resolve;
		});
		const chained = priorSend.then(() => currentTurn);
		sendQueues.set(cid, chained);

		let committed: Message | undefined;
		try {
			await priorSend;
			if (owner !== session) return;
			committed = await send();
		} catch (error) {
			if (owner !== session) return;
			console.error('[catmos] Message send failed', error);
			const errorReason = describeChatError(error, 'Message could not be sent.').message;
			updateRoom(cid, (rows) =>
				rows.map((row) =>
					row.id === optimistic.id ? { ...row, status: 'failed', errorReason } : row
				)
			);
			return;
		} finally {
			releaseTurn();
			if (sendQueues.get(cid) === chained) {
				sendQueues.delete(cid);
			}
		}
		if (owner !== session) return;
		retryPayloads.delete(optimistic.id);
		if (committed) {
			onCommitted?.(committed);
		}

		if (isCompleteCommittedMessage(committed, optimistic)) {
			const normalized: Message = {
				...committed,
				conversationId: committed.conversationId || cid,
				status: committed.status ?? 'sent',
				isOwn: committed.isOwn ?? true,
				...(optimistic.image?.localUrl && committed.image && !committed.image.localUrl
					? { image: { ...committed.image, localUrl: optimistic.image.localUrl } }
					: {})
			};
			updateRoom(cid, (rows) => reconcileCommittedSend(rows, optimistic.id, normalized));
			// If a local refresh was already in flight, queue one coalesced trailing read so an
			// older SQLite snapshot cannot drop this newly committed message.
			if (inFlightLocal.has(cid)) {
				void refresh(cid, 'local');
			}
			refreshChannelOutageAfterSend(cid);
			return;
		}

		// Fallback: incomplete payload or hidden/control row (e.g. erasure) requires local read.
		const settled = settledByRoom.get(cid) ?? new Set<string>();
		settled.add(optimistic.id);
		settledByRoom.set(cid, settled);
		await refresh(cid, 'local', true);
		refreshChannelOutageAfterSend(cid);
	}

	function refreshChannelOutageAfterSend(cid: string) {
		const isChannel =
			get(workspaceConversationIds).has(cid) ||
			get(conversations).items.find((c) => c.id === cid)?.conversationKind === 'channel';
		if (isChannel) {
			void workspaces.refreshChannelAuthOutageState(cid);
		}
	}

	return {
		subscribe,
		setAccount(did: string | undefined) {
			if (!did) mediaCache.clear();
			if (did === accountDid) return;
			accountDid = did;
			mediaCache.setAccount(did);
			session = Symbol();
			latest.clear();
			inFlightLocal.clear();
			inFlightLocalSameTick.clear();
			pendingLocalRerun.clear();
			retryPayloads.clear();
			sendQueues.clear();
			settledByRoom.clear();
			controlsByRoom.clear();
			oldestFetchedSeqByRoom.clear();
			oldestFetchedCursorByRoom.clear();
			lastSyncedAtByRoom.clear();
			dirtyRooms.clear();
			typingStore.clear();
			store.set(createInitialState());
		},
		setConversationMessages(cid: string, rows: Message[], hasMore = false) {
			updateRoom(cid, () => rows, { loading: false, error: null, hasMore });
		},
		load: (cid: string) => refresh(cid, 'open'),
		fetchFromServer: (cid: string) => refresh(cid, 'server'),
		refreshLocal: (cid: string) => refresh(cid, 'local'),
		isRoomSyncFresh(cid: string, stalenessMs = ROOM_SYNC_STALENESS_MS): boolean {
			const syncedAt = lastSyncedAtByRoom.get(cid);
			return syncedAt !== undefined && Date.now() - syncedAt < stalenessMs;
		},
		shouldFetchFromServer(
			cid: string,
			wsConnected: boolean,
			stalenessMs = ROOM_SYNC_STALENESS_MS
		): boolean {
			if (!wsConnected) return true;
			const syncedAt = lastSyncedAtByRoom.get(cid);
			return syncedAt === undefined || Date.now() - syncedAt >= stalenessMs;
		},
		markRoomSynced(cid: string, syncedAt = Date.now()) {
			lastSyncedAtByRoom.set(cid, syncedAt);
		},
		markRoomDirty(cid: string) {
			if (get(store).byConversation.has(cid)) {
				dirtyRooms.add(cid);
			}
		},
		isRoomDirty(cid: string): boolean {
			return dirtyRooms.has(cid);
		},
		async loadOlder(conversationId: string, signal?: AbortSignal): Promise<number> {
			const current = get(store);
			if (signal?.aborted || current.loadingOlderByConversation.get(conversationId)) return 0;
			const existing = current.byConversation.get(conversationId) ?? [];
			let cursor = resolveBeforeCursor(conversationId, existing);
			if (!cursor) return 0;

			const owner = session;
			const setLoading = (loading: boolean, failed = false) => {
				if (owner !== session) return;
				update((s) => {
					const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
					loadingOlderByConversation.set(conversationId, loading);
					const failedOlderByConversation = new Set(s.failedOlderByConversation);
					if (failed) failedOlderByConversation.add(conversationId);
					else failedOlderByConversation.delete(conversationId);
					return { ...s, loadingOlderByConversation, failedOlderByConversation };
				});
			};
			const cancel = () => setLoading(false);
			signal?.addEventListener('abort', cancel, { once: true });
			setLoading(true);

			try {
				const isChannel =
					get(workspaceConversationIds).has(conversationId) ||
					get(conversations).items.find((c) => c.id === conversationId)?.conversationKind ===
						'channel';
				const beforeSeqNum = cursor.seq;

				if (isChannel) {
					const page = await api
						.fetchChannelScrollbackPage(conversationId, {
							beforeSeq: beforeSeqNum,
							limit: DEFAULT_PAGE_SIZE
						})
						.catch(() => null);
					if (owner !== session || signal?.aborted) return 0;
					if (page) {
						const olderFromArchive = [...page.messages]
							.sort((a, b) => a.seq - b.seq)
							.map((item) => verifiedArchiveMessageToMessage(item, accountDid));
						if (olderFromArchive.length > 0 || !page.hasMore) {
							const hasMore =
								page.hasMore &&
								hasCursorAdvanced(
									cursor,
									extractRawPageCursor(olderFromArchive),
									new Set([cursor.cursor])
								);
							recordRoomControls(conversationId, olderFromArchive);
							let added = 0;
							update((s) => {
								const byConversation = new Map(s.byConversation);
								const cur = byConversation.get(conversationId) ?? [];
								const seen = new Set(cur.map((m) => m.id));
								const uniqueOlder = olderFromArchive.filter((m) => {
									if (seen.has(m.id)) return false;
									seen.add(m.id);
									return true;
								});
								// Newer edits and deletions may have arrived before the original.
								// Fold only the verified page, leaving live and pending rows intact.
								const visible = foldMessageMutations(
									withRetainedRoomControls(conversationId, uniqueOlder)
								);
								added = visible.length;
								byConversation.set(conversationId, [...visible, ...cur]);
								const hasMoreByConversation = new Map(s.hasMoreByConversation);
								hasMoreByConversation.set(conversationId, hasMore);
								const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
								loadingOlderByConversation.set(conversationId, false);
								const scrollbackSourceByConversation = new Map(s.scrollbackSourceByConversation);
								scrollbackSourceByConversation.set(conversationId, page.source);
								const scrollbackFallbackByConversation = new Map(
									s.scrollbackFallbackByConversation
								);
								scrollbackFallbackByConversation.set(conversationId, page.fallbackReason ?? null);
								return {
									...s,
									byConversation,
									hasMoreByConversation,
									loadingOlderByConversation,
									scrollbackSourceByConversation,
									scrollbackFallbackByConversation
								};
							});
							return added;
						}
					}
				}

				const seenCursors = new Set<string>();
				const fetchedPages: Message[] = [];
				const fetchedIds = new Set<string>();
				const existingVisibleIds = new Set<string>();
				for (let i = 0; i < existing.length; i += 1) {
					const row = existing[i];
					if (row.id.startsWith('temp-')) continue;
					existingVisibleIds.add(row.id);
				}

				// Include a channel archive attempt in the per-action read budget.
				const pageBudget = MAX_MESSAGE_PAGE_READS - (isChannel ? 1 : 0);
				let hasMore = false;
				while (cursor && seenCursors.size < pageBudget) {
					seenCursors.add(cursor.cursor);
					const older = await api.getMessages(conversationId, cursor.cursor, false);
					if (owner !== session || signal?.aborted) return 0;
					if (older.length === 0) break;
					for (let i = 0; i < older.length; i += 1) {
						const row = older[i];
						if (!fetchedIds.has(row.id)) {
							fetchedIds.add(row.id);
							fetchedPages.push(row);
						}
					}
					if (older.length < DEFAULT_PAGE_SIZE) break;
					const nextCursor = extractRawPageCursor(older);
					if (!hasCursorAdvanced(cursor, nextCursor, seenCursors)) break;
					const hasNewVisible = older.some(
						(row) =>
							!isHiddenRow(row) && !row.id.startsWith('temp-') && !existingVisibleIds.has(row.id)
					);
					if (hasNewVisible || seenCursors.size === pageBudget) {
						hasMore = true;
						break;
					}
					cursor = nextCursor;
				}

				// Only advance the saved cursor after the entire read succeeds. Retry starts at
				// the same boundary after cancellation or a failed intermediate page.
				recordRoomControls(conversationId, fetchedPages);
				let addedVisibleCount = 0;
				update((s) => {
					const byConversation = new Map(s.byConversation);
					const cur = byConversation.get(conversationId) ?? [];
					const mergedInput: Message[] = [];
					const seen = new Set<string>();
					for (let i = 0; i < cur.length; i += 1) {
						const row = cur[i];
						if (row.id.startsWith('temp-')) continue;
						seen.add(row.id);
						mergedInput.push(row);
					}
					for (let i = 0; i < fetchedPages.length; i += 1) {
						const row = fetchedPages[i];
						if (!seen.has(row.id)) {
							seen.add(row.id);
							mergedInput.push(row);
						}
					}
					const folded = reconcileMessages(
						cur,
						withRetainedRoomControls(conversationId, mergedInput)
					);
					addedVisibleCount = Math.max(0, folded.length - cur.length);
					byConversation.set(conversationId, folded);
					const hasMoreByConversation = new Map(s.hasMoreByConversation);
					hasMoreByConversation.set(conversationId, hasMore);
					const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
					loadingOlderByConversation.set(conversationId, false);
					return {
						...s,
						byConversation,
						hasMoreByConversation,
						loadingOlderByConversation
					};
				});
				return addedVisibleCount;
			} catch (err) {
				if (owner !== session || signal?.aborted) return 0;
				console.warn('[catmos] loadOlder failed:', err);
				setLoading(false, true);
				return 0;
			} finally {
				signal?.removeEventListener('abort', cancel);
			}
		},
		async refreshCached(active?: string) {
			for (const cid of get(store).byConversation.keys()) {
				if (cid !== active) {
					dirtyRooms.add(cid);
				}
			}
			if (active) {
				dirtyRooms.delete(active);
				await refresh(active, 'local', true);
			}
		},
		async send(conversationId: string, content: string) {
			const optimistic: Message = {
				id: `temp-${crypto.randomUUID()}`,
				conversationId,
				senderDid: accountDid ?? '',
				senderHandle: 'You',
				content,
				timestamp: new Date().toISOString(),
				status: 'sending',
				isOwn: true,
				messageType: 'text'
			};
			await submit(optimistic, () => api.sendMessage(conversationId, content), {
				kind: 'text',
				content
			});
		},
		async sendImage(
			conversationId: string,
			content: string,
			upload: PreparedImageUpload,
			reply?: ReplyReference
		) {
			const byteLength = upload.data.byteLength;
			const uploadBlob = new Blob([upload.data as BlobPart], { type: upload.contentType });
			const optimistic: Message = {
				id: `temp-image-${crypto.randomUUID()}`,
				conversationId,
				senderDid: accountDid ?? '',
				senderHandle: 'You',
				content,
				timestamp: new Date().toISOString(),
				status: 'sending',
				isOwn: true,
				messageType: 'image',
				...(reply ? { reply } : {}),
				image: {
					blobId: '',
					keyB64: '',
					ivB64: '',
					sha256: '',
					contentType: upload.contentType,
					size: byteLength,
					width: upload.width,
					height: upload.height,
					altText: upload.altText,
					localUrl: upload.previewUrl
				}
			};
			await submit(
				optimistic,
				() =>
					api.sendImage(
						conversationId,
						content,
						upload.data,
						upload.contentType,
						upload.width,
						upload.height,
						upload.altText,
						reply
					),
				{ kind: 'image', content, upload, uploadBlob, reply },
				(committed) => {
					const blobId = committed.image?.blobId;
					if (!blobId) return;
					const key = {
						accountDid,
						blobId,
						sha256: committed.image?.sha256 ?? ''
					};
					if (upload.previewUrl && upload.previewUrl.startsWith('blob:')) {
						mediaCache.seedUrl(key, upload.previewUrl, byteLength);
					} else {
						mediaCache.seedUrl(key, URL.createObjectURL(uploadBlob), byteLength);
					}
				}
			);
		},
		async sendVoice(
			conversationId: string,
			audioData: Uint8Array,
			durationMs: number,
			waveform: number[],
			contentType = 'audio/mp4',
			transcript?: string,
			previewUrl?: string
		) {
			const byteLength = audioData.byteLength;
			const audioBlob = new Blob([audioData as BlobPart], { type: contentType });
			const audioPayload: AudioAttachment = {
				blobId: '',
				key: new Uint8Array(),
				iv: new Uint8Array(),
				sha256: '',
				contentType,
				size: byteLength,
				durationMs,
				waveform,
				transcript,
				localUrl: previewUrl
			};
			const optimistic: Message = {
				id: `temp-voice-${crypto.randomUUID()}`,
				conversationId,
				senderDid: accountDid ?? '',
				senderHandle: 'You',
				content: '',
				timestamp: new Date().toISOString(),
				status: 'sending',
				isOwn: true,
				messageType: 'voice',
				audio: audioPayload,
				audioAttachment: audioPayload
			};
			await submit(
				optimistic,
				() =>
					api.sendVoice(conversationId, audioData, contentType, durationMs, waveform, transcript),
				{
					kind: 'voice',
					content: '',
					audioData,
					audioBlob,
					previewUrl,
					durationMs,
					waveform,
					contentType,
					transcript
				},
				(committed) => {
					const committedAudio = committed.audio ?? committed.audioAttachment;
					const blobId = committedAudio?.blobId;
					if (!blobId) return;
					const key = {
						accountDid,
						blobId,
						sha256: committedAudio?.sha256 ?? ''
					};
					if (previewUrl && previewUrl.startsWith('blob:')) {
						mediaCache.seedUrl(key, previewUrl, byteLength);
					} else {
						mediaCache.seedUrl(key, URL.createObjectURL(audioBlob), byteLength);
					}
				}
			);
		},
		async retryMessage(conversationId: string, messageId: string) {
			const existing = (get(store).byConversation.get(conversationId) ?? []).find(
				(m) => m.id === messageId
			);
			const payload = retryPayloads.get(messageId);
			retryPayloads.delete(messageId);
			updateRoom(conversationId, (rows) => rows.filter((r) => r.id !== messageId));

			if (payload?.kind === 'image' && payload.upload) {
				const retryUpload =
					payload.upload.data.byteLength === 0 && payload.uploadBlob
						? {
								...payload.upload,
								data: new Uint8Array(await payload.uploadBlob.arrayBuffer())
							}
						: payload.upload;
				await this.sendImage(conversationId, payload.content, retryUpload, payload.reply);
			} else if (payload?.kind === 'voice' && (payload.audioData || payload.audioBlob)) {
				const retryAudioData =
					payload.audioData && payload.audioData.byteLength > 0
						? payload.audioData
						: payload.audioBlob
							? new Uint8Array(await payload.audioBlob.arrayBuffer())
							: new Uint8Array();
				await this.sendVoice(
					conversationId,
					retryAudioData,
					payload.durationMs ?? 0,
					payload.waveform ?? [],
					payload.contentType,
					payload.transcript,
					payload.previewUrl
				);
			} else if (payload?.kind === 'text') {
				await this.send(conversationId, payload.content);
			} else if (existing?.content) {
				await this.send(conversationId, existing.content);
			}
		},
		deleteFailedMessage(conversationId: string, messageId: string) {
			retryPayloads.delete(messageId);
			updateRoom(conversationId, (rows) => rows.filter((r) => r.id !== messageId));
		},
		async editMessage(
			conversationId: string,
			targetMessageId: string,
			replacementText: string,
			targetSeq?: number
		) {
			const trimmed = replacementText.trim();
			if (!trimmed) {
				throw new Error('Edited message cannot be empty');
			}
			const nowIso = new Date().toISOString();
			await api.editMessage(conversationId, targetMessageId, replacementText, targetSeq);
			updateRoom(conversationId, (rows) =>
				rows.map((m) =>
					m.id === targetMessageId && !m.deleted
						? { ...m, content: replacementText, edited: true, editedAt: nowIso }
						: m
				)
			);
			await refresh(conversationId, 'local', true);
		},
		async deleteMessageForEveryone(
			conversationId: string,
			targetMessageId: string,
			targetSeq?: number
		) {
			await api.deleteMessageForEveryone(conversationId, targetMessageId, targetSeq);
			updateRoom(conversationId, (rows) =>
				rows.map((m) =>
					m.id === targetMessageId
						? {
								...m,
								content: '',
								deleted: true,
								edited: false,
								editedAt: undefined,
								image: undefined,
								audio: undefined,
								audioAttachment: undefined,
								embed: undefined,
								reply: undefined,
								reactions: undefined
							}
						: m
				)
			);
			await refresh(conversationId, 'local', true);
		},
		async deleteMessageLocally(conversationId: string, messageId: string) {
			await api.deleteMessageLocally(conversationId, messageId);
			updateRoom(conversationId, (rows) => rows.filter((r) => r.id !== messageId));
			await refresh(conversationId, 'local', true);
		},
		applyReaction(event: ReactionEvent) {
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(event.conversationId);
				if (!existing) return s;

				byConversation.set(
					event.conversationId,
					existing.map((m) => {
						if (m.id !== event.messageId || m.deleted) return m;
						const reactions = applyReactionToMap(
							m.reactions,
							event.senderDid,
							event.emoji,
							event.action
						);
						return { ...m, reactions };
					})
				);
				return { ...s, byConversation };
			});
		},
		applyTyping(event: TypingEvent) {
			typingStore.applyTyping(event);
		},
		clearTyping(conversationId: string, senderDid: string) {
			typingStore.clearTyping(conversationId, senderDid);
		},
		reset() {
			session = Symbol();
			mediaCache.clear();
			latest.clear();
			inFlightLocal.clear();
			inFlightLocalSameTick.clear();
			pendingLocalRerun.clear();
			retryPayloads.clear();
			sendQueues.clear();
			settledByRoom.clear();
			controlsByRoom.clear();
			oldestFetchedSeqByRoom.clear();
			oldestFetchedCursorByRoom.clear();
			lastSyncedAtByRoom.clear();
			dirtyRooms.clear();
			typingStore.clear();
			store.set(createInitialState());
		}
	};
}

export const messages = createMessagesStore();
