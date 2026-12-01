/**
 * What a signed-in-only page (e.g. /settings/backup) should render.
 *
 * On a hard load the session restore runs after the page mounts, so "no user yet" is not
 * "signed out" until the first restore attempt has settled. Rendering "Sign in first" before
 * then sends signed-in people to the sign-in screen (QA, Dec 2026).
 */
export type SignedInPageGate = 'restoring' | 'signed_in' | 'signed_out' | 'restore_failed';

export interface SignedInPageGateInput {
	hasUser: boolean;
	loading: boolean;
	waitingForOAuth: boolean;
	error: string | null;
	/** True once at least one session restore attempt has finished (success or not). */
	restoreSettled: boolean;
}

export function signedInPageGate(input: SignedInPageGateInput): SignedInPageGate {
	if (input.hasUser) return 'signed_in';
	if (input.loading || input.waitingForOAuth || !input.restoreSettled) return 'restoring';
	if (input.error) return 'restore_failed';
	return 'signed_out';
}
