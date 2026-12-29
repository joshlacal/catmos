import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, it } from 'node:test';

import { useRovingMenu } from '../src/lib/utils/popover.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SRC_ROOT = path.resolve(__dirname, '../src');

type Listener = (event: unknown) => void;

class MockElement {
	tagName: string;
	id = '';
	attrs = new Map<string, string>();
	children: MockElement[] = [];
	parent: MockElement | null = null;
	tabIndex = 0;
	hidden = false;
	disabled = false;
	isConnected = true;
	popoverOpen = false;
	listeners = new Map<string, Set<Listener>>();
	doc: MockDocument;

	constructor(doc: MockDocument, tagName: string, attrs: Record<string, string> = {}) {
		this.doc = doc;
		this.tagName = tagName.toUpperCase();
		for (const [k, v] of Object.entries(attrs)) {
			if (k === 'id') this.id = v;
			if (k === 'disabled') this.disabled = true;
			if (k === 'hidden') this.hidden = true;
			this.attrs.set(k, v);
		}
	}

	appendChild(child: MockElement): MockElement {
		child.parent = this;
		this.children.push(child);
		return child;
	}

	hasAttribute(name: string): boolean {
		return this.attrs.has(name);
	}

	getAttribute(name: string): string | null {
		return this.attrs.get(name) ?? null;
	}

	setAttribute(name: string, value: string): void {
		if (name === 'id') this.id = value;
		if (name === 'disabled') this.disabled = true;
		if (name === 'hidden') this.hidden = true;
		this.attrs.set(name, value);
	}

	removeAttribute(name: string): void {
		if (name === 'disabled') this.disabled = false;
		if (name === 'hidden') this.hidden = false;
		this.attrs.delete(name);
	}

	contains(other: MockElement | null): boolean {
		let cur: MockElement | null = other;
		while (cur) {
			if (cur === this) return true;
			cur = cur.parent;
		}
		return false;
	}

	matches(selector: string): boolean {
		if (selector === ':popover-open') return this.popoverOpen;
		const parts = selector.split(',').map((s) => s.trim());
		return parts.some((part) => this.matchesSingle(part));
	}

	private matchesSingle(sel: string): boolean {
		let remaining = sel;
		if (remaining.startsWith('.')) {
			const classMatch = remaining.match(/^\.([a-zA-Z0-9_-]+)/);
			if (!classMatch) return false;
			const classes = (this.getAttribute('class') ?? '').split(/\s+/);
			if (!classes.includes(classMatch[1])) return false;
			remaining = remaining.slice(classMatch[0].length);
		} else if (/^[a-zA-Z]/.test(remaining)) {
			const tagMatch = remaining.match(/^([a-zA-Z0-9]+)/);
			if (!tagMatch || this.tagName !== tagMatch[1].toUpperCase()) return false;
			remaining = remaining.slice(tagMatch[0].length);
		}

		const notRe = /:not\(([^)]+)\)/g;
		let notMatch: RegExpExecArray | null;
		while ((notMatch = notRe.exec(remaining)) !== null) {
			if (this.matchesSingle(notMatch[1])) return false;
		}
		remaining = remaining.replace(notRe, '');

		const attrRe = /\[([^\]=]+)(?:="([^"]*)")?\]/g;
		let attrMatch: RegExpExecArray | null;
		while ((attrMatch = attrRe.exec(remaining)) !== null) {
			const [, attrName, attrVal] = attrMatch;
			if (attrName === 'disabled') {
				if (!this.disabled && !this.hasAttribute('disabled')) return false;
			} else if (attrVal !== undefined) {
				if (this.getAttribute(attrName) !== attrVal) return false;
			} else if (!this.hasAttribute(attrName)) {
				return false;
			}
		}
		return true;
	}

	closest(selector: string): MockElement | null {
		if (this.matches(selector)) return this;
		let cur: MockElement | null = this.parent;
		while (cur) {
			if (cur.matches(selector)) return cur;
			cur = cur.parent;
		}
		return null;
	}

	querySelectorAll(selector: string): MockElement[] {
		const results: MockElement[] = [];
		const visit = (el: MockElement) => {
			for (const child of el.children) {
				if (child.matches(selector)) {
					results.push(child);
				}
				visit(child);
			}
		};
		visit(this);
		return results;
	}

	querySelector(selector: string): MockElement | null {
		return this.querySelectorAll(selector)[0] ?? null;
	}

	focus(): void {
		this.doc.activeElement = this;
	}

	addEventListener(type: string, listener: Listener): void {
		let set = this.listeners.get(type);
		if (!set) {
			set = new Set();
			this.listeners.set(type, set);
		}
		set.add(listener);
	}

	removeEventListener(type: string, listener: Listener): void {
		this.listeners.get(type)?.delete(listener);
	}

	dispatch(type: string, event: Record<string, unknown> = {}): void {
		const listeners = this.listeners.get(type);
		if (!listeners) return;
		for (const listener of listeners) {
			listener(event);
		}
	}
}

