pub(crate) mod auth;
pub(crate) mod blocking;
pub(crate) mod conversations;
pub(crate) mod groups;
pub(crate) mod invites;
pub(crate) mod labyrinth;
pub(crate) mod messaging;
pub(crate) mod qr_rendezvous;

#[cfg(test)]
pub(crate) use auth::{classify_callback_query, CallbackQuery};

use std::sync::Arc;

use petrel::xrpc::{CallOptions, XrpcClient};

use crate::auth::DesktopAuth;
use crate::{AppState, SyncLoopHandle};

const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub(crate) const PUBLIC_APPVIEW: &str = "https://public.api.bsky.app";

fn log_dir_path() -> std::path::PathBuf {
    let base = dirs::cache_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir);
    base.join("catmos")
}

pub(crate) fn append_log_line_at(dir: &std::path::Path, line: &str, max_bytes: u64) {
    #[cfg(debug_assertions)]
    eprint!("{}", line);

    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        let _ = builder.create(dir);
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::create_dir_all(dir);
    }

    let path = dir.join("catmos.log");
    let rotated = dir.join("catmos.log.1");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len().saturating_add(line.len() as u64) > max_bytes {
            let _ = std::fs::rename(&path, &rotated);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&rotated, std::fs::Permissions::from_mode(0o600));
            }
        }
    }

    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(&path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

pub(crate) fn purge_diagnostic_logs_at(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join("catmos.log"));
    let _ = std::fs::remove_file(dir.join("catmos.log.1"));
}

pub(crate) fn purge_diagnostic_logs() {
    purge_diagnostic_logs_at(&log_dir_path());
}

pub(crate) fn append_log_line(line: &str) {
    append_log_line_at(&log_dir_path(), line, MAX_LOG_FILE_BYTES);
}

macro_rules! log_catmos {
    ($($arg:tt)*) => {
        let msg = format!($($arg)*);
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let line = format!("[catmos {}] {}\n", ts, msg);
        crate::commands::append_log_line(&line);
    };
}
pub(crate) use log_catmos;

fn spawn_unified_kp_monitor(
    mgr: Arc<crate::mls::TauriMlsManager>,
    did: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let mgr_tick = mgr.clone();
            let did_tick = did.clone();
            let _ = blocking::run_blocking_raw(move || {
                if let Err(e) = mgr_tick.replenish_key_packages(&did_tick, 10) {
                    log_catmos!("Unified key package replenishment warning: {}", e);
                }
                let _ = mgr_tick.flush_labyrinth_queue(&did_tick);
            })
            .await;
        }
    })
}

pub(crate) async fn start_kp_monitor(state: &AppState, did: String) {
    let mut guard = state.kp_monitor.lock().await;
    if let Some(handle) = guard.take() {
        handle.abort();
    }
    *guard = Some(spawn_unified_kp_monitor(state.mls_manager.clone(), did));
}

