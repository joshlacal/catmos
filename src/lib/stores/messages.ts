import { get, writable } from 'svelte/store';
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
import {
	verifiedArchiveMessageToMessage,
	type ChannelScrollbackSource
} from '#lib/workspaces.ts';
import { readMessageWindow, reconcileMessages } from '../message-window.ts';
import { conversations } from './conversations.ts';
import { workspaceConversationIds, workspaces } from './workspaces.ts';
import * as api from '#lib/wasm.ts';

export interface MessagesStore {
	byConversation: Map<string, Message[]>;
	typingByConversation: Map<string, string[]>;
	hasMoreByConversation: Map<string, boolean>;
	loadingOlderByConversation: Map<string, boolean>;
	errorByConversation: Map<string, string | null>;
	scrollbackSourceByConversation: Map<string, ChannelScrollbackSource>;
	scrollbackFallbackByConversation: Map<string, string | null>;
	loading: boolean;
}

const DEFAULT_PAGE_SIZE = 50;

interface RetryAction {
	kind: 'text' | 'image' | 'voice';
	content: string;
	upload?: PreparedImageUpload;
	reply?: ReplyReference;
	audioData?: Uint8Array;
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
	let accountDid: string | undefined;
	let session = Symbol();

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
		const settled = settledByRoom.get(cid);
		const current = settled ? rows.filter((row) => !settled.has(row.id)) : rows;
		const reconciled = reconcileMessages(current, stored);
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
			if (source === 'open') update((s) => (s.loading ? s : { ...s, loading: true }));
			try {
				const page =
					source === 'server'
						? await api.fetchNewMessages(conversationId)
						: await api.getMessages(conversationId, undefined, source === 'open');
				if (source === 'local' && inFlightLocal.get(conversationId) === holder.run) {
					inFlightLocal.delete(conversationId);
					inFlightLocalSameTick.delete(conversationId);
				}
				const stored = await readMessageWindow(previous, page, (before) =>
					api.getMessages(conversationId, before, false)
				);
				if (latest.get(conversationId) !== request) {
					// A parallel local read may have completed before the server sync committed.
					if (owner === session && source === 'server')
						await refresh(conversationId, 'local', true);
					return;
				}
				const hasMore = page.length >= DEFAULT_PAGE_SIZE;
				updateRoom(conversationId, (rows) => reconcileRoom(conversationId, rows, stored), {
					loading: false,
					error: null,
					hasMore: source === 'open' ? hasMore : undefined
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

	async function submit(
		optimistic: Message,
		send: () => Promise<Message>,
		retryAction: RetryAction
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
			isSelected: true
		});

		const priorSend = sendQueues.get(cid) ?? Promise.resolve();
		let releaseTurn!: () => void;
		const currentTurn = new Promise<void>((resolve) => {
			releaseTurn = resolve;
		});
		const chained = priorSend.then(() => currentTurn);
		sendQueues.set(cid, chained);

		try {
			await priorSend;
			if (owner !== session) return;
			await send();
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
		// Swap optimistic -> committed stored rows atomically inside refresh() so the bubble never
		// flashes out of the DOM while still honoring erasures committed before/after the response.
		const settled = settledByRoom.get(cid) ?? new Set<string>();
		settled.add(optimistic.id);
		settledByRoom.set(cid, settled);
		await refresh(cid, 'local', true);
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
			if (did === accountDid) return;
			accountDid = did;
			session = Symbol();
			latest.clear();
			inFlightLocal.clear();
			inFlightLocalSameTick.clear();
			pendingLocalRerun.clear();
			retryPayloads.clear();
			sendQueues.clear();
			settledByRoom.clear();
			store.set(createInitialState());
		},
		setConversationMessages(cid: string, rows: Message[], hasMore = false) {
			updateRoom(cid, () => rows, { loading: false, error: null, hasMore });
		},
		load: (cid: string) => refresh(cid, 'open'),
		fetchFromServer: (cid: string) => refresh(cid, 'server'),
		refreshLocal: (cid: string) => refresh(cid, 'local'),
		async loadOlder(conversationId: string): Promise<number> {
			const current = get(store);
			if (current.loadingOlderByConversation.get(conversationId)) return 0;
			const existing = current.byConversation.get(conversationId) ?? [];
			const oldest = existing.find((m) => !m.id.startsWith('temp-'));
			if (!oldest) return 0;

			update((s) => {
				const next = new Map(s.loadingOlderByConversation);
				next.set(conversationId, true);
				return { ...s, loadingOlderByConversation: next };
			});

			try {
				const isChannel =
					get(workspaceConversationIds).has(conversationId) ||
					get(conversations).items.find((c) => c.id === conversationId)?.conversationKind ===
						'channel';
				const beforeSeqNum =
					oldest.sequenceNumber && oldest.sequenceNumber > 0 ? oldest.sequenceNumber : null;

				if (isChannel) {
					const page = await api
						.fetchChannelScrollbackPage(conversationId, {
							beforeSeq: beforeSeqNum,
							limit: DEFAULT_PAGE_SIZE
						})
						.catch(() => null);
					if (page) {
						const olderFromArchive = [...page.messages]
							.sort((a, b) => a.seq - b.seq)
							.map((item) => verifiedArchiveMessageToMessage(item, accountDid));
						if (olderFromArchive.length > 0 || !page.hasMore) {
							update((s) => {
								const byConversation = new Map(s.byConversation);
								const cur = byConversation.get(conversationId) ?? [];
								const seen = new Set(cur.map((m) => m.id));
								const uniqueOlder = olderFromArchive.filter((m) => !seen.has(m.id));
								byConversation.set(conversationId, [...uniqueOlder, ...cur]);
								const hasMoreByConversation = new Map(s.hasMoreByConversation);
								hasMoreByConversation.set(conversationId, page.hasMore);
								const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
								loadingOlderByConversation.set(conversationId, false);
								const scrollbackSourceByConversation = new Map(s.scrollbackSourceByConversation);
								scrollbackSourceByConversation.set(conversationId, page.source);
								const scrollbackFallbackByConversation = new Map(
									s.scrollbackFallbackByConversation
								);
								scrollbackFallbackByConversation.set(
									conversationId,
									page.fallbackReason ?? null
								);
								return {
									...s,
									byConversation,
									hasMoreByConversation,
									loadingOlderByConversation,
									scrollbackSourceByConversation,
									scrollbackFallbackByConversation
								};
							});
							return olderFromArchive.length;
						}
					}
				}

				const beforeCursor = beforeSeqNum !== null ? String(beforeSeqNum) : oldest.id;
				const older = await api.getMessages(conversationId, beforeCursor, false);
				const hasMore = older.length >= DEFAULT_PAGE_SIZE;
				update((s) => {
					const byConversation = new Map(s.byConversation);
					const cur = byConversation.get(conversationId) ?? [];
					const seen = new Set(cur.map((m) => m.id));
					const uniqueOlder = older.filter((m) => !seen.has(m.id));
					byConversation.set(conversationId, [...uniqueOlder, ...cur]);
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
				return older.length;
			} catch (err) {
				console.warn('[catmos] loadOlder failed:', err);
				update((s) => {
					const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
					loadingOlderByConversation.set(conversationId, false);
					return { ...s, loadingOlderByConversation };
				});
				return 0;
			}
		},
		async refreshCached(active?: string) {
			const rooms = new Set(get(store).byConversation.keys());
			if (active) rooms.add(active);
			await Promise.all(Array.from(rooms, (cid) => refresh(cid, 'local', true)));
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
					size: upload.data.length,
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
				{ kind: 'image', content, upload, reply }
			);
		},
		async sendVoice(
			conversationId: string,
			audioData: Uint8Array,
			durationMs: number,
			waveform: number[],
			contentType = 'audio/webm;codecs=opus',
			transcript?: string
		) {
			const audioPayload: AudioAttachment = {
				blobId: '',
				key: new Uint8Array(),
				iv: new Uint8Array(),
				sha256: '',
				contentType,
				size: audioData.length,
				durationMs,
				waveform,
				transcript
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
				{ kind: 'voice', content: '', audioData, durationMs, waveform, contentType, transcript }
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
				await this.sendImage(conversationId, payload.content, payload.upload, payload.reply);
			} else if (payload?.kind === 'voice' && payload.audioData) {
				await this.sendVoice(
					conversationId,
					payload.audioData,
					payload.durationMs ?? 0,
					payload.waveform ?? [],
					payload.contentType,
					payload.transcript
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
		applyReaction(event: ReactionEvent) {
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(event.conversationId);
				if (!existing) return s;

				byConversation.set(
					event.conversationId,
					existing.map((m) => {
						if (m.id !== event.messageId) return m;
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
			const accountDidStr = stripDidFragment(event.senderDid);
			if (!accountDidStr) return;
			update((s) => {
				const typingByConversation = new Map(s.typingByConversation);
				const existing = typingByConversation.get(event.conversationId) ?? [];
				const next = existing.map((did) => stripDidFragment(did)).filter(Boolean);

				if (event.isTyping) {
					if (!next.includes(accountDidStr)) {
						next.push(accountDidStr);
					}
				} else {
					for (let i = next.length - 1; i >= 0; i -= 1) {
						if (next[i] === accountDidStr) next.splice(i, 1);
					}
				}

				if (next.length > 0) {
					typingByConversation.set(event.conversationId, next);
				} else {
					typingByConversation.delete(event.conversationId);
				}

				return { ...s, typingByConversation };
			});
		},
		reset() {
			session = Symbol();
			latest.clear();
			inFlightLocal.clear();
			inFlightLocalSameTick.clear();
			pendingLocalRerun.clear();
			retryPayloads.clear();
			store.set(createInitialState());
		}
	};
}

export const messages = createMessagesStore();
