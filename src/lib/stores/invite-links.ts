/**
 * Reactive store for invite-link UI state across threads and Group Settings:
 * - Solo newly-created groups with auto-minted open link hero banner (`Spec §7.1`)
 * - Joined groups currently waiting for a member's device to send MLS Welcome (`Spec §6.3`, `§7.4`)
 * - Pending admin join-request counts per conversation (`Spec §7.4`)
 * - Monotonic refresh versions triggered by `InviteLinksUpdated` / `JoinRequestsUpdated` events
 */

import { writable } from 'svelte/store';
import type { InviteLinkInfo } from '#lib/tauri.ts';

export interface AwaitingWelcomeEntry {
	conversationId: string;
	title: string;
	description?: string;
	joinedAtMs: number;
}

export interface SoloInviteBannerEntry {
	conversationId: string;
	title: string;
	link: InviteLinkInfo;
}

export interface InviteLinksUiState {
	awaitingWelcome: Record<string, AwaitingWelcomeEntry>;
	soloBanners: Record<string, SoloInviteBannerEntry>;
	pendingJoinRequestCounts: Record<string, number>;
	/** Per-conversation invalidation counter bumped on InviteLinksUpdated / JoinRequestsUpdated. */
	revisionByConvo: Record<string, number>;
}

function createInitialState(): InviteLinksUiState {
	return {
		awaitingWelcome: {},
		soloBanners: {},
		pendingJoinRequestCounts: {},
		revisionByConvo: {}
	};
}

function createInviteLinksStore() {
	const { subscribe, set, update } = writable<InviteLinksUiState>(createInitialState());

	return {
		subscribe,
		markAwaitingWelcome(conversationId: string, title: string, description?: string) {
			update((s) => ({
				...s,
				awaitingWelcome: {
					...s.awaitingWelcome,
					[conversationId]: {
						conversationId,
						title: title.trim() || 'Encrypted Group',
						description,
						joinedAtMs: Date.now()
					}
				}
			}));
		},
		clearAwaitingWelcome(conversationId: string) {
			update((s) => {
				if (!(conversationId in s.awaitingWelcome)) return s;
				const next = { ...s.awaitingWelcome };
				delete next[conversationId];
				return { ...s, awaitingWelcome: next };
			});
		},
		setSoloBanner(conversationId: string, title: string, link: InviteLinkInfo) {
			update((s) => ({
				...s,
				soloBanners: {
					...s.soloBanners,
					[conversationId]: { conversationId, title, link }
				}
			}));
		},
		reconcileSoloBanner(conversationId: string, link: InviteLinkInfo | null) {
			update((s) => {
				const banner = s.soloBanners[conversationId];
				if (!banner || banner.link.inviteUrl === link?.inviteUrl) return s;
				const next = { ...s.soloBanners };
				if (link?.inviteUrl) {
					next[conversationId] = { ...banner, link };
				} else {
					delete next[conversationId];
				}
				return { ...s, soloBanners: next };
			});
		},
		dismissSoloBanner(conversationId: string) {
			update((s) => {
				if (!(conversationId in s.soloBanners)) return s;
				const next = { ...s.soloBanners };
				delete next[conversationId];
				return { ...s, soloBanners: next };
			});
		},
		setPendingJoinRequestCount(conversationId: string, count: number) {
			const normalized = Math.max(0, Math.trunc(count));
			update((s) => {
				if ((s.pendingJoinRequestCounts[conversationId] ?? 0) === normalized) return s;
				return {
					...s,
					pendingJoinRequestCounts: {
						...s.pendingJoinRequestCounts,
						[conversationId]: normalized
					}
				};
			});
		},
		bumpConversationRevision(conversationId: string) {
			update((s) => ({
				...s,
				revisionByConvo: {
					...s.revisionByConvo,
					[conversationId]: (s.revisionByConvo[conversationId] ?? 0) + 1
				}
			}));
		},
		reset() {
			set(createInitialState());
		}
	};
}

export const inviteLinksUi = createInviteLinksStore();
