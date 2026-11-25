import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { auth, resetSession } from '$lib/stores/auth';
import { messages } from '$lib/stores/messages';
import { registerDevTransport, type Message } from '$lib/wasm';

const CONVO_ID = 'convo-test';

function makeServerMessage(id: string, seq: number, content = id): Message {
	return {
		id,
		conversationId: CONVO_ID,
		senderDid: 'did:plc:alice',
		senderHandle: 'alice.bsky.social',
		content,
		timestamp: `2026-11-25T10:00:${String(seq).padStart(2, '0')}.000Z`,
		sequenceNumber: seq,
		status: 'sent',
		messageType: 'text'
	};
}

describe('messages store', () => {
	beforeEach(() => {
		registerDevTransport(null);
		resetSession();
		auth.setUser({ did: 'did:plc:alice', handle: 'alice.bsky.social' });
	});

	afterEach(() => {
		registerDevTransport(null);
		resetSession();
	});

	it('populates optimistic senderDid from signed-in user and assigns unique temp IDs on same-ms sends', async () => {
		const resolvers: Array<(m: Message) => void> = [];
		registerDevTransport({
			sendMessage: () =>
				new Promise<Message>((resolve) => {
					resolvers.push(resolve);
				})
		});

		const p1 = messages.send(CONVO_ID, 'first');
		const p2 = messages.send(CONVO_ID, 'second');

		const list = get(messages).byConversation.get(CONVO_ID) ?? [];
		expect(list).toHaveLength(2);
		expect(list[0].senderDid).toBe('did:plc:alice');
		expect(list[1].senderDid).toBe('did:plc:alice');
		expect(list[0].id).toMatch(/^temp-/);
		expect(list[1].id).toMatch(/^temp-/);
		expect(list[0].id).not.toBe(list[1].id);

		resolvers[0](makeServerMessage('srv-1', 1, 'first'));
		resolvers[1](makeServerMessage('srv-2', 2, 'second'));
		await Promise.all([p1, p2]);

		const finalList = get(messages).byConversation.get(CONVO_ID) ?? [];
		expect(finalList.map((m) => m.id)).toEqual(['srv-1', 'srv-2']);
	});

	it('supports retryMessage and deleteFailedMessage after send failures', async () => {
		let failNext = true;
		registerDevTransport({
			sendMessage: async (_convoId, content) => {
				if (failNext) throw new Error('Offline timeout');
				return makeServerMessage('srv-retried', 5, content);
			}
		});

		await messages.send(CONVO_ID, 'Retry me');
		let list = get(messages).byConversation.get(CONVO_ID) ?? [];
		expect(list).toHaveLength(1);
		expect(list[0].status).toBe('failed');
		expect(list[0].error).toBe('Offline timeout');
		expect(list[0].senderDid).toBe('did:plc:alice');

		const failedId = list[0].id;
		failNext = false;
		await messages.retryMessage(CONVO_ID, failedId);

		list = get(messages).byConversation.get(CONVO_ID) ?? [];
		expect(list).toHaveLength(1);
		expect(list[0].id).toBe('srv-retried');
		expect(list[0].status).toBe('sent');

		// Test deleting a failed message
		failNext = true;
		await messages.send(CONVO_ID, 'Discard me');
		list = get(messages).byConversation.get(CONVO_ID) ?? [];
		const toDelete = list.find((m) => m.status === 'failed');
		expect(toDelete).toBeDefined();

		messages.deleteFailedMessage(CONVO_ID, toDelete!.id);
		const afterDelete = get(messages).byConversation.get(CONVO_ID) ?? [];
		expect(afterDelete.map((m) => m.id)).toEqual(['srv-retried']);
	});

	it('paginates older messages via loadOlder and marks hasMore false when exhausted', async () => {
		const getMessagesSpy = vi.fn(async (_convoId: string, before?: string) => {
			if (!before) return [makeServerMessage('m3', 3), makeServerMessage('m4', 4)];
			if (before === 'm3') return [makeServerMessage('m1', 1), makeServerMessage('m2', 2)];
			return [];
		});
		registerDevTransport({ getMessages: getMessagesSpy });

		await messages.load(CONVO_ID);
		expect(get(messages).hasMoreByConversation.get(CONVO_ID)).toBe(true);

		const firstAdded = await messages.loadOlder(CONVO_ID);
		expect(firstAdded).toBe(2);
		expect(getMessagesSpy).toHaveBeenCalledWith(CONVO_ID, 'm3');
		expect(get(messages).byConversation.get(CONVO_ID)?.map((m) => m.id)).toEqual([
			'm1',
			'm2',
			'm3',
			'm4'
		]);

		const secondAdded = await messages.loadOlder(CONVO_ID);
		expect(secondAdded).toBe(0);
		expect(get(messages).hasMoreByConversation.get(CONVO_ID)).toBe(false);
	});

	it('surfaces clean user-facing error when sendVoice is unsupported', async () => {
		registerDevTransport({
			sendVoice: async () => {
				throw new Error('Voice messages are not yet supported in this browser build.');
			}
		});

		await messages.sendVoice(CONVO_ID, new Uint8Array([1, 2, 3]), 1500, [0.4, 0.7]);
		const list = get(messages).byConversation.get(CONVO_ID) ?? [];
		expect(list).toHaveLength(1);
		expect(list[0].status).toBe('failed');
		expect(list[0].error).toContain('Voice messages are not yet supported');
	});

	it('clears all state on reset', async () => {
		registerDevTransport({
			getMessages: async () => [makeServerMessage('m1', 1)]
		});

		await messages.load(CONVO_ID);
		expect(get(messages).byConversation.get(CONVO_ID)).toHaveLength(1);

		messages.reset();
		expect(get(messages).byConversation.size).toBe(0);
		expect(get(messages).hasMoreByConversation.size).toBe(0);
		expect(get(messages).errorByConversation.size).toBe(0);
	});
});
