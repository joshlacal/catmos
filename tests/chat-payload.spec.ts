import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import {
	buildEditPayloadJson,
	buildTombstonePayloadJson,
	controlPayloadPreview,
	isSilentIncoming,
	MAX_EDIT_REPLACEMENT_BYTES
} from '../src/lib/chat-payload.ts';
import { extractMessageDetails } from '../src/lib/message-embed.ts';
import {
	foldMessageMutations,
	foldReactionRows,
	reconcileMessages
} from '../src/lib/message-window.ts';
import type { WorkerApi } from '../src/lib/mls-worker.ts';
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

function reactionRow(
	id: string,
	seq: number,
	senderDid: string,
	action: string,
	mid = target
): Message {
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
	assert.equal(
		extractMessageDetails(JSON.stringify({ messageType: 'readReceipt' })).messageType,
		'control'
	);
	assert.equal(
		extractMessageDetails(JSON.stringify({ messageType: 'adminAction' })).content,
		'Group settings updated'
	);
	// Ordinary text is unchanged.
	assert.equal(
		extractMessageDetails(JSON.stringify({ messageType: 'text', text: 'yo' })).content,
		'yo'
	);
});

test('previews use words or skip', () => {
	assert.equal(controlPayloadPreview(reactionJson('add')), 'Reacted ❤️ to a message');
	assert.equal(controlPayloadPreview(reactionJson('remove')), null);
	assert.equal(controlPayloadPreview(JSON.stringify({ messageType: 'typing' })), null);
	assert.equal(
		controlPayloadPreview(JSON.stringify({ messageType: 'text', text: 'a' })),
		undefined
	);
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
	assert.deepEqual(
		out.map((m) => m.id),
		[target, 'm2']
	);
	assert.deepEqual(out[0].reactions, { '❤️': ['did:plc:carol'] });
});

test('reaction with a missing target is ignored, never a bubble', () => {
	const out = foldReactionRows([
		msg('m1', 1),
		reactionRow('r1', 2, 'did:plc:bob', 'add', 'missing')
	]);
	assert.deepEqual(
		out.map((m) => m.id),
		['m1']
	);
	assert.equal(out[0].reactions, undefined);
});

test('rows with no readable content are hidden (desktop reaction rows arrive as empty text)', () => {
	const out = foldReactionRows([
		msg('m1', 1),
		msg('m2', 2, { content: '' }),
		msg('m3', 3, { messageType: 'control', content: '' })
	]);
	assert.deepEqual(
		out.map((m) => m.id),
		['m1']
	);
});

/** The row shape the Tauri backend (`ui_message_from_row`) emits for a reaction payload. */
function desktopReactionRow(
	id: string,
	seq: number,
	senderDid: string,
	action: 'add' | 'remove',
	messageId = target
): Message {
	return msg(id, seq, {
		senderDid,
		messageType: 'reaction',
		content: action === 'add' ? 'Reacted 👍 to a message' : '',
		reaction: { messageId: messageId.toLowerCase(), emoji: '👍', action }
	});
}

test('desktop reaction rows fold onto their target through reconcileMessages', () => {
	const upperTarget = target.toUpperCase();
	const stored = [
		msg(upperTarget, 1),
		desktopReactionRow('r1', 2, 'did:plc:bob', 'add', upperTarget),
		desktopReactionRow('r2', 3, 'did:plc:carol', 'add', upperTarget),
		msg('m2', 4)
	];
	const first = reconcileMessages([], stored);
	assert.deepEqual(
		first.map((m) => m.id),
		[upperTarget, 'm2']
	);
	assert.deepEqual(first[0].reactions, { '👍': ['did:plc:bob', 'did:plc:carol'] });

	// Bob removes his reaction later; the next refresh reflects it per sender.
	const second = reconcileMessages(first, [
		...stored,
		desktopReactionRow('r3', 5, 'did:plc:bob', 'remove', upperTarget)
	]);
	assert.deepEqual(
		second.map((m) => m.id),
		[upperTarget, 'm2']
	);
	assert.deepEqual(second[0].reactions, { '👍': ['did:plc:carol'] });
});

