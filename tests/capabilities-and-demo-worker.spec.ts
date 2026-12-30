import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';
import type { Remote } from 'comlink';

import { resolveRuntimeCapabilities } from '#lib/capabilities.ts';
import { createDemoDataset, createDemoWorkerFactory } from '#lib/dev/fixtures.ts';
import type { WorkerApi } from '#lib/mls-worker.ts';
import * as wasmBridge from '#lib/wasm.ts';
import {
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	getMessages,
	getRuntimeCapabilities,
	listInviteLinks,
	persistBrowserAuth,
	runtimeCapabilities
} from '#lib/wasm.ts';

describe('runtime capability manifest', () => {
	it('advertises only working desktop actions on Tauri', () => {
		const caps = resolveRuntimeCapabilities({ isTauri: true });
		assert.deepEqual(caps, {
			roleManagement: true,
			encryptionReset: false,
			manualQuarantineReset: false,
			inviteLinks: true,
			imageReplies: true,
			messageEdit: true,
			deleteForEveryone: true,
			localDelete: true,
			recoveryAttentionAcknowledgement: false
		});
	});

	it('hides unsupported desktop controls on browser builds and requires actual WASM role export', () => {
		const defaultWeb = resolveRuntimeCapabilities({ isTauri: false });
		assert.deepEqual(defaultWeb, {
			roleManagement: false,
			encryptionReset: false,
			manualQuarantineReset: false,
			inviteLinks: true,
			imageReplies: false,
			messageEdit: false,
			deleteForEveryone: false,
			localDelete: false,
			recoveryAttentionAcknowledgement: false
		});

		const wrapperOnlyWeb = resolveRuntimeCapabilities({
			isTauri: false,
			worker: {
				listInviteLinks: async () => [],
				listJoinRequests: async () => [],
				promoteMember: async () => {},
				demoteMember: async () => {},
				editMessage: async () => {},
				deleteMessageForEveryone: async () => {},
				deleteMessageLocally: async () => {},
				acknowledgeRecoveryAttention: async () => ({})
			}
		});
		assert.equal(wrapperOnlyWeb.inviteLinks, true);
		assert.equal(
			wrapperOnlyWeb.roleManagement,
			false,
			'worker wrapper methods alone must not enable roleManagement without underlying WASM support'
		);
		assert.equal(
			wrapperOnlyWeb.messageEdit,
			false,
			'worker wrapper method alone must not enable messageEdit without underlying WASM sendEdit'
		);
		assert.equal(
			wrapperOnlyWeb.deleteForEveryone,
			false,
			'worker wrapper method alone must not enable deleteForEveryone without underlying WASM sendTombstone'
		);
		assert.equal(
			wrapperOnlyWeb.localDelete,
			false,
			'worker wrapper method alone must not enable localDelete without underlying WASM deleteLocalMessage'
		);
		assert.equal(
			wrapperOnlyWeb.recoveryAttentionAcknowledgement,
			false,
			'worker wrapper methods alone must not enable recoveryAttentionAcknowledgement without underlying WASM support'
		);

		const missingInvitesAndRoles = resolveRuntimeCapabilities({
			isTauri: false,
			worker: { ping: () => 'pong' },
			hasRoleManagementExport: true,
			hasMessageEditSupport: true,
			hasDeleteForEveryoneSupport: true,
			hasLocalDeleteSupport: true,
			hasRecoveryAttentionAcknowledgementSupport: true
		});
		assert.equal(missingInvitesAndRoles.inviteLinks, false);
		assert.equal(missingInvitesAndRoles.roleManagement, false);
		assert.equal(missingInvitesAndRoles.messageEdit, false);
		assert.equal(missingInvitesAndRoles.deleteForEveryone, false);
		assert.equal(missingInvitesAndRoles.localDelete, false);
		assert.equal(missingInvitesAndRoles.recoveryAttentionAcknowledgement, false);

		const withWasmExports = resolveRuntimeCapabilities({
			isTauri: false,
			worker: {
				listInviteLinks: async () => [],
				listJoinRequests: async () => [],
				promoteMember: async () => {},
				demoteMember: async () => {},
				editMessage: async () => {},
				deleteMessageForEveryone: async () => {},
				deleteMessageLocally: async () => {},
				acknowledgeRecoveryAttention: async () => ({})
			},
			hasRoleManagementExport: true,
			hasImageRepliesSupport: true,
			hasMessageEditSupport: true,
			hasDeleteForEveryoneSupport: true,
			hasLocalDeleteSupport: true,
			hasRecoveryAttentionAcknowledgementSupport: true
		});
		assert.equal(withWasmExports.inviteLinks, true);
		assert.equal(withWasmExports.roleManagement, true);
		assert.equal(withWasmExports.imageReplies, true);
		assert.equal(withWasmExports.messageEdit, true);
		assert.equal(withWasmExports.deleteForEveryone, true);
		assert.equal(withWasmExports.localDelete, true);
		assert.equal(withWasmExports.recoveryAttentionAcknowledgement, true);
	});

	it('omits removed dead metadata bootstrap and republish wrappers from wasm.ts', () => {
		const exportsMap = wasmBridge as Record<string, unknown>;
		assert.equal('bootstrapGroupMetadata' in exportsMap, false);
		assert.equal('republishMetadataAfterReset' in exportsMap, false);
	});

	it('guards missing invite link worker methods without throwing raw TypeError', async () => {
		const origSessionStorage = globalThis.sessionStorage;
		const store = new Map<string, string>();
		const mockStorage = {
			getItem: (k: string) => store.get(k) ?? null,
			setItem: (k: string, v: string) => void store.set(k, v),
			removeItem: (k: string) => void store.delete(k),
			clear: () => store.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage;
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: mockStorage,
			configurable: true
		});

		// Supply a minimal mock worker that lacks listInviteLinks.
		__setWorkerFactoryForTests(() => ({
			worker: {
				ping: () => 'pong',
				openUnifiedClient: async () => ({ accountDid: 'did:plc:test', accountDidHash: 'hash' })
			} as unknown as Remote<WorkerApi>
		}));

		try {
			await assert.rejects(
				() => listInviteLinks('convo-1'),
				(err: unknown) => {
					assert.ok(err instanceof Error);
					assert.ok(!(err instanceof TypeError), 'should not throw raw TypeError');
					return true;
				}
			);
		} finally {
			__setWorkerFactoryForTests(null);
			Object.defineProperty(globalThis, 'sessionStorage', {
				value: origSessionStorage,
				configurable: true
			});
		}
	});

	it('notifies runtimeCapabilities subscribers on worker open, replacement, and termination', async () => {
		const origSessionStorage = globalThis.sessionStorage;
		const store = new Map<string, string>();
		const mockStorage = {
			getItem: (k: string) => store.get(k) ?? null,
			setItem: (k: string, v: string) => void store.set(k, v),
			removeItem: (k: string) => void store.delete(k),
			clear: () => store.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage;
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: mockStorage,
			configurable: true
		});

		const observed: boolean[] = [];
		const unsubscribe = runtimeCapabilities.subscribe((caps) => {
			observed.push(caps.roleManagement);
		});

		const makeWorker = (roleManagementSupported: boolean) => {
			const dataset = createDemoDataset();
			const base = createDemoWorkerFactory(dataset)();
			const origOpen = base.worker.openUnifiedClient;
			Object.assign(base.worker, {
				openUnifiedClient: async (...args: Parameters<typeof origOpen>) => ({
					...(await origOpen(...args)),
					roleManagementSupported,
					messageEditSupported: roleManagementSupported,
					deleteForEveryoneSupported: roleManagementSupported,
					localDeleteSupported: roleManagementSupported,
					supportsRecoveryAttentionAcknowledgement: roleManagementSupported
				})
			});
			return base;
		};

		try {
			persistBrowserAuth('did:plc:alice-mercer-demo', 'demo-session', {
				handle: 'alice.bsky.social',
				pds: 'https://bsky.social'
			});

			__setWorkerFactoryForTests(() => makeWorker(true));
			await getMessages('convo-design');
			assert.equal(getRuntimeCapabilities().roleManagement, true);

			__setWorkerFactoryForTests(() => makeWorker(false));
			await getMessages('convo-design');
			assert.equal(getRuntimeCapabilities().roleManagement, false);

			__setWorkerFactoryForTests(() => makeWorker(true));
			await getMessages('convo-design');
			assert.equal(getRuntimeCapabilities().roleManagement, true);

			// Terminating the worker resets capabilities back to false immediately.
			__setWorkerFactoryForTests(null);
			assert.equal(getRuntimeCapabilities().roleManagement, false);

			assert.deepEqual(observed, [false, true, false, true, false]);
		} finally {
			unsubscribe();
			clearBrowserAuth();
			__setWorkerFactoryForTests(null);
			Object.defineProperty(globalThis, 'sessionStorage', {
				value: origSessionStorage,
				configurable: true
			});
		}
	});

	it('omits removed dead voice transcoding wrappers from wasm.ts', () => {
		const exportsMap = wasmBridge as Record<string, unknown>;
		assert.equal('catbird_mls_prepare_voice' in exportsMap, false);
		assert.equal('catbird_mls_decode_opus' in exportsMap, false);
	});
});

