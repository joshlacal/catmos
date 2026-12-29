/**
 * Atmosphere Groups Workspaces & MLS Channels (`Phase 1`, `Spec §4.1–§4.2`, `§5.3`, `§9.2–§9.4`).
 *
 * Pure TypeScript DTOs, Option 5A `requestWorkspaceAdmission` client, `Session.member` routing
 * guard, two-way binding status normalizer, channel `postPolicy`/archive gating, and rail/tree
 * view-model helpers shared across `mls-worker.ts`, `wasm.ts`, `stores/workspaces.ts`, and Svelte UI.
 */

import { stripDidFragment } from './did.ts';
import type { Conversation } from './tauri.ts';

// ---------------------------------------------------------------------------
// Constants & Defaults (`Spec §5.1`, `§8.1`, `OQ-5A`)
// ---------------------------------------------------------------------------

export const DEFAULT_WORKSPACE_ADMISSION_ENDPOINT = 'https://api.catbird.blue';
export const DEFAULT_WORKSPACE_ADMISSION_DID = 'did:web:api.catbird.blue';
export const WORKSPACE_ADMISSION_SERVICE_ID = 'atproto_gateway';
export const REQUEST_WORKSPACE_ADMISSION_NSID = 'blue.catbird.chat.requestWorkspaceAdmission';
export const ATGRP_SERVICE_ID = 'atgrp';
export const REQUEST_ATGRP_JOIN_NSID = 'org.atgrp.requestJoin';

export const DEFAULT_GROUP_HOST_ORIGIN = 'https://groups.catbird.blue';
export const DEFAULT_GROUP_HOST_DID = 'did:web:groups.catbird.blue';
export const DEFAULT_GROUP_HANDLE_DOMAIN = '.groups.catbird.blue';
export const DEFAULT_WORKSPACE_SEQUENCER_DID = 'did:web:chat.catbird.blue';

export const WORKSPACE_SPACE_TYPE = 'blue.catbird.chat.workspace';
export const WORKSPACE_CHANNELS_SPACE_TYPE = 'blue.catbird.chat.channels';
export const DEFAULT_CHANNELS_SKEY = 'default';
export const CHANNEL_MENTIONS_DEFAULT_THRESHOLD = 50;
export const CHANNEL_ROSTER_PAGE_SIZE = 50;
export const MAX_ROSTER_SNAPSHOT_RETRIES = 3;

// ---------------------------------------------------------------------------
// Wire / WASM DTOs (exact serde camelCase parity with `catbird-mls/src/workspaces/`)
// ---------------------------------------------------------------------------

export type ChannelHistoryPolicy = 'shared' | 'fromJoin';
export type ChannelPostPolicy = 'allMembers' | 'moderatorsAndAdmins' | 'adminsOnly';
export type WorkspaceMemberRole = 'admin' | 'moderator' | 'member';
export type WorkspaceJoinPolicy = 'open' | 'approval' | 'invite';
export type ChannelNotificationMode = 'all' | 'mentions' | 'muted';

export interface ChannelRosterParticipant {
	userDid: string;
	role: string;
	status: string;
	leafCount: number;
	invitationTransitionId?: string | null;
	invitedByDid?: string | null;
	invitedByDeviceId?: string | null;
}

export interface ChannelRosterLeaf {
	userDid: string;
	deviceId: string;
	leafOrigin: string;
	keyId: string;
	deviceStatus: string;
	isDormant: boolean;
}

export interface PaginatedRosterPage {
	conversationId: string;
	rosterVersion: number;
	rosterHash: number[] | Uint8Array;
	memberCount: number;
	leafCount: number;
	participants: ChannelRosterParticipant[];
	leaves: ChannelRosterLeaf[];
	nextCursor?: string | null;
}

export interface ChannelVerificationProgress {
	conversationId: string;
	totalLeaves: number;
	verifiedLeaves: number;
	pendingLeaves: number;
	failedLeaves: number;
	fullyVerified: boolean;
	quarantinedLeafIdentities: string[];
}

export interface ChannelD1QuarantineRecord {
	conversationId: string;
	seq: number;
	entryId: string;
	claimedSenderDid: string;
	claimedDeviceId: string;
	reason: string;
	recordedAtMs: number;
}

export interface WorkspaceBinding {
	groupDid: string;
	channelSpaceUri: string;
	channelRkey: string;
	channelMode: string;
	historyPolicy: ChannelHistoryPolicy;
	postPolicy: ChannelPostPolicy;
	predecessorConversationId?: string | null;
}

