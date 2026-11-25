import { writable } from 'svelte/store';
import * as api from '$lib/wasm';
import { listenForEvent, isTauri, type AuthState } from '$lib/wasm';
import { profiles } from './profiles';
import { setAuthoritativeActiveDid, reset as resetCursors } from './cursors';
import { conversations } from './conversations';
import { messages } from './messages';
import { quarantine } from './quarantine';
import { connection } from './connection';
import { drafts } from './drafts';
import { setActiveDid as setPreferencesActiveDid } from './preferences';

export interface AuthStore {
	user: AuthState | null;
	loading: boolean;
	error: string | null;
	waitingForOAuth: boolean;
}

export type LoginIdentifierValidation =
	| { ok: true; identifier: string }
	| { ok: false; error: string };

const HANDLE_LABEL_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i;
const HANDLE_TLD_RE = /^[a-z][a-z0-9-]{0,62}$/i;
const DID_PLC_RE = /^did:plc:[a-zA-Z0-9]+$/;
const DID_WEB_RE = /^did:web:[a-zA-Z0-9.-]+(?::[a-zA-Z0-9._:%-]+)*$/;

/**
 * Validate and normalize an ATProto login identifier.
 * Server accepts ONLY a valid Handle (`alice.bsky.social`) or DID (`did:plc:...`, `did:web:...`).
 * Strips a single leading `@`, trims whitespace, and rejects email addresses.
 */
export function validateLoginIdentifier(raw: string): LoginIdentifierValidation {
	const trimmed = raw.trim();
	if (!trimmed) {
		return { ok: false, error: 'Enter your Bluesky handle or DID.' };
	}

	const normalized = trimmed.startsWith('@') ? trimmed.slice(1).trim() : trimmed;
	if (!normalized) {
		return { ok: false, error: 'Enter your Bluesky handle or DID.' };
	}

	if (/\s/.test(normalized)) {
		return { ok: false, error: 'Handles and DIDs cannot contain spaces.' };
	}

	if (normalized.includes('@')) {
		return {
			ok: false,
			error: 'Use your Bluesky handle (like alice.bsky.social) or DID, not an email address.'
		};
	}

	if (normalized.startsWith('did:')) {
		if (DID_PLC_RE.test(normalized) || DID_WEB_RE.test(normalized)) {
			// Preserve exact DID casing
			return { ok: true, identifier: normalized };
		}
		return {
			ok: false,
			error: 'Enter a valid did:plc or did:web identifier.'
		};
	}

	if (normalized.length > 253) {
		return { ok: false, error: 'Handle is too long.' };
	}

	const labels = normalized.split('.');
	if (labels.length < 2) {
		return {
			ok: false,
			error: 'Enter a full Bluesky handle (for example, alice.bsky.social) or DID.'
		};
	}

	const tld = labels[labels.length - 1];
	if (!HANDLE_TLD_RE.test(tld) || !labels.every((label) => HANDLE_LABEL_RE.test(label))) {
		return {
			ok: false,
			error: 'Enter a valid Bluesky handle (for example, alice.bsky.social) or DID.'
		};
	}

	return { ok: true, identifier: normalized.toLowerCase() };
}

const initialState: AuthStore = {
	user: null,
	loading: false,
	error: null,
	waitingForOAuth: false
};

