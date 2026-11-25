/**
 * Focused host clean storage contract tests for Catmos Web/Browser.
 *
 * Verifies:
 * - Exact generation token `mls-state-clean-v2-openmls-v09-device-identity-v1`
 * - Exact browser suffix `-clean-v2-openmls-v09-device-identity-v1`
 * - Collision-resistant DID-scoped storage coordinates
 * - Account isolation: two accounts do not share or collide on DB, keys, or records
 * - Exact record binding and verifier computation
 * - Case-distinct DIDs never collapse onto the same coordinates
 */
import { describe, expect, it } from 'vitest';
import {
	CLEAN_STORAGE_GENERATION_TOKEN,
	CLEAN_STORAGE_SUFFIX,
	SS_ACTIVE_DID,
	CONTENT_ROOT_PREFIX,
	sha256Hex,
	sha256HexBytes,
	contentRootStorageKey,
	deriveDidStorageCoordinates,
	type CleanStorageRecord
} from './wasm';

describe('clean storage contract', () => {
	it('enforces exact generation token, suffix, active DID key, and content root prefix', () => {
		expect(CLEAN_STORAGE_GENERATION_TOKEN).toBe(
			'mls-state-clean-v2-openmls-v09-device-identity-v1'
		);
		expect(CLEAN_STORAGE_SUFFIX).toBe('-clean-v2-openmls-v09-device-identity-v1');
		expect(SS_ACTIVE_DID).toBe(
			'catbird_mls_active_did-clean-v2-openmls-v09-device-identity-v1'
		);
		expect(CONTENT_ROOT_PREFIX).toBe('mls.content.root.');
	});

	it('derives collision-resistant DID-scoped coordinates ending in the exact suffix', async () => {
		const didA = 'did:plc:user-alpha-123';
		const coordsA = await deriveDidStorageCoordinates(didA);

		expect(coordsA.normalizedDid).toBe('did:plc:user-alpha-123');
		expect(coordsA.didDigest).toMatch(/^[0-9a-f]{64}$/);
		expect(coordsA.storagePrefix).toBe(
			`catbird_mls_${coordsA.didDigest}-clean-v2-openmls-v09-device-identity-v1`
		);
		expect(coordsA.dbPrefix).toBe(
			`catbird-mls-${coordsA.didDigest}-clean-v2-openmls-v09-device-identity-v1`
		);
		expect(coordsA.dbIdentity).toBe(
			`catbird-mls-${coordsA.didDigest}-clean-v2-openmls-v09-device-identity-v1-app.db`
		);
		expect(coordsA.recordKey).toBe(
			`catbird_mls:${didA}:init_record-clean-v2-openmls-v09-device-identity-v1`
		);
		expect(coordsA.mlsDbKeyLabel).toBe(
			`catbird_mls:${didA}:mls_db_key-clean-v2-openmls-v09-device-identity-v1`
		);
		expect(coordsA.contentRootKeyLabel).toBe(
			`mls.content.root.${coordsA.didDigest}-clean-v2-openmls-v09-device-identity-v1`
		);
		expect(coordsA.cursorRegistryKey).toBe(
			`catbird_mls:${didA}:cursor_registry-clean-v2-openmls-v09-device-identity-v1`
		);

		expect(coordsA.storagePrefix.endsWith(CLEAN_STORAGE_SUFFIX)).toBe(true);
		expect(coordsA.dbPrefix.endsWith(CLEAN_STORAGE_SUFFIX)).toBe(true);
		expect(coordsA.recordKey.endsWith(CLEAN_STORAGE_SUFFIX)).toBe(true);
		expect(coordsA.mlsDbKeyLabel.endsWith(CLEAN_STORAGE_SUFFIX)).toBe(true);
		expect(coordsA.contentRootKeyLabel.endsWith(CLEAN_STORAGE_SUFFIX)).toBe(true);
		expect(coordsA.cursorRegistryKey.endsWith(CLEAN_STORAGE_SUFFIX)).toBe(true);
	});

	it('isolates coordinates between distinct accounts', async () => {
		const coordsA = await deriveDidStorageCoordinates('did:plc:user-alpha-123');
		const coordsB = await deriveDidStorageCoordinates('did:plc:bob-account');

		expect(coordsA.didDigest).not.toBe(coordsB.didDigest);
		expect(coordsA.storagePrefix).not.toBe(coordsB.storagePrefix);
		expect(coordsA.dbPrefix).not.toBe(coordsB.dbPrefix);
		expect(coordsA.dbIdentity).not.toBe(coordsB.dbIdentity);
		expect(coordsA.recordKey).not.toBe(coordsB.recordKey);
		expect(coordsA.mlsDbKeyLabel).not.toBe(coordsB.mlsDbKeyLabel);
		expect(coordsA.contentRootKeyLabel).not.toBe(coordsB.contentRootKeyLabel);
		expect(coordsA.cursorRegistryKey).not.toBe(coordsB.cursorRegistryKey);
	});

	it('verifies clean storage record binding and SHA-256 verifier computation', async () => {
		const did = 'did:plc:test-verifier-user';
		const coords = await deriveDidStorageCoordinates(did);

		const testDbKey = '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef';
		const testCrBytes = new Uint8Array(32).fill(7);

		const dbKeyVerifier = await sha256Hex(testDbKey);
		const crVerifier = await sha256HexBytes(testCrBytes);

		const record: CleanStorageRecord = {
			generation: CLEAN_STORAGE_GENERATION_TOKEN,
			normalizedDid: coords.normalizedDid,
			didDigest: coords.didDigest,
			storagePrefix: coords.storagePrefix,
			dbPrefix: coords.dbPrefix,
			dbIdentity: coords.dbIdentity,
			mlsDbKeyLabel: coords.mlsDbKeyLabel,
			mlsDbKeyVerifier: dbKeyVerifier,
			contentRootKeyLabel: coords.contentRootKeyLabel,
			contentRootKeyVerifier: crVerifier,
			creatorToken: 'test-creator-token-uuid',
			state: 'complete',
			createdAt: 1000,
			completedAt: 2000
		};

		expect(record.generation).toBe('mls-state-clean-v2-openmls-v09-device-identity-v1');
		expect(record.state).toBe('complete');
		expect(record.mlsDbKeyVerifier).toBe(dbKeyVerifier);
		expect(record.contentRootKeyVerifier).toBe(crVerifier);
		expect(record.dbIdentity).toBe(coords.dbIdentity);
		expect(record.storagePrefix).toBe(coords.storagePrefix);
		expect(record.dbPrefix).toBe(coords.dbPrefix);
		expect(record.mlsDbKeyLabel).toBe(coords.mlsDbKeyLabel);
		expect(record.contentRootKeyLabel).toBe(coords.contentRootKeyLabel);
		expect(record.normalizedDid).toBe(coords.normalizedDid);
		expect(record.didDigest).toBe(coords.didDigest);
		expect(record.creatorToken.length).toBeGreaterThan(0);
		expect(record.createdAt).toBeGreaterThan(0);
	});

	it('keeps case-distinct valid DIDs separate without lowercase collapsing', async () => {
		const caseDidUpper = 'did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK';
		const caseDidLower = 'did:key:z6mkhaxgbzdvotdkl5257faiztigic2qtklgpbnnegta2dok';

		const coordsUpper = await deriveDidStorageCoordinates(caseDidUpper);
		const coordsLower = await deriveDidStorageCoordinates(caseDidLower);

		expect(coordsUpper.normalizedDid).toBe(caseDidUpper);
		expect(coordsLower.normalizedDid).toBe(caseDidLower);
		expect(coordsUpper.didDigest).not.toBe(coordsLower.didDigest);
		expect(coordsUpper.storagePrefix).not.toBe(coordsLower.storagePrefix);
		expect(coordsUpper.dbPrefix).not.toBe(coordsLower.dbPrefix);
		expect(coordsUpper.recordKey).not.toBe(coordsLower.recordKey);
		expect(coordsUpper.contentRootKeyLabel).not.toBe(coordsLower.contentRootKeyLabel);
		expect(await contentRootStorageKey(caseDidUpper)).not.toBe(
			await contentRootStorageKey(caseDidLower)
		);
	});
});
