import { invoke } from '@tauri-apps/api/core';
import type { DisplayEmbed, ReplyReference } from './message-embed.ts';

export type { DisplayEmbed, ReplyReference };

export interface DirectRequest {
	id: string;
	consent: 'incomingPending' | 'outgoingPending' | 'openingUnavailable';
	senderDid: string;
	preview: string;
}

export interface Conversation {
	directRequest?: DirectRequest;
	id: string;
	/** Current MLS group identifier (hex). Changes on group reset. */
	groupId?: string;
	displayName: string;
	description?: string;
	members: string[];
	lastMessage?: string;
	lastMessageAt?: string;
	unreadCount: number;
	isGroup: boolean;
	mutedUntil?: string;
	/**
	 * Decrypted avatar rendered as a `data:` URL by the Tauri backend after
	 * `bootstrap_group_metadata` succeeds. Frontend embeds it directly into
	 * an `<img src>`. `undefined` means the group has no avatar (or
	 * bootstrap hasn't run yet).
	 */
	avatarDataUrl?: string;
	/** True while this device joined via invite link and is awaiting its MLS Welcome. */
	awaitingLeaf?: boolean;
}

export interface Message {
	sequenceNumber?: number;
	id: string;
	conversationId: string;
	senderDid: string;
	senderHandle: string;
	content: string;
	timestamp: string;
	status: 'sending' | 'sent' | 'delivered' | 'read' | 'failed';
	isOwn?: boolean;
	messageType?: 'text' | 'image' | 'voice' | 'event' | 'reaction' | 'control';
	/** Set on `messageType: 'reaction'` rows; folded into the target message, never rendered. */
	reaction?: { messageId: string; emoji: string; action: 'add' | 'remove' };
	/** Optional reply target attached to image/media or structured messages. */
	reply?: ReplyReference;
	image?: ImageAttachment;
	audio?: AudioAttachment;
	audioAttachment?: AudioAttachment;
	/** Post, link or GIF card in the wire shape `{ type, data }`. */
	embed?: DisplayEmbed;
	reactions?: Record<string, string[]>;
}

export interface ImageAttachment {
	blobId: string;
	keyB64: string;
	ivB64: string;
	sha256: string;
	contentType: string;
	size: number;
	width: number;
	height: number;
	altText?: string;
	blurhash?: string;
	localUrl?: string;
}

export interface AudioAttachment {
	blobId: string;
	key: Uint8Array | number[];
	iv: Uint8Array | number[];
	keyB64?: string;
	ivB64?: string;
	sha256: string;
	contentType: string;
	size: number;
	durationMs: number;
	waveform: number[];
	transcript?: string;
}

export interface PreparedImageUpload {
	data: Uint8Array;
	contentType: string;
	width: number;
	height: number;
	altText?: string;
	previewUrl?: string;
}

export interface ReactionEvent {
	conversationId: string;
	messageId: string;
	senderDid: string;
	emoji: string;
	action: 'add' | 'remove';
}

export interface TypingEvent {
	conversationId: string;
	senderDid: string;
	isTyping: boolean;
}

export interface GroupResetEvent {
	convoId: string;
	newGroupId: string;
	resetGeneration: number;
	resetBy: string;
	reason?: string;
}

export interface AuthState {
	did: string;
	handle: string;
	displayName?: string;
	avatar?: string;
	grantedScopes?: string[];
}

export interface GroupMember {
	did: string;
	handle: string;
	displayName?: string;
	role: 'admin' | 'member';
}

export interface ProfileView {
	did: string;
	handle: string;
	displayName?: string;
	avatar?: string;
}

export async function startLogin(identifier: string): Promise<void> {
	return invoke('start_login', { identifier });
}

export async function tryRestoreSession(): Promise<AuthState | null> {
	return invoke('try_restore_session');
}

export async function logout(): Promise<void> {
	return invoke('logout');
}

export async function retireCurrentDevice(): Promise<void> {
	return invoke('retire_current_device');
}

export async function deleteAccountData(): Promise<void> {
	return invoke('delete_account_data');
}

export async function getConversations(): Promise<Conversation[]> {
	return invoke('get_conversations');
}

export async function createGroup(
	name: string,
	memberDids: string[],
	description?: string
): Promise<Conversation> {
	return invoke('create_group', { name, memberDids, description });
}

export async function sendMessage(conversationId: string, content: string): Promise<Message> {
	return invoke('send_message', { conversationId, content });
}

export async function sendImage(
	conversationId: string,
	content: string,
	data: Uint8Array,
	contentType: string,
	width: number,
	height: number,
	altText?: string,
	reply?: ReplyReference
): Promise<Message> {
	return invoke('send_image', {
		conversationId,
		content,
		data: Array.from(data),
		contentType,
		width,
		height,
		altText,
		reply
	});
}

export async function getMessages(conversationId: string, before?: string): Promise<Message[]> {
	return invoke('get_messages', { conversationId, before });
}

