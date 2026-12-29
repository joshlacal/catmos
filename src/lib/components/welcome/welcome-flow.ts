/**
 * Pure helpers for the /welcome onboarding flow. No Svelte, no wasm: safe to unit test in Node.
 */
import type { ChatEnrollment } from '../../stores/enrollment.ts';

export type WelcomeStep = 'hello' | 'people' | 'protect' | 'restore' | 'done';

export const STEP_LABELS: Record<WelcomeStep, string> = {
	hello: 'Welcome',
	people: 'Your people',
	protect: 'Back up',
	restore: 'Restore',
	done: 'Done'
};

/** True when the enrollment is ready to chat (mirrors `chatUsable` without pulling in wasm). */
export function isChatReady(e: Pick<ChatEnrollment, 'state'>): boolean {
	return e.state === 'active' || e.state === 'record_pending';
}

/** True when the flow has a screen other than the step list (blocked, error). */
export function isBlockedState(e: Pick<ChatEnrollment, 'state'>): boolean {
	return e.state === 'blocked_spaces' || e.state === 'blocked_scopes' || e.state === 'error';
}

/**
 * True once enrollment has settled into a state the plan can be built from.
 * Until then (idle, checking, enrolling) the plan would be a guess: a device that needs a
 * restore looks like a first device.
 */
export function isClassified(e: Pick<ChatEnrollment, 'state'>): boolean {
	return isChatReady(e) || e.state === 'needs_restore' || isBlockedState(e);
}

/** Plain-English reason that creating a new backup protection is not allowed, or null if it is. */
export function backupCreationBlockedMessage(e: Pick<ChatEnrollment, 'state'>): string | null {
	if (e.state === 'needs_restore') {
		return 'This device must be unlocked with your existing backup first. Restore it, then you can add protection.';
	}
	return null;
}

/**
 * Plan for a `?step=protect` deep link (the "Protect your history" reminders), or null when the
 * link does not apply: not classified yet, a restore is needed, or the account is already protected.
 */
export function deepLinkPlan(
	e: Pick<ChatEnrollment, 'state' | 'protected'>,
	requested: string | null | undefined
): WelcomeStep[] | null {
	if (requested !== 'protect') return null;
	if (!isChatReady(e) || e.protected) return null;
	return ['protect', 'done'];
}

/**
 * The ordered steps for this account.
 * A device that must restore restores first, because finding contacts needs a working device.
 * A first device offers a backup unless one already protects the account.
 */
export function computePlan(e: Pick<ChatEnrollment, 'state' | 'protected'>): WelcomeStep[] {
	if (e.state === 'needs_restore') return ['hello', 'restore', 'people', 'done'];
	return e.protected ? ['hello', 'people', 'done'] : ['hello', 'people', 'protect', 'done'];
}

/** Step to show for a demo/deep-link request, or the first step when it is not in the plan. */
export function resolveStartStep(
	plan: readonly WelcomeStep[],
	requested: string | null | undefined
): WelcomeStep {
	const hit = plan.find((s) => s === requested);
	return hit ?? plan[0];
}

/** Next step in the plan; stays on the last step. */
export function nextStep(plan: readonly WelcomeStep[], current: WelcomeStep): WelcomeStep {
	const i = plan.indexOf(current);
	if (i < 0) return plan[0];
	return plan[Math.min(plan.length - 1, i + 1)];
}

/** Letters and digits only, stripping legacy "Group N:" labels, spaces, and dashes. */
export function cleanRecoveryCode(code: string): string {
	return code.replace(/\bGroup\s+\d+\s*:/gi, '').replace(/[^A-Za-z0-9]/g, '');
}

/** The 40-character code as 10 groups of 4. */
export function groupRecoveryCode(code: string): string[] {
	const clean = cleanRecoveryCode(code);
	const groups: string[] = [];
	for (let i = 0; i < clean.length; i += 4) groups.push(clean.slice(i, i + 4));
	return groups;
}

export function formatRecoveryCode(code: string): string {
	return groupRecoveryCode(code).join(' ');
}

/** Contents of the downloadable recovery-code file. */
export function recoveryFileText(code: string, handle: string): string {
	return [
		'Catbird Chat recovery code',
		'',
		`Account: @${handle}`,
		'',
		formatRecoveryCode(code),
		'',
		'Keep this somewhere safe and private, like a password manager.',
		'Anyone with this code and access to your Bluesky account can read your backed-up chats.',
		'If you lose it and your devices, your chat history cannot be recovered.',
		''
	].join('\n');
}

export function recoveryFileName(handle: string): string {
	const safe = handle.replace(/[^A-Za-z0-9._-]/g, '-');
	return `catbird-chat-recovery-code-${safe}.txt`;
}

/** Display form of a six-digit pairing code: `123 456`. */
export function formatPairingCode(code: string): string {
	const d = code.replace(/\D/g, '');
	return d.length === 6 ? `${d.slice(0, 3)} ${d.slice(3)}` : d;
}

/** First host-looking word in a message (for "Your server (host) ..."), or null. */
export function hostFromMessage(message: string | undefined): string | null {
	if (!message) return null;
	const m = message.match(/\b((?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,})\b/i);
	return m ? m[1].toLowerCase() : null;
}