class MockDocument {
	body: MockElement;
	documentElement: MockElement;
	activeElement: MockElement | null;

	constructor() {
		this.documentElement = new MockElement(this, 'html');
		this.body = new MockElement(this, 'body');
		this.documentElement.appendChild(this.body);
		this.activeElement = this.body;
	}

	createElement(tag: string, attrs: Record<string, string> = {}): MockElement {
		return new MockElement(this, tag, attrs);
	}

	querySelector(selector: string): MockElement | null {
		return this.body.querySelector(selector);
	}
}

function withMockDocument<T>(fn: (doc: MockDocument) => T): T {
	const prevDoc = globalThis.document;
	const doc = new MockDocument();
	Object.defineProperty(globalThis, 'document', {
		value: doc,
		configurable: true,
		writable: true
	});
	try {
		return fn(doc);
	} finally {
		Object.defineProperty(globalThis, 'document', {
			value: prevDoc,
			configurable: true,
			writable: true
		});
	}
}

function pressKey(host: MockElement, key: string): { prevented: boolean } {
	let prevented = false;
	host.dispatch('keydown', {
		key,
		preventDefault() {
			prevented = true;
		}
	});
	return { prevented };
}

describe('useRovingMenu composite ARIA widget action', () => {
	it('enforces menu and menuitem semantics while preserving menuitemcheckbox/menuitemradio', () => {
		withMockDocument((doc) => {
			const menu = doc.createElement('div', { id: 'test-menu', popover: 'auto' });
			const trigger = doc.createElement('button', { popovertarget: 'test-menu' });
			const btn1 = doc.createElement('button');
			const btn2 = doc.createElement('button', {
				role: 'menuitemcheckbox',
				'aria-checked': 'true'
			});
			const btn3 = doc.createElement('button', { role: 'menuitemradio', 'aria-checked': 'false' });
			const disabledBtn = doc.createElement('button', { disabled: '' });

			menu.appendChild(btn1);
			menu.appendChild(btn2);
			menu.appendChild(btn3);
			menu.appendChild(disabledBtn);
			doc.body.appendChild(trigger);
			doc.body.appendChild(menu);

			const handle = useRovingMenu(menu as unknown as HTMLElement, {
				role: 'menu',
				orientation: 'vertical'
			});

			assert.equal(menu.getAttribute('role'), 'menu');
			assert.equal(btn1.getAttribute('role'), 'menuitem');
			assert.equal(btn2.getAttribute('role'), 'menuitemcheckbox');
			assert.equal(btn3.getAttribute('role'), 'menuitemradio');
			assert.equal(disabledBtn.getAttribute('role'), 'menuitem');
			assert.equal(trigger.getAttribute('aria-haspopup'), 'menu');
			assert.equal(trigger.getAttribute('aria-expanded'), 'false');
			assert.equal(btn1.tabIndex, 0);
			assert.equal(btn2.tabIndex, -1);
			assert.equal(btn3.tabIndex, -1);

			handle.destroy();
		});
	});

	it('transfers focus to first enabled item on popover open and restores trigger focus on close', () => {
		withMockDocument((doc) => {
			const trigger = doc.createElement('button', { popovertarget: 'member-pop' });
			const pop = doc.createElement('div', { id: 'member-pop', popover: 'auto' });
			const disabledFirst = doc.createElement('button', { disabled: '' });
			const firstEnabled = doc.createElement('button');
			const secondEnabled = doc.createElement('button');

			pop.appendChild(disabledFirst);
			pop.appendChild(firstEnabled);
			pop.appendChild(secondEnabled);
			doc.body.appendChild(trigger);
			doc.body.appendChild(pop);

			const handle = useRovingMenu(pop as unknown as HTMLElement, {
				role: 'menu',
				orientation: 'vertical'
			});

			// Open popover
			pop.popoverOpen = true;
			pop.dispatch('toggle', { newState: 'open' });
			assert.equal(trigger.getAttribute('aria-expanded'), 'true');
			assert.equal(doc.activeElement, firstEnabled);

			// Move to second item
			pressKey(pop, 'ArrowDown');
			assert.equal(doc.activeElement, secondEnabled);

			// Close popover (e.g. Escape) -> restores focus to trigger
			pop.popoverOpen = false;
			pop.dispatch('toggle', { newState: 'closed' });
			assert.equal(trigger.getAttribute('aria-expanded'), 'false');
			assert.equal(doc.activeElement, trigger);

			handle.destroy();
		});
	});

	it('does not steal focus on close if focus already moved to an external element (e.g. dialog)', () => {
		withMockDocument((doc) => {
			const trigger = doc.createElement('button', { popovertarget: 'action-pop' });
			const pop = doc.createElement('div', { id: 'action-pop', popover: 'auto' });
			const item = doc.createElement('button');
			const dialogBtn = doc.createElement('button');

			pop.appendChild(item);
			doc.body.appendChild(trigger);
			doc.body.appendChild(pop);
			doc.body.appendChild(dialogBtn);

			const handle = useRovingMenu(pop as unknown as HTMLElement, { role: 'menu' });
			pop.popoverOpen = true;
			pop.dispatch('toggle', { newState: 'open' });
			assert.equal(doc.activeElement, item);

			// Simulate action opening a dialog and moving focus there before toggle closes
			dialogBtn.focus();
			pop.popoverOpen = false;
			pop.dispatch('toggle', { newState: 'closed' });
			assert.equal(doc.activeElement, dialogBtn);
			assert.equal(trigger.getAttribute('aria-expanded'), 'false');

			handle.destroy();
		});
	});

	it('supports grouped two-axis navigation across horizontal strips inside vertical menus', () => {
		withMockDocument((doc) => {
			const menu = doc.createElement('div', { id: 'more-pop', popover: 'auto' });
			const strip = doc.createElement('div', {
				class: 'more-quick-react',
				role: 'group',
				'data-roving-orientation': 'horizontal'
			});
			const e1 = doc.createElement('button', { role: 'menuitemcheckbox' });
			const e2 = doc.createElement('button', { role: 'menuitemcheckbox' });
			const e3 = doc.createElement('button', { role: 'menuitemcheckbox' });
			strip.appendChild(e1);
			strip.appendChild(e2);
			strip.appendChild(e3);

			const reply = doc.createElement('button');
			const copy = doc.createElement('button');

			menu.appendChild(strip);
			menu.appendChild(reply);
			menu.appendChild(copy);
			doc.body.appendChild(menu);

			const handle = useRovingMenu(menu as unknown as HTMLElement, {
				role: 'menu',
				orientation: 'vertical',
				horizontalGroupSelector: '.more-quick-react'
			});

			menu.popoverOpen = true;
			menu.dispatch('toggle', { newState: 'open' });
			assert.equal(doc.activeElement, e1);

			// Horizontal strip navigation
			pressKey(menu, 'ArrowRight');
			assert.equal(doc.activeElement, e2);
			pressKey(menu, 'ArrowRight');
			assert.equal(doc.activeElement, e3);
			pressKey(menu, 'ArrowRight'); // wraps within strip
			assert.equal(doc.activeElement, e1);
			pressKey(menu, 'ArrowLeft'); // wraps backwards within strip
			assert.equal(doc.activeElement, e3);

			// Vertical movement from strip to vertical items
			pressKey(menu, 'ArrowDown');
			assert.equal(doc.activeElement, reply);
			pressKey(menu, 'ArrowDown');
			assert.equal(doc.activeElement, copy);

			// ArrowLeft / ArrowRight on vertical item is a no-op
			const res = pressKey(menu, 'ArrowRight');
			assert.equal(res.prevented, false);
			assert.equal(doc.activeElement, copy);

			// ArrowUp moves back up through vertical items to strip
			pressKey(menu, 'ArrowUp');
			assert.equal(doc.activeElement, reply);
			pressKey(menu, 'ArrowUp');
			assert.equal(doc.activeElement, e1);

			handle.destroy();
		});
	});

	it('applies toolbar role without forcing menuitem onto toolbar buttons', () => {
		withMockDocument((doc) => {
			const trigger = doc.createElement('button', { popovertarget: 'react-pop' });
			const toolbar = doc.createElement('div', { id: 'react-pop', popover: 'auto' });
			const b1 = doc.createElement('button');
			const b2 = doc.createElement('button');
			toolbar.appendChild(b1);
			toolbar.appendChild(b2);
			doc.body.appendChild(trigger);
			doc.body.appendChild(toolbar);

			const handle = useRovingMenu(toolbar as unknown as HTMLElement, {
				role: 'toolbar',
				orientation: 'horizontal'
			});

			assert.equal(toolbar.getAttribute('role'), 'toolbar');
			assert.equal(b1.getAttribute('role'), null);
			assert.equal(b2.getAttribute('role'), null);
			assert.equal(trigger.getAttribute('aria-haspopup'), 'true');
			assert.equal(trigger.getAttribute('aria-expanded'), 'false');

			toolbar.popoverOpen = true;
			toolbar.dispatch('toggle', { newState: 'open' });
			assert.equal(doc.activeElement, b1);
			pressKey(toolbar, 'ArrowRight');
			assert.equal(doc.activeElement, b2);

			handle.destroy();
		});
	});
});

