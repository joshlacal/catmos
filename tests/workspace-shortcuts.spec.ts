import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { workspaceShortcut } from '../src/lib/workspace-shortcuts.ts';

const command = {
	metaKey: true,
	ctrlKey: false,
	altKey: false,
	shiftKey: false,
	defaultPrevented: false,
	isComposing: false,
	repeat: false
};
const control = { ...command, metaKey: false, ctrlKey: true };
const option = { ...command, metaKey: false, altKey: true };

function withDialogs(...toggles: (string | null)[]) {
	return {
		querySelectorAll(selector: string) {
			assert.equal(selector, 'dialog[open]');
			return toggles.map((toggle) => ({
				getAttribute: (name: string) => (name === 'data-workspace-toggle' ? toggle : null)
			}));
		}
	};
}

describe('Workspace keyboard shortcuts', () => {
	it('keeps a new group draft or settings form open on every workspace command', () => {
		for (const key of ['k', 'n', 'b', ',', 'i']) {
			for (const modifier of [command, control]) {
				const event = { ...modifier, key };
				assert.equal(workspaceShortcut(event, event.metaKey, withDialogs()), key);
				assert.equal(workspaceShortcut(event, event.metaKey, withDialogs(null)), 'consume');
				assert.equal(workspaceShortcut(event, !event.metaKey, withDialogs()), null);
			}
		}
	});

	it('only toggles the current standalone drawer or palette, never a parent dialog', () => {
		for (const key of ['i', 'k']) {
			const event = { ...command, key };
			assert.equal(workspaceShortcut(event, true, withDialogs(key)), key);
			assert.equal(workspaceShortcut(event, true, withDialogs(key, null)), 'consume');
			assert.equal(workspaceShortcut(event, true, withDialogs(null, key)), 'consume');
			assert.equal(workspaceShortcut({ ...event, repeat: true }, true, withDialogs(key)), 'consume');
		}
		assert.equal(workspaceShortcut({ ...control, key: 'k' }, false, withDialogs('i')), 'consume');
		assert.equal(workspaceShortcut({ ...control, key: 'i' }, false, withDialogs('k')), 'consume');
	});

	it('cycles chats only outside dialogs, including when held down', () => {
		for (const key of ['ArrowUp', 'ArrowDown']) {
			const event = { ...option, key, repeat: true };
			assert.equal(workspaceShortcut(event, true, withDialogs()), key);
			assert.equal(workspaceShortcut(event, true, withDialogs(null)), null);
		}
	});

	it('leaves native dismissal, editor commands and input methods alone', () => {
		for (const event of [
			{ ...option, altKey: false, key: 'Escape' },
			{ ...command, key: 'a' },
			{ ...command, key: 'k', ctrlKey: true },
			{ ...command, key: 'k', isComposing: true },
			{ ...command, key: 'k', defaultPrevented: true }
		]) {
			assert.equal(workspaceShortcut(event, true, withDialogs(null)), null);
		}
	});
});
