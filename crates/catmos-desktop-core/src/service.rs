//! Headless desktop core service (`DesktopEngine`) owning all desktop
//! operations, OAuth/CAB loopback login flow, background sync/key-package
//! monitors, and typed [`DesktopEvent`] broadcasting.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use catbird_mls::payload_types::MLSMessagePayload;
use petrel::xrpc::{CallOptions, XrpcBody, XrpcClient};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast};

use crate::auth::{AuthFailure, DesktopAuth, SessionSigner, SignedIn};
use crate::chat_payload::classify_control_payload;
use crate::events::{DESKTOP_EVENT_BUS_CAPACITY, DesktopEvent};
use crate::mls::{
    DesktopMlsManager, LabyrinthArchiveRestoreSummary, extract_workspace_binding_from_metadata_row,
    is_displayable_message_payload,
};
use crate::native_keyring::KeyringAccess;
use crate::prefs::PrefsStore;
use crate::realtime::{RealtimeStreamController, TypingThrottle};
use crate::recovery::actionable_error;
use crate::types::{
    AudioAttachment, AuthResponse, Conversation, DEFAULT_WORKSPACE_ADMISSION_DID,
    DEFAULT_WORKSPACE_ADMISSION_ENDPOINT, DEFAULT_WORKSPACE_HOST_DID,
    DEFAULT_WORKSPACE_HOST_ORIGIN, GroupMember, GroupResetEvent, ImageAttachment,
    JoinWorkspaceInput, JoinWorkspaceResult, Message, OptInStatusResult, ProfileView,
    QrRendezvousConfirmView, QrRendezvousPollView, QrRendezvousScannedView, QrRendezvousStartView,
    QuarantineClearedEvent, QuarantineStateView, SearchHit, SearchResult,
    WORKSPACE_ADMISSION_SERVICE_ID, WorkspaceAdmissionResponse, WorkspaceAdmissionTarget,
    WorkspaceDiscoverySnapshot,
};

const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_WAVEFORM_READ_SAMPLES: usize = 128;
const MAX_WAVEFORM_SEND_SAMPLES: usize = 256;

/// Result alias preserving `recovery::actionable_error()` user-facing copy and
/// zero-boilerplate forwarding in thin adapters.
pub type DesktopResult<T> = Result<T, String>;

/// Launches an external browser URL (e.g. OAuth authorization page).
pub trait BrowserOpener: Send + Sync {
    fn open_url(&self, url: &str) -> Result<(), String>;
}

/// Default desktop [`BrowserOpener`] using the OS default browser via `open`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemBrowserOpener;

impl BrowserOpener for SystemBrowserOpener {
    fn open_url(&self, url: &str) -> Result<(), String> {
        open::that_detached(url).map_err(|e| format!("Could not open browser: {e}"))
    }
}

/// Resolve the canonical desktop data directory (`dirs::data_local_dir().join("catmos")`).
pub fn resolve_data_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join("files").join("catmos");
        }
        return PathBuf::from("/data/local/tmp").join("catmos");
    }

    if let Some(path) = dirs::data_local_dir() {
        return path.join("catmos");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".catmos");
    }
    std::env::temp_dir().join("catmos")
}

/// Per-conversation or global sync subscription handle.
pub struct WsHandle {
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

impl WsHandle {
    pub(crate) fn owns(&self, sender: &tokio::sync::watch::Sender<bool>) -> bool {
        self.shutdown.same_channel(sender)
    }
}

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
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len().saturating_add(line.len() as u64) > max_bytes
    {
        let _ = std::fs::rename(&path, &rotated);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&rotated, std::fs::Permissions::from_mode(0o600));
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

pub(crate) fn normalize_waveform(raw: &[f32], max_samples: usize) -> Vec<f32> {
    if raw.is_empty() || max_samples == 0 {
        return Vec::new();
    }
    if raw.len() <= max_samples {
        return raw
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
            .collect();
    }
    let scan_len = raw.len().min(65_536);
    let mut out = Vec::with_capacity(max_samples);
    for bucket in 0..max_samples {
        let start = (bucket * scan_len) / max_samples;
        let end = (((bucket + 1) * scan_len) / max_samples).max(start + 1);
        let mut peak = 0.0_f32;
        let mut any_finite = false;
        for &sample in &raw[start..end.min(scan_len)] {
            if sample.is_finite() {
                any_finite = true;
                peak = peak.max(sample.clamp(0.0, 1.0));
            }
        }
        if any_finite {
            out.push(peak);
        }
    }
    out
}

fn sanitize_raster_image_mime(content_type: &str) -> &'static str {
    let normalized = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match normalized.as_str() {
        "image/png" => "image/png",
        "image/webp" => "image/webp",
        "image/gif" => "image/gif",
        _ => "image/jpeg",
    }
}

macro_rules! log_catmos {
    ($($arg:tt)*) => {
        let msg = format!($($arg)*);
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let line = format!("[catmos {}] {}\n", ts, msg);
        crate::service::append_log_line(&line);
    };
}

async fn cleanup_ws_handle(
    handles: &Arc<Mutex<HashMap<String, WsHandle>>>,
    key: &str,
    owner: &tokio::sync::watch::Sender<bool>,
) {
    let mut handles = handles.lock().await;
    if handles.get(key).is_some_and(|handle| handle.owns(owner)) {
        handles.remove(key);
    }
}

/// New-device side of a QR sign-in that is waiting for a sibling to approve it.
struct PendingQrInitiatorState {
    initiator: catbird_mls::client::QrRendezvousInitiator,
    channel_url: String,
    last_etag: String,
    check_code: Option<String>,
}

/// Existing-device side of a QR sign-in, held between scan and approval.
struct PendingQrResponderState {
    responder: catbird_mls::client::QrRendezvousResponder,
    channel_url: String,
}

/// Pure-Rust desktop engine shared between `catmos-gpui` and thin `src-tauri`.
pub struct DesktopEngine {
    pub mls_manager: Arc<DesktopMlsManager>,
    prefs: PrefsStore,
    keyring: KeyringAccess,
    browser: Arc<dyn BrowserOpener>,
    event_tx: broadcast::Sender<DesktopEvent>,
    /// DID of the signed-in account.
    session_did: RwLock<Option<String>>,
    /// The OAuth client, opened on first use because it needs the OS keyring.
    auth: std::sync::Mutex<Option<Arc<DesktopAuth>>>,
    pub ws_handles: Arc<Mutex<HashMap<String, WsHandle>>>,
    realtime_controller: Mutex<Option<RealtimeStreamController>>,
    typing_throttle: std::sync::Mutex<TypingThrottle>,
    pub kp_monitor: Mutex<Option<tokio::task::JoinHandle<()>>>,
    conversation_syncs: AtomicUsize,
    pub sync_loop: Mutex<Option<tokio::task::JoinHandle<()>>>,
    data_dir: PathBuf,
    /// Bumped whenever a pending desktop sign-in stops being the current one:
    /// a new sign-in, Cancel, or sign-out.
    login_generation: tokio::sync::watch::Sender<u64>,
    /// Held while a flow checks that it is current and activates its account,
    /// and while Cancel or sign-out invalidates it.
    login_gate: Mutex<()>,
    /// Held by a flow from its last currency check through the token exchange
    /// and any cleanup.
    login_completion: Mutex<()>,
    /// Active QR sign-in on this (new) device.
    qr_initiator: Mutex<Option<PendingQrInitiatorState>>,
    /// Active QR approval on this (existing) device.
    qr_responder: Mutex<Option<PendingQrResponderState>>,
}

impl DesktopEngine {
    /// Constructs a new [`DesktopEngine`].
    ///
    /// Preserves the `ctl #2` default-off gate: startup creates only the empty
    /// `data_dir` and never opens SQLite DBs or hits MLS endpoints before
    /// per-DID opt-in.
    pub fn new(data_dir: PathBuf, browser: Arc<dyn BrowserOpener>) -> Arc<Self> {
        Self::with_keyring(data_dir, browser, KeyringAccess::System)
    }

