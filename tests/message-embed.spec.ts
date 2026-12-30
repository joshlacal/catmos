import assert from 'node:assert/strict';
import test from 'node:test';
import {
	extractMessageDetails,
	isSafeAttachmentBlobId,
	sanitizeAttachmentBlobId,
	sanitizeAudioMime
} from '../src/lib/message-embed.ts';
import { foldReactionRows, isHiddenRow } from '../src/lib/message-window.ts';
import type { Message } from '../src/lib/tauri.ts';

// Payloads in the exact shape catbird-mls `MLSMessagePayload` serializes and
// Catbird iOS sends: embed = { type, data: { ...snake_case... } }.
const SPACE_LOCATOR =
	'at://did:web:chat.catbird.blue/space/blue.catbird.partridge.conversation/abc|did:plc:alice|bafyreiimg';

test('image embed in wire shape keeps the blob locator, keys and size', () => {
	const json = JSON.stringify({
		version: 1,
		messageType: 'text',
		text: 'Look!',
		embed: {
			type: 'image',
			data: {
				blob_id: SPACE_LOCATOR,
				key: 'ERERERERERERERERERERERERERERERERERERERERERE=',
				iv: 'IiIiIiIiIiIiIiIi',
				sha256: 'aa'.repeat(32),
				content_type: 'image/png',
				size: 1024,
				width: 640,
				height: 480,
				alt_text: 'sunset'
			}
		}
	});
	const d = extractMessageDetails(json);
	assert.equal(d.messageType, 'image');
	assert.equal(d.content, 'Look!');
	assert.ok(d.image);
	assert.equal(d.image.blobId, SPACE_LOCATOR);
	assert.equal(d.image.keyB64, 'ERERERERERERERERERERERERERERERERERERERERERE=');
	assert.equal(d.image.contentType, 'image/png');
	assert.equal(d.image.width, 640);
	assert.equal(d.image.height, 480);
	assert.equal(d.image.altText, 'sunset');
});

test('audio embed in wire shape decodes key, iv and duration', () => {
	const json = JSON.stringify({
		version: 1,
		messageType: 'text',
		embed: {
			type: 'audio',
			data: {
				blob_id: SPACE_LOCATOR,
				key: 'AQID',
				iv: 'BAUG',
				sha256: 'bb'.repeat(32),
				content_type: 'audio/mp4',
				size: 2048,
				duration_ms: 3500,
				waveform: [0.1, 0.5, 0.9]
			}
		}
	});
	const d = extractMessageDetails(json);
	assert.equal(d.messageType, 'voice');
	assert.ok(d.audio);
	assert.equal(d.audio.blobId, SPACE_LOCATOR);
	assert.deepEqual(Array.from(d.audio.key), [1, 2, 3]);
	assert.deepEqual(Array.from(d.audio.iv), [4, 5, 6]);
	assert.equal(d.audio.durationMs, 3500);
	assert.equal(d.audio.contentType, 'audio/mp4');
});

test('legacy flat camelCase image embed still parses', () => {
	const d = extractMessageDetails(
		JSON.stringify({
			text: '',
			embed: { type: 'image', blobId: 'b1', key: 'k', iv: 'i', contentType: 'image/gif', width: 2 }
		})
	);
	assert.equal(d.image?.blobId, 'b1');
	assert.equal(d.image?.contentType, 'image/gif');
	assert.equal(d.image?.width, 2);
});

test('post embed with no text surfaces as a card, not an empty bubble', () => {
	const d = extractMessageDetails(
		JSON.stringify({
			version: 1,
			messageType: 'text',
			embed: {
				type: 'post',
				data: { uri: 'at://did:plc:carol/app.bsky.feed.post/3kabc', author_did: 'did:plc:carol' }
			}
		})
	);
	assert.equal(d.content, '');
	assert.deepEqual(d.embed, {
		type: 'post',
		data: { uri: 'at://did:plc:carol/app.bsky.feed.post/3kabc', author_did: 'did:plc:carol' }
	});
});

test('link and gif embeds pass through; other kinds do not', () => {
	const link = extractMessageDetails(
		JSON.stringify({ text: 'see', embed: { type: 'link', data: { url: 'https://example.com' } } })
	);
	assert.equal(link.embed?.type, 'link');
	assert.equal(link.content, 'see');

	const gif = extractMessageDetails(
		JSON.stringify({ embed: { type: 'gif', data: { mp4_url: 'https://media.tenor.com/x.mp4' } } })
	);
	assert.equal(gif.embed?.data.mp4_url, 'https://media.tenor.com/x.mp4');

	const invite = extractMessageDetails(
		JSON.stringify({ text: 'hi', embed: { type: 'groupInvitation', data: {} } })
	);
	assert.equal(invite.embed, undefined);
	assert.equal(invite.content, 'hi');
});

test('plain text and malformed JSON are unchanged', () => {
	assert.deepEqual(extractMessageDetails(JSON.stringify({ messageType: 'text', text: 'hello' })), {
		messageType: 'text',
		content: 'hello'
	});
	assert.deepEqual(extractMessageDetails('not json'), { messageType: 'text', content: 'not json' });
});

