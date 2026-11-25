import { writable, derived, get } from 'svelte/store';
import type { Conversation } from '$lib/wasm';
import * as api from '$lib/wasm';
import { createBlock, listOwnBlocks } from '$lib/wasm';
import { messages } from './messages';

export interface ConversationsStore {
	items: Conversation[];
	selectedId: string | null;
	loading: boolean;
	error: string | null;
}

export interface ConversationActivity {
	text: string;
	timestamp: string;
	isOwn: boolean;
	isSelected?: boolean;
}

/**
 * Parse raw message content into a clean, single-line sidebar/notification preview.
 * Unwraps JSON reply envelopes (`{"text": "...", "reply": {...}}`) so raw JSON never leaks.
 */
export function extractMessagePreview(content: string): string {
	if (!content) return '';
	const trimmed = content.trim();
	if (trimmed.startsWith('{')) {
		try {
			const parsed = JSON.parse(trimmed) as { text?: unknown; content?: unknown };
			if (typeof parsed.text === 'string') {
				return parsed.text.replace(/\s+/g, ' ').trim();
			}
			if (typeof parsed.content === 'string') {
				return parsed.content.replace(/\s+/g, ' ').trim();
			}
		} catch {
			// Fall through for plain text starting with '{'
		}
	}
	return trimmed.replace(/\s+/g, ' ');
}

function parseTimestampMs(iso?: string): number {
	if (!iso) return 0;
	const ms = Date.parse(iso);
	return Number.isFinite(ms) ? ms : 0;
}

function sortConversationsByActivity(items: Conversation[]): Conversation[] {
	return [...items].sort((a, b) => {
		const diff = parseTimestampMs(b.lastMessageAt) - parseTimestampMs(a.lastMessageAt);
		if (diff !== 0) return diff;
		return 0;
	});
}

function createInitialState(): ConversationsStore {
	return {
		items: [],
		selectedId: null,
		loading: false,
		error: null
	};
}

function createConversationsStore() {
	const { subscribe, set, update } = writable<ConversationsStore>(createInitialState());

	let currentState: ConversationsStore = createInitialState();
	subscribe((s) => {
		currentState = s;
	});

	let resetEpoch = 0;

	const store = {
		subscribe,

		findDirectConversation(targetDid: string): string | null {
			const match = currentState.items.find(
				(c) => !c.isGroup && c.members.length === 2 && c.members.includes(targetDid)
			);
			return match?.id ?? null;
		},

		async load() {
			const epoch = resetEpoch;
			update((s) => ({ ...s, loading: true, error: null }));
			try {
				const raw = await api.getConversations();
				if (epoch !== resetEpoch) return;
				const seen = new Set<string>();
				const deduped = raw
					.filter((c) => {
						if (seen.has(c.id)) return false;
						seen.add(c.id);
						return true;
					})
					.map((c) =>
						c.lastMessage
							? { ...c, lastMessage: extractMessagePreview(c.lastMessage) }
							: c
					);
				const items = sortConversationsByActivity(deduped);
				update((s) => ({ ...s, items, loading: false, error: null }));
			} catch (e) {
				if (epoch !== resetEpoch) return;
				const message = e instanceof Error ? e.message : String(e);
				update((s) => ({ ...s, loading: false, error: message || 'Could not load conversations.' }));
			}
		},

		select(id: string | null) {
			update((s) => ({ ...s, selectedId: id }));
		},

		async createGroup(name: string, memberDids: string[], description?: string) {
			const conversation = await api.createGroup(name, memberDids, description);
			update((s) => ({
				...s,
				items: s.items.some((c) => c.id === conversation.id)
					? s.items
					: [conversation, ...s.items],
				selectedId: conversation.id,
				error: null
			}));
			return conversation;
		},

		updateConversation(conversation: Conversation) {
			update((s) => ({
				...s,
				items: s.items.map((c) => (c.id === conversation.id ? conversation : c))
			}));
		},

		markConversationRead(conversationId: string) {
			update((s) => ({
				...s,
				items: s.items.map((c) => (c.id === conversationId ? { ...c, unreadCount: 0 } : c))
			}));
		},

		/**
		 * Update conversation preview, timestamp, unread badge, and list ordering live
		 * when a message is sent or received.
		 */
		applyMessageActivity(convoId: string, activity: ConversationActivity) {
			const preview = extractMessagePreview(activity.text);
			update((s) => {
				const idx = s.items.findIndex((c) => c.id === convoId);
				if (idx === -1) return s;
				const isSelected = activity.isSelected ?? s.selectedId === convoId;
				const target = s.items[idx];
				const incomingMs = parseTimestampMs(activity.timestamp);
				const existingMs = parseTimestampMs(target.lastMessageAt);
				const nextTimestamp = incomingMs >= existingMs ? activity.timestamp : target.lastMessageAt;
				const nextUnread = isSelected
					? 0
					: activity.isOwn
						? target.unreadCount
						: (target.unreadCount ?? 0) + 1;

				const updated: Conversation = {
					...target,
					lastMessage: preview || target.lastMessage,
					lastMessageAt: nextTimestamp,
					unreadCount: nextUnread
				};

				const nextItems = s.items.map((c, i) => (i === idx ? updated : c));
				return { ...s, items: sortConversationsByActivity(nextItems) };
			});
		},

		async leaveConversation(id: string) {
			await api.leaveConversation(id);
			update((s) => ({
				...s,
				items: s.items.filter((c) => c.id !== id),
				selectedId: s.selectedId === id ? null : s.selectedId
			}));
		},

		/** Clear all in-memory conversations on logout. */
		reset() {
			resetEpoch += 1;
			set(createInitialState());
		}
	};

	// Keep conversation previews, unread badges, and sorting live whenever
	// messages are sent or arrive.
	messages.setActivityHandler((convoId, activity) => {
		store.applyMessageActivity(convoId, {
			text: activity.text,
			timestamp: activity.timestamp,
			isOwn: activity.isOwn,
			isSelected: currentState.selectedId === convoId
		});
	});

	return store;
}