test('incoming reaction rows: added ones are announced in words, removed ones are silent', () => {
	const added = desktopReactionRow('r1', 2, 'did:plc:bob', 'add');
	assert.equal(isSilentIncoming(added), false);
	assert.equal(extractMessagePreview(added.content), 'Reacted 👍 to a message');
	assert.equal(isSilentIncoming(desktopReactionRow('r2', 3, 'did:plc:bob', 'remove')), true);
	assert.equal(isSilentIncoming({ messageType: 'control', content: '' }), true);
	assert.equal(isSilentIncoming({ messageType: 'text', content: '' }), false);
	// Web worker rows carry the same shape.
	assert.equal(isSilentIncoming(reactionRow('r4', 4, 'did:plc:bob', 'remove')), true);
	assert.equal(isSilentIncoming(reactionRow('r5', 5, 'did:plc:bob', 'add')), false);
});

const UUID_V4_LOWER_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

test('worker sendReaction calls typed WasmMlsClient.sendReaction, never sendMessage, and propagates errors', async (t) => {
	let api!: WorkerApi;
	const sendReactionCalls: Array<[string, string, string, string, string]> = [];
	const sendMessageCalls: Array<unknown[]> = [];
	let flushCalls = 0;
	let failNext = false;

	const client = {
		accountDid: () => 'did:plc:alice',
		accountDidHash: () => 'alice-hash',
		setAuthToken: () => {},
		listMessages: () => [],
		sendMessage: async (...args: unknown[]) => {
			sendMessageCalls.push(args);
		},
		sendReaction: async (
			conversationId: string,
			messageId: string,
			targetMessageId: string,
			emoji: string,
			action: string
		) => {
			if (failNext) {
				failNext = false;
				throw new Error('unsupported reaction action: invalid');
			}
			sendReactionCalls.push([conversationId, messageId, targetMessageId, emoji, action]);
			return {
				message_id: messageId,
				conversation_id: conversationId,
				plaintext_json: JSON.stringify({
					version: 1,
					messageType: 'reaction',
					reaction: { messageId: targetMessageId, emoji, action }
				})
			};
		},
		warmSendServiceAuth: async () => true,
		flushLabyrinthQueue: async () => {
			flushCalls += 1;
		}
	};

	const capture = (worker: WorkerApi) => {
		api = worker;
	};
	Object.assign(globalThis, { catmosReactionTestBindings: { capture, client } });
	const modules: Record<string, string> = {
		comlink: 'export const expose = globalThis.catmosReactionTestBindings.capture;',
		'catbird-mls-web':
			'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosReactionTestBindings.client };'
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
		Reflect.deleteProperty(globalThis, 'catmosReactionTestBindings');
	});

	await import(`../src/lib/mls-worker.ts?reaction=${Date.now()}`);
	await api.openUnifiedClient({
		accountDid: client.accountDid(),
		deviceId: 'device-1',
		homeDsDid: '',
		homeDsEndpoint: '',
		pdsEndpoint: '',
		dbKeyHex: '',
		authToken: 'token'
	});

	const convoId = '11111111-1111-4111-8111-111111111111';
	await api.sendReaction(convoId, target, '❤️', 'add');
	await api.sendReaction(convoId, target, '❤️', 'remove');

	assert.equal(sendMessageCalls.length, 0, 'sendReaction must never route through sendMessage');
	assert.equal(sendReactionCalls.length, 2);
	assert.equal(sendReactionCalls[0][0], convoId);
	assert.match(sendReactionCalls[0][1], UUID_V4_LOWER_RE);
	assert.equal(sendReactionCalls[0][2], target);
	assert.equal(sendReactionCalls[0][3], '❤️');
	assert.equal(sendReactionCalls[0][4], 'add');

	assert.equal(sendReactionCalls[1][0], convoId);
	assert.match(sendReactionCalls[1][1], UUID_V4_LOWER_RE);
	assert.notEqual(sendReactionCalls[0][1], sendReactionCalls[1][1]);
	assert.equal(sendReactionCalls[1][2], target);
	assert.equal(sendReactionCalls[1][3], '❤️');
	assert.equal(sendReactionCalls[1][4], 'remove');
	assert.equal(flushCalls, 2);

	failNext = true;
	await assert.rejects(
		api.sendReaction(convoId, target, '❤️', 'add'),
		/unsupported reaction action/
	);
});

