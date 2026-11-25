/**
 * Layer 3 MLS quarantine store.
 *
 * Tracks quarantine state per conversation, sourced from:
 *  - `mls://quarantined` events (live transitions)
 *  - `mls://quarantine-cleared` events
 *  - `getQuarantineState()` pull on conversation select / app load
 */
import { writable } from 'svelte/store';
import type {
	QuarantineState,
	QuarantineEnteredEvent,
	QuarantineClearedEvent
} from '$lib/wasm';
import { getQuarantineState as fetchQuarantineState } from '$lib/wasm';

export type QuarantineMap = Record<string, QuarantineState>;

function createQuarantineStore() {
	const { subscribe, update, set } = writable<QuarantineMap>({});
	let resetEpoch = 0;

	return {
		subscribe,

		/** Apply a `mls://quarantined` event payload. */
		applyEnteredEvent(event: QuarantineEnteredEvent) {
			update((map) => ({
				...map,
				[event.convoId]: {
					reasonTag: event.reasonTag,
					sinceMs: Date.now(),
					suspectedDids: event.suspectedDids
				}
			}));
		},

		/** Apply a `mls://quarantine-cleared` event payload. */
		applyClearedEvent(event: QuarantineClearedEvent) {
			update((map) => {
				if (!(event.convoId in map)) return map;
				const next = { ...map };
				delete next[event.convoId];
				return next;
			});
		},

		/** Pull-based seed for a conversation's quarantine state. Idempotent. */
		async refresh(conversationId: string) {
			const epoch = resetEpoch;
			try {
				const state = await fetchQuarantineState(conversationId);
				if (epoch !== resetEpoch) return;
				update((map) => {
					const next = { ...map };
					if (state) {
						next[conversationId] = state;
					} else {
						delete next[conversationId];
					}
					return next;
				});
			} catch (err) {
				console.warn('[quarantine] refresh failed:', err);
			}
		},

		/** Wipe the entire store on logout. */
		reset() {
			resetEpoch += 1;
			set({});
		}
	};
}

export const quarantine = createQuarantineStore();

/** Pure helper returning whether a conversation is currently quarantined. */
export function isQuarantined(map: QuarantineMap, conversationId: string | null): boolean {
	if (!conversationId) return false;
	return conversationId in map;
}

/** Friendlier copy for each `QuarantineReasonTag`, used in the banner and inspector. */
export function quarantineReasonCopy(reasonTag: string): string {
	switch (reasonTag) {
		case 'peer_bad_commit':
			return 'A participant repeatedly sent invalid commits.';
		case 'multi_peer_bad_commits':
			return 'Multiple participants sent invalid commits.';
		case 'repeated_framing_failures':
			return 'Recent messages could not be decoded. A participant may be using an outdated or buggy client.';
		default:
			return 'A participant may be sending invalid messages.';
	}
}