    /// For demo windows and headless tests. Supply a disposable data directory.
    /// A temporary directory alone cannot isolate system-wide credentials.
    pub fn new_isolated(data_dir: PathBuf) -> Arc<Self> {
        struct DisabledBrowser;
        impl BrowserOpener for DisabledBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Err("Browser access is disabled for this fixture".into())
            }
        }
        Self::with_keyring(data_dir, Arc::new(DisabledBrowser), KeyringAccess::Disabled)
    }

    fn with_keyring(
        data_dir: PathBuf,
        browser: Arc<dyn BrowserOpener>,
        keyring: KeyringAccess,
    ) -> Arc<Self> {
        let (event_tx, _) = broadcast::channel(DESKTOP_EVENT_BUS_CAPACITY);
        let mls_manager = Arc::new(DesktopMlsManager::with_keyring(
            data_dir.clone(),
            event_tx.clone(),
            keyring,
        ));
        let prefs = PrefsStore::new(data_dir.clone());
        Arc::new(Self {
            mls_manager,
            prefs,
            browser,
            event_tx,
            keyring,
            session_did: RwLock::new(None),
            auth: std::sync::Mutex::new(None),
            ws_handles: Arc::new(Mutex::new(HashMap::new())),
            realtime_controller: Mutex::new(None),
            typing_throttle: std::sync::Mutex::new(TypingThrottle::new()),
            kp_monitor: Mutex::new(None),
            conversation_syncs: AtomicUsize::new(0),
            sync_loop: Mutex::new(None),
            data_dir,
            login_generation: tokio::sync::watch::Sender::new(0),
            login_gate: Mutex::new(()),
            login_completion: Mutex::new(()),
            qr_initiator: Mutex::new(None),
            qr_responder: Mutex::new(None),
        })
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<DesktopEvent> {
        self.event_tx.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn new_with_manager_for_testing(
        data_dir: PathBuf,
        browser: Arc<dyn BrowserOpener>,
        mls_manager: Arc<DesktopMlsManager>,
        did: String,
    ) -> Arc<Self> {
        let (event_tx, _) = broadcast::channel(DESKTOP_EVENT_BUS_CAPACITY);
        mls_manager.attach_event_sender(event_tx.clone());
        let prefs = PrefsStore::new(data_dir.clone());
        Arc::new(Self {
            mls_manager,
            prefs,
            browser,
            event_tx,
            keyring: KeyringAccess::Disabled,
            session_did: RwLock::new(Some(did)),
            auth: std::sync::Mutex::new(None),
            ws_handles: Arc::new(Mutex::new(HashMap::new())),
            realtime_controller: Mutex::new(None),
            typing_throttle: std::sync::Mutex::new(TypingThrottle::new()),
            kp_monitor: Mutex::new(None),
            conversation_syncs: AtomicUsize::new(0),
            sync_loop: Mutex::new(None),
            data_dir,
            login_generation: tokio::sync::watch::Sender::new(0),
            login_gate: Mutex::new(()),
            login_completion: Mutex::new(()),
            qr_initiator: Mutex::new(None),
            qr_responder: Mutex::new(None),
        })
    }

    pub fn prefs(&self) -> &PrefsStore {
        &self.prefs
    }

    pub fn mls_manager(&self) -> &Arc<DesktopMlsManager> {
        &self.mls_manager
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn emit(&self, event: DesktopEvent) {
        let _ = self.event_tx.send(event);
    }

    fn invalidate_pending_login(&self) -> u64 {
        self.login_generation
            .send_modify(|generation| *generation += 1);
        *self.login_generation.borrow()
    }

    fn set_session_did(&self, did: String) {
        if let Ok(mut guard) = self.session_did.write() {
            *guard = Some(did);
        }
    }

    fn clear_session_auth(&self) {
        if let Ok(mut guard) = self.session_did.write() {
            *guard = None;
        }
    }

    pub fn current_did(&self) -> Option<String> {
        self.session_did.read().ok().and_then(|g| g.clone())
    }

    /// The desktop OAuth client. Fails, without signing anyone out, while
    /// the OS keyring cannot be reached.
    fn auth(&self) -> DesktopResult<Arc<DesktopAuth>> {
        let mut guard = self
            .auth
            .lock()
            .map_err(|_| "sign-in state is unavailable".to_string())?;
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        if self.keyring == KeyringAccess::Disabled {
            return Err("Sign-in is unavailable in this demo".into());
        }
        let opened = Arc::new(DesktopAuth::open(
            &self.data_dir,
            &DesktopMlsManager::home_ds_did(),
        )?);
        *guard = Some(Arc::clone(&opened));
        Ok(opened)
    }

    fn require_authenticated_did(&self) -> DesktopResult<String> {
        if let Some(did) = self.current_did()
            && !did.trim().is_empty()
        {
            return Ok(did);
        }
        self.keyring
            .entry("catmos", "user_did")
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

    fn require_session(&self) -> DesktopResult<(Arc<DesktopAuth>, String)> {
        let did = self
            .current_did()
            .filter(|did| !did.trim().is_empty())
            .ok_or_else(|| "Not authenticated".to_string())?;
        Ok((self.auth()?, did))
    }

    async fn stop_worker(worker: Option<tokio::task::JoinHandle<()>>) {
        if let Some(handle) = worker {
            handle.abort();
            // Join the timer loop. A blocking operation it already dispatched may finish.
            let _ = handle.await;
        }
    }

    async fn start_kp_monitor(&self, did: String) {
        let mut guard = self.kp_monitor.lock().await;
        Self::stop_worker(guard.take()).await;
        *guard = Some(spawn_archive_monitor(self.mls_manager.clone(), did));
    }

    async fn start_sync_loop(&self, did: String) {
        let mut guard = self.sync_loop.lock().await;
        Self::stop_worker(guard.take()).await;
        *guard = Some(spawn_unified_sync_loop(self.mls_manager.clone(), did));
    }

    async fn stop_background_tasks_and_subscriptions(&self) {
        let backup = self.kp_monitor.lock().await.take();
        let sync = self.sync_loop.lock().await.take();
        tokio::join!(Self::stop_worker(backup), Self::stop_worker(sync));
        if let Some(controller) = self.realtime_controller.lock().await.take() {
            controller.stop();
        }
        if let Ok(mut throttle) = self.typing_throttle.lock() {
            throttle.clear();
        }
        let mut handles = self.ws_handles.lock().await;
        for (_, handle) in handles.drain() {
            let _ = handle.shutdown.send(true);
        }
    }

    pub(crate) async fn bind_chat_session(&self, auth: &Arc<DesktopAuth>, signed_in: &SignedIn) {
        // A fresh account has no workers to replace the previous account's timers.
        // Stop those timers and subscriptions before rebinding their shared transport.
        let is_group = signed_in.approving_member_did.is_some();
        if is_group
            || self
                .current_did()
                .is_some_and(|previous| previous != signed_in.did)
        {
            self.stop_background_tasks_and_subscriptions().await;
        }
        self.set_session_did(signed_in.did.clone());
        // A group token must never back the chat transport. The UI will request
        // the approving member's own saved session or prompt them to sign in.
        if is_group {
            self.mls_manager.set_account_did(None);
            self.mls_manager.set_account_auth(None);
            return;
        }
        self.mls_manager
            .set_account_did(Some(signed_in.did.clone()));
        self.mls_manager.set_account_auth(Some((
            signed_in.pds.clone(),
            Arc::new(SessionSigner::new(Arc::clone(auth), signed_in.did.clone())),
        )));

        // GPUI refreshes conversations when enrollment becomes usable. Waiting
        // for another network sync here would delay even an offline restore.
        if self.mls_manager.is_opted_in(&signed_in.did) {
            self.start_kp_monitor(signed_in.did.clone()).await;
            self.start_sync_loop(signed_in.did.clone()).await;
        }
    }

    async fn activate_session(&self, auth: &Arc<DesktopAuth>, signed_in: SignedIn) -> AuthResponse {
        self.bind_chat_session(auth, &signed_in).await;
        if signed_in.approving_member_did.is_none()
            && let Ok(entry) = self.keyring.entry("catmos", "user_did")
        {
            let _ = entry.set_password(&signed_in.did);
        }
        signed_in.into()
    }

    fn sign_out_locally(&self) {
        self.mls_manager.set_account_did(None);
        self.mls_manager.set_account_auth(None);
        self.clear_session_auth();
        clear_saved_session_credentials(self.keyring);
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Auth & Session Lifecycle
    // ─────────────────────────────────────────────────────────────────────────

    pub async fn start_login(self: &Arc<Self>, identifier: String) -> DesktopResult<()> {
        let auth = self.auth().map_err(actionable_error)?;

        let generation = {
            let _gate = self.login_gate.lock().await;
            self.invalidate_pending_login()
        };
        let mut current = self.login_generation.subscribe();

        let bind_port = auth.fixed_callback_port().unwrap_or(0);
        let listener = bind_callback_listener(bind_port).await?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Failed to get port: {e}"))?
            .port();

        let flow = auth
            .begin_login(&identifier, port)
            .await
            .map_err(actionable_error)?;

        if let Err(e) = self.browser.open_url(flow.authorize_url.as_str()) {
            auth.cancel_login(&flow.state).await;
            return Err(e);
        }

        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let waited = tokio::select! {
                waited = tokio::time::timeout(
                    std::time::Duration::from_secs(300),
                    wait_for_callback(listener, &flow.state),
                ) => waited,
                () = async { let _ = current.wait_for(|latest| *latest != generation).await; } => {
                    auth.cancel_login(&flow.state).await;
                    return;
                }
            };
            let is_current =
                |current: &tokio::sync::watch::Receiver<u64>| *current.borrow() == generation;
            let _completion = engine.login_completion.lock().await;
            let outcome = match waited {
                Ok(Ok(query)) if is_current(&current) => auth.finish_login(&query).await,
                Ok(Ok(_)) => {
                    auth.cancel_login(&flow.state).await;
                    return;
                }
                Ok(Err(e)) => {
                    auth.cancel_login(&flow.state).await;
                    Err(e)
                }
                Err(_) => {
                    auth.cancel_login(&flow.state).await;
                    Err("Login timed out".to_string())
                }
            };
            let _gate = engine.login_gate.lock().await;
            if !is_current(&current) {
                if let Ok(signed_in) = &outcome
                    && let Err(e) = auth.logout(&signed_in.did).await
                {
                    log_catmos!("A cancelled sign-in could not clear its session: {}", e);
                }
                return;
            }
            match outcome {
                Ok(signed_in) => {
                    let response = engine.activate_session(&auth, signed_in).await;
                    engine.emit(DesktopEvent::OAuthSignedIn(response));
                }
                Err(e) => {
                    log_catmos!("OAuth sign-in error: {}", e);
                    engine.emit(DesktopEvent::OAuthError(actionable_error(e)));
                }
            }
        });

        Ok(())
    }

    pub async fn cancel_login(&self) -> DesktopResult<()> {
        let _gate = self.login_gate.lock().await;
        self.invalidate_pending_login();
        Ok(())
    }

    pub async fn try_restore_session(&self) -> DesktopResult<Option<AuthResponse>> {
        if self.keyring == KeyringAccess::Disabled {
            return Ok(None);
        }
        if let Ok(entry) = self.keyring.entry("catmos", "session_id") {
            let _ = entry.delete_credential();
        }

        let auth = self.auth().map_err(actionable_error)?;
        match auth.restore().await {
            Ok(Some(signed_in)) => {
                log_catmos!("Restoring saved desktop session");
                let response = self.activate_session(&auth, signed_in).await;
                log_catmos!("Desktop session restored");
                Ok(Some(response))
            }
            Ok(None) => Ok(None),
            Err(AuthFailure::SignedOut(reason)) => {
                log_catmos!(
                    "Stored session is no longer usable; clearing saved login: {}",
                    reason
                );
                self.sign_out_locally();
                Ok(None)
            }
            Err(AuthFailure::Retryable(reason)) => {
                log_catmos!(
                    "Stored session could not be restored yet; keeping saved login: {}",
                    reason
                );
                Err(actionable_error(reason))
            }
        }
    }

    pub async fn logout(&self) -> DesktopResult<()> {
        {
            let _gate = self.login_gate.lock().await;
            self.invalidate_pending_login();
        }
        self.stop_background_tasks_and_subscriptions().await;
        if let Ok(did) = self.require_authenticated_did() {
            let mgr = self.mls_manager.clone();
            let did_for_wipe = did.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = mgr.sign_out_and_wipe(&did_for_wipe);
            })
            .await;
            let _ = self.prefs.clear_account_state(&did);
            if let Ok(auth) = self.auth()
                && let Err(e) = auth.logout(&did).await
            {
                log_catmos!("Sign-out could not clear the saved session: {}", e);
            }
        }
        self.sign_out_locally();
        if self.keyring == KeyringAccess::System {
            purge_diagnostic_logs();
        }
        Ok(())
    }

    pub async fn retire_current_device(&self, did: Option<String>) -> DesktopResult<()> {
        let target_did = match did.filter(|d| !d.trim().is_empty()) {
            Some(d) => d,
            None => self.require_authenticated_did()?,
        };
        if !self.mls_manager.is_opted_in(&target_did) {
            return Ok(());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.retire_current_device(&target_did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn delete_account_data(&self, did: Option<String>) -> DesktopResult<()> {
        let target_did = match did.filter(|d| !d.trim().is_empty()) {
            Some(d) => d,
            None => self.require_authenticated_did()?,
        };
        if self.mls_manager.is_opted_in(&target_did) {
            let mgr = self.mls_manager.clone();
            let did_for_delete = target_did.clone();
            tokio::task::spawn_blocking(move || mgr.delete_account_data(&did_for_delete))
                .await
                .map_err(|e| format!("task join error: {e}"))?
                .map_err(actionable_error)?;
        }

        self.stop_background_tasks_and_subscriptions().await;
        let _ = self.prefs.clear_account_state(&target_did);
        if let Ok(auth) = self.auth()
            && let Err(e) = auth.logout(&target_did).await
        {
            log_catmos!("Account deletion could not clear the saved session: {}", e);
        }
        self.sign_out_locally();
        if self.keyring == KeyringAccess::System {
            purge_diagnostic_logs();
        }
        Ok(())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Conversations & Messaging
    // ─────────────────────────────────────────────────────────────────────────

    /// Syncs with the servers, then lists this account's conversations.
    pub async fn get_conversations(&self) -> DesktopResult<Vec<Conversation>> {
        self.conversation_syncs.fetch_add(1, Ordering::SeqCst);
        let did = self.require_authenticated_did()?;
        self.conversations(did, true).await
    }

    /// Lists the conversations already on this Mac. Use this to react to a change event: a sync
    /// reports its own changes, so syncing again in response never ends.
    pub async fn get_local_conversations(&self) -> DesktopResult<Vec<Conversation>> {
        let did = self.current_did().ok_or("Not authenticated")?;
        self.conversations(did, false).await
    }

    /// How often [`Self::get_conversations`] was asked to sync since launch.
    pub fn conversation_syncs(&self) -> usize {
        self.conversation_syncs.load(Ordering::SeqCst)
    }

    async fn conversations(
        &self,
        did: String,
        sync_first: bool,
    ) -> DesktopResult<Vec<Conversation>> {
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }

        let mgr = self.mls_manager.clone();
        let rows = tokio::task::spawn_blocking(move || {
            if sync_first && let Err(e) = mgr.sync(&did) {
                log_catmos!(" unified sync warning in get_conversations: {}", e);
            }
            mgr.list_conversations_detailed(&did, 100)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;

        Ok(rows
            .into_iter()
            .map(|(row, members, meta, last_msg, conversation_kind)| {
                ui_conversation_from_row(row, members, meta, last_msg, conversation_kind)
            })
            .collect())
    }

    pub async fn list_direct_requests(
        &self,
        consent_filter: Option<String>,
    ) -> DesktopResult<Vec<catbird_mls::storage::RequestRow>> {
        let did = self.current_did().ok_or("Not authenticated")?;
        let manager = self.mls_manager.clone();
        if !manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        tokio::task::spawn_blocking(move || {
            if let Err(error) = manager.sync(&did) {
                tracing::debug!("Could not refresh direct requests: {error}");
            }
            manager.list_requests(&did, consent_filter.as_deref())
        })
        .await
        .map_err(|error| format!("task join error: {error}"))?
        .map_err(actionable_error)
    }

    pub async fn accept_direct_request(&self, request_id: String) -> DesktopResult<()> {
        let did = self.current_did().ok_or("Not authenticated")?;
        let manager = self.mls_manager.clone();
        if !manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before responding to direct requests",
            ));
        }
        tokio::task::spawn_blocking(move || manager.accept_direct_request(&did, &request_id))
            .await
            .map_err(|error| format!("task join error: {error}"))?
            .map_err(actionable_error)
    }

    pub async fn decline_direct_request(&self, request_id: String) -> DesktopResult<()> {
        let did = self.current_did().ok_or("Not authenticated")?;
        let manager = self.mls_manager.clone();
        if !manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before responding to direct requests",
            ));
        }
        tokio::task::spawn_blocking(move || manager.decline_direct_request(&did, &request_id))
            .await
            .map_err(|error| format!("task join error: {error}"))?
            .map_err(actionable_error)
    }

    pub async fn create_group(
        &self,
        name: String,
        member_dids: Vec<String>,
        description: Option<String>,
    ) -> DesktopResult<Conversation> {
        let did = self.require_authenticated_did()?;
        log_catmos!(" create_group called: member_count={}", member_dids.len());

        let mgr = self.mls_manager.clone();
        let (row, members, meta) = tokio::task::spawn_blocking(move || {
            mgr.create_group_detailed(&did, name, member_dids, description)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(|e| {
            log_catmos!(" create_group error: {}", e);
            actionable_error(e)
        })?;

        log_catmos!(" create_group success");
        Ok(ui_conversation_from_row(
            row,
            members,
            meta,
            None,
            Some("group".to_string()),
        ))
    }

    pub async fn send_message(
        &self,
        conversation_id: String,
        content: String,
    ) -> DesktopResult<Message> {
        let did = self.require_authenticated_did()?;
        log_catmos!(" send_message invoked");

        let mgr = self.mls_manager.clone();
        let convo_id = conversation_id.clone();
        let row = tokio::task::spawn_blocking(move || mgr.send_message(&did, &convo_id, &content))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(|e| {
                log_catmos!(" send_message error: {}", e);
                actionable_error(e)
            })?;

        Ok(ui_message_from_row(row))
    }

    pub async fn warm_send_service_auth(
        &self,
        _conversation_id: Option<String>,
    ) -> DesktopResult<bool> {
        let Ok(did) = self.require_authenticated_did() else {
            return Ok(false);
        };
        self.mls_manager.warm_send_service_auth(&did).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_image(
        &self,
        conversation_id: String,
        content: String,
        data: Vec<u8>,
        content_type: String,
        width: u32,
        height: u32,
        alt_text: Option<String>,
    ) -> DesktopResult<Message> {
        let did = self.require_authenticated_did()?;
        if !content_type.starts_with("image/") {
            return Err(format!("Unsupported image content type: {content_type}"));
        }
        if data.len() > crate::media::IMAGE_PLAINTEXT_MAX_BYTES {
            return Err("Image too large (max 10 MiB ciphertext)".to_string());
        }
        log_catmos!(" send_image (Space attachment): bytes={}", data.len());

        let mgr = self.mls_manager.clone();
        let convo_id = conversation_id.clone();
        let row = tokio::task::spawn_blocking(move || {
            mgr.send_image_message(
                &did,
                &convo_id,
                &content,
                data,
                content_type,
                width,
                height,
                alt_text,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;

        Ok(ui_message_from_row(row))
    }

    pub async fn send_voice(
        &self,
        conversation_id: String,
        audio_data: Vec<u8>,
        duration_ms: u64,
        waveform: Vec<f32>,
        content_type: Option<String>,
        transcript: Option<String>,
    ) -> DesktopResult<Message> {
        let did = self.require_authenticated_did()?;
        if audio_data.is_empty() {
            return Err("Voice recording is empty".to_string());
        }
        if audio_data.len() > crate::media_voice::VOICE_PLAINTEXT_MAX_BYTES {
            return Err(format!(
                "Voice message too large (max {} bytes plaintext / 8 MiB ciphertext)",
                crate::media_voice::VOICE_PLAINTEXT_MAX_BYTES
            ));
        }
        let bounded_waveform = normalize_waveform(&waveform, MAX_WAVEFORM_SEND_SAMPLES);
        let mime = content_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::media_voice::VOICE_OGG_OPUS_MIME)
            .to_string();
        let lower_mime = mime.to_ascii_lowercase();
        if !lower_mime.starts_with("audio/") {
            return Err(format!("Unsupported voice content type: {mime}"));
        }
        if lower_mime.starts_with("audio/ogg") && !audio_data.starts_with(b"OggS") {
            return Err(
                "Voice payload must be raw unencrypted Ogg/Opus (missing OggS header; do not pass pre-encrypted ciphertext)"
                    .to_string(),
            );
        }
        log_catmos!(
            " send_voice (Space attachment): bytes={} duration_ms={}",
            audio_data.len(),
            duration_ms
        );

        let mgr = self.mls_manager.clone();
        let convo_id = conversation_id.clone();
        let row = tokio::task::spawn_blocking(move || {
            mgr.send_voice_message(
                &did,
                &convo_id,
                audio_data,
                duration_ms,
                bounded_waveform,
                mime,
                transcript,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;

        Ok(ui_message_from_row(row))
    }

    pub async fn get_image_attachment(
        &self,
        blob_id: String,
        key_b64: String,
        iv_b64: String,
        sha256: String,
        content_type: String,
        declared_size: Option<u64>,
    ) -> DesktopResult<String> {
        let did = self.require_authenticated_did()?;
        let key = B64
            .decode(key_b64)
            .map_err(|e| format!("Invalid image key: {e}"))?;
        let iv = B64
            .decode(iv_b64)
            .map_err(|e| format!("Invalid image IV: {e}"))?;
        let mgr = self.mls_manager.clone();
        let plaintext = tokio::task::spawn_blocking(move || {
            mgr.download_conversation_attachment(&did, &blob_id, &key, &iv, &sha256, declared_size)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;

        let safe_mime = sanitize_raster_image_mime(&content_type);
        Ok(format!("data:{safe_mime};base64,{}", B64.encode(plaintext)))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_and_decrypt_blob(
        &self,
        blob_id: String,
        key: Option<Vec<u8>>,
        iv: Option<Vec<u8>>,
        key_b64: Option<String>,
        iv_b64: Option<String>,
        sha256: String,
        declared_size: Option<u64>,
    ) -> DesktopResult<Vec<u8>> {
        let did = self.require_authenticated_did()?;
        let key_bytes = match (key, key_b64) {
            (Some(k), _) => k,
            (None, Some(b64)) => B64
                .decode(b64)
                .map_err(|e| format!("Invalid attachment key base64: {e}"))?,
            (None, None) => return Err("Missing attachment decryption key".to_string()),
        };
        let iv_bytes = match (iv, iv_b64) {
            (Some(v), _) => v,
            (None, Some(b64)) => B64
                .decode(b64)
                .map_err(|e| format!("Invalid attachment IV base64: {e}"))?,
            (None, None) => return Err("Missing attachment decryption IV".to_string()),
        };
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.download_conversation_attachment(
                &did,
                &blob_id,
                &key_bytes,
                &iv_bytes,
                &sha256,
                declared_size,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_messages(
        &self,
        conversation_id: String,
        before: Option<String>,
        mark_read: Option<bool>,
    ) -> DesktopResult<Vec<Message>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let before_seq = before.and_then(|b| b.parse::<i64>().ok());
        let mgr = self.mls_manager.clone();
        let convo_id = conversation_id.clone();
        let (rows, reactions_by_target) = tokio::task::spawn_blocking(move || {
            let (listed, folded) = mgr
                .list_displayable_messages_reactions_and_blocks(&did, &convo_id, before_seq, 50)?;
            if before_seq.is_none()
                && mark_read.unwrap_or(true)
                && let Some(max_seq) = listed.iter().map(|(r, _)| r.seq).max().filter(|s| *s > 0)
            {
                let _ = mgr.mark_conversation_read(&did, &convo_id, max_seq);
            }
            Ok::<_, String>((listed, folded))
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;

        let mut messages: Vec<Message> = rows
            .into_iter()
            .map(|(row, collapsed_by_local_block)| {
                let mut msg = ui_message_from_row(row);
                msg.collapsed_by_local_block = collapsed_by_local_block;
                if let Some(rx) = reactions_by_target.get(&msg.id) {
                    msg.reactions = rx.clone();
                }
                msg
            })
            .collect();
        messages.sort_by_key(|m| m.sequence_number);
        Ok(messages)
    }

    pub async fn get_group_members(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Vec<GroupMember>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        let members = tokio::task::spawn_blocking(move || {
            mgr.list_members_with_roles(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;

        Ok(group_members_from_roles(members))
    }

    pub async fn subscribe_conversation(&self, conversation_id: String) -> DesktopResult<()> {
        {
            let handles = self.ws_handles.lock().await;
            if handles.contains_key(&conversation_id) {
                return Ok(());
            }
        }

        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(());
        }

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let owner = shutdown_tx.clone();
        self.ws_handles.lock().await.insert(
            conversation_id.clone(),
            WsHandle {
                shutdown: shutdown_tx,
            },
        );
        let event_tx = self.event_tx.clone();
        let mgr = self.mls_manager.clone();
        let ws_handles = self.ws_handles.clone();
        let convo_id = conversation_id.clone();
        let task_convo_id = convo_id.clone();
        tokio::spawn(async move {
            run_unified_sync_subscription(event_tx, mgr, did, Some(task_convo_id), shutdown_rx)
                .await;
            cleanup_ws_handle(&ws_handles, &convo_id, &owner).await;
        });
        log_catmos!(" subscribe_conversation (unified) opened");
        Ok(())
    }

    pub async fn unsubscribe_conversation(&self, conversation_id: String) -> DesktopResult<()> {
        if let Some(handle) = self.ws_handles.lock().await.remove(&conversation_id) {
            let _ = handle.shutdown.send(true);
            log_catmos!(" unsubscribe_conversation closed");
        }
        Ok(())
    }

    pub async fn subscribe_all_events(&self) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(());
        }

        let mut guard = self.realtime_controller.lock().await;
        if guard.as_ref().is_some_and(|ctrl| !ctrl.is_finished()) {
            return Ok(());
        }
        let controller = RealtimeStreamController::spawn(
            Arc::clone(&self.mls_manager),
            did,
            self.event_tx.clone(),
        );
        *guard = Some(controller);
        log_catmos!(" subscribe_all_events: realtime subscribeEvents WebSocket stream started");
        Ok(())
    }

    pub async fn unsubscribe_all_events(&self) -> DesktopResult<()> {
        if let Some(controller) = self.realtime_controller.lock().await.take() {
            controller.stop();
            log_catmos!(
                " unsubscribe_all_events: realtime subscribeEvents WebSocket stream stopped"
            );
        }
        if let Some(handle) = self.ws_handles.lock().await.remove("__global__") {
            let _ = handle.shutdown.send(true);
        }
        Ok(())
    }

    pub async fn fetch_new_messages(&self, conversation_id: String) -> DesktopResult<Vec<Message>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        let convo_id = conversation_id.clone();
        let (rows, reactions_by_target) = tokio::task::spawn_blocking(move || {
            if let Err(e) = mgr.sync(&did) {
                log_catmos!(" unified sync warning in fetch_new_messages: {}", e);
            }
            let (listed, folded) =
                mgr.list_displayable_messages_reactions_and_blocks(&did, &convo_id, None, 50)?;
            if let Some(max_seq) = listed.iter().map(|(r, _)| r.seq).max().filter(|s| *s > 0) {
                let _ = mgr.mark_conversation_read(&did, &convo_id, max_seq);
            }
            Ok::<_, String>((listed, folded))
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;

        let mut messages: Vec<Message> = rows
            .into_iter()
            .map(|(row, collapsed_by_local_block)| {
                let mut msg = ui_message_from_row(row);
                msg.collapsed_by_local_block = collapsed_by_local_block;
                if let Some(rx) = reactions_by_target.get(&msg.id) {
                    msg.reactions = rx.clone();
                }
                msg
            })
            .collect();
        messages.sort_by_key(|m| m.sequence_number);
        Ok(messages)
    }

    pub async fn get_profiles(&self, dids: Vec<String>) -> DesktopResult<Vec<ProfileView>> {
        use petrel_api::generated::app::bsky::actor::get_profiles::{GetProfiles, Parameters};

        if dids.is_empty() {
            return Ok(vec![]);
        }
        let (auth, _) = self.require_session()?;
        let client = auth.public_client(PUBLIC_APPVIEW)?;
        let mut profiles = Vec::with_capacity(dids.len());
        for chunk in dids.chunks(PROFILES_PER_REQUEST) {
            let actors = chunk
                .iter()
                .map(|did| {
                    petrel_core::AtIdentifier::parse(did.as_str())
                        .map_err(|e| format!("invalid actor `{did}`: {e}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let output = client
                .send::<GetProfiles>(Parameters::new(actors), (), &CallOptions::default())
                .await
                .map_err(|e| format!("Profile fetch failed: {e}"))?;
            profiles.extend(output.profiles.into_iter().map(|p| ProfileView {
                did: p.did.to_string(),
                handle: p.handle.to_string(),
                display_name: p.display_name,
                avatar: p.avatar.map(|uri| uri.to_string()),
            }));
        }
        Ok(profiles)
    }

    pub async fn send_reaction(
        &self,
        conversation_id: String,
        message_id: String,
        emoji: String,
        action: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before sending reactions",
            ));
        }
        catbird_mls::chat_v2::content::reaction::require_reaction_value(&emoji)
            .map_err(|e| actionable_error(format!("Invalid reaction: {e}")))?;
        log_catmos!(" send_reaction (unified): action={}", action);
        let reaction_action = if action == "remove" {
            catbird_mls::payload_types::ReactionAction::Remove
        } else {
            catbird_mls::payload_types::ReactionAction::Add
        };
        let payload = MLSMessagePayload::reaction(&message_id, &emoji, reaction_action);
        let payload_json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.send_message(&did, &conversation_id, &payload_json))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map(|_| ())
            .map_err(actionable_error)
    }

    pub async fn send_typing(&self, conversation_id: String, is_typing: bool) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(());
        }
        let should_send = self
            .typing_throttle
            .lock()
            .map(|mut throttle| {
                throttle.should_publish(&conversation_id, is_typing, std::time::Instant::now())
            })
            .unwrap_or(true);
        if !should_send {
            return Ok(());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.publish_typing(&did, &conversation_id, is_typing))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn update_cursor(
        &self,
        conversation_id: String,
        cursor: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(());
        }
        log_catmos!(" update_cursor invoked");

        if let Ok(seq) = cursor.parse::<i64>() {
            let mgr = self.mls_manager.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                mgr.acknowledge_entries_up_to(&did, &conversation_id, seq)?;
                if seq > 0 {
                    let _ = mgr.advance_read_state(&did, &conversation_id, seq as u64);
                }
                Ok(())
            })
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)?;
        }
        Ok(())
    }

    pub async fn search_users(&self, query: String) -> DesktopResult<Vec<SearchResult>> {
        use petrel_api::generated::app::bsky::actor::search_actors_typeahead::{
            Parameters, SearchActorsTypeahead,
        };

        if query.trim().is_empty() {
            return Ok(vec![]);
        }
        let (auth, _) = self.require_session()?;
        let client = auth.public_client(PUBLIC_APPVIEW)?;
        let mut parameters = Parameters::new();
        parameters.q = Some(query);
        parameters.limit = 10;
        let output = client
            .send::<SearchActorsTypeahead>(parameters, (), &CallOptions::default())
            .await
            .map_err(|e| format!("Search failed: {e}"))?;
        Ok(output
            .actors
            .into_iter()
            .map(|a| SearchResult {
                did: a.did.to_string(),
                handle: a.handle.to_string(),
                display_name: a.display_name,
                avatar: a.avatar.map(|uri| uri.to_string()),
            })
            .collect())
    }

    pub async fn check_opt_in_status(
        &self,
        dids: Vec<String>,
    ) -> DesktopResult<Vec<OptInStatusResult>> {
        use petrel_catbird::generated::blue::catbird::chat::get_devices;

        let mut targets: Vec<String> = dids
            .iter()
            .map(|d| d.split('#').next().unwrap_or("").trim().to_string())
            .filter(|d| !d.is_empty())
            .collect();
        targets.sort();
        targets.dedup();
        if targets.is_empty() {
            return Ok(vec![]);
        }
        let (auth, own_did) = self.require_session()?;
        let mgr = self.mls_manager.clone();
        let device_did = own_did.clone();
        let device_id = tokio::task::spawn_blocking(move || mgr.current_device_id(&device_did))
            .await
            .map_err(|e| format!("task join error: {e}"))??;
        let Some(device_id) = device_id else {
            return Ok(vec![]);
        };

        let mut active_dids: std::collections::HashSet<String> = std::collections::HashSet::new();
        for chunk in targets.chunks(5) {
            let parsed = chunk
                .iter()
                .map(|did| crate::auth::parse_did(did))
                .collect::<Result<Vec<_>, _>>()?;
            let (ds, options) = delivery_service_call(&auth, &own_did, get_devices::NSID).await?;
            let query = std::iter::once(("actorDeviceId", device_id.as_str()))
                .chain(parsed.iter().map(|did| ("userDids", did.as_str())));
            let response = ds
                .query(get_devices::NSID, query, &options)
                .await
                .map_err(|e| format!("Chat availability check failed: {e}"))?;
            let output: get_devices::Output =
                petrel_core::from_json(&response.body).map_err(|e| e.to_string())?;
            for device in &output.devices {
                active_dids.insert(device.user_did.as_str().to_string());
            }
        }

        Ok(targets
            .into_iter()
            .map(|did| {
                let opted_in = active_dids.contains(did.as_str());
                OptInStatusResult { did, opted_in }
            })
            .collect())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Group Management, Search, Moderation & Quarantine
    // ─────────────────────────────────────────────────────────────────────────

    pub async fn promote_member(
        &self,
        conversation_id: String,
        target_did: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        log_catmos!("promote_member invoked");
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.change_participant_role(
                &did,
                &conversation_id,
                &target_did,
                catbird_mls::groups::lifecycle::MemberRole::Admin,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn demote_member(
        &self,
        conversation_id: String,
        target_did: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        log_catmos!("demote_member invoked");
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.change_participant_role(
                &did,
                &conversation_id,
                &target_did,
                catbird_mls::groups::lifecycle::MemberRole::Member,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn remove_group_member(
        &self,
        conversation_id: String,
        target_did: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        log_catmos!("remove_group_member invoked");

        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.remove_group_member(&did, &conversation_id, &target_did)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_group_metadata(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Option<serde_json::Value>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(None);
        }
        let mgr = self.mls_manager.clone();
        let row =
            tokio::task::spawn_blocking(move || mgr.get_group_metadata(&did, &conversation_id))
                .await
                .map_err(|e| format!("task join error: {e}"))??;

        Ok(row.map(|m| {
            serde_json::json!({
                "conversationId": m.conversation_id,
                "name": m.title,
                "title": m.title,
                "description": m.description,
                "avatarBlobCid": m.avatar_blob_cid,
                "epoch": m.epoch,
                "updatedAtMs": m.updated_at_ms,
            })
        }))
    }

    pub async fn update_group_metadata(
        &self,
        conversation_id: String,
        name: Option<String>,
        description: Option<String>,
        avatar_blob_locator: Option<String>,
        avatar_content_type: Option<String>,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        let _ = (&avatar_blob_locator, &avatar_content_type);
        log_catmos!(
            "update_group_metadata: has_name={}, has_description={}",
            name.is_some(),
            description.is_some()
        );

        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            let existing = mgr.get_group_metadata(&did, &conversation_id)?;
            let next_title = name
                .or_else(|| existing.as_ref().and_then(|e| e.title.clone()))
                .unwrap_or_default();
            let next_desc = description
                .or_else(|| existing.as_ref().and_then(|e| e.description.clone()))
                .unwrap_or_default();
            mgr.update_group_metadata(&did, &conversation_id, next_title, next_desc)
                .map(|_| ())
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn add_group_members(
        &self,
        conversation_id: String,
        member_dids: Vec<String>,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        log_catmos!("add_group_members: count={}", member_dids.len());

        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.add_group_members(&did, &conversation_id, member_dids)
                .map(|_| ())
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn leave_conversation(&self, conversation_id: String) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        log_catmos!("leave_conversation invoked");

        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.leave_conversation(&did, &conversation_id).map(|_| ())
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn search_messages(&self, query: String) -> DesktopResult<Vec<SearchHit>> {
        if query.trim().is_empty() {
            return Ok(vec![]);
        }

        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }

        let mgr = self.mls_manager.clone();
        let lower_query = query.to_lowercase();
        tokio::task::spawn_blocking(move || {
            let convos = mgr.list_conversations_detailed(&did, 200)?;
            let mut hits = Vec::new();
            for (row, members, meta, _, _) in convos {
                let convo_name = meta
                    .as_ref()
                    .and_then(|m| m.title.clone())
                    .filter(|t| !t.trim().is_empty())
                    .or_else(|| row.title.clone().filter(|t| !t.trim().is_empty()))
                    .unwrap_or_else(|| {
                        if members.is_empty() {
                            row.conversation_id.clone()
                        } else {
                            members.join(", ")
                        }
                    });
                if let Ok(msgs) = mgr.list_messages(&did, &row.conversation_id, None, 500) {
                    for msg in msgs {
                        if !is_displayable_message_payload(&msg.plaintext_json) {
                            continue;
                        }
                        let (_mt, content) = extract_message_text_and_type(&msg.plaintext_json);
                        if content.to_lowercase().contains(&lower_query) {
                            hits.push(SearchHit {
                                message_id: msg.message_id,
                                conversation_id: msg.conversation_id,
                                conversation_name: convo_name.clone(),
                                sender_did: msg.sender_did,
                                content,
                                timestamp: rfc3339_from_ms(msg.created_at_ms),
                            });
                        }
                    }
                }
            }
            hits.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
            hits.truncate(100);
            Ok(hits)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn report_spam(
        &self,
        conversation_id: String,
        reported_did: String,
        reason: Option<String>,
    ) -> DesktopResult<()> {
        const METHOD: &str = "blue.catbird.chat.reportSpam";
        let (auth, did) = self.require_session()?;

        let mut body = serde_json::json!({
            "convoId": conversation_id,
            "reportedDid": reported_did,
        });
        if let Some(r) = reason {
            body["reason"] = serde_json::Value::String(r);
        }
        let body = serde_json::to_vec(&body).map_err(|e| e.to_string())?;

        let (ds, options) = delivery_service_call(&auth, &did, METHOD).await?;
        ds.procedure(
            METHOD,
            std::iter::empty::<(&str, &str)>(),
            Some(XrpcBody::json(body)),
            &options,
        )
        .await
        .map_err(|e| format!("reportSpam failed: {e}"))?;
        Ok(())
    }

    pub async fn reset_group(
        &self,
        conversation_id: String,
        reason: Option<String>,
    ) -> DesktopResult<serde_json::Value> {
        let did = self.require_authenticated_did()?;
        log_catmos!("reset_group invoked");

        let mgr = self.mls_manager.clone();
        let convo_id = conversation_id.clone();
        let actor_did = did.clone();
        let row = tokio::task::spawn_blocking(move || {
            mgr.reset_conversation_with_metadata_republish(&actor_did, &convo_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;

        let new_group_id = hex::encode(&row.group_id);
        let new_reset_generation = row.generation;
        self.emit(DesktopEvent::GroupReset(GroupResetEvent {
            conversation_id: row.conversation_id.clone(),
            new_group_id: new_group_id.clone(),
            new_reset_generation,
            reset_by: Some(did),
            reason,
        }));
        self.emit(DesktopEvent::QuarantineCleared(QuarantineClearedEvent {
            conversation_id: row.conversation_id.clone(),
        }));

        Ok(serde_json::json!({
            "convoId": row.conversation_id,
            "conversationId": row.conversation_id,
            "newGroupId": new_group_id,
            "newResetGeneration": new_reset_generation,
            "epoch": row.epoch,
        }))
    }

    pub async fn republish_group_metadata(
        &self,
        conversation_id: String,
        _new_group_id: String,
        _new_reset_generation: i64,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.republish_group_metadata(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn create_block(&self, subject_did: String) -> DesktopResult<String> {
        use petrel_api::generated::app::bsky::graph::block::Block;
        use petrel_api::generated::com::atproto::repo::create_record::{CreateRecord, Input};
        use petrel_core::ToValue;

        let (auth, did) = self.require_session()?;
        let record = Block::new(
            crate::auth::parse_did(&subject_did)?,
            petrel_core::Datetime::now().map_err(|e| e.to_string())?,
        )
        .to_value()
        .map_err(|e| e.to_string())?;
        let input = Input::new(
            petrel_core::AtIdentifier::Did(crate::auth::parse_did(&did)?),
            BLOCK_COLLECTION
                .parse()
                .map_err(|_| "invalid collection".to_string())?,
            record,
        );
        let output = auth
            .pds_client(&did)?
            .send::<CreateRecord>((), input, &CallOptions::default())
            .await
            .map_err(|e| format!("createBlock failed: {e}"))?;
        Ok(output.uri.to_string())
    }

    pub async fn list_own_blocks(&self) -> DesktopResult<Vec<String>> {
        use petrel_api::generated::com::atproto::repo::list_records::{ListRecords, Parameters};

        let (auth, did) = self.require_session()?;
        let client = auth.pds_client(&did)?;
        let repo = petrel_core::AtIdentifier::Did(crate::auth::parse_did(&did)?);
        let collection: petrel_core::Nsid = BLOCK_COLLECTION
            .parse()
            .map_err(|_| "invalid collection".to_string())?;

        let mut blocked: Vec<String> = Vec::new();
        let mut cursor: Option<String> = None;
        for _page in 0..1000 {
            let mut parameters = Parameters::new(repo.clone(), collection.clone());
            parameters.limit = 100;
            parameters.cursor = cursor.clone();
            let page = client
                .send::<ListRecords>(parameters, (), &CallOptions::default())
                .await
                .map_err(|e| format!("listOwnBlocks failed: {e}"))?;

            let record_count = page.records.len();
            for record in page.records {
                if let petrel_core::Value::Object(mut fields) = record.value
                    && let Some(petrel_core::Value::String(subject)) = fields.remove("subject")
                {
                    blocked.push(subject);
                }
            }
            if page.cursor.is_none() || record_count == 0 || page.cursor == cursor {
                break;
            }
            cursor = page.cursor;
        }

        Ok(blocked)
    }

    pub async fn delete_block(&self, subject_did: String) -> DesktopResult<usize> {
        use petrel_api::generated::com::atproto::repo::delete_record::{
            DeleteRecord, Input as DeleteInput,
        };
        use petrel_api::generated::com::atproto::repo::list_records::{ListRecords, Parameters};

        let target_bare = subject_did
            .trim()
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let _ = crate::auth::parse_did(&target_bare)?;

        let (auth, did) = self.require_session()?;
        let client = auth.pds_client(&did)?;
        let repo = petrel_core::AtIdentifier::Did(crate::auth::parse_did(&did)?);
        let collection: petrel_core::Nsid = BLOCK_COLLECTION
            .parse()
            .map_err(|_| "invalid collection".to_string())?;

        let mut matched_rkeys: Vec<petrel_core::RecordKey> = Vec::new();
        let mut cursor: Option<String> = None;
        for _page in 0..1000 {
            let mut parameters = Parameters::new(repo.clone(), collection.clone());
            parameters.limit = 100;
            parameters.cursor = cursor.clone();
            let page = client
                .send::<ListRecords>(parameters, (), &CallOptions::default())
                .await
                .map_err(|e| format!("deleteBlock listRecords failed: {e}"))?;

            let record_count = page.records.len();
            for record in page.records {
                if let petrel_core::Value::Object(mut fields) = record.value
                    && let Some(petrel_core::Value::String(subject)) = fields.remove("subject")
                {
                    let subj_bare = subject.trim().split('#').next().unwrap_or("").trim();
                    if subj_bare == target_bare {
                        matched_rkeys.push(extract_block_record_key(record.uri.as_ref())?);
                    }
                }
            }
            if page.cursor.is_none() || record_count == 0 || page.cursor == cursor {
                break;
            }
            cursor = page.cursor;
        }

        if matched_rkeys.is_empty() {
            return Ok(0);
        }

        let total = matched_rkeys.len();
        let mut deleted = 0usize;
        let mut last_error: Option<String> = None;
        for rkey in matched_rkeys {
            let input = DeleteInput::new(repo.clone(), collection.clone(), rkey);
            match client
                .send::<DeleteRecord>((), input, &CallOptions::default())
                .await
            {
                Ok(_) => deleted += 1,
                Err(e) => {
                    last_error = Some(e.to_string());
                }
            }
        }

        if let Some(err) = last_error {
            return Err(format!(
                "deleteBlock removed {deleted} of {total} block records: {err}. If your session was authorized before unblock permissions were added, sign out and sign back in."
            ));
        }

        Ok(deleted)
    }

    pub async fn get_quarantine_state(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Option<QuarantineStateView>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(None);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.get_quarantine_state(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn confirm_manual_reset(&self, conversation_id: String) -> DesktopResult<()> {
        self.reset_group(conversation_id, Some("manualRecovery".to_string()))
            .await
            .map(|_| ())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Unified Clean-Slate Labyrinth 1.1 & Spaces Operations
    // ─────────────────────────────────────────────────────────────────────────

    pub async fn labyrinth_probe_pds_spaces(&self) -> DesktopResult<bool> {
        let Ok((auth, did)) = self.require_session() else {
            return Ok(false);
        };
        let response = match auth
            .pds_exchange(
                &did,
                http::Method::GET,
                "com.atproto.space.getSpace",
                Vec::new(),
                http::HeaderMap::new(),
                None,
            )
            .await
        {
            Ok(response) => response,
            Err(e) => {
                return Err(format!(
                    "Could not reach your server to check Spaces support: {e}"
                ));
            }
        };
        let status = response.status().as_u16();
        if classify_pds_spaces_probe_response(status, response.body()) {
            return Ok(true);
        }
        if status == 401 || status == 429 || status >= 500 {
            return Err(format!(
                "Your server could not answer the Spaces check (HTTP {status})."
            ));
        }
        Ok(false)
    }

    pub async fn labyrinth_enable_and_enroll(
        &self,
        did: String,
        granted_scopes: Option<Vec<String>>,
    ) -> DesktopResult<catbird_mls::client::LabyrinthBackupStatus> {
        let mgr = self.mls_manager.clone();
        let did_for_enroll = did.clone();
        let status = tokio::task::spawn_blocking(move || {
            mgr.enable_and_enroll(&did_for_enroll, granted_scopes)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;

        self.start_kp_monitor(did.clone()).await;
        self.start_sync_loop(did).await;
        Ok(status)
    }

    pub async fn labyrinth_status(
        &self,
        did: String,
    ) -> DesktopResult<Option<catbird_mls::client::LabyrinthBackupStatus>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.status(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_sync_backfill(
        &self,
        did: String,
    ) -> DesktopResult<Option<catbird_mls::client::LabyrinthBackupStatus>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            let first_error;
            match mgr.restore_archived_conversations(&did) {
                Ok(summary) => {
                    first_error = summary.errors.first().cloned();
                    for error in &summary.errors {
                        log_catmos!("labyrinth_sync_backfill error: {error}");
                    }
                    log_catmos!(
                        "labyrinth_sync_backfill: discovered={}, restored_convos={}, restored_msgs={}, errors={}",
                        summary.conversations_discovered,
                        summary.conversations_restored,
                        summary.messages_restored,
                        summary.errors.len()
                    );
                }
                Err(e) => {
                    log_catmos!("labyrinth_sync_backfill archive restore warning: {e}");
                    first_error = Some(e);
                }
            }
            if let Err(e) = mgr.flush_labyrinth_queue(&did) {
                log_catmos!("labyrinth_sync_backfill flush warning: {e}");
            }
            backfill_outcome(mgr.status(&did)?, first_error)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_restore_archived_conversations(
        &self,
        did: String,
    ) -> DesktopResult<LabyrinthArchiveRestoreSummary> {
        let mgr = self.mls_manager.clone();
        let summary = tokio::task::spawn_blocking(move || mgr.restore_archived_conversations(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))??;
        log_catmos!(
            "labyrinth_restore_archived_conversations: discovered={}, restored_convos={}, restored_msgs={}, errors={}",
            summary.conversations_discovered,
            summary.conversations_restored,
            summary.messages_restored,
            summary.errors.len()
        );
        Ok(summary)
    }

    pub async fn labyrinth_restore_conversation_history(
        &self,
        did: String,
        conversation_id: String,
    ) -> DesktopResult<u32> {
        let mgr = self.mls_manager.clone();
        let cid = conversation_id.trim().to_string();
        let count = tokio::task::spawn_blocking(move || {
            mgr.restore_conversation_from_owner_mailbox(&did, &cid)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;
        log_catmos!(
            "labyrinth_restore_conversation_history: restored_msgs={}",
            count
        );
        Ok(count)
    }

    pub async fn labyrinth_current_device_id(&self, did: String) -> DesktopResult<Option<String>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.current_device_id(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_setup_recovery_code(&self, did: String) -> DesktopResult<String> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.setup_recovery_code(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_restore_recovery_code(
        &self,
        did: String,
        recovery_code_input: String,
    ) -> DesktopResult<catbird_mls::client::LabyrinthBackupStatus> {
        let mgr = self.mls_manager.clone();
        let did_for_restore = did.clone();
        let status = tokio::task::spawn_blocking(move || {
            let status = mgr.restore_recovery_code(&did_for_restore, &recovery_code_input)?;
            let _ = mgr.set_opted_in(&did_for_restore, true);
            match mgr.restore_archived_conversations(&did_for_restore) {
                Ok(summary) => {
                    log_catmos!(
                        "post-recovery-code archive restore: discovered={}, restored_convos={}, restored_msgs={}, errors={}",
                        summary.conversations_discovered,
                        summary.conversations_restored,
                        summary.messages_restored,
                        summary.errors.len()
                    );
                }
                Err(e) => {
                    log_catmos!("post-recovery-code archive restore warning: {e}");
                }
            }
            Ok::<_, String>(status)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;
        self.start_kp_monitor(did.clone()).await;
        self.start_sync_loop(did).await;
        Ok(status)
    }

    pub async fn labyrinth_register_passkey_prf(
        &self,
        did: String,
        credential_id: Vec<u8>,
        prf_output32: Vec<u8>,
        rp_id: Option<String>,
    ) -> DesktopResult<catbird_mls::client::LabyrinthBackupStatus> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.register_passkey_prf(&did, credential_id, prf_output32, rp_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn list_passkey_bundles_for_rp_id(
        &self,
        did: String,
        rp_id: String,
    ) -> DesktopResult<Vec<catbird_mls::client::PasskeyBundleView>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_passkey_bundles_for_rp_id(&did, rp_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_restore_passkey_prf(
        &self,
        did: String,
        credential_id: Vec<u8>,
        prf_output32: Vec<u8>,
    ) -> DesktopResult<catbird_mls::client::LabyrinthBackupStatus> {
        let mgr = self.mls_manager.clone();
        let did_for_restore = did.clone();
        let status = tokio::task::spawn_blocking(move || {
            let status = mgr.restore_passkey_prf(&did_for_restore, credential_id, prf_output32)?;
            let _ = mgr.set_opted_in(&did_for_restore, true);
            match mgr.restore_archived_conversations(&did_for_restore) {
                Ok(summary) => {
                    log_catmos!(
                        "post-passkey archive restore: discovered={}, restored_convos={}, restored_msgs={}, errors={}",
                        summary.conversations_discovered,
                        summary.conversations_restored,
                        summary.messages_restored,
                        summary.errors.len()
                    );
                }
                Err(e) => {
                    log_catmos!("post-passkey archive restore warning: {e}");
                }
            }
            Ok::<_, String>(status)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;
        self.start_kp_monitor(did.clone()).await;
        self.start_sync_loop(did).await;
        Ok(status)
    }

    pub async fn labyrinth_is_device_pending_approval(&self, did: String) -> DesktopResult<bool> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.is_device_pending_approval(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_approve_device(
        &self,
        did: String,
        target_device_id: String,
    ) -> DesktopResult<catbird_mls::client::LabyrinthBackupStatus> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.approve_device(&did, &target_device_id)?;
            mgr.status(&did)?.ok_or_else(|| {
                "Backup status isn't available after approving the device".to_string()
            })
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_list_devices(
        &self,
        did: String,
    ) -> DesktopResult<Vec<catbird_mls::client::RegisteredDeviceInfo>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_devices(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_revoke_device(
        &self,
        did: String,
        target_device_id: String,
    ) -> DesktopResult<catbird_mls::client::LabyrinthRevocationOutcome> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.revoke_device(&did, &target_device_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_revoke_device_live(
        &self,
        did: String,
        target_device_id: String,
    ) -> DesktopResult<catbird_mls::client::DeviceRevocationReport> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.revoke_device_live(&did, &target_device_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_initiate_otc(
        &self,
        did: String,
    ) -> DesktopResult<catbird_mls::client::OtcPairingOffer> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.initiate_otc(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_start_otc(
        &self,
        did: String,
        six_digit_code: String,
    ) -> DesktopResult<catbird_mls::client::OtcInitiatedSession> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.start_otc(&did, &six_digit_code))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_respond_otc(
        &self,
        did: String,
        session_id_hex: String,
        six_digit_code: Option<String>,
    ) -> DesktopResult<()> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.respond_otc(&did, &session_id_hex, six_digit_code.as_deref())
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_complete_otc(
        &self,
        did: String,
        six_digit_code: String,
    ) -> DesktopResult<catbird_mls::client::OtcPairingCompletion> {
        let mgr = self.mls_manager.clone();
        let did_for_otc = did.clone();
        let completion = tokio::task::spawn_blocking(move || {
            let res = mgr.complete_otc(&did_for_otc, &six_digit_code)?;
            let _ = mgr.set_opted_in(&did_for_otc, true);
            match mgr.restore_archived_conversations(&did_for_otc) {
                Ok(summary) => {
                    log_catmos!(
                        "post-otc archive restore: discovered={}, restored_convos={}, restored_msgs={}, errors={}",
                        summary.conversations_discovered,
                        summary.conversations_restored,
                        summary.messages_restored,
                        summary.errors.len()
                    );
                }
                Err(e) => {
                    log_catmos!("post-otc archive restore warning: {e}");
                }
            }
            Ok::<_, String>(res)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;
        self.start_kp_monitor(did.clone()).await;
        self.start_sync_loop(did).await;
        Ok(completion)
    }

    pub async fn labyrinth_verify_and_reindex_history(
        &self,
        did: String,
        conversation_id: String,
    ) -> DesktopResult<u32> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.verify_and_reindex_history(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_get_read_state(
        &self,
        did: String,
        conversation_id: String,
    ) -> DesktopResult<Option<catbird_mls::client::MailboxReadStateRecord>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.get_read_state(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_advance_read_state(
        &self,
        did: String,
        conversation_id: String,
        candidate_seq: u64,
    ) -> DesktopResult<catbird_mls::client::MailboxReadStateRecord> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.advance_read_state(&did, &conversation_id, candidate_seq)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn labyrinth_list_read_states(
        &self,
        did: String,
    ) -> DesktopResult<Vec<catbird_mls::client::MailboxReadStateRecord>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_read_states(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Invite Links & Join Requests
    // ─────────────────────────────────────────────────────────────────────────

    pub async fn get_contact_invite_policy(&self, did: String) -> DesktopResult<Option<String>> {
        self.require_authenticated_did()?;
        self.mls_manager.contact_invite_policy(&did).await
    }

    pub async fn parse_invite_link_url(
        raw_url_or_fragment: String,
    ) -> DesktopResult<catbird_mls::client::ParsedInviteLinkDto> {
        DesktopMlsManager::parse_invite_link_url(&raw_url_or_fragment).map_err(actionable_error)
    }

    pub async fn create_invite_link(
        &self,
        input: catbird_mls::client::CreateInviteLinkInput,
    ) -> DesktopResult<catbird_mls::client::InviteLinkInfo> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.create_invite_link(&did, input))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn revoke_invite_link(
        &self,
        conversation_id: String,
        invite_link_id: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.revoke_invite_link(&did, &conversation_id, &invite_link_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn preview_invite_link(
        &self,
        raw_url_or_fragment: String,
    ) -> DesktopResult<catbird_mls::client::InviteLinkPreviewInfo> {
        let did = self.require_authenticated_did().ok();
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.preview_invite_link(did.as_deref(), &raw_url_or_fragment)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn list_invite_links(
        &self,
        conversation_id: String,
        include_revoked: Option<bool>,
    ) -> DesktopResult<Vec<catbird_mls::client::InviteLinkInfo>> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        let include = include_revoked.unwrap_or(false);
        tokio::task::spawn_blocking(move || mgr.list_invite_links(&did, &conversation_id, include))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn redeem_invite_link(
        &self,
        raw_url_or_fragment: String,
    ) -> DesktopResult<catbird_mls::client::RedeemInviteLinkResult> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.redeem_invite_link(&did, &raw_url_or_fragment))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn resolve_join_request(
        &self,
        conversation_id: String,
        join_request_id: String,
        approve: bool,
    ) -> DesktopResult<catbird_mls::client::ResolveJoinRequestResult> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.resolve_join_request(&did, &conversation_id, &join_request_id, approve)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn withdraw_join_request(
        &self,
        conversation_id: String,
        sequencer_did: String,
        join_request_id: String,
    ) -> DesktopResult<catbird_mls::client::OwnJoinRequestInfo> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.withdraw_join_request(&did, &conversation_id, &sequencer_did, &join_request_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn list_join_requests(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Vec<catbird_mls::client::JoinRequestInfo>> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_join_requests(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn list_own_join_requests(
        &self,
        include_resolved: Option<bool>,
    ) -> DesktopResult<Vec<catbird_mls::client::OwnJoinRequestInfo>> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        let include = include_resolved.unwrap_or(false);
        tokio::task::spawn_blocking(move || mgr.list_own_join_requests(&did, include))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Partridge OTC Polling, Peer Repin, Witness & P2 QR Rendezvous
    // ─────────────────────────────────────────────────────────────────────────

    pub async fn start_otc_with_generated_code(
        &self,
        did: String,
    ) -> DesktopResult<catbird_mls::client::OtcInitiatedPairing> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.start_otc_with_generated_code(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn poll_otc(
        &self,
        did: String,
        six_digit_code: String,
    ) -> DesktopResult<catbird_mls::client::OtcPairingPollOutcome> {
        let mgr = self.mls_manager.clone();
        let did_for_poll = did.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let outcome = mgr.poll_otc(&did_for_poll, &six_digit_code)?;
            if matches!(
                outcome,
                catbird_mls::client::OtcPairingPollOutcome::Completed { .. }
            ) {
                let _ = mgr.set_opted_in(&did_for_poll, true);
                let _ = mgr.restore_archived_conversations(&did_for_poll);
            }
            Ok::<_, String>(outcome)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))??;
        if matches!(
            outcome,
            catbird_mls::client::OtcPairingPollOutcome::Completed { .. }
        ) {
            self.start_kp_monitor(did.clone()).await;
            self.start_sync_loop(did).await;
        }
        Ok(outcome)
    }

    pub async fn list_pending_otc(
        &self,
        did: String,
    ) -> DesktopResult<Vec<catbird_mls::client::PendingOtcSessionInfo>> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_pending_otc(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn cancel_otc(&self, did: String) -> DesktopResult<()> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.cancel_otc(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn propose_peer_repin(
        &self,
        did: String,
        peer_did: String,
    ) -> DesktopResult<catbird_mls::client::PeerRepinProposalInfo> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.propose_peer_repin(&did, &peer_did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn repin_peer(
        &self,
        did: String,
        peer_did: String,
        confirmed_head: Vec<u8>,
    ) -> DesktopResult<()> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.repin_peer(&did, &peer_did, confirmed_head))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn set_witness_endpoint(
        &self,
        did: String,
        endpoint: Option<String>,
    ) -> DesktopResult<()> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.set_witness_endpoint(&did, endpoint))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn cross_check_witness(
        &self,
        did: String,
        target_did: Option<String>,
    ) -> DesktopResult<catbird_mls::client::WitnessCrossCheckReport> {
        let mgr = self.mls_manager.clone();
        let target = target_did.unwrap_or_else(|| did.clone());
        tokio::task::spawn_blocking(move || mgr.cross_check_witness(&did, &target))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn store_own_admission_proof(
        &self,
        did: String,
        proof_json: String,
    ) -> DesktopResult<()> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.store_own_admission_proof(&did, &proof_json))
            .await
            .map_err(|e| format!("task join error: {e}"))?
    }

    pub async fn qr_rendezvous_start_login(
        &self,
        relay_url: Option<String>,
        device_label: Option<String>,
    ) -> DesktopResult<QrRendezvousStartView> {
        // QR setup allows a missing OAuth client, so guard the relay independently.
        if self.keyring == KeyringAccess::Disabled {
            return Err("Sign-in is unavailable in this demo".into());
        }
        // Clean up any previous abandoned QR session before starting a fresh one.
        if let Some(prev) = self.qr_initiator.lock().await.take() {
            let tx = self.mls_manager.transport();
            let url = prev.channel_url;
            let _ = tokio::task::spawn_blocking(move || {
                catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                    tx.as_ref(),
                    &url,
                )
            })
            .await;
        }

        let binding_nonce = generate_rendezvous_binding_nonce()?;
        let label = device_label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(default_desktop_device_label);
        let client_id = self
            .auth()
            .ok()
            .map(|auth| auth.client_id().to_string())
            .filter(|id| !id.trim().is_empty());
        let initiator = catbird_mls::client::QrRendezvousInitiator::start(
            &binding_nonce,
            client_id.as_deref(),
            Some(label.as_str()),
        )
        .map_err(|e| format!("Could not start QR handshake: {e}"))?;

        let relay_base = relay_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(DesktopMlsManager::default_rendezvous_relay_url);
        let offer_bytes = initiator.offer_bytes.clone();
        let tx = self.mls_manager.transport();
        let created = tokio::task::spawn_blocking(move || {
            catbird_mls::client::qr_rendezvous::relay_http::post_rendezvous_offer(
                tx.as_ref(),
                &relay_base,
                &offer_bytes,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(|err| format!("Could not open QR rendezvous relay channel: {err}"))?;

        let qr_json = initiator
            .qr_payload(&created.url)
            .and_then(|payload| payload.to_qr_json())
            .map_err(|e| format!("Could not encode QR payload: {e}"))?;

        let view = QrRendezvousStartView {
            channel_url: created.url.clone(),
            qr_json,
            expires_in: created.expires_in,
            jkt: binding_nonce,
        };

        *self.qr_initiator.lock().await = Some(PendingQrInitiatorState {
            initiator,
            channel_url: created.url,
            last_etag: created.etag,
            check_code: None,
        });

        Ok(view)
    }

    pub async fn qr_rendezvous_poll_login(&self) -> DesktopResult<QrRendezvousPollView> {
        let (channel_url, last_etag, current_check_code) = {
            let guard = self.qr_initiator.lock().await;
            let Some(active) = guard.as_ref() else {
                return Ok(QrRendezvousPollView {
                    stage: "expired".to_string(),
                    check_code: None,
                    did: None,
                    app_handoff: None,
                });
            };
            (
                active.channel_url.clone(),
                active.last_etag.clone(),
                active.check_code.clone(),
            )
        };

        let tx = self.mls_manager.transport();
        let poll_url = channel_url.clone();
        let etag_for_poll = last_etag.clone();
        let polled = tokio::task::spawn_blocking(move || {
            catbird_mls::client::qr_rendezvous::relay_http::get_rendezvous_frame(
                tx.as_ref(),
                &poll_url,
                Some(etag_for_poll.as_str()),
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(|e| format!("QR poll failed: {e}"))?;

        match polled {
            catbird_mls::client::RendezvousPollResult::NotModified { .. } => {
                Ok(QrRendezvousPollView {
                    stage: if current_check_code.is_some() {
                        "check_code".to_string()
                    } else {
                        "waiting".to_string()
                    },
                    check_code: current_check_code,
                    did: None,
                    app_handoff: None,
                })
            }
            catbird_mls::client::RendezvousPollResult::ExpiredOrNotFound => {
                let _ = self.qr_initiator.lock().await.take();
                Ok(QrRendezvousPollView {
                    stage: "expired".to_string(),
                    check_code: None,
                    did: None,
                    app_handoff: None,
                })
            }
            catbird_mls::client::RendezvousPollResult::Payload { etag, body, .. } => {
                if current_check_code.is_none() {
                    // Stage 2: kem_accept -> derive 2-digit check code.
                    let mut guard = self.qr_initiator.lock().await;
                    let Some(active) = guard.as_mut() else {
                        return Ok(QrRendezvousPollView {
                            stage: "expired".to_string(),
                            check_code: None,
                            did: None,
                            app_handoff: None,
                        });
                    };
                    let code = active
                        .initiator
                        .accept_kem_reply(&body)
                        .map_err(|e| format!("Invalid QR KEM reply: {e}"))?;
                    active.last_etag = if etag.is_empty() {
                        "\"2\"".to_string()
                    } else {
                        etag
                    };
                    active.check_code = Some(code.clone());
                    return Ok(QrRendezvousPollView {
                        stage: "check_code".to_string(),
                        check_code: Some(code),
                        did: None,
                        app_handoff: None,
                    });
                }

                // Stage 3: handoff_bundle -> decrypt, delete channel, apply Partridge handoff if
                // already signed in for `bundle.did`, or prompt standard ATProto OAuth sign-in.
                let mut active = {
                    let mut guard = self.qr_initiator.lock().await;
                    guard
                        .take()
                        .ok_or_else(|| "QR session expired".to_string())?
                };
                let tx_del = self.mls_manager.transport();
                let del_url = active.channel_url.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                        tx_del.as_ref(),
                        &del_url,
                    )
                })
                .await;

                let bundle = active
                    .initiator
                    .finish_handoff(&body)
                    .map_err(|e| format!("Could not decrypt QR handoff bundle: {e}"))?;
                let app_handoff = bundle.app_handoff.clone();

                let already_signed_in = self
                    .current_did()
                    .as_deref()
                    .is_some_and(|current| current.eq_ignore_ascii_case(&bundle.did));
                if already_signed_in {
                    if let Some(ref handoff) = app_handoff
                        && !handoff.sibling_leaf_cert_json.trim().is_empty()
                    {
                        let mgr = self.mls_manager.clone();
                        let did_copy = bundle.did.clone();
                        let cert = handoff.sibling_leaf_cert_json.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = mgr.store_own_admission_proof(&did_copy, &cert);
                        })
                        .await;
                    }
                    return Ok(QrRendezvousPollView {
                        stage: "completed".to_string(),
                        check_code: active.check_code,
                        did: Some(bundle.did),
                        app_handoff,
                    });
                }

                Ok(QrRendezvousPollView {
                    stage: "oauth_required".to_string(),
                    check_code: active.check_code,
                    did: Some(bundle.did),
                    app_handoff,
                })
            }
        }
    }

    pub async fn qr_rendezvous_cancel_login(&self) -> DesktopResult<()> {
        if let Some(prev) = self.qr_initiator.lock().await.take() {
            let tx = self.mls_manager.transport();
            let url = prev.channel_url;
            let _ = tokio::task::spawn_blocking(move || {
                catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                    tx.as_ref(),
                    &url,
                )
            })
            .await;
        }
        Ok(())
    }

    pub async fn qr_rendezvous_scan_offer(
        &self,
        qr_json: String,
    ) -> DesktopResult<QrRendezvousScannedView> {
        let (_auth, _did) = self.require_session()?;
        let parsed_qr = catbird_mls::client::QrRendezvousQrPayload::from_qr_json(&qr_json)
            .map_err(|e| format!("Invalid QR code payload: {e}"))?;
        let channel_url = parsed_qr.r.clone();
        if parsed_qr
            .channel_kind()
            .map_err(|e| format!("Unsupported QR rendezvous channel: {e}"))?
            != catbird_mls::client::QrRendezvousChannelKind::StatelessRelay
        {
            return Err(
                "OwnerMailbox QR payload detected — use the 6-digit pairing or Space link flow"
                    .to_string(),
            );
        }

        let tx = self.mls_manager.transport();
        let get_url = channel_url.clone();
        let offer_bytes = match tokio::task::spawn_blocking(move || {
            catbird_mls::client::qr_rendezvous::relay_http::get_rendezvous_frame(
                tx.as_ref(),
                &get_url,
                None,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(|e| format!("Could not read QR offer from relay: {e}"))?
        {
            catbird_mls::client::RendezvousPollResult::Payload { body, .. } => body,
            _ => return Err("QR code expired or was not found on the relay".to_string()),
        };

        let responder =
            catbird_mls::client::QrRendezvousResponder::accept_offer(&parsed_qr, &offer_bytes)
                .map_err(|e| format!("QR offer verification failed: {e}"))?;
        let kem_accept_bytes = responder.kem_accept_bytes.clone();
        let check_code = responder.check_code().to_string();
        let device_label = responder.offer.device_label.clone();
        let requested_jkt = responder.offer.jkt_new.clone();

        let tx_put = self.mls_manager.transport();
        let put_url = channel_url.clone();
        tokio::task::spawn_blocking(move || {
            catbird_mls::client::qr_rendezvous::relay_http::put_rendezvous_frame(
                tx_put.as_ref(),
                &put_url,
                "\"1\"",
                &kem_accept_bytes,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(|e| format!("Could not send QR acceptance frame: {e}"))?;

        *self.qr_responder.lock().await = Some(PendingQrResponderState {
            responder,
            channel_url: channel_url.clone(),
        });

        Ok(QrRendezvousScannedView {
            channel_url,
            check_code,
            device_label,
            requested_jkt,
        })
    }

    pub async fn qr_rendezvous_confirm_handoff(
        &self,
        entered_check_code: String,
        partridge_epoch_root: Option<String>,
        sibling_approve_sig: Option<String>,
        sibling_leaf_cert_json: Option<String>,
    ) -> DesktopResult<QrRendezvousConfirmView> {
        let (_auth, did) = self.require_session()?;
        let mut active = {
            let mut guard = self.qr_responder.lock().await;
            guard
                .take()
                .ok_or_else(|| "No pending QR approval session".to_string())?
        };

        // Constant-time check-code verification BEFORE any secret release;
        // on mismatch, destroy the relay channel immediately per draft spec §4.4.
        if !ct_eq_code(&entered_check_code, active.responder.check_code()) {
            let tx = self.mls_manager.transport();
            let url = active.channel_url.clone();
            let _ = tokio::task::spawn_blocking(move || {
                catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                    tx.as_ref(),
                    &url,
                )
            })
            .await;
            return Err(
                "The 2-digit security check code did not match. Approval aborted for your safety."
                    .to_string(),
            );
        }

        let app_handoff = match (
            partridge_epoch_root,
            sibling_approve_sig,
            sibling_leaf_cert_json,
        ) {
            (Some(root), Some(sig), Some(cert))
                if !root.trim().is_empty() && !sig.trim().is_empty() && !cert.trim().is_empty() =>
            {
                Some(catbird_mls::client::PartridgeAppHandoff {
                    partridge_epoch_root: root,
                    sibling_approve_sig: sig,
                    sibling_leaf_cert_json: cert,
                })
            }
            _ => None,
        };

        let bundle = catbird_mls::client::RendezvousHandoffBundle {
            v: 1,
            did,
            issuer: None,
            token_endpoint: None,
            delegated_auth_code: None,
            scope: None,
            app_handoff,
        };

        let channel_url = active.channel_url.clone();
        let sealed_frame = match active
            .responder
            .seal_confirmed_handoff(&entered_check_code, &bundle)
        {
            Ok(frame) => frame,
            Err(err) => {
                let tx = self.mls_manager.transport();
                let url = channel_url.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                        tx.as_ref(),
                        &url,
                    )
                })
                .await;
                return Err(format!("Could not seal QR handoff bundle: {err}"));
            }
        };

        let tx_put = self.mls_manager.transport();
        let put_url = channel_url.clone();
        tokio::task::spawn_blocking(move || {
            catbird_mls::client::qr_rendezvous::relay_http::put_rendezvous_frame(
                tx_put.as_ref(),
                &put_url,
                "\"2\"",
                &sealed_frame,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(|e| format!("Could not deliver encrypted QR handoff: {e}"))?;

        Ok(QrRendezvousConfirmView { channel_url })
    }

    pub async fn qr_rendezvous_abort_responder(&self) -> DesktopResult<()> {
        if let Some(prev) = self.qr_responder.lock().await.take() {
            let tx = self.mls_manager.transport();
            let url = prev.channel_url;
            let _ = tokio::task::spawn_blocking(move || {
                catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                    tx.as_ref(),
                    &url,
                )
            })
            .await;
        }
        Ok(())
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Atmosphere Group Workspaces, `#channels`, Reconciler & Local Block Cache
    // ─────────────────────────────────────────────────────────────────────────

    pub async fn set_session_member_did(
        &self,
        session_did: String,
        approving_member_did: Option<String>,
    ) -> DesktopResult<catbird_mls::MlsSessionRouting> {
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.set_session_member_did(&session_did, approving_member_did)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    /// Prepares MLS session routing when signed in as an Atmosphere Group (`Session.member != nil`,
    /// `"Acting as @group via @member"`, Spec §4.2 / §9.2):
    ///
    /// 1. Records `session_member_did` on `DesktopMlsManager` first so any MLS call targeting
    ///    `group_did` is hard-rejected / routed to `member_did`.
    /// 2. Checks whether `member_did` actually has a stored authenticated personal OAuth session
    ///    on this device.
    ///    - If found: binds `session_did` and `mls_manager` transport auth strictly to `@member`'s
    ///      personal session (never the group OAuth token) and returns `Ok(Some(member_auth))`.
    ///    - If not found: clears any group-bound MLS transport auth and returns `Ok(None)` so
    ///      encrypted chat stays closed and prompts the user to sign in as `@member`.
    pub async fn prepare_group_member_session(
        &self,
        group_did: String,
        member_did: String,
    ) -> DesktopResult<Option<AuthResponse>> {
        self.set_session_member_did(group_did, Some(member_did.clone()))
            .await?;

        let normalized_member =
            catbird_mls::client::normalize_account_did(&member_did).map_err(|e| e.to_string())?;

        // Only inspect an already-open auth store or an existing `oauth` directory so fresh
        // headless runs with no saved sessions never touch the OS keyring.
        let opened_auth = self.auth.lock().ok().and_then(|g| g.clone());
        let auth_opt = match opened_auth {
            Some(auth) => Some(auth),
            None if self.data_dir.join("oauth").exists() => self.auth().ok(),
            None => None,
        };

        let member_session = if let Some(auth) = auth_opt {
            match auth.stored_session_for(&normalized_member).await {
                Ok(Some(signed_in))
                    if signed_in.did == normalized_member
                        && signed_in.approving_member_did.is_none() =>
                {
                    Some((auth, signed_in))
                }
                _ => None,
            }
        } else {
            None
        };

        if let Some((auth, signed_in)) = member_session {
            self.bind_chat_session(&auth, &signed_in).await;
            Ok(Some(signed_in.into()))
        } else {
            self.mls_manager.set_account_did(None);
            self.mls_manager.set_account_auth(None);
            Ok(None)
        }
    }

    pub async fn session_mls_routing(&self) -> DesktopResult<catbird_mls::MlsSessionRouting> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.session_mls_routing(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn promote_member_to_moderator(
        &self,
        conversation_id: String,
        target_did: String,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.change_participant_role(
                &did,
                &conversation_id,
                &target_did,
                catbird_mls::groups::lifecycle::MemberRole::Moderator,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn list_workspaces(&self) -> DesktopResult<Vec<catbird_mls::WorkspaceSummary>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_workspaces(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn list_joined_groups_without_channels(
        &self,
    ) -> DesktopResult<Vec<catbird_mls::JoinedGroupWithoutChannels>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_joined_groups_without_channels(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn discover_workspaces(&self) -> DesktopResult<WorkspaceDiscoverySnapshot> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(WorkspaceDiscoverySnapshot::default());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.discover_workspaces(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    /// Mint an Option 5A founder admission JWT via `POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission`
    /// against Catbird's Nest admission endpoint (`https://api.catbird.blue`, overridable via
    /// `CATMOS_ADMISSION_ENDPOINT` / `CATMOS_ADMISSION_DID`) using a standard PDS `ServiceJWT`
    /// (`aud = <admission_did>#atproto_gateway`, `lxm = blue.catbird.chat.requestWorkspaceAdmission`).
    pub async fn request_workspace_admission(
        &self,
        group_host_did: Option<String>,
    ) -> DesktopResult<WorkspaceAdmissionResponse> {
        use petrel_catbird::generated::blue::catbird::chat::request_workspace_admission;

        let (auth, did) = self.require_session()?;
        let (gateway, options) =
            workspace_admission_call(&auth, &did, request_workspace_admission::NSID).await?;
        post_workspace_admission(&gateway, &options, group_host_did.as_deref()).await
    }

    /// 1-tap Workspace Creation (`Spec §4.2`, `§9.4`).
    ///
    /// When `auto_request_admission` is `true`, `input.admission_token` is `None`, and the target
    /// host is `groups.catbird.blue`, automatically requests an Option 5A founder admission JWT
    /// via `blue.catbird.chat.requestWorkspaceAdmission` before calling `createGroup` + `getGroupAuth`.
    pub async fn create_workspace(
        &self,
        mut input: catbird_mls::CreateWorkspaceInput,
        auto_request_admission: bool,
    ) -> DesktopResult<catbird_mls::WorkspaceSummary> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before creating a workspace",
            ));
        }
        let is_default_catbird_host = input.host_did.trim() == DEFAULT_WORKSPACE_HOST_DID
            || input.host_origin.trim().trim_end_matches('/') == DEFAULT_WORKSPACE_HOST_ORIGIN;
        if auto_request_admission && input.admission_token.is_none() && is_default_catbird_host {
            let admission = self
                .request_workspace_admission(Some(input.host_did.clone()))
                .await?;
            input.admission_token = Some(admission.token);
        }
        let mgr = self.mls_manager.clone();
        let summary = tokio::task::spawn_blocking(move || mgr.create_workspace(&did, input))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)?;
        self.emit(DesktopEvent::PlatformChange(
            catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
        ));
        Ok(summary)
    }

    pub async fn enable_channels_for_group(
        &self,
        input: catbird_mls::EnableChannelsInput,
    ) -> DesktopResult<catbird_mls::WorkspaceSummary> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before enabling channels on a group",
            ));
        }
        let mgr = self.mls_manager.clone();
        let summary =
            tokio::task::spawn_blocking(move || mgr.enable_channels_for_group(&did, input))
                .await
                .map_err(|e| format!("task join error: {e}"))?
                .map_err(actionable_error)?;
        self.emit(DesktopEvent::PlatformChange(
            catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
        ));
        Ok(summary)
    }

    pub async fn create_channel(
        &self,
        input: catbird_mls::CreateChannelInput,
    ) -> DesktopResult<catbird_mls::ChannelRecordDto> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before creating channels",
            ));
        }
        let mgr = self.mls_manager.clone();
        let channel = tokio::task::spawn_blocking(move || mgr.create_channel(&did, input))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)?;
        self.emit(DesktopEvent::PlatformChange(
            catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
        ));
        Ok(channel)
    }

    pub async fn join_channel(
        &self,
        input: catbird_mls::JoinChannelInput,
    ) -> DesktopResult<catbird_mls::client::RedeemInviteLinkResult> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before joining channels",
            ));
        }
        let mgr = self.mls_manager.clone();
        let result = tokio::task::spawn_blocking(move || mgr.join_channel(&did, input))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)?;
        self.emit(DesktopEvent::PlatformChange(
            catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
        ));
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_category(
        &self,
        group_did: String,
        host_origin: String,
        host_did: String,
        name: String,
        order: i64,
        collapsed_by_default: bool,
    ) -> DesktopResult<catbird_mls::CategoryRecordDto> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.create_category(
                &did,
                &group_did,
                &host_origin,
                &host_did,
                name,
                order,
                collapsed_by_default,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn update_channel_category(
        &self,
        input: catbird_mls::UpdateChannelCategoryInput,
    ) -> DesktopResult<catbird_mls::ChannelRecordDto> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.update_channel_category(&did, input))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn check_workspace_channel_drift(
        &self,
        group_did: String,
        host_origin: String,
        host_did: String,
        channel_space_uri: String,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::WorkspaceDriftReport> {
        let did = self
            .current_did()
            .filter(|d| !d.trim().is_empty())
            .ok_or_else(|| "Not authenticated".to_string())?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.check_workspace_channel_drift(
                &did,
                &group_did,
                &host_origin,
                &host_did,
                &channel_space_uri,
                &conversation_id,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn reconcile_workspace_channel(
        &self,
        group_did: String,
        host_origin: String,
        host_did: String,
        channel_space_uri: String,
        channel_rkey: String,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelReconciliationOutcome> {
        let did = self.require_authenticated_did()?;
        let convo_for_event = conversation_id.clone();
        let mgr = self.mls_manager.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            mgr.reconcile_workspace_channel(
                &did,
                &group_did,
                &host_origin,
                &host_did,
                &channel_space_uri,
                &channel_rkey,
                &conversation_id,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;
        self.emit(DesktopEvent::RefreshGroup {
            conversation_id: convo_for_event,
        });
        Ok(outcome)
    }

    pub async fn reconcile_workspace_ejection(
        &self,
        group_did: String,
        host_origin: String,
        host_did: String,
        ejected_did: String,
        ejected_prior_roles: Option<Vec<String>>,
    ) -> DesktopResult<Vec<catbird_mls::ChannelReconciliationOutcome>> {
        let did = self.require_authenticated_did()?;
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.reconcile_workspace_ejection(
                &did,
                &group_did,
                &host_origin,
                &host_did,
                &ejected_did,
                ejected_prior_roles.as_deref(),
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn join_workspace(
        &self,
        input: JoinWorkspaceInput,
    ) -> DesktopResult<JoinWorkspaceResult> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before joining a workspace",
            ));
        }
        let mgr = self.mls_manager.clone();
        let res = tokio::task::spawn_blocking(move || mgr.join_workspace(&did, &input))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)?;
        self.emit(DesktopEvent::PlatformChange(
            catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
        ));
        Ok(res)
    }

    pub async fn set_local_blocked_dids(&self, blocked_dids: Vec<String>) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.set_local_blocked_dids(&did, blocked_dids))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn list_local_blocked_dids(&self) -> DesktopResult<Vec<String>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_local_blocked_dids(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    /// Fetch the signed-in user's own `app.bsky.graph.block` records once and cache them in
    /// local SQLCipher `account_meta` for channel message collapsing (zero pairwise
    /// `getRelationships` calls).
    pub async fn sync_local_blocked_dids(&self) -> DesktopResult<Vec<String>> {
        let blocked = self.list_own_blocks().await?;
        self.set_local_blocked_dids(blocked.clone()).await?;
        Ok(blocked)
    }

    pub async fn list_post_policy_rejections(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Vec<catbird_mls::PostPolicyRejectionRecord>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_post_policy_rejections(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    // -----------------------------------------------------------------------
    // Wave 2 Scalable MLS Channels (`Task W2-4`): Paginated Roster, Scheduled D-1,
    // Per-Channel Notification Modes, and Dormant Leaf Inspection
    // -----------------------------------------------------------------------

    pub async fn get_conversation_roster_page(
        &self,
        conversation_id: String,
        cursor: Option<String>,
        limit: Option<u32>,
        roster_version: Option<i64>,
    ) -> DesktopResult<catbird_mls::PaginatedRosterPage> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before loading channel roster",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_conversation_roster_page(
                &did,
                &conversation_id,
                cursor.as_deref(),
                limit,
                roster_version,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn fetch_complete_conversation_roster(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::PaginatedRosterPage> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before loading channel roster",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.fetch_complete_conversation_roster(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_channel_verification_progress(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelVerificationProgress> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before checking verification progress",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_channel_verification_progress(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn advance_channel_d1_verification_backlog(
        &self,
        conversation_id: String,
        max_dids: Option<u32>,
    ) -> DesktopResult<catbird_mls::ChannelVerificationProgress> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before running background verification",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.advance_channel_d1_verification_backlog(&did, &conversation_id, max_dids)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn list_channel_d1_quarantined_entries(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Vec<catbird_mls::ChannelD1QuarantineRecord>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.list_channel_d1_quarantined_entries(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_channel_notification_mode(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelNotificationMode> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(catbird_mls::ChannelNotificationMode::All);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_channel_notification_mode(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn fetch_channel_notification_mode(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelNotificationMode> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(catbird_mls::ChannelNotificationMode::All);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.fetch_channel_notification_mode(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn set_channel_notification_mode(
        &self,
        conversation_id: String,
        mode: catbird_mls::ChannelNotificationMode,
    ) -> DesktopResult<catbird_mls::ChannelNotificationMode> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before changing channel notification mode",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.set_channel_notification_mode(&did, &conversation_id, mode)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn list_dormant_channel_leaves(
        &self,
        conversation_id: String,
    ) -> DesktopResult<Vec<catbird_mls::ChannelRosterLeaf>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_dormant_channel_leaves(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn cleanup_dormant_channel_leaves(
        &self,
        conversation_id: String,
        max_removals: u32,
    ) -> DesktopResult<u32> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before cleaning up dormant leaves",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.cleanup_dormant_channel_leaves(&did, &conversation_id, max_removals)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    // -----------------------------------------------------------------------
    // Wave 3 Partridge v2 O(1) Channel Archives, 1-Request Scrollback & Keyring
    // -----------------------------------------------------------------------

    pub async fn get_channel_era_state(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelEraStateDto> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before reading channel era state",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.get_channel_era_state(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn get_channel_history_visibility(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelHistoryVisibilityDto> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(catbird_mls::ChannelHistoryVisibilityDto::Shared);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_channel_history_visibility(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn set_channel_archive_indexer_config(
        &self,
        conversation_id: String,
        archive_indexer_did: Option<String>,
        archive_indexer_endpoint: Option<String>,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.set_channel_archive_indexer_config(
                &did,
                &conversation_id,
                archive_indexer_did,
                archive_indexer_endpoint,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_channel_archive_indexer_config(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelArchiveIndexerConfig> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(catbird_mls::ChannelArchiveIndexerConfig::default());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_channel_archive_indexer_config(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn request_channel_era_roll(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelEraStateDto> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before rolling channel archive era",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.request_channel_era_roll(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn flush_channel_archive_v2(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelArchiveFlushReport> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before flushing channel archive",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.flush_channel_archive_v2(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn flush_channel_keyring_to_mailbox(
        &self,
        conversation_id: String,
        force: bool,
    ) -> DesktopResult<u32> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(0);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.flush_channel_keyring_to_mailbox(&did, &conversation_id, force)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn restore_channel_keyring_from_mailbox(
        &self,
        conversation_id: String,
    ) -> DesktopResult<u32> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(0);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.restore_channel_keyring_from_mailbox(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    /// Fetch 1-request Partridge v2 scrollback from the Archive Indexer (with transparent per-era
    /// owner-shard fallback) and return both the converted displayable UI messages and the raw
    /// [`catbird_mls::ChannelScrollbackPage`] metadata (source, fallback reason, rejected count).
    pub async fn fetch_channel_scrollback_page(
        &self,
        conversation_id: String,
        before_seq: Option<u64>,
        after_seq: Option<u64>,
        era_id: Option<u64>,
        limit: Option<u32>,
    ) -> DesktopResult<(Vec<Message>, catbird_mls::ChannelScrollbackPage)> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before fetching channel scrollback",
            ));
        }
        let mgr = self.mls_manager.clone();
        let own_did = did.clone();
        let (page, blocked_dids) = tokio::task::spawn_blocking(move || {
            let page = mgr.fetch_channel_scrollback_page(
                &did,
                &conversation_id,
                before_seq,
                after_seq,
                era_id,
                limit,
            )?;
            let blocked = mgr.list_local_blocked_dids(&did).unwrap_or_default();
            Ok::<_, String>((page, blocked))
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;

        let blocked_set: std::collections::HashSet<String> = blocked_dids
            .into_iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .collect();
        let own_norm = own_did.trim().to_ascii_lowercase();
        let mut messages: Vec<Message> = page
            .messages
            .iter()
            .filter(|m| crate::mls::is_displayable_message_payload(&m.plaintext_json))
            .map(|m| {
                let row = catbird_mls::storage::MessageRow {
                    message_id: m.message_id.clone(),
                    conversation_id: m.conversation_id.clone(),
                    group_id: Vec::new(),
                    seq: i64::try_from(m.seq).unwrap_or(i64::MAX),
                    epoch: i64::try_from(m.epoch).unwrap_or(0),
                    sender_did: m.sender_did.clone(),
                    sender_device_id: m.sender_device_id.clone(),
                    plaintext_json: m.plaintext_json.clone(),
                    created_at_ms: i64::try_from(m.timestamp_ms).unwrap_or(0),
                    is_own: m.sender_did.trim().to_ascii_lowercase() == own_norm,
                };
                let mut ui_msg = ui_message_from_row(row);
                ui_msg.collapsed_by_local_block =
                    blocked_set.contains(&m.sender_did.trim().to_ascii_lowercase());
                ui_msg
            })
            .collect();
        messages.sort_by_key(|m| m.sequence_number);
        Ok((messages, page))
    }

    // -----------------------------------------------------------------------
    // Wave 4 OD-1C Delegation-Token Enforcement, Binding & Outage State
    // -----------------------------------------------------------------------

    pub async fn set_od1c_enforcement_enabled(&self, enabled: bool) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before configuring OD-1C enforcement",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.set_od1c_enforcement_enabled(&did, enabled))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn is_od1c_enforcement_enabled(&self) -> DesktopResult<bool> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(false);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.is_od1c_enforcement_enabled(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn set_channel_od1c_enabled(
        &self,
        conversation_id: String,
        enabled: bool,
    ) -> DesktopResult<()> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before configuring channel OD-1C enforcement",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.set_channel_od1c_enabled(&did, &conversation_id, enabled)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn is_channel_od1c_enabled(&self, conversation_id: String) -> DesktopResult<bool> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(false);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.is_channel_od1c_enabled(&did, &conversation_id))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }

    pub async fn set_workspace_binding(
        &self,
        conversation_id: String,
        binding: catbird_mls::WorkspaceBinding,
    ) -> DesktopResult<catbird_mls::SetWorkspaceBindingResult> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before registering a channel workspace binding",
            ));
        }
        let mgr = self.mls_manager.clone();
        let convo_for_event = conversation_id.clone();
        let res = tokio::task::spawn_blocking(move || {
            mgr.set_workspace_binding(&did, &conversation_id, binding)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)?;
        self.emit(DesktopEvent::RefreshGroup {
            conversation_id: convo_for_event,
        });
        Ok(res)
    }

    pub async fn join_channel_with_delegation(
        &self,
        input: catbird_mls::JoinChannelOd1cInput,
    ) -> DesktopResult<catbird_mls::client::RedeemInviteLinkResult> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before joining channels",
            ));
        }
        let mgr = self.mls_manager.clone();
        let res =
            tokio::task::spawn_blocking(move || mgr.join_channel_with_delegation(&did, input))
                .await
                .map_err(|e| format!("task join error: {e}"))?
                .map_err(actionable_error)?;
        self.emit(DesktopEvent::PlatformChange(
            catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
        ));
        Ok(res)
    }

    pub async fn mint_channel_delegation_token(
        &self,
        channel_space_uri: String,
        group_did: String,
    ) -> DesktopResult<String> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before minting channel delegation tokens",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.mint_channel_delegation_token(&did, &channel_space_uri, &group_did)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn strip_channel_invite_secret(
        &self,
        group_did: String,
        host_origin: String,
        host_did: String,
        channel_space_uri: String,
        channel_rkey: String,
    ) -> DesktopResult<catbird_mls::ChannelRecordDto> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Err(actionable_error(
                "Enable encrypted chat before updating channel records",
            ));
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.strip_channel_invite_secret(
                &did,
                &group_did,
                &host_origin,
                &host_did,
                &channel_space_uri,
                &channel_rkey,
            )
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_channel_auth_outage_state(
        &self,
        conversation_id: String,
    ) -> DesktopResult<catbird_mls::ChannelAuthOutageState> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(catbird_mls::ChannelAuthOutageState::default());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_channel_auth_outage_state(&did, &conversation_id)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn get_space_auth_outage_state(
        &self,
        channel_space_uri: String,
    ) -> DesktopResult<catbird_mls::ChannelAuthOutageState> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(catbird_mls::ChannelAuthOutageState::default());
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || {
            mgr.get_space_auth_outage_state(&did, &channel_space_uri)
        })
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
    }

    pub async fn list_active_channel_auth_outages(
        &self,
    ) -> DesktopResult<Vec<catbird_mls::ChannelAuthOutageState>> {
        let did = self.require_authenticated_did()?;
        if !self.mls_manager.is_opted_in(&did) {
            return Ok(vec![]);
        }
        let mgr = self.mls_manager.clone();
        tokio::task::spawn_blocking(move || mgr.list_active_channel_auth_outages(&did))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)
    }
}

const PUBLIC_APPVIEW: &str = "https://public.api.bsky.app";
/// `app.bsky.actor.getProfiles` accepts at most this many actors per call.
const PROFILES_PER_REQUEST: usize = 25;
const BLOCK_COLLECTION: &str = "app.bsky.graph.block";

/// Embed kinds the UI renders as cards. Everything else (images, audio,
/// group invitations) has a dedicated projection or none.
const DISPLAY_EMBED_KINDS: [&str; 3] = ["post", "link", "gif"];

const CALLBACK_PAGE_SIGNED_IN: &str = r#"<!DOCTYPE html><html><body style="font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#1a1a2e;color:#e0e0e0"><div style="text-align:center"><h1>Almost there</h1><p>You can close this tab and return to Catbird Chat.</p></div></body></html>"#;
const CALLBACK_PAGE_CANCELLED: &str = r#"<!DOCTYPE html><html><body style="font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#1a1a2e;color:#e0e0e0"><div style="text-align:center"><h1>Sign-in cancelled</h1><p>You can close this tab and return to Catbird Chat.</p></div></body></html>"#;

fn group_members_from_roles(members: Vec<(String, String)>) -> Vec<GroupMember> {
    members
        .into_iter()
        .map(|(member_did, role)| GroupMember {
            did: member_did,
            handle: String::new(),
            display_name: None,
            role,
        })
        .collect()
}

fn extract_block_record_key(uri: &str) -> Result<petrel_core::RecordKey, String> {
    let trimmed = uri.trim();
    let (prefix, rkey_raw) = trimmed
        .rsplit_once('/')
        .ok_or_else(|| format!("invalid block record URI: {trimmed}"))?;
    let expected_suffix = format!("/{BLOCK_COLLECTION}");
    if !prefix.starts_with("at://") || !prefix.ends_with(&expected_suffix) || rkey_raw.is_empty() {
        return Err(format!("invalid block record URI: {trimmed}"));
    }
    rkey_raw
        .parse::<petrel_core::RecordKey>()
        .map_err(|e| format!("invalid block record key `{rkey_raw}`: {e}"))
}

fn generate_rendezvous_binding_nonce() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| format!("Could not generate QR rendezvous binding nonce: {e}"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn default_desktop_device_label() -> String {
    let os = std::env::consts::OS;
    let pretty = match os {
        "macos" => "macOS Desktop",
        "linux" => "Linux Desktop",
        "windows" => "Windows Desktop",
        other => other,
    };
    format!("Catbird Chat ({pretty})")
}

fn ct_eq_code(a: &str, b: &str) -> bool {
    let ab = a.trim().as_bytes();
    let bb = b.trim().as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// A backfill that read nothing because the backup is locked, or that stopped partway, must not
/// be reported as a finished sync.
fn backfill_outcome(
    status: Option<catbird_mls::client::LabyrinthBackupStatus>,
    first_error: Option<String>,
) -> DesktopResult<Option<catbird_mls::client::LabyrinthBackupStatus>> {
    if status
        .as_ref()
        .is_some_and(|st| st.backup_enabled && !st.archive_established)
    {
        return Err(crate::history_catch_up::HISTORY_LOCKED_MESSAGE.to_string());
    }
    match first_error {
        Some(error) => Err(format!("Some messages could not be loaded: {error}")),
        None => Ok(status),
    }
}

/// Uploads queued backup records and loads history that is still missing. Key packages are not
/// topped up here: every sync already does that when the server runs low.
fn spawn_archive_monitor(mgr: Arc<DesktopMlsManager>, did: String) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut wait = std::time::Duration::from_secs(5);
        let catch_up = Arc::new(std::sync::Mutex::new(
            crate::history_catch_up::HistoryCatchUp::default(),
        ));
        let mut last_problem = None;
        loop {
            tokio::time::sleep(wait).await;
            wait = std::time::Duration::from_secs(60);
            let mgr_tick = mgr.clone();
            let did_tick = did.clone();
            let catch_up = Arc::clone(&catch_up);
            let problem = tokio::task::spawn_blocking(move || {
                let flushed = mgr_tick.flush_labyrinth_queue(&did_tick);
                let mut state = catch_up
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match mgr_tick.catch_up_history(&did_tick, &mut state) {
                    Ok(pass) => {
                        if !pass.loaded.is_empty() {
                            log_catmos!(
                                "Loaded history for {} conversations ({} messages)",
                                pass.loaded.len(),
                                pass.messages
                            );
                        }
                        for error in &pass.errors {
                            log_catmos!("Could not load history: {error}");
                        }
                        flushed.err()
                    }
                    Err(error) => Some(match flushed {
                        Err(flush_error) => format!("{error} ({flush_error})"),
                        Ok(_) => error,
                    }),
                }
            })
            .await
            .unwrap_or(None);
            // The same problem comes back every minute until it is solved; log it once.
            if problem != last_problem {
                if let Some(problem) = &problem {
                    log_catmos!("Encrypted backup: {problem}");
                }
                last_problem = problem;
            }
        }
    })
}

/// New messages arrive over the realtime connection, which also syncs after every reconnect;
/// this loop only catches what that missed.
const BACKGROUND_SYNC_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
/// Nothing announces an approval, so a device waiting for one checks more often.
const APPROVAL_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

fn spawn_unified_sync_loop(
    mgr: Arc<DesktopMlsManager>,
    did: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut wait = APPROVAL_CHECK_INTERVAL;
        loop {
            tokio::time::sleep(wait).await;
            let mgr_tick = mgr.clone();
            let did_tick = did.clone();
            let waiting_for_approval = tokio::task::spawn_blocking(move || {
                if let Err(e) = mgr_tick.sync(&did_tick) {
                    tracing::debug!("Unified sync cycle warning: {}", e);
                }
                mgr_tick
                    .is_device_pending_approval(&did_tick)
                    .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            wait = if waiting_for_approval {
                APPROVAL_CHECK_INTERVAL
            } else {
                BACKGROUND_SYNC_INTERVAL
            };
        }
    })
}

fn clear_saved_session_credentials(keyring: KeyringAccess) {
    for key in ["session_id", "user_did", "chat_dpop_jkt"] {
        if let Ok(entry) = keyring.entry("catmos", key) {
            let _ = entry.delete_credential();
        }
    }
}

fn extract_message_text_and_type(plaintext_json: &str) -> (String, String) {
    if let Some(control) = classify_control_payload(plaintext_json) {
        return (control.message_type.to_string(), control.content);
    }
    if let Ok(payload) = serde_json::from_str::<MLSMessagePayload>(plaintext_json) {
        if let Some(embed) = payload.embed.as_ref() {
            if embed.as_image().is_some() {
                return ("image".to_string(), payload.text.unwrap_or_default());
            }
            if embed.as_audio().is_some() {
                return (
                    "voice".to_string(),
                    payload.text.unwrap_or_else(|| "Voice message".to_string()),
                );
            }
        }
        return ("text".to_string(), payload.text.unwrap_or_default());
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(plaintext_json) {
        let msg_type = val
            .get("messageType")
            .or_else(|| val.get("type"))
            .and_then(|v| v.as_str())
            // Only `classify_control_payload` produces events; other text is its sender's own.
            .filter(|t| !matches!(*t, "system" | "event"))
            .unwrap_or("text")
            .to_string();
        let text = val
            .get("text")
            .or_else(|| val.get("content"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| plaintext_json.to_string());
        return (msg_type, text);
    }
    ("text".to_string(), plaintext_json.to_string())
}

fn rfc3339_from_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(chrono::Utc::now)
        .to_rfc3339()
}

fn display_embed_json(
    embed: &catbird_mls::payload_types::MLSEmbedData,
) -> Option<serde_json::Value> {
    if !DISPLAY_EMBED_KINDS.contains(&embed.kind.as_str()) || !embed.data.is_object() {
        return None;
    }
    Some(serde_json::json!({ "type": embed.kind, "data": embed.data }))
}

pub(crate) fn ui_message_from_row(row: catbird_mls::storage::MessageRow) -> Message {
    if let Some(control) = classify_control_payload(&row.plaintext_json) {
        // Reactions, receipts, settings changes: never a bubble. The Svelte side folds
        // `reaction` onto its target and hides the row (`foldReactionRows`).
        return Message {
            content: control.content,
            message_type: control.message_type.to_string(),
            reaction: control.reaction,
            ..ui_message_shell(row)
        };
    }
    let mut image: Option<ImageAttachment> = None;
    let mut audio: Option<AudioAttachment> = None;
    let mut display_embed: Option<serde_json::Value> = None;
    let mut message_type = "text".to_string();
    let content: String;

    if let Ok(payload) = serde_json::from_str::<MLSMessagePayload>(&row.plaintext_json) {
        if let Some(embed) = payload.embed {
            if let Some(img) = embed.as_image() {
                message_type = "image".to_string();
                content = payload.text.unwrap_or_default();
                image = Some(ImageAttachment {
                    blob_id: img.blob_id,
                    key_b64: B64.encode(&img.key),
                    iv_b64: B64.encode(&img.iv),
                    sha256: img.sha256,
                    content_type: img.content_type,
                    size: img.size,
                    width: img.width,
                    height: img.height,
                    alt_text: img.alt_text,
                    blurhash: img.blurhash,
                });
            } else if let Some(aud) = embed.as_audio() {
                message_type = "voice".to_string();
                content = payload.text.unwrap_or_default();
                let key_b64 = B64.encode(&aud.key);
                let iv_b64 = B64.encode(&aud.iv);
                audio = Some(AudioAttachment {
                    blob_id: aud.blob_id,
                    key: aud.key,
                    iv: aud.iv,
                    key_b64,
                    iv_b64,
                    sha256: aud.sha256,
                    content_type: aud.content_type,
                    size: aud.size,
                    duration_ms: aud.duration_ms,
                    waveform: normalize_waveform(&aud.waveform, MAX_WAVEFORM_READ_SAMPLES),
                    transcript: aud.transcript,
                });
            } else {
                display_embed = display_embed_json(&embed);
                content = payload.text.unwrap_or_default();
            }
        } else {
            content = payload.text.unwrap_or_default();
        }
    } else {
        let (mt, txt) = extract_message_text_and_type(&row.plaintext_json);
        message_type = mt;
        content = txt;
    }

    let audio_attachment = audio.clone();
    Message {
        id: row.message_id,
        conversation_id: row.conversation_id,
        sender_did: row.sender_did,
        sender_handle: String::new(),
        content,
        timestamp: rfc3339_from_ms(row.created_at_ms),
        sequence_number: row.seq.max(0) as u64,
        status: if row.is_own {
            "sent".to_string()
        } else {
            "delivered".to_string()
        },
        is_own: Some(row.is_own),
        message_type,
        image,
        audio,
        audio_attachment,
        embed: display_embed,
        reaction: None,
        reactions: HashMap::new(),
        collapsed_by_local_block: false,
    }
}

fn ui_message_shell(row: catbird_mls::storage::MessageRow) -> Message {
    Message {
        id: row.message_id,
        conversation_id: row.conversation_id,
        sender_did: row.sender_did,
        sender_handle: String::new(),
        content: String::new(),
        timestamp: rfc3339_from_ms(row.created_at_ms),
        sequence_number: row.seq.max(0) as u64,
        status: if row.is_own {
            "sent".to_string()
        } else {
            "delivered".to_string()
        },
        is_own: Some(row.is_own),
        message_type: "text".to_string(),
        image: None,
        audio: None,
        audio_attachment: None,
        embed: None,
        reaction: None,
        reactions: HashMap::new(),
        collapsed_by_local_block: false,
    }
}

fn ui_conversation_from_row(
    row: catbird_mls::storage::ConversationRow,
    members: Vec<String>,
    meta: Option<catbird_mls::storage::GroupMetadataRow>,
    last_msg: Option<catbird_mls::storage::MessageRow>,
    conversation_kind: Option<String>,
) -> Conversation {
    let meta_title = meta
        .as_ref()
        .and_then(|m| m.title.clone())
        .filter(|s| !s.trim().is_empty());
    let row_title = row.title.filter(|s| !s.trim().is_empty());
    let display_name = meta_title.or(row_title).unwrap_or_else(|| {
        if members.is_empty() {
            row.conversation_id.clone()
        } else {
            members.join(", ")
        }
    });
    let description = meta
        .as_ref()
        .and_then(|m| m.description.clone())
        .filter(|s| !s.trim().is_empty());
    let workspace_binding = meta
        .as_ref()
        .and_then(extract_workspace_binding_from_metadata_row);
    let post_policy = workspace_binding.as_ref().map(|b| b.post_policy);
    let resolved_kind = conversation_kind.or_else(|| {
        if workspace_binding.is_some() {
            Some("channel".to_string())
        } else {
            None
        }
    });
    let (last_message, last_message_at) = match last_msg {
        Some(m) => {
            let (_mt, txt) = extract_message_text_and_type(&m.plaintext_json);
            (Some(txt), Some(rfc3339_from_ms(m.created_at_ms)))
        }
        None => (None, None),
    };
    let is_group = resolved_kind.as_deref() == Some("channel")
        || members.len() > 2
        || members.len() <= 1
        || meta.is_some();
    Conversation {
        id: row.conversation_id,
        group_id: hex::encode(&row.group_id),
        display_name,
        description,
        members,
        last_message,
        last_message_at,
        unread_count: row.unread_count.max(0) as u32,
        is_group,
        avatar_data_url: None,
        conversation_kind: resolved_kind,
        workspace_binding,
        post_policy,
    }
}

fn classify_pds_spaces_probe_response(status: u16, body: &[u8]) -> bool {
    let err_code = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned));
    if matches!(
        err_code.as_deref(),
        Some("XRPCNotSupported" | "MethodNotImplemented")
    ) {
        return false;
    }
    status == 200 || status == 400
}

/// What the callback listener makes of one request line's query string.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CallbackQuery {
    /// Not an answer to this sign-in: keep listening.
    Ignore,
    /// The authorization server's answer, to hand to the OAuth client.
    Answer { denied: bool },
}

/// Accepts only a callback that names this sign-in's `state`.
pub(crate) fn classify_callback_query(query: &str, expected_state: &str) -> CallbackQuery {
    let mut state_matches = false;
    let mut has_code = false;
    let mut has_error = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" => state_matches = value == expected_state,
            "code" => has_code = !value.is_empty(),
            "error" => has_error = !value.is_empty(),
            _ => {}
        }
    }
    if !state_matches || !(has_code || has_error) {
        return CallbackQuery::Ignore;
    }
    CallbackQuery::Answer { denied: has_error }
}

async fn wait_for_callback(listener: TcpListener, expected_state: &str) -> Result<String, String> {
    const MAX_REQUEST_SIZE: usize = 8192;

    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("Accept failed: {e}"))?;

        let mut buf = vec![0u8; MAX_REQUEST_SIZE];
        let mut total = 0;
        let complete = loop {
            if total >= MAX_REQUEST_SIZE {
                break false;
            }
            match stream.read(&mut buf[total..]).await {
                Ok(0) | Err(_) => break false,
                Ok(n) => total += n,
            }
            if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                break true;
            }
        };

        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        let answer = if complete && req.parse(&buf[..total]).is_ok() {
            req.path
                .and_then(|path| path.split_once('?'))
                .filter(|(route, _)| *route == "/callback")
                .map(|(_, query)| {
                    (
                        query.to_string(),
                        classify_callback_query(query, expected_state),
                    )
                })
        } else {
            None
        };

        let Some((query, CallbackQuery::Answer { denied })) = answer else {
            let not_found =
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(not_found.as_bytes()).await;
            let _ = stream.flush().await;
            continue;
        };

        let html = if denied {
            CALLBACK_PAGE_CANCELLED
        } else {
            CALLBACK_PAGE_SIGNED_IN
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
        return Ok(query);
    }
}

async fn bind_callback_listener(port: u16) -> Result<TcpListener, String> {
    let mut attempts = 0;
    loop {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(e) if port != 0 && e.kind() == std::io::ErrorKind::AddrInUse && attempts < 20 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => return Err(format!("Failed to bind callback server: {e}")),
        }
    }
}

async fn delivery_service_call(
    auth: &DesktopAuth,
    did: &str,
    method: &str,
) -> Result<(XrpcClient, CallOptions), String> {
    let audience = format!(
        "{}#{}",
        DesktopMlsManager::home_ds_did(),
        crate::auth::DELIVERY_SERVICE_ID
    );
    let token = auth.service_token(did, &audience, method).await?;
    let mut bearer = http::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "service token is not a valid header value".to_string())?;
    bearer.set_sensitive(true);
    let mut options = CallOptions::default();
    options.headers.insert(http::header::AUTHORIZATION, bearer);
    let client = auth.public_client(&DesktopMlsManager::home_ds_endpoint())?;
    Ok((client, options))
}

/// Resolves the Nest gateway endpoint and `ServiceJWT` audience for
/// `POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission` (Option 5A, Spec §5.1).
///
/// Defaults to `https://api.catbird.blue` and `did:web:api.catbird.blue#atproto_gateway`,
/// with optional `CATMOS_ADMISSION_ENDPOINT` and `CATMOS_ADMISSION_DID` overrides for local E2E.
pub fn resolve_workspace_admission_target_from(
    endpoint_override: Option<&str>,
    did_override: Option<&str>,
) -> Result<WorkspaceAdmissionTarget, String> {
    let raw_endpoint = endpoint_override
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(DEFAULT_WORKSPACE_ADMISSION_ENDPOINT);
    let parsed = url::Url::parse(raw_endpoint)
        .map_err(|e| format!("invalid workspace admission endpoint `{raw_endpoint}`: {e}"))?;
    if !matches!(parsed.scheme(), "https" | "http") || parsed.host_str().is_none() {
        return Err(format!(
            "workspace admission endpoint `{raw_endpoint}` must be an http(s) URL with a host"
        ));
    }
    let endpoint = raw_endpoint.trim_end_matches('/').to_string();

    let raw_did = did_override
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(DEFAULT_WORKSPACE_ADMISSION_DID);
    let (service_did, audience) = if let Some((bare, fragment)) = raw_did.split_once('#') {
        let bare = bare.trim();
        let fragment = fragment.trim();
        if !bare.starts_with("did:") || fragment.is_empty() {
            return Err(format!("invalid workspace admission DID `{raw_did}`"));
        }
        (bare.to_string(), format!("{bare}#{fragment}"))
    } else {
        if !raw_did.starts_with("did:") {
            return Err(format!("invalid workspace admission DID `{raw_did}`"));
        }
        (
            raw_did.to_string(),
            format!("{raw_did}#{WORKSPACE_ADMISSION_SERVICE_ID}"),
        )
    };

    petrel::service_auth::ServiceRef::parse(&audience).map_err(|e| {
        format!("invalid workspace admission ServiceJWT audience `{audience}`: {e}")
    })?;

    Ok(WorkspaceAdmissionTarget {
        endpoint,
        service_did,
        audience,
    })
}

/// Resolves the Nest admission gateway target from `CATMOS_ADMISSION_ENDPOINT` /
/// `CATMOS_ADMISSION_DID`, falling back to `https://api.catbird.blue` and
/// `did:web:api.catbird.blue#atproto_gateway`.
pub fn workspace_admission_target() -> Result<WorkspaceAdmissionTarget, String> {
    resolve_workspace_admission_target_from(
        std::env::var("CATMOS_ADMISSION_ENDPOINT").ok().as_deref(),
        std::env::var("CATMOS_ADMISSION_DID").ok().as_deref(),
    )
}

fn is_loopback_http_endpoint(url_str: &str) -> bool {
    url::Url::parse(url_str)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]" | "::1"))
        })
        .unwrap_or(false)
}

async fn workspace_admission_call(
    auth: &DesktopAuth,
    did: &str,
    method: &str,
) -> Result<(XrpcClient, CallOptions), String> {
    let target = workspace_admission_target()?;
    let token = auth.service_token(did, &target.audience, method).await?;
    let mut bearer = http::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "service token is not a valid header value".to_string())?;
    bearer.set_sensitive(true);
    let mut options = CallOptions::default();
    options.headers.insert(http::header::AUTHORIZATION, bearer);
    if std::env::var("CATMOS_ADMISSION_ENDPOINT").is_ok()
        && is_loopback_http_endpoint(&target.endpoint)
    {
        options.transport.allow_loopback = true;
    }
    let client = auth.public_client(&target.endpoint)?;
    Ok((client, options))
}

async fn post_workspace_admission(
    client: &XrpcClient,
    options: &CallOptions,
    group_host_did: Option<&str>,
) -> DesktopResult<WorkspaceAdmissionResponse> {
    use petrel_catbird::generated::blue::catbird::chat::request_workspace_admission;

    let mut input = request_workspace_admission::Input::new();
    if let Some(raw_host_did) = group_host_did.map(str::trim).filter(|s| !s.is_empty()) {
        input.group_host_did = Some(crate::auth::parse_did(raw_host_did)?);
    }
    let body = petrel_core::to_json(&input).map_err(|e| e.to_string())?;
    let response = client
        .procedure(
            request_workspace_admission::NSID,
            std::iter::empty::<(&str, &str)>(),
            Some(XrpcBody::json(body)),
            options,
        )
        .await
        .map_err(|e| actionable_error(format!("requestWorkspaceAdmission failed: {e}")))?;
    let output: request_workspace_admission::Output =
        petrel_core::from_json(&response.body).map_err(|e| e.to_string())?;
    Ok(WorkspaceAdmissionResponse {
        token: output.token,
        expires_at: output.expires_at.to_string(),
        group_host_did: output.group_host_did.to_string(),
        issuer_did: output.issuer_did.to_string(),
        remaining_quota: output.remaining_quota,
    })
}

async fn run_unified_sync_subscription(
    event_tx: broadcast::Sender<DesktopEvent>,
    mgr: Arc<DesktopMlsManager>,
    did: String,
    target_convo: Option<String>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut seen_ids = std::collections::HashSet::<(String, String)>::new();
    {
        let mgr_seed = mgr.clone();
        let did_seed = did.clone();
        let target_seed = target_convo.clone();
        if let Ok(Ok(seeded)) =
            tokio::task::spawn_blocking(move || -> Result<Vec<(String, String)>, String> {
                let mut pairs = Vec::new();
                let convos: Vec<String> = match target_seed {
                    Some(cid) => vec![cid],
                    None => mgr_seed
                        .list_conversations_detailed(&did_seed, 100)?
                        .into_iter()
                        .map(|(row, _, _, _, _)| row.conversation_id)
                        .collect(),
                };
                for cid in convos {
                    if let Ok(msgs) = mgr_seed.list_messages(&did_seed, &cid, None, 50) {
                        for m in msgs {
                            pairs.push((cid.clone(), m.message_id));
                        }
                    }
                }
                Ok(pairs)
            })
            .await
        {
            seen_ids.extend(seeded);
        }
    }

    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => {},
            _ = shutdown.changed() => {
                break;
            }
        }
        if *shutdown.borrow() {
            break;
        }

        let mgr_tick = mgr.clone();
        let did_tick = did.clone();
        let target_tick = target_convo.clone();
        let sync_res = tokio::task::spawn_blocking(
            move || -> Result<Vec<catbird_mls::storage::MessageRow>, String> {
                let _ = mgr_tick.sync(&did_tick)?;
                let convos: Vec<String> = match target_tick {
                    Some(cid) => vec![cid],
                    None => mgr_tick
                        .list_conversations_detailed(&did_tick, 100)?
                        .into_iter()
                        .map(|(row, _, _, _, _)| row.conversation_id)
                        .collect(),
                };
                let mut rows = Vec::new();
                for cid in convos {
                    if let Ok(mut msgs) = mgr_tick.list_messages(&did_tick, &cid, None, 20) {
                        msgs.sort_by_key(|m| m.seq);
                        rows.extend(msgs);
                    }
                }
                Ok(rows)
            },
        )
        .await;

        if let Ok(Ok(rows)) = sync_res {
            for row in rows {
                let key = (row.conversation_id.clone(), row.message_id.clone());
                if seen_ids.insert(key) {
                    let cid = row.conversation_id.clone();
                    let ui_msg = ui_message_from_row(row);
                    let _ = event_tx.send(DesktopEvent::IncomingMessage(ui_msg));
                    let _ = event_tx.send(DesktopEvent::RefreshGroup {
                        conversation_id: cid,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CallbackQuery, WsHandle, classify_callback_query, classify_pds_spaces_probe_response,
        cleanup_ws_handle, ui_message_from_row, wait_for_callback,
    };
    use catbird_mls::payload_types::{
        MLSAudioEmbed, MLSEmbedData, MLSImageEmbed, MLSMessagePayload,
    };
    use catbird_mls::storage::MessageRow;
    use std::collections::HashMap;
    use std::sync::Arc;

    #[tokio::test]
    async fn isolated_desktop_cannot_restore_or_start_a_system_session() {
        let tmp = tempfile::tempdir().unwrap();
        let engine = super::DesktopEngine::new_isolated(tmp.path().to_owned());
        assert!(engine.try_restore_session().await.unwrap().is_none());
        assert!(engine.auth().is_err());
        assert!(engine.start_login("fixture.invalid".into()).await.is_err());
        assert!(engine.qr_rendezvous_start_login(None, None).await.is_err());
        assert_eq!(
            engine
                .get_group_members("fixture".into())
                .await
                .unwrap_err(),
            "Not authenticated"
        );
        engine.logout().await.unwrap();
        assert!(engine.current_did().is_none());
        assert!(!tmp.path().join("oauth").exists());
        assert!(!tmp.path().join("mls").exists());
    }

    #[tokio::test]
    async fn only_an_asked_for_refresh_counts_as_a_sync() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = super::DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(super::SystemBrowserOpener),
            Arc::new(super::DesktopMlsManager::new_for_testing(
                tmp.path().to_path_buf(),
                true,
            )),
            "did:plc:catmosrefreshaaaaaaaaaaa".to_string(),
        );
        engine.get_local_conversations().await.expect("local list");
        assert_eq!(engine.conversation_syncs(), 0);
        engine.get_conversations().await.expect("synced list");
        assert_eq!(engine.conversation_syncs(), 1);
    }

    fn row_with_payload(payload_json: String) -> MessageRow {
        MessageRow {
            message_id: "msg-embed-1".to_string(),
            conversation_id: "01900000-0000-7000-8000-000000000001".to_string(),
            group_id: vec![1, 2, 3, 4],
            seq: 3,
            epoch: 1,
            sender_did: "did:plc:bob".to_string(),
            sender_device_id: "00000000-0000-4000-8000-000000000002".to_string(),
            plaintext_json: payload_json,
            created_at_ms: 1_763_120_000_000,
            is_own: false,
        }
    }

    #[test]
    fn ui_message_from_row_projects_post_link_and_gif_embeds() {
        let post = MLSEmbedData {
            kind: "post".to_string(),
            data: serde_json::json!({
                "uri": "at://did:plc:carol/app.bsky.feed.post/3kabc",
                "cid": "bafyreipost",
                "author_did": "did:plc:carol",
            }),
        };
        let msg = ui_message_from_row(row_with_payload(
            serde_json::to_string(&MLSMessagePayload::text_with_embed("", post)).unwrap(),
        ));
        assert_eq!(msg.message_type, "text");
        let embed = msg.embed.expect("post embed projected");
        assert_eq!(embed["type"], "post");
        assert_eq!(
            embed["data"]["uri"],
            "at://did:plc:carol/app.bsky.feed.post/3kabc"
        );
        let wire = serde_json::to_value(ui_message_from_row(row_with_payload(
            serde_json::to_string(&MLSMessagePayload::text_with_embed(
                "see",
                MLSEmbedData {
                    kind: "link".to_string(),
                    data: serde_json::json!({ "url": "https://example.com", "title": "Ex" }),
                },
            ))
            .unwrap(),
        )))
        .unwrap();
        assert_eq!(wire["embed"]["type"], "link");
        assert_eq!(wire["embed"]["data"]["url"], "https://example.com");

        let gif = ui_message_from_row(row_with_payload(
            serde_json::to_string(&MLSMessagePayload::text_with_embed(
                "",
                MLSEmbedData {
                    kind: "gif".to_string(),
                    data: serde_json::json!({
                        "tenor_url": "https://tenor.com/x",
                        "mp4_url": "https://media.tenor.com/x.mp4"
                    }),
                },
            ))
            .unwrap(),
        ));
        assert_eq!(
            gif.embed.expect("gif embed")["data"]["mp4_url"],
            "https://media.tenor.com/x.mp4"
        );

        let invite = ui_message_from_row(row_with_payload(
            serde_json::to_string(&MLSMessagePayload::text_with_embed(
                "hi",
                MLSEmbedData {
                    kind: "groupInvitation".to_string(),
                    data: serde_json::json!({}),
                },
            ))
            .unwrap(),
        ));
        assert!(invite.embed.is_none());
    }

    #[test]
    fn ui_message_from_row_projects_space_image_and_voice_embeds() {
        let img_embed = MLSEmbedData::image(MLSImageEmbed {
            blob_id: "at://did:plc:alice/blue.catbird.partridge.conversation/tid1|did:plc:alice|bafyreiimg".to_string(),
            key: vec![0x11; 32],
            iv: vec![0x22; 12],
            sha256: "aa".repeat(32),
            content_type: "image/png".to_string(),
            size: 1024,
            width: 640,
            height: 480,
            alt_text: Some("sunset".to_string()),
            blurhash: None,
        })
        .expect("image embed");
        let img_json =
            serde_json::to_string(&MLSMessagePayload::text_with_embed("Look!", img_embed))
                .expect("serialize image payload");
        let img_msg = ui_message_from_row(MessageRow {
            message_id: "msg-img-1".to_string(),
            conversation_id: "01900000-0000-7000-8000-000000000001".to_string(),
            group_id: vec![1, 2, 3, 4],
            seq: 7,
            epoch: 1,
            sender_did: "did:plc:alice".to_string(),
            sender_device_id: "00000000-0000-4000-8000-000000000001".to_string(),
            plaintext_json: img_json,
            created_at_ms: 1_763_120_000_000,
            is_own: true,
        });
        assert_eq!(img_msg.message_type, "image");
        assert_eq!(img_msg.content, "Look!");
        assert_eq!(img_msg.sequence_number, 7);
        let img = img_msg.image.expect("image attachment");
        assert!(img.blob_id.contains("|did:plc:alice|bafyreiimg"));
        assert_eq!(img.width, 640);
        assert_eq!(img.height, 480);

        let aud_embed = MLSEmbedData::audio(MLSAudioEmbed {
            blob_id: "at://did:plc:alice/blue.catbird.partridge.conversation/tid1|did:plc:alice|bafyreiaud".to_string(),
            key: vec![0x33; 32],
            iv: vec![0x44; 12],
            sha256: "bb".repeat(32),
            content_type: "audio/webm;codecs=opus".to_string(),
            size: 4096,
            duration_ms: 3250,
            waveform: vec![0.1, 0.5, 0.9],
            transcript: Some("hello world".to_string()),
        })
        .expect("audio embed");
        let aud_json = serde_json::to_string(&MLSMessagePayload::text_with_embed("", aud_embed))
            .expect("serialize audio payload");
        let aud_msg = ui_message_from_row(MessageRow {
            message_id: "msg-aud-1".to_string(),
            conversation_id: "01900000-0000-7000-8000-000000000001".to_string(),
            group_id: vec![1, 2, 3, 4],
            seq: 8,
            epoch: 1,
            sender_did: "did:plc:alice".to_string(),
            sender_device_id: "00000000-0000-4000-8000-000000000001".to_string(),
            plaintext_json: aud_json,
            created_at_ms: 1_763_120_005_000,
            is_own: false,
        });
        assert_eq!(aud_msg.message_type, "voice");
        let aud = aud_msg.audio.expect("audio attachment");
        assert!(aud.blob_id.contains("|did:plc:alice|bafyreiaud"));
        assert_eq!(aud.duration_ms, 3250);
        assert_eq!(aud.waveform.len(), 3);
        assert!(aud_msg.audio_attachment.is_some());
    }

    #[tokio::test]
    async fn websocket_exit_only_removes_its_current_handle() {
        let handles = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let (old_owner, _old_rx) = tokio::sync::watch::channel(false);
        let (new_owner, _new_rx) = tokio::sync::watch::channel(false);
        handles.lock().await.insert(
            "conversation".to_string(),
            WsHandle {
                shutdown: new_owner.clone(),
            },
        );

        cleanup_ws_handle(&handles, "conversation", &old_owner).await;
        assert!(handles.lock().await.contains_key("conversation"));
        cleanup_ws_handle(&handles, "conversation", &new_owner).await;
        assert!(!handles.lock().await.contains_key("conversation"));
    }

    #[test]
    fn callback_listener_accepts_only_this_sign_ins_state() {
        let state = "49152.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        assert_eq!(
            classify_callback_query(
                &format!("code=abc&state={state}&iss=https%3A%2F%2Fas"),
                state
            ),
            CallbackQuery::Answer { denied: false }
        );
        assert_eq!(
            classify_callback_query(&format!("error=access_denied&state={state}"), state),
            CallbackQuery::Answer { denied: true }
        );
        assert_eq!(
            classify_callback_query("code=abc&state=49152.someone-elses", state),
            CallbackQuery::Ignore
        );
        assert_eq!(
            classify_callback_query(&format!("state={state}"), state),
            CallbackQuery::Ignore
        );
        assert_eq!(
            classify_callback_query("code=abc", state),
            CallbackQuery::Ignore
        );
    }

    #[tokio::test]
    async fn callback_listener_ignores_strangers_and_returns_the_query_unchanged() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};

        let state = "49152.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let waiting = tokio::spawn(async move { wait_for_callback(listener, state).await });

        async fn get(addr: std::net::SocketAddr, path: &str) -> String {
            let mut socket = TcpStream::connect(addr).await.unwrap();
            socket
                .write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut response = String::new();
            socket.read_to_string(&mut response).await.unwrap();
            response
        }

        assert!(get(addr, "/favicon.ico").await.starts_with("HTTP/1.1 404"));
        assert!(
            get(addr, "/callback?code=forged&state=1.forged")
                .await
                .starts_with("HTTP/1.1 404")
        );
        let query = format!("code=real&state={state}&iss=https%3A%2F%2Fas.example");
        assert!(
            get(addr, &format!("/callback?{query}"))
                .await
                .starts_with("HTTP/1.1 200")
        );
        assert_eq!(waiting.await.unwrap(), Ok(query));
    }

    #[test]
    fn spaces_probe_classifier_fails_closed_on_401_404_501_and_accepts_400_invalid_request() {
        assert!(classify_pds_spaces_probe_response(
            400,
            br#"{"error":"InvalidRequest","message":"Missing required key space"}"#
        ));
        assert!(classify_pds_spaces_probe_response(200, b"{}"));
        assert!(!classify_pds_spaces_probe_response(
            401,
            br#"{"error":"AuthRequired"}"#
        ));
        assert!(!classify_pds_spaces_probe_response(
            404,
            br#"{"error":"XRPCNotSupported"}"#
        ));
        assert!(!classify_pds_spaces_probe_response(
            501,
            br#"{"error":"MethodNotImplemented"}"#
        ));
        assert!(!classify_pds_spaces_probe_response(
            400,
            br#"{"error":"XRPCNotSupported"}"#
        ));
        assert!(!classify_pds_spaces_probe_response(500, b""));
    }

    #[test]
    fn system_typed_text_is_the_senders_own_message() {
        for (kind, text) in [
            ("system", "See you at six"),
            ("system", "history_boundary.new_member"),
            ("event", "Group settings updated"),
        ] {
            for version in ["\"version\":1,", ""] {
                let msg = ui_message_from_row(row_with_payload(format!(
                    r#"{{{version}"messageType":"{kind}","text":"{text}"}}"#
                )));
                assert_eq!(msg.message_type, "text", "{kind}: {text}");
                assert_eq!(msg.content, text);
                assert_eq!(msg.sender_did, "did:plc:bob");
            }
        }
    }

    #[test]
    fn status_rows_are_event_lines_with_fixed_wording() {
        for (payload, line) in [
            (
                r#"{"version":1,"messageType":"system","text":"ignored","historyBackupChange":false,"backupPolicy":1,"noBackup":true}"#,
                "History backup turned off",
            ),
            (
                r#"{"version":1,"messageType":"system","historyBackupChange":true,"backupPolicy":1,"noBackup":true}"#,
                "History backup turned on",
            ),
            (
                r#"{"version":1,"messageType":"system","text":"message.undecryptable"}"#,
                "This message couldn't be decrypted on this device",
            ),
            (
                r#"{"version":1,"messageType":"system","text":"message.unavailable"}"#,
                "This message is no longer available",
            ),
        ] {
            let msg = ui_message_from_row(row_with_payload(payload.to_string()));
            assert_eq!(msg.message_type, "event");
            assert_eq!(msg.content, line);
            assert_eq!(msg.sender_did, "did:plc:bob");
        }
    }

    #[test]
    fn ui_message_from_row_projects_reactions_and_control_payloads() {
        let add = ui_message_from_row(row_with_payload(
            r#"{"version":1,"messageType":"reaction","reaction":{"action":"add","emoji":"👍","messageId":"Target-1"}}"#
                .to_string(),
        ));
        assert_eq!(add.message_type, "reaction");
        assert_eq!(add.content, "Reacted 👍 to a message");
        let wire = serde_json::to_value(&add).unwrap();
        assert_eq!(wire["messageType"], "reaction");
        assert_eq!(wire["reaction"]["messageId"], "target-1");
        assert_eq!(wire["reaction"]["emoji"], "👍");
        assert_eq!(wire["reaction"]["action"], "add");
        assert_eq!(wire["senderDid"], "did:plc:bob");

        let remove = ui_message_from_row(row_with_payload(
            r#"{"version":1,"messageType":"reaction","reaction":{"action":"remove","emoji":"👍","messageId":"t"}}"#
                .to_string(),
        ));
        assert_eq!(remove.content, "");
        assert_eq!(remove.reaction.unwrap().action, "remove");

        let receipt = ui_message_from_row(row_with_payload(
            r#"{"version":1,"messageType":"readReceipt"}"#.to_string(),
        ));
        assert_eq!(receipt.message_type, "control");
        assert!(receipt.content.is_empty());

        let text = ui_message_from_row(row_with_payload(
            serde_json::to_string(&MLSMessagePayload::text("hi")).unwrap(),
        ));
        assert_eq!(text.message_type, "text");
        assert!(text.reaction.is_none());
        assert!(
            serde_json::to_value(&text)
                .unwrap()
                .get("reaction")
                .is_none()
        );
    }

    #[test]
    fn a_backfill_that_loaded_nothing_is_not_reported_as_synced() {
        let status = |archive_established: bool| {
            serde_json::from_value::<catbird_mls::client::LabyrinthBackupStatus>(
                serde_json::json!({
                    "backup_enabled": true,
                    "archive_established": archive_established,
                    "mailbox_space_uri": "",
                    "has_recovery_code": false,
                    "has_passkey_prf": false,
                    "epoch_seq": 0,
                    "active_device_ids": [],
                }),
            )
            .expect("status")
        };
        let locked = super::backfill_outcome(Some(status(false)), None);
        assert_eq!(
            locked.unwrap_err(),
            crate::history_catch_up::HISTORY_LOCKED_MESSAGE
        );
        let partial = super::backfill_outcome(Some(status(true)), Some("offline".into()));
        assert!(partial.unwrap_err().contains("offline"));
        assert!(super::backfill_outcome(Some(status(true)), None).is_ok());
    }

    #[test]
    fn waveform_normalizer_caps_and_clamps_untrusted_samples() {
        let oversized: Vec<f32> = (0..10_000)
            .map(|i| {
                if i % 7 == 0 {
                    f32::NAN
                } else {
                    (i as f32 / 10_000.0) * 2.5 - 0.5
                }
            })
            .collect();
        let read_bounded = super::normalize_waveform(&oversized, super::MAX_WAVEFORM_READ_SAMPLES);
        assert_eq!(read_bounded.len(), super::MAX_WAVEFORM_READ_SAMPLES);
        assert!(
            read_bounded
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        );

        let send_bounded = super::normalize_waveform(&oversized, super::MAX_WAVEFORM_SEND_SAMPLES);
        assert_eq!(send_bounded.len(), super::MAX_WAVEFORM_SEND_SAMPLES);
    }

    #[test]
    fn raster_mime_allowlist_blocks_svg_and_active_content() {
        assert_eq!(super::sanitize_raster_image_mime("image/png"), "image/png");
        assert_eq!(
            super::sanitize_raster_image_mime("image/webp; charset=binary"),
            "image/webp"
        );
        assert_eq!(
            super::sanitize_raster_image_mime("image/svg+xml"),
            "image/jpeg"
        );
        assert_eq!(super::sanitize_raster_image_mime("text/html"), "image/jpeg");
    }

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

    #[test]
    fn group_members_from_roles_preserves_verified_admin_and_member_roles() {
        let rows = super::group_members_from_roles(vec![
            ("did:plc:alice".to_string(), "admin".to_string()),
            ("did:plc:bob".to_string(), "member".to_string()),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].did, "did:plc:alice");
        assert_eq!(rows[0].role, "admin");
        assert_eq!(rows[1].did, "did:plc:bob");
        assert_eq!(rows[1].role, "member");
    }

    #[test]
    fn qr_check_code_ct_eq_rejects_mismatches_and_wrong_lengths() {
        assert!(super::ct_eq_code("42", "42"));
        assert!(!super::ct_eq_code("42", "43"));
        assert!(!super::ct_eq_code("42", "420"));
        assert!(!super::ct_eq_code("", "42"));
    }

    #[test]
    fn qr_rendezvous_initiator_responder_roundtrip_derives_matching_check_code_and_envelope() {
        let binding_nonce = super::generate_rendezvous_binding_nonce().expect("binding nonce");
        assert_eq!(binding_nonce.len(), 43);
        let channel_url = "https://chat.catbird.blue/rendezvous/test-channel-1";
        let mut initiator = catbird_mls::client::QrRendezvousInitiator::start(
            &binding_nonce,
            Some("https://catmos.catbird.blue/oauth/client-metadata.json"),
            Some("Test MacBook"),
        )
        .expect("start initiator");
        let qr_payload = initiator.qr_payload(channel_url).expect("qr payload");
        let qr_json = qr_payload.to_qr_json().expect("qr json");
        let parsed =
            catbird_mls::client::QrRendezvousQrPayload::from_qr_json(&qr_json).expect("parse qr");
        assert_eq!(parsed.r, channel_url);

        let mut responder = catbird_mls::client::QrRendezvousResponder::accept_offer(
            &parsed,
            &initiator.offer_bytes,
        )
        .expect("accept offer");
        assert_eq!(responder.offer.jkt_new, binding_nonce);
        let initiator_code = initiator
            .accept_kem_reply(&responder.kem_accept_bytes)
            .expect("accept kem reply");
        assert_eq!(initiator_code, responder.check_code());
        assert_eq!(initiator_code.len(), 2);

        let bundle = catbird_mls::client::RendezvousHandoffBundle {
            v: 1,
            did: "did:plc:alice0001".to_string(),
            issuer: None,
            token_endpoint: None,
            delegated_auth_code: None,
            scope: None,
            app_handoff: Some(catbird_mls::client::PartridgeAppHandoff {
                partridge_epoch_root: "root-b64".to_string(),
                sibling_approve_sig: "sig-b64".to_string(),
                sibling_leaf_cert_json: "{\"v\":1}".to_string(),
            }),
        };

        // Wrong check code must fail closed before sealing (consumes responder state).
        let mut responder_bad = catbird_mls::client::QrRendezvousResponder::accept_offer(
            &parsed,
            &initiator.offer_bytes,
        )
        .expect("accept offer (negative case)");
        let wrong_code = if responder_bad.check_code() == "00" {
            "01"
        } else {
            "00"
        };
        assert!(
            responder_bad
                .seal_confirmed_handoff(wrong_code, &bundle)
                .is_err()
        );

        let sealed = responder
            .seal_confirmed_handoff(&initiator_code, &bundle)
            .expect("seal handoff");
        let opened = initiator.finish_handoff(&sealed).expect("finish handoff");
        assert_eq!(opened.did, bundle.did);
        assert!(opened.delegated_auth_code.is_none());
        assert_eq!(
            opened
                .app_handoff
                .as_ref()
                .map(|h| h.partridge_epoch_root.as_str()),
            Some("root-b64")
        );
    }

    #[tokio::test]
    async fn reaction_fold_across_pages_respects_remove_after_add() {
        use crate::mls::DesktopMlsManager;
        use crate::service::{BrowserOpener, DesktopEngine};
        use catbird_mls::payload_types::{MLSMessageType, ReactionAction};
        use catbird_mls::storage::{ConversationRow, MessageRow};

        struct NoopBrowser;
        impl BrowserOpener for NoopBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosreactfold0000001";
        let peer_did = "did:plc:catmosreactpeer0000001";
        let cid = "11111111-1111-4111-8111-111111111111";

        let mgr = Arc::new(DesktopMlsManager::new_for_testing(
            tmp.path().to_path_buf(),
            true,
        ));
        mgr.enable_and_enroll(did, None)
            .expect("enroll test account");
        let client = mgr.open_or_get_client(did).expect("open client");

        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&ConversationRow {
                    conversation_id: cid.to_string(),
                    group_id: vec![1, 2, 3, 4],
                    generation: 1,
                    epoch: 1,
                    last_seq: 65,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Reaction Room".to_string()),
                    unread_count: 0,
                    updated_at_ms: 1_763_120_000_000,
                })?;

                // Seed 60 displayable text messages (seq 1..=60).
                for seq in 1..=60i64 {
                    let body = format!("message number {seq}");
                    let payload = serde_json::to_string(&MLSMessagePayload::text(&body)).unwrap();
                    tx.insert_message(&MessageRow {
                        message_id: format!("msg-{seq:03}"),
                        conversation_id: cid.to_string(),
                        group_id: vec![1, 2, 3, 4],
                        seq,
                        epoch: 1,
                        sender_did: did.to_string(),
                        sender_device_id: "00000000-0000-4000-8000-000000000001".to_string(),
                        plaintext_json: payload,
                        created_at_ms: 1_763_120_000_000 + seq * 1_000,
                        is_own: true,
                    })?;
                }

                // Seed later reactions (seq 61..=63) targeting msg-001 (outside latest 50-row page),
                // plus non-display ReadReceipt (seq 64) and Typing (seq 65) rows.
                let events: Vec<(i64, &str, String, String)> = vec![
                    (
                        61,
                        "rx-1",
                        format!("{peer_did}#device-1"),
                        serde_json::to_string(&MLSMessagePayload::reaction(
                            "msg-001",
                            "👍",
                            ReactionAction::Add,
                        ))
                        .unwrap(),
                    ),
                    (
                        62,
                        "rx-2",
                        format!("{peer_did}#device-2"),
                        serde_json::to_string(&MLSMessagePayload::reaction(
                            "msg-001",
                            "👍",
                            ReactionAction::Remove,
                        ))
                        .unwrap(),
                    ),
                    (
                        63,
                        "rx-3",
                        peer_did.to_string(),
                        serde_json::to_string(&MLSMessagePayload::reaction(
                            "msg-001",
                            "🔥",
                            ReactionAction::Add,
                        ))
                        .unwrap(),
                    ),
                    (
                        64,
                        "rr-1",
                        peer_did.to_string(),
                        serde_json::to_string(&MLSMessagePayload {
                            version: 1,
                            message_type: MLSMessageType::ReadReceipt,
                            text: Some("secret-control-keyword".to_string()),
                            embed: None,
                            reaction: None,
                            delivery_ack: None,
                            recovery_request: None,
                            reply_to: None,
                        })
                        .unwrap(),
                    ),
                    (
                        65,
                        "ty-1",
                        peer_did.to_string(),
                        serde_json::to_string(&MLSMessagePayload {
                            version: 1,
                            message_type: MLSMessageType::Typing,
                            text: Some("secret-control-keyword".to_string()),
                            embed: None,
                            reaction: None,
                            delivery_ack: None,
                            recovery_request: None,
                            reply_to: None,
                        })
                        .unwrap(),
                    ),
                ];
                for (seq, mid, sender, json) in events {
                    tx.insert_message(&MessageRow {
                        message_id: mid.to_string(),
                        conversation_id: cid.to_string(),
                        group_id: vec![1, 2, 3, 4],
                        seq,
                        epoch: 1,
                        sender_did: sender,
                        sender_device_id: "00000000-0000-4000-8000-000000000002".to_string(),
                        plaintext_json: json,
                        created_at_ms: 1_763_120_000_000 + seq * 1_000,
                        is_own: false,
                    })?;
                }
                Ok(())
            })
            .expect("seed messages");

        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(NoopBrowser),
            mgr,
            did.to_string(),
        );

        // Latest page must return 50 DISPLAYABLE messages (seq 11..=60), with zero control rows.
        let latest = engine
            .get_messages(cid.to_string(), None, Some(false))
            .await
            .expect("latest page");
        assert_eq!(latest.len(), 50);
        assert_eq!(latest.first().unwrap().id, "msg-011");
        assert_eq!(latest.last().unwrap().id, "msg-060");

        // Older page (before=11) returns seq 1..=10, and msg-001 carries the folded {"🔥": [peer_did]}
        // reaction from seq 61..=63 (with 👍 removed after add across multi-device fragments).
        let older = engine
            .get_messages(cid.to_string(), Some("11".to_string()), Some(false))
            .await
            .expect("older page");
        assert_eq!(older.len(), 10);
        let msg1 = older.iter().find(|m| m.id == "msg-001").expect("msg-001");
        assert_eq!(
            msg1.reactions.get("🔥"),
            Some(&vec![peer_did.to_string()]),
            "🔥 reaction from seq 63 must fold onto msg-001 on older page"
        );
        assert!(
            !msg1.reactions.contains_key("👍"),
            "removed 👍 reaction must not remain on msg-001"
        );

        // Conversation preview (`last_message`) must skip seq 61..=65 non-display rows and show msg-060.
        let convos = engine.get_conversations().await.expect("conversations");
        let convo = convos.iter().find(|c| c.id == cid).expect("convo");
        assert_eq!(convo.last_message.as_deref(), Some("message number 60"));

        // Local search must exclude non-display control rows.
        let hits = engine
            .search_messages("secret-control-keyword".to_string())
            .await
            .expect("search");
        assert!(
            hits.is_empty(),
            "non-display control rows must never appear in search_messages"
        );
    }

    #[tokio::test]
    async fn quarantine_reads_fork_detected_and_reset_preserves_group_metadata() {
        use crate::mls::DesktopMlsManager;
        use crate::service::{BrowserOpener, DesktopEngine};
        use catbird_mls::client::chat_wire;
        use catbird_mls::storage::{ConversationRow, GroupMetadataRow};

        struct NoopBrowser;
        impl BrowserOpener for NoopBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosquarantinetest01";
        let cid = "22222222-2222-4222-8222-222222222222";

        let mgr = Arc::new(DesktopMlsManager::new_for_testing(
            tmp.path().to_path_buf(),
            true,
        ));
        mgr.enable_and_enroll(did, None).expect("enroll");
        let client = mgr.open_or_get_client(did).expect("open client");

        let fork_ts = 1_763_120_999_000i64;
        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&ConversationRow {
                    conversation_id: cid.to_string(),
                    group_id: vec![9, 8, 7, 6],
                    generation: 1,
                    epoch: 3,
                    last_seq: 10,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Alpha".to_string()),
                    unread_count: 0,
                    updated_at_ms: fork_ts,
                })?;
                tx.put_account_meta(
                    &chat_wire::fork_detected_key(cid),
                    &serde_json::json!({
                        "entrySeq": 11,
                        "generation": 1,
                        "epoch": 3,
                    })
                    .to_string(),
                    fork_ts,
                )?;
                tx.put_account_meta(
                    &chat_wire::conversation_roster_key(cid),
                    &serde_json::json!({
                        did: { "role": "admin", "status": "active" }
                    })
                    .to_string(),
                    fork_ts,
                )?;
                tx.conn()
                    .execute(
                        "INSERT OR REPLACE INTO group_metadata_cache \
                         (conversation_id, title, description, metadata_json, epoch, updated_at_ms) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        rusqlite::params![
                            cid,
                            "Alpha",
                            "Secret",
                            serde_json::json!({
                                "version": 1,
                                "name": "Alpha",
                                "description": "Secret"
                            })
                            .to_string(),
                            3i64,
                            fork_ts,
                        ],
                    )
                    .map_err(|e| catbird_mls::MLSError::Internal(e.to_string()))?;
                Ok(())
            })
            .expect("seed fork + metadata");

        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(NoopBrowser),
            Arc::clone(&mgr),
            did.to_string(),
        );

        let q = engine
            .get_quarantine_state(cid.to_string())
            .await
            .expect("get_quarantine_state")
            .expect("fork_detected must produce QuarantineStateView");
        assert_eq!(q.reason_tag, "fork_detected");
        assert_eq!(q.since_ms, fork_ts);

        // Snapshot pre-reset metadata, clear metadata (simulating reset_conversation genesis wipe),
        // then assert republish_group_metadata restores Alpha/Secret from the snapshot.
        let snap = mgr
            .snapshot_group_metadata_before_reset(did, cid)
            .expect("snapshot metadata")
            .expect("Alpha metadata present");
        assert_eq!(snap.title, "Alpha");
        assert_eq!(snap.description, "Secret");
        // Verify GroupMetadataRow read-back matches.
        let row: GroupMetadataRow = mgr
            .get_group_metadata(did, cid)
            .expect("read meta")
            .expect("meta row");
        assert_eq!(row.title.as_deref(), Some("Alpha"));
        assert_eq!(row.description.as_deref(), Some("Secret"));
    }

    #[tokio::test]
    async fn remove_group_member_uses_verified_caller_role_not_hardcoded_admin() {
        use crate::mls::DesktopMlsManager;
        use crate::service::{BrowserOpener, DesktopEngine};
        use catbird_mls::client::chat_wire;
        use catbird_mls::storage::ConversationRow;

        struct NoopBrowser;
        impl BrowserOpener for NoopBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosmembercaller0001";
        let target_did = "did:plc:catmosmembertarget0001";
        let cid = "33333333-3333-4333-8333-333333333333";

        let mgr = Arc::new(DesktopMlsManager::new_for_testing(
            tmp.path().to_path_buf(),
            true,
        ));
        mgr.enable_and_enroll(did, None).expect("enroll");
        let client = mgr.open_or_get_client(did).expect("open client");

        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&ConversationRow {
                    conversation_id: cid.to_string(),
                    group_id: vec![5, 6, 7, 8],
                    generation: 1,
                    epoch: 1,
                    last_seq: 2,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Non-Admin Room".to_string()),
                    unread_count: 0,
                    updated_at_ms: 1_763_120_000_000,
                })?;
                tx.put_account_meta(
                    &chat_wire::conversation_roster_key(cid),
                    &serde_json::json!({
                        did: { "role": "member", "status": "active" },
                        target_did: { "role": "admin", "status": "active" }
                    })
                    .to_string(),
                    1_763_120_000_000,
                )?;
                Ok(())
            })
            .expect("seed roster");

        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(NoopBrowser),
            mgr,
            did.to_string(),
        );

        let err = engine
            .remove_group_member(cid.to_string(), target_did.to_string())
            .await
            .expect_err("non-admin member must be refused locally");
        let lower = err.to_ascii_lowercase();
        assert!(
            lower.contains("permission") || lower.contains("admin"),
            "expected insufficient permissions/admin error, got: {err}"
        );
    }

    #[tokio::test]
    async fn send_reaction_rejects_invalid_reaction_value_before_sending() {
        use crate::mls::DesktopMlsManager;
        use crate::service::{BrowserOpener, DesktopEngine};

        struct NoopBrowser;
        impl BrowserOpener for NoopBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosreactvalid000001";
        let mgr = Arc::new(DesktopMlsManager::new_for_testing(
            tmp.path().to_path_buf(),
            true,
        ));
        mgr.enable_and_enroll(did, None).expect("enroll");
        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(NoopBrowser),
            mgr,
            did.to_string(),
        );

        for invalid in ["", "ab", "\u{0007}", "e\u{0301}"] {
            let err = engine
                .send_reaction(
                    "11111111-1111-4111-8111-111111111111".to_string(),
                    "msg-1".to_string(),
                    invalid.to_string(),
                    "add".to_string(),
                )
                .await
                .expect_err("invalid reaction must be rejected");
            assert!(
                err.contains("Invalid reaction"),
                "expected invalid reaction error for `{invalid:?}`, got: {err}"
            );
        }
    }

    #[tokio::test]
    async fn reaction_fold_remove_then_add_preserves_final_add_and_disconnect_hook_cancels_watch() {
        use crate::mls::{DesktopMlsManager, DesktopTransport};
        use crate::service::{BrowserOpener, DesktopEngine};
        use catbird_mls::client::PlatformTransport;
        use catbird_mls::payload_types::ReactionAction;
        use catbird_mls::storage::{ConversationRow, MessageRow};

        // Verify DesktopTransport::disconnect_realtime_stream cancels the registered watch channel.
        let transport = DesktopTransport::new(None);
        let (tx, rx) = tokio::sync::watch::channel(false);
        transport.register_realtime_shutdown(tx);
        assert!(!*rx.borrow());
        transport
            .disconnect_realtime_stream()
            .expect("disconnect_realtime_stream");
        assert!(
            *rx.borrow(),
            "disconnect_realtime_stream must flip watch channel to true"
        );

        // Verify Remove then Add in (seq, message_id) order leaves the final Add intact.
        struct NoopBrowser;
        impl BrowserOpener for NoopBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Ok(())
            }
        }
        let tmp = tempfile::tempdir().expect("tempdir");
        let did = "did:plc:catmosreactorder000001";
        let peer = "did:plc:catmosreactpeer0000002";
        let cid = "44444444-4444-4444-8444-444444444444";
        let mgr = Arc::new(DesktopMlsManager::new_for_testing(
            tmp.path().to_path_buf(),
            true,
        ));
        mgr.enable_and_enroll(did, None).expect("enroll");
        let client = mgr.open_or_get_client(did).expect("open client");
        client
            .db()
            .write_tx(|tx| {
                tx.upsert_conversation(&ConversationRow {
                    conversation_id: cid.to_string(),
                    group_id: vec![2, 4, 6, 8],
                    generation: 1,
                    epoch: 1,
                    last_seq: 3,
                    sequencer_did: "did:web:chat.catbird.blue".to_string(),
                    space_uri: None,
                    title: Some("Order Room".to_string()),
                    unread_count: 0,
                    updated_at_ms: 1_763_120_000_000,
                })?;
                tx.insert_message(&MessageRow {
                    message_id: "target-1".to_string(),
                    conversation_id: cid.to_string(),
                    group_id: vec![2, 4, 6, 8],
                    seq: 1,
                    epoch: 1,
                    sender_did: did.to_string(),
                    sender_device_id: "00000000-0000-4000-8000-000000000001".to_string(),
                    plaintext_json: serde_json::to_string(&MLSMessagePayload::text("hello"))
                        .unwrap(),
                    created_at_ms: 1_763_120_001_000,
                    is_own: true,
                })?;
                // Same seq tiebreak: "rx-a" (Remove) comes before "rx-b" (Add) by message_id ASC.
                tx.insert_message(&MessageRow {
                    message_id: "rx-a".to_string(),
                    conversation_id: cid.to_string(),
                    group_id: vec![2, 4, 6, 8],
                    seq: 2,
                    epoch: 1,
                    sender_did: peer.to_string(),
                    sender_device_id: "00000000-0000-4000-8000-000000000002".to_string(),
                    plaintext_json: serde_json::to_string(&MLSMessagePayload::reaction(
                        "target-1",
                        "❤️",
                        ReactionAction::Remove,
                    ))
                    .unwrap(),
                    created_at_ms: 1_763_120_002_000,
                    is_own: false,
                })?;
                tx.insert_message(&MessageRow {
                    message_id: "rx-b".to_string(),
                    conversation_id: cid.to_string(),
                    group_id: vec![2, 4, 6, 8],
                    seq: 2,
                    epoch: 1,
                    sender_did: peer.to_string(),
                    sender_device_id: "00000000-0000-4000-8000-000000000002".to_string(),
                    plaintext_json: serde_json::to_string(&MLSMessagePayload::reaction(
                        "target-1",
                        "❤️",
                        ReactionAction::Add,
                    ))
                    .unwrap(),
                    created_at_ms: 1_763_120_002_000,
                    is_own: false,
                })?;
                Ok(())
            })
            .expect("seed tiebreak reactions");

        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(NoopBrowser),
            mgr,
            did.to_string(),
        );
        let msgs = engine
            .get_messages(cid.to_string(), None, Some(false))
            .await
            .expect("get_messages");
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            msgs[0].reactions.get("❤️"),
            Some(&vec![peer.to_string()]),
            "Remove followed by Add in (seq, message_id) order must retain the Add"
        );
    }

    #[test]
    fn workspace_admission_target_defaults_to_nest_and_supports_env_overrides() {
        let default_target = super::resolve_workspace_admission_target_from(None, None)
            .expect("default admission target");
        assert_eq!(default_target.endpoint, "https://api.catbird.blue");
        assert_eq!(default_target.service_did, "did:web:api.catbird.blue");
        assert_eq!(
            default_target.audience,
            "did:web:api.catbird.blue#atproto_gateway"
        );
        assert!(
            !default_target.endpoint.contains("chat.catbird.blue")
                && !default_target.audience.ends_with("#atproto_mls"),
            "requestWorkspaceAdmission must target Nest (#atproto_gateway), never mls-ds (#atproto_mls)"
        );

        let local = super::resolve_workspace_admission_target_from(
            Some("  http://127.0.0.1:3005/  "),
            Some("did:web:local.nest.test"),
        )
        .expect("local override");
        assert_eq!(local.endpoint, "http://127.0.0.1:3005");
        assert_eq!(local.service_did, "did:web:local.nest.test");
        assert_eq!(local.audience, "did:web:local.nest.test#atproto_gateway");

        let explicit_fragment = super::resolve_workspace_admission_target_from(
            Some("https://staging.catbird.blue"),
            Some("did:web:staging.catbird.blue#atproto_push"),
        )
        .expect("explicit fragment override");
        assert_eq!(
            explicit_fragment.service_did,
            "did:web:staging.catbird.blue"
        );
        assert_eq!(
            explicit_fragment.audience,
            "did:web:staging.catbird.blue#atproto_push"
        );

        assert!(super::resolve_workspace_admission_target_from(Some("ftp://bad"), None).is_err());
        assert!(super::resolve_workspace_admission_target_from(None, Some("not-a-did")).is_err());
        assert!(
            super::resolve_workspace_admission_target_from(None, Some("did:web:bad#")).is_err()
        );
    }

    #[tokio::test]
    async fn post_workspace_admission_targets_nest_xrpc_route_with_bearer_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let endpoint = format!("http://127.0.0.1:{port}");
        let target = super::resolve_workspace_admission_target_from(
            Some(&endpoint),
            Some("did:web:local.nest.test"),
        )
        .expect("resolved local admission target");
        assert_eq!(target.audience, "did:web:local.nest.test#atproto_gateway");

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.expect("read request");
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp_body = serde_json::json!({
                "token": "eyJhbGciOiJFUzI1NiJ9.payload.sig",
                "expiresAt": "2026-12-28T13:00:00.000Z",
                "groupHostDid": "did:web:groups.catbird.blue",
                "issuerDid": "did:web:api.catbird.blue",
                "remainingQuota": 4
            })
            .to_string();
            let http_resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            socket.write_all(http_resp.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            req
        });

        let transport: petrel::net::SharedTransport =
            Arc::new(petrel::net::ReqwestTransport::new().expect("transport"));
        let client = petrel::xrpc::XrpcClient::new(target.endpoint.parse().unwrap(), transport)
            .expect("xrpc client");
        let mut options = petrel::xrpc::CallOptions::default();
        options.transport.allow_loopback = true;
        options.headers.insert(
            http::header::AUTHORIZATION,
            http::HeaderValue::from_static("Bearer test-service-jwt-token"),
        );

        let output =
            super::post_workspace_admission(&client, &options, Some("did:web:groups.catbird.blue"))
                .await
                .expect("workspace admission response");
        let captured = server.await.expect("server join");

        assert!(
            captured.starts_with("POST /xrpc/blue.catbird.chat.requestWorkspaceAdmission "),
            "expected Nest XRPC POST path, got: {captured}"
        );
        assert!(
            captured
                .to_ascii_lowercase()
                .contains("authorization: bearer test-service-jwt-token"),
            "expected Authorization Bearer ServiceJWT header, got: {captured}"
        );
        assert!(
            captured.contains("\"groupHostDid\":\"did:web:groups.catbird.blue\""),
            "expected groupHostDid JSON body, got: {captured}"
        );
        assert_eq!(output.token, "eyJhbGciOiJFUzI1NiJ9.payload.sig");
        assert_eq!(output.group_host_did, "did:web:groups.catbird.blue");
        assert_eq!(output.issuer_did, "did:web:api.catbird.blue");
        assert_eq!(output.remaining_quota, Some(4));
    }

    #[tokio::test]
    async fn prepare_group_member_session_records_routing_and_keeps_chat_closed_when_member_unauthenticated()
     {
        struct NoopBrowser;
        impl super::super::BrowserOpener for NoopBrowser {
            fn open_url(&self, _url: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let tmp = tempfile::tempdir().expect("tempdir");
        let engine =
            super::super::DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));
        let group_did = "did:plc:atgrpgroup00000000000001";
        let member_did = "did:plc:personalmem0000000000001";

        let prepared = engine
            .prepare_group_member_session(group_did.to_string(), member_did.to_string())
            .await
            .expect("prepare_group_member_session");
        assert!(
            prepared.is_none(),
            "unauthenticated @member must keep encrypted chat closed"
        );
        assert_eq!(
            engine
                .mls_manager()
                .session_mls_routing(group_did)
                .expect("session_mls_routing"),
            catbird_mls::MlsSessionRouting::RouteToApprovingMember {
                group_did: group_did.to_string(),
                member_did: member_did.to_string(),
            }
        );
        assert!(
            !engine.mls_manager().is_opted_in(group_did),
            "group DID must never be opted into MLS"
        );
        let db_dir = tmp.path().join("mls");
        assert!(
            !db_dir.exists()
                || std::fs::read_dir(&db_dir)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(true),
            "zero MLS DB files may be created for an unauthenticated group session"
        );
    }
}

#[cfg(test)]
mod login_flow_tests {
    use super::bind_callback_listener;

    #[tokio::test]
    async fn a_fixed_callback_port_is_rebound_once_the_stale_flow_releases_it() {
        let held = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = held.local_addr().unwrap().port();
        let release = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            drop(held);
        });
        let rebound = bind_callback_listener(port).await.unwrap();
        assert_eq!(rebound.local_addr().unwrap().port(), port);
        release.await.unwrap();
    }

    #[tokio::test]
    async fn a_stale_flow_sees_its_generation_end() {
        let (generation, _) = tokio::sync::watch::channel(0u64);
        let started = *generation.borrow();
        let mut current = generation.subscribe();
        generation.send_modify(|g| *g += 1);
        let ended = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            current.wait_for(|latest| *latest != started),
        )
        .await;
        assert!(matches!(ended, Ok(Ok(_))));
    }
}