export type WorkspaceBindingStatus =
	| 'Verified'
	| { HostUnreachable: { reason: string } }
	| 'ChannelUnlinked'
	| { UnverifiedWorkspaceBinding: { reason: string } };

export interface NormalizedBindingStatus {
	kind: 'verified' | 'host_unreachable' | 'channel_unlinked' | 'unverified';
	reason?: string;
}

export interface WorkspaceConfigDto {
	defaultSequencerDid: string;
	archiveIndexerDid?: string | null;
	defaultChannelSpace: string;
	defaultChannelId?: string | null;
	defaultHistoryVisibility?: string | null;
	createdAt: string;
}

export interface CategoryRecordDto {
	rkey: string;
	name: string;
	order: number;
	collapsedByDefault: boolean;
	createdAt: string;
}

export interface ChannelRecordDto {
	rkey: string;
	spaceUri: string;
	channelMode: string;
	conversationId: string;
	sequencerDid: string;
	categoryRkey?: string | null;
	name: string;
	topic?: string | null;
	order: number;
	historyPolicy: ChannelHistoryPolicy;
	rollingDays?: number | null;
	postPolicy: ChannelPostPolicy;
	inviteLinkId?: string | null;
	inviteSecret?: string | null;
	inviteMode?: string | null;
	archived: boolean;
	createdAt: string;
	bindingStatus: WorkspaceBindingStatus;
}

export interface WorkspaceSummary {
	groupDid: string;
	handle: string;
	displayName: string;
	description?: string | null;
	hostOrigin: string;
	hostDid: string;
	memberCount: number;
	viewerRoles: string[];
	viewerMlsRole: WorkspaceMemberRole;
	config: WorkspaceConfigDto;
	categories: CategoryRecordDto[];
	channels: ChannelRecordDto[];
}

export interface JoinedGroupWithoutChannels {
	groupDid: string;
	handle: string;
	displayName: string;
	description?: string | null;
	hostOrigin: string;
	hostDid: string;
	memberCount: number;
	viewerRoles: string[];
	viewerIsAdmin: boolean;
}

export interface WorkspaceDiscoveryResult {
	workspaces: WorkspaceSummary[];
	withoutChannels: JoinedGroupWithoutChannels[];
}

export interface CreateWorkspaceInput {
	hostOrigin: string;
	hostDid: string;
	handle: string;
	displayName: string;
	description?: string | null;
	joinPolicy?: WorkspaceJoinPolicy | null;
	metaPublicRead?: boolean | null;
	stewards: string[];
	admissionToken?: string | null;
	defaultSequencerDid: string;
	archiveIndexerDid?: string | null;
	defaultHistoryVisibility?: ChannelHistoryPolicy | null;
}

export interface EnableChannelsInput {
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
	defaultSequencerDid: string;
	archiveIndexerDid?: string | null;
	defaultHistoryVisibility?: ChannelHistoryPolicy | null;
}

export interface CreateChannelInput {
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
	channelSpaceUri?: string | null;
	categoryRkey?: string | null;
	name: string;
	topic?: string | null;
	order: number;
	historyPolicy: ChannelHistoryPolicy;
	rollingDays?: number | null;
	postPolicy: ChannelPostPolicy;
	unlisted: boolean;
	allowedRoles: string[];
	approvalRequired?: boolean | null;
	sequencerDid: string;
}

export interface JoinChannelInput {
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
	channelSpaceUri: string;
	channelRkey: string;
	conversationId: string;
	sequencerDid: string;
	inviteLinkId: string;
	inviteSecret: string;
}

export interface UpdateChannelCategoryInput {
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
	channelSpaceUri: string;
	channelRkey: string;
	categoryRkey?: string | null;
	order?: number | null;
}

export interface WorkspaceRoleUpdate {
	userDid: string;
	currentMlsRole: WorkspaceMemberRole;
	desiredMlsRole: WorkspaceMemberRole;
}

export interface WorkspaceDriftReport {
	groupDid: string;
	conversationId: string;
	channelSpaceUri: string;
	channelRkey: string;
	bindingStatus: WorkspaceBindingStatus;
	membersToRemove: string[];
	roleUpdates: WorkspaceRoleUpdate[];
	inviteLinkRotationNeeded: boolean;
	affectedUnjoinedChannels: string[];
}

export interface ChannelReconciliationOutcome {
	conversationId: string;
	channelSpaceUri: string;
	channelRkey: string;
	removedDids: string[];
	updatedRoles: WorkspaceRoleUpdate[];
	rotatedInviteLinkId?: string | null;
	updatedChannelSpaceRecord: boolean;
}

