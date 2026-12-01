import { test } from 'node:test';
import assert from 'node:assert/strict';
import { claimChunkReload, isChunkLoadError, reloadTarget } from '../src/lib/chunk-reload.ts';

function memoryStorage() {
	const data = new Map<string, string>();
	return {
		getItem: (k: string) => data.get(k) ?? null,
		setItem: (k: string, v: string) => void data.set(k, v),
	};
}

test('recognises chunk-load errors from Safari, Chrome and Firefox', () => {
	assert.ok(isChunkLoadError('Importing a module script failed.'));
	assert.ok(isChunkLoadError('Failed to fetch dynamically imported module: https://x/_app/a.js'));
	assert.ok(isChunkLoadError('error loading dynamically imported module'));
	assert.ok(!isChunkLoadError('TypeError: undefined is not an object'));
	assert.ok(!isChunkLoadError(undefined));
});

test('claims one reload, then not again inside the window', () => {
	const storage = memoryStorage();
	const msg = 'Importing a module script failed.';
	assert.equal(claimChunkReload(msg, storage, 1_000_000), true);
	assert.equal(claimChunkReload(msg, storage, 1_030_000), false);
	assert.equal(claimChunkReload(msg, storage, 1_070_001), true);
});

test('never claims for other errors or without storage', () => {
	assert.equal(claimChunkReload('boom', memoryStorage()), false);
	assert.equal(claimChunkReload('Importing a module script failed.', undefined), false);
	const throwing = {
		getItem: () => {
			throw new Error('denied');
		},
		setItem: () => {},
	};
	assert.equal(claimChunkReload('Importing a module script failed.', throwing), false);
});

test('never reloads an OAuth callback URL', () => {
	assert.equal(reloadTarget('/auth/callback'), '/');
	assert.equal(reloadTarget('/oauth/permission-callback'), '/');
	assert.equal(reloadTarget('/'), 'reload');
	assert.equal(reloadTarget('/settings/backup'), 'reload');
});
