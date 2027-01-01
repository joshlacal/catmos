import { get, writable } from 'svelte/store';
import * as api from '#lib/wasm.ts';
import { IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR, listenForEvent, isTauri } from '#lib/wasm.ts';
import { REQUIRED_LABYRINTH_OAUTH_SCOPES } from '#lib/labyrinth-ui.ts';
import {
	clearPendingQrHandoff,
	isCompletePartridgeAppHandoff,
	storePendingQrHandoff
} from '#lib/qr-handoff.ts';
import { isSameAccountDid, stripDidFragment, tryNormalizeAccountDid } from '#lib/did.ts';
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
import { workspaces } from './workspaces.ts';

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

export { IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR };

export const OAUTH_REAUTH_ACCOUNT_KEY = 'catmos_oauth_reauth_account';

interface PendingBrowserReauth {
	did: string;
	user: AuthState | null;
}

export interface StartLoginOptions {
	/**
	 * When set, runs an in-place re-authentication for the active account DID:
	 * preserves the active `user` on failure/cancellation, rejects mismatched
	 * desktop and browser OAuth payloads, and triggers `connection.retryNow()` on success.
	 */
	inPlaceReauthDid?: string;
	qrHandoff?: PartridgeAppHandoffView | null;
	qrRequestedJkt?: string | null;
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