describe('demo fixture worker invite links & capabilities', () => {
	it('implements invite link and join request methods and omits dead voice stubs', async () => {
		const dataset = createDemoDataset();
		const factory = createDemoWorkerFactory(dataset);
		const { worker } = factory();
		const plainWorker = worker as unknown as Record<string, unknown>;

		// Dead voice and metadata bootstrap stubs removed
		assert.equal(plainWorker.prepareVoice, undefined);
		assert.equal(plainWorker.decodeOpus, undefined);
		assert.equal(plainWorker.bootstrapGroupMetadata, undefined);
		assert.equal(plainWorker.republishMetadataAfterReset, undefined);
		assert.equal(typeof plainWorker.sendVoice, 'function');

		// Wrapper alone keeps roleManagement false until openUnifiedClient confirms runtime support
		const beforeOpenCaps = resolveRuntimeCapabilities({ isTauri: false, worker });
		assert.equal(beforeOpenCaps.inviteLinks, true);
		assert.equal(beforeOpenCaps.roleManagement, false);
		assert.equal(beforeOpenCaps.encryptionReset, false);
		assert.equal(beforeOpenCaps.manualQuarantineReset, false);

		const openResult = await worker.openUnifiedClient({
			accountDid: dataset.user.did,
			deviceId: 'demo-device',
			homeDsDid: 'did:web:ds.example',
			homeDsEndpoint: 'https://ds.example',
			pdsEndpoint: 'https://pds.example',
			dbKeyHex: '00'.repeat(32)
		});
		assert.equal(openResult.roleManagementSupported, true);
		assert.equal(openResult.messageEditSupported, true);
		assert.equal(openResult.deleteForEveryoneSupported, true);
		assert.equal(openResult.localDeleteSupported, true);
		assert.equal(openResult.supportsRecoveryAttentionAcknowledgement, true);
		const afterOpenCaps = resolveRuntimeCapabilities({
			isTauri: false,
			worker,
			hasRoleManagementExport: openResult.roleManagementSupported,
			hasMessageEditSupport: openResult.messageEditSupported,
			hasDeleteForEveryoneSupport: openResult.deleteForEveryoneSupported,
			hasLocalDeleteSupport: openResult.localDeleteSupported,
			hasRecoveryAttentionAcknowledgementSupport:
				openResult.supportsRecoveryAttentionAcknowledgement
		});
		assert.equal(afterOpenCaps.roleManagement, true);
		assert.equal(afterOpenCaps.messageEdit, true);
		assert.equal(afterOpenCaps.deleteForEveryone, true);
		assert.equal(afterOpenCaps.localDelete, true);
		assert.equal(afterOpenCaps.recoveryAttentionAcknowledgement, true);

		const group = dataset.conversations.find((c) => c.isGroup);
		assert.ok(group, 'demo dataset should include a group conversation');

		// Initially empty lists
		const initialLinks = await worker.listInviteLinks(group.id, false);
		const initialRequests = await worker.listJoinRequests(group.id);
		assert.deepEqual(initialLinks, []);
		assert.deepEqual(initialRequests, []);

		// Create, preview, parse, rotate, and revoke
		const created = await worker.createInviteLink({
			conversationId: group.id,
			mode: 'open',
			previewTitle: group.displayName
		});
		assert.equal(created.conversationId, group.id);
		assert.equal(created.status, 'active');
		assert.ok(created.inviteUrl);

		const listed = await worker.listInviteLinks(group.id, false);
		assert.equal(listed.length, 1);
		assert.equal(listed[0].inviteLinkId, created.inviteLinkId);

		const parsed = await worker.parseInviteLinkUrl(created.inviteUrl);
		assert.equal(parsed.inviteLinkId, created.inviteLinkId);

		const preview = await worker.previewInviteLink(created.inviteUrl);
		assert.equal(preview.active, true);
		assert.equal(preview.conversationId, group.id);

		await worker.revokeInviteLink(group.id, created.inviteLinkId);
		const afterRevoke = await worker.listInviteLinks(group.id, false);
		assert.deepEqual(afterRevoke, []);
		const withRevoked = await worker.listInviteLinks(group.id, true);
		assert.equal(withRevoked.length, 1);
		assert.equal(withRevoked[0].status, 'revoked');
	});
});

