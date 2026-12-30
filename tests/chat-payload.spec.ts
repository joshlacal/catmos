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

test('worker editMessage and deleteMessageForEveryone use typed WASM methods when present and interoperable non-double-wrapped sendMessage fallback on pinned package', async () => {
	const convoId = '11111111-1111-4111-8111-111111111111';

	// Helper mirroring pinned catbird-mls-web `canonical_labyrinth_frame_for_text` +
	// `chat_wire::canonical_labyrinth_frame_json` + `archive_policy::stamp_outgoing`.
	function simulatePinnedSendMessage(input: string): { displayJson: string; wireJson: string } {
		const parsed = JSON.parse(input) as Record<string, unknown>;
		if (typeof parsed.text === 'string') {
			// Recognized as structured MLSMessagePayload (version + messageType + text) — NOT double-wrapped.
			return {
				displayJson: input,
				wireJson: JSON.stringify({ ...parsed, backupPolicy: 1 })
			};
		}
		// Missing `text` string causes pinned WASM to double-wrap as plain text!
		const displayJson = JSON.stringify({ text: input });
		const wireJson = JSON.stringify({
			version: 1,
			messageType: 'text',
			text: input,
			backupPolicy: 1
		});
		return { displayJson, wireJson };
	}

	// 1. Typed WASM client (sendEdit / sendTombstone present)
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
			await api.openUnifiedClient({
				accountDid: 'did:plc:alice',
				deviceId: 'device-1',
				homeDsDid: '',
				homeDsEndpoint: '',
				pdsEndpoint: '',
				dbKeyHex: '',
				authToken: 'token'
			});

			await api.editMessage(convoId, target, 'edited via typed sendEdit', 7);
			await api.deleteMessageForEveryone(convoId, target, 7);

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

	// 2. Pinned WASM client (no sendEdit / sendTombstone): falls back to sendMessage with `text: ''`,
	// resolves original target row locally, emits canonical #messageTarget matching catbird-mls-web #98,
	// rejects unavailable/invalid targets before sending, and interoperates cleanly with a second client.
	{
		let api!: WorkerApi;
		const fixtureTarget = '032abf74-1111-4222-8333-444455556666';
		const zeroSeqTarget = '032abf74-1111-4222-8333-444455556667';
		const controlRowId = '032abf74-1111-4222-8333-444455556668';
		const sentFrames: Array<{ messageId: string; displayJson: string; wireJson: string }> = [];

		const localRows = [
			{
				message_id: fixtureTarget,
				conversation_id: convoId,
				seq: 42,
				plaintext_json: JSON.stringify({ version: 1, messageType: 'text', text: 'original' })
			},
			{
				message_id: zeroSeqTarget,
				conversation_id: convoId,
				seq: 0,
				plaintext_json: JSON.stringify({ version: 1, messageType: 'text', text: 'missing seq' })
			},
			{
				message_id: controlRowId,
				conversation_id: convoId,
				seq: 43,
				plaintext_json: buildEditPayloadJson(fixtureTarget, 'earlier edit', 42)
			}
		];

		const pinnedClient = {
			accountDid: () => 'did:plc:alice',
			accountDidHash: () => 'alice-hash',
			setAuthToken: () => {},
			listMessages: () => localRows,
			sendMessage: async (_cid: string, messageId: string, text: string) => {
				const framed = simulatePinnedSendMessage(text);
				sentFrames.push({ messageId, ...framed });
				return {
					message_id: messageId,
					conversation_id: convoId,
					plaintext_json: framed.displayJson
				};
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
			await api.openUnifiedClient({
				accountDid: 'did:plc:alice',
				deviceId: 'device-1',
				homeDsDid: '',
				homeDsEndpoint: '',
				pdsEndpoint: '',
				dbKeyHex: '',
				authToken: 'token'
			});

			// Omit targetSeq on edit to prove local original-row resolution populates targetSeq = 42.
			await api.editMessage(convoId, fixtureTarget, 'Fixed typo');
			await api.deleteMessageForEveryone(convoId, fixtureTarget, 42);

			// Unavailable target (both with omitted and caller-supplied targetSeq) must fail before sending.
			await assert.rejects(
				() => api.editMessage(convoId, '00000000-0000-4000-8000-000000000099', 'missing'),
				/unavailable target/i
			);
			await assert.rejects(
				() => api.editMessage(convoId, '00000000-0000-4000-8000-000000000099', 'missing', 42),
				/unavailable target/i
			);
			await assert.rejects(
				() => api.deleteMessageForEveryone(convoId, '00000000-0000-4000-8000-000000000099'),
				/unavailable target/i
			);
			// Original row with missing/zero seq, non-original control row, mismatched seq, and out-of-range seq all fail.
			await assert.rejects(
				() => api.editMessage(convoId, zeroSeqTarget, 'bad seq'),
				/invalid seq/i
			);
			await assert.rejects(
				() => api.deleteMessageForEveryone(convoId, controlRowId),
				/not an original message body/i
			);
			await assert.rejects(
				() => api.editMessage(convoId, fixtureTarget, 'wrong seq', 99),
				/does not match original message seq 42/i
			);
			await assert.rejects(
				() => api.editMessage(convoId, fixtureTarget, 'zero seq', 0),
				/out of range/i
			);
			await assert.rejects(
				() => api.deleteMessageForEveryone(convoId, fixtureTarget, Number.MAX_SAFE_INTEGER + 1),
				/out of range/i
			);

			assert.equal(sentFrames.length, 2);

			// Verify outgoing wire representation matches the shared catbird-mls-web #98 fixture and
			// was not double-wrapped by pinned canonical_labyrinth_frame_for_text.
			const editWire = JSON.parse(sentFrames[0].wireJson) as Record<string, unknown>;
			assert.deepEqual(editWire, {
				version: 1,
				messageType: 'edit',
				text: '',
				backupPolicy: 1,
				edit: {
					$type: 'blue.catbird.chat.defs#editFrameBody',
					target: {
						targetSeq: 42,
						targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
					},
					replacementText: 'Fixed typo'
				}
			});

			const tombstoneWire = JSON.parse(sentFrames[1].wireJson) as Record<string, unknown>;
			assert.deepEqual(tombstoneWire, {
				version: 1,
				messageType: 'tombstone',
				text: '',
				backupPolicy: 1,
				tombstone: {
					$type: 'blue.catbird.chat.defs#tombstoneFrameBody',
					target: {
						targetSeq: 42,
						targetMessageId: { $bytes: 'Ayq/dBERQiKDM0REVVVmZg==' }
					}
				}
			});

			// Verify both Client 1 (sender displayJson) and Client 2 (receiver wireJson) fold cleanly.
			for (const [role, editJson, tombstoneJson, isOwn] of [
				['sender', sentFrames[0].displayJson, sentFrames[1].displayJson, true],
				['second-client-receiver', sentFrames[0].wireJson, sentFrames[1].wireJson, false]
			] as const) {
				const editDetails = extractMessageDetails(editJson);
				assert.equal(editDetails.messageType, 'edit', `${role} edit must classify as edit`);
				assert.equal(editDetails.edit?.messageId, fixtureTarget);
				assert.equal(editDetails.edit?.targetSeq, 42);
				assert.equal(editDetails.edit?.replacementText, 'Fixed typo');
				assert.equal(isSilentIncoming(editDetails), true);

				const tombstoneDetails = extractMessageDetails(tombstoneJson);
				assert.equal(
					tombstoneDetails.messageType,
					'tombstone',
					`${role} tombstone must classify as tombstone`
				);
				assert.equal(tombstoneDetails.tombstone?.messageId, fixtureTarget);
				assert.equal(tombstoneDetails.tombstone?.targetSeq, 42);
				assert.equal(isSilentIncoming(tombstoneDetails), true);

				const baseRow = msg(fixtureTarget, 42, { senderDid: 'did:plc:alice', isOwn });
				const editRow = msg(sentFrames[0].messageId, 43, {
					senderDid: 'did:plc:alice',
					isOwn,
					...editDetails
				} as Partial<Message>);
				const tombstoneRow = msg(sentFrames[1].messageId, 44, {
					senderDid: 'did:plc:alice',
					isOwn,
					...tombstoneDetails
				} as Partial<Message>);

				const afterEdit = reconcileMessages([], [baseRow, editRow]);
				assert.equal(afterEdit.length, 1);
				assert.equal(afterEdit[0].content, 'Fixed typo');
				assert.equal(afterEdit[0].edited, true);

				const afterDelete = reconcileMessages(afterEdit, [baseRow, editRow, tombstoneRow]);
				assert.equal(afterDelete.length, 1);
				assert.equal(afterDelete[0].deleted, true);
				assert.equal(afterDelete[0].content, '');
			}

			// An un-upgraded second client (only knowing text/reaction/system) sees `text: ''` +
			// unknown messageType -> classifies as silent control rather than raw JSON text.
			assert.equal(editWire.text, '');
			assert.equal(tombstoneWire.text, '');
			assert.notEqual(editWire.messageType, 'text');
			assert.notEqual(tombstoneWire.messageType, 'text');
		} finally {
			hooks.deregister();
			Reflect.deleteProperty(globalThis, 'catmosPinnedMutationBindings');
		}
	}
});