export interface WorkspaceMemberEntryDto {
	did: string;
	roles: string[];
	mappedMlsRole: WorkspaceMemberRole;
}

export interface WorkspaceChannelSpaceDto {
	spaceUri: string;
	channels: ChannelRecordDto[];
}

export interface WorkspaceSnapshotDto {
	groupDid: string;
	members: WorkspaceMemberEntryDto[];
	channelSpaces: WorkspaceChannelSpaceDto[];
}

export interface PostPolicyRejectionRecord {
	conversationId: string;
	messageId: string;
	seq: number;
	senderDid: string;
	senderRoleAtSeq?: WorkspaceMemberRole | null;
	requiredPolicy: ChannelPostPolicy;
	rejectedAtMs: number;
}

export interface SessionIdentityContext {
	sessionDid: string;
	approvingMemberDid?: string | null;
}

export type MlsSessionRouting =
	| { PersonalAccount: { actor_did: string } }
	| { RouteToApprovingMember: { group_did: string; member_did: string } };

export interface NormalizedSessionRouting {
	kind: 'personal' | 'group_via_member';
	actorDid: string;
	groupDid?: string;
	memberDid?: string;
}

export interface WorkspaceAdmissionTarget {
	endpoint: string;
	serviceDid: string;
	audience: string;
}

export interface WorkspaceAdmissionOutput {
	token: string;
	expiresAt: string;
	groupHostDid: string;
	issuerDid: string;
	remainingQuota?: number;
}

export interface WorkspaceJoinRequestOutput {
	status: 'joined' | 'pending' | 'alreadyMember';
	rawStatus: string;
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
}

export interface RequestAtgrpJoinParams {
	actorDid: string;
	groupDid: string;
	hostOrigin: string;
	hostDid: string;
	inviteUri?: string | null;
	message?: string | null;
	mintServiceToken: (did: string, audience: string, lxm: string) => Promise<string>;
	fetchFn?: typeof fetch;
}

// ---------------------------------------------------------------------------
// Option 5A Admission Target & Client (`Spec §5.1`, `OQ-5A`)
// ---------------------------------------------------------------------------

function readAdmissionEnv(viteKey: string, nodeKey: string): string | undefined {
	const metaEnv = (import.meta as unknown as { env?: Record<string, string | undefined> }).env;
	const fromVite = metaEnv?.[viteKey];
	if (typeof fromVite === 'string' && fromVite.trim().length > 0) {
		return fromVite.trim();
	}
	if (typeof process !== 'undefined' && process.env) {
		const fromNode = process.env[nodeKey] ?? process.env[viteKey];
		if (typeof fromNode === 'string' && fromNode.trim().length > 0) {
			return fromNode.trim();
		}
	}
	return undefined;
}

/**
 * Resolve the Nest gateway endpoint and `ServiceJWT` audience for
 * `POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission` (Option 5A).
 *
 * Defaults to `https://api.catbird.blue` and `did:web:api.catbird.blue#atproto_gateway`,
 * with env overrides `VITE_CATMOS_ADMISSION_ENDPOINT` / `CATMOS_ADMISSION_ENDPOINT` and
 * `VITE_CATMOS_ADMISSION_DID` / `CATMOS_ADMISSION_DID`.
 */
export function resolveWorkspaceAdmissionTarget(overrides?: {
	endpoint?: string | null;
	did?: string | null;
}): WorkspaceAdmissionTarget {
	const rawEndpoint =
		overrides?.endpoint?.trim() ||
		readAdmissionEnv('VITE_CATMOS_ADMISSION_ENDPOINT', 'CATMOS_ADMISSION_ENDPOINT') ||
		DEFAULT_WORKSPACE_ADMISSION_ENDPOINT;

	let parsed: URL;
	try {
		parsed = new URL(rawEndpoint);
	} catch {
		throw new Error(`Invalid workspace admission endpoint "${rawEndpoint}"`);
	}
	if ((parsed.protocol !== 'https:' && parsed.protocol !== 'http:') || !parsed.hostname) {
		throw new Error(`Workspace admission endpoint "${rawEndpoint}" must be an http(s) URL`);
	}
	const endpoint = rawEndpoint.replace(/\/+$/, '');

	const rawDid =
		overrides?.did?.trim() ||
		readAdmissionEnv('VITE_CATMOS_ADMISSION_DID', 'CATMOS_ADMISSION_DID') ||
		DEFAULT_WORKSPACE_ADMISSION_DID;

	let serviceDid: string;
	let audience: string;
	const hashIdx = rawDid.indexOf('#');
	if (hashIdx >= 0) {
		const bare = rawDid.slice(0, hashIdx).trim();
		const fragment = rawDid.slice(hashIdx + 1).trim();
		if (!bare.startsWith('did:') || !fragment) {
			throw new Error(`Invalid workspace admission DID "${rawDid}"`);
		}
		serviceDid = bare;
		audience = `${bare}#${fragment}`;
	} else {
		if (!rawDid.startsWith('did:')) {
			throw new Error(`Invalid workspace admission DID "${rawDid}"`);
		}
		serviceDid = rawDid;
		audience = `${rawDid}#${WORKSPACE_ADMISSION_SERVICE_ID}`;
	}

	return { endpoint, serviceDid, audience };
}

