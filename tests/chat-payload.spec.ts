import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { test } from 'node:test';
import {
	buildEditPayloadJson,
	buildTombstonePayloadJson,
	controlPayloadPreview,
	encodeUserTextPayloadJson,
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
import {
	conversations,
	extractMessagePreview,
	extractProjectedMessageText
} from '../src/lib/stores/conversations.ts';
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

test('edit and tombstone payloads parse, validate byte limits, stay silent, and preserve pasted control JSON as literal text', () => {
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

	// Ordinary message text containing pasted edit JSON stays visible as literal text (never a mutation)
	const pastedEditText = JSON.stringify({ version: 1, messageType: 'text', text: editJson });
	const parsedPastedEdit = extractMessageDetails(pastedEditText);
	assert.equal(parsedPastedEdit.messageType, 'text');
	assert.equal(parsedPastedEdit.content, editJson);
	assert.equal(parsedPastedEdit.edit, undefined);
	assert.equal(isSilentIncoming(parsedPastedEdit), false);

	// Shared canonical wire fixture parity with catbird-mls-web #98
	const fixtureUuid = '032abf74-1111-4222-8333-444455556666';
	const fixtureEditJson = buildEditPayloadJson(fixtureUuid, 'Fixed typo', 42);
	const fixtureEditObj = JSON.parse(fixtureEditJson) as Record<string, unknown>;
	assert.deepEqual(fixtureEditObj, {
		version: 1,
		messageType: 'edit',
		edit: {
			$type: 'blue.catbird.chat.defs#editFrameBody',
			target: {
				targetSeq: 42,
				targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
			},
			replacementText: 'Fixed typo'
		}
	});
	const fixtureTombstoneJson = buildTombstonePayloadJson(fixtureUuid, 42);
	const fixtureTombstoneObj = JSON.parse(fixtureTombstoneJson) as Record<string, unknown>;
	assert.deepEqual(fixtureTombstoneObj, {
		version: 1,
		messageType: 'tombstone',
		tombstone: {
			$type: 'blue.catbird.chat.defs#tombstoneFrameBody',
			target: {
				targetSeq: 42,
				targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
			}
		}
	});

	// Empty, invalid UUID, absent/zero/oversized targetSeq, or oversized replacementText fails validation
	assert.throws(() => buildEditPayloadJson(target, '   ', 1));
	assert.throws(() => buildEditPayloadJson(target, 'a'.repeat(MAX_EDIT_REPLACEMENT_BYTES + 1), 1));
	assert.throws(() => buildEditPayloadJson(target, 'ok'));
	assert.throws(() => buildEditPayloadJson(target, 'ok', 0));
	assert.throws(() => buildEditPayloadJson(target, 'ok', Number.MAX_SAFE_INTEGER + 1));
	assert.throws(() => buildEditPayloadJson('not-a-uuid', 'ok', 1));
	assert.throws(() => buildTombstonePayloadJson(target));
	assert.throws(() => buildTombstonePayloadJson(target, 0));
	assert.throws(() => buildTombstonePayloadJson(target, Number.MAX_SAFE_INTEGER + 1));
	assert.throws(() => buildTombstonePayloadJson('not-a-uuid', 1));

	const tombstoneJson = buildTombstonePayloadJson(target, 7);
	const tombstoneDetails = extractMessageDetails(tombstoneJson);
	assert.equal(tombstoneDetails.messageType, 'tombstone');
	assert.deepEqual(tombstoneDetails.tombstone, { messageId: target, targetSeq: 7 });
	assert.equal(tombstoneDetails.content, '');
	assert.equal(isSilentIncoming(tombstoneDetails), true);
	assert.equal(controlPayloadPreview(tombstoneJson), null);

	// Ordinary message text containing pasted tombstone JSON stays visible as literal text (never a mutation)
	const pastedTombstoneText = JSON.stringify({
		version: 1,
		messageType: 'text',
		text: tombstoneJson
	});
	const parsedPastedTombstone = extractMessageDetails(pastedTombstoneText);
	assert.equal(parsedPastedTombstone.messageType, 'text');
	assert.equal(parsedPastedTombstone.content, tombstoneJson);
	assert.equal(parsedPastedTombstone.tombstone, undefined);
	assert.equal(isSilentIncoming(parsedPastedTombstone), false);

	// Folding pasted control text rows must leave the target untouched and keep the pasted rows visible
	const foldedWithPasted = reconcileMessages(
		[],
		[
			msg(fixtureUuid, 42, { senderDid: 'did:plc:alice', content: 'original body' }),
			msg('032abf74-1111-4222-8333-444455556667', 43, {
				senderDid: 'did:plc:alice',
				messageType: parsedPastedEdit.messageType,
				content: parsedPastedEdit.content
			}),
			msg('032abf74-1111-4222-8333-444455556668', 44, {
				senderDid: 'did:plc:alice',
				messageType: parsedPastedTombstone.messageType,
				content: parsedPastedTombstone.content
			})
		]
	);
	assert.equal(foldedWithPasted.length, 3);
	assert.equal(foldedWithPasted[0].content, 'original body');
	assert.equal(foldedWithPasted[0].edited, undefined);
	assert.equal(foldedWithPasted[0].deleted, undefined);
	assert.equal(foldedWithPasted[1].content, editJson);
	assert.equal(foldedWithPasted[2].content, tombstoneJson);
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

test('browser reducer rejects incoming edits and tombstones with missing/zero/mismatched targetSeq, wrong identifier, or non-causal ordering', () => {
	const msg42Id = '032abf74-1111-4222-8333-444455556666';
	const otherId = '99999999-1111-4222-8333-444455556666';
	const author = 'did:plc:alice#device-1';
	const original = msg(msg42Id, 42, {
		senderDid: author,
		content: 'message 42'
	});

	const rawMissingSeqEdit = JSON.stringify({
		version: 1,
		messageType: 'edit',
		edit: {
			$type: 'blue.catbird.chat.defs#editFrameBody',
			target: { targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' } },
			replacementText: 'missing seq edit'
		}
	});
	const rawMissingSeqTombstone = JSON.stringify({
		version: 1,
		messageType: 'tombstone',
		tombstone: {
			$type: 'blue.catbird.chat.defs#tombstoneFrameBody',
			target: { targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' } }
		}
	});
	const rawZeroSeqEdit = JSON.stringify({
		version: 1,
		messageType: 'edit',
		edit: {
			$type: 'blue.catbird.chat.defs#editFrameBody',
			target: {
				targetSeq: 0,
				targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
			},
			replacementText: 'zero seq edit'
		}
	});
	const rawZeroSeqTombstone = JSON.stringify({
		version: 1,
		messageType: 'tombstone',
		tombstone: {
			$type: 'blue.catbird.chat.defs#tombstoneFrameBody',
			target: {
				targetSeq: 0,
				targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
			}
		}
	});

	const negativeRows: Message[] = [
		// Missing targetSeq (parsed from incoming JSON)
		msg('e-missing-seq', 43, {
			senderDid: author,
			...extractMessageDetails(rawMissingSeqEdit)
		} as Partial<Message>),
		msg('t-missing-seq', 44, {
			senderDid: author,
			...extractMessageDetails(rawMissingSeqTombstone)
		} as Partial<Message>),
		// Zero targetSeq (parsed from incoming JSON and direct row shape)
		msg('e-zero-seq', 45, {
			senderDid: author,
			...extractMessageDetails(rawZeroSeqEdit)
		} as Partial<Message>),
		msg('t-zero-seq', 46, {
			senderDid: author,
			...extractMessageDetails(rawZeroSeqTombstone)
		} as Partial<Message>),
		msg('t-direct-zero-seq', 46, {
			senderDid: author,
			messageType: 'tombstone',
			content: '',
			tombstone: { messageId: msg42Id, targetSeq: 0 }
		}),
		// Oversized targetSeq (> MAX_SAFE_INTEGER)
		msg('e-oversized-seq', 46, {
			senderDid: author,
			messageType: 'edit',
			content: '',
			edit: {
				messageId: msg42Id,
				targetSeq: Number.MAX_SAFE_INTEGER + 1,
				replacementText: 'oversized seq edit'
			}
		}),
		// Mismatched targetSeq (41 != 42)
		msg('e-wrong-seq', 47, {
			senderDid: author,
			...extractMessageDetails(buildEditPayloadJson(msg42Id, 'wrong seq edit', 41))
		} as Partial<Message>),
		msg('t-wrong-seq', 48, {
			senderDid: author,
			...extractMessageDetails(buildTombstonePayloadJson(msg42Id, 41))
		} as Partial<Message>),
		// Mismatched identifier with matching targetSeq (42)
		msg('e-wrong-id', 49, {
			senderDid: author,
			...extractMessageDetails(buildEditPayloadJson(otherId, 'wrong id edit', 42))
		} as Partial<Message>),
		msg('t-wrong-id', 50, {
			senderDid: author,
			...extractMessageDetails(buildTombstonePayloadJson(otherId, 42))
		} as Partial<Message>),
		// Mutation precedes target (seq 41 < 42)
		msg('e-precedes', 41, {
			senderDid: author,
			...extractMessageDetails(buildEditPayloadJson(msg42Id, 'early edit', 42))
		} as Partial<Message>),
		msg('t-precedes', 41, {
			senderDid: author,
			...extractMessageDetails(buildTombstonePayloadJson(msg42Id, 42))
		} as Partial<Message>),
		// Mutation has same sequence as target (seq 42 == 42)
		msg('e-same-seq', 42, {
			senderDid: author,
			...extractMessageDetails(buildEditPayloadJson(msg42Id, 'same seq edit', 42))
		} as Partial<Message>),
		msg('t-same-seq', 42, {
			senderDid: author,
			...extractMessageDetails(buildTombstonePayloadJson(msg42Id, 42))
		} as Partial<Message>),
		// Mutation row itself has seq 0
		msg('e-mutation-zero', 0, {
			senderDid: author,
			...extractMessageDetails(buildEditPayloadJson(msg42Id, 'mutation seq 0', 42))
		} as Partial<Message>),
		msg('t-mutation-zero', 0, {
			senderDid: author,
			...extractMessageDetails(buildTombstonePayloadJson(msg42Id, 42))
		} as Partial<Message>)
	];

	const afterNegatives = foldMessageMutations([original, ...negativeRows]);
	assert.equal(afterNegatives.length, 1);
	assert.equal(afterNegatives[0].content, 'message 42');
	assert.equal(afterNegatives[0].edited, undefined);
	assert.equal(afterNegatives[0].deleted, undefined);

	// Original message with seq 0 cannot be mutated even by positive-seq mutations.
	const unsequencedOriginal = msg(msg42Id, 0, {
		senderDid: author,
		content: 'unsequenced'
	});
	const afterZeroTarget = foldMessageMutations([
		unsequencedOriginal,
		msg('e-valid-shape', 43, {
			senderDid: author,
			...extractMessageDetails(buildEditPayloadJson(msg42Id, 'nope', 42))
		} as Partial<Message>),
		msg('t-valid-shape', 44, {
			senderDid: author,
			...extractMessageDetails(buildTombstonePayloadJson(msg42Id, 42))
		} as Partial<Message>)
	]);
	assert.equal(afterZeroTarget.length, 1);
	assert.equal(afterZeroTarget[0].content, 'unsequenced');
	assert.equal(afterZeroTarget[0].edited, undefined);
	assert.equal(afterZeroTarget[0].deleted, undefined);

	// Valid later edit and tombstone targeting message 42 (seq 42) are accepted.
	const validEdit = msg('e-valid', 51, {
		senderDid: 'did:plc:alice#device-2',
		...extractMessageDetails(buildEditPayloadJson(msg42Id, 'updated 42', 42))
	} as Partial<Message>);
	const afterValidEdit = reconcileMessages([], [original, ...negativeRows, validEdit]);
	assert.equal(afterValidEdit.length, 1);
	assert.equal(afterValidEdit[0].content, 'updated 42');
	assert.equal(afterValidEdit[0].edited, true);
	assert.equal(afterValidEdit[0].deleted, undefined);

	const validTombstone = msg('t-valid', 52, {
		senderDid: 'did:plc:alice#device-2',
		...extractMessageDetails(buildTombstonePayloadJson(msg42Id, 42))
	} as Partial<Message>);
	const afterValidTombstone = reconcileMessages(afterValidEdit, [
		original,
		...negativeRows,
		validEdit,
		validTombstone
	]);
	assert.equal(afterValidTombstone.length, 1);
	assert.equal(afterValidTombstone[0].deleted, true);
	assert.equal(afterValidTombstone[0].edited, false);
	assert.equal(afterValidTombstone[0].content, '');
});

test('worker deleteMessageLocally rejects when WasmMlsClient.deleteLocalMessage is absent, awaits rejection, and persists successful deletion across reload', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const {
		__setWorkerFactoryForTests,
		clearBrowserAuth,
		getRuntimeCapabilities,
		persistBrowserAuth
	} = await import('../src/lib/wasm.ts');
	const convoId = '11111111-1111-4111-8111-111111111111';
	const msgId1 = '22222222-2222-4222-8222-222222222221';
	const msgId2 = '22222222-2222-4222-8222-222222222222';

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	t.after(() => {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	async function loadWorkerWithClient(
		tag: string,
		client: Record<string, unknown>
	): Promise<{ worker: WorkerApi; cleanup: () => void }> {
		let workerApi!: WorkerApi;
		const bindingKey = `catmosLocalDeleteBindings_${tag}`;
		const capture = (w: WorkerApi) => {
			workerApi = w;
		};
		Object.assign(globalThis, { [bindingKey]: { capture, client } });
		const modules: Record<string, string> = {
			comlink: `export const expose = globalThis.${bindingKey}.capture;`,
			'catbird-mls-web': `export default async function init() {} export class WasmAuthClient { constructor() {} } export const WasmMlsClient = { openAsync: async () => globalThis.${bindingKey}.client };`
		};
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				const source = modules[specifier];
				return source
					? { url: 'data:text/javascript,' + encodeURIComponent(source), shortCircuit: true }
					: nextResolve(specifier, context);
			}
		});
		await import(`../src/lib/mls-worker.ts?local-delete=${tag}-${Date.now()}`);
		return {
			worker: workerApi,
			cleanup: () => {
				hooks.deregister();
				Reflect.deleteProperty(globalThis, bindingKey);
			}
		};
	}

	const makeStoredRows = () => [
		{
			message_id: msgId1,
			conversation_id: convoId,
			sender_did: 'did:plc:alice',
			plaintext_json: JSON.stringify({ version: 1, messageType: 'text', text: 'first message' }),
			created_at_ms: 1_700_000_001_000,
			seq: 1,
			is_own: true
		},
		{
			message_id: msgId2,
			conversation_id: convoId,
			sender_did: 'did:plc:bob',
			plaintext_json: JSON.stringify({ version: 1, messageType: 'text', text: 'second message' }),
			created_at_ms: 1_700_000_002_000,
			seq: 2,
			is_own: false
		}
	];

	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});

	// 1. Absent WasmMlsClient.deleteLocalMessage (pinned package): must reject before store mutation.
	{
		const rows = makeStoredRows();
		let listCalls = 0;
		const pinnedClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'alice-hash',
			setAuthToken: () => {},
			listMessages: () => {
				listCalls += 1;
				return rows.slice().reverse();
			},
			advanceReadState: async () => ({ readThroughSeq: 2 })
		};
		const { worker, cleanup } = await loadWorkerWithClient('absent', pinnedClient);
		try {
			__setWorkerFactoryForTests(() => ({
				worker: worker as unknown as import('comlink').Remote<WorkerApi>
			}));
			messages.setAccount('did:plc:alice');
			await messages.load(convoId);
			assert.equal(getRuntimeCapabilities().localDelete, false);
			assert.deepEqual(
				get(messages)
					.byConversation.get(convoId)
					?.map((m) => m.id),
				[msgId1, msgId2]
			);

			const listCallsBefore = listCalls;
			await assert.rejects(
				() => messages.deleteMessageLocally(convoId, msgId1),
				/not supported in this browser runtime/i
			);
			assert.equal(
				listCalls,
				listCallsBefore,
				'unsupported local delete must fail before reloading local history'
			);
			assert.deepEqual(
				get(messages)
					.byConversation.get(convoId)
					?.map((m) => m.id),
				[msgId1, msgId2],
				'store rows must stay unchanged when local delete is unsupported'
			);
		} finally {
			cleanup();
			__setWorkerFactoryForTests(null);
		}
	}

	// 2. Rejected WasmMlsClient.deleteLocalMessage (both sync throw and async rejection): must await and propagate.
	{
		const rows = makeStoredRows();
		let rejectAsync = true;
		const failingClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'alice-hash',
			setAuthToken: () => {},
			listMessages: () => rows.slice().reverse(),
			advanceReadState: async () => ({ readThroughSeq: 2 }),
			deleteLocalMessage: (cid: string, mid: string) => {
				assert.equal(cid, convoId);
				assert.equal(mid, msgId1);
				if (rejectAsync) {
					return Promise.reject(new Error('sqlite busy: delete failed'));
				}
				throw new Error('sync storage error');
			}
		};
		const { worker, cleanup } = await loadWorkerWithClient('rejected', failingClient);
		try {
			__setWorkerFactoryForTests(() => ({
				worker: worker as unknown as import('comlink').Remote<WorkerApi>
			}));
			messages.setAccount('did:plc:alice');
			await messages.load(convoId);
			assert.equal(getRuntimeCapabilities().localDelete, true);

			await assert.rejects(
				() => messages.deleteMessageLocally(convoId, msgId1),
				/sqlite busy: delete failed/
			);
			assert.deepEqual(
				get(messages)
					.byConversation.get(convoId)
					?.map((m) => m.id),
				[msgId1, msgId2],
				'store rows must remain intact after rejected async deleteLocalMessage'
			);

			rejectAsync = false;
			await assert.rejects(
				() => messages.deleteMessageLocally(convoId, msgId1),
				/sync storage error/
			);
			assert.deepEqual(
				get(messages)
					.byConversation.get(convoId)
					?.map((m) => m.id),
				[msgId1, msgId2],
				'store rows must remain intact after synchronous deleteLocalMessage throw'
			);
		} finally {
			cleanup();
			__setWorkerFactoryForTests(null);
		}
	}

	// 3. Successful async WasmMlsClient.deleteLocalMessage: awaited before store update and stays removed on local reload.
	{
		let rows = makeStoredRows();
		let deleteCompleted = false;
		const workingClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'alice-hash',
			setAuthToken: () => {},
			listMessages: () => rows.slice().reverse(),
			advanceReadState: async () => ({ readThroughSeq: 2 }),
			deleteLocalMessage: async (cid: string, mid: string) => {
				assert.equal(cid, convoId);
				await new Promise((resolve) => setTimeout(resolve, 10));
				rows = rows.filter((r) => r.message_id !== mid);
				deleteCompleted = true;
			}
		};
		const { worker, cleanup } = await loadWorkerWithClient('success', workingClient);
		try {
			__setWorkerFactoryForTests(() => ({
				worker: worker as unknown as import('comlink').Remote<WorkerApi>
			}));
			messages.setAccount('did:plc:alice');
			await messages.load(convoId);
			assert.equal(getRuntimeCapabilities().localDelete, true);

			await messages.deleteMessageLocally(convoId, msgId1);
			assert.equal(deleteCompleted, true, 'worker must await async deleteLocalMessage');
			assert.deepEqual(
				get(messages)
					.byConversation.get(convoId)
					?.map((m) => m.id),
				[msgId2]
			);

			// Full local reload from worker storage proves the deletion stays removed.
			messages.setConversationMessages(convoId, []);
			await messages.load(convoId);
			assert.deepEqual(
				get(messages)
					.byConversation.get(convoId)
					?.map((m) => m.id),
				[msgId2]
			);
		} finally {
			cleanup();
			__setWorkerFactoryForTests(null);
		}
	}
});

