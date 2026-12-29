import { get, writable } from 'svelte/store';
import * as api from '#lib/wasm.ts';
import { listenForEvent, isTauri } from '#lib/wasm.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '#lib/labyrinth-ui.ts';
import {
	clearPendingQrHandoff,
	isCompletePartridgeAppHandoff,
	storePendingQrHandoff
} from '#lib/qr-handoff.ts';
import { stripDidFragment } from '#lib/did.ts';
import { clearAppBadge, DEFAULT_WINDOW_TITLE } from '#lib/notifications.ts';
import { purgeAllBlockCaches, setBlockCacheActiveDid } from '#lib/block-cache.ts';
import type { AuthState } from '#lib/tauri.ts';
import type { PartridgeAppHandoffView } from '#lib/wasm.ts';
import { profiles } from './profiles.ts';
import { conversations } from './conversations.ts';
import { messages } from './messages.ts';
import { quarantine } from './quarantine.ts';
import { connection } from './connection.ts';
import { drafts } from './drafts.ts';
import { setActiveDid as setPreferencesActiveDid } from './preferences.ts';
import { resetChatEnrollment } from './enrollment.ts';
import { inviteLinksUi } from './invite-links.ts';
import { securityAlerts } from './security-alerts.ts';

export interface AuthStore {
	user: AuthState | null;
	loading: boolean;
	error: string | null;
	waitingForOAuth: boolean;
	restoreFailed: boolean;
}

export type LoginIdentifierValidation =
	{ ok: true; identifier: string } | { ok: false; error: string };

const HANDLE_RE =
	/^[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)+$/;
const DID_PLC_RE = /^did:plc:[a-z2-7]{24}$/i;
const DID_WEB_RE = /^did:web:[a-zA-Z0-9](?:[a-zA-Z0-9.-]*[a-zA-Z0-9])?(?::[a-zA-Z0-9._%-]+)*$/;

export function validateLoginIdentifier(raw: string): LoginIdentifierValidation {
	const trimmed = raw.trim();
	if (!trimmed) {
		return { ok: false, error: 'Enter your Bluesky handle.' };
	}

	const withoutLeadingAt = trimmed.startsWith('@') ? trimmed.slice(1).trim() : trimmed;
	if (!withoutLeadingAt) {
		return { ok: false, error: 'Enter your Bluesky handle.' };
	}

	if (withoutLeadingAt.toLowerCase().startsWith('did:')) {
		const lowerPrefix = withoutLeadingAt.toLowerCase();
		if (lowerPrefix.startsWith('did:plc:')) {
			if (!DID_PLC_RE.test(withoutLeadingAt)) {
				return { ok: false, error: 'Enter a valid did:plc identifier.' };
			}
			return { ok: true, identifier: `did:plc:${withoutLeadingAt.slice(8).toLowerCase()}` };
		}
		if (lowerPrefix.startsWith('did:web:')) {
			if (!DID_WEB_RE.test(withoutLeadingAt)) {
				return { ok: false, error: 'Enter a valid did:web identifier.' };
			}
			return { ok: true, identifier: `did:web:${withoutLeadingAt.slice(8)}` };
		}
		return { ok: false, error: 'Only did:plc and did:web identifiers are supported.' };
	}

	if (/\s/.test(withoutLeadingAt)) {
		return { ok: false, error: 'Bluesky handles cannot contain spaces.' };
	}

	if (withoutLeadingAt.includes('@')) {
		return {
			ok: false,
			error: 'Use your Bluesky handle (such as alice.bsky.social), not an email address.'
		};
	}

	if (!HANDLE_RE.test(withoutLeadingAt)) {
		return {
			ok: false,
			error: 'Enter a full Bluesky handle (for example, alice.bsky.social).'
		};
	}

	return { ok: true, identifier: withoutLeadingAt.toLowerCase() };
}

/**
 * Becomes true once the first session restore attempt has finished (success, no session, or
 * error). Signed-in-only pages wait for it before deciding the visitor is signed out.
 */
export const authRestoreSettled = writable(false);

const initialState: AuthStore = {
	user: null,
	loading: false,
	error: null,
	waitingForOAuth: false,
	restoreFailed: false
};

function syncUserScope(user: AuthState | null) {
	const accountDid = stripDidFragment(user?.did) || null;
	drafts.setActiveDid(accountDid);
	setPreferencesActiveDid(accountDid);
	setBlockCacheActiveDid(accountDid);
}

/** Starts Catbird Chat enrollment in the background; sign-in never waits on it or fails because of it. */
function startChatEnrollment(user: AuthState) {
	void api.ensureChatEnrolled(user.did, user.grantedScopes ?? []);
}