export interface RequestWorkspaceAdmissionParams {
	actorDid: string;
	groupHostDid?: string | null;
	endpoint?: string | null;
	admissionDid?: string | null;
	mintServiceToken: (did: string, audience: string, lxm: string) => Promise<string>;
	fetchFn?: typeof fetch;
}

/**
 * Call `POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission` against Nest (`api.catbird.blue`
 * by default) using a PDS `ServiceJWT` with `aud = did:web:api.catbird.blue#atproto_gateway`
 * and `lxm = blue.catbird.chat.requestWorkspaceAdmission`.
 */
export async function requestWorkspaceAdmissionToken(
	params: RequestWorkspaceAdmissionParams
): Promise<WorkspaceAdmissionOutput> {
	const actorDid = stripDidFragment(params.actorDid);
	if (!actorDid.startsWith('did:')) {
		throw new Error('Workspace admission requires a valid personal account DID.');
	}

	const target = resolveWorkspaceAdmissionTarget({
		endpoint: params.endpoint,
		did: params.admissionDid
	});
	const serviceJwt = await params.mintServiceToken(
		actorDid,
		target.audience,
		REQUEST_WORKSPACE_ADMISSION_NSID
	);
	if (!serviceJwt || typeof serviceJwt !== 'string' || serviceJwt.trim().length === 0) {
		throw new Error('Could not obtain service authorization for workspace admission.');
	}

	const payload: { groupHostDid?: string } = {};
	const normalizedGroupHostDid = params.groupHostDid?.trim();
	if (normalizedGroupHostDid) {
		payload.groupHostDid = normalizedGroupHostDid;
	}

	const fetchImpl = params.fetchFn ?? globalThis.fetch;
	const url = `${target.endpoint}/xrpc/${REQUEST_WORKSPACE_ADMISSION_NSID}`;
	const resp = await fetchImpl(url, {
		method: 'POST',
		headers: {
			Authorization: `Bearer ${serviceJwt}`,
			'Content-Type': 'application/json',
			Accept: 'application/json'
		},
		body: JSON.stringify(payload)
	});

	const rawText = await resp.text();
	let parsed: Record<string, unknown> = {};
	if (rawText.trim()) {
		try {
			parsed = JSON.parse(rawText) as Record<string, unknown>;
		} catch {
			parsed = {};
		}
	}

	if (!resp.ok) {
		const code = typeof parsed.error === 'string' ? parsed.error : `HTTP ${resp.status}`;
		const msg = typeof parsed.message === 'string' ? parsed.message : 'Workspace admission refused';
		throw new Error(`${code}: ${msg}`);
	}

	const token = typeof parsed.token === 'string' ? parsed.token.trim() : '';
	if (!token) {
		throw new Error('Workspace admission response omitted founder token.');
	}

	return {
		token,
		expiresAt: typeof parsed.expiresAt === 'string' ? parsed.expiresAt : '',
		groupHostDid:
			typeof parsed.groupHostDid === 'string'
				? parsed.groupHostDid
				: (normalizedGroupHostDid ?? DEFAULT_GROUP_HOST_DID),
		issuerDid: typeof parsed.issuerDid === 'string' ? parsed.issuerDid : target.serviceDid,
		...(typeof parsed.remainingQuota === 'number' ? { remainingQuota: parsed.remainingQuota } : {})
	};
}

/**
 * Call `POST ${hostOrigin}/xrpc/org.atgrp.requestJoin` against the target `group-host`
 * using a PDS `ServiceJWT` with `aud = ${bareHostDid}#atgrp` and `lxm = org.atgrp.requestJoin`
 * (`Spec §4.2`, matching `catmos-desktop-core/src/mls.rs`).
 */
