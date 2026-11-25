import { beforeEach, describe, expect, it, vi } from 'vitest';

const legacySuffix = '-clean-v2-openmls-v09';
const expectedSuffix = '-clean-v2-openmls-v09-device-identity-v1';

describe('browser cleanup contract', () => {
	beforeEach(() => {
		localStorage.clear();
		sessionStorage.clear();
		vi.resetModules();
	});

	it('purges legacy storage keys on import while preserving current-generation and unrelated keys', async () => {
		const legacyDbKey = `catbird_mls:did:plc:legacy:mls_db_key${legacySuffix}`;
		const legacyToken = `catbird_mls:did:plc:legacy:session_id${legacySuffix}`;
		const unrelatedLegacyKey = `other-app${legacySuffix}`;
		const currentToken = `catbird_mls:did:plc:current:session_id${expectedSuffix}`;
		const currentCursorKey = `catbird_ws_cursor${expectedSuffix}:did:plc:current:convo-1`;

		localStorage.setItem(legacyDbKey, 'legacy-db-key');
		sessionStorage.setItem(legacyToken, 'legacy-token');
		localStorage.setItem(unrelatedLegacyKey, 'keep');
		sessionStorage.setItem(currentToken, 'live-token');
		sessionStorage.setItem(currentCursorKey, 'live-cursor');

		const {
			CLEAN_STORAGE_SUFFIX: CURSOR_STORAGE_SUFFIX,
			CURSOR_PREFIX,
			SS_ACTIVE_DID,
			clearAllCursorsForDid
		} = await import('./stores/cursors');
		const { TAB_LOCK_NAME } = await import('./stores/tab-lock');
		const { didKey } = await import('./wasm');
		const { auth } = await import('./stores/auth');

		expect(localStorage.getItem(legacyDbKey)).toBeNull();
		expect(sessionStorage.getItem(legacyToken)).toBeNull();
		expect(localStorage.getItem(unrelatedLegacyKey)).toBe('keep');
		expect(sessionStorage.getItem(currentToken)).toBe('live-token');
		expect(sessionStorage.getItem(currentCursorKey)).toBe('live-cursor');

		expect(CURSOR_STORAGE_SUFFIX).toBe(expectedSuffix);
		expect(CURSOR_PREFIX).toBe(`catbird_ws_cursor${expectedSuffix}`);
		expect(TAB_LOCK_NAME).toBe(`catmos-mls-session${expectedSuffix}`);

		const logoutDid = 'did:plc:logout-test';
		const sessionIdKey = didKey(logoutDid, 'session_id');
		sessionStorage.setItem(SS_ACTIVE_DID, logoutDid);
		sessionStorage.setItem(sessionIdKey, 'secret-session');

		await auth.logout();

		expect(sessionStorage.getItem(SS_ACTIVE_DID)).toBeNull();
		expect(sessionStorage.getItem(sessionIdKey)).toBeNull();

		const resetDid = 'did:plc:reset-test';
		const registryKey = `catbird_mls:${resetDid}:cursor_registry${expectedSuffix}`;
		const localCursorKey = `${CURSOR_PREFIX}:${resetDid}:known-conversation`;
		const sessionCursorKey = `${CURSOR_PREFIX}:${resetDid}:stale-conversation`;
		const neighboringCursorKey = `${CURSOR_PREFIX}:${resetDid}:user:neighbor-conversation`;

		sessionStorage.setItem(registryKey, '{invalid json');
		sessionStorage.setItem(sessionCursorKey, 'stale-cursor');
		sessionStorage.setItem(neighboringCursorKey, 'neighbor-cursor');
		localStorage.setItem(registryKey, JSON.stringify(['known-conversation']));
		localStorage.setItem(localCursorKey, 'cursor');

		clearAllCursorsForDid(resetDid);

		expect(sessionStorage.getItem(registryKey)).toBeNull();
		expect(sessionStorage.getItem(sessionCursorKey)).toBeNull();
		expect(sessionStorage.getItem(neighboringCursorKey)).toBe('neighbor-cursor');
		expect(localStorage.getItem(registryKey)).toBeNull();
		expect(localStorage.getItem(localCursorKey)).toBeNull();
	});
});