fn spawn_unified_sync_loop(
    mgr: Arc<crate::mls::TauriMlsManager>,
    did: String,
) -> tokio::task::JoinHandle<()> {
    use catbird_mls::constants::SYNC_INTERVAL_SECS;
    tokio::spawn(async move {
        // Run an initial asynchronous sync right away off the activate_session critical path,
        // then continue on the periodic interval. Single-flight + cooldown in TauriMlsManager::sync
        // ensures concurrent triggers share one remote call.
        loop {
            let mgr_tick = mgr.clone();
            let did_tick = did.clone();
            let _ = blocking::run_blocking_raw(move || {
                if let Err(e) = mgr_tick.sync(&did_tick) {
                    tracing::debug!("Unified sync cycle warning: {}", e);
                }
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(SYNC_INTERVAL_SECS)).await;
        }
    })
}

pub(crate) async fn start_sync_loop(state: &AppState, did: String) {
    let mut guard = state.sync_loop.lock().await;
    if let Some(handle) = guard.take() {
        handle.task.abort();
    }
    let task = spawn_unified_sync_loop(state.mls_manager.clone(), did.clone());
    *guard = Some(SyncLoopHandle { did, task });
}

fn ensure_sync_loop_handle<F>(slot: &mut Option<SyncLoopHandle>, did: String, spawn: F) -> bool
where
    F: FnOnce(String) -> tokio::task::JoinHandle<()>,
{
    if let Some(existing) = slot.as_ref() {
        if existing.did == did && !existing.task.is_finished() {
            return false;
        }
    }
    if let Some(handle) = slot.take() {
        handle.task.abort();
    }
    let task = spawn(did.clone());
    *slot = Some(SyncLoopHandle { did, task });
    true
}

pub(crate) fn stop_sync_loop_handle(slot: &mut Option<SyncLoopHandle>) -> bool {
    if let Some(handle) = slot.take() {
        handle.task.abort();
        true
    } else {
        false
    }
}

pub(crate) async fn ensure_sync_loop_running(state: &AppState, did: String) {
    let mut guard = state.sync_loop.lock().await;
    let mgr = state.mls_manager.clone();
    ensure_sync_loop_handle(&mut guard, did, move |did| {
        spawn_unified_sync_loop(mgr, did)
    });
}

pub(crate) fn trigger_background_sync(mgr: Arc<crate::mls::TauriMlsManager>, did: String) {
    blocking::spawn_blocking_detached(move || {
        if let Err(e) = mgr.sync(&did) {
            tracing::debug!("Background unified sync warning: {}", e);
        }
    });
}

pub(crate) async fn stop_background_tasks_and_subscriptions(state: &AppState) {
    if let Some(handle) = state.kp_monitor.lock().await.take() {
        handle.abort();
    }
    stop_sync_loop_handle(&mut *state.sync_loop.lock().await);
}

pub(crate) fn require_authenticated_did(state: &AppState) -> Result<String, String> {
    if let Some(did) = state.current_did() {
        if !did.trim().is_empty() {
            return Ok(did);
        }
    }
    crate::native_keyring::entry("catmos", "user_did")
        .and_then(|e| e.get_password())
        .map_err(|_| "Not authenticated".to_string())
        .and_then(|d| {
            if d.trim().is_empty() {
                Err("Not authenticated".to_string())
            } else {
                Ok(d)
            }
        })
}

/// The OAuth client and the DID of the account signed in to it.
pub(crate) fn require_session(state: &AppState) -> Result<(Arc<DesktopAuth>, String), String> {
    let did = state
        .current_did()
        .filter(|did| !did.trim().is_empty())
        .ok_or_else(|| "Not authenticated".to_string())?;
    Ok((state.auth()?, did))
}

/// Requires an active in-memory desktop session DID (without falling back to
/// the OS keyring `user_did` entry) and returns its normalized form.
fn require_active_session_did(state: &AppState) -> Result<String, String> {
    let raw_session_did = state
        .current_did()
        .filter(|did| !did.trim().is_empty())
        .ok_or_else(|| "Not authenticated".to_string())?;
    catbird_mls::client::normalize_account_did(&raw_session_did)
        .map_err(|e| format!("Invalid active session DID: {e}"))
}

/// Verifies an active in-memory session exists and that `requested_did`
/// normalizes to the active session DID. Returns the verified normalized DID.
pub(crate) fn require_session_did(state: &AppState, requested_did: &str) -> Result<String, String> {
    let session_did = require_active_session_did(state)?;
    let requested = catbird_mls::client::normalize_account_did(requested_did)
        .map_err(|e| format!("Invalid account DID: {e}"))?;
    if requested != session_did {
        return Err(
            "Unauthorized: requested account DID does not match the active session".to_string(),
        );
    }
    Ok(session_did)
}

/// Verifies an active in-memory session exists and, when `requested_did` is
/// provided and non-blank, that it normalizes to the active session DID.
pub(crate) fn require_optional_session_did(
    state: &AppState,
    requested_did: Option<&str>,
) -> Result<String, String> {
    let session_did = require_active_session_did(state)?;
    if let Some(raw_requested) = requested_did.map(str::trim).filter(|d| !d.is_empty()) {
        let requested = catbird_mls::client::normalize_account_did(raw_requested)
            .map_err(|e| format!("Invalid account DID: {e}"))?;
        if requested != session_did {
            return Err(
                "Unauthorized: requested account DID does not match the active session".to_string(),
            );
        }
    }
    Ok(session_did)
}

pub(crate) fn rfc3339_from_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(chrono::Utc::now)
        .to_rfc3339()
}