export async function requestAtgrpJoin(
	params: RequestAtgrpJoinParams
): Promise<WorkspaceJoinRequestOutput> {
	const actorDid = stripDidFragment(params.actorDid);
	if (!actorDid.startsWith('did:')) {
		throw new Error('Joining a workspace requires a valid personal account DID.');
	}
	const groupDid = stripDidFragment(params.groupDid);
	if (!groupDid.startsWith('did:')) {
		throw new Error(`Invalid workspace group DID "${params.groupDid}".`);
	}
	const hostOrigin = params.hostOrigin.trim().replace(/\/+$/, '');
	if (!hostOrigin.startsWith('http://') && !hostOrigin.startsWith('https://')) {
		throw new Error(`Invalid workspace host origin "${params.hostOrigin}".`);
	}
	const bareHostDid = stripDidFragment(params.hostDid);
	if (!bareHostDid.startsWith('did:')) {
		throw new Error(`Invalid workspace host DID "${params.hostDid}".`);
	}

	const audience = `${bareHostDid}#${ATGRP_SERVICE_ID}`;
	const serviceJwt = await params.mintServiceToken(actorDid, audience, REQUEST_ATGRP_JOIN_NSID);
	if (!serviceJwt || typeof serviceJwt !== 'string' || serviceJwt.trim().length === 0) {
		throw new Error('Could not obtain service authorization to join workspace.');
	}

	const payload: { group: string; invite?: string; message?: string } = {
		group: groupDid
	};
	const inviteUri = params.inviteUri?.trim();
	if (inviteUri) payload.invite = inviteUri;
	const message = params.message?.trim();
	if (message) payload.message = message;

	const fetchImpl = params.fetchFn ?? globalThis.fetch;
	const url = `${hostOrigin}/xrpc/${REQUEST_ATGRP_JOIN_NSID}`;
	const resp = await fetchImpl(url, {
		method: 'POST',
		headers: {
			Authorization: `Bearer ${serviceJwt}`,
			'Content-Type': 'application/json',
			Accept: 'application/json'
		},
		body: JSON.stringify(payload)
	});

	const rawText = await resp.text();
	let parsed: Record<string, unknown> = {};
	if (rawText.trim()) {
		try {
			parsed = JSON.parse(rawText) as Record<string, unknown>;
		} catch {
			parsed = {};
		}
	}

	if (!resp.ok) {
		const code = typeof parsed.error === 'string' ? parsed.error : `HTTP ${resp.status}`;
		const msg = typeof parsed.message === 'string' ? parsed.message : rawText.trim();
		const combined = `${code} ${msg}`.toLowerCase();
		if (
			resp.status === 409 ||
			combined.includes('alreadymember') ||
			combined.includes('already a member') ||
			combined.includes('already joined')
		) {
			return {
				status: 'alreadyMember',
				rawStatus: 'alreadyMember',
				groupDid,
				hostOrigin,
				hostDid: bareHostDid
			};
		}
		throw new Error(`${code}: ${msg || 'Could not join workspace.'}`);
	}

	const rawStatus =
		typeof parsed.status === 'string' && parsed.status.trim().length > 0
			? parsed.status.trim()
			: 'joined';
	const lower = rawStatus.toLowerCase();
	const normalizedStatus: WorkspaceJoinRequestOutput['status'] =
		lower === 'pending' || lower === 'requested' || lower === 'approval_pending'
			? 'pending'
			: lower === 'alreadymember' || lower === 'already_member'
				? 'alreadyMember'
				: 'joined';

	return {
		status: normalizedStatus,
		rawStatus,
		groupDid,
		hostOrigin,
		hostDid: bareHostDid
	};
}

// ---------------------------------------------------------------------------
// Pure Helpers: Space URIs, Session Routing, Binding Status & Channel Policy
// ---------------------------------------------------------------------------

export function buildWorkspaceSpaceUri(groupDid: string): string {
	return `at:space/${stripDidFragment(groupDid) || groupDid.trim()}/${WORKSPACE_SPACE_TYPE}/self`;
}

export function buildChannelsSpaceUri(groupDid: string, skey = DEFAULT_CHANNELS_SKEY): string {
	return `at:space/${stripDidFragment(groupDid) || groupDid.trim()}/${WORKSPACE_CHANNELS_SPACE_TYPE}/${skey.trim() || DEFAULT_CHANNELS_SKEY}`;
}

