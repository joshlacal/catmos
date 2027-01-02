import { writable, derived, get } from 'svelte/store';
import type { Conversation } from '#lib/tauri.ts';
import { dedupeAccountDids, isSameAccountDid, stripDidFragment } from '#lib/did.ts';
import { controlPayloadPreview } from '#lib/chat-payload.ts';
import * as api from '#lib/wasm.ts';
import { createBlock, deleteBlock, listOwnBlocks } from '#lib/wasm.ts';
import { getBlockCacheActiveDid, getBlockCacheSessionGeneration } from '#lib/block-cache.ts';
import { userFacingError } from '#lib/scope-refusal.ts';
import { inviteLinksUi } from './invite-links.ts';
import { preferences } from './preferences.ts';

export interface ConversationsStore {
	items: Conversation[];
	selectedId: string | null;
	loading: boolean;
	error: string | null;
}

export interface MessageActivityUpdate {
	text: string;
	timestamp: string;
	isOwn: boolean;
	isSelected?: boolean;
	isSilent?: boolean;
}

/**
 * Unwrap structured JSON message content (reply envelopes or embeds) into a
 * single-line preview string so raw JSON never leaks into sidebars or search.
 */
export function extractMessagePreview(content: string | undefined | null): string {
	if (!content) return '';
	const trimmed = content.trim();
	if (!trimmed) return '';
	if (trimmed.startsWith('{') && trimmed.endsWith('}')) {
		try {
			const parsed = JSON.parse(trimmed) as Record<string, unknown>;
			if (typeof parsed.text === 'string' && parsed.text.trim()) {
				return parsed.text.trim();
			}
			if (typeof parsed.content === 'string' && parsed.content.trim()) {
				return parsed.content.trim();
			}
			const control = controlPayloadPreview(trimmed);
			if (control !== undefined) return control ?? '';
			const embed = parsed.embed as { type?: string } | undefined;
			if (embed && typeof embed.type === 'string') {
				switch (embed.type) {
					case 'image':
						return 'Photo';
					case 'audio':
						return 'Voice message';
					case 'gif':
						return 'GIF';
					case 'post':
						return 'Shared post';
					case 'link':
						return 'Shared link';
				}
			}
		} catch {
			// Fall through to raw string
		}
	}
	return trimmed;
}

const timestampCache = new Map<string, number>();

export function parseConversationTimeMs(iso?: string): number {
	if (!iso) return 0;
	const cached = timestampCache.get(iso);
	if (cached !== undefined) return cached;
	const ms = Date.parse(iso);
	const safe = Number.isFinite(ms) ? ms : 0;
	if (timestampCache.size >= 4096) timestampCache.clear();
	timestampCache.set(iso, safe);
	return safe;
}

function sortByRecent(items: Conversation[]): Conversation[] {
	if (items.length <= 1) return [...items];
	return [...items].sort(
		(a, b) => parseConversationTimeMs(b.lastMessageAt) - parseConversationTimeMs(a.lastMessageAt)
	);
}

/**
 * Insert or reposition a single updated conversation into an already recency-sorted list
 * in O(N) without re-sorting the whole array.
 */
function insertSortedByRecent(
	items: Conversation[],
	removeIndex: number,
	updatedItem: Conversation
): Conversation[] {
	const nextTime = parseConversationTimeMs(updatedItem.lastMessageAt);
	const result: Conversation[] = new Array(items.length);
	let inserted = false;
	let writeIdx = 0;

	for (let i = 0; i < items.length; i += 1) {
		if (i === removeIndex) continue;
		const existing = items[i];
		if (!inserted && nextTime >= parseConversationTimeMs(existing.lastMessageAt)) {
			result[writeIdx++] = updatedItem;
			inserted = true;
		}
		result[writeIdx++] = existing;
	}
	if (!inserted) {
		result[writeIdx] = updatedItem;
	}
	return result;
}