export async function getImageAttachment(image: ImageAttachment): Promise<string> {
	return invoke('get_image_attachment', {
		blobId: image.blobId,
		keyB64: image.keyB64,
		ivB64: image.ivB64,
		sha256: image.sha256,
		contentType: image.contentType
	});
}

export async function getGroupMembers(conversationId: string): Promise<GroupMember[]> {
	return invoke('get_group_members', { conversationId });
}

export async function subscribeConversation(conversationId: string): Promise<void> {
	return invoke('subscribe_conversation', { conversationId });
}

export async function unsubscribeConversation(conversationId: string): Promise<void> {
	return invoke('unsubscribe_conversation', { conversationId });
}

export async function subscribeAllEvents(): Promise<void> {
	return invoke('subscribe_all_events');
}

export async function unsubscribeAllEvents(): Promise<void> {
	return invoke('unsubscribe_all_events');
}

export async function fetchNewMessages(conversationId: string): Promise<Message[]> {
	return invoke('fetch_new_messages', { conversationId });
}

export async function getProfiles(dids: string[]): Promise<ProfileView[]> {
	return invoke('get_profiles', { dids });
}

export async function sendReaction(
	conversationId: string,
	messageId: string,
	emoji: string,
	action: 'add' | 'remove'
): Promise<void> {
	return invoke('send_reaction', { conversationId, messageId, emoji, action });
}

export async function sendTyping(conversationId: string, isTyping: boolean): Promise<void> {
	return invoke('send_typing', { conversationId, isTyping });
}

export async function updateCursor(
	conversationId: string,
	cursor: string
): Promise<void> {
	return invoke('update_cursor', { conversationId, cursor });
}

export interface SearchResult {
	did: string;
	handle: string;
	displayName?: string;
	avatar?: string;
}

export interface OptInStatus {
	did: string;
	optedIn: boolean;
}

export async function searchUsers(query: string): Promise<SearchResult[]> {
	return invoke('search_users', { query });
}

export async function checkOptInStatus(dids: string[]): Promise<OptInStatus[]> {
	return invoke('check_opt_in_status', { dids });
}

export async function promoteMember(conversationId: string, targetDid: string): Promise<void> {
	return invoke('promote_member', { conversationId, targetDid });
}

export async function demoteMember(conversationId: string, targetDid: string): Promise<void> {
	return invoke('demote_member', { conversationId, targetDid });
}

export async function removeGroupMember(conversationId: string, targetDid: string): Promise<void> {
	return invoke('remove_group_member', { conversationId, targetDid });
}

export interface SearchHit {
	messageId: string;
	conversationId: string;
	conversationName: string;
	senderDid: string;
	content: string;
	timestamp: string;
}

export interface GroupMetadataView {
	name?: string;
	description?: string;
	avatarHash?: string;
}

export async function getGroupMetadata(
	conversationId: string
): Promise<GroupMetadataView | null> {
	return invoke('get_group_metadata', { conversationId });
}