test('image and audio embeds reject crafted URI schemes in blobId and normalize disallowed MIME types', () => {
	const craftedImg = extractMessageDetails(
		JSON.stringify({
			version: 1,
			messageType: 'text',
			embed: {
				type: 'image',
				data: {
					blob_id: 'data:image/svg+xml,<svg onload=alert(1)>',
					key: 'AQID',
					iv: 'BAUG',
					sha256: 'aa'.repeat(32),
					content_type: 'image/svg+xml',
					size: 64,
					width: 100,
					height: 100
				}
			}
		})
	);
	assert.equal(craftedImg.image?.blobId, '');
	assert.equal(craftedImg.image?.contentType, 'image/jpeg');

	const craftedAudio = extractMessageDetails(
		JSON.stringify({
			version: 1,
			messageType: 'text',
			embed: {
				type: 'audio',
				data: {
					blob_id: 'blob:https://catmos.catbird.blue/fake',
					key: 'AQID',
					iv: 'BAUG',
					sha256: 'bb'.repeat(32),
					content_type: 'text/html',
					size: 64,
					duration_ms: 1500,
					waveform: [0.5]
				}
			}
		})
	);
	assert.equal(craftedAudio.audio?.blobId, '');
	assert.equal(craftedAudio.audio?.contentType, 'audio/webm;codecs=opus');

	assert.equal(isSafeAttachmentBlobId('demo:voice-blob-1'), true);
	assert.equal(sanitizeAttachmentBlobId('javascript:alert(1)'), '');
	assert.equal(sanitizeAudioMime('audio/ogg; codecs=opus'), 'audio/ogg;codecs=opus');
	assert.equal(sanitizeAudioMime('image/svg+xml'), 'audio/webm;codecs=opus');
});

test('historical double-wrapped reaction payloads classify as reaction and fold cleanly', () => {
	const targetId = '032abf74-1111-2222-3333-444455556666';
	const innerAdd = JSON.stringify({
		version: 1,
		messageType: 'reaction',
		reaction: { messageId: targetId.toUpperCase(), emoji: '🎉', action: 'add' }
	});
	const innerRemove = JSON.stringify({
		version: 1,
		messageType: 'reaction',
		reaction: { messageId: targetId, emoji: '🎉', action: 'remove' }
	});

	// Shape 1: {"text": "{\"version\":1,\"messageType\":\"reaction\",...}"}
	const addDetails = extractMessageDetails(JSON.stringify({ text: innerAdd }));
	assert.equal(addDetails.messageType, 'reaction');
	assert.deepEqual(addDetails.reaction, { messageId: targetId, emoji: '🎉', action: 'add' });
	assert.equal(addDetails.content, 'Reacted 🎉 to a message');

	// Shape 2: {"version":1,"messageType":"text","text":"{\"version\":1,\"messageType\":\"reaction\",...}"}
	const rmDetails = extractMessageDetails(
		JSON.stringify({ version: 1, messageType: 'text', text: innerRemove })
	);
	assert.equal(rmDetails.messageType, 'reaction');
	assert.deepEqual(rmDetails.reaction, { messageId: targetId, emoji: '🎉', action: 'remove' });
	assert.equal(rmDetails.content, '');

	// Verify foldReactionRows & isHiddenRow hide and fold them onto the target message
	const baseMsg = (id: string, seq: number, extra: Partial<Message> = {}): Message => ({
		id,
		conversationId: 'c1',
		senderDid: 'did:plc:alice',
		senderHandle: '',
		content: 'hello',
		timestamp: new Date(seq * 1000).toISOString(),
		sequenceNumber: seq,
		status: 'delivered',
		messageType: 'text',
		...extra
	});
	const addRow = baseMsg('r-add', 2, {
		senderDid: 'did:plc:bob',
		...addDetails,
		messageType: addDetails.messageType as Message['messageType']
	});
	const rmRow = baseMsg('r-rm', 3, {
		senderDid: 'did:plc:bob',
		...rmDetails,
		messageType: rmDetails.messageType as Message['messageType']
	});
	assert.equal(isHiddenRow(addRow), true);
	assert.equal(isHiddenRow(rmRow), true);

	const foldedAdd = foldReactionRows([baseMsg(targetId, 1), addRow]);
	assert.deepEqual(
		foldedAdd.map((m) => m.id),
		[targetId]
	);
	assert.deepEqual(foldedAdd[0].reactions, { '🎉': ['did:plc:bob'] });

	const foldedRemove = foldReactionRows([baseMsg(targetId, 1), addRow, rmRow]);
	assert.deepEqual(
		foldedRemove.map((m) => m.id),
		[targetId]
	);
	assert.deepEqual(foldedRemove[0].reactions, {});
});

test('image embed with top-level reply preserves reply reference and plain caption', () => {
	const json = JSON.stringify({
		version: 1,
		messageType: 'text',
		text: 'Replying with a photo',
		embed: {
			type: 'image',
			data: {
				blob_id: SPACE_LOCATOR,
				key: 'ERERERERERERERERERERERERERERERERERERERERERE=',
				iv: 'IiIiIiIiIiIiIiIi',
				sha256: 'aa'.repeat(32),
				content_type: 'image/jpeg',
				size: 2048,
				width: 800,
				height: 600
			}
		},
		reply: {
			messageId: 'parent-1',
			senderDid: 'did:plc:bob',
			preview: 'Show me the view!'
		}
	});
	const d = extractMessageDetails(json);
	assert.equal(d.messageType, 'image');
	assert.equal(d.content, 'Replying with a photo');
	assert.ok(d.image);
	assert.deepEqual(d.reply, {
		messageId: 'parent-1',
		senderDid: 'did:plc:bob',
		preview: 'Show me the view!'
	});
});
