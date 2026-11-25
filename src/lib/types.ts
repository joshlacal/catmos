/**
 * Pure TypeScript domain types for Catmos.
 *
 * Kept free of any runtime `@tauri-apps/api` or worker imports so browser
 * bundles, stores, components, and tests can share one canonical type surface.
 */

export interface ConversationMember {
	did: string;
	role: 'admin' | 'member' | string;
}

export interface Conversation {
	id: string;
	/** Current MLS group identifier (hex). Changes on group reset. */
	groupId: string;
	displayName: string;
	description?: string;
	members: string[];
	/** Immutable projection kind from the browser/WASM conversation API. */
	conversationKind?: 'direct' | 'group' | string;
	/** Server MemberView roster, including creator and role. */
	memberViews?: ConversationMember[];
	lastMessage?: string;
	lastMessageAt?: string;
	unreadCount: number;
	isGroup: boolean;
	mutedUntil?: string;
	/**
	 * Decrypted avatar rendered as a `data:` URL after group metadata
	 * bootstrap succeeds. `undefined` means no avatar is available yet.
	 */
	avatarDataUrl?: string;
}

export type ConversationView = Conversation;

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
	key: Uint8Array;
	iv: Uint8Array;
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

export interface ReplyReference {
	messageId: string;
	senderDid: string;
	preview: string;
}

export interface ReactionView {
	emoji: string;
	users: string[];
	reactedByMe?: boolean;
}

export type MessageStatus = 'sending' | 'sent' | 'delivered' | 'read' | 'failed';

export interface Message {
	id: string;
	conversationId: string;
	senderDid: string;
	senderHandle: string;
	content: string;
	timestamp: string;
	/** Canonical conversation sequence; absent or zero means not yet confirmed. */
	sequenceNumber?: number;
	status: MessageStatus;
	/** Human-readable error message when `status === 'failed'`. */
	error?: string;
	messageType?: 'text' | 'image' | 'voice' | 'system' | 'event';
	image?: ImageAttachment;
	audioAttachment?: AudioAttachment;
	reactions?: Record<string, string[]>;
}

export type MessageView = Message;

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
}

export type UserInfo = AuthState;

export interface GroupMember {
	did: string;
	handle: string;
	displayName?: string;
	role: 'admin' | 'member';
}

export type MemberView = GroupMember;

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

export interface BootstrappedGroupMetadata {
	title: string;
	description: string;
	avatarBytesBase64: string | null;
	avatarContentType: string | null;
	metadataVersion: number;
	epoch: number;
}

export interface PreparedGatewayRequest {
	operation: string;
	method: string;
	path: string;
	body?: string;
}

export interface GatewayResponse {
	status: number;
	contentType?: string | null;
	body: string;
}

export interface CleanStorageRecord {
	generation: string;
	normalizedDid: string;
	didDigest: string;
	storagePrefix: string;
	dbPrefix: string;
	dbIdentity: string;
	mlsDbKeyLabel: string;
	mlsDbKeyVerifier: string;
	contentRootKeyLabel: string;
	contentRootKeyVerifier: string;
	creatorToken: string;
	state: 'creating' | 'complete';
	createdAt: number;
	completedAt?: number;
}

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

export interface NormalizedWsStatus {
	type: 'connected' | 'disconnected' | 'error';
	reason?: string;
}

export type RawWsStatus =
	| 'connected'
	| 'open'
	| 'disconnected'
	| 'closed'
	| 'error'
	| { type?: string; reason?: string }
	| string;
