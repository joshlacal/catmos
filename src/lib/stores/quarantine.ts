/**
 * Layer 3 MLS quarantine store.
 *
 * Tracks quarantine state per conversation, sourced from:
 *  - `mls://quarantined` Tauri events (live transitions)
 *  - `mls://quarantine-cleared` Tauri events
 *  - `getQuarantineState()` pull on conversation select / app load
 *    (covers restart with a pre-existing quarantined row, where no event
 *    fires because the state was set in a prior process)
 *
 * Consumers: the `+page.svelte` conversation view (banner + composer gate)
 * and the member info panel (paused-since / suspected DIDs surface).
 */
import { writable, derived } from 'svelte/store';
import type {
	ProfileView,
	QuarantineState,
	QuarantineEnteredEvent,
	QuarantineClearedEvent
} from '#lib/tauri.ts';
import { stripDidFragment } from '#lib/did.ts';
import { resolveProfileName } from '#lib/stores/profiles.ts';
import { getQuarantineState as fetchQuarantineState } from '#lib/wasm.ts';

type QuarantineMap = Record<string, QuarantineState>;

function createQuarantineStore() {
	const { subscribe, update, set } = writable<QuarantineMap>({});

	return {
		subscribe,
		/** Apply a `mls://quarantined` event payload. */
		applyEnteredEvent(event: QuarantineEnteredEvent) {
			update((map) => ({
				...map,
				[event.convoId]: {
					reasonTag: event.reasonTag,
					// Server doesn't send `since_ms` on the event payload (it's
					// only on the persisted state snapshot); use the time we
					// observed the event so the UI has something to render.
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
		/**
		 * Pull-based seed for a conversation's quarantine state. Idempotent.
		 * Call on conversation select (or on app load for the active convo).
		 */
		async refresh(conversationId: string) {
			try {
				const state = await fetchQuarantineState(conversationId);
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
		/** Wipe the entire store, e.g. on logout. */
		reset() {
			set({});
		}
	};
}

export const quarantine = createQuarantineStore();

/**
 * Derived helper: quarantine state for a single conversation, or `null`.
 * Consumers should call this with `derived` themselves when they need
 * reactivity tied to a specific conversation id; this is just a pure helper.
 */
export function isQuarantined(map: QuarantineMap, conversationId: string | null): boolean {
	if (!conversationId) return false;
	return conversationId in map;
}

/** Plain-language explanation for each `QuarantineReasonTag`, used in the banner and info panel. */
export function quarantineReasonCopy(reasonTag: string): string {
	switch (reasonTag) {
		case 'peer_bad_commit':
			return 'A device in this chat sent messages that could not be verified.';
		case 'multi_peer_bad_commits':
			return 'Multiple devices in this chat sent messages that could not be verified.';
		case 'repeated_framing_failures':
			return 'Recent messages could not be read properly, likely due to a temporary app issue.';
		default:
			return 'Recent messages in this chat could not be verified.';
	}
}

export interface QuarantineParticipant {
	key: string;
	name: string;
	handle: string | null;
}

/**
 * Resolves suspected device DIDs into deduplicated participant display names and handles
 * for plain-language display outside technical diagnostics.
 */
export function resolveQuarantineParticipants(
	cache: Map<string, ProfileView>,
	suspectedDids: string[]
): QuarantineParticipant[] {
	const seen = new Set<string>();
	const participants: QuarantineParticipant[] = [];
	for (const rawDid of suspectedDids) {
		const bareDid = stripDidFragment(rawDid) || rawDid;
		if (!bareDid || seen.has(bareDid)) continue;
		seen.add(bareDid);
		const profile = cache.get(bareDid);
		const name = resolveProfileName(cache, bareDid);
		const rawHandle = profile?.handle?.trim();
		const formattedHandle =
			rawHandle && !rawHandle.startsWith('did:')
				? rawHandle.startsWith('@')
					? rawHandle
					: `@${rawHandle}`
				: null;
		participants.push({
			key: bareDid,
			name,
			handle: formattedHandle && formattedHandle !== name ? formattedHandle : null
		});
	}
	return participants;
}

/** Builds a plain-text diagnostics block for support or bug reports. */
export function buildQuarantineDiagnosticsText(
	conversationId: string,
	state: QuarantineState
): string {
	const pausedAt = Number.isFinite(state.sinceMs) ? new Date(state.sinceMs).toISOString() : 'unknown';
	const devices = state.suspectedDids.length > 0 ? state.suspectedDids.join(', ') : 'none';
	return [
		`Conversation ID: ${conversationId}`,
		`Diagnostic tag: ${state.reasonTag}`,
		`Paused since: ${pausedAt}`,
		`Device IDs: ${devices}`
	].join('\n');
}
