import { writable } from 'svelte/store';

const STORAGE_KEY_PREFIX = 'catmos-drafts:';
const DEBOUNCE_MS = 500;

function isTauriRuntime(): boolean {
	return (
		typeof window !== 'undefined' &&
		typeof (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ !== 'undefined'
	);
}

function getStorage(): Storage | null {
	if (typeof window === 'undefined') return null;
	// Tauri desktop -> localStorage (persists across restarts)
	// Browser -> sessionStorage (clears on tab close)
	return isTauriRuntime() ? window.localStorage ?? null : window.sessionStorage ?? null;
}

function storageKeyForDid(did: string): string {
	return `${STORAGE_KEY_PREFIX}${did}`;
}

function loadDrafts(did: string | null): Map<string, string> {
	if (!did) return new Map();
	const storage = getStorage();
	if (!storage) return new Map();
	try {
		const raw = storage.getItem(storageKeyForDid(did));
		if (!raw) return new Map();
		const parsed = JSON.parse(raw);
		if (!Array.isArray(parsed)) return new Map();
		const entries: [string, string][] = parsed.filter(
			(entry): entry is [string, string] =>
				Array.isArray(entry) &&
				entry.length === 2 &&
				typeof entry[0] === 'string' &&
				typeof entry[1] === 'string'
		);
		return new Map(entries);
	} catch {
		return new Map();
	}
}

function persistDrafts(did: string | null, draftsMap: Map<string, string>): void {
	if (!did) return;
	const storage = getStorage();
	if (!storage) return;
	try {
		const entries = Array.from(draftsMap.entries());
		if (entries.length === 0) {
			storage.removeItem(storageKeyForDid(did));
		} else {
			storage.setItem(storageKeyForDid(did), JSON.stringify(entries));
		}
	} catch {
		// Storage full or unavailable
	}
}

function createDraftsStore() {
	let activeDid: string | null = null;
	let map = new Map<string, string>();
	const { subscribe, set } = writable<Map<string, string>>(new Map());

	let persistTimer: ReturnType<typeof setTimeout> | null = null;

	function notify() {
		set(new Map(map));
	}

	function flushPersist() {
		if (persistTimer !== null) {
			clearTimeout(persistTimer);
			persistTimer = null;
		}
		persistDrafts(activeDid, map);
	}

	function schedulePersist() {
		if (persistTimer !== null) {
			clearTimeout(persistTimer);
		}
		persistTimer = setTimeout(() => {
			persistTimer = null;
			persistDrafts(activeDid, map);
		}, DEBOUNCE_MS);
	}

	return {
		subscribe,

		/** Scope drafts to the signed-in account DID. */
		setActiveDid(did: string | null): void {
			const normalized = did?.trim() || null;
			if (normalized === activeDid) return;
			// Flush any pending writes for the outgoing account first.
			flushPersist();
			activeDid = normalized;
			map = loadDrafts(activeDid);
			notify();
		},

		/**
		 * Immediately update the in-memory draft map so fast conversation switches
		 * never lose text typed within the debounce window, while debouncing storage I/O.
		 */
		setDraft(convoId: string, text: string): void {
			if (text.trim()) {
				map.set(convoId, text);
			} else {
				map.delete(convoId);
			}
			notify();
			schedulePersist();
		},

		getDraft(convoId: string): string {
			return map.get(convoId) ?? '';
		},

		clearDraft(convoId: string): void {
			map.delete(convoId);
			notify();
			flushPersist();
		},

		hasDraft(convoId: string): boolean {
			return map.has(convoId) && (map.get(convoId)?.trim().length ?? 0) > 0;
		},

		/** Clear in-memory drafts and session storage on logout. */
		reset(): void {
			if (persistTimer !== null) {
				clearTimeout(persistTimer);
				persistTimer = null;
			}
			if (activeDid && !isTauriRuntime()) {
				const storage = getStorage();
				try {
					storage?.removeItem(storageKeyForDid(activeDid));
				} catch {
					// Ignore storage errors on teardown
				}
			}
			activeDid = null;
			map = new Map();
			notify();
		}
	};
}

export const drafts = createDraftsStore();
