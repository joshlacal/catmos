// Catbird Chat enrollment state. Written only by wasm.ts (ensureChatEnrolled /
// refreshChatEnrollment); read by the UI. Type-only import of wasm.ts avoids a
// runtime cycle (wasm.ts imports this store).
import { derived, writable, type Readable } from 'svelte/store';
import type { LabyrinthBackupStatusView, LabyrinthRecoveryPresenceView } from '../wasm.ts';

export type ChatEnrollmentState =
	| 'idle'
	| 'checking'
	| 'enrolling'
	| 'active'
	| 'record_pending'
	| 'needs_restore'
	| 'blocked_spaces'
	| 'blocked_scopes'
	| 'error';

export interface ChatEnrollment {
	did: string;
	state: ChatEnrollmentState;
	message?: string;
	missingScopes?: string[];
	/** True when this is the only device and nothing is pending approval. */
	firstDevice?: boolean;
	/**
	 * `needs_restore` only: true when another active (or dormant) device on the account can approve
	 * this one. False means no device can, so pairing is not offered.
	 */
	approverAvailable?: boolean;
	/** True when a recovery code or passkey protects the backup. */
	protected?: boolean;
	/** Remote recovery presence discovered during enrollment classification. */
	recoveryPresence?: LabyrinthRecoveryPresenceView;
	/** True when this browser cleared older local chat storage for a format upgrade. */
	localStateWasReset?: boolean;
	status?: LabyrinthBackupStatusView;
}

const IDLE: ChatEnrollment = { did: '', state: 'idle' };

const store = writable<ChatEnrollment>(IDLE);

export const chatEnrollment: Readable<ChatEnrollment> = { subscribe: store.subscribe };

export function chatUsable(e: Pick<ChatEnrollment, 'state'>): boolean {
	return e.state === 'active' || e.state === 'record_pending';
}

/** Derived convenience for components. */
export const chatIsUsable: Readable<boolean> = derived(store, chatUsable);

let current: ChatEnrollment = IDLE;
store.subscribe((v) => {
	current = v;
});

export function getChatEnrollment(): ChatEnrollment {
	return current;
}

/** Publishes a new state. A state for a different DID replaces the old one wholesale. */
export function setChatEnrollment(next: ChatEnrollment): void {
	store.set(next);
}

let epoch = 0;

/** Bumped on every reset; an enrollment flight started in an older epoch is stale and must stop. */
export function getEnrollmentEpoch(): number {
	return epoch;
}

/** Back to idle (sign-out, account delete, DID change). */
export function resetChatEnrollment(): void {
	epoch += 1;
	store.set(IDLE);
}
