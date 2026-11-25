import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { conversations, extractMessagePreview } from '$lib/stores/conversations';
import { registerDevTransport, type Conversation } from '$lib/wasm';

function makeConvo(overrides: Partial<Conversation> & { id: string }): Conversation {
	return {
		groupId: `group-${overrides.id}`,
		displayName: overrides.id,
		members: ['did:plc:alice', 'did:plc:bob'],
		unreadCount: 0,
		isGroup: false,
		...overrides
	};
}

describe('extractMessagePreview', () => {
	it('returns normalized plain text for normal messages', () => {
		expect(extractMessagePreview('  Hello\n  world  ')).toBe('Hello world');
		expect(extractMessagePreview('')).toBe('');
	});

	it('unwraps JSON reply envelopes without leaking raw JSON', () => {
		const payload = JSON.stringify({
			text: 'Sounds good to me!',
			reply: { messageId: 'm1', senderDid: 'did:plc:bob', preview: 'Original' }
		});
		expect(extractMessagePreview(payload)).toBe('Sounds good to me!');
	});

	it('falls back safely on malformed JSON starting with brace', () => {
		expect(extractMessagePreview('{not valid json')).toBe('{not valid json');
	});
});

describe('conversations store', () => {
	beforeEach(() => {
		registerDevTransport(null);
		conversations.reset();
	});

	afterEach(() => {
		registerDevTransport(null);
		conversations.reset();
	});

	it('surfaces errors on failed load and recovers on retry', async () => {
		let shouldFail = true;
		registerDevTransport({
			getConversations: async () => {
				if (shouldFail) throw new Error('Delivery service unreachable');
				return [
					makeConvo({
						id: 'c1',
						displayName: 'Core',
						lastMessage: JSON.stringify({ text: 'Reply body', reply: { messageId: 'x' } }),
						lastMessageAt: '2026-11-25T10:00:00.000Z'
					})
				];
			}
		});

		await conversations.load();
		expect(get(conversations).loading).toBe(false);
		expect(get(conversations).error).toBe('Delivery service unreachable');
		expect(get(conversations).items).toEqual([]);

		shouldFail = false;
		await conversations.load();
		expect(get(conversations).error).toBeNull();
		expect(get(conversations).items).toHaveLength(1);
		expect(get(conversations).items[0].lastMessage).toBe('Reply body');
	});

	it('updates preview, timestamp, unreadCount, and sorting on applyMessageActivity', async () => {
		registerDevTransport({
			getConversations: async () => [
				makeConvo({
					id: 'c-top',
					displayName: 'Top',
					lastMessage: 'Earlier top',
					lastMessageAt: '2026-11-25T10:00:00.000Z',
					unreadCount: 0
				}),
				makeConvo({
					id: 'c-bottom',
					displayName: 'Bottom',
					lastMessage: 'Old',
					lastMessageAt: '2026-11-25T09:00:00.000Z',
					unreadCount: 1
				})
			]
		});

		await conversations.load();
		conversations.select('c-top');

		// Incoming message on unselected conversation increments unread and moves to top
		conversations.applyMessageActivity('c-bottom', {
			text: JSON.stringify({ text: 'Fresh reply', reply: { messageId: 'm0' } }),
			timestamp: '2026-11-25T11:00:00.000Z',
			isOwn: false
		});

		const afterIncoming = get(conversations).items;
		expect(afterIncoming[0].id).toBe('c-bottom');
		expect(afterIncoming[0].lastMessage).toBe('Fresh reply');
		expect(afterIncoming[0].unreadCount).toBe(2);

		// Own message on selected conversation keeps unreadCount at 0 and moves back to top
		conversations.applyMessageActivity('c-top', {
			text: 'My newest message',
			timestamp: '2026-11-25T12:00:00.000Z',
			isOwn: true
		});

		const afterOwn = get(conversations).items;
		expect(afterOwn[0].id).toBe('c-top');
		expect(afterOwn[0].lastMessage).toBe('My newest message');
		expect(afterOwn[0].unreadCount).toBe(0);
	});
});