test('worker sendReaction falls back to sendMessage when pinned WasmMlsClient omits sendReaction', async (t) => {
	let api!: WorkerApi;
	const sendMessageCalls: Array<[string, string, string]> = [];
	let flushCalls = 0;
	let failNext = false;

	// Matches pinned catbird-mls-web 7550e4f7 export surface (no WasmMlsClient.sendReaction).
	const client = {
		accountDid: () => 'did:plc:alice',
		accountDidHash: () => 'alice-hash',
		setAuthToken: () => {},
		listMessages: () => [],
		sendMessage: async (conversationId: string, messageId: string, text: string) => {
			if (failNext) {
				failNext = false;
				throw new Error('pinned sendMessage failed');
			}
			sendMessageCalls.push([conversationId, messageId, text]);
			return {
				message_id: messageId,
				conversation_id: conversationId,
				plaintext_json: text
			};
		},
		warmSendServiceAuth: async () => true,
		flushLabyrinthQueue: async () => {
			flushCalls += 1;
		}
	};

	const capture = (worker: WorkerApi) => {
		api = worker;
	};
	Object.assign(globalThis, { catmosPinnedReactionTestBindings: { capture, client } });
	const modules: Record<string, string> = {
		comlink: 'export const expose = globalThis.catmosPinnedReactionTestBindings.capture;',
		'catbird-mls-web':
			'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosPinnedReactionTestBindings.client };'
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
		Reflect.deleteProperty(globalThis, 'catmosPinnedReactionTestBindings');
	});

	await import(`../src/lib/mls-worker.ts?reaction-pinned=${Date.now()}`);
	await api.openUnifiedClient({
		accountDid: client.accountDid(),
		deviceId: 'device-1',
		homeDsDid: '',
		homeDsEndpoint: '',
		pdsEndpoint: '',
		dbKeyHex: '',
		authToken: 'token'
	});

	const convoId = '11111111-1111-4111-8111-111111111111';
	await api.sendReaction(convoId, target, '❤️', 'add');
	await api.sendReaction(convoId, target, '❤️', 'remove');

	assert.equal(sendMessageCalls.length, 2);
	assert.equal(sendMessageCalls[0][0], convoId);
	assert.match(sendMessageCalls[0][1], UUID_V4_LOWER_RE);
	assert.deepEqual(JSON.parse(sendMessageCalls[0][2]), {
		version: 1,
		messageType: 'reaction',
		text: '',
		reaction: { messageId: target, emoji: '❤️', action: 'add' }
	});

	assert.equal(sendMessageCalls[1][0], convoId);
	assert.match(sendMessageCalls[1][1], UUID_V4_LOWER_RE);
	assert.notEqual(sendMessageCalls[0][1], sendMessageCalls[1][1]);
	assert.deepEqual(JSON.parse(sendMessageCalls[1][2]), {
		version: 1,
		messageType: 'reaction',
		text: '',
		reaction: { messageId: target, emoji: '❤️', action: 'remove' }
	});
	assert.equal(flushCalls, 2);

	failNext = true;
	await assert.rejects(api.sendReaction(convoId, target, '❤️', 'add'), /pinned sendMessage failed/);
});

test('typed WasmMlsClient reaction payload (no text wrapper) folds and persists across reload', () => {
	// Exact wire shape serialized by MLSMessagePayload::reaction in catbird-mls-web.
	const wasmReactionFrame = (action: 'add' | 'remove') =>
		JSON.stringify({
			version: 1,
			messageType: 'reaction',
			reaction: { messageId: target, emoji: '🔥', action }
		});

	const addDetails = extractMessageDetails(wasmReactionFrame('add'));
	assert.equal(addDetails.messageType, 'reaction');
	assert.deepEqual(addDetails.reaction, { messageId: target, emoji: '🔥', action: 'add' });
	assert.ok(!addDetails.content.includes('{'));

	const removeDetails = extractMessageDetails(wasmReactionFrame('remove'));
	assert.equal(removeDetails.messageType, 'reaction');
	assert.deepEqual(removeDetails.reaction, { messageId: target, emoji: '🔥', action: 'remove' });
	assert.equal(removeDetails.content, '');

	// Simulate full reload from stored rows: added reaction folds onto target and hides its row.
	const afterAdd = reconcileMessages(
		[],
		[
			msg(target, 1),
			msg('r-add', 2, { senderDid: 'did:plc:alice', ...addDetails } as Partial<Message>)
		]
	);
	assert.deepEqual(
		afterAdd.map((m) => m.id),
		[target]
	);
	assert.deepEqual(afterAdd[0].reactions, { '🔥': ['did:plc:alice'] });

	// Simulate reload after toggling reaction off: badge is removed and no raw JSON bubble appears.
	const afterRemove = reconcileMessages(
		[],
		[
			msg(target, 1),
			msg('r-add', 2, { senderDid: 'did:plc:alice', ...addDetails } as Partial<Message>),
			msg('r-rem', 3, { senderDid: 'did:plc:alice', ...removeDetails } as Partial<Message>)
		]
	);
	assert.deepEqual(
		afterRemove.map((m) => m.id),
		[target]
	);
	assert.deepEqual(afterRemove[0].reactions, {});
});

