//! Authentication state store, identifier validation, and OAuth/CAB flows.

use catmos_desktop_core::{AuthResponse, DesktopEvent};
use gpui::{App, Context, Entity};
use url::Url;

use super::AppStores;
use super::enrollment::ensure_chat_enrolled;
use super::ui::{AppRoute, ToastKind};
use super::workspaces::GroupSessionChatState;
use crate::runtime;

/// Validates a user-entered Bluesky handle, `did:plc`, `did:web`, or `https://` PDS URL.
///
/// Mirrors `validateLoginIdentifier` from `catmos/src/lib/stores/auth.ts` while also
/// accepting explicit `https://` PDS URLs supported by `DesktopAuth::begin_login`.
pub fn validate_login_identifier(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter your Bluesky handle, DID, or PDS URL.".to_string());
    }

    let without_at = trimmed.strip_prefix('@').map(str::trim).unwrap_or(trimmed);
    if without_at.is_empty() {
        return Err("Enter your Bluesky handle, DID, or PDS URL.".to_string());
    }

    if without_at.chars().any(char::is_whitespace) {
        return Err("Handles, DIDs, and PDS URLs cannot contain spaces.".to_string());
    }

    if without_at.to_ascii_lowercase().starts_with("https://")
        || without_at.to_ascii_lowercase().starts_with("http://")
    {
        let parsed = Url::parse(without_at)
            .map_err(|_| "Enter a valid https:// PDS server URL.".to_string())?;
        if parsed.scheme() != "https" {
            return Err("PDS server URLs must use https://.".to_string());
        }
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err("Enter a valid https:// PDS server URL.".to_string());
        }
        return Ok(parsed.as_str().trim_end_matches('/').to_string());
    }

    if without_at.contains('@') {
        return Err(
            "Use your Bluesky handle (such as alice.bsky.social) or DID, not an email address."
                .to_string(),
        );
    }

    let lower = without_at.to_ascii_lowercase();
    if lower.starts_with("did:") {
        if let Some(rest) = lower.strip_prefix("did:plc:") {
            let valid_plc = rest.len() == 24
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b));
            if !valid_plc {
                return Err("Enter a valid did:plc identifier.".to_string());
            }
            return Ok(format!("did:plc:{rest}"));
        }
        if let Some(rest) = without_at
            .get(8..)
            .filter(|_| lower.starts_with("did:web:"))
        {
            if is_valid_did_web_suffix(rest) {
                return Ok(format!("did:web:{rest}"));
            }
            return Err("Enter a valid did:web identifier.".to_string());
        }
        return Err("Only did:plc and did:web identifiers are supported.".to_string());
    }

    if !is_valid_handle(without_at) {
        return Err(
            "Enter a full Bluesky handle (for example, alice.bsky.social), DID, or https:// PDS URL."
                .to_string(),
        );
    }

    Ok(lower)
}

fn is_valid_handle(value: &str) -> bool {
    let labels: Vec<&str> = value.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|label| {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

fn is_valid_did_web_suffix(rest: &str) -> bool {
    if rest.is_empty() {
        return false;
    }
    let mut segments = rest.split(':');
    let Some(host) = segments.next() else {
        return false;
    };
    if host.is_empty()
        || !host.as_bytes()[0].is_ascii_alphanumeric()
        || !host.as_bytes()[host.len() - 1].is_ascii_alphanumeric()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return false;
    }
    segments.all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'-'))
    })
}

/// Sanitizes an error message coming back from an OAuth callback / backend event.
pub fn sanitize_oauth_error(raw: &str) -> String {
    let stripped = strip_recovery_prefix(raw);
    let cleaned: String = stripped
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "OAuth authentication failed.".to_string()
    } else {
        trimmed.chars().take(256).collect()
    }
}

/// Removes the machine-readable `catmos-recovery:<category>:` prefix for user-facing banners.
pub fn strip_recovery_prefix(raw: &str) -> &str {
    if let Some(rest) = raw.strip_prefix("catmos-recovery:")
        && let Some((_, message)) = rest.split_once(':')
    {
        return message.trim();
    }
    raw.trim()
}

/// Reactive GPUI entity holding current authentication and OAuth sign-in state.
#[derive(Debug, Default)]
pub struct AuthStore {
    pub user: Option<AuthResponse>,
    pub loading: bool,
    pub restoring: bool,
    pub waiting_for_oauth: bool,
    pub error: Option<String>,
}

