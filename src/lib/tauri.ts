/**
 * Legacy Tauri IPC module.
 *
 * Re-exports all domain types from `$lib/types` without eagerly importing
 * `@tauri-apps/api/core`. Runtime callers should import from `$lib/wasm`.
 */

export type {
	Conversation,
	ConversationView,
	ConversationMember,
	Message,
	MessageView,
	MessageStatus,
	ImageAttachment,
	AudioAttachment,
	PreparedImageUpload,
	ReplyReference,
	ReactionView,
	ReactionEvent,
	TypingEvent,
	GroupResetEvent,
	AuthState,
	UserInfo,
	GroupMember,
	MemberView,
	ProfileView,
	SearchResult,
	OptInStatus,
	SearchHit,
	GroupMetadataView,
	BootstrappedGroupMetadata,
	PreparedGatewayRequest,
	GatewayResponse,
	CleanStorageRecord,
	QuarantineReasonTag,
	QuarantineExitTag,
	QuarantineEnteredEvent,
	QuarantineClearedEvent,
	QuarantineState,
	NormalizedWsStatus,
	RawWsStatus
} from './types';

import type {
	Conversation,
	Message,
	ImageAttachment,
	AuthState,
	GroupMember,
	ProfileView,
	SearchResult,
	OptInStatus,
	GroupMetadataView,
	QuarantineState
} from './types';

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
	const { invoke } = await import('@tauri-apps/api/core');
	return invoke<T>(cmd, args);
}

export async function startLogin(identifier: string): Promise<void> {
	return tauriInvoke('start_login', { identifier });
}

export async function completeLogin(sessionId: string): Promise<AuthState> {
	return tauriInvoke('complete_login', { sessionId });
}

export async function tryRestoreSession(): Promise<AuthState | null> {
	return tauriInvoke('try_restore_session');
}

export async function logout(): Promise<void> {
	return tauriInvoke('logout');
}

export async function getConversations(): Promise<Conversation[]> {
	return tauriInvoke('get_conversations');
}

export async function createGroup(
	name: string,
	memberDids: string[],
	description?: string
): Promise<Conversation> {
	return tauriInvoke('create_group', { name, memberDids, description });
}

export async function sendMessage(conversationId: string, content: string): Promise<Message> {
	return tauriInvoke('send_message', { conversationId, content });
}

export async function sendImage(
	conversationId: string,
	content: string,
	data: Uint8Array,
	contentType: string,
	width: number,
	height: number,
	altText?: string
): Promise<Message> {
	return tauriInvoke('send_image', {
		conversationId,
		content,
		data: Array.from(data),
		contentType,
		width,
		height,
		altText
	});
}

export async function getMessages(conversationId: string, before?: string): Promise<Message[]> {
	return tauriInvoke('get_messages', { conversationId, before });
}

export async function getImageAttachment(image: ImageAttachment): Promise<string> {
	return tauriInvoke('get_image_attachment', {
		blobId: image.blobId,
		keyB64: image.keyB64,
		ivB64: image.ivB64,
		sha256: image.sha256,
		contentType: image.contentType
	});
}

export async function getGroupMembers(conversationId: string): Promise<GroupMember[]> {
	return tauriInvoke('get_group_members', { conversationId });
}

export async function subscribeConversation(conversationId: string): Promise<void> {
	return tauriInvoke('subscribe_conversation', { conversationId });
}

export async function unsubscribeConversation(conversationId: string): Promise<void> {
	return tauriInvoke('unsubscribe_conversation', { conversationId });
}

export async function subscribeAllEvents(): Promise<void> {
	return tauriInvoke('subscribe_all_events');
}

export async function unsubscribeAllEvents(): Promise<void> {
	return tauriInvoke('unsubscribe_all_events');
}

export async function fetchNewMessages(conversationId: string): Promise<Message[]> {
	return tauriInvoke('fetch_new_messages', { conversationId });
}

export async function getProfiles(dids: string[]): Promise<ProfileView[]> {
	return tauriInvoke('get_profiles', { dids });
}

export async function sendReaction(
	conversationId: string,
	messageId: string,
	emoji: string,
	action: 'add' | 'remove'
): Promise<void> {
	return tauriInvoke('send_reaction', { conversationId, messageId, emoji, action });
}

export async function sendTyping(conversationId: string, isTyping: boolean): Promise<void> {
	return tauriInvoke('send_typing', { conversationId, isTyping });
}

export async function updateCursor(conversationId: string, cursor: string): Promise<void> {
	return tauriInvoke('update_cursor', { conversationId, cursor });
}

export async function searchUsers(query: string): Promise<SearchResult[]> {
	return tauriInvoke('search_users', { query });
}

export async function checkOptInStatus(dids: string[]): Promise<OptInStatus[]> {
	return tauriInvoke('check_opt_in_status', { dids });
}

export async function promoteMember(conversationId: string, targetDid: string): Promise<void> {
	return tauriInvoke('promote_member', { conversationId, targetDid });
}

export async function demoteMember(conversationId: string, targetDid: string): Promise<void> {
	return tauriInvoke('demote_member', { conversationId, targetDid });
}

export async function removeGroupMember(conversationId: string, targetDid: string): Promise<void> {
	return tauriInvoke('remove_group_member', { conversationId, targetDid });
}

export async function getGroupMetadata(
	conversationId: string
): Promise<GroupMetadataView | null> {
	return tauriInvoke('get_group_metadata', { conversationId });
}

export async function updateGroupMetadata(
	conversationId: string,
	name?: string,
	description?: string,
	avatarBlobLocator?: string,
	avatarContentType?: string
): Promise<void> {
	return tauriInvoke('update_group_metadata', {
		conversationId,
		name,
		description,
		avatarBlobLocator,
		avatarContentType
	});
}

export async function reportSpam(
	conversationId: string,
	reportedDid: string,
	reason?: string
): Promise<void> {
	return tauriInvoke('report_spam', { conversationId, reportedDid, reason });
}

export async function getQuarantineState(
	conversationId: string
): Promise<QuarantineState | null> {
	return tauriInvoke('get_quarantine_state', { conversationId });
}

export async function confirmManualReset(conversationId: string): Promise<void> {
	return tauriInvoke('confirm_manual_reset', { conversationId });
}