function resetClientStores(purgedDid?: string | null) {
	resetChatEnrollment();
	drafts.purgeAccount(purgedDid);
	purgeAllBlockCaches();
	conversations.reset();
	messages.setAccount(undefined);
	profiles.reset();
	quarantine.reset();
	connection.reset();
	inviteLinksUi.reset();
	securityAlerts.reset();
	setPreferencesActiveDid(null);
	void clearAppBadge();
	if (typeof document !== 'undefined') {
		document.title = DEFAULT_WINDOW_TITLE;
	}
	void api.unsubscribeAllEvents().catch(() => {});
}

function createAuthStore() {
	const { subscribe, set, update } = writable<AuthStore>(initialState);

	/**
	 * Fetch the user's own Bluesky profile in the background and patch handle,
	 * displayName, and avatar only if the same DID is still signed in.
	 */
	async function fetchOwnProfile(targetDid: string) {
		const bareTargetDid = stripDidFragment(targetDid);
		if (!bareTargetDid) return;
		try {
			const results = await api.getProfiles([targetDid]);
			if (results.length === 0) return;
			const p = results[0];
			const currentDid = stripDidFragment(get({ subscribe }).user?.did);
			if (currentDid !== bareTargetDid) return;
			profiles.setProfile(p);
			update((s) => {
				if (!s.user || stripDidFragment(s.user.did) !== bareTargetDid) {
					return s;
				}
				return {
					...s,
					user: {
						...s.user,
						handle: p.handle && p.handle !== p.did ? p.handle : s.user.handle,
						displayName: p.displayName,
						avatar: p.avatar
					}
				};
			});
		} catch {
			// Non-fatal: profile fetch can fail silently
		}
	}

	let unlistenOAuth: (() => void) | null = null;
	let unlistenOAuthError: (() => void) | null = null;
	let inFlightRestore: Promise<void> | null = null;

	function cleanupOAuthListeners() {
		if (unlistenOAuth) {
			unlistenOAuth();
			unlistenOAuth = null;
		}
		if (unlistenOAuthError) {
			unlistenOAuthError();
			unlistenOAuthError = null;
		}
	}

	return {
		subscribe,
		clearError() {
			update((s) => ({ ...s, error: null, restoreFailed: false }));
		},
		async startLogin(
			identifier: string,
			options?: {
				qrHandoff?: PartridgeAppHandoffView | null;
				qrRequestedJkt?: string | null;
			}
		) {
			const validated = validateLoginIdentifier(identifier);
			if (!validated.ok) {
				await clearPendingQrHandoff();
				update((s) => ({
					...s,
					loading: false,
					waitingForOAuth: false,
					error: validated.error,
					restoreFailed: false
				}));
				return;
			}

			if (isCompletePartridgeAppHandoff(options?.qrHandoff)) {
				await storePendingQrHandoff(validated.identifier, options.qrHandoff, {
					isTauri,
					requestedJkt: options.qrRequestedJkt ?? null
				});
			} else {
				await clearPendingQrHandoff();
			}

			cleanupOAuthListeners();
			update((s) => ({
				...s,
				loading: true,
				error: null,
				waitingForOAuth: true,
				restoreFailed: false
			}));
			try {
				if (isTauri) {
					// Tauri: the desktop backend finishes the OAuth flow itself and
					// reports the signed-in account. Validate the IPC payload first.
					unlistenOAuth = await listenForEvent<unknown>('oauth-signed-in', async (rawPayload) => {
						try {
							const user = api.parseDesktopSignIn(rawPayload);
							syncUserScope(user);
							set({
								user,
								loading: false,
								error: null,
								waitingForOAuth: false,
								restoreFailed: false
							});
							startChatEnrollment(user);
							void fetchOwnProfile(user.did);
						} catch (e) {
							set({
								user: null,
								loading: false,
								error: e instanceof Error ? e.message : String(e),
								waitingForOAuth: false,
								restoreFailed: false
							});
						} finally {
							cleanupOAuthListeners();
						}
					});
					unlistenOAuthError = await listenForEvent<string>('oauth-error', (rawErr) => {
						void clearPendingQrHandoff();
						const safeMessage =
							typeof rawErr === 'string'
								? rawErr
										// eslint-disable-next-line no-control-regex
										.replace(/[\u0000-\u001f\u007f]/g, ' ')
										.trim()
										.slice(0, 256)
								: 'OAuth authentication failed';
						set({
							user: null,
							loading: false,
							error: safeMessage || 'OAuth authentication failed',
							waitingForOAuth: false,
							restoreFailed: false
						});
						cleanupOAuthListeners();
					});
				}
				// Desktop: opens the account's sign-in page in the system browser.
				// Browser: startLogin redirects to nest OAuth and navigates away.
				await api.startLogin(validated.identifier);
			} catch (e) {
				await clearPendingQrHandoff();
				cleanupOAuthListeners();
				set({
					user: null,
					loading: false,
					error: e instanceof Error ? e.message : String(e),
					waitingForOAuth: false,
					restoreFailed: false
				});
			}
		},
		async cancelLogin() {
			cleanupOAuthListeners();
			set(initialState);
			await clearPendingQrHandoff();
			await api.cancelLogin().catch(() => undefined);
		},
		async logout() {
			const prevDid = stripDidFragment(get({ subscribe }).user?.did) || null;
			await clearPendingQrHandoff();
			cleanupOAuthListeners();
			drafts.purgeAccount(prevDid);
			try {
				await api.logout();
			} finally {
				resetClientStores(prevDid);
				set(initialState);
				authRestoreSettled.set(true);
			}
		},
		async deleteAccountData(did?: string) {
			const prevDid = stripDidFragment(did ?? get({ subscribe }).user?.did) || null;
			await clearPendingQrHandoff();
			cleanupOAuthListeners();
			// D-3 fail-closed: only clear local auth/UI stores after remote + local deletion succeeds.
			await api.deleteAccountData(did);
			resetClientStores(prevDid);
			set(initialState);
			authRestoreSettled.set(true);
		},
		tryRestore(): Promise<void> {
			if (inFlightRestore) {
				return inFlightRestore;
			}
			const run = (async () => {
				update((s) => ({ ...s, loading: true, error: null, restoreFailed: false }));
				try {
					const user = await api.tryRestoreSession();
					if (user) {
						syncUserScope(user);
						set({
							user,
							loading: false,
							error: null,
							waitingForOAuth: false,
							restoreFailed: false
						});
						startChatEnrollment(user);
						void fetchOwnProfile(user.did);
					} else {
						syncUserScope(null);
						set({ ...initialState, loading: false });
					}
				} catch (e) {
					// A transient restore failure must be visible and retryable. The
					// desktop backend intentionally keeps the keychained session so a
					// retry can resume the existing encrypted transcript.
					set({
						user: null,
						loading: false,
						error: e instanceof Error ? e.message : String(e),
						waitingForOAuth: false,
						restoreFailed: true
					});
				} finally {
					authRestoreSettled.set(true);
				}
			})().finally(() => {
				if (inFlightRestore === run) {
					inFlightRestore = null;
				}
			});
			inFlightRestore = run;
			return run;
		},
		/** Re-authorize with Petrel direct OAuth to grant any missing Spaces/Labyrinth scopes. */
		async upgradeScopes(
			_scopes: readonly string[] = REQUIRED_LABYRINTH_OAUTH_SCOPES,
			returnTo = '/welcome'
		) {
			const current = get({ subscribe });
			if (!current.user?.did) {
				throw new Error('Cannot upgrade OAuth scopes without an authenticated session.');
			}
			if (
				!isTauri &&
				typeof sessionStorage !== 'undefined' &&
				returnTo.startsWith('/') &&
				!returnTo.startsWith('//')
			) {
				try {
					sessionStorage.setItem('catmos_oauth_return_to', returnTo);
				} catch {
					// Ignore storage errors
				}
			}
			// The DID always names this account; the stored handle can be stale or
			// `handle.invalid` (AppView could not verify it), which cannot be resolved.
			await this.startLogin(current.user.did);
		},
		/** Complete direct Petrel CAB OAuth redirect callback on `/auth/callback`. */
		async completeOAuthCallbackUrl(callbackUrl: string) {
			update((s) => ({ ...s, loading: true, error: null, restoreFailed: false }));
			try {
				const user = await api.completeOAuthRedirect(callbackUrl);
				syncUserScope(user);
				set({ user, loading: false, error: null, waitingForOAuth: false, restoreFailed: false });
				startChatEnrollment(user);
				void fetchOwnProfile(user.did);
				return user;
			} catch (e) {
				await clearPendingQrHandoff();
				const message = e instanceof Error ? e.message : String(e);
				set({
					user: null,
					loading: false,
					error: message,
					waitingForOAuth: false,
					restoreFailed: false
				});
				throw e;
			} finally {
				authRestoreSettled.set(true);
			}
		},
		setUser(user: AuthState) {
			syncUserScope(user);
			set({ user, loading: false, error: null, waitingForOAuth: false, restoreFailed: false });
			authRestoreSettled.set(true);
		},
		setError(error: string | null) {
			update((s) => ({
				...s,
				error,
				loading: false,
				waitingForOAuth: false,
				restoreFailed: false
			}));
		},
		setWaitingForOAuth(waiting: boolean) {
			update((s) => ({ ...s, waitingForOAuth: waiting, loading: waiting }));
		}
	};
}

export const auth = createAuthStore();
