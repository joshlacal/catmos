import { get, writable } from 'svelte/store';
import * as api from '#lib/wasm.ts';
import { listenForEvent, isTauri } from '#lib/wasm.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '#lib/labyrinth-ui.ts';
import { isSameAccountDid, stripDidFragment, tryNormalizeAccountDid } from '#lib/did.ts';
import type { AuthState } from '#lib/tauri.ts';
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

export interface StartLoginOptions {
	/**
	 * When set, runs an in-place re-authentication for the active account DID:
	 * preserves the active `user` on failure/cancellation, rejects mismatched
	 * desktop OAuth payloads, and triggers `connection.retryNow()` on success.
	 */
	inPlaceReauthDid?: string;
}

export interface AuthStoreDependencies {
	isTauri?: boolean;
	listenForEvent?: typeof listenForEvent;
	startLogin?: typeof api.startLogin;
	cancelLogin?: typeof api.cancelLogin;
	parseDesktopSignIn?: typeof api.parseDesktopSignIn;
	getProfiles?: typeof api.getProfiles;
	ensureChatEnrolled?: typeof api.ensureChatEnrolled;
	logout?: typeof api.logout;
	deleteAccountData?: typeof api.deleteAccountData;
	tryRestoreSession?: typeof api.tryRestoreSession;
	completeOAuthRedirect?: typeof api.completeOAuthRedirect;
	unsubscribeAllEvents?: typeof api.unsubscribeAllEvents;
	drafts?: typeof drafts;
	connection?: typeof connection;
}

