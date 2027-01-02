//! Catbird Chat Spaces/Labyrinth enrollment state machine (`EnrollmentStore`).

use std::collections::HashMap;

use catbird_mls::client::{
    LabyrinthBackupStatus, REQUIRED_LABYRINTH_OAUTH_SCOPES, SpacesEligibilityInput,
    SpacesEligibilityStatus, SpacesUnavailableReason, evaluate_spaces_eligibility,
    normalize_account_did,
};
use gpui::{App, Context};

use super::AppStores;
use super::conversations::refresh_conversations;
use super::ui::AppRoute;
use crate::runtime;

pub const NEEDS_RESTORE_MESSAGE: &str =
    "This device needs your backup unlocked before you can chat here.";
pub const DEVICE_RECORD_PENDING_MESSAGE: &str =
    "Your device is ready to chat while backup registration finishes in the background.";
pub const SPACES_UNSUPPORTED_MESSAGE: &str =
    "Your Bluesky server does not support ATProto Spaces yet.";
pub const SCOPES_BLOCKED_MESSAGE: &str = "Catbird Chat needs permission to store your encrypted backup on your Bluesky account. Approve it to continue.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatEnrollmentState {
    #[default]
    Idle,
    Checking,
    Enrolling,
    Active,
    RecordPending,
    NeedsRestore,
    BlockedSpaces,
    BlockedScopes,
    Error,
}

#[derive(Debug, Clone, Default)]
pub struct ChatEnrollment {
    pub did: String,
    pub state: ChatEnrollmentState,
    pub message: Option<String>,
    pub missing_scopes: Vec<String>,
    pub first_device: bool,
    pub protected: bool,
    pub status: Option<LabyrinthBackupStatus>,
}

impl ChatEnrollment {
    pub fn is_usable(&self) -> bool {
        matches!(
            self.state,
            ChatEnrollmentState::Active | ChatEnrollmentState::RecordPending
        )
    }

    /// Chat works here, but this device cannot open the backup that holds earlier messages.
    pub fn history_locked(&self) -> bool {
        self.is_usable()
            && !self.first_device
            && self
                .status
                .as_ref()
                .is_some_and(|st| st.backup_enabled && !st.archive_established)
    }

    pub fn is_blocked(&self) -> bool {
        matches!(
            self.state,
            ChatEnrollmentState::BlockedSpaces
                | ChatEnrollmentState::BlockedScopes
                | ChatEnrollmentState::Error
        )
    }

    pub fn is_classified(&self) -> bool {
        self.is_usable() || self.state == ChatEnrollmentState::NeedsRestore || self.is_blocked()
    }
}

/// Returns any required Spaces/Labyrinth OAuth scopes missing from `granted`.
/// When `granted` is empty (e.g., restored session where token introspection did
/// not enumerate individual tokens), returns empty and lets the core scope gate decide.
pub fn missing_required_scopes(account_did: &str, granted: &[String]) -> Vec<String> {
    if granted.is_empty() {
        return Vec::new();
    }
    // Servers return grants rewritten into a canonical form, so text equality
    // refuses real sign-ins. Ask the same check `enroll_device` applies.
    let status = evaluate_granted_scopes(account_did, granted);
    match status.reason {
        SpacesUnavailableReason::MissingOAuthScopes { missing_scopes } => missing_scopes,
        _ => Vec::new(),
    }
}

/// The library's verdict on a grant, on a server that supports encrypted chat.
fn evaluate_granted_scopes(account_did: &str, granted: &[String]) -> SpacesEligibilityStatus {
    evaluate_spaces_eligibility(&SpacesEligibilityInput {
        account_did: account_did.to_string(),
        pds_endpoint: String::new(),
        pds_supports_spaces: true,
        granted_oauth_scopes: granted.to_vec(),
    })
}