test('legacy fallback reaction rows (with text: "") fold and clear after reload on both sender and receiver', () => {
	// Realistic stored rows produced by pinned catbird-mls-web 7550e4f7 + catbird-mls 061810ff:
	// sender stores display_json with `text: ""`, receiver stores the stamped wire frame with
	// `text: ""` and `backupPolicy: 1`.
	const senderFallbackJson = (action: 'add' | 'remove') =>
		JSON.stringify({
			version: 1,
			messageType: 'reaction',
			text: '',
			reaction: { messageId: target, emoji: '❤️', action }
		});
	const receiverFallbackJson = (action: 'add' | 'remove') =>
		JSON.stringify({
			version: 1,
			messageType: 'reaction',
			text: '',
			reaction: { messageId: target, emoji: '❤️', action },
			backupPolicy: 1
		});

	for (const [role, buildJson, isOwn] of [
		['sender', senderFallbackJson, true],
		['receiver', receiverFallbackJson, false]
	] as const) {
		const addDetails = extractMessageDetails(buildJson('add'));
		assert.equal(addDetails.messageType, 'reaction', `${role} add must classify as reaction`);
		assert.deepEqual(addDetails.reaction, { messageId: target, emoji: '❤️', action: 'add' });
		assert.equal(addDetails.content, 'Reacted ❤️ to a message');
		assert.equal(isSilentIncoming(addDetails), false);

		const removeDetails = extractMessageDetails(buildJson('remove'));
		assert.equal(removeDetails.messageType, 'reaction', `${role} remove must classify as reaction`);
		assert.deepEqual(removeDetails.reaction, { messageId: target, emoji: '❤️', action: 'remove' });
		assert.equal(removeDetails.content, '');
		assert.equal(isSilentIncoming(removeDetails), true);

		const addRow = msg(`r-add-${role}`, 2, {
			senderDid: 'did:plc:alice',
			isOwn,
			...addDetails
		} as Partial<Message>);
		const removeRow = msg(`r-rem-${role}`, 3, {
			senderDid: 'did:plc:alice',
			isOwn,
			...removeDetails
		} as Partial<Message>);

		// Reload after add: target shows one badge, no extra/raw JSON bubbles.
		const afterAdd = reconcileMessages([], [msg(target, 1, { isOwn: !isOwn }), addRow]);
		assert.deepEqual(
			afterAdd.map((m) => m.id),
			[target]
		);
		assert.deepEqual(afterAdd[0].reactions, { '❤️': ['did:plc:alice'] });

		// Reload after remove: badge is removed, no extra/raw JSON bubbles.
		const afterRemove = reconcileMessages(
			[],
			[msg(target, 1, { isOwn: !isOwn }), addRow, removeRow]
		);
		assert.deepEqual(
			afterRemove.map((m) => m.id),
			[target]
		);
		assert.deepEqual(afterRemove[0].reactions, {});
	}
});

test('edit and tombstone payloads parse, validate byte limits, recover from double-wrapping, and stay silent', () => {
	const editJson = buildEditPayloadJson(target, 'updated text', 7);
	const editDetails = extractMessageDetails(editJson);
	assert.equal(editDetails.messageType, 'edit');
	assert.deepEqual(editDetails.edit, {
		messageId: target,
		replacementText: 'updated text',
		targetSeq: 7
	});
	assert.equal(editDetails.content, '');
	assert.equal(isSilentIncoming(editDetails), true);
	assert.equal(controlPayloadPreview(editJson), null);

	// Double-wrapped edit frame inside `text` recovers cleanly
	const doubleWrappedEdit = JSON.stringify({ version: 1, messageType: 'text', text: editJson });
	const recoveredEdit = extractMessageDetails(doubleWrappedEdit);
	assert.equal(recoveredEdit.messageType, 'edit');
	assert.equal(recoveredEdit.edit?.replacementText, 'updated text');

	// Empty or oversized replacementText fails validation
	assert.throws(() => buildEditPayloadJson(target, '   '));
	assert.throws(() => buildEditPayloadJson(target, 'a'.repeat(MAX_EDIT_REPLACEMENT_BYTES + 1)));

	const tombstoneJson = buildTombstonePayloadJson(target, 7);
	const tombstoneDetails = extractMessageDetails(tombstoneJson);
	assert.equal(tombstoneDetails.messageType, 'tombstone');
	assert.deepEqual(tombstoneDetails.tombstone, { messageId: target, targetSeq: 7 });
	assert.equal(tombstoneDetails.content, '');
	assert.equal(isSilentIncoming(tombstoneDetails), true);
	assert.equal(controlPayloadPreview(tombstoneJson), null);

	// Double-wrapped tombstone frame recovers cleanly
	const doubleWrappedTombstone = JSON.stringify({
		version: 1,
		messageType: 'text',
		text: tombstoneJson
	});
	const recoveredTombstone = extractMessageDetails(doubleWrappedTombstone);
	assert.equal(recoveredTombstone.messageType, 'tombstone');
	assert.equal(recoveredTombstone.tombstone?.messageId, target);
});