describe('Composite ARIA widget component contracts', () => {
	it('CommandPalette implements combobox, listbox, group, and option semantics', () => {
		const src = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/CommandPalette.svelte'),
			'utf8'
		);
		assert.match(src, /role="combobox"/);
		assert.match(src, /aria-autocomplete="list"/);
		assert.match(src, /aria-expanded=\{open\}/);
		assert.match(src, /aria-activedescendant=\{activeItemId \|\| undefined\}/);
		assert.match(src, /id="palette-results-list"[\s\S]*?role="listbox"/);
		assert.match(src, /aria-label="Search results"/);
		assert.match(src, /role="group"[\s\S]*?aria-labelledby="palette-heading-conversations"/);
		assert.match(src, /role="group"[\s\S]*?aria-labelledby="palette-heading-messages"/);
		assert.match(src, /role="group"[\s\S]*?aria-labelledby="palette-heading-actions"/);
		assert.match(src, /<ul role="presentation" class="palette-list">/);
		assert.match(src, /role="option"/);
		assert.match(src, /aria-selected=\{idx === activeIndex\}/);
		assert.doesNotMatch(src, /aria-current=\{idx === activeIndex/);
	});

	it('SettingsDialog mounts all tabpanels with hidden on inactive panels and tabindex="0"', () => {
		const src = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/SettingsDialog.svelte'),
			'utf8'
		);
		for (const tabId of [
			'appearance',
			'notifications',
			'backup',
			'devices',
			'account',
			'shortcuts'
		]) {
			const panelPattern = new RegExp(
				`id="settings-panel-${tabId}"[\\s\\S]*?role="tabpanel"[\\s\\S]*?aria-labelledby="settings-tab-${tabId}"[\\s\\S]*?tabindex="0"[\\s\\S]*?hidden=\\{activeTab !== '${tabId}'\\}`
			);
			assert.match(src, panelPattern, `missing always-mounted tabpanel for ${tabId}`);
		}
	});

	it('migrates all popover and toolbar consumers to the required useRovingMenu role contract', () => {
		const inspector = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/ConversationInspector.svelte'),
			'utf8'
		);
		assert.match(inspector, /use:useRovingMenu=\{\{\s*role:\s*'menu'/);

		const convoRow = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/ConversationRow.svelte'),
			'utf8'
		);
		assert.match(convoRow, /use:useRovingMenu=\{\{\s*role:\s*'menu'/);
		assert.match(convoRow, /<hr class="convo-menu-sep" role="separator"\s*\/>/);

		const reactions = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/Reactions.svelte'),
			'utf8'
		);
		assert.match(reactions, /aria-label="Quick reactions"/);
		assert.match(
			reactions,
			/use:useRovingMenu=\{\{\s*role:\s*'toolbar',\s*orientation:\s*'horizontal'\s*\}\}/
		);

		const messageBubble = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/MessageBubble.svelte'),
			'utf8'
		);
		assert.match(
			messageBubble,
			/use:useRovingMenu=\{\{\s*role:\s*'toolbar',\s*orientation:\s*'horizontal'\s*\}\}/
		);
		assert.match(
			messageBubble,
			/use:useRovingMenu=\{\{[\s\S]*?role:\s*'menu'[\s\S]*?horizontalGroupSelector:\s*'\.more-quick-react'/
		);
		assert.match(messageBubble, /role="menuitemcheckbox"/);

		const chatHeader = fs.readFileSync(
			path.join(SRC_ROOT, 'lib/components/ChatHeader.svelte'),
			'utf8'
		);
		assert.match(
			chatHeader,
			/use:useRovingMenu=\{\{\s*role:\s*'toolbar',\s*orientation:\s*'horizontal'\s*\}\}/
		);
	});
});
