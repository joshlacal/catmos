import { writable } from 'svelte/store';
import type {
	Message,
	PreparedImageUpload,
	ReactionEvent,
	TypingEvent
} from '$lib/wasm';
import * as api from '$lib/wasm';

export interface MessagesStore {
	byConversation: Map<string, Message[]>;
	typingByConversation: Map<string, string[]>;
	hasMoreByConversation: Map<string, boolean>;
	loadingOlderByConversation: Map<string, boolean>;
	errorByConversation: Map<string, string | null>;
	loading: boolean;
}

export interface MessageActivityUpdate {
	text: string;
	timestamp: string;
	isOwn: boolean;
}

export interface CurrentUserIdentity {
	did: string;
	handle?: string;
}

type RetryPayload =
	| { kind: 'text'; content: string }
	| { kind: 'image'; content: string; upload: PreparedImageUpload }
	| { kind: 'voice'; audioData: Uint8Array; durationMs: number; waveform: number[] };

let tempIdCounter = 0;

function createTempId(prefix: string): string {
	const suffix =
		typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
			? crypto.randomUUID()
			: `${Date.now()}-${++tempIdCounter}`;
	return `${prefix}-${suffix}`;
}

function errorMessageOf(error: unknown, fallback: string): string {
	if (error instanceof Error && error.message.trim()) return error.message;
	const text = String(error ?? '').trim();
	return text || fallback;
}

function formatVoiceError(error: unknown): string {
	const raw = errorMessageOf(error, 'Could not send voice message.');
	const lower = raw.toLowerCase();
	if (
		lower.includes('not yet supported') ||
		lower.includes('not implemented') ||
		lower.includes('unknown command') ||
		lower.includes('is not a function')
	) {
		return 'Voice messages are not yet supported in this environment.';
	}
	return raw;
}

function sortMessages(msgs: Message[]): Message[] {
	return msgs.sort((a, b) => {
		// Sequence belongs to the stable conversation. Local ACK timestamps can
		// be later than the timestamp of a subsequent incoming message.
		const aConfirmed = Number.isSafeInteger(a.sequenceNumber) && (a.sequenceNumber ?? 0) > 0;
		const bConfirmed = Number.isSafeInteger(b.sequenceNumber) && (b.sequenceNumber ?? 0) > 0;
		if (aConfirmed !== bConfirmed) return aConfirmed ? -1 : 1;
		if (aConfirmed && bConfirmed && a.sequenceNumber !== b.sequenceNumber) {
			return a.sequenceNumber! - b.sequenceNumber!;
		}
		// Unconfirmed/legacy rows stay at the tail. Treat invalid dates
		// consistently so the comparator remains transitive even for old rows.
		const aTime = Date.parse(a.timestamp);
		const bTime = Date.parse(b.timestamp);
		const timestampOrder =
			(Number.isFinite(aTime) ? aTime : 0) - (Number.isFinite(bTime) ? bTime : 0);
		if (timestampOrder !== 0) return timestampOrder;
		return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
	});
}

function createInitialState(): MessagesStore {
	return {
		byConversation: new Map(),
		typingByConversation: new Map(),
		hasMoreByConversation: new Map(),
		loadingOlderByConversation: new Map(),
		errorByConversation: new Map(),
		loading: false
	};
}