/// Pure enrollment classification matching `classifyEnrollment` in `catmos/src/lib/wasm.ts`.
pub fn classify_labyrinth_status(
    account_did: &str,
    status: LabyrinthBackupStatus,
    pending_approval: bool,
    active_device_count: usize,
    has_local_conversations: bool,
    record_pending: bool,
) -> ChatEnrollment {
    let protected = status.has_recovery_code || status.has_passkey_prf;
    if pending_approval
        || (active_device_count > 1 && !status.archive_established && !has_local_conversations)
    {
        return ChatEnrollment {
            did: account_did.to_string(),
            state: ChatEnrollmentState::NeedsRestore,
            message: Some(NEEDS_RESTORE_MESSAGE.to_string()),
            missing_scopes: Vec::new(),
            first_device: false,
            protected,
            status: Some(status),
        };
    }

    let first_device = active_device_count <= 1;
    if record_pending {
        return ChatEnrollment {
            did: account_did.to_string(),
            state: ChatEnrollmentState::RecordPending,
            message: Some(DEVICE_RECORD_PENDING_MESSAGE.to_string()),
            missing_scopes: Vec::new(),
            first_device,
            protected,
            status: Some(status),
        };
    }

    ChatEnrollment {
        did: account_did.to_string(),
        state: ChatEnrollmentState::Active,
        message: None,
        missing_scopes: Vec::new(),
        first_device,
        protected,
        status: Some(status),
    }
}

