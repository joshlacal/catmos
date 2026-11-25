import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { auth, resetSession, validateLoginIdentifier } from '$lib/stores/auth';
import { conversations } from '$lib/stores/conversations';
import { messages } from '$lib/stores/messages';
import { profiles } from '$lib/stores/profiles';
import { quarantine } from '$lib/stores/quarantine';
import { connection } from '$lib/stores/connection';
import { drafts } from '$lib/stores/drafts';
import { getCursor, saveCursor } from '$lib/stores/cursors';
import { registerDevTransport } from '$lib/wasm';

describe('validateLoginIdentifier', () => {
	it('accepts valid ATProto handles and normalizes leading @ and case', () => {
		expect(validateLoginIdentifier('alice.bsky.social')).toEqual({
			ok: true,
			identifier: 'alice.bsky.social'
		});
		expect(validateLoginIdentifier('  @Alice.Bsky.Social  ')).toEqual({
			ok: true,
			identifier: 'alice.bsky.social'
		});
		expect(validateLoginIdentifier('sub.domain.catbird.blue')).toEqual({
			ok: true,
			identifier: 'sub.domain.catbird.blue'
		});
	});

	it('accepts valid did:plc and did:web identifiers and preserves case', () => {
		expect(validateLoginIdentifier('did:plc:ewvi7nxzyoun6zhxrhs64oiz')).toEqual({
			ok: true,
			identifier: 'did:plc:ewvi7nxzyoun6zhxrhs64oiz'
		});
		expect(validateLoginIdentifier('  did:web:Chat.Catbird.Blue  ')).toEqual({
			ok: true,
			identifier: 'did:web:Chat.Catbird.Blue'
		});
	});

	it('rejects empty, whitespace, emails, internal spaces, and malformed syntax', () => {
		expect(validateLoginIdentifier('')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('   ')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('@')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('alice@example.com')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('@alice@example.com')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('alice bsky.social')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('alice')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('alice.123')).toMatchObject({ ok: false });
		expect(validateLoginIdentifier('did:invalid:foo')).toMatchObject({ ok: false });
	});
});

describe('auth store lifecycle', () => {
	beforeEach(() => {
		localStorage.clear();
		sessionStorage.clear();
		registerDevTransport(null);
		resetSession();
	});

	afterEach(() => {
		registerDevTransport(null);
		resetSession();
	});

	it('blocks invalid identifiers in startLogin without calling transport', async () => {
		const startLoginSpy = vi.fn(async () => {});
		registerDevTransport({ startLogin: startLoginSpy });

		await auth.startLogin('   ');

		expect(startLoginSpy).not.toHaveBeenCalled();
		expect(get(auth).error).toBeTruthy();
		expect(get(auth).waitingForOAuth).toBe(false);

		await auth.startLogin('user@example.com');
		expect(startLoginSpy).not.toHaveBeenCalled();
		expect(get(auth).error?.toLowerCase()).toContain('email');
	});

	it('propagates errors from completeOAuthCallback instead of swallowing them', async () => {
		registerDevTransport({
			completeLogin: async () => {
				throw new Error('Clean storage initialization incomplete; explicit reset required');
			}
		});

		await expect(auth.completeOAuthCallback('sess-123')).rejects.toThrow(
			/explicit reset required/i
		);

		const state = get(auth);
		expect(state.user).toBeNull();
		expect(state.loading).toBe(false);
		expect(state.error).toContain('explicit reset required');
	});

	it('completes OAuth callback cleanly and fetches own profile', async () => {
		registerDevTransport({
			completeLogin: async () => ({
				did: 'did:plc:alice123',
				handle: 'alice.bsky.social'
			}),
			getProfiles: async () => [
				{
					did: 'did:plc:alice123',
					handle: 'alice.bsky.social',
					displayName: 'Alice'
				}
			]
		});

		const user = await auth.completeOAuthCallback('sess-ok');
		expect(user.did).toBe('did:plc:alice123');
		expect(user.displayName).toBe('Alice');
		expect(get(auth).user?.displayName).toBe('Alice');
		expect(get(auth).error).toBeNull();
	});

	it('resets all dependent stores and calls unsubscribeAllEvents on logout', async () => {
		const unsubscribeAllSpy = vi.fn(async () => {});
		const logoutSpy = vi.fn(async () => {});
		registerDevTransport({
			logout: logoutSpy,
			unsubscribeAllEvents: unsubscribeAllSpy,
			getConversations: async () => [
				{
					id: 'c1',
					groupId: 'g1',
					displayName: 'Group 1',
					members: ['did:plc:alice123'],
					unreadCount: 1,
					isGroup: true
				}
			]
		});

		auth.setUser({ did: 'did:plc:alice123', handle: 'alice.bsky.social' });
		await conversations.load();
		conversations.select('c1');
		messages.addIncoming({
			id: 'm1',
			conversationId: 'c1',
			senderDid: 'did:plc:bob',
			senderHandle: 'bob.bsky.social',
			content: 'hi',
			timestamp: '2026-11-25T10:00:00.000Z',
			sequenceNumber: 1,
			status: 'delivered'
		});
		profiles.setProfile({ did: 'did:plc:bob', handle: 'bob.bsky.social', displayName: 'Bob' });
		quarantine.applyEnteredEvent({
			convoId: 'c1',
			reasonTag: 'peer_bad_commit',
			suspectedDids: ['did:plc:bob']
		});
		drafts.setDraft('c1', 'unsent text');
		saveCursor('c1', 'm1');
		connection.setConnected();

		await auth.logout();

		expect(logoutSpy).toHaveBeenCalledTimes(1);
		expect(unsubscribeAllSpy).toHaveBeenCalledTimes(1);
		expect(get(auth).user).toBeNull();
		expect(get(conversations).items).toEqual([]);
		expect(get(conversations).selectedId).toBeNull();
		expect(get(messages).byConversation.size).toBe(0);
		expect(get(profiles).cache.size).toBe(0);
		expect(get(quarantine)).toEqual({});
		expect(drafts.getDraft('c1')).toBe('');
		expect(getCursor('c1')).toBeNull();
		expect(get(connection).state).toBe('connecting');
	});
});
