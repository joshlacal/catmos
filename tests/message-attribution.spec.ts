import assert from 'node:assert/strict';
import { test } from 'node:test';
import { readFileSync } from 'node:fs';
import { extractMessageDetails } from '../src/lib/message-embed.ts';
import { extractMessagePreview } from '../src/lib/stores/conversations.ts';

const payload = (extra: Record<string, unknown>) => JSON.stringify({ version: 1, ...extra });
const backupChange = (enabled: boolean) =>
	payload({
		messageType: 'system',
		text: 'ignored',
		historyBackupChange: enabled,
		backupPolicy: 1,
		noBackup: true
	});

test('system or event typed text is an ordinary message from its sender', () => {
	for (const type of ['system', 'event']) {
		for (const text of ['See you at six', 'history_boundary.new_member', 'toString']) {
			assert.deepEqual(extractMessageDetails(payload({ messageType: type, text })), {
				messageType: 'text',
				content: text
			});
			assert.deepEqual(extractMessageDetails(JSON.stringify({ type, text })), {
				messageType: 'text',
				content: text
			});
		}
	}
	const partial = payload({ messageType: 'system', text: 'hi', historyBackupChange: false });
	assert.deepEqual(extractMessageDetails(partial), { messageType: 'text', content: 'hi' });
});

test('status rows are event lines with fixed wording', () => {
	for (const [json, content] of [
		[backupChange(false), 'History backup turned off'],
		[backupChange(true), 'History backup turned on'],
		[payload({ messageType: 'adminAction' }), 'Group settings updated'],
		[
			payload({ messageType: 'system', text: 'message.undecryptable' }),
			"This message couldn't be decrypted on this device"
		],
		[
			payload({ messageType: 'system', text: 'message.unavailable' }),
			'This message is no longer available'
		]
	]) {
		assert.deepEqual(extractMessageDetails(json), { messageType: 'event', content });
		assert.equal(extractMessagePreview(extractMessageDetails(json).content), content);
	}
});

test('the event line names its sender and has no lock', () => {
	const source = readFileSync(
		new URL('../src/lib/components/MessageBubble.svelte', import.meta.url),
		'utf8'
	);
	const branch = source.slice(source.indexOf('{#if isEvent}'), source.indexOf('<article'));
	assert.match(branch, /\{isOwn \? 'You' : displayName\}: \{message\.content\}/);
	assert.doesNotMatch(branch, /<Icon/);
});