/// Maps an enrollment error into `BlockedScopes` (when Spaces OAuth re-auth is required)
/// or `Error`.
pub fn classify_enrollment_error(account_did: &str, err: &str) -> ChatEnrollment {
    let lower = err.to_ascii_lowercase();
    // Enrollment reports a missing permission only as text, so compare with the
    // library's own sentence instead of a copy that goes stale when it is reworded.
    let permission_notice = evaluate_granted_scopes(account_did, &[])
        .user_message
        .to_ascii_lowercase();
    if lower.contains(&permission_notice)
        || lower.contains("missing required oauth scope")
        || lower.contains("insufficient_permissions")
    {
        return ChatEnrollment {
            did: account_did.to_string(),
            state: ChatEnrollmentState::BlockedScopes,
            message: Some(SCOPES_BLOCKED_MESSAGE.to_string()),
            missing_scopes: REQUIRED_LABYRINTH_OAUTH_SCOPES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            first_device: false,
            protected: false,
            status: None,
        };
    }

    ChatEnrollment {
        did: account_did.to_string(),
        state: ChatEnrollmentState::Error,
        message: Some(super::auth::strip_recovery_prefix(err).to_string()),
        missing_scopes: Vec::new(),
        first_device: false,
        protected: false,
        status: None,
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum RefreshCause {
    UserAction,
    StatusChange,
}

impl RefreshCause {
    fn needs_chat_sync(self, previous: &ChatEnrollment, next: &ChatEnrollment) -> bool {
        next.is_usable()
            && (self == Self::UserAction || previous.did != next.did || !previous.is_usable())
    }
}

/// Reactive GPUI store holding the current account's Labyrinth enrollment state.
#[derive(Debug, Default)]
pub struct EnrollmentStore {
    pub current: ChatEnrollment,
    epoch: u64,
    in_flight_did: Option<String>,
    refreshing: bool,
    queued_refresh: Option<RefreshCause>,
    scopes_by_did: HashMap<String, Vec<String>>,
}

impl EnrollmentStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn set(&mut self, next: ChatEnrollment, cx: &mut Context<Self>) {
        self.current = next;
        cx.notify();
    }

    pub fn begin_flight(
        &mut self,
        did: &str,
        scopes: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        if self.in_flight_did.as_deref() == Some(did) {
            return None;
        }
        self.invalidate_refreshes();
        self.in_flight_did = Some(did.to_string());
        if !scopes.is_empty() {
            self.scopes_by_did.insert(did.to_string(), scopes);
        }
        self.current = ChatEnrollment {
            did: did.to_string(),
            state: ChatEnrollmentState::Checking,
            ..Default::default()
        };
        cx.notify();
        Some(self.epoch)
    }

    pub fn finish_flight(&mut self, did: &str) {
        if self.in_flight_did.as_deref() == Some(did) {
            self.in_flight_did = None;
        }
    }

    pub fn scopes_for(&self, did: &str) -> Vec<String> {
        self.scopes_by_did.get(did).cloned().unwrap_or_default()
    }

    fn invalidate_refreshes(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.refreshing = false;
        self.queued_refresh = None;
    }

    // A single backup operation can generate several status events. Read the
    // device inventory at most once more after a burst, keeping any user action.
    fn begin_refresh(&mut self, cause: RefreshCause) -> bool {
        if self.refreshing {
            if self.queued_refresh != Some(RefreshCause::UserAction) {
                self.queued_refresh = Some(cause);
            }
            return false;
        }
        self.refreshing = true;
        true
    }

    fn finish_refresh(&mut self) -> Option<RefreshCause> {
        self.refreshing = false;
        self.queued_refresh.take()
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.invalidate_refreshes();
        self.in_flight_did = None;
        self.current = ChatEnrollment::default();
        cx.notify();
    }
}

async fn classify_from_engine(
    engine: &catmos_desktop_core::DesktopEngine,
    account_did: &str,
) -> Result<ChatEnrollment, String> {
    let Some(status) = engine.labyrinth_status(account_did.to_string()).await? else {
        return Ok(ChatEnrollment {
            did: account_did.to_string(),
            state: ChatEnrollmentState::Error,
            message: Some("Catbird Chat could not read its backup status.".to_string()),
            ..Default::default()
        });
    };

    classify_from_status(engine, account_did, status).await
}

async fn classify_from_status(
    engine: &catmos_desktop_core::DesktopEngine,
    account_did: &str,
    status: LabyrinthBackupStatus,
) -> Result<ChatEnrollment, String> {
    let pending_approval = engine
        .labyrinth_is_device_pending_approval(account_did.to_string())
        .await
        .unwrap_or(false);

    let mut active_count = status.active_device_ids.len();
    if let Ok(devices) = engine.labyrinth_list_devices(account_did.to_string()).await
        && !devices.is_empty()
    {
        active_count = devices
            .iter()
            .filter(|d| d.status.as_str() == "active")
            .count();
    }

    let mut has_local_conversations = false;
    if active_count > 1 && !status.archive_established && !pending_approval {
        has_local_conversations = engine
            .get_local_conversations()
            .await
            .map(|convos| !convos.is_empty())
            .unwrap_or(false);
    }

    Ok(classify_labyrinth_status(
        account_did,
        status,
        pending_approval,
        active_count,
        has_local_conversations,
        false,
    ))
}

fn publish_enrollment_outcome(
    account_did: &str,
    flight_epoch: u64,
    cause: RefreshCause,
    outcome: ChatEnrollment,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    let still_current = stores.enrollment.read(cx).epoch() == flight_epoch;
    if !still_current {
        return;
    }

    // A status event while chat remains usable must not re-subscribe and run
    // a full conversation sync plus workspace discovery.
    let sync_chat = cause.needs_chat_sync(&stores.enrollment.read(cx).current, &outcome);
    let needs_welcome_gate =
        outcome.state == ChatEnrollmentState::NeedsRestore || outcome.is_blocked();

    stores.enrollment.update(cx, |store, cx| {
        store.finish_flight(account_did);
        store.set(outcome, cx);
    });

    if needs_welcome_gate {
        stores
            .ui
            .update(cx, |ui, cx| ui.set_route(AppRoute::Welcome, cx));
    } else if sync_chat {
        let engine = stores.engine.clone();
        runtime::spawn(cx, async move {
            let _ = engine.subscribe_all_events().await;
        })
        .detach();
        refresh_conversations(cx);
        super::workspaces::refresh_workspaces(cx);
        super::workspaces::refresh_local_blocked_dids(cx);
    }
}

/// Runs desktop Catbird Chat enrollment in the background (single-flight per DID).
pub fn ensure_chat_enrolled(did: String, granted_scopes: Vec<String>, cx: &mut App) {
    let account_did = match normalize_account_did(&did) {
        Ok(normalized) => normalized,
        Err(err) => {
            let store = AppStores::global(cx).enrollment.clone();
            store.update(cx, |s, cx| {
                s.set(classify_enrollment_error(&did, &err.to_string()), cx)
            });
            return;
        }
    };

    let stores = AppStores::global(cx).clone();
    let Some(flight_epoch) = stores.enrollment.update(cx, |store, cx| {
        store.begin_flight(&account_did, granted_scopes.clone(), cx)
    }) else {
        return;
    };

    let engine = stores.engine.clone();
    let enrollment_entity = stores.enrollment.clone();
    let prefs_entity = stores.prefs.clone();
    let did_for_task = account_did.clone();
    let scopes_for_task = granted_scopes;

    let task = runtime::spawn(cx, async move {
        // Fast path: already enrolled on this desktop install.
        if let Ok(Some(status)) = engine.labyrinth_status(did_for_task.clone()).await {
            let _ = engine.prefs().set_welcome_completed(&did_for_task, true);
            return classify_from_status(&engine, &did_for_task, status).await;
        }

        // Check PDS Spaces support before enrolling.
        match engine.labyrinth_probe_pds_spaces().await {
            Ok(true) => {}
            Ok(false) => {
                return Ok(ChatEnrollment {
                    did: did_for_task,
                    state: ChatEnrollmentState::BlockedSpaces,
                    message: Some(SPACES_UNSUPPORTED_MESSAGE.to_string()),
                    ..Default::default()
                });
            }
            Err(err) => return Err(err),
        }

        let missing = missing_required_scopes(&did_for_task, &scopes_for_task);
        if !missing.is_empty() {
            return Ok(ChatEnrollment {
                did: did_for_task,
                state: ChatEnrollmentState::BlockedScopes,
                message: Some(SCOPES_BLOCKED_MESSAGE.to_string()),
                missing_scopes: missing,
                ..Default::default()
            });
        }

        let scopes_arg = if scopes_for_task.is_empty() {
            None
        } else {
            Some(scopes_for_task)
        };
        engine
            .labyrinth_enable_and_enroll(did_for_task.clone(), scopes_arg)
            .await?;

        classify_from_engine(&engine, &did_for_task).await
    });

    // Show Enrolling while probe/enroll proceeds if status was not immediately cached.
    let did_for_finish = account_did.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            if enrollment_entity.read(cx).epoch() != flight_epoch {
                return;
            }
            if super::workspaces::effective_mls_did(cx).as_deref() != Some(did_for_finish.as_str())
            {
                enrollment_entity.update(cx, |store, _| store.finish_flight(&did_for_finish));
                return;
            }
            let outcome = match result {
                Ok(Ok(enrollment)) => {
                    if enrollment.is_usable()
                        && enrollment
                            .status
                            .as_ref()
                            .is_some_and(|s| s.archive_established)
                    {
                        prefs_entity.update(cx, |prefs, cx| {
                            let _ = prefs.set_welcome_completed(&did_for_finish, true, cx);
                        });
                    }
                    enrollment
                }
                Ok(Err(err)) => classify_enrollment_error(&did_for_finish, &err),
                Err(join_err) => {
                    enrollment_entity.update(cx, |s, _| s.finish_flight(&did_for_finish));
                    classify_enrollment_error(
                        &did_for_finish,
                        &format!("Enrollment task failed: {join_err}"),
                    )
                }
            };
            publish_enrollment_outcome(
                &did_for_finish,
                flight_epoch,
                RefreshCause::UserAction,
                outcome,
                cx,
            );
        });
    })
    .detach();
}