/// An XRPC client for the delivery service and the options that carry a
/// token the account's server minted for `method`.
pub(crate) async fn delivery_service_call(
    auth: &DesktopAuth,
    did: &str,
    method: &str,
) -> Result<(XrpcClient, CallOptions), String> {
    let audience = format!(
        "{}#{}",
        crate::mls::TauriMlsManager::home_ds_did(),
        crate::auth::DELIVERY_SERVICE_ID
    );
    let token = auth.service_token(did, &audience, method).await?;
    let mut bearer = http::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "service token is not a valid header value".to_string())?;
    bearer.set_sensitive(true);
    let mut options = CallOptions::default();
    options.headers.insert(http::header::AUTHORIZATION, bearer);
    let client = auth.public_client(&crate::mls::TauriMlsManager::home_ds_endpoint())?;
    Ok((client, options))
}

#[cfg(test)]
mod tests {
    #[test]
    fn diagnostic_log_enforces_private_perms_rotates_and_purges() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let log_dir = tmp.path().join("catmos-logs");
        super::append_log_line_at(&log_dir, "line-one\n", 32);
        let main_log = log_dir.join("catmos.log");
        assert!(main_log.exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(&main_log).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Exceed 32-byte cap to trigger rotation into `catmos.log.1`.
        super::append_log_line_at(&log_dir, "0123456789abcdef0123456789abcdef\n", 32);
        let rotated_log = log_dir.join("catmos.log.1");
        assert!(rotated_log.exists());

        super::purge_diagnostic_logs_at(&log_dir);
        assert!(!main_log.exists());
        assert!(!rotated_log.exists());
    }

    #[tokio::test]
    async fn sync_loop_reuses_active_handle_and_aborts_on_replace_or_stop() {
        let mut slot: Option<crate::SyncLoopHandle> = None;
        let (alice_tx, alice_rx) = tokio::sync::oneshot::channel::<()>();
        let (bob_tx, bob_rx) = tokio::sync::oneshot::channel::<()>();
        let mut spawn_count = 0usize;

        let spawned =
            super::ensure_sync_loop_handle(&mut slot, "did:plc:alice".to_string(), |_| {
                spawn_count += 1;
                tokio::spawn(async move {
                    let _hold = alice_tx;
                    std::future::pending::<()>().await;
                })
            });
        assert!(spawned);
        assert_eq!(spawn_count, 1);

        // Same DID with an active task must not spawn a duplicate sync loop.
        let spawned_again =
            super::ensure_sync_loop_handle(&mut slot, "did:plc:alice".to_string(), |_| {
                spawn_count += 1;
                tokio::spawn(async {})
            });
        assert!(!spawned_again);
        assert_eq!(spawn_count, 1);
        assert_eq!(slot.as_ref().map(|h| h.did.as_str()), Some("did:plc:alice"));

        // Switching to a different DID aborts the previous loop and installs the new one.
        let replaced = super::ensure_sync_loop_handle(&mut slot, "did:plc:bob".to_string(), |_| {
            spawn_count += 1;
            tokio::spawn(async move {
                let _hold = bob_tx;
                std::future::pending::<()>().await;
            })
        });
        assert!(replaced);
        assert_eq!(spawn_count, 2);
        assert!(
            alice_rx.await.is_err(),
            "previous DID sync loop should abort"
        );
        assert_eq!(slot.as_ref().map(|h| h.did.as_str()), Some("did:plc:bob"));

        // Stopping the sync loop aborts the active task and clears the slot.
        assert!(super::stop_sync_loop_handle(&mut slot));
        assert!(slot.is_none());
        assert!(bob_rx.await.is_err(), "stopped sync loop should abort");
        assert!(!super::stop_sync_loop_handle(&mut slot));

        // A finished task for the same DID is replaced on the next ensure call.
        slot = Some(crate::SyncLoopHandle {
            did: "did:plc:bob".to_string(),
            task: tokio::spawn(async {}),
        });
        // Wait for the trivial task to complete before calling ensure.
        while !slot.as_ref().unwrap().task.is_finished() {
            tokio::task::yield_now().await;
        }
        let restarted =
            super::ensure_sync_loop_handle(&mut slot, "did:plc:bob".to_string(), |_| {
                spawn_count += 1;
                tokio::spawn(async move {
                    std::future::pending::<()>().await;
                })
            });
        assert!(restarted);
        assert_eq!(spawn_count, 3);
        assert!(super::stop_sync_loop_handle(&mut slot));
    }
}