test('worker editMessage and deleteMessageForEveryone use typed WASM methods when present and fail closed against pinned package without sendEdit/sendTombstone', async () => {
	const convoId = '11111111-1111-4111-8111-111111111111';

	// 1. Typed WASM client (sendEdit / sendTombstone present — catbird-mls-web #98 interface)
	{
		let api!: WorkerApi;
		const editCalls: Array<[string, string, string, string, bigint | null | undefined]> = [];
		const tombstoneCalls: Array<[string, string, string, bigint | null | undefined]> = [];
		const sendMessageCalls: unknown[] = [];

		const typedClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'alice-hash',
			setAuthToken: () => {},
			listMessages: () => [],
			sendMessage: async (...args: unknown[]) => {
				sendMessageCalls.push(args);
			},
			sendEdit: async (
				cid: string,
				mid: string,
				targetMid: string,
				replacementText: string,
				targetSeq?: bigint | null
			) => {
				editCalls.push([cid, mid, targetMid, replacementText, targetSeq]);
			},
			sendTombstone: async (
				cid: string,
				mid: string,
				targetMid: string,
				targetSeq?: bigint | null
			) => {
				tombstoneCalls.push([cid, mid, targetMid, targetSeq]);
			},
			warmSendServiceAuth: async () => true,
			flushLabyrinthQueue: async () => {}
		};

		const capture = (w: WorkerApi) => {
			api = w;
		};
		Object.assign(globalThis, { catmosTypedMutationBindings: { capture, client: typedClient } });
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				if (specifier === 'comlink') {
					return {
						url:
							'data:text/javascript,' +
							encodeURIComponent(
								'export const expose = globalThis.catmosTypedMutationBindings.capture;'
							),
						shortCircuit: true
					};
				}
				if (specifier === 'catbird-mls-web') {
					return {
						url:
							'data:text/javascript,' +
							encodeURIComponent(
								'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosTypedMutationBindings.client };'
							),
						shortCircuit: true
					};
				}
				return nextResolve(specifier, context);
			}
		});
		try {
			await import(`../src/lib/mls-worker.ts?typed-mutations=${Date.now()}`);
			const openResult = await api.openUnifiedClient({
				accountDid: 'did:plc:alice',
				deviceId: 'device-1',
				homeDsDid: '',
				homeDsEndpoint: '',
				pdsEndpoint: '',
				dbKeyHex: '',
				authToken: 'token'
			});
			assert.equal(openResult.messageEditSupported, true);
			assert.equal(openResult.deleteForEveryoneSupported, true);
			assert.equal(openResult.localDeleteSupported, false);

			await api.editMessage(convoId, target, 'edited via typed sendEdit', 7);
			await api.deleteMessageForEveryone(convoId, target, 7);

			await assert.rejects(() => api.editMessage(convoId, target, 'zero seq', 0), /out of range/i);
			await assert.rejects(
				() => api.deleteMessageForEveryone(convoId, target, Number.MAX_SAFE_INTEGER + 1),
				/out of range/i
			);

			assert.equal(sendMessageCalls.length, 0);
			assert.equal(editCalls.length, 1);
			assert.equal(editCalls[0][0], convoId);
			assert.match(editCalls[0][1], UUID_V4_LOWER_RE);
			assert.equal(editCalls[0][2], target);
			assert.equal(editCalls[0][3], 'edited via typed sendEdit');
			assert.equal(editCalls[0][4], 7n);

			assert.equal(tombstoneCalls.length, 1);
			assert.equal(tombstoneCalls[0][0], convoId);
			assert.match(tombstoneCalls[0][1], UUID_V4_LOWER_RE);
			assert.equal(tombstoneCalls[0][2], target);
			assert.equal(tombstoneCalls[0][3], 7n);
		} finally {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosTypedMutationBindings');
		}
	}

	// 2. Pinned WASM client (no sendEdit / sendTombstone / deleteLocalMessage):
	// capabilities stay disabled and worker methods fail closed without calling sendMessage.
	{
		let api!: WorkerApi;
		const fixtureTarget = '032abf74-1111-4222-8333-444455556666';
		const sendMessageCalls: unknown[] = [];

		const pinnedClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'alice-hash',
			setAuthToken: () => {},
			listMessages: () => [],
			sendMessage: async (...args: unknown[]) => {
				sendMessageCalls.push(args);
			},
			warmSendServiceAuth: async () => true,
			flushLabyrinthQueue: async () => {}
		};

		const capture = (w: WorkerApi) => {
			api = w;
		};
		Object.assign(globalThis, { catmosPinnedMutationBindings: { capture, client: pinnedClient } });
		const hooks = registerHooks({
			resolve(specifier, context, nextResolve) {
				if (specifier === 'comlink') {
					return {
						url:
							'data:text/javascript,' +
							encodeURIComponent(
								'export const expose = globalThis.catmosPinnedMutationBindings.capture;'
							),
						shortCircuit: true
					};
				}
				if (specifier === 'catbird-mls-web') {
					return {
						url:
							'data:text/javascript,' +
							encodeURIComponent(
								'export default async function init() {} export const WasmMlsClient = { openAsync: async () => globalThis.catmosPinnedMutationBindings.client };'
							),
						shortCircuit: true
					};
				}
				return nextResolve(specifier, context);
			}
		});
		try {
			await import(`../src/lib/mls-worker.ts?pinned-mutations=${Date.now()}`);
			const openResult = await api.openUnifiedClient({
				accountDid: 'did:plc:alice',
				deviceId: 'device-1',
				homeDsDid: '',
				homeDsEndpoint: '',
				pdsEndpoint: '',
				dbKeyHex: '',
				authToken: 'token'
			});
			assert.equal(openResult.messageEditSupported, false);
			assert.equal(openResult.deleteForEveryoneSupported, false);
			assert.equal(openResult.localDeleteSupported, false);

			await assert.rejects(
				() => api.editMessage(convoId, fixtureTarget, 'Fixed typo', 42),
				/Editing messages is not supported in this browser runtime/
			);
			await assert.rejects(
				() => api.deleteMessageForEveryone(convoId, fixtureTarget, 42),
				/Deleting messages for everyone is not supported in this browser runtime/
			);
			await assert.rejects(
				() => api.deleteMessageLocally(convoId, fixtureTarget),
				/Deleting messages from this device is not supported in this browser runtime/
			);
			assert.equal(sendMessageCalls.length, 0);
		} finally {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosPinnedMutationBindings');
		}
	}
});

