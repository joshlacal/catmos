import assert from 'node:assert/strict';
import { beforeEach, describe, it } from 'node:test';

import {
	readStoragePersistence,
	requestStoragePersistence,
	resetStoragePersistenceRequestForTests
} from '../src/lib/storage-persistence.ts';

/** A StorageManager stand-in that counts how often each method is called. */
function fakeStorage(options: { persisted: boolean; grant?: boolean; persistError?: Error }) {
	const calls = { persisted: 0, persist: 0 };
	return {
		calls,
		async persisted(): Promise<boolean> {
			calls.persisted += 1;
			return options.persisted;
		},
		async persist(): Promise<boolean> {
			calls.persist += 1;
			if (options.persistError) throw options.persistError;
			return options.grant ?? false;
		}
	};
}

describe('browser storage persistence', () => {
	beforeEach(() => resetStoragePersistenceRequestForTests());

	it('does not call persist() when storage is already persisted', async () => {
		const storage = fakeStorage({ persisted: true });
		assert.equal(await requestStoragePersistence(storage), 'persisted');
		assert.deepEqual(storage.calls, { persisted: 1, persist: 0 });
	});

	it('reports persisted when the browser grants the request', async () => {
		const storage = fakeStorage({ persisted: false, grant: true });
		assert.equal(await requestStoragePersistence(storage), 'persisted');
		assert.equal(storage.calls.persist, 1);
	});

	it('reports best_effort when the browser refuses the request', async () => {
		const storage = fakeStorage({ persisted: false, grant: false });
		assert.equal(await requestStoragePersistence(storage), 'best_effort');
		assert.equal(storage.calls.persist, 1);
	});

	it('reports unsupported when the API is missing', async () => {
		assert.equal(await requestStoragePersistence(null), 'unsupported');
		assert.equal(await readStoragePersistence(null), 'unsupported');
		// Node has no navigator.storage, so the default argument takes the same path.
		resetStoragePersistenceRequestForTests();
		assert.equal(await requestStoragePersistence(), 'unsupported');
		assert.equal(await readStoragePersistence(), 'unsupported');
		// An older StorageManager without persist()/persisted().
		resetStoragePersistenceRequestForTests();
		const partial = {} as unknown as StorageManager;
		assert.equal(await requestStoragePersistence(partial), 'unsupported');
		assert.equal(await readStoragePersistence(partial), 'unsupported');
	});

	it('reports unsupported when persist() throws', async () => {
		const storage = fakeStorage({ persisted: false, persistError: new Error('denied') });
		assert.equal(await requestStoragePersistence(storage), 'unsupported');
	});

	it('asks at most once per page load', async () => {
		const storage = fakeStorage({ persisted: false, grant: false });
		const results = await Promise.all([
			requestStoragePersistence(storage),
			requestStoragePersistence(storage)
		]);
		assert.deepEqual(results, ['best_effort', 'best_effort']);
		assert.equal(await requestStoragePersistence(storage), 'best_effort');
		assert.deepEqual(storage.calls, { persisted: 1, persist: 1 });
	});

	it('never calls persist() when only reading the state', async () => {
		const bestEffort = fakeStorage({ persisted: false, grant: true });
		assert.equal(await readStoragePersistence(bestEffort), 'best_effort');
		assert.equal(bestEffort.calls.persist, 0);

		const persisted = fakeStorage({ persisted: true });
		assert.equal(await readStoragePersistence(persisted), 'persisted');
		assert.equal(persisted.calls.persist, 0);
	});
});