export function createAuthStore(deps: AuthStoreDependencies = {}) {
	const { subscribe, set, update } = writable<AuthStore>(initialState);
	const runtimeIsTauri = deps.isTauri ?? isTauri;
	const runtimeListenForEvent = deps.listenForEvent ?? listenForEvent;
	const runtimeStartLogin = deps.startLogin ?? api.startLogin;
	const runtimeCancelLogin = deps.cancelLogin ?? api.cancelLogin;
	const runtimeParseDesktopSignIn = deps.parseDesktopSignIn ?? api.parseDesktopSignIn;
	const runtimeGetProfiles = deps.getProfiles ?? api.getProfiles;
	const runtimeEnsureChatEnrolled = deps.ensureChatEnrolled ?? api.ensureChatEnrolled;
	const runtimeLogout = deps.logout ?? api.logout;
	const runtimeDeleteAccountData = deps.deleteAccountData ?? api.deleteAccountData;
	const runtimeTryRestoreSession = deps.tryRestoreSession ?? api.tryRestoreSession;
	const runtimeCompleteOAuthRedirect = deps.completeOAuthRedirect ?? api.completeOAuthRedirect;
	const runtimeUnsubscribeAllEvents = deps.unsubscribeAllEvents ?? api.unsubscribeAllEvents;
	const runtimeDrafts = deps.drafts ?? drafts;
	const runtimeConnection = deps.connection ?? connection;

	let unlistenOAuth: (() => void) | null = null;
	let unlistenOAuthError: (() => void) | null = null;
	let inFlightRestore: Promise<void> | null = null;
	let inPlaceReauthActive = false;

	function syncScope(user: AuthState | null) {
		const accountDid = stripDidFragment(user?.did) || null;
		runtimeDrafts.setActiveDid(accountDid);
		setPreferencesActiveDid(accountDid);
	}

	function enrollChat(user: AuthState) {
		void runtimeEnsureChatEnrolled(user.did, user.grantedScopes ?? []);
	}

	async function loadOwnProfile(user: AuthState) {
		try {
			const results = await runtimeGetProfiles([user.did]);
			if (results.length > 0) {
				const p = results[0];
				if (p.handle && p.handle !== p.did) user.handle = p.handle;
				user.displayName = p.displayName;
				user.avatar = p.avatar;
				profiles.setProfile(p);
			}
		} catch {
			// Non-fatal: profile fetch can fail silently
		}
	}

	function resetStores(purgedDid?: string | null) {
		resetChatEnrollment();
		runtimeDrafts.purgeAccount(purgedDid);
		conversations.reset();
		messages.setAccount(undefined);
		profiles.reset();
		quarantine.reset();
		runtimeConnection.reset();
		inviteLinksUi.reset();
		securityAlerts.reset();
		setPreferencesActiveDid(null);
		void runtimeUnsubscribeAllEvents().catch(() => {});
	}

	function cleanupOAuthListeners() {
		if (unlistenOAuth) {
			unlistenOAuth();
			unlistenOAuth = null;
		}
		if (unlistenOAuthError) {
			unlistenOAuthError();
			unlistenOAuthError = null;
		}
		inPlaceReauthActive = false;
	}

	return {
		subscribe,
		clearError() {
			update((s) => ({ ...s, error: null, restoreFailed: false }));
		},
		async startLogin(identifier: string, options?: StartLoginOptions) {
			const validated = validateLoginIdentifier(identifier);
			if (!validated.ok) {
				update((s) => ({
					...s,
					loading: false,
					waitingForOAuth: false,
					error: validated.error,
					restoreFailed: false
				}));
				return;
			}

			const expectedDid = options?.inPlaceReauthDid
				? tryNormalizeAccountDid(options.inPlaceReauthDid) || null
				: null;
			const preserveUser = Boolean(expectedDid);

			cleanupOAuthListeners();
			inPlaceReauthActive = preserveUser;
			update((s) => ({
				...s,
				loading: true,
				error: null,
				waitingForOAuth: true,
				restoreFailed: false
			}));
			try {
				if (runtimeIsTauri) {
					// Tauri: the desktop backend finishes the OAuth flow itself and
					// reports the signed-in account. Validate the IPC payload first.
					unlistenOAuth = await runtimeListenForEvent<unknown>(
						'oauth-signed-in',
						async (rawPayload) => {
							try {
								const user = runtimeParseDesktopSignIn(rawPayload);
								if (expectedDid && !isSameAccountDid(user.did, expectedDid)) {
									throw new Error(
										'Signed in with a different Bluesky account. Sign in with the same account to resume, or sign out in Settings to switch accounts.'
									);
								}
								await loadOwnProfile(user);
								syncScope(user);
								set({
									user,
									loading: false,
									error: null,
									waitingForOAuth: false,
									restoreFailed: false
								});
								enrollChat(user);
								if (preserveUser) {
									runtimeConnection.retryNow();
								}
							} catch (e) {
								const message = e instanceof Error ? e.message : String(e);
								update((s) => ({
									user: preserveUser ? s.user : null,
									loading: false,
									error: message,
									waitingForOAuth: false,
									restoreFailed: false
								}));
							} finally {
								cleanupOAuthListeners();
							}
						}
					);
					unlistenOAuthError = await runtimeListenForEvent<string>('oauth-error', (rawErr) => {
						const safeMessage =
							typeof rawErr === 'string'
								? rawErr
										// eslint-disable-next-line no-control-regex
										.replace(/[\u0000-\u001f\u007f]/g, ' ')
										.trim()
										.slice(0, 256)
								: 'OAuth authentication failed';
						update((s) => ({
							user: preserveUser ? s.user : null,
							loading: false,
							error: safeMessage || 'OAuth authentication failed',
							waitingForOAuth: false,
							restoreFailed: false
						}));
						cleanupOAuthListeners();
					});
				}
				// Desktop: opens the account's sign-in page in the system browser.
				// Browser: startLogin redirects to nest OAuth and navigates away.
				await runtimeStartLogin(validated.identifier);
			} catch (e) {
				cleanupOAuthListeners();
				const message = e instanceof Error ? e.message : String(e);
				update((s) => ({
					user: preserveUser ? s.user : null,
					loading: false,
					error: message,
					waitingForOAuth: false,
					restoreFailed: false
				}));
			}
		},
		async cancelLogin() {
			const preserveUser = inPlaceReauthActive;
			cleanupOAuthListeners();
			if (preserveUser) {
				update((s) => ({
					...s,
					loading: false,
					waitingForOAuth: false,
					restoreFailed: false
				}));
			} else {
				set(initialState);
			}
			await runtimeCancelLogin().catch(() => undefined);
		},
		async logout() {
			const prevDid = stripDidFragment(get({ subscribe }).user?.did) || null;
			cleanupOAuthListeners();
			runtimeDrafts.purgeAccount(prevDid);
			try {
				await runtimeLogout();
			} finally {
				resetStores(prevDid);
				set(initialState);
				authRestoreSettled.set(true);
			}
		},
		async deleteAccountData(did?: string) {
			const prevDid = stripDidFragment(did ?? get({ subscribe }).user?.did) || null;
			cleanupOAuthListeners();
			// D-3 fail-closed: only clear local auth/UI stores after remote + local deletion succeeds.
			await runtimeDeleteAccountData(did);
			resetStores(prevDid);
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
					const user = await runtimeTryRestoreSession();
					if (user) {
						await loadOwnProfile(user);
						syncScope(user);
						set({
							user,
							loading: false,
							error: null,
							waitingForOAuth: false,
							restoreFailed: false
						});
						enrollChat(user);
					} else {
						syncScope(null);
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
		/** Re-authenticate the active account in place without retiring the device or wiping local data. */
		async reauthenticate(returnTo = '/') {
			const current = get({ subscribe });
			if (!current.user?.did) {
				throw new Error('Cannot re-authenticate without an authenticated session.');
			}
			await runtimeDrafts.flushPending();
			if (
				!runtimeIsTauri &&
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
			await this.startLogin(current.user.did, { inPlaceReauthDid: current.user.did });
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
				!runtimeIsTauri &&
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
				const user = await runtimeCompleteOAuthRedirect(callbackUrl);
				await loadOwnProfile(user);
				syncScope(user);
				set({ user, loading: false, error: null, waitingForOAuth: false, restoreFailed: false });
				enrollChat(user);
				return user;
			} catch (e) {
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
			syncScope(user);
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