export async function updateGroupMetadata(
	conversationId: string,
	name?: string,
	description?: string,
	avatarBlobLocator?: string,
	avatarContentType?: string
): Promise<void> {
	return invoke('update_group_metadata', {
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
	return invoke('report_spam', { conversationId, reportedDid, reason });
}

// ── Layer 3 quarantine ───────────────────────────────────────────────────────
// Wire format mirrors the Rust serde camelCase output from
// `quarantine_observer::QuarantineEnteredPayload` /
// `commands::QuarantineStateView`.

export type QuarantineReasonTag =
	| 'peer_bad_commit'
	| 'multi_peer_bad_commits'
	| 'repeated_framing_failures';

export type QuarantineExitTag =
	| 'peer_commit_succeeded'
	| 'server_reset'
	| 'user_confirmed_reset';

export interface QuarantineEnteredEvent {
	convoId: string;
	reasonTag: QuarantineReasonTag;
	suspectedDids: string[];
}

export interface QuarantineClearedEvent {
	convoId: string;
	viaTag: QuarantineExitTag;
}

export interface QuarantineState {
	reasonTag: QuarantineReasonTag;
	sinceMs: number;
	suspectedDids: string[];
}

export async function getQuarantineState(
	conversationId: string
): Promise<QuarantineState | null> {
	return invoke('get_quarantine_state', { conversationId });
}

export async function confirmManualReset(conversationId: string): Promise<void> {
	return invoke('confirm_manual_reset', { conversationId });
}

// ── Group Invite Links & Join Requests (`Spec §5.1–§5.6`) ────────────────────

export type InviteLinkMode = 'open' | 'approvalRequired';

export interface ParsedInviteLink {
	inviteLinkId: string;
	sequencerDid: string;
	canonicalUrl: string;
}

export interface CreateInviteLinkInput {
	conversationId: string;
	mode: InviteLinkMode;
	allowedDids?: string[] | null;
	maxUses?: number | null;
	expiresAt?: string | null;
	replaceInviteLinkId?: string | null;
	previewTitle?: string | null;
	previewDescription?: string | null;
	inviterHandle?: string | null;
}

export interface InviteLinkInfo {
	inviteLinkId: string;
	conversationId: string;
	sequencerDid: string;
	generation: number;
	createdSeq: number;
	createdByDid: string;
	createdByDeviceId: string;
	inviteKeyId: string;
	mode: InviteLinkMode;
	allowedDids?: string[] | null;
	maxUses?: number | null;
	useCount: number;
	expiresAt?: string | null;
	status: string;
	createdAt: string;
	revokedAt?: string | null;
	revokedByDid?: string | null;
	replacedByInviteLinkId?: string | null;
	inviteUrl?: string | null;
}

export interface InviteLinkPreviewInfo {
	inviteLinkId: string;
	sequencerDid: string;
	active: boolean;
	inactiveReason?: string | null;
	mode?: InviteLinkMode | null;
	conversationId?: string | null;
	title?: string | null;
	description?: string | null;
	inviterHandle?: string | null;
	memberCount?: number | null;
	expiresAt?: string | null;
	restrictedByAllowlist: boolean;
}

export type RedeemInviteLinkOutcome =
	| 'joinedAwaitingLeaf'
	| 'joinRequested'
	| 'alreadyParticipant';

export interface JoinRequestInfo {
	joinRequestId: string;
	conversationId: string;
	inviteLinkId: string;
	requesterDid: string;
	requesterDeviceId: string;
	recoveryRequestId: string;
	status: string;
	requestedAt: string;
	expiresAt: string;
	resolvedAt?: string | null;
	resolvedByDid?: string | null;
	verifiedRedemption: boolean;
}

export interface OwnJoinRequestInfo {
	joinRequestId: string;
	conversationId: string;
	sequencerDid: string;
	inviteLinkId: string;
	status: string;
	requestedAt: string;
	resolvedAt?: string | null;
}

export interface RedeemInviteLinkResult {
	outcome: RedeemInviteLinkOutcome;
	conversationId: string;
	sequencerDid: string;
	inviteLinkId: string;
	recoveryRequestId?: string | null;
	joinRequest?: JoinRequestInfo | null;
}

export interface ResolveJoinRequestResult {
	joinRequest: JoinRequestInfo;
	approved: boolean;
	fulfilledWelcome: boolean;
}

export interface InviteLinksUpdatedEvent {
	conversationId: string;
}

export interface JoinRequestsUpdatedEvent {
	conversationId: string;
	kind: string;
	joinRequestId: string;
	requesterDid?: string | null;
}

export async function parseInviteLinkUrl(rawUrlOrFragment: string): Promise<ParsedInviteLink> {
	return invoke('parse_invite_link_url', { rawUrlOrFragment });
}

export async function createInviteLink(input: CreateInviteLinkInput): Promise<InviteLinkInfo> {
	return invoke('create_invite_link', { input });
}

export async function revokeInviteLink(
	conversationId: string,
	inviteLinkId: string
): Promise<void> {
	return invoke('revoke_invite_link', { conversationId, inviteLinkId });
}

export async function previewInviteLink(rawUrlOrFragment: string): Promise<InviteLinkPreviewInfo> {
	return invoke('preview_invite_link', { rawUrlOrFragment });
}

export async function listInviteLinks(
	conversationId: string,
	includeRevoked = false
): Promise<InviteLinkInfo[]> {
	return invoke('list_invite_links', { conversationId, includeRevoked });
}

export async function redeemInviteLink(
	rawUrlOrFragment: string
): Promise<RedeemInviteLinkResult> {
	return invoke('redeem_invite_link', { rawUrlOrFragment });
}

export async function resolveJoinRequest(
	conversationId: string,
	joinRequestId: string,
	approve: boolean
): Promise<ResolveJoinRequestResult> {
	return invoke('resolve_join_request', { conversationId, joinRequestId, approve });
}

export async function withdrawJoinRequest(
	conversationId: string,
	sequencerDid: string,
	joinRequestId: string
): Promise<OwnJoinRequestInfo> {
	return invoke('withdraw_join_request', { conversationId, sequencerDid, joinRequestId });
}

export async function listJoinRequests(conversationId: string): Promise<JoinRequestInfo[]> {
	return invoke('list_join_requests', { conversationId });
}

export async function listOwnJoinRequests(
	includeResolved = false
): Promise<OwnJoinRequestInfo[]> {
	return invoke('list_own_join_requests', { includeResolved });
}

export async function createBlock(subjectDid: string): Promise<string> {
	return invoke('create_block', { subjectDid });
}

export async function deleteBlock(subjectDid: string): Promise<number> {
	return invoke('delete_block', { subjectDid });
}

export async function listOwnBlocks(): Promise<string[]> {
	return invoke('list_own_blocks');
}