export function resolveSessionMlsRoutingLocal(
	session: SessionIdentityContext
): NormalizedSessionRouting {
	const sessionDid = stripDidFragment(session.sessionDid);
	if (!sessionDid.startsWith('did:')) {
		throw new Error(`Invalid session DID "${session.sessionDid}"`);
	}
	const rawMember = session.approvingMemberDid?.trim();
	if (rawMember) {
		const memberDid = stripDidFragment(rawMember);
		if (!memberDid.startsWith('did:')) {
			throw new Error(`Invalid approving member DID "${rawMember}"`);
		}
		if (memberDid === sessionDid) {
			throw new Error(
				`GroupSessionMlsForbidden: invalid group session where member DID equals group DID "${sessionDid}"`
			);
		}
		return {
			kind: 'group_via_member',
			actorDid: memberDid,
			groupDid: sessionDid,
			memberDid
		};
	}
	return {
		kind: 'personal',
		actorDid: sessionDid
	};
}

export function normalizeMlsSessionRouting(raw: unknown): NormalizedSessionRouting | null {
	if (!raw || typeof raw !== 'object') return null;
	const obj = raw as Record<string, unknown>;
	if (obj.PersonalAccount && typeof obj.PersonalAccount === 'object') {
		const inner = obj.PersonalAccount as Record<string, unknown>;
		const actorDid = String(inner.actor_did ?? inner.actorDid ?? '').trim();
		if (actorDid) return { kind: 'personal', actorDid };
	}
	if (obj.RouteToApprovingMember && typeof obj.RouteToApprovingMember === 'object') {
		const inner = obj.RouteToApprovingMember as Record<string, unknown>;
		const groupDid = String(inner.group_did ?? inner.groupDid ?? '').trim();
		const memberDid = String(inner.member_did ?? inner.memberDid ?? '').trim();
		if (groupDid && memberDid) {
			return { kind: 'group_via_member', actorDid: memberDid, groupDid, memberDid };
		}
	}
	return null;
}

export function normalizeWorkspaceBindingStatus(raw: unknown): NormalizedBindingStatus {
	if (raw === 'Verified' || raw === 'verified') {
		return { kind: 'verified' };
	}
	if (raw === 'ChannelUnlinked' || raw === 'channel_unlinked') {
		return { kind: 'channel_unlinked' };
	}
	if (raw && typeof raw === 'object') {
		const obj = raw as Record<string, unknown>;
		if (obj.HostUnreachable && typeof obj.HostUnreachable === 'object') {
			const reason = String((obj.HostUnreachable as Record<string, unknown>).reason ?? '').trim();
			return { kind: 'host_unreachable', reason: reason || undefined };
		}
		if (obj.UnverifiedWorkspaceBinding && typeof obj.UnverifiedWorkspaceBinding === 'object') {
			const reason = String(
				(obj.UnverifiedWorkspaceBinding as Record<string, unknown>).reason ?? ''
			).trim();
			return { kind: 'unverified', reason: reason || undefined };
		}
		if (typeof obj.kind === 'string') {
			const k = obj.kind;
			if (k === 'verified' || k === 'host_unreachable' || k === 'channel_unlinked' || k === 'unverified') {
				return {
					kind: k,
					reason: typeof obj.reason === 'string' ? obj.reason : undefined
				};
			}
		}
	}
	return { kind: 'unverified', reason: 'Workspace binding has not been verified.' };
}

export function isChannelRoleGated(channel: Pick<ChannelRecordDto, 'spaceUri'>): boolean {
	const uri = channel.spaceUri.trim();
	return Boolean(uri) && !uri.endsWith(`/${DEFAULT_CHANNELS_SKEY}`);
}

export function isChannelAnnouncement(channel: Pick<ChannelRecordDto, 'postPolicy'>): boolean {
	return channel.postPolicy !== 'allMembers';
}

export function canPostInChannel(
	postPolicy: ChannelPostPolicy,
	viewerRole: WorkspaceMemberRole,
	archived: boolean,
	channelName?: string
): { allowed: boolean; reason: string | null } {
	const label = channelName ? `#${channelName}` : 'this channel';
	if (archived) {
		return {
			allowed: false,
			reason: `${label} is archived and read-only.`
		};
	}
	if (postPolicy === 'adminsOnly' && viewerRole !== 'admin') {
		return {
			allowed: false,
			reason: `Only workspace admins can post in ${label}.`
		};
	}
	if (
		postPolicy === 'moderatorsAndAdmins' &&
		viewerRole !== 'admin' &&
		viewerRole !== 'moderator'
	) {
		return {
			allowed: false,
			reason: `Only moderators and admins can post in ${label}.`
		};
	}
	return { allowed: true, reason: null };
}