describe('semantic capability gating in UI templates and worker', () => {
	it('uses capability flags in ConversationInspector, QuarantineBanner, and +page without raw isTauri checks', () => {
		const inspectorSrc = readFileSync(
			new URL('../src/lib/components/ConversationInspector.svelte', import.meta.url),
			'utf8'
		);
		assert.match(inspectorSrc, /capabilities\.roleManagement/);
		assert.match(inspectorSrc, /canResetEncryption/);
		assert.match(inspectorSrc, /capabilities\.inviteLinks/);
		assert.match(inspectorSrc, /describeChatError/);
		assert.doesNotMatch(inspectorSrc, /\bisTauri\b/);

		const quarantineSrc = readFileSync(
			new URL('../src/lib/components/QuarantineBanner.svelte', import.meta.url),
			'utf8'
		);
		assert.match(quarantineSrc, /capabilities\.manualQuarantineReset/);
		assert.match(quarantineSrc, /describeInspectorError/);
		assert.doesNotMatch(quarantineSrc, /\bisTauri\b/);

		const pageSrc = readFileSync(new URL('../src/routes/+page.svelte', import.meta.url), 'utf8');
		assert.doesNotMatch(pageSrc, /bootstrapMetadataIfNeeded/);
		assert.doesNotMatch(pageSrc, /bootstrapGroupMetadata/);

		const workerSrc = readFileSync(new URL('../src/lib/mls-worker.ts', import.meta.url), 'utf8');
		assert.doesNotMatch(workerSrc, /catbird_mls_prepare_voice/);
		assert.doesNotMatch(workerSrc, /catbird_mls_decode_opus/);
		assert.doesNotMatch(workerSrc, /wasm_bootstrap_group_metadata/);
		assert.doesNotMatch(workerSrc, /wasm_republish_metadata_after_reset/);
		assert.doesNotMatch(workerSrc, /wasm as any/);
	});
});
