import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';
import { ConversationSeqWatermarkTracker } from '../src/lib/platform-change-watermarks.ts';
import type { Message } from '../src/lib/tauri.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, '..');

function makeMessage(
	overrides: Partial<Message> & { id: string; sequenceNumber: number }
): Message {
	return {
		conversationId: 'convo-1',
		senderDid: 'did:plc:bob000000000000002',
		senderHandle: 'bob.bsky.social',
		content: `Message #${overrides.sequenceNumber}`,
		timestamp: new Date(1_700_000_000_000 + overrides.sequenceNumber * 1000).toISOString(),
		status: 'delivered',
		messageType: 'text',
		...overrides
	};
}

describe('Event-driven single-flight sync with local-first reads', () => {
	describe('ConversationSeqWatermarkTracker', () => {
		it('suppresses duplicate notifications for pre-existing messages at startup and emits only newer remote messages', () => {
			const tracker = new ConversationSeqWatermarkTracker();
			assert.equal(tracker.isSeeded, false);

			// Seed from initial local SQLCipher conversation summaries.
			tracker.seedFromConversations([
				{ id: 'convo-1', lastMessageSeq: 42 },
				{ id: 'convo-2', lastMessageSeq: 10 }
			]);
			assert.equal(tracker.isSeeded, true);
			assert.equal(tracker.size, 2);

			// Observing messages at or below the startup watermark yields no notifications.
			const existing = tracker.observeMessages('convo-1', [
				makeMessage({ id: 'm-41', sequenceNumber: 41 }),
				makeMessage({ id: 'm-42', sequenceNumber: 42 })
			]);
			assert.deepEqual(existing, []);

			// A new remote message delivered during background sync is detected in sequence order.
			const newlyArrived = tracker.observeMessages('convo-1', [
				makeMessage({ id: 'm-42', sequenceNumber: 42 }),
				makeMessage({ id: 'm-44', sequenceNumber: 44 }),
				makeMessage({ id: 'm-43', sequenceNumber: 43 }),
				makeMessage({ id: 'temp-local', sequenceNumber: 45 })
			]);
			assert.deepEqual(
				newlyArrived.map((m) => [m.id, m.sequenceNumber]),
				[
					['m-43', 43],
					['m-44', 44]
				]
			);

			// Re-observing the same messages does not re-emit them.
			assert.deepEqual(
				tracker.observeMessages('convo-1', [
					makeMessage({ id: 'm-43', sequenceNumber: 43 }),
					makeMessage({ id: 'm-44', sequenceNumber: 44 })
				]),
				[]
			);
		});

		it('silently baselines messages observed before initial conversation seeding completes', () => {
			const tracker = new ConversationSeqWatermarkTracker();
			const beforeSeed = tracker.observeMessages('convo-early', [
				makeMessage({ id: 'm-1', conversationId: 'convo-early', sequenceNumber: 1 }),
				makeMessage({ id: 'm-2', conversationId: 'convo-early', sequenceNumber: 2 })
			]);
			assert.deepEqual(beforeSeed, []);

			// Subsequent message strictly above the baseline is detected.
			const afterBaseline = tracker.observeMessages('convo-early', [
				makeMessage({ id: 'm-2', conversationId: 'convo-early', sequenceNumber: 2 }),
				makeMessage({ id: 'm-3', conversationId: 'convo-early', sequenceNumber: 3 })
			]);
			assert.deepEqual(
				afterBaseline.map((m) => m.id),
				['m-3']
			);
		});

		it('detects messages in brand-new conversations arriving after startup and keeps watermark map bounded by active conversations', () => {
			const tracker = new ConversationSeqWatermarkTracker();
			tracker.seedFromConversations([
				{ id: 'convo-1', lastMessageSeq: 5 },
				{ id: 'convo-2', lastMessageSeq: 8 }
			]);

			// Subsequent ConversationsUpdated refresh prunes departed rooms without overwriting existing watermarks.
			tracker.seedFromConversations([
				{ id: 'convo-1', lastMessageSeq: 99 },
				{ id: 'convo-3', lastMessageSeq: 1 }
			]);
			assert.equal(tracker.size, 1);

			// Existing room still notifies for seq 6 (> 5) because seedFromConversations did not overwrite it to 99.
			const convo1Fresh = tracker.observeMessages('convo-1', [
				makeMessage({ id: 'm-6', conversationId: 'convo-1', sequenceNumber: 6 })
			]);
			assert.deepEqual(
				convo1Fresh.map((m) => m.id),
				['m-6']
			);

			// Brand-new room created after startup notifies for seq 1.
			const convo3Fresh = tracker.observeMessages('convo-3', [
				makeMessage({ id: 'm-new-1', conversationId: 'convo-3', sequenceNumber: 1 })
			]);
			assert.deepEqual(
				convo3Fresh.map((m) => m.id),
				['m-new-1']
			);
			assert.equal(tracker.size, 2);

			// recordMessage prevents double-notification if delivered via mls-incoming-message.
			tracker.recordMessage('convo-3', 2);
			assert.deepEqual(
				tracker.observeMessages('convo-3', [
					makeMessage({ id: 'm-new-2', conversationId: 'convo-3', sequenceNumber: 2 })
				]),
				[]
			);

			tracker.reset();
			assert.equal(tracker.size, 0);
			assert.equal(tracker.isSeeded, false);
		});
	});

	describe('Tauri backend and frontend sync architecture invariants', () => {
		const commandsDir = path.join(REPO_ROOT, 'src-tauri/src/commands');
		const commandsRs = fs
			.readdirSync(commandsDir)
			.filter((name) => name.endsWith('.rs'))
			.sort()
			.map((name) => fs.readFileSync(path.join(commandsDir, name), 'utf8'))
			.join('\n');
		const mlsRs = fs.readFileSync(path.join(REPO_ROOT, 'src-tauri/src/mls.rs'), 'utf8');
		const wasmTs = fs.readFileSync(path.join(REPO_ROOT, 'src/lib/wasm.ts'), 'utf8');
		const pageSvelte = fs.readFileSync(path.join(REPO_ROOT, 'src/routes/+page.svelte'), 'utf8');

		it('retires run_unified_sync_subscription and its unbounded seen_ids HashSet', () => {
			assert.equal(commandsRs.includes('run_unified_sync_subscription'), false);
			assert.equal(commandsRs.includes('seen_ids'), false);
			assert.ok(commandsRs.includes('fn spawn_unified_sync_loop'));
			assert.ok(commandsRs.includes('async fn ensure_sync_loop_running'));
		});

		it('keeps activate_session, get_conversations, list_direct_requests, and fetch_new_messages local-first without awaiting mgr.sync', () => {
			const extractFn = (src: string, sig: string): string => {
				const start = src.indexOf(sig);
				assert.notEqual(start, -1, `Missing function ${sig}`);
				const nextAttr = src.indexOf('\n#[tauri::command]', start + sig.length);
				const nextFn = src.indexOf('\nfn ', start + sig.length);
				const endCandidates = [nextAttr, nextFn].filter((idx) => idx !== -1);
				const end = endCandidates.length > 0 ? Math.min(...endCandidates) : src.length;
				return src.slice(start, end);
			};

			const activateFn = extractFn(commandsRs, 'async fn activate_session(');
			assert.equal(
				activateFn.includes('.sync('),
				false,
				'activate_session must not await mgr.sync'
			);
			assert.ok(activateFn.includes('start_sync_loop('));

			const getConvosFn = extractFn(commandsRs, 'pub async fn get_conversations(');
			assert.equal(
				getConvosFn.includes('.sync('),
				false,
				'get_conversations must not block on mgr.sync'
			);
			assert.ok(getConvosFn.includes('list_conversation_summaries'));
			assert.ok(getConvosFn.includes('trigger_background_sync'));

			const listReqsFn = extractFn(commandsRs, 'pub async fn list_direct_requests(');
			assert.equal(
				listReqsFn.includes('.sync('),
				false,
				'list_direct_requests must not block on manager.sync'
			);
			assert.ok(listReqsFn.includes('trigger_background_sync'));

			const fetchNewFn = extractFn(commandsRs, 'pub async fn fetch_new_messages(');
			assert.equal(
				fetchNewFn.includes('.sync('),
				false,
				'fetch_new_messages must not block on mgr.sync'
			);
			assert.ok(fetchNewFn.includes('trigger_background_sync'));
		});

		it('enforces single-flight sync coalescing, summary cache invalidation, and lightweight list_conversation_ids in mls.rs', () => {
			assert.ok(mlsRs.includes('fn run_single_flight_sync'));
			assert.ok(mlsRs.includes('DEFAULT_SYNC_COOLDOWN'));
			assert.ok(mlsRs.includes('pub fn list_conversation_summaries'));
			assert.ok(mlsRs.includes('pub fn list_conversation_ids'));
			assert.ok(mlsRs.includes('pub fn list_conversations_lean'));
			assert.ok(mlsRs.includes('self.cache_epoch.fetch_add(1, Ordering::Release)'));
			assert.ok(commandsRs.includes('mgr.list_conversations_lean(&did, 200)'));
		});

		it('forwards sync flag concurrently in Tauri getConversations and uses watermark tracker in +page.svelte', () => {
			assert.ok(wasmTs.includes("tauriInvoke<Conversation[]>('get_conversations', { sync })"));
			assert.ok(wasmTs.includes('listDirectRequests(false)'));
			assert.ok(pageSvelte.includes('ConversationSeqWatermarkTracker'));
			assert.ok(pageSvelte.includes('handlePlatformMessagesUpdated'));
		});
	});
});
