import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, beforeEach, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { get } from 'svelte/store';
import type { Remote } from 'comlink';

import { REQUIRED_LABYRINTH_OAUTH_SCOPES, setMlsOptedInForDid } from '../src/lib/labyrinth-ui.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
import { messages } from '../src/lib/stores/messages.ts';
import type { Message } from '../src/lib/tauri.ts';
import { WASM_TRAP_MESSAGE } from '../src/lib/wasm-recovery.ts';
import {
	__getWorkerStateForTests,
	__restoreAuthOnNextOpenForTests,
	__setWorkerFactoryForTests,
	clearBrowserAuth,
	getConversations,
	getGroupMembers,
	getMessages,
	logout,
	persistBrowserAuth,
	sendMessage,
	subscribeConversation,
	unsubscribeConversation
} from '../src/lib/wasm.ts';
import {
	accountDidHashHex,
	resetKeyStoreMemoryFallbackForTests
} from '../src/lib/webcrypto-keystore.ts';

class MemoryStorage implements Storage {
	#map = new Map<string, string>();
	get length(): number {
		return this.#map.size;
	}
	clear(): void {
		this.#map.clear();
	}
	getItem(key: string): string | null {
		return this.#map.get(key) ?? null;
	}
	key(index: number): string | null {
		return Array.from(this.#map.keys())[index] ?? null;
	}
	removeItem(key: string): void {
		this.#map.delete(key);
	}
	setItem(key: string, value: string): void {
		this.#map.set(key, String(value));
	}
}

const DID = 'did:plc:postlogintrap0001';
const SCOPES = [...REQUIRED_LABYRINTH_OAUTH_SCOPES];

interface RecordedWorker {
	index: number;
	terminated: boolean;
	calls: string[];
	subscribedRooms: string[];
}

function makeMessage(id: string, conversationId: string, content: string): Message {
	return {
		id,
		conversationId,
		senderDid: 'did:plc:peer0001',
		senderHandle: 'bob.example.test',
		content,
		timestamp: '2026-12-27T12:00:00.000Z',
		status: 'delivered',
		isOwn: false,
		messageType: 'text'
	};
}

describe('Centralized worker trap recovery and error translation', () => {
	beforeEach(() => {
		for (const name of ['localStorage', 'sessionStorage']) {
			Object.defineProperty(globalThis, name, {
				value: new MemoryStorage(),
				configurable: true,
				writable: true
			});
		}
		resetKeyStoreMemoryFallbackForTests();
		persistBrowserAuth(DID, 'petrel-oauth', {
			handle: 'alice.example.test',
			pds: 'https://pds.example.test',
			grantedScopes: SCOPES
		});
		setMlsOptedInForDid(DID, true);
		messages.setAccount(DID);
	});

	afterEach(async () => {
		messages.reset();
		await logout().catch(() => {});
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
	});

	it('terminates poisoned worker on post-login RuntimeError: unreachable, restores auth + open + subscriptions on next call', async () => {
		const workers: RecordedWorker[] = [];
		let trapNextGetMessages = false;

		__setWorkerFactoryForTests(() => {
			const record: RecordedWorker = {
				index: workers.length,
				terminated: false,
				calls: [],
				subscribedRooms: []
			};
			workers.push(record);

			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => {
					record.calls.push('oauthRestoreSession');
					return {
						did: DID,
						handle: 'alice.example.test',
						pds: 'https://pds.example.test',
						grantedScopes: SCOPES
					};
				},
				openUnifiedClient: async (params) => {
					record.calls.push('openUnifiedClient');
					return {
						accountDid: params.accountDid,
						accountDidHash: await accountDidHashHex(params.accountDid)
					};
				},
				subscribe: async (cid: string) => {
					record.calls.push(`subscribe:${cid}`);
					record.subscribedRooms.push(cid);
				},
				unsubscribe: async (cid: string) => {
					record.calls.push(`unsubscribe:${cid}`);
				},
				getMessages: (async (cid: string) => {
					record.calls.push(`getMessages:${cid}`);
					if (trapNextGetMessages) {
						trapNextGetMessages = false;
						throw new WebAssembly.RuntimeError('unreachable');
					}
					return [makeMessage('m-1', cid, 'Hello before trap')];
				}) as unknown as WorkerApi['getMessages']
			};

			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return {
				worker: worker as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						record.terminated = true;
					}
				}
			};
		});

		// Subscribe and load initial messages on worker #0
		await subscribeConversation(
			'room-1',
			() => {},
			() => {},
			() => {}
		);
		const initial = await getMessages('room-1');
		assert.equal(initial.length, 1);
		assert.equal(workers.length, 1);
		assert.deepEqual(workers[0].subscribedRooms, ['room-1']);

		// Simulate post-login trap on worker #0
		trapNextGetMessages = true;
		await assert.rejects(() => getMessages('room-1'), /unreachable/);

		assert.equal(workers[0].terminated, true, 'poisoned worker must be terminated immediately');
		assert.equal(__getWorkerStateForTests().hasWorker, false);
		assert.equal(__restoreAuthOnNextOpenForTests(), true);

		// Next post-login call spawns worker #1, restores OAuth, opens client, re-establishes subscriptions, and succeeds
		const recovered = await getMessages('room-1');
		assert.equal(recovered.length, 1);
		assert.equal(workers.length, 2);
		assert.equal(__restoreAuthOnNextOpenForTests(), false);
		assert.deepEqual(workers[1].calls.slice(0, 4), [
			'oauthRestoreSession',
			'openUnifiedClient',
			'subscribe:room-1',
			'getMessages:room-1'
		]);

		await unsubscribeConversation('room-1');
	});

	it('recovers from BorrowMutError on non-idempotent sendMessage without auto-retrying the send', async () => {
		const workers: RecordedWorker[] = [];
		let sendAttempts = 0;

		__setWorkerFactoryForTests(() => {
			const record: RecordedWorker = {
				index: workers.length,
				terminated: false,
				calls: [],
				subscribedRooms: []
			};
			workers.push(record);

			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => {
					record.calls.push('oauthRestoreSession');
					return {
						did: DID,
						handle: 'alice.example.test',
						pds: 'https://pds.example.test',
						grantedScopes: SCOPES
					};
				},
				openUnifiedClient: async (params) => {
					record.calls.push('openUnifiedClient');
					return {
						accountDid: params.accountDid,
						accountDidHash: await accountDidHashHex(params.accountDid)
					};
				},
				sendMessage: (async (cid: string, content: string) => {
					sendAttempts += 1;
					record.calls.push(`sendMessage:${cid}`);
					if (record.index === 0) {
						throw new Error('BorrowMutError: already mutably borrowed');
					}
					return makeMessage('m-sent', cid, content);
				}) as unknown as WorkerApi['sendMessage'],
				getMembers: async (cid: string) => {
					record.calls.push(`getMembers:${cid}`);
					return [];
				}
			};

			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return {
				worker: worker as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						record.terminated = true;
					}
				}
			};
		});

		await assert.rejects(() => sendMessage('room-2', 'do not double send'), /BorrowMutError/);
		assert.equal(sendAttempts, 1, 'sendMessage must never auto-retry after a trap');
		assert.equal(workers[0].terminated, true);
		assert.equal(__restoreAuthOnNextOpenForTests(), true);

		// Subsequent action succeeds on fresh worker
		const members = await getGroupMembers('room-2');
		assert.deepEqual(members, []);
		assert.equal(workers.length, 2);
		assert.deepEqual(workers[1].calls.slice(0, 3), [
			'oauthRestoreSession',
			'openUnifiedClient',
			'getMembers:room-2'
		]);
	});

	it('coalesces parallel post-login calls (getConversations) onto a single recovery open after a trap', async () => {
		const workers: RecordedWorker[] = [];

		__setWorkerFactoryForTests(() => {
			const record: RecordedWorker = {
				index: workers.length,
				terminated: false,
				calls: [],
				subscribedRooms: []
			};
			workers.push(record);

			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => {
					record.calls.push('oauthRestoreSession');
					return {
						did: DID,
						handle: 'alice.example.test',
						pds: 'https://pds.example.test',
						grantedScopes: SCOPES
					};
				},
				openUnifiedClient: async (params) => {
					record.calls.push('openUnifiedClient');
					return {
						accountDid: params.accountDid,
						accountDidHash: await accountDidHashHex(params.accountDid)
					};
				},
				listConversations: async () => {
					record.calls.push('listConversations');
					if (record.index === 0) throw new WebAssembly.RuntimeError('unreachable');
					return [];
				},
				listDirectRequests: async () => {
					record.calls.push('listDirectRequests');
					return [];
				}
			};

			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return {
				worker: worker as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						record.terminated = true;
					}
				}
			};
		});

		await assert.rejects(() => getConversations(false), /unreachable/);
		assert.equal(workers[0].terminated, true);

		// getConversations runs listConversations and listDirectRequests in Promise.all
		const convos = await getConversations(false);
		assert.deepEqual(convos, []);
		assert.equal(workers.length, 2);
		assert.equal(
			workers[1].calls.filter((c) => c === 'oauthRestoreSession').length,
			1,
			'parallel recovery calls must restore OAuth once'
		);
		assert.equal(
			workers[1].calls.filter((c) => c === 'openUnifiedClient').length,
			1,
			'parallel recovery calls must open unified client once'
		);
	});

	it('preserves rendered messages on refresh failure, translates the banner, and recovers on Retry (messages.load)', async () => {
		const workers: RecordedWorker[] = [];
		let failWithTrap = false;

		__setWorkerFactoryForTests(() => {
			const record: RecordedWorker = {
				index: workers.length,
				terminated: false,
				calls: [],
				subscribedRooms: []
			};
			workers.push(record);

			const api: Partial<WorkerApi> = {
				oauthRestoreSession: async () => {
					record.calls.push('oauthRestoreSession');
					return {
						did: DID,
						handle: 'alice.example.test',
						pds: 'https://pds.example.test',
						grantedScopes: SCOPES
					};
				},
				openUnifiedClient: async (params) => {
					record.calls.push('openUnifiedClient');
					return {
						accountDid: params.accountDid,
						accountDidHash: await accountDidHashHex(params.accountDid)
					};
				},
				getMessages: (async (cid: string) => {
					record.calls.push(`getMessages:${cid}`);
					if (failWithTrap) {
						failWithTrap = false;
						throw new WebAssembly.RuntimeError('unreachable');
					}
					return [
						makeMessage('m-1', cid, 'First loaded message'),
						makeMessage('m-2', cid, 'Second loaded message')
					];
				}) as unknown as WorkerApi['getMessages']
			};

			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return {
				worker: worker as unknown as Remote<WorkerApi>,
				rawWorker: {
					terminate() {
						record.terminated = true;
					}
				}
			};
		});

		await messages.load('room-retry');
		assert.equal(get(messages).byConversation.get('room-retry')?.length, 2);
		assert.equal(get(messages).errorByConversation.get('room-retry'), null);

		// Trigger a trap during refresh
		failWithTrap = true;
		await messages.refreshLocal('room-retry');

		const afterFail = get(messages);
		assert.deepEqual(
			afterFail.byConversation.get('room-retry')?.map((m) => m.id),
			['m-1', 'm-2'],
			'existing rendered messages must remain visible when refresh fails'
		);
		assert.equal(afterFail.errorByConversation.get('room-retry'), WASM_TRAP_MESSAGE);
		assert.equal(workers[0].terminated, true);

		// Clicking Retry in MessageList.svelte calls messages.load(conversation.id)
		await messages.load('room-retry');
		const afterRetry = get(messages);
		assert.equal(afterRetry.errorByConversation.get('room-retry'), null);
		assert.deepEqual(
			afterRetry.byConversation.get('room-retry')?.map((m) => m.id),
			['m-1', 'm-2']
		);
		assert.equal(workers.length, 2, 'Retry must run on a fresh worker');
	});

	it('attaches plain-language errorReason to failed optimistic messages in submit()', async () => {
		__setWorkerFactoryForTests(() => {
			const api: Partial<WorkerApi> = {
				openUnifiedClient: async (params) => ({
					accountDid: params.accountDid,
					accountDidHash: await accountDidHashHex(params.accountDid)
				}),
				sendMessage: async () => {
					throw new Error(
						'Internal error: POST blue.catbird.chat.sendMessage returned HTTP 429: {"error":"RateLimited"}'
					);
				}
			};
			const worker = new Proxy(api, {
				get: (target, name) =>
					name === 'then' ? undefined : (target[name as keyof WorkerApi] ?? (async () => null))
			});
			return { worker: worker as unknown as Remote<WorkerApi> };
		});

		await messages.send('room-send-fail', 'Hello there');
		const rows = get(messages).byConversation.get('room-send-fail') ?? [];
		assert.equal(rows.length, 1);
		assert.equal(rows[0].status, 'failed');
		assert.ok(rows[0].errorReason, 'failed message must include a plain-language errorReason');
		assert.match(rows[0].errorReason!, /Too many requests/i);
		assert.doesNotMatch(rows[0].errorReason!, /HTTP|POST|Internal error|\{/);
	});

	it('verifies UI components wire describeChatError, MessageBubble errorReason, and non-destructive +layout Retry', () => {
		const testsDir = path.dirname(fileURLToPath(import.meta.url));

		const inspectorSrc = fs.readFileSync(
			path.resolve(testsDir, '../src/lib/components/ConversationInspector.svelte'),
			'utf8'
		);
		assert.match(
			inspectorSrc,
			/import\s+\{\s*describeChatError\s*\}\s+from\s+['"]#lib\/chat-errors\.ts['"]/
		);
		const describeCalls = inspectorSrc.match(/describeChatError\(/g) ?? [];
		assert.ok(
			describeCalls.length >= 5,
			`expected all 5 ConversationInspector catch blocks to call describeChatError, found ${describeCalls.length}`
		);

		const bubbleSrc = fs.readFileSync(
			path.resolve(testsDir, '../src/lib/components/MessageBubble.svelte'),
			'utf8'
		);
		assert.match(bubbleSrc, /message\.errorReason\s*\|\|\s*['"]Not sent['"]/);

		const layoutSrc = fs.readFileSync(
			path.resolve(testsDir, '../src/routes/+layout.svelte'),
			'utf8'
		);
		assert.match(
			layoutSrc,
			/import\s+\{\s*describeChatError\s*\}\s+from\s+['"]#lib\/chat-errors\.ts['"]/
		);
		assert.doesNotMatch(layoutSrc, /Storage initialization failed/);
		const retryIdx = layoutSrc.indexOf('onclick={handleRetryInit}');
		const resetIdx = layoutSrc.indexOf('onclick={handleResetStorage}');
		assert.ok(retryIdx > 0, '+layout.svelte must render a Retry button');
		assert.ok(resetIdx > retryIdx, 'Retry button must appear before destructive Reset button');
	});
});
