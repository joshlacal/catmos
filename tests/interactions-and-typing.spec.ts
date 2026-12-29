import assert from 'node:assert/strict';
import fs from 'node:fs';
import { registerHooks } from 'node:module';
import path from 'node:path';
import { describe, it } from 'node:test';
import { pathToFileURL } from 'node:url';
import { get } from 'svelte/store';
import { wasmPkgEntry } from '../scripts/wasm-package.ts';
import { resolveRuntimeCapabilities } from '../src/lib/capabilities.ts';
import { reconcileMessages } from '../src/lib/message-window.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { messages } from '../src/lib/stores/messages.ts';
import type { Message, PreparedImageUpload, ReplyReference } from '../src/lib/tauri.ts';
import { __setWorkerFactoryForTests } from '../src/lib/wasm.ts';

const CATMOS_ROOT = path.resolve(import.meta.dirname, '..');

describe('Typed WASM interactions, image replies, and signed typing transport', () => {
	it('routes worker sendReaction, sendTyping, and sendImage with reply on upgraded 11-arg WASM clients', async (t) => {
		let workerApi!: WorkerApi;
		const calls: Array<{ method: string; args: unknown[] }> = [];
		const storedRows: Array<Record<string, unknown>> = [];

		const mockClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'aa'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listConversations: () => [],
			listConversationsDetailed: () => [],
			listMessages: () => storedRows,
			flushLabyrinthQueue: async () => 0,
			sendMessage: async (...args: unknown[]) => {
				calls.push({ method: 'sendMessage', args });
				return {
					messageId: 'unexpected-send-message',
					conversationId: String(args[0]),
					senderDid: 'did:plc:alice',
					plaintextJson: String(args[2]),
					createdAtMs: Date.now(),
					seq: 1,
					isOwn: true
				};
			},
			sendReaction: async (
				convoId: string,
				msgId: string,
				targetMsgId: string,
				emoji: string,
				action: string
			) => {
				calls.push({ method: 'sendReaction', args: [convoId, msgId, targetMsgId, emoji, action] });
				return {
					messageId: msgId,
					conversationId: convoId,
					senderDid: 'did:plc:alice',
					plaintextJson: JSON.stringify({
						version: 1,
						messageType: 'reaction',
						reaction: {
							messageId: targetMsgId,
							emoji,
							action
						}
					}),
					createdAtMs: Date.now(),
					seq: 2,
					isOwn: true
				};
			},
			sendTyping: async (convoId: string, isTyping: boolean) => {
				calls.push({ method: 'sendTyping', args: [convoId, isTyping] });
			},
			uploadConversationAttachment: async (...args: unknown[]) => {
				calls.push({ method: 'uploadConversationAttachment', args });
				return {
					locator: 'at://did:web:chat.catbird.blue/space/convo|did:plc:alice|cid1',
					keyB64: 'ERERERERERERERERERERERERERERERERERERERERERE=',
					ivB64: 'IiIiIiIiIiIiIiIi',
					sha256: 'aa'.repeat(32),
					contentType: 'image/png',
					size: 4
				};
			},
			// 11 formal parameters matching upgraded catbird-mls-web (reply_js as arg 11).
			sendMediaAttachmentMessage: async (
				convoId: string,
				msgId: string,
				text: string,
				uploaded: unknown,
				width: number | null,
				height: number | null,
				altText: string | null,
				durationMs: number | null,
				waveform: number[] | null,
				transcript: string | null,
				replyJs: ReplyReference | null
			) => {
				calls.push({
					method: 'sendMediaAttachmentMessage',
					args: [
						convoId,
						msgId,
						text,
						uploaded,
						width,
						height,
						altText,
						durationMs,
						waveform,
						transcript,
						replyJs
					]
				});
				return {
					message_id: 'img-msg-1',
					conversation_id: convoId,
					sender_did: 'did:plc:alice',
					plaintext_json: JSON.stringify({
						version: 1,
						messageType: 'text',
						text,
						embed: {
							type: 'image',
							data: {
								blob_id: 'at://did:web:chat.catbird.blue/space/convo|did:plc:alice|cid1',
								key: 'ERERERERERERERERERERERERERERERERERERERERERE=',
								iv: 'IiIiIiIiIiIiIiIi',
								sha256: 'aa'.repeat(32),
								content_type: 'image/png',
								size: 4,
								width: 320,
								height: 240
							}
						},
						...(replyJs ? { reply: replyJs } : {})
					}),
					created_at_ms: Date.now(),
					seq: 3,
					is_own: true
				};
			},
			close: () => {}
		};

		Object.assign(globalThis, {
			catmosInteractionTestBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: mockClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosInteractionTestBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosInteractionTestBindings.client };'
		};
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				const source = modules[specifier];
				return source
					? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
					: nextResolve(specifier, context);
			}
		});
		t.after(() => {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosInteractionTestBindings');
		});

		await import(`../src/lib/mls-worker.ts?interactions=${Date.now()}`);
		const openResult = await workerApi.openUnifiedClient({
			accountDid: 'did:plc:alice',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'bb'.repeat(32),
			authToken: 'token-1'
		});
		assert.equal(openResult.supportsImageReplies, true);

		// 1. sendReaction must use typed client.sendReaction, never client.sendMessage
		await workerApi.sendReaction('convo-1', 'target-msg-1', '🔥', 'add');
		assert.equal(calls.filter((c) => c.method === 'sendMessage').length, 0);
		const reactionCall = calls.find((c) => c.method === 'sendReaction');
		assert.ok(reactionCall, 'expected client.sendReaction to be called');
		assert.equal(reactionCall.args[0], 'convo-1');
		assert.equal(typeof reactionCall.args[1], 'string');
		assert.equal(reactionCall.args[2], 'target-msg-1');
		assert.equal(reactionCall.args[3], '🔥');
		assert.equal(reactionCall.args[4], 'add');

		// 2. sendTyping must use signed client.sendTyping
		await workerApi.sendTyping('convo-1', true);
		await workerApi.sendTyping('convo-1', false);
		const typingCalls = calls.filter((c) => c.method === 'sendTyping');
		assert.equal(typingCalls.length, 2);
		assert.deepEqual(typingCalls[0].args, ['convo-1', true]);
		assert.deepEqual(typingCalls[1].args, ['convo-1', false]);

		// 3. sendImage forwards reply to sendMediaAttachmentMessage and projects reply on Message
		const reply: ReplyReference = {
			messageId: 'orig-1',
			senderDid: 'did:plc:bob',
			preview: 'Can you share a photo?'
		};
		const imgMsg = await workerApi.sendImage(
			'convo-1',
			'Here it is',
			new Uint8Array([1, 2, 3, 4]),
			'image/png',
			320,
			240,
			'sunset',
			reply
		);
		const mediaCall = calls.find((c) => c.method === 'sendMediaAttachmentMessage');
		assert.ok(mediaCall, 'expected client.sendMediaAttachmentMessage to be called');
		assert.deepEqual(mediaCall.args[10], reply);
		assert.equal(imgMsg.messageType, 'image');
		assert.equal(imgMsg.content, 'Here it is');
		assert.deepEqual(imgMsg.reply, reply);

		// 4. Received image message retains its reply reference across reload (getMessages + reconcileMessages)
		const receivedReply: ReplyReference = {
			messageId: 'alice-msg-99',
			senderDid: 'did:plc:alice',
			preview: 'Got a picture of the trail?'
		};
		storedRows.push({
			message_id: 'bob-img-reply-1',
			conversation_id: 'convo-1',
			sender_did: 'did:plc:bob',
			plaintext_json: JSON.stringify({
				version: 1,
				messageType: 'text',
				text: 'From the ridge',
				embed: {
					type: 'image',
					data: {
						blob_id: 'at://did:web:chat.catbird.blue/space/convo|did:plc:bob|cid2',
						key: 'ERERERERERERERERERERERERERERERERERERERERERE=',
						iv: 'IiIiIiIiIiIiIiIi',
						sha256: 'cc'.repeat(32),
						content_type: 'image/jpeg',
						size: 2048,
						width: 640,
						height: 480
					}
				},
				reply: receivedReply
			}),
			created_at_ms: 1_763_120_020_000,
			seq: 4,
			is_own: false
		});

		const reloaded = (await workerApi.getMessages('convo-1', undefined, false)) as Message[];
		const reconciled = reconcileMessages([], reloaded);
		assert.equal(reconciled.length, 1);
		assert.equal(reconciled[0].id, 'bob-img-reply-1');
		assert.equal(reconciled[0].isOwn, false);
		assert.equal(reconciled[0].messageType, 'image');
		assert.equal(reconciled[0].content, 'From the ridge');
		assert.ok(reconciled[0].image);
		assert.deepEqual(reconciled[0].reply, receivedReply);
	});

	it('gates image replies and keeps reaction fallback on pinned 10-arg WasmMlsClient without sendReaction', async (t) => {
		let workerApi!: WorkerApi;
		const sendMessageCalls: Array<[string, string, string]> = [];
		const uploadCalls: unknown[][] = [];
		const mediaCalls: unknown[][] = [];
		let storedRows: Array<Record<string, unknown>> = [];

		// Matches pinned catbird-mls-web 7550e4f7: sendMediaAttachmentMessage.length === 10, no sendReaction.
		const pinnedClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'aa'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listConversations: () => [],
			listConversationsDetailed: () => [],
			listMessages: () => storedRows,
			flushLabyrinthQueue: async () => 0,
			sendMessage: async (convoId: string, msgId: string, text: string) => {
				sendMessageCalls.push([convoId, msgId, text]);
				return {
					message_id: msgId,
					conversation_id: convoId,
					sender_did: 'did:plc:alice',
					plaintext_json: text,
					created_at_ms: Date.now(),
					seq: 1,
					is_own: true
				};
			},
			uploadConversationAttachment: async (...args: unknown[]) => {
				uploadCalls.push(args);
				return {
					locator: 'at://did:web:chat.catbird.blue/space/convo|did:plc:alice|cid3',
					keyB64: 'ERERERERERERERERERERERERERERERERERERERERERE=',
					ivB64: 'IiIiIiIiIiIiIiIi',
					sha256: 'dd'.repeat(32),
					contentType: 'image/png',
					size: 4
				};
			},
			// Exactly 10 formal parameters ending at transcript.
			sendMediaAttachmentMessage: async (
				convoId: string,
				msgId: string,
				text: string,
				uploaded: unknown,
				width: number | null,
				height: number | null,
				altText: string | null,
				durationMs: number | null,
				waveform: number[] | null,
				transcript: string | null
			) => {
				mediaCalls.push([
					convoId,
					msgId,
					text,
					uploaded,
					width,
					height,
					altText,
					durationMs,
					waveform,
					transcript
				]);
				return {
					message_id: msgId,
					conversation_id: convoId,
					sender_did: 'did:plc:alice',
					plaintext_json: JSON.stringify({
						version: 1,
						messageType: 'text',
						text,
						embed: {
							type: 'image',
							data: {
								blob_id: 'at://did:web:chat.catbird.blue/space/convo|did:plc:alice|cid3',
								key: 'ERERERERERERERERERERERERERERERERERERERERERE=',
								iv: 'IiIiIiIiIiIiIiIi',
								sha256: 'dd'.repeat(32),
								content_type: 'image/png',
								size: 4,
								width: 320,
								height: 240
							}
						}
					}),
					created_at_ms: Date.now(),
					seq: 2,
					is_own: true
				};
			},
			close: () => {}
		};

		Object.assign(globalThis, {
			catmosPinnedInterfaceBindings: {
				capture: (w: WorkerApi) => {
					workerApi = w;
				},
				client: pinnedClient
			}
		});

		const modules: Record<string, string> = {
			comlink: 'export const expose = globalThis.catmosPinnedInterfaceBindings.capture;',
			'catbird-mls-web':
				'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosPinnedInterfaceBindings.client };'
		};
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				const source = modules[specifier];
				return source
					? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
					: nextResolve(specifier, context);
			}
		});
		t.after(() => {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosPinnedInterfaceBindings');
		});

		await import(`../src/lib/mls-worker.ts?pinned-interactions=${Date.now()}`);
		const openResult = await workerApi.openUnifiedClient({
			accountDid: 'did:plc:alice',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'bb'.repeat(32),
			authToken: 'token-1'
		});
		assert.equal(openResult.supportsImageReplies, false);

		// 1. Reaction falls back to client.sendMessage with `text: ''` (compatible with pinned
		// catbird-mls-web 7550e4f7 canonical_labyrinth_frame_for_text and Catmos #118).
		await workerApi.sendReaction('convo-1', 'target-msg-1', '❤️', 'add');
		await workerApi.sendReaction('convo-1', 'target-msg-1', '❤️', 'remove');
		assert.equal(sendMessageCalls.length, 2);
		assert.deepEqual(JSON.parse(sendMessageCalls[0][2]), {
			version: 1,
			messageType: 'reaction',
			text: '',
			reaction: { messageId: 'target-msg-1', emoji: '❤️', action: 'add' }
		});
		assert.deepEqual(JSON.parse(sendMessageCalls[1][2]), {
			version: 1,
			messageType: 'reaction',
			text: '',
			reaction: { messageId: 'target-msg-1', emoji: '❤️', action: 'remove' }
		});

		// Verify realistic stored sender and receiver rows after reload (add + remove).
		const baseTargetRow = {
			message_id: 'target-msg-1',
			conversation_id: 'convo-1',
			sender_did: 'did:plc:bob',
			plaintext_json: JSON.stringify({ version: 1, messageType: 'text', text: 'hello' }),
			created_at_ms: 1_763_120_000_000,
			seq: 1,
			is_own: false
		};
		const senderAddRow = {
			message_id: sendMessageCalls[0][1],
			conversation_id: 'convo-1',
			sender_did: 'did:plc:alice',
			plaintext_json: sendMessageCalls[0][2],
			created_at_ms: 1_763_120_001_000,
			seq: 2,
			is_own: true
		};
		const senderRemoveRow = {
			message_id: sendMessageCalls[1][1],
			conversation_id: 'convo-1',
			sender_did: 'did:plc:alice',
			plaintext_json: sendMessageCalls[1][2],
			created_at_ms: 1_763_120_002_000,
			seq: 3,
			is_own: true
		};
		const receiverAddRow = {
			...senderAddRow,
			plaintext_json: JSON.stringify({ ...JSON.parse(sendMessageCalls[0][2]), backupPolicy: 1 }),
			is_own: false
		};
		const receiverRemoveRow = {
			...senderRemoveRow,
			plaintext_json: JSON.stringify({ ...JSON.parse(sendMessageCalls[1][2]), backupPolicy: 1 }),
			is_own: false
		};

		for (const [addRow, removeRow] of [
			[senderAddRow, senderRemoveRow],
			[receiverAddRow, receiverRemoveRow]
		]) {
			storedRows = [baseTargetRow, addRow];
			const reloadedAdd = (await workerApi.getMessages('convo-1', undefined, false)) as Message[];
			const reconciledAdd = reconcileMessages([], reloadedAdd);
			assert.deepEqual(
				reconciledAdd.map((m) => m.id),
				['target-msg-1']
			);
			assert.deepEqual(reconciledAdd[0].reactions, { '❤️': ['did:plc:alice'] });

			storedRows = [baseTargetRow, addRow, removeRow];
			const reloadedRemove = (await workerApi.getMessages(
				'convo-1',
				undefined,
				false
			)) as Message[];
			const reconciledRemove = reconcileMessages([], reloadedRemove);
			assert.deepEqual(
				reconciledRemove.map((m) => m.id),
				['target-msg-1']
			);
			assert.deepEqual(reconciledRemove[0].reactions, {});
		}
		storedRows = [];

		// 2. Image reply is rejected before uploading on a 10-arg client (never silently dropped)
		await assert.rejects(
			workerApi.sendImage(
				'convo-1',
				'Should not drop reply',
				new Uint8Array([1, 2, 3, 4]),
				'image/png',
				320,
				240,
				'alt',
				{ messageId: 'orig-1', senderDid: 'did:plc:bob', preview: 'hello' }
			),
			/Image replies are not supported/
		);
		assert.equal(uploadCalls.length, 0);
		assert.equal(mediaCalls.length, 0);

		// 3. Plain image (without reply) still works via the 10-arg method
		const plainImg = await workerApi.sendImage(
			'convo-1',
			'Plain caption',
			new Uint8Array([1, 2, 3, 4]),
			'image/png',
			320,
			240,
			'alt'
		);
		assert.equal(uploadCalls.length, 1);
		assert.equal(mediaCalls.length, 1);
		assert.equal(plainImg.messageType, 'image');
		assert.equal(plainImg.reply, undefined);
	});

	it('messages.sendImage preserves reply on optimistic bubbles, sends it to worker, and keeps it on retry', async (t) => {
		const sentReplies: Array<ReplyReference | undefined> = [];
		const persisted: Message[] = [];
		let failFirst = true;

		__setWorkerFactoryForTests(() => ({
			worker: {
				openUnifiedClient: async () => ({}),
				getMessages: async () => persisted,
				sendImage: async (
					convoId: string,
					content: string,
					_data: Uint8Array,
					_contentType: string,
					_width: number,
					_height: number,
					_altText?: string,
					reply?: ReplyReference
				): Promise<Message> => {
					sentReplies.push(reply);
					if (failFirst) {
						failFirst = false;
						throw new Error('temporary upload error');
					}
					const msg: Message = {
						id: 'persisted-img-1',
						conversationId: convoId,
						senderDid: 'did:plc:alice',
						senderHandle: '',
						content,
						timestamp: new Date().toISOString(),
						sequenceNumber: 10,
						status: 'sent',
						isOwn: true,
						messageType: 'image',
						reply
					};
					persisted.push(msg);
					return msg;
				}
			} as unknown as import('comlink').Remote<WorkerApi>
		}));
		t.after(() => {
			__setWorkerFactoryForTests(null);
			messages.reset();
		});

		const prepared: PreparedImageUpload = {
			data: new Uint8Array([1, 2, 3]),
			contentType: 'image/png',
			width: 100,
			height: 100,
			previewUrl: 'blob:preview-1',
			altText: 'photo'
		};
		const reply: ReplyReference = {
			messageId: 'm-parent',
			senderDid: 'did:plc:bob',
			preview: 'Send that pic!'
		};

		// First attempt fails -> optimistic failed bubble still retains reply
		await messages.sendImage('convo-reply-img', 'caption', prepared, reply);
		const afterFail = get(messages).byConversation.get('convo-reply-img') ?? [];
		assert.equal(afterFail.length, 1);
		assert.equal(afterFail[0].status, 'failed');
		assert.deepEqual(afterFail[0].reply, reply);
		assert.deepEqual(sentReplies, [reply]);

		// Retry succeeds -> reply is sent again and persisted on the confirmed bubble
		await messages.retryMessage('convo-reply-img', afterFail[0].id);
		const afterRetry = get(messages).byConversation.get('convo-reply-img') ?? [];
		assert.equal(afterRetry.length, 1);
		assert.equal(afterRetry[0].id, 'persisted-img-1');
		assert.equal(afterRetry[0].status, 'sent');
		assert.deepEqual(afterRetry[0].reply, reply);
		assert.deepEqual(sentReplies, [reply, reply]);
	});

	it('regression: checks the browser package actual public interface and keeps worker gating aligned', async (t) => {
		// 1. Always verify against the committed pinned catbird-mls-web declaration.
		const dtsPath = path.join(CATMOS_ROOT, 'src/lib/types/catbird-mls-web.d.ts');
		const dts = fs.readFileSync(dtsPath, 'utf8');
		const sendMediaMatch = dts.match(/sendMediaAttachmentMessage\(([^)]*)\)/);
		assert.ok(sendMediaMatch, 'pinned declaration must declare sendMediaAttachmentMessage');
		const declaredParams = sendMediaMatch[1]
			.split(',')
			.map((param) => param.trim())
			.filter(Boolean);
		assert.equal(
			declaredParams.length,
			11,
			'pinned catbird-mls-web sendMediaAttachmentMessage accepts 11 arguments through reply_js'
		);
		assert.match(declaredParams[9], /^transcript\b/);
		assert.match(declaredParams[10], /^reply_js\b/);
		assert.equal(
			/\bsendReaction\s*\(/.test(dts),
			true,
			'pinned catbird-mls-web declaration exposes sendReaction'
		);

		// Verify mls-worker.ts no longer hides the 10-arg vs 11-arg mismatch behind a cast.
		const workerSrc = fs.readFileSync(path.join(CATMOS_ROOT, 'src/lib/mls-worker.ts'), 'utf8');
		assert.doesNotMatch(workerSrc, /\bmediaClient\.sendMediaAttachmentMessage\b/);
		assert.match(workerSrc, /\bwasmClientSupportsImageReplies\b/);

		// Load the exported capability helper from mls-worker.ts using a lightweight stub.
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				if (specifier === 'comlink') {
					return {
						url: 'data:text/javascript,' + encodeURIComponent('export const expose = () => {};'),
						shortCircuit: true
					};
				}
				if (specifier === 'catbird-mls-web') {
					return {
						url:
							'data:text/javascript,' +
							encodeURIComponent('export default async function init() {}'),
						shortCircuit: true
					};
				}
				return nextResolve(specifier, context);
			}
		});
		t.after(() => hooks.deregister());

		const { MEDIA_ATTACHMENT_REPLY_ARITY, wasmClientSupportsImageReplies } = (await import(
			`../src/lib/mls-worker.ts?iface-check=${Date.now()}`
		)) as typeof import('../src/lib/mls-worker.ts');

		assert.equal(MEDIA_ATTACHMENT_REPLY_ARITY, 11);
		assert.equal(
			wasmClientSupportsImageReplies({
				sendMediaAttachmentMessage: (
					_a: unknown,
					_b: unknown,
					_c: unknown,
					_d: unknown,
					_e: unknown,
					_f: unknown,
					_g: unknown,
					_h: unknown,
					_i: unknown,
					_j: unknown
				) => {}
			}),
			false
		);
		assert.equal(
			wasmClientSupportsImageReplies({
				sendMediaAttachmentMessage: (
					_a: unknown,
					_b: unknown,
					_c: unknown,
					_d: unknown,
					_e: unknown,
					_f: unknown,
					_g: unknown,
					_h: unknown,
					_i: unknown,
					_j: unknown,
					_k: unknown
				) => {}
			}),
			true
		);

		// 2. When the generated JS browser package is present on disk, inspect its actual WasmMlsClient.prototype.
		if (fs.existsSync(wasmPkgEntry)) {
			const pkg = (await import(pathToFileURL(wasmPkgEntry).href)) as {
				WasmMlsClient?: { prototype?: Record<string, unknown> };
			};
			const proto = pkg.WasmMlsClient?.prototype;
			assert.ok(proto, 'catbird-mls-web package must export WasmMlsClient.prototype');
			assert.equal(
				typeof proto.sendMediaAttachmentMessage,
				'function',
				'WasmMlsClient.prototype.sendMediaAttachmentMessage must be a function'
			);
			const actualArity = (proto.sendMediaAttachmentMessage as (...args: unknown[]) => unknown)
				.length;
			const actualSupportsImageReplies = wasmClientSupportsImageReplies(proto);
			assert.equal(actualSupportsImageReplies, actualArity >= MEDIA_ATTACHMENT_REPLY_ARITY);
			assert.equal(
				resolveRuntimeCapabilities({
					isTauri: false,
					hasImageRepliesSupport: actualSupportsImageReplies
				}).imageReplies,
				actualSupportsImageReplies
			);
			// sendReaction is optional on older pinned packages and feature-detected at runtime.
			assert.ok(
				typeof proto.sendReaction === 'function' || typeof proto.sendReaction === 'undefined'
			);
		}
	});
});
