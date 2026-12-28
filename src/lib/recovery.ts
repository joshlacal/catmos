import { presentConnectionError } from './error-presenter.ts';
import { extractWasmErrorPayload, type WasmRecoveryAction } from './wasm-error.ts';

export type RecoveryCategory = 'retry' | 'reauthenticate' | 'rebind' | 'rejoin' | 'access-ended';

export interface RecoveryNotice {
	category: RecoveryCategory;
	message: string;
}

function toRecoveryCategory(action: WasmRecoveryAction): RecoveryCategory {
	switch (action) {
		case 'reauthenticate':
		case 'rebind':
		case 'rejoin':
		case 'access-ended':
		case 'retry':
			return action;
		case 'close-duplicate-tabs':
		case 'check-storage':
		case 'none':
		default:
			return 'retry';
	}
}

/**
 * Classify a connection failure into a stable recovery action and plain-language status copy.
 * Reads `recoveryAction` directly from `WasmErrorPayload` when present, and falls back to the
 * centralized presenter's safe Tauri/legacy adapter without ever returning raw diagnostics.
 */
export function recoveryNotice(error: unknown): RecoveryNotice {
	const presented = presentConnectionError(error);
	const payload = extractWasmErrorPayload(error);
	const action = payload ? payload.recoveryAction : presented.recoveryAction;
	return {
		category: toRecoveryCategory(action),
		message: presented.message
	};
}

export function recoveryLabel(category: RecoveryCategory): string {
	return {
		retry: 'Retrying connection',
		reauthenticate: 'Sign in again',
		rebind: 'Reconnect chat device',
		rejoin: 'Rejoin conversation',
		'access-ended': 'Chat access ended'
	}[category];
}
