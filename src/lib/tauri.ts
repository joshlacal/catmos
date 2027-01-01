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
	lastMessageSeq?: number;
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
	/** Wire conversation kind (`direct`, `group`, or workspace `channel`). */
	conversationKind?: 'direct' | 'group' | 'channel';
	/** Unread mention count for workspace channels. */
	mentionCount?: number;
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
	/** Plain-language failure reason shown next to Retry / Remove when `status === 'failed'`. */
	errorReason?: string;
	isOwn?: boolean;
	messageType?:
		'text' | 'image' | 'voice' | 'event' | 'reaction' | 'edit' | 'tombstone' | 'control';
	/** Set on `messageType: 'reaction'` rows; folded into the target message, never rendered. */
	reaction?: { messageId: string; emoji: string; action: 'add' | 'remove' };
	/** Set on `messageType: 'edit'` rows; folded into the target message, never rendered. */
	edit?: { messageId: string; targetSeq?: number; replacementText: string };
	/** Set on `messageType: 'tombstone'` rows; folded into the target message, never rendered. */
	tombstone?: { messageId: string; targetSeq?: number };
	/** True when a valid author edit has been applied to this message. */
	edited?: boolean;
	/** Timestamp of the winning edit frame. */
	editedAt?: string;
	/** True when a valid author tombstone has permanently deleted this message for everyone. */
	deleted?: boolean;
	/** Optional reply target attached to image/media or structured messages. */
	reply?: ReplyReference;
	image?: ImageAttachment;
	audio?: AudioAttachment;
	audioAttachment?: AudioAttachment;
	/** Post, link or GIF card in the wire shape `{ type, data }`. */
	embed?: DisplayEmbed;
	reactions?: Record<string, string[]>;
	/** True when `senderDid` is in the signed-in user's local Bluesky block list in a workspace channel (`Spec §6.1`). */
	collapsedByLocalBlock?: boolean;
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
	localUrl?: string;
}

export interface SendImageIpcMeta {
	conversationId: string;
	content: string;
	contentType: string;
	width: number;
	height: number;
	altText?: string;
	reply?: ReplyReference;
}

export interface SendVoiceIpcMeta {
	conversationId: string;
	durationMs: number;
	waveform: number[];
	contentType?: string;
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
	expiresAt?: string;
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
	/** Approving personal member DID when signed in as `"Acting as @group via @member"` (`Spec §9.2`). */
	approvingMemberDid?: string | null;
	/** Optional handle for `@member` in a group session banner/prompt. */
	approvingMemberHandle?: string | null;
	/** Whether `@member` currently has an authenticated personal session on this device (`Spec §9.2`). */
	approvingMemberAuthenticated?: boolean;
}

export interface GroupMember {
	did: string;
	handle: string;
	displayName?: string;
	role: 'admin' | 'moderator' | 'member';
	status?: 'active' | 'pending';
}

export interface ProfileView {
	did: string;
	handle: string;
	displayName?: string;
	avatar?: string;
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

// ── Layer 3 quarantine ───────────────────────────────────────────────────────
// Wire format mirrors the Rust serde camelCase output from
// `quarantine_observer::QuarantineEnteredPayload`.

export type QuarantineReasonTag =
	'peer_bad_commit' | 'multi_peer_bad_commits' | 'repeated_framing_failures';

export type QuarantineExitTag = 'peer_commit_succeeded' | 'server_reset' | 'user_confirmed_reset';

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

export type RedeemInviteLinkOutcome = 'joinedAwaitingLeaf' | 'joinRequested' | 'alreadyParticipant';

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