function createConversationsStore() {
	const { subscribe, set, update } = writable<ConversationsStore>({
		items: [],
		selectedId: null,
		loading: false,
		error: null
	});

	let loadRevision = 0;
	let backgroundSyncRevision = 0;
	let requestRevision = 0;
	let discoveryRevision = 0;

	// A consent refresh can finish between a list's local request and room reads.
	// Reapply it only to overlapping reads, then discard the snapshot.
	type PendingList = { requests?: Awaited<ReturnType<typeof api.listDirectRequests>> };
	const pendingLists = new Set<PendingList>();
	async function readList(sync: boolean, apply: (items: Conversation[]) => void) {
		const pending: PendingList = {};
		pendingLists.add(pending);
		try {
			const items = await api.getConversations(sync);
			apply(pending.requests ? api.projectDirectRequests(items, pending.requests) : items);
		} finally {
			pendingLists.delete(pending);
		}
	}

	let currentState: ConversationsStore = {
		items: [],
		selectedId: null,
		loading: false,
		error: null
	};
	subscribe((s) => {
		currentState = s;
	});

	function normalizeConversations(raw: Conversation[]): Conversation[] {
		const seen = new Set<string>();
		const items: Conversation[] = raw
			.filter((c) => {
				if (seen.has(c.id)) return false;
				seen.add(c.id);
				return true;
			})
			.map((c) => ({
				...c,
				lastMessage: c.lastMessage ? extractMessagePreview(c.lastMessage) : c.lastMessage
			}));
		const awaitingMap = get(inviteLinksUi).awaitingWelcome;
		for (const item of items) {
			if (!item.awaitingLeaf && item.id in awaitingMap) {
				inviteLinksUi.clearAwaitingWelcome(item.id);
			}
		}
		for (const entry of Object.values(get(inviteLinksUi).awaitingWelcome)) {
			if (!seen.has(entry.conversationId)) {
				seen.add(entry.conversationId);
				items.unshift({
					id: entry.conversationId,
					displayName: entry.title,
					description: entry.description,
					members: [],
					lastMessage: 'Waiting for encryption setup…',
					lastMessageAt: new Date(entry.joinedAtMs).toISOString(),
					unreadCount: 0,
					isGroup: true,
					awaitingLeaf: true
				});
			}
		}
		return sortByRecent(items);
	}

	function addDiscoveredRows(rows: Conversation[]) {
		const known = new Set(currentState.items.filter((c) => !c.awaitingLeaf).map((c) => c.id));
		const arrivals = normalizeConversations(rows).filter(
			(c) => !c.awaitingLeaf && !known.has(c.id)
		);
		if (!arrivals.length) return;
		discoveryRevision += 1;
		const added = new Set(arrivals.map((c) => c.id));
		update((s) => ({
			...s,
			items: sortByRecent([...s.items.filter((c) => !added.has(c.id)), ...arrivals])
		}));
	}

	return {
		subscribe,
		findDirectConversation(targetDid: string): string | null {
			const targetAccount = stripDidFragment(targetDid);
			if (!targetAccount) return null;
			const match = currentState.items.find((c) => {
				if (c.isGroup) return false;
				const accountMembers = dedupeAccountDids(c.members);
				return accountMembers.length === 2 && accountMembers.includes(targetAccount);
			});
			return match?.id ?? null;
		},
		async load(
			options: boolean | { forceSync?: boolean; backgroundSync?: boolean; sync?: boolean } = {}
		) {
			const forceSync =
				typeof options === 'boolean' ? options : (options.forceSync ?? options.sync === true);
			const backgroundSync =
				typeof options === 'boolean'
					? false
					: options.sync === false
						? false
						: (options.backgroundSync ?? true);
			const revision = ++loadRevision;
			const bgRevision = ++backgroundSyncRevision;
			const currentList = () => revision === loadRevision && bgRevision === backgroundSyncRevision;
			const beforeLoad = discoveryRevision;
			update((s) => ({ ...s, loading: true, error: null }));
			try {
				await readList(forceSync, (raw) => {
					if (revision !== loadRevision) return;
					if (!currentList() || beforeLoad !== discoveryRevision) {
						update((s) => ({ ...s, loading: false }));
						return;
					}
					const items = normalizeConversations(raw);
					update((s) => ({ ...s, items, loading: false, error: null }));
				});

				if (revision !== loadRevision || forceSync || !backgroundSync || api.isTauri) return;
				// A fresh background pass can update rooms discovered during the local read.
				const beforeSync = discoveryRevision;
				void readList(true, (raw) => {
					if (!currentList() || beforeSync !== discoveryRevision) return;
					const items = normalizeConversations(raw);
					update((s) => ({ ...s, items, error: null }));
				}).catch((err) => {
					if (!currentList() || beforeSync !== discoveryRevision) return;
					console.warn('[catmos] Background conversation sync failed:', err);
				});
			} catch (err) {
				if (revision !== loadRevision) return;
				// Tauri rejects with a bare string; a scope refusal must not show its scope list.
				const message = userFacingError(err, 'Unable to load conversations.');
				update((s) => ({ ...s, loading: false, error: message }));
			}
		},
		async refreshDirectRequests() {
			const revision = ++requestRevision;
			const accountRevision = loadRevision;
			const rows = await api.listDirectRequests();
			if (revision !== requestRevision || accountRevision !== loadRevision) return;
			for (const pending of pendingLists) pending.requests = rows;
			update((s) => ({ ...s, items: api.projectDirectRequests(s.items, rows) }));
		},
		// A ticket or live event can commit a new room after the initial list returned.
		// Read the worker's visible rows only. Never create a room from an event hint.
		createLocalDiscovery(isCurrent: () => boolean) {
			let busy = false;
			let pending: number | undefined;
			return (id?: string) => {
				if (!isCurrent()) return false;
				if (id && currentState.items.some((c) => c.id === id && !c.awaitingLeaf)) return false;
				pending = backgroundSyncRevision;
				if (busy) return true;
				busy = true;
				queueMicrotask(async () => {
					try {
						while (pending !== undefined && isCurrent()) {
							const revision = pending;
							pending = undefined;
							if (revision !== backgroundSyncRevision) continue;
							try {
								await readList(false, (rows) => {
									if (!isCurrent() || revision !== backgroundSyncRevision) return;
									addDiscoveredRows(rows);
								});
							} catch {
								console.warn('[catmos] Local conversation discovery failed');
							}
						}
					} finally {
						busy = false;
					}
				});
				return true;
			};
		},
		select(id: string | null) {
			update((s) => ({ ...s, selectedId: id }));
		},
		setItems(items: Conversation[], selectedId?: string | null) {
			backgroundSyncRevision += 1;
			update((s) => ({
				...s,
				items: sortByRecent(items),
				selectedId: selectedId === undefined ? s.selectedId : selectedId,
				loading: false,
				error: null
			}));
		},
		async createGroup(name: string, memberDids: string[], description?: string) {
			backgroundSyncRevision += 1;
			const conversation = await api.createGroup(name, memberDids, description);
			update((s) => ({
				...s,
				items: s.items.some((c) => c.id === conversation.id) ? s.items : [conversation, ...s.items],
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
		upsertAwaitingConversation(conversationId: string, title: string, description?: string) {
			inviteLinksUi.markAwaitingWelcome(conversationId, title, description);
			update((s) => {
				const exists = s.items.some((c) => c.id === conversationId);
				if (exists) {
					return { ...s, selectedId: conversationId };
				}
				const placeholder: Conversation = {
					id: conversationId,
					displayName: title.trim() || 'Encrypted Group',
					description,
					members: [],
					lastMessage: 'Waiting for encryption setup…',
					lastMessageAt: new Date().toISOString(),
					unreadCount: 0,
					isGroup: true,
					awaitingLeaf: true
				};
				return {
					...s,
					items: [placeholder, ...s.items],
					selectedId: conversationId
				};
			});
		},
		applyMessageActivity(conversationId: string, activity: MessageActivityUpdate) {
			const preview = extractMessagePreview(activity.text);
			const isSilent = activity.isSilent === true || controlPayloadPreview(activity.text) === null;
			update((s) => {
				const idx = s.items.findIndex((c) => c.id === conversationId);
				if (idx < 0) return s;
				const current = s.items[idx];
				const isSelected = activity.isSelected ?? s.selectedId === conversationId;
				const nextUnread =
					activity.isOwn || isSelected
						? 0
						: isSilent
							? (current.unreadCount ?? 0)
							: (current.unreadCount ?? 0) + 1;
				const updatedItem: Conversation = {
					...current,
					lastMessage: preview || current.lastMessage,
					lastMessageAt: activity.timestamp || current.lastMessageAt,
					unreadCount: nextUnread
				};
				return { ...s, items: insertSortedByRecent(s.items, idx, updatedItem) };
			});
		},
		markConversationRead(conversationId: string) {
			if (!currentState.items.find((room) => room.id === conversationId)?.unreadCount) return;
			update((s) => ({
				...s,
				items: s.items.map((c) => (c.id === conversationId ? { ...c, unreadCount: 0 } : c))
			}));
		},
		async leaveConversation(id: string) {
			backgroundSyncRevision += 1;
			await api.leaveConversation(id);
			backgroundSyncRevision += 1;
			update((s) => ({
				...s,
				items: s.items.filter((c) => c.id !== id),
				selectedId: s.selectedId === id ? null : s.selectedId
			}));
		},
		reset() {
			pendingLists.clear();
			loadRevision += 1;
			backgroundSyncRevision += 1;
			reconcileGeneration += 1;
			inFlightReconcile = null;
			set({ items: [], selectedId: null, loading: false, error: null });
		}
	};
}

export const conversations = createConversationsStore();

// A row update (including consent reconciliation) does not change which room is open.
export const selectedConversationId = derived(conversations, ($state) => $state.selectedId);

export const selectedConversation = derived(
	conversations,
	($c) => $c.items.find((item) => item.id === $c.selectedId) ?? null
);

/**
 * Sum unread message counts across all unmuted conversations.
 */
export function computeUnmutedUnreadCount(
	items: readonly Pick<Conversation, 'id' | 'unreadCount'>[],
	mutedIds: readonly string[] | ReadonlySet<string>
): number {
	const mutedSet = mutedIds instanceof Set ? mutedIds : new Set(mutedIds);
	let total = 0;
	for (const item of items) {
		if (mutedSet.has(item.id)) continue;
		const count = item.unreadCount ?? 0;
		if (Number.isFinite(count) && count > 0) {
			total += Math.floor(count);
		}
	}
	return total;
}

export const totalUnreadCount = derived(
	[conversations, preferences],
	([$conversations, $preferences]) =>
		computeUnmutedUnreadCount($conversations.items, $preferences.mutedIds)
);

export function affectedConversationsFor(did: string): Conversation[] {
	const state = get(conversations);
	return state.items.filter(
		(c) =>
			c.conversationKind !== 'channel' &&
			c.members.some((memberDid) => isSameAccountDid(memberDid, did))
	);
}

export async function blockAndLeave(targetDid: string): Promise<string[]> {
	const affected = affectedConversationsFor(targetDid);
	await createBlock(targetDid);

	// Sync local Bluesky block list into workspace channels (collapse locally; never leave channel).
	try {
		const updatedBlocks = await listOwnBlocks();
		updatedBlocks.add(stripDidFragment(targetDid) || targetDid.trim());
		const { workspaces } = await import('./workspaces.ts');
		await workspaces.syncLocalBlockedDids(updatedBlocks);
	} catch {
		// Best-effort local block refresh
	}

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

export async function unblockUser(targetDid: string): Promise<number> {
	const bare = stripDidFragment(targetDid) || targetDid.trim();
	if (!bare) {
		throw new Error('Invalid target DID');
	}
	const deleted = await deleteBlock(bare);
	try {
		const updatedBlocks = await listOwnBlocks();
		const { workspaces } = await import('./workspaces.ts');
		await workspaces.syncLocalBlockedDids(updatedBlocks);
	} catch {
		// Best-effort local block refresh
	}
	return deleted;
}

let reconcileGeneration = 0;
let inFlightReconcile: {
	activeDid: string;
	blockSessionGen: number;
	storeResetGen: number;
	promise: Promise<number>;
} | null = null;
const leavingConversationIds = new Set<string>();

function resolveActiveReconcileAccountDid(): string | null {
	return getBlockCacheActiveDid() ?? (stripDidFragment(api.readBrowserAuth()?.did) || null);
}

async function leaveConversationsContainingBlocked(
	blocked: Set<string>,
	isSameSession: () => boolean
): Promise<number> {
	if (!isSameSession()) return 0;

	let channelIds = new Set<string>();
	try {
		const { workspaces, workspaceConversationIds } = await import('./workspaces.ts');
		if (!isSameSession()) return 0;
		channelIds = get(workspaceConversationIds);
		// An empty list still has to reach the channel store so an unblocked sender reappears.
		await workspaces.syncLocalBlockedDids(blocked);
	} catch {
		// Best-effort local block sync
	}

	if (blocked.size === 0 || !isSameSession()) return 0;

	const state = get(conversations);
	// Spec §6.1: personal blocks auto-leave direct/group chats ONLY; workspace channels
	// collapse blocked senders' messages locally without leaving or calling getRelationships.
	const toLeave = state.items.filter(
		(c) =>
			c.conversationKind !== 'channel' &&
			!channelIds.has(c.id) &&
			c.members.some((did) => blocked.has(stripDidFragment(did)))
	);

	let leftCount = 0;
	for (const convo of toLeave) {
		if (!isSameSession()) break;
		if (leavingConversationIds.has(convo.id)) continue;
		if (!get(conversations).items.some((item) => item.id === convo.id)) continue;
		leavingConversationIds.add(convo.id);
		try {
			await conversations.leaveConversation(convo.id);
			leftCount += 1;
		} catch (e) {
			console.warn(`[catmos] reconcile leave ${convo.id} failed`, e);
		} finally {
			leavingConversationIds.delete(convo.id);
		}
	}
	if (leftCount > 0) {
		console.info(`[catmos] Reconciled: left ${leftCount} group(s) containing blocked users`);
	}
	return leftCount;
}

export async function reconcileBlockedConversations(): Promise<number> {
	const activeDid = resolveActiveReconcileAccountDid();
	if (!activeDid) return 0;

	const blockSessionGen = getBlockCacheSessionGeneration();
	const storeResetGen = reconcileGeneration;

	if (
		inFlightReconcile &&
		inFlightReconcile.activeDid === activeDid &&
		inFlightReconcile.blockSessionGen === blockSessionGen &&
		inFlightReconcile.storeResetGen === storeResetGen
	) {
		return inFlightReconcile.promise;
	}

	const isSameSession = () =>
		storeResetGen === reconcileGeneration &&
		blockSessionGen === getBlockCacheSessionGeneration() &&
		resolveActiveReconcileAccountDid() === activeDid;

	const promise = (async () => {
		let liveBlocked: Set<string>;
		try {
			// Always confirm the current account's live block list before any automatic leave
			// so a user unblocked on another device never causes an unintended group leave.
			liveBlocked = await listOwnBlocks({ forceRefresh: true });
		} catch (e) {
			console.warn('[catmos] block reconciliation skipped: live block refresh failed', e);
			return 0;
		}

		if (!isSameSession()) {
			return 0;
		}

		return leaveConversationsContainingBlocked(liveBlocked, isSameSession);
	})();

	inFlightReconcile = { activeDid, blockSessionGen, storeResetGen, promise };
	try {
		return await promise;
	} finally {
		if (inFlightReconcile?.promise === promise) {
			inFlightReconcile = null;
		}
	}
}