function createMessagesStore() {
	const { subscribe, set, update } = writable<MessagesStore>(createInitialState());

	let currentState: MessagesStore = createInitialState();
	subscribe((s) => {
		currentState = s;
	});

	let currentUserProvider: () => CurrentUserIdentity | null = () => null;
	let activityHandler: ((conversationId: string, update: MessageActivityUpdate) => void) | null =
		null;
	const pendingPayloads = new Map<string, RetryPayload>();
	let resetEpoch = 0;

	function resolveSender(explicitSenderDid?: string): { did: string; handle: string } {
		const user = currentUserProvider();
		return {
			did: explicitSenderDid ?? user?.did ?? '',
			handle: user?.handle || 'You'
		};
	}

	function notifyActivity(conversationId: string, text: string, timestamp: string, isOwn: boolean) {
		activityHandler?.(conversationId, { text, timestamp, isOwn });
	}

	function replaceOptimistic(conversationId: string, tempId: string, sent: Message) {
		pendingPayloads.delete(tempId);
		update((s) => {
			const byConversation = new Map(s.byConversation);
			const existing = byConversation.get(conversationId) ?? [];
			const withoutDup = existing.filter((m) => m.id !== sent.id || m.id === tempId);
			byConversation.set(
				conversationId,
				sortMessages(withoutDup.map((m) => (m.id === tempId ? sent : m)))
			);
			return { ...s, byConversation };
		});
	}

	function markOptimisticFailed(conversationId: string, tempId: string, errorText: string) {
		update((s) => {
			const byConversation = new Map(s.byConversation);
			const existing = byConversation.get(conversationId) ?? [];
			byConversation.set(
				conversationId,
				existing.map((m) =>
					m.id === tempId ? { ...m, status: 'failed' as const, error: errorText } : m
				)
			);
			return { ...s, byConversation };
		});
	}

	return {
		subscribe,

		/** Register provider returning the signed-in user's DID/handle (wired by auth store). */
		setCurrentUserProvider(provider: () => CurrentUserIdentity | null) {
			currentUserProvider = provider;
		},

		/** Register callback notified whenever a message is sent or arrives (wired by conversations store). */
		setActivityHandler(
			handler: ((conversationId: string, update: MessageActivityUpdate) => void) | null
		) {
			activityHandler = handler;
		},

		async load(conversationId: string) {
			const epoch = resetEpoch;
			update((s) => {
				const errorByConversation = new Map(s.errorByConversation);
				errorByConversation.set(conversationId, null);
				return { ...s, errorByConversation, loading: true };
			});
			try {
				const msgs = await api.getMessages(conversationId);
				if (epoch !== resetEpoch) return;
				const seen = new Set<string>();
				const deduped = msgs.filter((m) => {
					if (seen.has(m.id)) return false;
					seen.add(m.id);
					return true;
				});
				update((s) => {
					const byConversation = new Map(s.byConversation);
					const hasMoreByConversation = new Map(s.hasMoreByConversation);
					const errorByConversation = new Map(s.errorByConversation);
					byConversation.set(conversationId, sortMessages(deduped));
					hasMoreByConversation.set(conversationId, deduped.length > 0);
					errorByConversation.set(conversationId, null);
					return {
						...s,
						byConversation,
						hasMoreByConversation,
						errorByConversation,
						loading: false
					};
				});
			} catch (e) {
				if (epoch !== resetEpoch) return;
				const message = errorMessageOf(e, 'Could not load messages.');
				update((s) => {
					const errorByConversation = new Map(s.errorByConversation);
					errorByConversation.set(conversationId, message);
					return { ...s, errorByConversation, loading: false };
				});
			}
		},

		/** Load an older page of messages using cursor pagination (`before` oldest message ID). */
		async loadOlder(conversationId: string): Promise<number> {
			if (currentState.loadingOlderByConversation.get(conversationId)) return 0;
			if (currentState.hasMoreByConversation.get(conversationId) === false) return 0;
			const existing = currentState.byConversation.get(conversationId) ?? [];
			const oldest = existing[0];
			if (!oldest) {
				update((s) => {
					const hasMoreByConversation = new Map(s.hasMoreByConversation);
					hasMoreByConversation.set(conversationId, false);
					return { ...s, hasMoreByConversation };
				});
				return 0;
			}

			const epoch = resetEpoch;
			update((s) => {
				const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
				const errorByConversation = new Map(s.errorByConversation);
				loadingOlderByConversation.set(conversationId, true);
				errorByConversation.set(conversationId, null);
				return { ...s, loadingOlderByConversation, errorByConversation };
			});

			try {
				const older = await api.getMessages(conversationId, oldest.id);
				if (epoch !== resetEpoch) return 0;
				let addedCount = 0;
				update((s) => {
					const byConversation = new Map(s.byConversation);
					const hasMoreByConversation = new Map(s.hasMoreByConversation);
					const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
					const current = byConversation.get(conversationId) ?? [];
					const existingIds = new Set(current.map((m) => m.id));
					const uniqueOlder = older.filter((m) => {
						if (existingIds.has(m.id)) return false;
						existingIds.add(m.id);
						return true;
					});
					addedCount = uniqueOlder.length;
					if (addedCount > 0) {
						byConversation.set(conversationId, sortMessages([...uniqueOlder, ...current]));
					}
					hasMoreByConversation.set(conversationId, addedCount > 0);
					loadingOlderByConversation.set(conversationId, false);
					return {
						...s,
						byConversation,
						hasMoreByConversation,
						loadingOlderByConversation
					};
				});
				return addedCount;
			} catch (e) {
				if (epoch !== resetEpoch) return 0;
				const message = errorMessageOf(e, 'Could not load older messages.');
				update((s) => {
					const loadingOlderByConversation = new Map(s.loadingOlderByConversation);
					const errorByConversation = new Map(s.errorByConversation);
					loadingOlderByConversation.set(conversationId, false);
					errorByConversation.set(conversationId, message);
					return { ...s, loadingOlderByConversation, errorByConversation };
				});
				return 0;
			}
		},

		async fetchFromServer(conversationId: string) {
			const epoch = resetEpoch;
			try {
				const msgs = await api.fetchNewMessages(conversationId);
				if (epoch !== resetEpoch) return;
				let latestNew: Message | null = null;
				update((s) => {
					const byConversation = new Map(s.byConversation);
					const existing = byConversation.get(conversationId) ?? [];
					const existingIds = new Set(existing.map((m) => m.id));
					const newMsgs = msgs.filter((m) => {
						if (existingIds.has(m.id)) return false;
						existingIds.add(m.id);
						return true;
					});
					if (newMsgs.length > 0) {
						const sorted = sortMessages([...existing, ...newMsgs]);
						byConversation.set(conversationId, sorted);
						latestNew = newMsgs[newMsgs.length - 1];
					}
					return { ...s, byConversation };
				});
				if (latestNew) {
					const msg = latestNew as Message;
					const user = currentUserProvider();
					const isOwn = Boolean(user?.did && msg.senderDid === user.did);
					const previewText =
						msg.content ||
						(msg.messageType === 'image'
							? 'Photo'
							: msg.messageType === 'voice'
								? 'Voice message'
								: '');
					notifyActivity(conversationId, previewText, msg.timestamp, isOwn);
				}
			} catch (e) {
				console.error('fetchFromServer failed:', e);
			}
		},

		async send(conversationId: string, content: string, senderDid?: string) {
			const sender = resolveSender(senderDid);
			const tempId = createTempId('temp');
			const optimistic: Message = {
				id: tempId,
				conversationId,
				senderDid: sender.did,
				senderHandle: sender.handle,
				content,
				timestamp: new Date().toISOString(),
				status: 'sending',
				messageType: 'text'
			};
			pendingPayloads.set(tempId, { kind: 'text', content });
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(conversationId) ?? [];
				byConversation.set(conversationId, sortMessages([...existing, optimistic]));
				return { ...s, byConversation };
			});
			try {
				const sent = await api.sendMessage(conversationId, content);
				replaceOptimistic(conversationId, tempId, sent);
				notifyActivity(conversationId, sent.content, sent.timestamp, true);
			} catch (e) {
				console.error('[catmos] sendMessage failed:', e);
				markOptimisticFailed(conversationId, tempId, errorMessageOf(e, 'Message failed to send.'));
			}
		},

		async sendImage(
			conversationId: string,
			content: string,
			upload: PreparedImageUpload,
			senderDid?: string
		) {
			const sender = resolveSender(senderDid);
			const tempId = createTempId('temp-image');
			const optimistic: Message = {
				id: tempId,
				conversationId,
				senderDid: sender.did,
				senderHandle: sender.handle,
				content,
				timestamp: new Date().toISOString(),
				status: 'sending',
				messageType: 'image',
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
			pendingPayloads.set(tempId, { kind: 'image', content, upload });
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(conversationId) ?? [];
				byConversation.set(conversationId, sortMessages([...existing, optimistic]));
				return { ...s, byConversation };
			});
			try {
				const sent = await api.sendImage(
					conversationId,
					content,
					upload.data,
					upload.contentType,
					upload.width,
					upload.height,
					upload.altText
				);
				replaceOptimistic(conversationId, tempId, sent);
				notifyActivity(conversationId, sent.content || 'Photo', sent.timestamp, true);
			} catch (e) {
				console.error('[catmos] sendImage failed:', e);
				markOptimisticFailed(conversationId, tempId, errorMessageOf(e, 'Image failed to send.'));
			}
		},

		async sendVoice(
			conversationId: string,
			audioData: Uint8Array,
			durationMs: number,
			waveform: number[],
			senderDid?: string
		) {
			const sender = resolveSender(senderDid);
			const tempId = createTempId('temp-voice');
			const optimistic: Message = {
				id: tempId,
				conversationId,
				senderDid: sender.did,
				senderHandle: sender.handle,
				content: '',
				timestamp: new Date().toISOString(),
				status: 'sending',
				messageType: 'voice',
				audioAttachment: {
					blobId: '',
					key: new Uint8Array(),
					iv: new Uint8Array(),
					sha256: '',
					contentType: 'audio/webm;codecs=opus',
					size: audioData.length,
					durationMs,
					waveform
				}
			};
			pendingPayloads.set(tempId, { kind: 'voice', audioData, durationMs, waveform });
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(conversationId) ?? [];
				byConversation.set(conversationId, sortMessages([...existing, optimistic]));
				return { ...s, byConversation };
			});
			try {
				const sent = await api.sendVoice(
					conversationId,
					audioData,
					'audio/webm;codecs=opus',
					durationMs,
					waveform
				);
				replaceOptimistic(conversationId, tempId, sent);
				notifyActivity(conversationId, 'Voice message', sent.timestamp, true);
			} catch (e) {
				console.error('[catmos] sendVoice failed:', e);
				markOptimisticFailed(conversationId, tempId, formatVoiceError(e));
			}
		},

		/** Retry a failed optimistic message in place. */
		async retryMessage(conversationId: string, messageId: string): Promise<void> {
			const existing = currentState.byConversation.get(conversationId) ?? [];
			const target = existing.find((m) => m.id === messageId);
			if (!target || target.status !== 'failed') return;

			const payload: RetryPayload | undefined =
				pendingPayloads.get(messageId) ??
				(target.messageType === 'text' || !target.messageType
					? { kind: 'text', content: target.content }
					: undefined);

			if (!payload) return;

			update((s) => {
				const byConversation = new Map(s.byConversation);
				const list = byConversation.get(conversationId) ?? [];
				byConversation.set(
					conversationId,
					list.map((m) =>
						m.id === messageId
							? {
									...m,
									status: 'sending' as const,
									error: undefined,
									timestamp: new Date().toISOString()
								}
							: m
					)
				);
				return { ...s, byConversation };
			});

			try {
				let sent: Message;
				if (payload.kind === 'text') {
					sent = await api.sendMessage(conversationId, payload.content);
					replaceOptimistic(conversationId, messageId, sent);
					notifyActivity(conversationId, sent.content, sent.timestamp, true);
				} else if (payload.kind === 'image') {
					sent = await api.sendImage(
						conversationId,
						payload.content,
						payload.upload.data,
						payload.upload.contentType,
						payload.upload.width,
						payload.upload.height,
						payload.upload.altText
					);
					replaceOptimistic(conversationId, messageId, sent);
					notifyActivity(conversationId, sent.content || 'Photo', sent.timestamp, true);
				} else {
					sent = await api.sendVoice(
						conversationId,
						payload.audioData,
						'audio/webm;codecs=opus',
						payload.durationMs,
						payload.waveform
					);
					replaceOptimistic(conversationId, messageId, sent);
					notifyActivity(conversationId, 'Voice message', sent.timestamp, true);
				}
			} catch (e) {
				const errMsg =
					payload.kind === 'voice'
						? formatVoiceError(e)
						: errorMessageOf(e, 'Message failed to send.');
				markOptimisticFailed(conversationId, messageId, errMsg);
			}
		},

		/** Discard a failed message from the thread. */
		deleteFailedMessage(conversationId: string, messageId: string): void {
			pendingPayloads.delete(messageId);
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(conversationId);
				if (!existing) return s;
				byConversation.set(
					conversationId,
					existing.filter((m) => !(m.id === messageId && m.status === 'failed'))
				);
				return { ...s, byConversation };
			});
		},

		addIncoming(message: Message) {
			let wasAdded = false;
			update((s) => {
				const byConversation = new Map(s.byConversation);
				const existing = byConversation.get(message.conversationId) ?? [];
				if (!existing.find((m) => m.id === message.id)) {
					wasAdded = true;
					byConversation.set(message.conversationId, sortMessages([...existing, message]));
				}
				return { ...s, byConversation };
			});
			if (wasAdded) {
				const user = currentUserProvider();
				const isOwn = Boolean(user?.did && message.senderDid === user.did);
				const previewText =
					message.content ||
					(message.messageType === 'image'
						? 'Photo'
						: message.messageType === 'voice'
							? 'Voice message'
							: '');
				notifyActivity(message.conversationId, previewText, message.timestamp, isOwn);
			}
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
						const reactions = { ...(m.reactions ?? {}) };
						const users = reactions[event.emoji] ? [...reactions[event.emoji]] : [];

						if (event.action === 'add') {
							if (!users.includes(event.senderDid)) {
								users.push(event.senderDid);
							}
						} else {
							const idx = users.indexOf(event.senderDid);
							if (idx >= 0) users.splice(idx, 1);
						}

						if (users.length > 0) {
							reactions[event.emoji] = users;
						} else {
							delete reactions[event.emoji];
						}

						return { ...m, reactions };
					})
				);
				return { ...s, byConversation };
			});
		},

		applyTyping(event: TypingEvent) {
			update((s) => {
				const typingByConversation = new Map(s.typingByConversation);
				const existing = typingByConversation.get(event.conversationId) ?? [];
				const next = [...existing];

				if (event.isTyping) {
					if (!next.includes(event.senderDid)) {
						next.push(event.senderDid);
					}
				} else {
					const idx = next.indexOf(event.senderDid);
					if (idx >= 0) next.splice(idx, 1);
				}

				if (next.length > 0) {
					typingByConversation.set(event.conversationId, next);
				} else {
					typingByConversation.delete(event.conversationId);
				}

				return { ...s, typingByConversation };
			});
		},

		/** Clear all in-memory message state on logout. */
		reset() {
			resetEpoch += 1;
			pendingPayloads.clear();
			set(createInitialState());
		}
	};
}

export const messages = createMessagesStore();