export function isByoHost(hostOrigin: string): boolean {
	try {
		const parsed = new URL(hostOrigin);
		return parsed.hostname.toLowerCase() !== 'groups.catbird.blue';
	} catch {
		const cleaned = hostOrigin.trim().toLowerCase().replace(/^https?:\/\//, '').replace(/\/.*$/, '');
		return cleaned.length > 0 && cleaned !== 'groups.catbird.blue';
	}
}

export function hostBadgeLabel(hostOrigin: string): string {
	try {
		return new URL(hostOrigin).host;
	} catch {
		return hostOrigin.replace(/^https?:\/\//, '').replace(/\/.*$/, '');
	}
}

export function deriveHostDidFromOrigin(origin: string): string {
	try {
		const parsed = new URL(origin);
		return `did:web:${parsed.host.replace(/:/g, '%3A')}`;
	} catch {
		const stripped = origin.trim().replace(/^https?:\/\//, '').split('/')[0] ?? '';
		return `did:web:${stripped.replace(/:/g, '%3A')}`;
	}
}

export function normalizeHandleForHost(rawInput: string, hostOrigin: string): string {
	const cleaned = rawInput.trim().replace(/^@+/, '').toLowerCase();
	if (!cleaned) return '';
	if (cleaned.includes('.')) {
		return cleaned;
	}
	try {
		const host = new URL(hostOrigin).hostname.toLowerCase();
		return `${cleaned}.${host}`;
	} catch {
		return `${cleaned}${DEFAULT_GROUP_HANDLE_DOMAIN}`;
	}
}

export function workspaceMonogram(displayName: string, handle: string): string {
	const source = displayName.trim() || handle.replace(/^@/, '').split('.')[0] || 'W';
	const words = source.split(/[\s._-]+/).filter(Boolean);
	if (words.length >= 2) {
		return (words[0][0] + words[1][0]).toUpperCase();
	}
	return source.slice(0, 2).toUpperCase();
}

export interface ChannelCategorySection {
	category: CategoryRecordDto | null;
	channels: ChannelRecordDto[];
}

export function groupChannelsByCategory(workspace: WorkspaceSummary): ChannelCategorySection[] {
	const sortedCategories = [...workspace.categories].sort(
		(a, b) => a.order - b.order || a.name.localeCompare(b.name)
	);
	const knownCategoryRkeys = new Set(sortedCategories.map((c) => c.rkey));
	const byCategory = new Map<string, ChannelRecordDto[]>();
	const uncategorized: ChannelRecordDto[] = [];

	const sortedChannels = [...workspace.channels].sort(
		(a, b) => a.order - b.order || a.name.localeCompare(b.name)
	);

	for (const ch of sortedChannels) {
		if (ch.categoryRkey && knownCategoryRkeys.has(ch.categoryRkey)) {
			const bucket = byCategory.get(ch.categoryRkey) ?? [];
			bucket.push(ch);
			byCategory.set(ch.categoryRkey, bucket);
		} else {
			uncategorized.push(ch);
		}
	}

	const sections: ChannelCategorySection[] = sortedCategories.map((category) => ({
		category,
		channels: byCategory.get(category.rkey) ?? []
	}));

	if (uncategorized.length > 0 || sections.length === 0) {
		sections.push({
			category: null,
			channels: uncategorized
		});
	}

	return sections;
}

export function flattenOrderedChannels(
	workspace: WorkspaceSummary,
	collapsedCategoryRkeys: ReadonlySet<string> = new Set()
): ChannelRecordDto[] {
	const out: ChannelRecordDto[] = [];
	for (const section of groupChannelsByCategory(workspace)) {
		if (section.category && collapsedCategoryRkeys.has(section.category.rkey)) {
			continue;
		}
		out.push(...section.channels);
	}
	return out;
}

export function getWorkspaceUnreadStats(
	workspace: WorkspaceSummary,
	conversationsById: ReadonlyMap<string, Conversation>,
	mutedIds: ReadonlySet<string>
): { unreadCount: number; mentionCount: number; hasUnread: boolean } {
	let unreadCount = 0;
	let mentionCount = 0;
	for (const ch of workspace.channels) {
		if (mutedIds.has(ch.conversationId)) continue;
		const convo = conversationsById.get(ch.conversationId);
		if (!convo) continue;
		const unread = Math.max(0, convo.unreadCount ?? 0);
		unreadCount += unread;
		mentionCount += Math.max(0, convo.mentionCount ?? 0);
	}
	return {
		unreadCount,
		mentionCount,
		hasUnread: unreadCount > 0 || mentionCount > 0
	};
}

export function hasActionableDrift(report: WorkspaceDriftReport | null | undefined): boolean {
	if (!report) return false;
	const status = normalizeWorkspaceBindingStatus(report.bindingStatus);
	if (status.kind !== 'verified') return false;
	return (
		report.membersToRemove.length > 0 ||
		report.roleUpdates.length > 0 ||
		report.inviteLinkRotationNeeded
	);
}

// ---------------------------------------------------------------------------
// Wave 2 Scalable Channel Helpers (`Spec §6.4–§6.5`, `OQ-7`)
// ---------------------------------------------------------------------------

/**
 * Default per-channel notification mode (`Spec §6.5`, `OQ-7`):
 * channels with more than 50 logical members default to `"mentions"`; smaller channels default to `"all"`.
 */
export function defaultChannelNotificationMode(memberCount: number): ChannelNotificationMode {
	return memberCount > CHANNEL_MENTIONS_DEFAULT_THRESHOLD ? 'mentions' : 'all';
}

export function normalizeChannelNotificationMode(
	raw: unknown,
	fallbackMemberCount = 0
): ChannelNotificationMode {
	if (raw === 'all' || raw === 'mentions' || raw === 'muted') {
		return raw;
	}
	return defaultChannelNotificationMode(fallbackMemberCount);
}

export function channelNotificationModeLabel(mode: ChannelNotificationMode): string {
	if (mode === 'mentions') return 'Mentions only';
	if (mode === 'muted') return 'Muted';
	return 'All messages';
}

/** Detect HTTP 409 `SnapshotChanged` from `blue.catbird.chat.getConversationRoster`. */
export function isSnapshotChangedError(err: unknown): boolean {
	const msg =
		err instanceof Error
			? err.message
			: typeof err === 'string'
				? err
				: err && typeof err === 'object' && 'message' in err
					? String((err as { message?: unknown }).message ?? '')
					: String(err ?? '');
	return msg.includes('SnapshotChanged') || msg.includes('409');
}

/** Merge a paginated roster page into an existing deduplicated list while preserving server order. */
export function mergePaginatedRosterPage(
	existing: readonly ChannelRosterParticipant[],
	page: PaginatedRosterPage
): ChannelRosterParticipant[] {
	const seen = new Set<string>();
	const merged: ChannelRosterParticipant[] = [];
	for (const p of existing) {
		const key = stripDidFragment(p.userDid) || p.userDid;
		if (!key || seen.has(key)) continue;
		seen.add(key);
		merged.push(p);
	}
	for (const p of page.participants) {
		const key = stripDidFragment(p.userDid) || p.userDid;
		if (!key || seen.has(key)) continue;
		seen.add(key);
		merged.push(p);
	}
	return merged;
}

/** Collect normalized account DIDs that have at least one 60-day dormant leaf in the roster page. */
export function collectDormantAccountDids(leaves: readonly ChannelRosterLeaf[]): Set<string> {
	const dormant = new Set<string>();
	for (const leaf of leaves) {
		if (leaf.isDormant || leaf.deviceStatus === 'dormant') {
			const did = stripDidFragment(leaf.userDid) || leaf.userDid;
			if (did) dormant.add(did);
		}
	}
	return dormant;
}

export interface VerificationBadgePresentation {
	tone: 'verified' | 'verifying' | 'warning';
	label: string;
	detail: string;
}

/** Format `ChannelVerificationProgress` (`D-1`) into a concise, non-blocking UI badge state. */
export function formatVerificationProgressLabel(
	progress: ChannelVerificationProgress | null | undefined
): VerificationBadgePresentation {
	if (!progress || progress.totalLeaves === 0) {
		return {
			tone: 'verified',
			label: 'Verified',
			detail: 'All active channel member keys are verified.'
		};
	}
	if (progress.failedLeaves > 0) {
		return {
			tone: 'warning',
			label: `${progress.failedLeaves} key ${progress.failedLeaves === 1 ? 'conflict' : 'conflicts'}`,
			detail: `${progress.verifiedLeaves} of ${progress.totalLeaves} device keys verified; ${progress.failedLeaves} quarantined.`
		};
	}
	if (progress.fullyVerified || progress.pendingLeaves === 0) {
		return {
			tone: 'verified',
			label: 'Verified',
			detail: `All ${progress.totalLeaves} channel device ${progress.totalLeaves === 1 ? 'key' : 'keys'} verified.`
		};
	}
	return {
		tone: 'verifying',
		label: `Verifying ${progress.verifiedLeaves}/${progress.totalLeaves}`,
		detail: `Verifying channel member keys in background (${progress.pendingLeaves} remaining).`
	};
}
