mod auth;
mod chat_payload;
mod commands;
pub mod mls;
#[cfg(test)]
#[rustfmt::skip]
#[path = "../../../catbird-mls/tests/support/native_archive_auth.rs"]
pub(crate) mod native_archive_auth;
mod native_keyring;
mod recovery;

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, RwLock};

use tauri::Manager;
use tokio::sync::Mutex;

fn resolve_data_dir() -> std::path::PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home).join("files").join("catmos");
        }
        return std::path::PathBuf::from("/data/local/tmp").join("catmos");
    }

    if let Some(path) = dirs::data_local_dir() {
        return path.join("catmos");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(home).join(".catmos");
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

pub(crate) struct PendingQrInitiatorState {
    pub initiator: catbird_mls::client::QrRendezvousInitiator,
    pub channel_url: String,
    pub last_etag: String,
    pub check_code: Option<String>,
}

pub(crate) struct PendingQrResponderState {
    pub responder: catbird_mls::client::QrRendezvousResponder,
    pub channel_url: String,
}

pub struct AppState {
    pub mls_manager: Arc<mls::TauriMlsManager>,
    /// DID of the signed-in account.
    pub(crate) session_did: RwLock<Option<String>>,
    /// The OAuth client, opened on first use because it needs the OS keyring.
    auth: std::sync::Mutex<Option<Arc<auth::DesktopAuth>>>,
    pub ws_handles: Arc<Mutex<HashMap<String, WsHandle>>>,
    pub kp_monitor: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub sync_loop: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub data_dir: std::path::PathBuf,
    /// Bumped whenever a pending desktop sign-in stops being the current one:
    /// a new sign-in, Cancel, or sign-out. A flow only finishes, emits or
    /// activates its account while the generation it started with is current.
    pub(crate) login_generation: tokio::sync::watch::Sender<u64>,
    /// Monotonically incremented whenever a new desktop message search begins
    /// so superseded background scans abort early between conversations.
    pub(crate) search_generation: Arc<AtomicU64>,
    /// Held while a flow checks that it is current and activates its account,
    /// and while Cancel or sign-out invalidates it, so the two cannot interleave.
    pub(crate) login_gate: Mutex<()>,
    /// Held by a flow from its last currency check through the token exchange
    /// and any cleanup, so a replaced flow's cleanup never runs after the flow
    /// that replaced it has stored a session for the same account.
    pub(crate) login_completion: Mutex<()>,
    /// Active P2 QR rendezvous initiator session (new device waiting to sign in).
    pub(crate) qr_initiator: Mutex<Option<PendingQrInitiatorState>>,
    /// Active P2 QR rendezvous responder session (existing device approving a scanned QR).
    pub(crate) qr_responder: Mutex<Option<PendingQrResponderState>>,
}

impl AppState {
    /// Makes any pending desktop sign-in stale. The caller holds `login_gate`
    /// when the invalidation must not race an activation.
    pub(crate) fn invalidate_pending_login(&self) -> u64 {
        self.login_generation
            .send_modify(|generation| *generation += 1);
        *self.login_generation.borrow()
    }

    pub(crate) fn set_session_did(&self, did: String) {
        if let Ok(mut guard) = self.session_did.write() {
            *guard = Some(did);
        }
    }

    pub(crate) fn clear_session_auth(&self) {
        if let Ok(mut guard) = self.session_did.write() {
            *guard = None;
        }
    }

    pub(crate) fn current_did(&self) -> Option<String> {
        self.session_did.read().ok().and_then(|g| g.clone())
    }

    #[cfg(test)]
    pub(crate) fn new_for_testing(
        data_dir: std::path::PathBuf,
        mls_manager: Arc<mls::TauriMlsManager>,
    ) -> Self {
        Self {
            mls_manager,
            session_did: RwLock::new(None),
            auth: std::sync::Mutex::new(None),
            ws_handles: Arc::new(Mutex::new(HashMap::new())),
            kp_monitor: Mutex::new(None),
            sync_loop: Mutex::new(None),
            data_dir,
            login_generation: tokio::sync::watch::Sender::new(0),
            search_generation: Arc::new(AtomicU64::new(0)),
            login_gate: Mutex::new(()),
            login_completion: Mutex::new(()),
            qr_initiator: Mutex::new(None),
            qr_responder: Mutex::new(None),
        }
    }

    /// The desktop OAuth client. Fails, without signing anyone out, while
    /// the OS keyring cannot be reached.
    pub(crate) fn auth(&self) -> Result<Arc<auth::DesktopAuth>, String> {
        let mut guard = self
            .auth
            .lock()
            .map_err(|_| "sign-in state is unavailable".to_string())?;
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let opened = Arc::new(auth::DesktopAuth::open(
            &self.data_dir,
            &mls::TauriMlsManager::home_ds_did(),
        )?);
        *guard = Some(Arc::clone(&opened));
        Ok(opened)
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // ctl #2: Create only the empty data directory on startup — never open any SQLite DB
    // or upload KeyPackages until explicit per-DID opt-in.
    let data_dir = resolve_data_dir();
    std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| {
        panic!(
            "Failed to create data directory {}: {}",
            data_dir.display(),
            e
        )
    });

    let mls_manager = Arc::new(mls::TauriMlsManager::new(data_dir.clone()));
    let app_state = AppState {
        mls_manager,
        session_did: RwLock::new(None),
        auth: std::sync::Mutex::new(None),
        ws_handles: Arc::new(Mutex::new(HashMap::new())),
        kp_monitor: Mutex::new(None),
        sync_loop: Mutex::new(None),
        data_dir,
        login_generation: tokio::sync::watch::Sender::new(0),
        search_generation: Arc::new(AtomicU64::new(0)),
        login_gate: Mutex::new(()),
        login_completion: Mutex::new(()),
        qr_initiator: Mutex::new(None),
        qr_responder: Mutex::new(None),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_notification::init())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            commands::auth::start_login,
            commands::auth::cancel_login,
            commands::auth::try_restore_session,
            commands::auth::logout,
            commands::auth::delete_account_data,
            commands::auth::retire_current_device,
            commands::conversations::get_conversations,
            commands::conversations::list_direct_requests,
            commands::conversations::accept_direct_request,
            commands::conversations::decline_direct_request,
            commands::conversations::subscribe_conversation,
            commands::conversations::unsubscribe_conversation,
            commands::conversations::subscribe_all_events,
            commands::conversations::unsubscribe_all_events,
            commands::conversations::leave_conversation,
            commands::messaging::send_message,
            commands::messaging::warm_send_service_auth,
            commands::messaging::send_image,
            commands::messaging::send_voice,
            commands::messaging::fetch_and_decrypt_blob,
            commands::messaging::get_messages,
            commands::messaging::fetch_new_messages,
            commands::messaging::send_reaction,
            commands::messaging::send_typing,
            commands::messaging::update_cursor,
            commands::messaging::search_messages,
            commands::groups::create_group,
            commands::groups::get_group_members,
            commands::groups::promote_member,
            commands::groups::demote_member,
            commands::groups::remove_group_member,
            commands::groups::get_group_metadata,
            commands::groups::update_group_metadata,
            commands::groups::add_group_members,
            commands::groups::get_profiles,
            commands::groups::search_users,
            commands::groups::check_opt_in_status,
            commands::groups::report_spam,
            commands::groups::create_block,
            commands::groups::delete_block,
            commands::groups::list_own_blocks,
            commands::labyrinth::labyrinth_probe_pds_spaces,
            commands::labyrinth::labyrinth_enable_and_enroll,
            commands::labyrinth::labyrinth_status,
            commands::labyrinth::labyrinth_sync_backfill,
            commands::labyrinth::labyrinth_restore_archived_conversations,
            commands::labyrinth::labyrinth_restore_conversation_history,
            commands::labyrinth::labyrinth_current_device_id,
            commands::labyrinth::labyrinth_setup_recovery_code,
            commands::labyrinth::labyrinth_restore_recovery_code,
            commands::labyrinth::labyrinth_register_passkey_prf,
            commands::labyrinth::labyrinth_restore_passkey_prf,
            commands::labyrinth::labyrinth_is_device_pending_approval,
            commands::labyrinth::labyrinth_approve_device,
            commands::labyrinth::labyrinth_list_devices,
            commands::labyrinth::labyrinth_revoke_device,
            commands::labyrinth::labyrinth_revoke_device_live,
            commands::labyrinth::labyrinth_initiate_otc,
            commands::labyrinth::labyrinth_start_otc,
            commands::labyrinth::labyrinth_respond_otc,
            commands::labyrinth::labyrinth_complete_otc,
            commands::labyrinth::start_otc_with_generated_code,
            commands::labyrinth::poll_otc,
            commands::labyrinth::list_pending_otc,
            commands::labyrinth::cancel_otc,
            commands::labyrinth::propose_peer_repin,
            commands::labyrinth::repin_peer,
            commands::labyrinth::list_passkey_bundles_for_rp_id,
            commands::labyrinth::set_witness_endpoint,
            commands::labyrinth::cross_check_witness,
            commands::labyrinth::store_own_admission_proof,
            commands::labyrinth::sign_sibling_leaf_approval,
            commands::labyrinth::labyrinth_verify_and_reindex_history,
            commands::labyrinth::labyrinth_get_read_state,
            commands::labyrinth::labyrinth_advance_read_state,
            commands::labyrinth::labyrinth_list_read_states,
            commands::qr_rendezvous::qr_rendezvous_start_login,
            commands::qr_rendezvous::qr_rendezvous_poll_login,
            commands::qr_rendezvous::qr_rendezvous_cancel_login,
            commands::qr_rendezvous::qr_rendezvous_scan_offer,
            commands::qr_rendezvous::qr_rendezvous_confirm_handoff,
            commands::qr_rendezvous::qr_rendezvous_abort_responder,
            commands::invites::get_contact_invite_policy,
            commands::invites::parse_invite_link_url,
            commands::invites::create_invite_link,
            commands::invites::revoke_invite_link,
            commands::invites::preview_invite_link,
            commands::invites::list_invite_links,
            commands::invites::redeem_invite_link,
            commands::invites::resolve_join_request,
            commands::invites::withdraw_join_request,
            commands::invites::list_join_requests,
            commands::invites::list_own_join_requests,
        ])
        .setup(|app| {
            let app_handle = app.handle().clone();
            let state = app.state::<AppState>();
            state.mls_manager.attach_app_handle(app_handle);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Catmos");
}
