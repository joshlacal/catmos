import assert from 'node:assert/strict';
import { test } from 'node:test';
import { controlPayloadPreview } from '../src/lib/chat-payload.ts';
import { extractMessageDetails } from '../src/lib/message-embed.ts';
import { foldReactionRows } from '../src/lib/message-window.ts';
import { extractMessagePreview } from '../src/lib/stores/conversations.ts';
import type { Message } from '../src/lib/tauri.ts';

const target = '032abf74-1111-2222-3333-444455556666';
const reactionJson = (action: string, id = target) =>
	JSON.stringify({
		backupPolicy: 1,
		messageType: 'reaction',
		reaction: { action, emoji: '❤️', messageId: id },
		version: 1
	});

function msg(id: string, seq: number, extra: Partial<Message> = {}): Message {
	return {
		id,
		conversationId: 'c',
		senderDid: 'did:plc:alice',
		senderHandle: '',
		content: 'hi',
		timestamp: new Date(seq * 1000).toISOString(),
		sequenceNumber: seq,
		status: 'delivered',
		messageType: 'text',
		...extra
	};
}

function reactionRow(id: string, seq: number, senderDid: string, action: string, mid = target): Message {
	const d = extractMessageDetails(reactionJson(action, mid));
	return msg(id, seq, { senderDid, ...d } as Partial<Message>);
}

test('reaction payload parses into a reaction row, not text', () => {
	const d = extractMessageDetails(reactionJson('add'));
	assert.equal(d.messageType, 'reaction');
	assert.deepEqual(d.reaction, { messageId: target, emoji: '❤️', action: 'add' });
	assert.ok(!d.content.includes('{'));
	assert.equal(extractMessageDetails(reactionJson('remove')).content, '');
});

test('unknown messageType payloads never become raw JSON', () => {
	const d = extractMessageDetails(JSON.stringify({ version: 1, messageType: 'wibble', x: 1 }));
	assert.equal(d.messageType, 'control');
	assert.equal(d.content, '');
	assert.equal(extractMessageDetails(JSON.stringify({ messageType: 'readReceipt' })).messageType, 'control');
	assert.equal(
		extractMessageDetails(JSON.stringify({ messageType: 'adminAction' })).content,
		'Group settings updated'
	);
	// Ordinary text is unchanged.
	assert.equal(extractMessageDetails(JSON.stringify({ messageType: 'text', text: 'yo' })).content, 'yo');
});

test('previews use words or skip', () => {
	assert.equal(controlPayloadPreview(reactionJson('add')), 'Reacted ❤️ to a message');
	assert.equal(controlPayloadPreview(reactionJson('remove')), null);
	assert.equal(controlPayloadPreview(JSON.stringify({ messageType: 'typing' })), null);
	assert.equal(controlPayloadPreview(JSON.stringify({ messageType: 'text', text: 'a' })), undefined);
	assert.equal(extractMessagePreview(reactionJson('add')), 'Reacted ❤️ to a message');
	assert.equal(extractMessagePreview(reactionJson('remove')), '');
	assert.equal(extractMessagePreview(JSON.stringify({ messageType: 'wibble' })), '');
});

test('reaction rows fold onto their target and leave the timeline', () => {
	const rows = [
		msg(target, 1),
		reactionRow('r1', 2, 'did:plc:bob', 'add'),
		reactionRow('r2', 3, 'did:plc:carol', 'add'),
		reactionRow('r3', 4, 'did:plc:bob', 'remove'),
		msg('m2', 5)
	];
	const out = foldReactionRows(rows);
	assert.deepEqual(out.map((m) => m.id), [target, 'm2']);
	assert.deepEqual(out[0].reactions, { '❤️': ['did:plc:carol'] });
});

test('reaction with a missing target is ignored, never a bubble', () => {
	const out = foldReactionRows([msg('m1', 1), reactionRow('r1', 2, 'did:plc:bob', 'add', 'missing')]);
	assert.deepEqual(out.map((m) => m.id), ['m1']);
	assert.equal(out[0].reactions, undefined);
});

test('rows with no readable content are hidden (desktop reaction rows arrive as empty text)', () => {
	const out = foldReactionRows([msg('m1', 1), msg('m2', 2, { content: '' }), msg('m3', 3, { messageType: 'control', content: '' })]);
	assert.deepEqual(out.map((m) => m.id), ['m1']);
});