test('incoming and local edit/delete persist across refetch and reload, and local deletion cannot target a different group', async () => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const convoA = '11111111-1111-4111-8111-111111111111';
	const convoB = '22222222-2222-4222-8222-222222222222';
	const msgA1 = '032abf74-1111-4222-8333-444455556666';
	const msgA2 = '032abf74-1111-4222-8333-444455556667';
	const msgA3 = '032abf74-1111-4222-8333-444455556668';
	const msgB1 = '032abf74-1111-4222-8333-444455556669';

	const pastedEditPayload = buildEditPayloadJson(msgA1, 'spoofed via paste', 1);
	const incomingEditPayload = buildEditPayloadJson(msgA2, 'bob edited remotely', 2);
	const incomingTombstonePayload = buildTombstonePayloadJson(msgA3, 3);

	const storedByConvo = new Map<string, Message[]>([
		[
			convoA,
			[
				msg(msgA1, 1, {
					conversationId: convoA,
					senderDid: 'did:plc:alice',
					isOwn: true,
					content: 'alice original'
				}),
				msg(msgA2, 2, {
					conversationId: convoA,
					senderDid: 'did:plc:bob',
					isOwn: false,
					content: 'bob original'
				}),
				msg(msgA3, 3, {
					conversationId: convoA,
					senderDid: 'did:plc:bob',
					isOwn: false,
					content: 'bob will delete this'
				}),
				msg('032abf74-1111-4222-8333-444455556670', 4, {
					conversationId: convoA,
					senderDid: 'did:plc:alice',
					isOwn: true,
					...(extractMessageDetails(
						JSON.stringify({ version: 1, messageType: 'text', text: pastedEditPayload })
					) as Partial<Message>)
				})
			]
		],
		[
			convoB,
			[
				msg(msgB1, 1, {
					conversationId: convoB,
					senderDid: 'did:plc:alice',
					isOwn: true,
					content: 'group B message'
				})
			]
		]
	]);

	let serverFetchCount = 0;
	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});
	try {
		persistBrowserAuth('did:plc:alice', 'session-tok', {
			handle: 'alice.bsky.social',
			pds: 'https://bsky.social'
		});

		const makeWorker = () => ({
			openUnifiedClient: async () => ({
				accountDid: 'did:plc:alice',
				accountDidHash: 'alice-hash',
				localStateWasReset: false,
				roleManagementSupported: true,
				supportsImageReplies: true,
				messageEditSupported: true,
				deleteForEveryoneSupported: true,
				localDeleteSupported: true,
				supportsRecoveryAttentionAcknowledgement: true
			}),
			closeUnifiedClient: async () => {},
			getMessages: async (cid: string) => (storedByConvo.get(cid) ?? []).map((r) => ({ ...r })),
			fetchNewMessages: async (cid: string) => {
				serverFetchCount += 1;
				if (cid === convoA && serverFetchCount === 1) {
					// Simulate incoming remote edit and tombstone arriving from another participant on refetch.
					const listA = storedByConvo.get(convoA) ?? [];
					listA.push(
						msg('032abf74-1111-4222-8333-444455556671', 5, {
							conversationId: convoA,
							senderDid: 'did:plc:bob',
							isOwn: false,
							...(extractMessageDetails(incomingEditPayload) as Partial<Message>)
						}),
						msg('032abf74-1111-4222-8333-444455556672', 6, {
							conversationId: convoA,
							senderDid: 'did:plc:bob',
							isOwn: false,
							...(extractMessageDetails(incomingTombstonePayload) as Partial<Message>)
						})
					);
				}
				return (storedByConvo.get(cid) ?? []).map((r) => ({ ...r }));
			},
			editMessage: async (
				cid: string,
				targetMid: string,
				replacementText: string,
				targetSeq?: number
			) => {
				const list = storedByConvo.get(cid) ?? [];
				const maxSeq = list.reduce((m, r) => Math.max(m, r.sequenceNumber ?? 0), 0);
				const payload = buildEditPayloadJson(targetMid, replacementText, targetSeq ?? 1);
				list.push(
					msg('032abf74-1111-4222-8333-444455556673', maxSeq + 1, {
						conversationId: cid,
						senderDid: 'did:plc:alice',
						isOwn: true,
						...(extractMessageDetails(payload) as Partial<Message>)
					})
				);
			},
			deleteMessageForEveryone: async (cid: string, targetMid: string, targetSeq?: number) => {
				const list = storedByConvo.get(cid) ?? [];
				const maxSeq = list.reduce((m, r) => Math.max(m, r.sequenceNumber ?? 0), 0);
				const payload = buildTombstonePayloadJson(targetMid, targetSeq ?? 1);
				list.push(
					msg('032abf74-1111-4222-8333-444455556674', maxSeq + 1, {
						conversationId: cid,
						senderDid: 'did:plc:alice',
						isOwn: true,
						...(extractMessageDetails(payload) as Partial<Message>)
					})
				);
			},
			deleteMessageLocally: async (cid: string, mid: string) => {
				// Strictly group-scoped: only removes rows belonging to `cid`.
				const list = storedByConvo.get(cid) ?? [];
				storedByConvo.set(
					cid,
					list.filter((r) => r.id !== mid)
				);
			}
		});

		__setWorkerFactoryForTests(() => ({
			worker: makeWorker() as unknown as import('comlink').Remote<WorkerApi>,
			terminate: () => {}
		}));

		messages.reset();
		await messages.load(convoA);
		await messages.load(convoB);

		// 1. Pasted control JSON stays visible as literal text and does not mutate msgA1.
		const initialA = get(messages).byConversation.get(convoA) ?? [];
		assert.equal(initialA.find((r) => r.id === msgA1)?.content, 'alice original');
		assert.equal(
			initialA.find((r) => r.id === '032abf74-1111-4222-8333-444455556670')?.content,
			pastedEditPayload
		);

		// 2. Local edit by Alice on msgA1 persists across refetch.
		await messages.editMessage(convoA, msgA1, 'alice edited locally', 1);
		await messages.fetchFromServer(convoA);

		const afterRefetchA = get(messages).byConversation.get(convoA) ?? [];
		const a1 = afterRefetchA.find((r) => r.id === msgA1);
		const a2 = afterRefetchA.find((r) => r.id === msgA2);
		const a3 = afterRefetchA.find((r) => r.id === msgA3);
		assert.equal(a1?.content, 'alice edited locally');
		assert.equal(a1?.edited, true);
		assert.equal(a2?.content, 'bob edited remotely');
		assert.equal(a2?.edited, true);
		assert.equal(a3?.deleted, true);
		assert.equal(a3?.content, '');

		// 3. Cross-group local deletion attempt: deleting msgA1 under convoB must NOT remove msgA1 in convoA.
		await messages.deleteMessageLocally(convoB, msgA1);
		await messages.load(convoA);
		assert.ok(
			(get(messages).byConversation.get(convoA) ?? []).some((r) => r.id === msgA1),
			'local deletion targeting convoB must not remove msgA1 from convoA'
		);
		assert.ok(
			(get(messages).byConversation.get(convoB) ?? []).some((r) => r.id === msgB1),
			'convoB message must remain untouched'
		);

		// 4. Local deletion in convoA removes msgA2 from convoA only.
		await messages.deleteMessageLocally(convoA, msgA2);
		assert.equal(
			(get(messages).byConversation.get(convoA) ?? []).some((r) => r.id === msgA2),
			false
		);

		// 5. Full store reload (reset + fresh load) preserves incoming & local edit/delete,
		// local-only deletion, pasted literal text, and Group B isolation.
		messages.reset();
		await messages.load(convoA);
		await messages.load(convoB);

		const reloadedA = get(messages).byConversation.get(convoA) ?? [];
		assert.equal(reloadedA.find((r) => r.id === msgA1)?.content, 'alice edited locally');
		assert.equal(reloadedA.find((r) => r.id === msgA1)?.edited, true);
		assert.equal(
			reloadedA.some((r) => r.id === msgA2),
			false,
			'locally deleted msgA2 must stay removed after reload'
		);
		assert.equal(reloadedA.find((r) => r.id === msgA3)?.deleted, true);
		assert.equal(
			reloadedA.find((r) => r.id === '032abf74-1111-4222-8333-444455556670')?.content,
			pastedEditPayload
		);

		const reloadedB = get(messages).byConversation.get(convoB) ?? [];
		assert.equal(reloadedB.length, 1);
		assert.equal(reloadedB[0].id, msgB1);
		assert.equal(reloadedB[0].content, 'group B message');
	} finally {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	}
});