impl AuthStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_authenticated(&self) -> bool {
        self.user.is_some()
    }

    pub fn current_did(&self) -> Option<&str> {
        self.user.as_ref().map(|u| u.did.as_str())
    }

    pub fn display_name(&self) -> String {
        match self.user.as_ref() {
            Some(user) => user
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    if !user.handle.trim().is_empty() {
                        user.handle.clone()
                    } else {
                        user.did.clone()
                    }
                }),
            None => "there".to_string(),
        }
    }

    pub fn set_restoring(&mut self, restoring: bool, cx: &mut Context<Self>) {
        self.restoring = restoring;
        self.loading = restoring;
        if restoring {
            self.error = None;
        }
        cx.notify();
    }

    pub fn set_waiting_for_oauth(&mut self, waiting: bool, cx: &mut Context<Self>) {
        self.waiting_for_oauth = waiting;
        self.loading = waiting;
        if waiting {
            self.error = None;
        }
        cx.notify();
    }

    pub fn set_user(&mut self, user: AuthResponse, cx: &mut Context<Self>) {
        self.user = Some(user);
        self.loading = false;
        self.restoring = false;
        self.waiting_for_oauth = false;
        self.error = None;
        cx.notify();
    }

    pub fn update_own_profile(
        &mut self,
        handle: Option<String>,
        display_name: Option<String>,
        avatar: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(user) = self.user.as_mut() {
            if let Some(h) = handle.filter(|h| !h.is_empty() && h != &user.did) {
                user.handle = h;
            }
            if display_name.is_some() {
                user.display_name = display_name;
            }
            if avatar.is_some() {
                user.avatar = avatar;
            }
            cx.notify();
        }
    }

    pub fn set_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(sanitize_oauth_error(&error.into()));
        self.loading = false;
        self.restoring = false;
        self.waiting_for_oauth = false;
        cx.notify();
    }

    pub fn clear_error(&mut self, cx: &mut Context<Self>) {
        if self.error.take().is_some() {
            cx.notify();
        }
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.user = None;
        self.loading = false;
        self.restoring = false;
        self.waiting_for_oauth = false;
        self.error = None;
        cx.notify();
    }
}

