import { writable, get } from 'svelte/store';
import type { ProfileView } from '$lib/wasm';
import * as api from '$lib/wasm';

export interface ProfilesStore {
	cache: Map<string, ProfileView>;
	pending: Set<string>;
}

/** Compact fallback display string for a raw DID when no profile or handle is available. */
export function shortDid(did: string): string {
	if (!did) return 'Unknown user';
	if (did.length <= 24) return did;
	return `${did.slice(0, 14)}...${did.slice(-6)}`;
}

/**
 * Resolve a human-readable primary label for a DID from the profile cache.
 * Prefers displayName, then `@handle` (ignoring raw DID placeholders), then shortDid.
 */
export function resolveProfileName(cache: Map<string, ProfileView>, did: string): string {
	const profile = cache.get(did);
	const displayName = profile?.displayName?.trim();
	if (displayName) return displayName;
	const handle = profile?.handle?.trim();
	if (handle && !handle.startsWith('did:')) {
		return handle.startsWith('@') ? handle : `@${handle}`;
	}
	return shortDid(did);
}

function createProfilesStore() {
	const { subscribe, set, update } = writable<ProfilesStore>({
		cache: new Map(),
		pending: new Set()
	});

	let batchTimeout: ReturnType<typeof setTimeout> | null = null;
	let batchDids: Set<string> = new Set();
	let resetEpoch = 0;

	async function flushBatch() {
		batchTimeout = null;
		const dids = Array.from(batchDids);
		batchDids = new Set();
		if (dids.length === 0) return;
		const epoch = resetEpoch;

		try {
			const fetched = await api.getProfiles(dids);
			if (epoch !== resetEpoch) return;
			update((s) => {
				const cache = new Map(s.cache);
				const pending = new Set(s.pending);
				for (const p of fetched) {
					cache.set(p.did, p);
					pending.delete(p.did);
				}
				// Mark any DIDs not returned as resolved so we avoid tight retry loops
				for (const did of dids) {
					pending.delete(did);
					if (!cache.has(did)) {
						cache.set(did, { did, handle: did, displayName: undefined, avatar: undefined });
					}
				}
				return { cache, pending };
			});
		} catch (e) {
			if (epoch !== resetEpoch) return;
			console.error('Failed to fetch profiles:', e);
			update((s) => {
				const pending = new Set(s.pending);
				for (const did of dids) {
					pending.delete(did);
				}
				return { ...s, pending };
			});
		}
	}

	return {
		subscribe,

		resolveProfiles(dids: string[]) {
			const store = get({ subscribe });
			const needed = dids.filter((d) => d && !store.cache.has(d) && !store.pending.has(d));
			if (needed.length === 0) return;

			update((s) => {
				const pending = new Set(s.pending);
				for (const did of needed) {
					pending.add(did);
					batchDids.add(did);
				}
				return { ...s, pending };
			});

			// Batch: wait 50ms to collect more DIDs before fetching
			if (batchTimeout) clearTimeout(batchTimeout);
			batchTimeout = setTimeout(flushBatch, 50);
		},

		getProfile(did: string): ProfileView | undefined {
			const store = get({ subscribe });
			return store.cache.get(did);
		},

		/** Manually set a profile (for example, for the current user after login). */
		setProfile(profile: ProfileView) {
			update((s) => {
				const cache = new Map(s.cache);
				cache.set(profile.did, profile);
				return { ...s, cache };
			});
		},

		/** Clear cached and pending profiles on logout. */
		reset() {
			resetEpoch += 1;
			if (batchTimeout) {
				clearTimeout(batchTimeout);
				batchTimeout = null;
			}
			batchDids.clear();
			set({ cache: new Map(), pending: new Set() });
		}
	};
}

export const profiles = createProfilesStore();