test('cross-page and reload mutation folding applies edit and tombstone at seq 51 to seq 1 while enforcing bare DID and room', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	t.after(() => {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});

	const convoA = '11111111-1111-4111-8111-111111111111';
	const convoB = '22222222-2222-4222-8222-222222222222';
	const seq1Id = '032abf74-1111-4222-8333-444455550001';

	const makeHistory = (mode: 'edit' | 'tombstone'): Map<string, Message[]> => {
		const roomA: Message[] = [
			msg(seq1Id, 1, {
				conversationId: convoA,
				senderDid: 'did:plc:alice#device-1',
				isOwn: true,
				content: 'original seq 1 message'
			})
		];
		for (let seq = 2; seq <= 50; seq += 1) {
			roomA.push(
				msg(`032abf74-1111-4222-8333-44445555${String(seq).padStart(4, '0')}`, seq, {
					conversationId: convoA,
					senderDid: seq % 2 === 0 ? 'did:plc:bob#device-1' : 'did:plc:alice#device-1',
					isOwn: seq % 2 === 1,
					content: `filler message ${seq}`
				})
			);
		}
		// Spoofed mutation at seq 52 by a different sender DID (must be ignored)
		roomA.push(
			msg('032abf74-1111-4222-8333-444455550052', 52, {
				conversationId: convoA,
				senderDid: 'did:plc:mallory#device-1',
				isOwn: false,
				...(extractMessageDetails(
					mode === 'edit'
						? buildEditPayloadJson(seq1Id, 'spoofed edit', 1)
						: buildTombstonePayloadJson(seq1Id, 1)
				) as Partial<Message>)
			})
		);
		// Valid author mutation at seq 51 (different device fragment, same bare DID)
		roomA.push(
			msg('032abf74-1111-4222-8333-444455550051', 51, {
				conversationId: convoA,
				senderDid: 'did:plc:alice#device-2',
				isOwn: true,
				...(extractMessageDetails(
					mode === 'edit'
						? buildEditPayloadJson(seq1Id, 'edited across page boundary', 1)
						: buildTombstonePayloadJson(seq1Id, 1)
				) as Partial<Message>)
			})
		);

		// Room B has a message with the SAME id & seq 1 and sender, but NO mutation in room B.
		const roomB: Message[] = [
			msg(seq1Id, 1, {
				conversationId: convoB,
				senderDid: 'did:plc:alice#device-1',
				isOwn: true,
				content: 'room B untouched seq 1'
			})
		];
		return new Map([
			[convoA, roomA],
			[convoB, roomB]
		]);
	};

	for (const mode of ['edit', 'tombstone'] as const) {
		const storedByConvo = makeHistory(mode);
		const worker = {
			openUnifiedClient: async () => ({
				did: 'did:plc:alice',
				deviceId: 'device-1',
				messageEditSupported: true,
				deleteForEveryoneSupported: true,
				localDeleteSupported: true
			}),
			getMessages: async (cid: string, before?: string) => {
				const beforeSeq = before && /^\d+$/.test(before) ? Number(before) : undefined;
				const all = (storedByConvo.get(cid) ?? [])
					.filter((r) => beforeSeq == null || (r.sequenceNumber ?? 0) < beforeSeq)
					.sort((a, b) => (b.sequenceNumber ?? 0) - (a.sequenceNumber ?? 0));
				return all.slice(0, 50).reverse();
			},
			syncMessages: async () => 0,
			markRead: async () => {}
		};

		__setWorkerFactoryForTests(() => ({
			worker: worker as unknown as import('comlink').Remote<WorkerApi>,
			terminate: () => {}
		}));

		messages.reset();
		messages.setAccount('did:plc:alice');

		// First page loads latest 50 rows (seqs 3..52, which includes the control row at seq 51,
		// while seq 1 is NOT on the first page).
		await messages.load(convoA);
		await messages.load(convoB);
		assert.equal(
			(get(messages).byConversation.get(convoA) ?? []).some((m) => m.id === seq1Id),
			false,
			`${mode}: seq 1 should not be on the first page`
		);

		// Paginate older: seq 1 arrives on the older page and must fold the retained seq 51 mutation.
		await messages.loadOlder(convoA);
		const afterPage = get(messages).byConversation.get(convoA) ?? [];
		const targetAfterPage = afterPage.find((m) => m.id === seq1Id);
		assert.ok(targetAfterPage, `${mode}: seq 1 must be present after loadOlder`);
		if (mode === 'edit') {
			assert.equal(targetAfterPage.content, 'edited across page boundary');
			assert.equal(targetAfterPage.edited, true);
			assert.notEqual(targetAfterPage.deleted, true);
		} else {
			assert.equal(targetAfterPage.deleted, true);
			assert.equal(targetAfterPage.content, '');
		}

		// Reload (refreshLocal + full store reset/reload/loadOlder) preserves the folded state.
		await messages.refreshLocal(convoA);
		const afterRefresh = (get(messages).byConversation.get(convoA) ?? []).find(
			(m) => m.id === seq1Id
		);
		if (mode === 'edit') {
			assert.equal(afterRefresh?.content, 'edited across page boundary');
			assert.equal(afterRefresh?.edited, true);
		} else {
			assert.equal(afterRefresh?.deleted, true);
		}

		messages.reset();
		messages.setAccount('did:plc:alice');
		await messages.load(convoA);
		await messages.loadOlder(convoA);
		const afterReload = (get(messages).byConversation.get(convoA) ?? []).find(
			(m) => m.id === seq1Id
		);
		if (mode === 'edit') {
			assert.equal(afterReload?.content, 'edited across page boundary');
			assert.equal(afterReload?.edited, true);
		} else {
			assert.equal(afterReload?.deleted, true);
		}

		// Room B isolation: room A's mutation at seq 51 must never affect room B's seq 1.
		await messages.load(convoB);
		const roomBTarget = (get(messages).byConversation.get(convoB) ?? []).find(
			(m) => m.id === seq1Id
		);
		assert.equal(roomBTarget?.content, 'room B untouched seq 1');
		assert.notEqual(roomBTarget?.edited, true);
		assert.notEqual(roomBTarget?.deleted, true);
	}
});

