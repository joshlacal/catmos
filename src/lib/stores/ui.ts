import { writable, type Writable } from 'svelte/store';
import type { SearchResult } from '#lib/tauri.ts';

export type SettingsTab =
	'appearance' | 'notifications' | 'backup' | 'devices' | 'account' | 'shortcuts';

export interface NewConversationInitialConfig {
	mode: 'direct' | 'group';
	members: SearchResult[];
	groupName?: string;
}

export type WorkspaceModalTab = 'create' | 'enable' | 'join';

export interface UiState {
	sidebarCollapsed: boolean;
	showInspector: boolean;
	inspectorFocusSection: 'join-requests' | 'invite-links' | null;
	showNewConversation: boolean;
	newConversationInitial: NewConversationInitialConfig | null;
	showWorkspaceModal: boolean;
	workspaceModalTab: WorkspaceModalTab;
	showCommandPalette: boolean;
	showSettings: boolean;
	settingsTab: SettingsTab;
	highlightMessageId: string | null;
}

function createInitialUiState(): UiState {
	return {
		sidebarCollapsed: false,
		showInspector: false,
		inspectorFocusSection: null,
		showNewConversation: false,
		newConversationInitial: null,
		showWorkspaceModal: false,
		workspaceModalTab: 'create',
		showCommandPalette: false,
		showSettings: false,
		settingsTab: 'appearance',
		highlightMessageId: null
	};
}

const _ui = writable<UiState>(createInitialUiState());

export function toggleSidebar(): void {
	_ui.update((s) => ({ ...s, sidebarCollapsed: !s.sidebarCollapsed }));
}

export function setSidebarCollapsed(v: boolean): void {
	_ui.update((s) => ({ ...s, sidebarCollapsed: Boolean(v) }));
}

export function toggleInspector(): void {
	_ui.update((s) => ({
		...s,
		showInspector: !s.showInspector,
		inspectorFocusSection: !s.showInspector ? s.inspectorFocusSection : null
	}));
}

export function setShowInspector(
	v: boolean,
	focusSection: 'join-requests' | 'invite-links' | null = null
): void {
	_ui.update((s) => ({
		...s,
		showInspector: Boolean(v),
		inspectorFocusSection: v ? focusSection : null
	}));
}

export function clearInspectorFocusSection(): void {
	_ui.update((s) => ({ ...s, inspectorFocusSection: null }));
}

export function openNewConversation(initial?: NewConversationInitialConfig): void {
	_ui.update((s) => ({
		...s,
		showNewConversation: true,
		newConversationInitial: initial ?? null,
		showCommandPalette: false,
		showSettings: false
	}));
}

export function closeNewConversation(): void {
	_ui.update((s) => ({
		...s,
		showNewConversation: false,
		newConversationInitial: null
	}));
}

export function openWorkspaceModal(tab: WorkspaceModalTab = 'create'): void {
	_ui.update((s) => ({
		...s,
		showWorkspaceModal: true,
		workspaceModalTab: tab,
		showNewConversation: false,
		showCommandPalette: false,
		showSettings: false
	}));
}

export function closeWorkspaceModal(): void {
	_ui.update((s) => ({
		...s,
		showWorkspaceModal: false
	}));
}

export function openCommandPalette(): void {
	_ui.update((s) => ({
		...s,
		showCommandPalette: true,
		showNewConversation: false,
		showWorkspaceModal: false,
		showSettings: false
	}));
}

export function closeCommandPalette(): void {
	_ui.update((s) => ({ ...s, showCommandPalette: false }));
}

export function openSettings(tab?: SettingsTab): void {
	_ui.update((s) => ({
		...s,
		showSettings: true,
		showNewConversation: false,
		showCommandPalette: false,
		settingsTab: tab ?? s.settingsTab
	}));
}

export function closeSettings(): void {
	_ui.update((s) => ({ ...s, showSettings: false }));
}

export function setHighlightMessageId(id: string | null): void {
	_ui.update((s) => ({ ...s, highlightMessageId: id }));
}

export function resetUi(): void {
	_ui.set(createInitialUiState());
}

export interface UiStore extends Writable<UiState> {
	toggleSidebar: typeof toggleSidebar;
	setSidebarCollapsed: typeof setSidebarCollapsed;
	toggleInspector: typeof toggleInspector;
	setShowInspector: typeof setShowInspector;
	clearInspectorFocusSection: typeof clearInspectorFocusSection;
	openNewConversation: typeof openNewConversation;
	closeNewConversation: typeof closeNewConversation;
	openWorkspaceModal: typeof openWorkspaceModal;
	closeWorkspaceModal: typeof closeWorkspaceModal;
	openCommandPalette: typeof openCommandPalette;
	closeCommandPalette: typeof closeCommandPalette;
	openSettings: typeof openSettings;
	closeSettings: typeof closeSettings;
	setHighlightMessageId: typeof setHighlightMessageId;
	resetUi: typeof resetUi;
}

export const ui: UiStore = {
	subscribe: _ui.subscribe,
	set: _ui.set,
	update: _ui.update,
	toggleSidebar,
	setSidebarCollapsed,
	toggleInspector,
	setShowInspector,
	clearInspectorFocusSection,
	openNewConversation,
	closeNewConversation,
	openWorkspaceModal,
	closeWorkspaceModal,
	openCommandPalette,
	closeCommandPalette,
	openSettings,
	closeSettings,
	setHighlightMessageId,
	resetUi
};
