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
	bootstrapGroupMetadata,
	getRuntimeCapabilities,
	listInviteLinks
} from '#lib/wasm.ts';

describe('runtime capability manifest', () => {
	it('enables desktop-only actions on Tauri and disables legacy browser metadata bootstrap', () => {
		const caps = resolveRuntimeCapabilities({ isTauri: true });
		assert.deepEqual(caps, {
			roleManagement: true,
			encryptionReset: true,
			manualQuarantineReset: true,
			inviteLinks: true,
			metadataBootstrap: false
		});
	});

	it('hides unsupported desktop controls on browser builds and checks worker invite and role exports', () => {
		const defaultWeb = resolveRuntimeCapabilities({ isTauri: false });
		assert.deepEqual(defaultWeb, {
			roleManagement: true,
			encryptionReset: false,
			manualQuarantineReset: false,
			inviteLinks: true,
			metadataBootstrap: false
		});

		const missingInvitesAndRoles = resolveRuntimeCapabilities({
			isTauri: false,
			worker: { ping: () => 'pong' }
		});
		assert.equal(missingInvitesAndRoles.inviteLinks, false);
		assert.equal(missingInvitesAndRoles.roleManagement, false);

		const withMetadataExport = resolveRuntimeCapabilities({
			isTauri: false,
			worker: {
				listInviteLinks: async () => [],
				listJoinRequests: async () => [],
				promoteMember: async () => {},
				demoteMember: async () => {}
			},
			hasMetadataBootstrapExport: true
		});
		assert.equal(withMetadataExport.inviteLinks, true);
		assert.equal(withMetadataExport.roleManagement, true);
		assert.equal(withMetadataExport.metadataBootstrap, true);
	});

	it('short-circuits bootstrapGroupMetadata on web without calling worker when unsupported', async () => {
		let bootstrapCalls = 0;
		__setWorkerFactoryForTests(() => ({
			worker: {
				bootstrapGroupMetadata: async () => {
					bootstrapCalls += 1;
					throw new Error('wasm_bootstrap_group_metadata should not be called');
				}
			} as unknown as Remote<WorkerApi>
		}));
		try {
			assert.equal(getRuntimeCapabilities().metadataBootstrap, false);
			const result = await bootstrapGroupMetadata('deadbeef');
			assert.equal(result, null);
			assert.equal(bootstrapCalls, 0);
		} finally {
			__setWorkerFactoryForTests(null);
		}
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

		// Dead voice stubs removed
		assert.equal(plainWorker.prepareVoice, undefined);
		assert.equal(plainWorker.decodeOpus, undefined);
		assert.equal(typeof plainWorker.sendVoice, 'function');

		// Capabilities report inviteLinks and roleManagement supported for demo worker
		const caps = resolveRuntimeCapabilities({ isTauri: false, worker });
		assert.equal(caps.inviteLinks, true);
		assert.equal(caps.roleManagement, true);
		assert.equal(caps.encryptionReset, false);
		assert.equal(caps.manualQuarantineReset, false);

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
		assert.match(pageSrc, /getRuntimeCapabilities\(\)\.metadataBootstrap/);

		const workerSrc = readFileSync(new URL('../src/lib/mls-worker.ts', import.meta.url), 'utf8');
		assert.doesNotMatch(workerSrc, /catbird_mls_prepare_voice/);
		assert.doesNotMatch(workerSrc, /catbird_mls_decode_opus/);
		assert.match(workerSrc, /typeof bootstrapFn !== 'function'/);
	});
});