export const conversations = createConversationsStore();

export const selectedConversation = derived(conversations, ($c) =>
	$c.items.find((item) => item.id === $c.selectedId) ?? null
);

/**
 * Find every conversation whose member list contains `did`.
 * Used to show "blocking will leave N conversations" UX.
 */
export function affectedConversationsFor(did: string): Conversation[] {
	const state = get(conversations);
	return state.items.filter((c) => c.members.includes(did));
}

/**
 * Publish an `app.bsky.graph.block` for `targetDid`, then leave every shared
 * MLS conversation.
 */
export async function blockAndLeave(targetDid: string): Promise<string[]> {
	const affected = affectedConversationsFor(targetDid);
	await createBlock(targetDid);

	const leftIds: string[] = [];
	for (const convo of affected) {
		try {
			await conversations.leaveConversation(convo.id);
			leftIds.push(convo.id);
		} catch (e) {
			console.error(`[catmos] leave ${convo.id} failed after block`, e);
		}
	}
	return leftIds;
}

/**
 * Startup reconciliation: leave any MLS conversation that contains a DID
 * the current user has blocked.
 */
export async function reconcileBlockedConversations(): Promise<number> {
	let blocked: Set<string>;
	try {
		blocked = await listOwnBlocks();
	} catch (e) {
		console.warn('[catmos] block reconciliation skipped: listOwnBlocks failed', e);
		return 0;
	}
	if (blocked.size === 0) return 0;

	const state = get(conversations);
	const toLeave = state.items.filter((c) => c.members.some((did) => blocked.has(did)));

	let leftCount = 0;
	for (const convo of toLeave) {
		try {
			await conversations.leaveConversation(convo.id);
			leftCount += 1;
		} catch (e) {
			console.warn(`[catmos] reconcile leave ${convo.id} failed`, e);
		}
	}
	if (leftCount > 0) {
		console.info(`[catmos] Reconciled: left ${leftCount} group(s) containing blocked users`);
	}
	return leftCount;
}
