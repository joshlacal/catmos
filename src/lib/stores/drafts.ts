import { writable } from 'svelte/store';
import { stripDidFragment } from '#lib/did.ts';
import { decryptAccountDraftsJson, encryptAccountDraftsJson } from '#lib/webcrypto-keystore.ts';

const STORAGE_PREFIX = 'catmos-drafts';
const DEBOUNCE_MS = 500;

function getStorage(): Storage | null {
	if (typeof window === 'undefined') return null;
	if (typeof (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ !== 'undefined') {
		return window.localStorage;
	}
	return window.sessionStorage;
}

function getAllStorages(): Storage[] {
	const found = new Set<Storage>();
	if (typeof window !== 'undefined') {
		try {
			if (window.localStorage) found.add(window.localStorage);
		} catch {
			// Ignore unavailable storage
		}
		try {
			if (window.sessionStorage) found.add(window.sessionStorage);
		} catch {
			// Ignore unavailable storage
		}
	}
	if (typeof localStorage !== 'undefined') found.add(localStorage);
	if (typeof sessionStorage !== 'undefined') found.add(sessionStorage);
	return Array.from(found);
}

function keyForDid(did: string | null): string {
	const bare = stripDidFragment(did);
	return bare ? `${STORAGE_PREFIX}:${bare}` : STORAGE_PREFIX;
}

function cloneMap(src: Map<string, string>): Map<string, string> {
	return new Map(src);
}

async function persistDraftsEncrypted(
	bareDid: string,
	storageKey: string,
	snapshot: [string, string][]
): Promise<void> {
	const storage = getStorage();
	if (!storage || !bareDid) return;
	try {
		if (snapshot.length === 0) {
			storage.removeItem(storageKey);
			return;
		}
		const encrypted = await encryptAccountDraftsJson(bareDid, JSON.stringify(snapshot));
		storage.setItem(storageKey, encrypted);
	} catch {
		// Storage or WebCrypto unavailable
	}
}

async function loadDraftsEncrypted(
	bareDid: string,
	storageKey: string
): Promise<{ entries: [string, string][]; wasLegacyPlaintext: boolean }> {
	const storage = getStorage();
	if (!storage || !bareDid) return { entries: [], wasLegacyPlaintext: false };
	const raw = storage.getItem(storageKey);
	if (!raw) return { entries: [], wasLegacyPlaintext: false };
	try {
		const decrypted = await decryptAccountDraftsJson(bareDid, raw);
		const parsed = JSON.parse(decrypted);
		if (Array.isArray(parsed)) {
			return {
				entries: parsed.filter(
					(pair): pair is [string, string] =>
						Array.isArray(pair) && typeof pair[0] === 'string' && typeof pair[1] === 'string'
				),
				wasLegacyPlaintext: false
			};
		}
	} catch {
		// Check for pre-upgrade legacy plaintext JSON array and migrate/remove it immediately.
		try {
			const legacy = JSON.parse(raw);
			if (Array.isArray(legacy)) {
				return {
					entries: legacy.filter(
						(pair): pair is [string, string] =>
							Array.isArray(pair) && typeof pair[0] === 'string' && typeof pair[1] === 'string'
					),
					wasLegacyPlaintext: true
				};
			}
		} catch {
			// Corrupt or key-rotated ciphertext
		}
		try {
			storage.removeItem(storageKey);
		} catch {
			// Ignore storage removal errors
		}
	}
	return { entries: [], wasLegacyPlaintext: false };
}

function createDraftsStore() {
	let activeBareDid: string | null = null;
	let activeKey = STORAGE_PREFIX;
	let scopeGeneration = 0;
	let map = new Map<string, string>();
	const sessionCacheByDid = new Map<string, Map<string, string>>();
	const { subscribe, set } = writable<Map<string, string>>(new Map());
	const debounceTimers = new Map<string, ReturnType<typeof setTimeout>>();
	const inFlightLoads = new Set<Promise<void>>();
	const inFlightWrites = new Set<Promise<void>>();

	function clearTimers() {
		for (const timer of debounceTimers.values()) clearTimeout(timer);
		debounceTimers.clear();
	}

	function notify() {
		set(cloneMap(map));
	}

	function enqueuePersist(
		bareDid: string | null,
		storageKey: string,
		currentMap: Map<string, string>
	) {
		if (!bareDid) return;
		const snapshot = Array.from(currentMap.entries());
		const task = persistDraftsEncrypted(bareDid, storageKey, snapshot).finally(() => {
			inFlightWrites.delete(task);
		});
		inFlightWrites.add(task);
	}

	return {
		subscribe,
		setActiveDid(did: string | null) {
			const bare = stripDidFragment(did) || null;
			const nextKey = keyForDid(bare);
			if (nextKey === activeKey && bare === activeBareDid) return;
			clearTimers();
			scopeGeneration += 1;
			const gen = scopeGeneration;
			activeBareDid = bare;
			activeKey = nextKey;
			if (!bare) {
				map = new Map();
				notify();
				return;
			}
			const cached = sessionCacheByDid.get(bare);
			map = cached ? cloneMap(cached) : new Map();
			notify();

			const loadTask = loadDraftsEncrypted(bare, nextKey)
				.then(({ entries, wasLegacyPlaintext }) => {
					if (scopeGeneration !== gen || activeBareDid !== bare) return;
					let changed = false;
					for (const [convoId, draftText] of entries) {
						if (!map.has(convoId) && draftText.trim()) {
							map.set(convoId, draftText);
							changed = true;
						}
					}
					sessionCacheByDid.set(bare, cloneMap(map));
					if (wasLegacyPlaintext) {
						enqueuePersist(bare, nextKey, map);
					}
					if (changed) notify();
				})
				.finally(() => {
					inFlightLoads.delete(loadTask);
				});
			inFlightLoads.add(loadTask);
		},
		setDraft(convoId: string, text: string): void {
			if (text.trim()) {
				map.set(convoId, text);
			} else {
				map.delete(convoId);
			}
			if (activeBareDid) {
				sessionCacheByDid.set(activeBareDid, cloneMap(map));
			}
			notify();

			const existing = debounceTimers.get(convoId);
			if (existing) clearTimeout(existing);

			const targetBareDid = activeBareDid;
			const targetKey = activeKey;
			if (!targetBareDid) return;

			const timer = setTimeout(() => {
				debounceTimers.delete(convoId);
				if (targetKey === activeKey && targetBareDid === activeBareDid) {
					enqueuePersist(targetBareDid, targetKey, map);
				}
			}, DEBOUNCE_MS);
			debounceTimers.set(convoId, timer);
		},
		getDraft(convoId: string): string {
			return map.get(convoId) ?? '';
		},
		clearDraft(convoId: string): void {
			const existing = debounceTimers.get(convoId);
			if (existing) {
				clearTimeout(existing);
				debounceTimers.delete(convoId);
			}
			map.delete(convoId);
			if (activeBareDid) {
				sessionCacheByDid.set(activeBareDid, cloneMap(map));
				enqueuePersist(activeBareDid, activeKey, map);
			}
			notify();
		},
		hasDraft(convoId: string): boolean {
			return map.has(convoId) && (map.get(convoId)?.trim().length ?? 0) > 0;
		},
		/** Purge durable and in-memory drafts for `did` (and anonymous key) across storages. */
		purgeAccount(did?: string | null): void {
			const bare = stripDidFragment(did ?? activeBareDid) || null;
			const targetKey = keyForDid(bare);
			clearTimers();
			if (bare) {
				sessionCacheByDid.delete(bare);
			}
			for (const storage of getAllStorages()) {
				try {
					storage.removeItem(targetKey);
					storage.removeItem(STORAGE_PREFIX);
				} catch {
					// Ignore storage removal errors
				}
			}
			if (!did || bare === activeBareDid) {
				scopeGeneration += 1;
				activeBareDid = null;
				activeKey = STORAGE_PREFIX;
				map = new Map();
				notify();
			}
		},
		async flushPending(): Promise<void> {
			if (debounceTimers.size > 0 && activeBareDid) {
				clearTimers();
				enqueuePersist(activeBareDid, activeKey, map);
			}
			while (inFlightLoads.size > 0 || inFlightWrites.size > 0) {
				await Promise.all([...Array.from(inFlightLoads), ...Array.from(inFlightWrites)]);
			}
		},
		async flushPendingForTests(): Promise<void> {
			await this.flushPending();
		},
		reset(): void {
			clearTimers();
			scopeGeneration += 1;
			activeBareDid = null;
			activeKey = STORAGE_PREFIX;
			sessionCacheByDid.clear();
			map = new Map();
			for (const storage of getAllStorages()) {
				try {
					storage.removeItem(STORAGE_PREFIX);
				} catch {
					// Ignore storage removal errors
				}
			}
			notify();
		}
	};
}

export const drafts = createDraftsStore();