test('pasted edit and tombstone JSON examples survive as literal text through worker send, projection, previews, reload, and pagination', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	const convoId = '11111111-1111-4111-8111-111111111111';
	const targetId = '032abf74-1111-4222-8333-444455556666';
	const pastedEditJson = buildEditPayloadJson(targetId, 'spoofed edit', 42);
	const pastedTombstoneJson = buildTombstonePayloadJson(targetId, 42);

	// 1. encodeUserTextPayloadJson always wraps literal JSON as messageType: "text"
	for (const literal of [pastedEditJson, pastedTombstoneJson]) {
		const encoded = encodeUserTextPayloadJson(literal);
		assert.deepEqual(JSON.parse(encoded), {
			version: 1,
			messageType: 'text',
			text: literal
		});
		const details = extractMessageDetails(encoded);
		assert.equal(details.messageType, 'text');
		assert.equal(details.content, literal);
		assert.equal(details.edit, undefined);
		assert.equal(details.tombstone, undefined);
		assert.equal(extractProjectedMessageText(details.content), literal);
	}

	// 2. Worker sendMessage wraps pasted edit/tombstone JSON before WasmMlsClient.sendMessage,
	//    and the stored rows survive reload, pagination, and conversation preview updates literally.
	let workerApi!: WorkerApi;
	const bindingKey = `catmosPastedJsonBindings_${Date.now()}`;
	const sentWirePayloads: string[] = [];
	const storedRows: Array<{
		message_id: string;
		conversation_id: string;
		sender_did: string;
		plaintext_json: string;
		created_at_ms: number;
		seq: number;
		is_own: boolean;
	}> = [
		{
			message_id: targetId,
			conversation_id: convoId,
			sender_did: 'did:plc:alice',
			plaintext_json: encodeUserTextPayloadJson('original target message'),
			created_at_ms: 1_700_000_042_000,
			seq: 42,
			is_own: true
		}
	];
	let nextSeq = 43;

	const mockWasmClient = {
		accountDid: () => 'did:plc:alice',
		accountDidHash: () => 'alice-hash',
		setAuthToken: () => {},
		sendMessage: async (cid: string, mid: string, payload: string) => {
			sentWirePayloads.push(payload);
			const seq = nextSeq++;
			storedRows.push({
				message_id: mid,
				conversation_id: cid,
				sender_did: 'did:plc:alice',
				plaintext_json: payload,
				created_at_ms: 1_700_000_000_000 + seq * 1000,
				seq,
				is_own: true
			});
			return { message_id: mid, seq, epoch: 1 };
		},
		listMessages: (_cid: string, beforeSeq: bigint | null | undefined, limit: number) => {
			const cutoff = beforeSeq != null ? Number(beforeSeq) : undefined;
			return storedRows
				.filter((r) => cutoff == null || r.seq < cutoff)
				.sort((a, b) => b.seq - a.seq)
				.slice(0, limit);
		},
		listMembers: () => [{ did: 'did:plc:alice' }],
		getGroupMetadata: () => ({ name: 'Core Engineering', description: '' }),
		listRequests: () => [],
		listConversations: () => [
			{
				conversation_id: convoId,
				group_id: new Uint8Array([1, 2, 3, 4]),
				title: 'Core Engineering',
				members: [{ did: 'did:plc:alice' }],
				unread_count: 0
			}
		],
		syncMessages: async () => 0,
		flushLabyrinthQueue: async () => 0,
		advanceReadState: async () => ({ readThroughSeq: nextSeq })
	};

	Object.assign(globalThis, {
		[bindingKey]: {
			capture: (w: WorkerApi) => {
				workerApi = w;
			},
			client: mockWasmClient
		}
	});
	const modules: Record<string, string> = {
		comlink: `export const expose = globalThis.${bindingKey}.capture;`,
		'catbird-mls-web': `export default async function init() {} export class WasmAuthClient { constructor() {} } export const WasmMlsClient = { openAsync: async () => globalThis.${bindingKey}.client };`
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
		Reflect.deleteProperty(globalThis, bindingKey);
		messages.reset();
		conversations.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	await import(`../src/lib/mls-worker.ts?pasted-json=${Date.now()}`);
	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});
	__setWorkerFactoryForTests(() => ({
		worker: workerApi as unknown as import('comlink').Remote<WorkerApi>,
		terminate: () => {}
	}));

	messages.reset();
	messages.setAccount('did:plc:alice');
	await messages.load(convoId);

	// Send both pasted edit JSON and pasted tombstone JSON as ordinary user messages.
	await messages.send(convoId, pastedEditJson);
	await messages.send(convoId, pastedTombstoneJson);

	assert.equal(sentWirePayloads.length, 2);
	assert.deepEqual(JSON.parse(sentWirePayloads[0]), {
		version: 1,
		messageType: 'text',
		text: pastedEditJson
	});
	assert.deepEqual(JSON.parse(sentWirePayloads[1]), {
		version: 1,
		messageType: 'text',
		text: pastedTombstoneJson
	});

	// Projected conversation preview preserves literal pasted JSON via isProjected: true.
	await conversations.load({ sync: false });
	assert.equal(
		get(conversations).items.find((c) => c.id === convoId)?.lastMessage,
		pastedTombstoneJson
	);
	conversations.applyMessageActivity(convoId, {
		text: pastedEditJson,
		timestamp: new Date().toISOString(),
		isOwn: true,
		isProjected: true
	});
	assert.equal(get(conversations).items.find((c) => c.id === convoId)?.lastMessage, pastedEditJson);
	conversations.applyMessageActivity(convoId, {
		text: pastedTombstoneJson,
		timestamp: new Date().toISOString(),
		isOwn: true,
		isProjected: true
	});
	assert.equal(
		get(conversations).items.find((c) => c.id === convoId)?.lastMessage,
		pastedTombstoneJson
	);

	// Reloading conversations from worker also preserves projected literal JSON preview.
	await conversations.load({ sync: false });
	assert.equal(
		get(conversations).items.find((c) => c.id === convoId)?.lastMessage,
		pastedTombstoneJson
	);

	// Add 50 newer messages so the pasted JSON messages are pushed to an older page,
	// then reload and paginate via loadOlder.
	for (let i = 0; i < 50; i += 1) {
		const seq = nextSeq++;
		storedRows.push({
			message_id: `032abf74-1111-4222-8333-44445556${String(i).padStart(4, '0')}`,
			conversation_id: convoId,
			sender_did: 'did:plc:bob',
			plaintext_json: encodeUserTextPayloadJson(`later message ${i}`),
			created_at_ms: 1_700_000_000_000 + seq * 1000,
			seq,
			is_own: false
		});
	}

	messages.reset();
	messages.setAccount('did:plc:alice');
	await messages.load(convoId);
	await messages.loadOlder(convoId);

	const allLoaded = get(messages).byConversation.get(convoId) ?? [];
	const originalTarget = allLoaded.find((m) => m.id === targetId);
	assert.equal(originalTarget?.content, 'original target message');
	assert.notEqual(originalTarget?.edited, true);
	assert.notEqual(originalTarget?.deleted, true);
	assert.ok(
		allLoaded.some((m) => m.content === pastedEditJson),
		'pasted edit JSON must survive reload and pagination as literal text'
	);
	assert.ok(
		allLoaded.some((m) => m.content === pastedTombstoneJson),
		'pasted tombstone JSON must survive reload and pagination as literal text'
	);
});

