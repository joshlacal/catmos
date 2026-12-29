import type { ChatEnrollment } from '#lib/stores/enrollment.ts';
import type { LabyrinthDeviceEntryView } from '#lib/labyrinth-ui.ts';
import { plainBackupMessage } from '#lib/backup-actions.ts';
import type { LabyrinthBackfillSyncResult, LabyrinthBackupStatusView } from '#lib/wasm.ts';

export interface BackfillSyncBannerState {
	statusBanner: string | null;
	errorBanner: string | null;
}

export function deriveWebBackfillSyncBanners(
	result: LabyrinthBackfillSyncResult
): BackfillSyncBannerState {
	if (result.queueFlushed) {
		return {
			statusBanner: 'History synced and backup queue flushed.',
			errorBanner: null
		};
	}
	const detail = result.flushError ? plainBackupMessage(result.flushError, '') : '';
	return {
		statusBanner: null,
		errorBanner: detail
			? `History synced, but your backup is still pending. ${detail}`
			: 'History synced, but your backup is still pending. Try syncing again in a moment.'
	};
}

export interface BackupEnrollmentFlags {
	needsAttention: boolean;
	protectionBlocked: boolean;
	isProtected: boolean;
	protectedBy: string | null;
}

export function deriveBackupEnrollmentFlags(
	enrollment: Pick<ChatEnrollment, 'state' | 'protected'>,
	status: LabyrinthBackupStatusView | null,
	devicePendingApproval: boolean,
	currentDeviceEntry: Pick<LabyrinthDeviceEntryView, 'status'> | null
): BackupEnrollmentFlags {
	const enrollState = enrollment.state;
	const needsAttention =
		enrollState === 'error' ||
		enrollState === 'needs_restore' ||
		enrollState.startsWith('blocked_');
	const protectionBlocked =
		enrollState === 'needs_restore' ||
		devicePendingApproval ||
		currentDeviceEntry?.status === 'pending_approval';
	const isProtected = Boolean(
		enrollment.protected || status?.has_recovery_code || status?.has_passkey_prf
	);
	const protectedBy = status?.has_passkey_prf
		? 'a passkey'
		: status?.has_recovery_code
			? 'a recovery code'
			: null;

	return {
		needsAttention,
		protectionBlocked,
		isProtected,
		protectedBy
	};
}

export type RecoveryAttentionAckOutcome =
	| {
			ok: true;
			nextStatus: LabyrinthBackupStatusView;
			clearDisplayedCode: true;
			statusBanner: string;
			errorBanner: null;
	  }
	| {
			ok: false;
			clearDisplayedCode: false;
			statusBanner: null;
			errorBanner: string;
	  };

export async function executeRecoveryAttentionAcknowledgement(params: {
	did: string;
	canAcknowledge: boolean;
	acknowledge: (did: string) => Promise<LabyrinthBackupStatusView | null>;
}): Promise<RecoveryAttentionAckOutcome> {
	if (!params.canAcknowledge) {
		return {
			ok: false,
			clearDisplayedCode: false,
			statusBanner: null,
			errorBanner: 'Confirming a saved recovery code is not supported on this build yet.'
		};
	}
	try {
		const nextStatus = await params.acknowledge(params.did);
		if (!nextStatus || nextStatus.recovery_needs_attention) {
			return {
				ok: false,
				clearDisplayedCode: false,
				statusBanner: null,
				errorBanner:
					'Your backup status still needs recovery code confirmation. Save your code and try again.'
			};
		}
		return {
			ok: true,
			nextStatus,
			clearDisplayedCode: true,
			statusBanner: 'Recovery code confirmed.',
			errorBanner: null
		};
	} catch (err) {
		return {
			ok: false,
			clearDisplayedCode: false,
			statusBanner: null,
			errorBanner: plainBackupMessage(
				err,
				'We could not confirm your recovery code. Keep your code safe and try again.'
			)
		};
	}
}

export function formatDeviceTimestamp(iso: string | null): string {
	if (!iso) return '—';
	const parsed = new Date(iso);
	if (Number.isNaN(parsed.getTime())) return iso;
	return parsed.toLocaleString();
}