test('edits enforce author-only bare DID matching, greatest seq wins, and preserve replies and attachments', () => {
	const original = msg(target, 10, {
		senderDid: 'did:plc:alice#device-1',
		content: JSON.stringify({
			text: 'original text',
			reply: { messageId: 'quoted-1', senderDid: 'did:plc:bob', preview: 'hello' }
		}),
		image: {
			blobId: 'blob-1',
			keyB64: 'k',
			ivB64: 'i',
			sha256: 's',
			contentType: 'image/png',
			size: 123,
			width: 100,
			height: 100
		}
	});
	const spoofedEdit = msg('e-spoof', 25, {
		senderDid: 'did:plc:bob#device-1',
		...extractMessageDetails(buildEditPayloadJson(target, 'hijacked', 10))
	} as Partial<Message>);
	const newerEdit = msg('e-2', 20, {
		senderDid: 'did:plc:alice#device-2',
		...extractMessageDetails(buildEditPayloadJson(target, 'second edit wins', 10))
	} as Partial<Message>);
	const olderEdit = msg('e-1', 15, {
		senderDid: 'did:plc:alice#device-1',
		...extractMessageDetails(buildEditPayloadJson(target, 'first edit', 10))
	} as Partial<Message>);

	// Out-of-order arrival: newerEdit arrives before olderEdit
	const resolved = foldMessageMutations([original, spoofedEdit, newerEdit, olderEdit]);
	assert.equal(resolved.length, 1);
	assert.equal(resolved[0].content, 'second edit wins');
	assert.equal(resolved[0].edited, true);
	assert.equal(resolved[0].editedAt, newerEdit.timestamp);
	assert.equal(resolved[0].reply?.messageId, 'quoted-1');
	assert.equal(resolved[0].image?.blobId, 'blob-1');
});

test('tombstones permanently dominate earlier and later edits and reactions regardless of arrival order', () => {
	const original = msg(target, 10, {
		senderDid: 'did:plc:alice#device-1',
		content: 'secret message'
	});
	const spoofedTombstone = msg('t-spoof', 12, {
		senderDid: 'did:plc:bob',
		...extractMessageDetails(buildTombstonePayloadJson(target, 10))
	} as Partial<Message>);

	// Non-author tombstone is ignored
	const afterSpoof = foldMessageMutations([original, spoofedTombstone]);
	assert.equal(afterSpoof.length, 1);
	assert.equal(afterSpoof[0].deleted, undefined);
	assert.equal(afterSpoof[0].content, 'secret message');

	const authorTombstone = msg('t-1', 14, {
		senderDid: 'did:plc:alice#device-2',
		...extractMessageDetails(buildTombstonePayloadJson(target, 10))
	} as Partial<Message>);
	const laterEdit = msg('e-late', 30, {
		senderDid: 'did:plc:alice#device-1',
		...extractMessageDetails(buildEditPayloadJson(target, 'cannot resurrect', 10))
	} as Partial<Message>);
	const reaction = reactionRow('r-1', 35, 'did:plc:bob', 'add', target);

	const afterTombstone = reconcileMessages(afterSpoof, [
		laterEdit,
		original,
		reaction,
		authorTombstone
	]);
	assert.equal(afterTombstone.length, 1);
	assert.equal(afterTombstone[0].deleted, true);
	assert.equal(afterTombstone[0].edited, false);
	assert.equal(afterTombstone[0].content, '');
	assert.equal(afterTombstone[0].reactions, undefined);
});
