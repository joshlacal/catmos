//! Thin Tauri 2 adapter forwarding IPC commands and [`DesktopEvent`]s to
//! `catmos-desktop-core`.

mod commands;

use std::sync::{Arc, RwLock};

use catmos_desktop_core::{
    resolve_data_dir, BrowserOpener, DesktopEngine, DesktopEvent, SystemBrowserOpener,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_shell::ShellExt;

struct TauriBrowserOpener {
    app_handle: RwLock<Option<AppHandle>>,
}

impl TauriBrowserOpener {
    fn new() -> Self {
        Self {
            app_handle: RwLock::new(None),
        }
    }

    fn set_app_handle(&self, handle: AppHandle) {
        if let Ok(mut guard) = self.app_handle.write() {
            *guard = Some(handle);
        }
    }
}

impl BrowserOpener for TauriBrowserOpener {
    fn open_url(&self, url: &str) -> Result<(), String> {
        if let Ok(guard) = self.app_handle.read() {
            if let Some(app) = guard.as_ref() {
                #[allow(deprecated)]
                return app.shell().open(url, None).map_err(|e| e.to_string());
            }
        }
        SystemBrowserOpener.open_url(url)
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

    let browser = Arc::new(TauriBrowserOpener::new());
    let engine = DesktopEngine::new(data_dir, Arc::clone(&browser) as Arc<dyn BrowserOpener>);

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .manage(engine)
        .invoke_handler(tauri::generate_handler![
            commands::start_login,
            commands::cancel_login,
            commands::try_restore_session,
            commands::logout,
            commands::delete_account_data,
            commands::retire_current_device,
            commands::get_conversations,
            commands::list_direct_requests,
            commands::accept_direct_request,
            commands::decline_direct_request,
            commands::create_group,
            commands::send_message,
            commands::warm_send_service_auth,
            commands::send_image,
            commands::send_voice,
            commands::get_messages,
            commands::get_image_attachment,
            commands::fetch_and_decrypt_blob,
            commands::get_group_members,
            commands::subscribe_conversation,
            commands::unsubscribe_conversation,
            commands::subscribe_all_events,
            commands::unsubscribe_all_events,
            commands::fetch_new_messages,
            commands::get_profiles,
            commands::send_reaction,
            commands::send_typing,
            commands::update_cursor,
            commands::search_users,
            commands::check_opt_in_status,
            commands::promote_member,
            commands::demote_member,
            commands::remove_group_member,
            commands::get_group_metadata,
            commands::update_group_metadata,
            commands::add_group_members,
            commands::leave_conversation,
            commands::search_messages,
            commands::report_spam,
            commands::reset_group,
            commands::republish_group_metadata,
            commands::create_block,
            commands::delete_block,
            commands::list_own_blocks,
            commands::get_quarantine_state,
            commands::confirm_manual_reset,
            commands::labyrinth_probe_pds_spaces,
            commands::labyrinth_enable_and_enroll,
            commands::labyrinth_status,
            commands::labyrinth_sync_backfill,
            commands::labyrinth_restore_archived_conversations,
            commands::labyrinth_restore_conversation_history,
            commands::labyrinth_current_device_id,
            commands::labyrinth_setup_recovery_code,
            commands::labyrinth_restore_recovery_code,
            commands::labyrinth_register_passkey_prf,
            commands::labyrinth_restore_passkey_prf,
            commands::labyrinth_is_device_pending_approval,
            commands::labyrinth_approve_device,
            commands::labyrinth_list_devices,
            commands::labyrinth_revoke_device,
            commands::labyrinth_revoke_device_live,
            commands::labyrinth_initiate_otc,
            commands::labyrinth_start_otc,
            commands::labyrinth_respond_otc,
            commands::labyrinth_complete_otc,
            commands::start_otc_with_generated_code,
            commands::poll_otc,
            commands::list_pending_otc,
            commands::cancel_otc,
            commands::propose_peer_repin,
            commands::repin_peer,
            commands::list_passkey_bundles_for_rp_id,
            commands::set_witness_endpoint,
            commands::cross_check_witness,
            commands::store_own_admission_proof,
            commands::qr_rendezvous_start_login,
            commands::qr_rendezvous_poll_login,
            commands::qr_rendezvous_cancel_login,
            commands::qr_rendezvous_scan_offer,
            commands::qr_rendezvous_confirm_handoff,
            commands::qr_rendezvous_abort_responder,
            commands::labyrinth_verify_and_reindex_history,
            commands::labyrinth_get_read_state,
            commands::labyrinth_advance_read_state,
            commands::labyrinth_list_read_states,
            commands::labyrinth_get_circle_owner_state,
            commands::labyrinth_put_circle_owner_state,
            commands::labyrinth_merge_circle_owner_state,
            commands::labyrinth_clear_circle_acl_tombstone,
            commands::labyrinth_list_circle_owner_states,
            commands::get_contact_invite_policy,
            commands::parse_invite_link_url,
            commands::create_invite_link,
            commands::revoke_invite_link,
            commands::preview_invite_link,
            commands::list_invite_links,
            commands::redeem_invite_link,
            commands::resolve_join_request,
            commands::withdraw_join_request,
            commands::list_join_requests,
            commands::list_own_join_requests,
        ])
        .setup(move |app| {
            let app_handle = app.handle().clone();
            browser.set_app_handle(app_handle.clone());
            let mut rx = app.state::<Arc<DesktopEngine>>().subscribe_events();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(DesktopEvent::OAuthSignedIn(resp)) => {
                            let _ = app_handle.emit("oauth-signed-in", &resp);
                        }
                        Ok(DesktopEvent::OAuthError(err)) => {
                            let _ = app_handle.emit("oauth-error", &err);
                        }
                        Ok(DesktopEvent::IncomingMessage(msg)) => {
                            let _ = app_handle.emit("mls-incoming-message", &msg);
                        }
                        Ok(DesktopEvent::RefreshGroup { conversation_id }) => {
                            let _ = app_handle.emit("mls-refresh-group", &conversation_id);
                        }
                        Ok(DesktopEvent::PlatformChange(event)) => {
                            let _ = app_handle.emit("mls://platform-change", &event);
                        }
                        Ok(DesktopEvent::ConnectionStatus(status)) => {
                            let _ = app_handle.emit("mls-connection-status", &status);
                        }
                        Ok(DesktopEvent::Reaction(ev)) => {
                            let _ = app_handle.emit("mls-reaction-event", &ev);
                        }
                        Ok(DesktopEvent::Typing(ev)) => {
                            let _ = app_handle.emit(
                                "mls-typing-event",
                                serde_json::json!({
                                    "conversationId": ev.conversation_id,
                                    "senderDid": ev.actor_did,
                                    "isTyping": ev.is_typing,
                                }),
                            );
                        }
                        Ok(DesktopEvent::GroupReset(ev)) => {
                            let _ = app_handle.emit(
                                "mls:group-reset",
                                serde_json::json!({
                                    "convoId": ev.conversation_id,
                                    "newGroupId": ev.new_group_id,
                                    "resetGeneration": ev.new_reset_generation,
                                    "resetBy": ev.reset_by,
                                    "reason": ev.reason,
                                }),
                            );
                        }
                        Ok(DesktopEvent::QuarantineEntered(ev)) => {
                            let _ = app_handle.emit(
                                "mls://quarantined",
                                serde_json::json!({
                                    "convoId": ev.conversation_id,
                                    "reasonTag": ev.state.reason_tag,
                                    "suspectedDids": ev.state.suspected_dids,
                                }),
                            );
                        }
                        Ok(DesktopEvent::QuarantineCleared(ev)) => {
                            let _ = app_handle.emit(
                                "mls://quarantine-cleared",
                                serde_json::json!({
                                    "convoId": ev.conversation_id,
                                }),
                            );
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Catmos");
}