/// Re-classifies an already-enrolled account (after restore, recovery code, or approval).
pub fn refresh_chat_enrollment(did: String, cx: &mut App) {
    refresh_enrollment(did, RefreshCause::UserAction, cx);
}

pub(super) fn refresh_after_status_change(cx: &mut App) {
    if let Some(did) = super::workspaces::effective_mls_did(cx) {
        refresh_enrollment(did, RefreshCause::StatusChange, cx);
    }
}

fn refresh_enrollment(did: String, cause: RefreshCause, cx: &mut App) {
    let account_did = normalize_account_did(&did).unwrap_or(did);
    let stores = AppStores::global(cx).clone();
    let (already_enrolled, scopes, epoch) = {
        let store = stores.enrollment.read(cx);
        let enrolled = store.current.did == account_did && store.current.status.is_some();
        (enrolled, store.scopes_for(&account_did), store.epoch())
    };

    if !already_enrolled {
        ensure_chat_enrolled(account_did, scopes, cx);
        return;
    }
    if !stores
        .enrollment
        .update(cx, |store, _| store.begin_refresh(cause))
    {
        return;
    }

    let engine = stores.engine.clone();
    let did_for_task = account_did.clone();
    let task = runtime::spawn(cx, async move {
        classify_from_engine(&engine, &did_for_task).await
    });

    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            if stores.enrollment.read(cx).epoch() != epoch {
                return;
            }
            let pending = stores
                .enrollment
                .update(cx, |store, _| store.finish_refresh());
            if super::workspaces::effective_mls_did(cx).as_deref() != Some(account_did.as_str()) {
                return;
            }
            let outcome = match result {
                Ok(Ok(enrollment)) => enrollment,
                Ok(Err(err)) => classify_enrollment_error(&account_did, &err),
                Err(join_err) => classify_enrollment_error(
                    &account_did,
                    &format!("Enrollment refresh failed: {join_err}"),
                ),
            };
            publish_enrollment_outcome(&account_did, epoch, cause, outcome, cx);
            if let Some(cause) = pending {
                refresh_enrollment(account_did, cause, cx);
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_can_chat_still_reports_locked_history() {
        let classify = |established, devices| {
            let status = sample_status(established, false);
            classify_labyrinth_status("did:plc:test", status, false, devices, true, false)
        };
        let locked = classify(false, 2);
        assert!(locked.is_usable());
        assert!(locked.history_locked());
        assert!(!classify(true, 2).history_locked());
        assert!(!classify(false, 1).history_locked());
    }

    fn sample_status(archive_established: bool, has_recovery_code: bool) -> LabyrinthBackupStatus {
        LabyrinthBackupStatus {
            backup_enabled: true,
            archive_established,
            mailbox_space_uri: "at://did:plc:test/com.atproto.space/main".to_string(),
            has_recovery_code,
            has_passkey_prf: false,
            recovery_needs_attention: false,
            recovery_generation: 1,
            epoch_seq: 1,
            active_device_ids: vec!["dev-1".to_string()],
            recovery_method_stale: false,
            rotation_exclusions: Vec::new(),
            pending_directory_epoch: None,
            directory_publication_stalled: false,
            directory_publication_retry_count: 0,
            directory_publication_error: None,
        }
    }

    #[test]
    fn status_bursts_recheck_once_and_keep_requested_sync() {
        use RefreshCause::*;
        let mut store = EnrollmentStore::new();
        assert!(store.begin_refresh(StatusChange));
        for _ in 0..12 {
            assert!(!store.begin_refresh(StatusChange));
        }
        assert_eq!(store.finish_refresh(), Some(StatusChange));
        assert!(store.begin_refresh(StatusChange));
        assert!(!store.begin_refresh(UserAction));
        assert!(!store.begin_refresh(StatusChange));
        assert_eq!(store.finish_refresh(), Some(UserAction));
        assert!(store.begin_refresh(UserAction));
        assert!(!store.begin_refresh(StatusChange));
        let previous_epoch = store.epoch();
        store.invalidate_refreshes();
        assert_ne!(previous_epoch, store.epoch());
        assert!(store.begin_refresh(StatusChange));
        assert_eq!(store.finish_refresh(), None);
    }

    #[test]
    fn unchanged_backup_event_does_not_trigger_another_chat_sync() {
        use RefreshCause::*;
        let active = classify_labyrinth_status(
            "did:plc:alice",
            sample_status(true, true),
            false,
            1,
            false,
            false,
        );
        let pending = classify_labyrinth_status(
            "did:plc:alice",
            sample_status(true, true),
            true,
            1,
            false,
            false,
        );
        assert!(!StatusChange.needs_chat_sync(&active, &active));
        assert!(UserAction.needs_chat_sync(&active, &active));
        assert!(StatusChange.needs_chat_sync(&pending, &active));
        assert!(!StatusChange.needs_chat_sync(&active, &pending));
        assert!(!UserAction.needs_chat_sync(&active, &pending));
    }

    #[test]
    fn classify_labyrinth_status_handles_first_device_restore_and_protected() {
        let first = classify_labyrinth_status(
            "did:plc:alice",
            sample_status(true, false),
            false,
            1,
            false,
            false,
        );
        assert_eq!(first.state, ChatEnrollmentState::Active);
        assert!(first.first_device);
        assert!(!first.protected);

        let restore = classify_labyrinth_status(
            "did:plc:alice",
            sample_status(false, true),
            false,
            2,
            false,
            false,
        );
        assert_eq!(restore.state, ChatEnrollmentState::NeedsRestore);
        assert!(!restore.first_device);
        assert!(restore.protected);

        let pending = classify_labyrinth_status(
            "did:plc:alice",
            sample_status(true, true),
            true,
            1,
            true,
            false,
        );
        assert_eq!(pending.state, ChatEnrollmentState::NeedsRestore);
    }

    /// The grant as authorization servers return it: the account's own
    /// authority spelled out and form-encoded, default actions left out.
    fn canonical_grant(authority: &str) -> Vec<String> {
        REQUIRED_LABYRINTH_OAUTH_SCOPES
            .iter()
            .map(|scope| match scope.split_once('?') {
                Some((family, query)) if family.starts_with("space:") => {
                    let mut pairs: Vec<&str> = query
                        .split('&')
                        .filter(|pair| !pair.starts_with("action="))
                        .collect();
                    if !pairs.iter().any(|pair| pair.starts_with("authority=")) {
                        pairs.insert(0, authority);
                    }
                    format!("{family}?{}", pairs.join("&"))
                }
                _ => (*scope).to_string(),
            })
            .collect()
    }

    #[test]
    fn canonical_grant_from_the_server_is_not_reported_missing() {
        let granted = canonical_grant("authority=did%3Aplc%3Aalice");
        assert_eq!(
            missing_required_scopes("did:plc:alice", &granted),
            Vec::<String>::new()
        );
    }

    #[test]
    fn grants_that_do_not_cover_chat_are_still_reported_missing() {
        let other_account = canonical_grant("authority=did%3Aplc%3Abob");
        assert_eq!(
            missing_required_scopes("did:plc:alice", &other_account).len(),
            1
        );
        assert!(!missing_required_scopes("did:plc:alice", &["atproto".to_string()]).is_empty());
    }

    #[test]
    fn classify_enrollment_error_detects_missing_spaces_scopes() {
        let err = classify_enrollment_error(
            "did:plc:alice",
            &catbird_mls::MLSError::insufficient_permissions(
                evaluate_granted_scopes("did:plc:alice", &["atproto".to_string()]).user_message,
            )
            .to_string(),
        );
        assert_eq!(err.state, ChatEnrollmentState::BlockedScopes);
        assert!(!err.missing_scopes.is_empty());
    }
}