	/**
	 * Fetch the user's own Bluesky profile in the background and patch handle,
	 * displayName, and avatar only if the same DID is still signed in.
	 */
	async function fetchOwnProfile(targetDid: string) {
		const bareTargetDid = stripDidFragment(targetDid);
		if (!bareTargetDid) return;
		try {
			const results = await runtimeGetProfiles([targetDid]);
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
	let inPlaceReauthActive = false;
	let inPlaceReauthExpectedDid: string | null = null;
	let loginAttemptId = 0;

	function sanitizeAuthSnapshot(user: AuthState | null, expectedDid: string): AuthState | null {
		if (!user || !isSameAccountDid(user.did, expectedDid)) return null;
		const snapshot: AuthState = {
			did: expectedDid,
			handle:
				typeof user.handle === 'string' && user.handle.trim() ? user.handle.trim() : expectedDid
		};
		if (typeof user.displayName === 'string') snapshot.displayName = user.displayName;
		if (typeof user.avatar === 'string') snapshot.avatar = user.avatar;
		if (Array.isArray(user.grantedScopes)) {
			snapshot.grantedScopes = user.grantedScopes.filter(
				(scope): scope is string => typeof scope === 'string'
			);
		}
		// Losing these across the redirect would turn a group session into a personal one.
		if (typeof user.approvingMemberDid === 'string') {
			snapshot.approvingMemberDid = user.approvingMemberDid;
		}
		if (typeof user.approvingMemberHandle === 'string') {
			snapshot.approvingMemberHandle = user.approvingMemberHandle;
		}
		if (typeof user.approvingMemberAuthenticated === 'boolean') {
			snapshot.approvingMemberAuthenticated = user.approvingMemberAuthenticated;
		}
		return snapshot;
	}

	function persistPendingBrowserReauth(expectedDid: string, activeUser: AuthState | null) {
		if (runtimeIsTauri || typeof sessionStorage === 'undefined') return;
		const normalizedDid = tryNormalizeAccountDid(expectedDid);
		if (!normalizedDid) {
			clearPendingBrowserReauth();
			return;
		}
		const payload: PendingBrowserReauth = {
			did: normalizedDid,
			user: sanitizeAuthSnapshot(activeUser, normalizedDid)
		};
		try {
			sessionStorage.setItem(OAUTH_REAUTH_ACCOUNT_KEY, JSON.stringify(payload));
		} catch {
			// Ignore storage errors
		}
	}

	function readPendingBrowserReauth(): PendingBrowserReauth | null {
		if (runtimeIsTauri || typeof sessionStorage === 'undefined') return null;
		try {
			const raw = sessionStorage.getItem(OAUTH_REAUTH_ACCOUNT_KEY);
			if (!raw) return null;
			const parsed = JSON.parse(raw) as Partial<PendingBrowserReauth> | null;
			if (!parsed || typeof parsed.did !== 'string') return null;
			const normalizedDid = tryNormalizeAccountDid(parsed.did);
			if (!normalizedDid) return null;
			const rawUser =
				parsed.user && typeof parsed.user === 'object' ? (parsed.user as AuthState) : null;
			return {
				did: normalizedDid,
				user: sanitizeAuthSnapshot(rawUser, normalizedDid)
			};
		} catch {
			return null;
		}
	}

	function clearPendingBrowserReauth(clearReturnTo = false) {
		if (runtimeIsTauri || typeof sessionStorage === 'undefined') return;
		try {
			sessionStorage.removeItem(OAUTH_REAUTH_ACCOUNT_KEY);
			if (clearReturnTo) {
				sessionStorage.removeItem('catmos_oauth_return_to');
			}
		} catch {
			// Ignore storage errors
		}
	}

	function syncScope(user: AuthState | null) {
		// Chat state belongs to the account that holds the MLS device: a group session's approving
		// member, or the signed-in account itself.
		const chatAccountDid = (state: AuthState | null | undefined) =>
			stripDidFragment(state?.approvingMemberDid || state?.did) || null;
		const prevDid = chatAccountDid(get({ subscribe }).user);
		const accountDid = chatAccountDid(user);
		if (prevDid && (!accountDid || !isSameAccountDid(prevDid, accountDid))) {
			conversations.reset();
			securityAlerts.reset();
			void clearAppBadge();
			if (typeof document !== 'undefined') {
				document.title = DEFAULT_WINDOW_TITLE;
			}
		}
		runtimeDrafts.setActiveDid(accountDid);
		setPreferencesActiveDid(accountDid);
		setBlockCacheActiveDid(accountDid);
		workspaces.setAccount(user);
	}

	function enrollChat(user: AuthState) {
		// Spec §9.2: a group account never enrolls in MLS; its approving member does.
		if (user.approvingMemberDid) {
			if (user.approvingMemberAuthenticated === false) return;
			void runtimeEnsureChatEnrolled(user.approvingMemberDid, user.grantedScopes ?? []);
			return;
		}
		void runtimeEnsureChatEnrolled(user.did, user.grantedScopes ?? []);
	}

	function resetStores(purgedDid?: string | null) {
		resetChatEnrollment();
		runtimeDrafts.purgeAccount(purgedDid);
		purgeAllBlockCaches();
		conversations.reset();
		messages.setAccount(undefined);
		profiles.reset();
		quarantine.reset();
		runtimeConnection.reset();
		inviteLinksUi.reset();
		securityAlerts.reset();
		workspaces.reset();
		setPreferencesActiveDid(null);
		void clearAppBadge();
		if (typeof document !== 'undefined') {
			document.title = DEFAULT_WINDOW_TITLE;
		}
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
		inPlaceReauthExpectedDid = null;
	}

	return {
		subscribe,
		clearError() {
			update((s) => ({ ...s, error: null, restoreFailed: false }));
		},
		async startLogin(identifier: string, options?: StartLoginOptions) {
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

			const expectedDid = options?.inPlaceReauthDid
				? tryNormalizeAccountDid(options.inPlaceReauthDid) || null
				: null;
			const preserveUser = Boolean(expectedDid);
			const attemptId = ++loginAttemptId;

			cleanupOAuthListeners();
			inPlaceReauthActive = preserveUser;
			inPlaceReauthExpectedDid = expectedDid;
			if (expectedDid) {
				persistPendingBrowserReauth(expectedDid, get({ subscribe }).user);
			} else {
				clearPendingBrowserReauth();
			}
			update((s) => ({
				...s,
				loading: true,
				error: null,
				waitingForOAuth: true,
				restoreFailed: false
			}));
			try {
				if (isCompletePartridgeAppHandoff(options?.qrHandoff)) {
					await storePendingQrHandoff(validated.identifier, options.qrHandoff, {
						isTauri: runtimeIsTauri,
						requestedJkt: options.qrRequestedJkt ?? null
					});
				} else {
					await clearPendingQrHandoff();
				}
				if (attemptId !== loginAttemptId) {
					return;
				}
				if (runtimeIsTauri) {
					// Tauri: the desktop backend finishes the OAuth flow itself and
					// reports the signed-in account. Validate the IPC payload first.
					const stopSignedIn = await runtimeListenForEvent<unknown>(
						'oauth-signed-in',
						async (rawPayload) => {
							if (attemptId !== loginAttemptId) return;
							try {
								const user = runtimeParseDesktopSignIn(rawPayload);
								if (expectedDid && !isSameAccountDid(user.did, expectedDid)) {
									throw new Error(IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
								}
								syncScope(user);
								set({
									user,
									loading: false,
									error: null,
									waitingForOAuth: false,
									restoreFailed: false
								});
								enrollChat(user);
								void fetchOwnProfile(user.did);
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
					if (attemptId !== loginAttemptId) {
						stopSignedIn();
						return;
					}
					unlistenOAuth = stopSignedIn;
					const stopError = await runtimeListenForEvent<string>('oauth-error', (rawErr) => {
						if (attemptId !== loginAttemptId) return;
						void clearPendingQrHandoff();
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
					if (attemptId !== loginAttemptId) {
						stopError();
						return;
					}
					unlistenOAuthError = stopError;
				}
				// Desktop: opens the account's sign-in page in the system browser.
				// Browser: startLogin redirects to nest OAuth and navigates away.
				await runtimeStartLogin(validated.identifier);
			} catch (e) {
				if (attemptId !== loginAttemptId) return;
				await clearPendingQrHandoff();
				cleanupOAuthListeners();
				clearPendingBrowserReauth(preserveUser);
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
			const pendingReauth = readPendingBrowserReauth();
			const preserveUser = inPlaceReauthActive || Boolean(pendingReauth);
			loginAttemptId += 1;
			cleanupOAuthListeners();
			clearPendingBrowserReauth(preserveUser);
			if (preserveUser) {
				update((s) => ({
					...s,
					user: s.user ?? pendingReauth?.user ?? null,
					loading: false,
					waitingForOAuth: false,
					restoreFailed: false
				}));
			} else {
				set(initialState);
			}
			await clearPendingQrHandoff();
			await runtimeCancelLogin().catch(() => undefined);
		},
		async logout() {
			const prevDid = stripDidFragment(get({ subscribe }).user?.did) || null;
			loginAttemptId += 1;
			await clearPendingQrHandoff();
			cleanupOAuthListeners();
			clearPendingBrowserReauth(true);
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
			loginAttemptId += 1;
			await clearPendingQrHandoff();
			cleanupOAuthListeners();
			clearPendingBrowserReauth(true);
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
						syncScope(user);
						set({
							user,
							loading: false,
							error: null,
							waitingForOAuth: false,
							restoreFailed: false
						});
						enrollChat(user);
						void fetchOwnProfile(user.did);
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
			const currentUser = get({ subscribe }).user;
			const pendingReauth = readPendingBrowserReauth();
			const expectedDid = inPlaceReauthExpectedDid ?? pendingReauth?.did ?? null;
			const preservedUser = expectedDid
				? currentUser && isSameAccountDid(currentUser.did, expectedDid)
					? currentUser
					: (pendingReauth?.user ?? { did: expectedDid, handle: expectedDid })
				: null;

			update((s) => ({ ...s, loading: true, error: null, restoreFailed: false }));
			try {
				const user = expectedDid
					? await runtimeCompleteOAuthRedirect(callbackUrl, { expectedDid })
					: await runtimeCompleteOAuthRedirect(callbackUrl);
				if (expectedDid && !isSameAccountDid(user.did, expectedDid)) {
					throw new Error(IN_PLACE_REAUTH_ACCOUNT_MISMATCH_ERROR);
				}
				syncScope(user);
				set({ user, loading: false, error: null, waitingForOAuth: false, restoreFailed: false });
				enrollChat(user);
				void fetchOwnProfile(user.did);
				if (expectedDid) {
					runtimeConnection.retryNow();
				}
				return user;
			} catch (e) {
				await clearPendingQrHandoff();
				const message = e instanceof Error ? e.message : String(e);
				update((s) => ({
					user: preservedUser ?? (expectedDid ? s.user : null),
					loading: false,
					error: message,
					waitingForOAuth: false,
					restoreFailed: false
				}));
				throw e;
			} finally {
				cleanupOAuthListeners();
				clearPendingBrowserReauth();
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
