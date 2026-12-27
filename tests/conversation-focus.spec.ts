import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { conversationRowId, focusConversationPane } from '../src/lib/conversation-focus.ts';

function fixture(view: 'list' | 'thread' | 'wide', dialogOpen = false) {
	const focused: string[] = [];
	function target(name: string, visible: boolean) {
		return {
			getClientRects: () => ({ length: visible ? 1 : 0 }),
			focus: () => focused.push(name)
		};
	}
	const targets = new Map([
		['main-thread', target('thread', view !== 'list')],
		['sidebar', target('sidebar', view !== 'thread')],
		['conversation-back', target('back', view === 'thread')],
		[conversationRowId('other'), target('other', view !== 'thread')],
		[conversationRowId('design'), target('design', view !== 'thread')]
	]);
	const doc = {
		getElementById: (id: string) => targets.get(id) ?? null,
		querySelector(selector: string) {
			if (selector === 'dialog[open]') return dialogOpen ? target('dialog', true) : null;
			assert.equal(selector, '#sidebar input[name="sidebar-filter"]:checked');
			return target('active filter', view === 'list');
		}
	};
	return { doc, focused };
}

describe('Compact conversation focus', () => {
	it('opens at Back and returns to the same conversation, regardless of row order', () => {
		const thread = fixture('thread');
		focusConversationPane(thread.doc, 'forward', 'design');
		assert.deepEqual(thread.focused, ['back']);

		const list = fixture('list');
		focusConversationPane(list.doc, 'backward', 'design');
		assert.deepEqual(list.focused, ['design']);
	});

	it('returns to the active filter if reading removed the original row', () => {
		const list = fixture('list');
		focusConversationPane(list.doc, 'backward', 'read');
		assert.deepEqual(list.focused, ['active filter']);
	});

	it('leaves both panes alone on desktop or behind an open dialog', () => {
		for (const state of [fixture('wide'), fixture('thread', true), fixture('list', true)]) {
			focusConversationPane(state.doc, 'forward', 'design');
			focusConversationPane(state.doc, 'backward', 'design');
			assert.deepEqual(state.focused, []);
		}
	});

	it('ignores an outdated transition if the other pane is already visible', () => {
		const thread = fixture('thread');
		const list = fixture('list');
		focusConversationPane(thread.doc, 'backward', 'design');
		focusConversationPane(list.doc, 'forward', 'design');
		assert.deepEqual(thread.focused.concat(list.focused), []);
	});
});
