import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { describe, it } from 'node:test';
import { get } from 'svelte/store';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import type { Message, PreparedImageUpload, ReplyReference } from '../src/lib/tauri.ts';
import { messages } from '../src/lib/stores/messages.ts';
import { __setWorkerFactoryForTests } from '../src/lib/wasm.ts';

describe('Typed WASM interactions, image replies, and signed typing transport', () => {
	it('routes worker sendReaction, sendTyping, and sendImage with reply to typed WASM methods', async (t) => {
		let workerApi!: WorkerApi;
		const calls: Array<{ method: string; args: unknown[] }> = [];

		const mockClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'aa'.repeat(32),
			setAuthToken: () => {},
			bindPetrelAuth: () => {},
			clearPetrelAuth: () => {},
			listConversations: () => [],
			listConversationsDetailed: () => [],
			listMessages: () => [],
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
			sendReaction: async (...args: unknown[]) => {
				calls.push({ method: 'sendReaction', args });
				return {
					messageId: String(args[1]),
					conversationId: String(args[0]),
					senderDid: 'did:plc:alice',
					plaintextJson: JSON.stringify({
						version: 1,
						messageType: 'reaction',
						reaction: {
							messageId: String(args[2]),
							emoji: String(args[3]),
							action: String(args[4])
						}
					}),
					createdAtMs: Date.now(),
					seq: 2,
					isOwn: true
				};
			},
			sendTyping: async (...args: unknown[]) => {
				calls.push({ method: 'sendTyping', args });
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
			sendMediaAttachmentMessage: async (...args: unknown[]) => {
				calls.push({ method: 'sendMediaAttachmentMessage', args });
				const replyArg = args[10] as ReplyReference | null;
				return {
					message_id: 'img-msg-1',
					conversation_id: String(args[0]),
					sender_did: 'did:plc:alice',
					plaintext_json: JSON.stringify({
						version: 1,
						messageType: 'text',
						text: String(args[2]),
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
						...(replyArg ? { reply: replyArg } : {})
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
		await workerApi.openUnifiedClient({
			accountDid: 'did:plc:alice',
			deviceId: '00000000-0000-4000-8000-000000000001',
			homeDsDid: 'did:web:chat.catbird.blue',
			homeDsEndpoint: 'https://chat.catbird.blue',
			pdsEndpoint: 'https://pds.test',
			dbKeyHex: 'bb'.repeat(32),
			authToken: 'token-1'
		});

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
			size: 3,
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
});
