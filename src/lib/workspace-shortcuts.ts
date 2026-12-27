type ShortcutEvent = Pick<
	KeyboardEvent,
	'key' | 'altKey' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'defaultPrevented' | 'isComposing' | 'repeat'
>;

interface ShortcutDocument {
	querySelectorAll(selector: 'dialog[open]'): ArrayLike<Pick<Element, 'getAttribute'>>;
}

type WorkspaceShortcut = 'ArrowUp' | 'ArrowDown' | 'k' | 'n' | 'b' | ',' | 'i';

/**
 * A modal owns the keyboard. Opening another workspace view can reset its form
 * or hide the conversation behind two dialogs. Only let a standalone dialog
 * toggle itself closed, never its parent while a confirmation is open.
 *
 * 'consume' suppresses the browser shortcut without changing the workspace.
 * null leaves input, native dialog dismissal and editor navigation untouched.
 */
export function workspaceShortcut(
	event: ShortcutEvent,
	isApple: boolean,
	doc: ShortcutDocument
): WorkspaceShortcut | 'consume' | null {
	if (event.defaultPrevented || event.isComposing) return null;

	if (event.altKey) {
		if (event.ctrlKey || event.metaKey || event.shiftKey) return null;
		if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return null;
		return doc.querySelectorAll('dialog[open]').length === 0 ? event.key : null;
	}

	const mod = isApple ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
	if (!mod) return null;

	const key = event.key.toLowerCase();
	if (key !== 'k' && key !== 'n' && key !== 'b' && key !== ',' && key !== 'i') return null;
	if (event.repeat) return 'consume';

	const dialogs = doc.querySelectorAll('dialog[open]');
	if (dialogs.length === 0) return key;
	if (dialogs.length === 1 && dialogs[0].getAttribute('data-workspace-toggle') === key) {
		return key;
	}
	return 'consume';
}