/// Applies an authenticated session to all app stores and triggers background
/// profile hydration + Labyrinth enrollment.
pub fn handle_authenticated_user(user: AuthResponse, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let did = user.did.clone();
    let scopes = user.granted_scopes.clone();
    let approving_member_did = user.approving_member_did.clone();

    stores.auth.update(cx, |auth, cx| auth.set_user(user, cx));
    stores
        .prefs
        .update(cx, |prefs, cx| prefs.set_active_did(Some(did.clone()), cx));

    // Group-session non-enrollment guard (`Spec §9.2`, Addendum §4.2):
    // When `Session.member != nil` ("Acting as @group via @member"), NEVER enroll the
    // group DID or run `ensure_chat_enrolled` under the group OAuth token.
    // 1. Preserve `@group` selection in the Workspace Rail and keep Chat closed while checking.
    // 2. Await `prepare_group_member_session` (which records `session_member_did` first and
    //    verifies whether `@member` has a stored personal OAuth session on this device).
    // 3. Only if `@member` IS signed in on this device: enroll/open encrypted chat under `@member`.
    //    Otherwise: keep Chat closed and surface a clear sign-in prompt naming `@member`.
    if let Some(member_did) = approving_member_did {
        stores.workspaces.update(cx, |ws, cx| {
            ws.set_active_group_session(Some((did.clone(), member_did.clone())), cx);
            ws.set_group_session_chat_state(GroupSessionChatState::CheckingMemberSession, cx);
        });
        stores.enrollment.update(cx, |e, cx| e.reset(cx));
        stores.ui.update(cx, |ui, cx| {
            ui.set_route(AppRoute::Workspace, cx);
        });

        let engine = stores.engine.clone();
        let group_did_for_task = did.clone();
        let member_did_for_task = member_did.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .prepare_group_member_session(group_did_for_task, member_did_for_task)
                .await
        });

        let auth_entity = stores.auth.clone();
        let workspaces_entity = stores.workspaces.clone();
        let prefs_entity = stores.prefs.clone();
        let ui_entity = stores.ui.clone();
        let group_did_check = did;
        cx.spawn(async move |cx| {
            let outcome = task.await;
            cx.update(|cx| {
                if auth_entity.read(cx).current_did() != Some(group_did_check.as_str()) {
                    return;
                }
                match outcome {
                    Ok(Ok(Some(member_auth))) => {
                        // The UI displays the group. Mentions target its approving member.
                        AppStores::global(cx)
                            .profiles
                            .clone()
                            .update(cx, |profiles, cx| {
                                profiles.upsert(
                                    catmos_desktop_core::ProfileView {
                                        did: member_auth.did.clone(),
                                        handle: member_auth.handle,
                                        display_name: member_auth.display_name,
                                        avatar: member_auth.avatar,
                                    },
                                    cx,
                                );
                            });
                        workspaces_entity.update(cx, |ws, cx| {
                            ws.set_group_session_chat_state(GroupSessionChatState::Ready, cx);
                        });
                        let welcome_done =
                            prefs_entity.read(cx).is_welcome_completed(&member_auth.did);
                        ui_entity.update(cx, |ui, cx| {
                            ui.set_route(
                                if welcome_done {
                                    AppRoute::Workspace
                                } else {
                                    AppRoute::Welcome
                                },
                                cx,
                            );
                        });
                        ensure_chat_enrolled(member_auth.did, member_auth.granted_scopes, cx);
                    }
                    Ok(Ok(None)) => {
                        workspaces_entity.update(cx, |ws, cx| {
                            ws.set_active_group_session(
                                Some((group_did_check.clone(), member_did.clone())),
                                cx,
                            );
                            ws.set_group_session_chat_state(
                                GroupSessionChatState::MemberSignInRequired,
                                cx,
                            );
                        });
                        ui_entity.update(cx, |ui, cx| {
                            ui.set_route(AppRoute::Workspace, cx);
                            ui.push_toast(
                                format!(
                                    "Sign in as {member_did} to open encrypted chat for this group."
                                ),
                                ToastKind::Info,
                                cx,
                            );
                        });
                    }
                    Ok(Err(err)) => {
                        workspaces_entity.update(cx, |ws, cx| {
                            ws.set_group_session_chat_state(
                                GroupSessionChatState::MemberSignInRequired,
                                cx,
                            );
                        });
                        ui_entity.update(cx, |ui, cx| {
                            ui.push_toast(
                                format!("Encrypted chat paused until {member_did} signs in: {err}"),
                                ToastKind::Warning,
                                cx,
                            );
                        });
                    }
                    Err(_) => {}
                }
            });
        })
        .detach();
        return;
    }

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_active_group_session(None, cx);
    });

    let welcome_done = stores.prefs.read(cx).is_welcome_completed(&did);
    stores.ui.update(cx, |ui, cx| {
        ui.set_route(
            if welcome_done {
                AppRoute::Workspace
            } else {
                AppRoute::Welcome
            },
            cx,
        );
    });

    // Hydrate own profile in the background without blocking sign-in.
    let engine = stores.engine.clone();
    let auth_entity = stores.auth.clone();
    let profiles_entity = stores.profiles.clone();
    let did_for_profile = did.clone();
    let task = runtime::spawn(cx, async move {
        engine.get_profiles(vec![did_for_profile]).await
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(profiles)) = task.await
            && let Some(profile) = profiles.into_iter().next()
        {
            cx.update(|cx| {
                let handle = Some(profile.handle.clone());
                let display_name = profile.display_name.clone();
                let avatar = profile.avatar.clone();
                profiles_entity.update(cx, |store, cx| store.upsert(profile, cx));
                auth_entity.update(cx, |auth, cx| {
                    auth.update_own_profile(handle, display_name, avatar, cx)
                });
            });
        }
    })
    .detach();

    ensure_chat_enrolled(did, scopes, cx);
}

/// Handles `DesktopEvent::OAuthSignedIn` and `DesktopEvent::OAuthError` from the event bus.
pub fn handle_oauth_event(event: DesktopEvent, cx: &mut App) {
    match event {
        DesktopEvent::OAuthSignedIn(user) => handle_authenticated_user(user, cx),
        DesktopEvent::OAuthError(err) => {
            let auth = AppStores::global(cx).auth.clone();
            auth.update(cx, |auth, cx| auth.set_error(err, cx));
        }
        _ => {}
    }
}

/// Restores an existing encrypted Petrel OAuth session if one exists on disk/keyring.
pub fn try_restore_session_flow(cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores
        .auth
        .update(cx, |auth, cx| auth.set_restoring(true, cx));
    stores
        .ui
        .update(cx, |ui, cx| ui.set_route(AppRoute::Restoring, cx));

    let engine = stores.engine.clone();
    let auth_entity: Entity<AuthStore> = stores.auth.clone();
    let ui_entity = stores.ui.clone();
    let task = runtime::spawn(cx, async move { engine.try_restore_session().await });

    cx.spawn(async move |cx| match task.await {
        Ok(Ok(Some(user))) => {
            cx.update(|cx| handle_authenticated_user(user, cx));
        }
        Ok(Ok(None)) => {
            cx.update(|cx| {
                auth_entity.update(cx, |auth, cx| auth.reset(cx));
                ui_entity.update(cx, |ui, cx| ui.set_route(AppRoute::Auth, cx));
            });
        }
        Ok(Err(err)) => {
            cx.update(|cx| {
                auth_entity.update(cx, |auth, cx| auth.set_error(err, cx));
                ui_entity.update(cx, |ui, cx| ui.set_route(AppRoute::Auth, cx));
            });
        }
        Err(join_err) => {
            cx.update(|cx| {
                auth_entity.update(cx, |auth, cx| {
                    auth.set_error(format!("Session restore cancelled: {join_err}"), cx)
                });
                ui_entity.update(cx, |ui, cx| ui.set_route(AppRoute::Auth, cx));
            });
        }
    })
    .detach();
}

