import { isSameAccountDid, stripDidFragment } from '#lib/did.ts';
import type { GroupMember } from '#lib/tauri.ts';

export function isPendingMember(member: Pick<GroupMember, 'status'>): boolean {
	return member.status?.toLowerCase() === 'pending';
}

export function isAdminRole(role: string | undefined): boolean {
	return Boolean(role && role.toLowerCase().includes('admin'));
}

export function isActiveAdmin(member: Pick<GroupMember, 'role' | 'status'>): boolean {
	return !isPendingMember(member) && isAdminRole(member.role);
}

export function countActiveAdmins(members: readonly GroupMember[]): number {
	return members.reduce((count, member) => (isActiveAdmin(member) ? count + 1 : count), 0);
}

export function canPromoteMember(
	members: readonly GroupMember[],
	target: GroupMember,
	viewerDid: string | null | undefined
): boolean {
	if (!viewerDid || isSameAccountDid(target.did, viewerDid)) return false;
	const viewerIsActiveAdmin = members.some(
		(member) => isSameAccountDid(member.did, viewerDid) && isActiveAdmin(member)
	);
	if (!viewerIsActiveAdmin) return false;
	if (isPendingMember(target)) return false;
	return !isActiveAdmin(target);
}

export function canDemoteMember(
	members: readonly GroupMember[],
	target: GroupMember,
	viewerDid: string | null | undefined
): { allowed: boolean; reason?: string } {
	if (!viewerDid) {
		return { allowed: false, reason: 'Only active group admins can change member roles.' };
	}
	const viewerIsActiveAdmin = members.some(
		(member) => isSameAccountDid(member.did, viewerDid) && isActiveAdmin(member)
	);
	if (!viewerIsActiveAdmin) {
		return { allowed: false, reason: 'Only active group admins can change member roles.' };
	}
	if (isPendingMember(target)) {
		return { allowed: false, reason: 'Pending members cannot have their role changed.' };
	}
	if (!isActiveAdmin(target)) {
		return { allowed: false, reason: 'This member is not currently an admin.' };
	}
	if (countActiveAdmins(members) <= 1) {
		return {
			allowed: false,
			reason: 'This group must keep at least one active admin. Promote another active member first.'
		};
	}
	return { allowed: true };
}

export interface LeaveHandoffState {
	/** True when the viewer is the sole active admin in a multi-member group. */
	needsHandoff: boolean;
	/** Active non-self members who can be promoted to admin before leaving. */
	eligibleSuccessors: GroupMember[];
	/** True when other members exist in the group, but all of them are pending. */
	hasOnlyPendingOthers: boolean;
	/** True when the viewer is the only remaining member in the group. */
	isSoleMember: boolean;
}

export function getLeaveHandoffState(params: {
	isGroup: boolean;
	members: readonly GroupMember[];
	viewerDid: string | null | undefined;
}): LeaveHandoffState {
	const { isGroup, members, viewerDid } = params;
	if (!isGroup || !viewerDid || members.length === 0) {
		return {
			needsHandoff: false,
			eligibleSuccessors: [],
			hasOnlyPendingOthers: false,
			isSoleMember: false
		};
	}

	const otherMembers = members.filter((member) => !isSameAccountDid(member.did, viewerDid));
	const isSoleMember = otherMembers.length === 0;
	const activeAdmins = members.filter((member) => isActiveAdmin(member));
	const viewerIsActiveAdmin = activeAdmins.some((member) =>
		isSameAccountDid(member.did, viewerDid)
	);
	const viewerIsSoleActiveAdmin = viewerIsActiveAdmin && activeAdmins.length === 1;

	if (!viewerIsSoleActiveAdmin || isSoleMember) {
		return {
			needsHandoff: false,
			eligibleSuccessors: [],
			hasOnlyPendingOthers: false,
			isSoleMember
		};
	}

	const eligibleSuccessors = otherMembers.filter((member) => !isPendingMember(member));
	return {
		needsHandoff: true,
		eligibleSuccessors,
		hasOnlyPendingOthers: eligibleSuccessors.length === 0,
		isSoleMember: false
	};
}

export type LeaveHandoffOutcome =
	| { status: 'left'; promotedDid?: string }
	| { status: 'promote_failed'; error: unknown }
	| { status: 'leave_failed_after_promote'; promotedDid: string; error: unknown }
	| { status: 'leave_failed'; error: unknown };

export async function executeLeaveWithHandoff(params: {
	conversationId: string;
	successorDid: string | null;
	alreadyPromotedDid?: string | null;
	promote: (conversationId: string, targetDid: string) => Promise<void>;
	leave: (conversationId: string) => Promise<void>;
	onPromoted?: (targetDid: string) => Promise<void> | void;
}): Promise<LeaveHandoffOutcome> {
	const { conversationId, promote, leave, onPromoted } = params;
	const normalizedSuccessor = params.successorDid
		? stripDidFragment(params.successorDid) || params.successorDid.trim()
		: null;
	const normalizedAlreadyPromoted = params.alreadyPromotedDid
		? stripDidFragment(params.alreadyPromotedDid) || params.alreadyPromotedDid.trim()
		: null;

	let promotedDid = normalizedAlreadyPromoted;

	if (normalizedSuccessor && !isSameAccountDid(normalizedSuccessor, normalizedAlreadyPromoted)) {
		try {
			await promote(conversationId, normalizedSuccessor);
		} catch (error) {
			return { status: 'promote_failed', error };
		}
		promotedDid = normalizedSuccessor;
	}

	try {
		await leave(conversationId);
		return promotedDid ? { status: 'left', promotedDid } : { status: 'left' };
	} catch (error) {
		if (promotedDid) {
			try {
				await onPromoted?.(promotedDid);
			} catch {
				// Best-effort member refresh; caller still surfaces the leave error and retry guidance.
			}
			return { status: 'leave_failed_after_promote', promotedDid, error };
		}
		return { status: 'leave_failed', error };
	}
}