test('client pagination keeps hasMore true and loads all 69 visible rows when row 54 of 70 is locally hidden', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	t.after(() => {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});

	const convoId = 'c1111111-1111-4111-8111-111111111111';
	const hiddenRow54Id = '00000000-0000-4000-8000-000000000054';
	const all70: Message[] = [];
	for (let seq = 1; seq <= 70; seq += 1) {
		all70.push(
			msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
				conversationId: convoId,
				senderDid: 'did:plc:alice',
				isOwn: true,
				content: `message #${seq}`
			})
		);
	}
	const locallyDeleted = new Set<string>([hiddenRow54Id]);
	const requestedCursors: Array<string | undefined> = [];

	const worker = {
		openUnifiedClient: async () => ({
			did: 'did:plc:alice',
			deviceId: 'device-1',
			messageEditSupported: true,
			deleteForEveryoneSupported: true,
			localDeleteSupported: true
		}),
		getMessages: async (_cid: string, before?: string, _markRead?: boolean, limit = 50) => {
			requestedCursors.push(before);
			const beforeSeq = before && /^\d+$/.test(before) ? Number(before) : undefined;
			// Mirrors native TauriMlsManager::list_messages refill past locally deleted rows.
			const visible = all70
				.filter(
					(row) =>
						!locallyDeleted.has(row.id) &&
						(beforeSeq == null || (row.sequenceNumber ?? 0) < beforeSeq)
				)
				.sort((a, b) => (b.sequenceNumber ?? 0) - (a.sequenceNumber ?? 0))
				.slice(0, limit)
				.reverse();
			return visible;
		},
		syncMessages: async () => 0,
		markRead: async () => {}
	};

	__setWorkerFactoryForTests(() => ({
		worker: worker as unknown as import('comlink').Remote<WorkerApi>,
		terminate: () => {}
	}));

	messages.reset();
	messages.setAccount('did:plc:alice');

	await messages.load(convoId);
	const page1 = get(messages).byConversation.get(convoId) ?? [];
	assert.equal(page1.length, 50, 'page 1 must refill to 50 visible rows');
	assert.equal(
		page1.some((m) => m.id === hiddenRow54Id),
		false,
		'hidden row 54 must not appear in page 1'
	);
	assert.equal(page1[0]?.sequenceNumber, 20);
	assert.equal(page1[page1.length - 1]?.sequenceNumber, 70);
	assert.equal(
		get(messages).hasMoreByConversation.get(convoId),
		true,
		'hasMore must stay true when 19 older rows remain after refilling past row 54'
	);

	const loadedOlderCount = await messages.loadOlder(convoId);
	assert.equal(loadedOlderCount, 19);
	assert.equal(requestedCursors[1], '20');
	const allVisible = get(messages).byConversation.get(convoId) ?? [];
	assert.equal(allVisible.length, 69);
	assert.equal(allVisible[0]?.sequenceNumber, 1);
	assert.equal(allVisible[allVisible.length - 1]?.sequenceNumber, 70);
	assert.equal(
		allVisible.some((m) => m.id === hiddenRow54Id),
		false
	);
	assert.equal(get(messages).hasMoreByConversation.get(convoId), false);
});

test('messages store pages through all-edit newest page and all-edit older page using raw page cursor', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	t.after(() => {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});

	// Part 1: 1 visible message at seq 1 + 50 edits of it at seq 2..51.
	const convoAllEdit = 'c2222222-2222-4222-8222-222222222222';
	const targetId = '00000000-0000-4000-8000-000000000001';
	const allEditHistory: Message[] = [
		msg(targetId, 1, {
			conversationId: convoAllEdit,
			senderDid: 'did:plc:alice',
			isOwn: true,
			content: 'original v1'
		})
	];
	for (let seq = 2; seq <= 51; seq += 1) {
		allEditHistory.push(
			msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
				conversationId: convoAllEdit,
				senderDid: 'did:plc:alice',
				isOwn: true,
				content: '',
				messageType: 'edit',
				edit: {
					messageId: targetId,
					targetSeq: 1,
					replacementText: `edited v${seq}`
				}
			})
		);
	}

	// Part 2: 1 visible message at seq 1 + 50 edits at seq 2..51 + 50 visible messages at seq 52..101.
	const convoOlderAllEdit = 'c2222222-2222-4222-8222-222222222223';
	const olderAllEditHistory: Message[] = allEditHistory.map((row) => ({
		...row,
		conversationId: convoOlderAllEdit
	}));
	for (let seq = 52; seq <= 101; seq += 1) {
		olderAllEditHistory.push(
			msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
				conversationId: convoOlderAllEdit,
				senderDid: 'did:plc:alice',
				isOwn: true,
				content: `newer message #${seq}`
			})
		);
	}

	const histories = new Map<string, Message[]>([
		[convoAllEdit, allEditHistory],
		[convoOlderAllEdit, olderAllEditHistory]
	]);
	const requestedCursors: Array<{ cid: string; before?: string }> = [];

	const worker = {
		openUnifiedClient: async () => ({
			did: 'did:plc:alice',
			deviceId: 'device-1',
			messageEditSupported: true,
			deleteForEveryoneSupported: true,
			localDeleteSupported: true
		}),
		getMessages: async (cid: string, before?: string, _markRead?: boolean, limit = 50) => {
			requestedCursors.push({ cid, before });
			const beforeSeq = before && /^\d+$/.test(before) ? Number(before) : undefined;
			const source = histories.get(cid) ?? [];
			return source
				.filter((row) => beforeSeq == null || (row.sequenceNumber ?? 0) < beforeSeq)
				.sort((a, b) => (b.sequenceNumber ?? 0) - (a.sequenceNumber ?? 0))
				.slice(0, limit)
				.reverse();
		},
		syncMessages: async () => 0,
		markRead: async () => {}
	};

	__setWorkerFactoryForTests(() => ({
		worker: worker as unknown as import('comlink').Remote<WorkerApi>,
		terminate: () => {}
	}));

	messages.reset();
	messages.setAccount('did:plc:alice');

	// Load room whose newest 50-row page is all edits (seq 2..51): must keep paging with raw cursor '2' to reach seq 1.
	await messages.load(convoAllEdit);
	assert.deepEqual(
		requestedCursors.filter((c) => c.cid === convoAllEdit).map((c) => c.before),
		[undefined, '2']
	);
	const loadedAllEdit = get(messages).byConversation.get(convoAllEdit) ?? [];
	assert.equal(loadedAllEdit.length, 1);
	assert.equal(loadedAllEdit[0]?.id, targetId);
	assert.equal(loadedAllEdit[0]?.content, 'edited v51');
	assert.equal(loadedAllEdit[0]?.edited, true);
	assert.equal(get(messages).hasMoreByConversation.get(convoAllEdit), false);

	// Load room where page 1 is 50 visible messages (seq 52..101) and page 2 is 50 edits (seq 2..51) before seq 1.
	await messages.load(convoOlderAllEdit);
	assert.equal((get(messages).byConversation.get(convoOlderAllEdit) ?? []).length, 50);
	assert.equal(get(messages).hasMoreByConversation.get(convoOlderAllEdit), true);

	const added = await messages.loadOlder(convoOlderAllEdit);
	assert.equal(added, 1);
	assert.deepEqual(
		requestedCursors.filter((c) => c.cid === convoOlderAllEdit).map((c) => c.before),
		[undefined, '52', '2']
	);
	const loadedWithOlder = get(messages).byConversation.get(convoOlderAllEdit) ?? [];
	assert.equal(loadedWithOlder.length, 51);
	assert.equal(loadedWithOlder[0]?.id, targetId);
	assert.equal(loadedWithOlder[0]?.content, 'edited v51');
	assert.equal(loadedWithOlder[0]?.edited, true);
	assert.equal(get(messages).hasMoreByConversation.get(convoOlderAllEdit), false);
});