/// Switches to the sign-in screen and begins OAuth sign-in for `@member` from an
/// `"Acting as @group via @member"` prompt without enrolling the group account.
pub fn begin_group_member_signin_flow(member_did: String, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores
        .ui
        .update(cx, |ui, cx| ui.set_route(AppRoute::Auth, cx));
    start_login_flow(member_did, cx);
}

/// Starts browser-based Petrel OAuth/CAB sign-in for a validated handle, DID, or PDS URL.
pub fn start_login_flow(identifier: String, cx: &mut App) {
    let validated = match validate_login_identifier(&identifier) {
        Ok(valid) => valid,
        Err(err) => {
            let auth = AppStores::global(cx).auth.clone();
            auth.update(cx, |auth, cx| auth.set_error(err, cx));
            return;
        }
    };

    let stores = AppStores::global(cx).clone();
    stores
        .auth
        .update(cx, |auth, cx| auth.set_waiting_for_oauth(true, cx));

    let engine = stores.engine.clone();
    let auth_entity = stores.auth.clone();
    let task = runtime::spawn(cx, async move { engine.start_login(validated).await });

    cx.spawn(async move |cx| {
        if let Ok(Err(err)) = task.await {
            cx.update(|cx| {
                auth_entity.update(cx, |auth, cx| auth.set_error(err, cx));
            });
        }
    })
    .detach();
}

/// Cancels an in-flight OAuth browser login flow.
pub fn cancel_login_flow(cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores.auth.update(cx, |auth, cx| auth.reset(cx));
    let engine = stores.engine.clone();
    runtime::spawn(cx, async move {
        let _ = engine.cancel_login().await;
    })
    .detach();
}

/// Re-authorizes the current account by DID to grant any missing Spaces/Labyrinth scopes.
pub fn upgrade_scopes_flow(cx: &mut App) -> Result<(), String> {
    let did = AppStores::global(cx)
        .auth
        .read(cx)
        .current_did()
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            "Cannot upgrade OAuth scopes without an authenticated session.".to_string()
        })?;
    start_login_flow(did, cx);
    Ok(())
}

/// Signs out the current account, unsubscribing realtime streams and clearing all stores.
pub fn logout_flow(cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let engine = stores.engine.clone();
    let task = runtime::spawn(cx, async move {
        let _ = engine.unsubscribe_all_events().await;
        engine.logout().await
    });

    cx.spawn(async move |cx| {
        let _ = task.await;
        cx.update(|cx| {
            super::reset_account_stores(cx);
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_login_identifier_handles_dids_and_pds_urls() {
        assert_eq!(
            validate_login_identifier("  @Alice.Bsky.Social  ").unwrap(),
            "alice.bsky.social"
        );
        assert_eq!(
            validate_login_identifier("did:plc:ABCDEFGHIJKLMNOPQRSTUVWX").unwrap(),
            "did:plc:abcdefghijklmnopqrstuvwx"
        );
        assert_eq!(
            validate_login_identifier("did:web:example.com:user:alice").unwrap(),
            "did:web:example.com:user:alice"
        );
        assert_eq!(
            validate_login_identifier("https://pds.example.com/").unwrap(),
            "https://pds.example.com"
        );

        assert!(validate_login_identifier("").is_err());
        assert!(validate_login_identifier("alice").is_err());
        assert!(validate_login_identifier("alice@example.com").is_err());
        assert!(validate_login_identifier("did:plc:short").is_err());
        assert!(validate_login_identifier("http://insecure.example.com").is_err());
        assert!(validate_login_identifier("alice bsky.social").is_err());
    }

    #[test]
    fn sanitize_oauth_error_strips_recovery_prefix_and_control_chars() {
        assert_eq!(
            sanitize_oauth_error("catmos-recovery:retry:Network\ndown\tnow"),
            "Network down now"
        );
        assert_eq!(sanitize_oauth_error("   "), "OAuth authentication failed.");
    }
}
