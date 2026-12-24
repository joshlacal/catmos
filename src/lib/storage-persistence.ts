/**
 * Ask the browser not to evict this origin's data (OPFS database and IndexedDB keys)
 * when the device runs low on space.
 */

/** Whether the browser has agreed to keep this origin's data. */
export type StoragePersistence = 'persisted' | 'best_effort' | 'unsupported';

type PersistenceStorage = Pick<StorageManager, 'persist' | 'persisted'>;

function browserStorage(): PersistenceStorage | null {
	return typeof navigator !== 'undefined' && navigator.storage ? navigator.storage : null;
}

/** Report the current state without ever prompting the user. */
export async function readStoragePersistence(
	storage: PersistenceStorage | null = browserStorage()
): Promise<StoragePersistence> {
	if (!storage) return 'unsupported';
	try {
		return (await storage.persisted()) ? 'persisted' : 'best_effort';
	} catch {
		return 'unsupported';
	}
}

async function askForPersistence(storage: PersistenceStorage | null): Promise<StoragePersistence> {
	const current = await readStoragePersistence(storage);
	if (current !== 'best_effort' || !storage) return current;
	try {
		return (await storage.persist()) ? 'persisted' : 'best_effort';
	} catch {
		return 'unsupported';
	}
}

let pendingRequest: Promise<StoragePersistence> | null = null;

/** Ask at most once per page load: Firefox can show a permission prompt. */
export function requestStoragePersistence(
	storage: PersistenceStorage | null = browserStorage()
): Promise<StoragePersistence> {
	pendingRequest ??= askForPersistence(storage);
	return pendingRequest;
}

export function resetStoragePersistenceRequestForTests(): void {
	pendingRequest = null;
}