test('messages store stops cleanly on deleted target with no remaining history and guards against non-advancing cursor', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	t.after(() => {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});

	const convoDeletedTarget = 'c3333333-3333-4333-8333-333333333333';
	const convoStalledLoad = 'c4444444-4444-4444-8444-444444444444';
	const convoStalledLoadOlder = 'c5555555-5555-4555-8555-555555555555';
	const missingTargetId = '00000000-0000-4000-8000-000000000001';

	const makeEditsOnly = (cid: string, startSeq: number, count: number): Message[] => {
		const rows: Message[] = [];
		for (let seq = startSeq; seq < startSeq + count; seq += 1) {
			rows.push(
				msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
					conversationId: cid,
					senderDid: 'did:plc:alice',
					isOwn: true,
					content: '',
					messageType: 'edit',
					edit: {
						messageId: missingTargetId,
						targetSeq: 1,
						replacementText: `orphan edit v${seq}`
					}
				})
			);
		}
		return rows;
	};

	// Deleted target: only 50 edits at seq 2..51 remain; seq 1 was locally deleted so before='2' returns [].
	const deletedTargetEdits = makeEditsOnly(convoDeletedTarget, 2, 50);
	// Stalled load: buggy data source always returns seq 2..51 regardless of `before`.
	const stalledLoadEdits = makeEditsOnly(convoStalledLoad, 2, 50);
	// Stalled loadOlder: page 1 has 50 visible rows (seq 52..101), older page ignores `before` and repeats seq 52..101 edits.
	const stalledOlderVisible: Message[] = [];
	for (let seq = 52; seq <= 101; seq += 1) {
		stalledOlderVisible.push(
			msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
				conversationId: convoStalledLoadOlder,
				senderDid: 'did:plc:alice',
				isOwn: true,
				content: `visible #${seq}`
			})
		);
	}
	const stalledOlderEdits = makeEditsOnly(convoStalledLoadOlder, 52, 50);

	const cursorsByRoom = new Map<string, Array<string | undefined>>();
	const recordCursor = (cid: string, before?: string) => {
		const list = cursorsByRoom.get(cid) ?? [];
		list.push(before);
		cursorsByRoom.set(cid, list);
	};

	const worker = {
		openUnifiedClient: async () => ({
			did: 'did:plc:alice',
			deviceId: 'device-1',
			messageEditSupported: true,
			deleteForEveryoneSupported: true,
			localDeleteSupported: true
		}),
		getMessages: async (cid: string, before?: string) => {
			recordCursor(cid, before);
			if (cid === convoDeletedTarget) {
				const beforeSeq = before && /^\d+$/.test(before) ? Number(before) : undefined;
				return deletedTargetEdits.filter(
					(row) => beforeSeq == null || (row.sequenceNumber ?? 0) < beforeSeq
				);
			}
			if (cid === convoStalledLoad) {
				// Non-advancing cursor: always returns the same 50 edits starting at seq 2.
				return stalledLoadEdits;
			}
			if (cid === convoStalledLoadOlder) {
				if (!before) return stalledOlderVisible;
				// Non-advancing cursor: returns 50 edits whose minimum seq (52) does not advance past cursor '52'.
				return stalledOlderEdits;
			}
			return [];
		},
		syncMessages: async () => 0,
		markRead: async () => {}
	};

	__setWorkerFactoryForTests(() => ({
		worker: worker as unknown as import('comlink').Remote<WorkerApi>,
		terminate: () => {}
	}));

	messages.reset();
	messages.setAccount('did:plc:alice');

	// Case 1: Deleted target with no remaining history.
	await messages.load(convoDeletedTarget);
	assert.deepEqual(cursorsByRoom.get(convoDeletedTarget), [undefined, '2']);
	assert.deepEqual(get(messages).byConversation.get(convoDeletedTarget), []);
	assert.equal(get(messages).hasMoreByConversation.get(convoDeletedTarget), false);

	// Even if loadOlder is invoked afterward with 0 visible rows, it uses raw cursor '2' and terminates cleanly.
	const olderAfterDeleted = await messages.loadOlder(convoDeletedTarget);
	assert.equal(olderAfterDeleted, 0);
	assert.deepEqual(cursorsByRoom.get(convoDeletedTarget), [undefined, '2', '2']);
	assert.equal(get(messages).hasMoreByConversation.get(convoDeletedTarget), false);
	assert.equal(get(messages).loadingOlderByConversation.get(convoDeletedTarget), false);

	// Case 2: Non-advancing cursor during initial load (must break after repeated cursor '2' instead of looping).
	await messages.load(convoStalledLoad);
	assert.deepEqual(cursorsByRoom.get(convoStalledLoad), [undefined, '2']);
	assert.deepEqual(get(messages).byConversation.get(convoStalledLoad), []);
	assert.equal(get(messages).hasMoreByConversation.get(convoStalledLoad), false);

	// Case 3: Non-advancing cursor during loadOlder (must break after 1 fetch and clear hasMore/loadingOlder).
	await messages.load(convoStalledLoadOlder);
	assert.equal((get(messages).byConversation.get(convoStalledLoadOlder) ?? []).length, 50);
	assert.equal(get(messages).hasMoreByConversation.get(convoStalledLoadOlder), true);

	const stalledOlderAdded = await messages.loadOlder(convoStalledLoadOlder);
	assert.equal(stalledOlderAdded, 0);
	assert.deepEqual(cursorsByRoom.get(convoStalledLoadOlder), [undefined, '52']);
	assert.equal(get(messages).hasMoreByConversation.get(convoStalledLoadOlder), false);
	assert.equal(get(messages).loadingOlderByConversation.get(convoStalledLoadOlder), false);
});