/** Fetch the user's own Bluesky profile and populate displayName/avatar. */
async function fetchOwnProfile(user: AuthState) {
	try {
		const results = await api.getProfiles([user.did]);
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

function createAuthStore() {
	const { subscribe, set: rawSet, update: rawUpdate } = writable<AuthStore>(initialState);

	let currentUser: AuthState | null = null;
	let unlistenOAuthCallback: (() => void) | null = null;
	let unlistenOAuthError: (() => void) | null = null;

	function syncUserDependents(user: AuthState | null) {
		currentUser = user;
		drafts.setActiveDid(user?.did ?? null);
		setPreferencesActiveDid(user?.did ?? null);
	}

	function set(next: AuthStore) {
		syncUserDependents(next.user);
		rawSet(next);
	}

	function update(fn: (s: AuthStore) => AuthStore) {
		rawUpdate((prev) => {
			const next = fn(prev);
			syncUserDependents(next.user);
			return next;
		});
	}

	function cleanupOAuthListeners() {
		if (unlistenOAuthCallback) {
			unlistenOAuthCallback();
			unlistenOAuthCallback = null;
		}
		if (unlistenOAuthError) {
			unlistenOAuthError();
			unlistenOAuthError = null;
		}
	}

	function resetSessionState() {
		const outgoingDid = currentUser?.did ?? null;
		cleanupOAuthListeners();
		api.unsubscribeAllEvents().catch(() => {});
		conversations.reset();
		messages.reset();
		profiles.reset();
		quarantine.reset();
		connection.reset();
		drafts.reset();
		resetCursors(outgoingDid);
		set(initialState);
	}

	// Wire current user identity provider into messages store for optimistic senderDid
	messages.setCurrentUserProvider(() => currentUser);

	return {
		subscribe,

		async startLogin(identifier: string) {
			const validation = validateLoginIdentifier(identifier);
			if (!validation.ok) {
				set({ user: null, loading: false, error: validation.error, waitingForOAuth: false });
				return;
			}

			cleanupOAuthListeners();
			update((s) => ({ ...s, loading: true, error: null, waitingForOAuth: true }));

			try {
				if (isTauri) {
					unlistenOAuthCallback = await listenForEvent<string>(
						'oauth-callback',
						async (sessionId) => {
							cleanupOAuthListeners();
							try {
								const user = await api.completeLogin(sessionId);
								setAuthoritativeActiveDid(user.did);
								await fetchOwnProfile(user);
								set({ user, loading: false, error: null, waitingForOAuth: false });
							} catch (e) {
								const message = e instanceof Error ? e.message : String(e);
								set({ user: null, loading: false, error: message, waitingForOAuth: false });
							}
						}
					);
					unlistenOAuthError = await listenForEvent<string>('oauth-error', (errMsg) => {
						cleanupOAuthListeners();
						const message =
							typeof errMsg === 'string' && errMsg.trim()
								? errMsg.trim()
								: 'Sign in did not complete. Try again.';
						set({ user: null, loading: false, error: message, waitingForOAuth: false });
					});
				}
				// Browser: startLogin redirects to Nest OAuth.
				await api.startLogin(validation.identifier);
			} catch (e) {
				cleanupOAuthListeners();
				const message = e instanceof Error ? e.message : String(e);
				set({ user: null, loading: false, error: message, waitingForOAuth: false });
			}
		},

		cancelLogin() {
			cleanupOAuthListeners();
			set(initialState);
		},

		/** Clear all in-memory stores, listeners, cursors, and drafts for the active session. */
		resetSession() {
			resetSessionState();
		},

		async logout() {
			cleanupOAuthListeners();
			try {
				await api.logout();
			} finally {
				resetSessionState();
			}
		},

		async tryRestore(): Promise<AuthState | null> {
			update((s) => ({ ...s, loading: true, error: null }));
			try {
				const user = await api.tryRestoreSession();
				if (user) {
					setAuthoritativeActiveDid(user.did);
					await fetchOwnProfile(user);
					set({ user, loading: false, error: null, waitingForOAuth: false });
					return user;
				}
				set({ ...initialState, loading: false });
				return null;
			} catch (e) {
				const message = e instanceof Error ? e.message : String(e);
				set({ user: null, loading: false, error: message, waitingForOAuth: false });
				throw e;
			}
		},

		/**
		 * Called from `/auth/callback` after browser OAuth completes.
		 * Propagates errors to the caller so the callback page can surface them
		 * instead of silently navigating away.
		 */
		async completeOAuthCallback(sessionId: string): Promise<AuthState> {
			update((s) => ({ ...s, loading: true, error: null }));
			try {
				const user = await api.completeLogin(sessionId);
				setAuthoritativeActiveDid(user.did);
				await fetchOwnProfile(user);
				set({ user, loading: false, error: null, waitingForOAuth: false });
				return user;
			} catch (e) {
				const message = e instanceof Error ? e.message : String(e);
				set({ user: null, loading: false, error: message, waitingForOAuth: false });
				throw e instanceof Error ? e : new Error(message);
			}
		},

		setUser(user: AuthState) {
			setAuthoritativeActiveDid(user.did);
			set({ user, loading: false, error: null, waitingForOAuth: false });
		},

		clearError() {
			update((s) => ({ ...s, error: null }));
		}
	};
}

export const auth = createAuthStore();

/** Convenience named export to reset all session stores cleanly. */
export function resetSession(): void {
	auth.resetSession();
}