test('messages store handles 49 edits normally and pages past 50 edits, 100 edits, 50 reactions, 50 deletes, and 50 mixed controls targeting distinct messages', async (t) => {
	const { get } = await import('svelte/store');
	const { messages } = await import('../src/lib/stores/messages.ts');
	const { __setWorkerFactoryForTests, clearBrowserAuth, persistBrowserAuth } =
		await import('../src/lib/wasm.ts');

	const origSessionStorage = globalThis.sessionStorage;
	const storageMap = new Map<string, string>();
	Object.defineProperty(globalThis, 'sessionStorage', {
		value: {
			getItem: (k: string) => storageMap.get(k) ?? null,
			setItem: (k: string, v: string) => void storageMap.set(k, v),
			removeItem: (k: string) => void storageMap.delete(k),
			clear: () => storageMap.clear(),
			key: () => null,
			length: 0
		} as unknown as Storage,
		configurable: true
	});

	t.after(() => {
		messages.reset();
		clearBrowserAuth();
		__setWorkerFactoryForTests(null);
		Object.defineProperty(globalThis, 'sessionStorage', {
			value: origSessionStorage,
			configurable: true
		});
	});

	persistBrowserAuth('did:plc:alice', 'session-token', {
		handle: 'alice.bsky.social',
		pds: 'https://bsky.social'
	});

	const makeVisibleRows = (cid: string, count: number): Message[] =>
		Array.from({ length: count }, (_, i) => {
			const seq = i + 1;
			return msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
				conversationId: cid,
				senderDid: 'did:plc:alice',
				isOwn: true,
				content: `original #${seq}`
			});
		});

	const makeEditRow = (cid: string, seq: number, targetSeq: number): Message =>
		msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
			conversationId: cid,
			senderDid: 'did:plc:alice',
			isOwn: true,
			content: '',
			messageType: 'edit',
			edit: {
				messageId: `00000000-0000-4000-8000-${String(targetSeq).padStart(12, '0')}`,
				targetSeq,
				replacementText: `edited #${targetSeq} at ${seq}`
			}
		});

	const makeReactionRow = (cid: string, seq: number, targetSeq: number): Message =>
		msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
			conversationId: cid,
			senderDid: 'did:plc:bob',
			isOwn: false,
			content: '',
			messageType: 'reaction',
			reaction: {
				messageId: `00000000-0000-4000-8000-${String(targetSeq).padStart(12, '0')}`,
				emoji: '🔥',
				action: 'add'
			}
		});

	const makeTombstoneRow = (cid: string, seq: number, targetSeq: number): Message =>
		msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
			conversationId: cid,
			senderDid: 'did:plc:alice',
			isOwn: true,
			content: '',
			messageType: 'tombstone',
			tombstone: {
				messageId: `00000000-0000-4000-8000-${String(targetSeq).padStart(12, '0')}`,
				targetSeq
			}
		});

	const makeControlRow = (cid: string, seq: number): Message =>
		msg(`00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`, seq, {
			conversationId: cid,
			senderDid: 'did:plc:bob',
			isOwn: false,
			content: '',
			messageType: 'control'
		});

	const convo49Edits = 'd1000000-0000-4000-8000-000000000049';
	const convo50Edits = 'd1000000-0000-4000-8000-000000000050';
	const convo100Edits = 'd1000000-0000-4000-8000-000000000100';
	const convo50Reactions = 'd2000000-0000-4000-8000-000000000050';
	const convo50Deletes = 'd3000000-0000-4000-8000-000000000050';
	const convo50Mixed = 'd4000000-0000-4000-8000-000000000050';

	const rowsByRoom = new Map<string, Message[]>([
		[
			convo49Edits,
			[
				...makeVisibleRows(convo49Edits, 50),
				...Array.from({ length: 49 }, (_, i) => makeEditRow(convo49Edits, 51 + i, i + 1))
			]
		],
		[
			convo50Edits,
			[
				...makeVisibleRows(convo50Edits, 50),
				...Array.from({ length: 50 }, (_, i) => makeEditRow(convo50Edits, 51 + i, i + 1))
			]
		],
		[
			convo100Edits,
			[
				...makeVisibleRows(convo100Edits, 50),
				...Array.from({ length: 100 }, (_, i) => makeEditRow(convo100Edits, 51 + i, (i % 50) + 1))
			]
		],
		[
			convo50Reactions,
			[
				...makeVisibleRows(convo50Reactions, 50),
				...Array.from({ length: 50 }, (_, i) => makeReactionRow(convo50Reactions, 51 + i, i + 1))
			]
		],
		[
			convo50Deletes,
			[
				...makeVisibleRows(convo50Deletes, 50),
				...Array.from({ length: 50 }, (_, i) => makeTombstoneRow(convo50Deletes, 51 + i, i + 1))
			]
		],
		[
			convo50Mixed,
			[
				...makeVisibleRows(convo50Mixed, 50),
				...Array.from({ length: 15 }, (_, i) => makeEditRow(convo50Mixed, 51 + i, i + 1)),
				...Array.from({ length: 15 }, (_, i) => makeReactionRow(convo50Mixed, 66 + i, 16 + i)),
				...Array.from({ length: 10 }, (_, i) => makeTombstoneRow(convo50Mixed, 81 + i, 31 + i)),
				...Array.from({ length: 10 }, (_, i) => makeControlRow(convo50Mixed, 91 + i))
			]
		]
	]);

	const cursorsByRoom = new Map<string, Array<string | undefined>>();
	const worker = {
		openUnifiedClient: async () => ({
			did: 'did:plc:alice',
			deviceId: 'device-1',
			messageEditSupported: true,
			deleteForEveryoneSupported: true,
			localDeleteSupported: true
		}),
		getMessages: async (cid: string, before?: string, _markRead?: boolean, limit = 50) => {
			const list = cursorsByRoom.get(cid) ?? [];
			list.push(before);
			cursorsByRoom.set(cid, list);
			const rows = rowsByRoom.get(cid) ?? [];
			const beforeSeq = before && /^\d+$/.test(before) ? Number(before) : undefined;
			return rows
				.filter((row) => beforeSeq == null || (row.sequenceNumber ?? 0) < beforeSeq)
				.sort((a, b) => (b.sequenceNumber ?? 0) - (a.sequenceNumber ?? 0))
				.slice(0, limit)
				.reverse();
		},
		syncMessages: async () => 0,
		markRead: async () => {}
	};

	__setWorkerFactoryForTests(() => ({
		worker: worker as unknown as import('comlink').Remote<WorkerApi>,
		terminate: () => {}
	}));

	messages.reset();
	messages.setAccount('did:plc:alice');

	// 49 edits targeting 49 different messages: page 1 has 1 visible row (seq 50) + 49 edits,
	// so load issues a single fetch, sets hasMore=true, and loadOlder pages back cleanly.
	await messages.load(convo49Edits);
	assert.deepEqual(cursorsByRoom.get(convo49Edits), [undefined]);
	assert.equal((get(messages).byConversation.get(convo49Edits) ?? []).length, 1);
	assert.equal(get(messages).byConversation.get(convo49Edits)?.[0]?.sequenceNumber, 50);
	assert.equal(get(messages).hasMoreByConversation.get(convo49Edits), true);
	const added49 = await messages.loadOlder(convo49Edits);
	assert.equal(added49, 49);
	assert.deepEqual(cursorsByRoom.get(convo49Edits), [undefined, '50']);
	const rowsAfter49 = get(messages).byConversation.get(convo49Edits) ?? [];
	assert.equal(rowsAfter49.length, 50);
	assert.equal(rowsAfter49[0]?.content, 'edited #1 at 51');
	assert.equal(rowsAfter49[48]?.content, 'edited #49 at 99');
	assert.equal(rowsAfter49[49]?.content, 'original #50');
	assert.equal(get(messages).hasMoreByConversation.get(convo49Edits), false);

	// 50 edits targeting 50 different messages: load automatically fetches page 2 with cursor '51'.
	await messages.load(convo50Edits);
	assert.deepEqual(cursorsByRoom.get(convo50Edits), [undefined, '51']);
	const rowsAfter50 = get(messages).byConversation.get(convo50Edits) ?? [];
	assert.equal(rowsAfter50.length, 50);
	assert.equal(rowsAfter50[0]?.content, 'edited #1 at 51');
	assert.equal(rowsAfter50[49]?.content, 'edited #50 at 100');
	assert.equal(
		rowsAfter50.every((row) => row.edited === true),
		true
	);

	// 100 edits across two full control pages: load fetches '101' then '51' and folds latest edits.
	await messages.load(convo100Edits);
	assert.deepEqual(cursorsByRoom.get(convo100Edits), [undefined, '101', '51']);
	const rowsAfter100 = get(messages).byConversation.get(convo100Edits) ?? [];
	assert.equal(rowsAfter100.length, 50);
	assert.equal(rowsAfter100[0]?.content, 'edited #1 at 101');
	assert.equal(rowsAfter100[49]?.content, 'edited #50 at 150');

	// 50 reactions targeting 50 different messages.
	await messages.load(convo50Reactions);
	assert.deepEqual(cursorsByRoom.get(convo50Reactions), [undefined, '51']);
	const rowsAfterReactions = get(messages).byConversation.get(convo50Reactions) ?? [];
	assert.equal(rowsAfterReactions.length, 50);
	assert.equal(
		rowsAfterReactions.every((row) => row.reactions?.['🔥']?.includes('did:plc:bob')),
		true
	);

	// 50 deletes (tombstones) targeting 50 different messages.
	await messages.load(convo50Deletes);
	assert.deepEqual(cursorsByRoom.get(convo50Deletes), [undefined, '51']);
	const rowsAfterDeletes = get(messages).byConversation.get(convo50Deletes) ?? [];
	assert.equal(rowsAfterDeletes.length, 50);
	assert.equal(
		rowsAfterDeletes.every((row) => row.deleted === true && row.content === ''),
		true
	);

	// 50 mixed controls (15 edits + 15 reactions + 10 tombstones + 10 generic control rows).
	await messages.load(convo50Mixed);
	assert.deepEqual(cursorsByRoom.get(convo50Mixed), [undefined, '51']);
	const rowsAfterMixed = get(messages).byConversation.get(convo50Mixed) ?? [];
	assert.equal(rowsAfterMixed.length, 50);
	assert.equal(rowsAfterMixed[0]?.edited, true);
	assert.equal(rowsAfterMixed[0]?.content, 'edited #1 at 51');
	assert.deepEqual(rowsAfterMixed[15]?.reactions?.['🔥'], ['did:plc:bob']);
	assert.equal(rowsAfterMixed[30]?.deleted, true);
	assert.equal(rowsAfterMixed[49]?.content, 'original #50');
});
