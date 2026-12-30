use tauri::State;

use crate::commands::blocking::with_mls;
use crate::commands::{
    log_catmos, require_session, require_session_did, start_kp_monitor, start_sync_loop,
};
use crate::AppState;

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

/// Whether the account's server implements Spaces. A server that does
/// answers a request with no `space` parameter with 400, not "not supported".
#[tauri::command]
pub async fn labyrinth_probe_pds_spaces(state: State<'_, AppState>) -> Result<bool, String> {
    let Ok((auth, did)) = require_session(&state) else {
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
        // Couldn't ask: report an error so the app offers Retry instead of
        // calling the server unsupported.
        Err(e) => {
            return Err(format!(
                "Could not reach your server to check Spaces support: {e}"
            ))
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

#[tauri::command]
pub async fn labyrinth_sync_backfill(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<catbird_mls::client::LabyrinthBackupStatus>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        match mgr.restore_archived_conversations(&did) {
            Ok(summary) => {
                log_catmos!(
                    "labyrinth_sync_backfill: discovered={}, restored_convos={}, restored_msgs={}, errors={:?}",
                    summary.conversations_discovered,
                    summary.conversations_restored,
                    summary.messages_restored,
                    summary.errors
                );
            }
            Err(e) => {
                log_catmos!("labyrinth_sync_backfill archive restore warning: {e}");
            }
        }
        if let Err(e) = mgr.flush_labyrinth_queue(&did) {
            log_catmos!("labyrinth_sync_backfill flush warning: {e}");
        }
        mgr.status(&did)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_restore_archived_conversations(
    state: State<'_, AppState>,
    did: String,
) -> Result<crate::mls::LabyrinthArchiveRestoreSummary, String> {
    let did = require_session_did(&state, &did)?;
    let summary = with_mls(&state, move |mgr| mgr.restore_archived_conversations(&did)).await?;
    log_catmos!(
        "labyrinth_restore_archived_conversations: discovered={}, restored_convos={}, restored_msgs={}, errors={:?}",
        summary.conversations_discovered,
        summary.conversations_restored,
        summary.messages_restored,
        summary.errors
    );
    Ok(summary)
}

#[tauri::command]
pub async fn labyrinth_restore_conversation_history(
    state: State<'_, AppState>,
    did: String,
    conversation_id: String,
) -> Result<u32, String> {
    let did = require_session_did(&state, &did)?;
    let cid = conversation_id.trim().to_string();
    let count = with_mls(&state, move |mgr| {
        mgr.restore_conversation_from_owner_mailbox(&did, &cid)
    })
    .await?;
    log_catmos!(
        "labyrinth_restore_conversation_history: restored_msgs={}",
        count
    );
    Ok(count)
}

#[tauri::command]
pub async fn labyrinth_enable_and_enroll(
    state: State<'_, AppState>,
    did: String,
    granted_scopes: Option<Vec<String>>,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let did = require_session_did(&state, &did)?;
    let did_for_enroll = did.clone();
    let status = with_mls(&state, move |mgr| {
        mgr.enable_and_enroll(&did_for_enroll, granted_scopes)
    })
    .await?;

    start_kp_monitor(&state, did.clone()).await;
    start_sync_loop(&state, did).await;
    Ok(status)
}

#[tauri::command]
pub async fn labyrinth_status(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<catbird_mls::client::LabyrinthBackupStatus>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.status(&did)).await
}

#[tauri::command]
pub async fn labyrinth_current_device_id(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<String>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.current_device_id(&did)).await
}

#[tauri::command]
pub async fn labyrinth_setup_recovery_code(
    state: State<'_, AppState>,
    did: String,
) -> Result<String, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.setup_recovery_code(&did)).await
}

#[tauri::command]
pub async fn labyrinth_restore_recovery_code(
    state: State<'_, AppState>,
    did: String,
    recovery_code_input: String,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let did = require_session_did(&state, &did)?;
    let did_for_restore = did.clone();
    let status = with_mls(&state, move |mgr| {
        let status = mgr.restore_recovery_code(&did_for_restore, &recovery_code_input)?;
        let _ = mgr.set_opted_in(&did_for_restore, true);
        match mgr.restore_archived_conversations(&did_for_restore) {
            Ok(summary) => {
                log_catmos!(
                    "post-recovery-code archive restore: discovered={}, restored_convos={}, restored_msgs={}, errors={:?}",
                    summary.conversations_discovered,
                    summary.conversations_restored,
                    summary.messages_restored,
                    summary.errors
                );
            }
            Err(e) => {
                log_catmos!("post-recovery-code archive restore warning: {e}");
            }
        }
        Ok(status)
    })
    .await?;
    start_kp_monitor(&state, did.clone()).await;
    start_sync_loop(&state, did).await;
    Ok(status)
}

#[tauri::command]
pub async fn labyrinth_register_passkey_prf(
    state: State<'_, AppState>,
    did: String,
    credential_id: Vec<u8>,
    prf_output32: Vec<u8>,
    rp_id: Option<String>,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.register_passkey_prf(&did, credential_id, prf_output32, rp_id)
    })
    .await
}

#[tauri::command]
pub async fn list_passkey_bundles_for_rp_id(
    state: State<'_, AppState>,
    did: String,
    rp_id: String,
) -> Result<Vec<catbird_mls::client::PasskeyBundleView>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.list_passkey_bundles_for_rp_id(&did, rp_id)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_restore_passkey_prf(
    state: State<'_, AppState>,
    did: String,
    credential_id: Vec<u8>,
    prf_output32: Vec<u8>,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let did = require_session_did(&state, &did)?;
    let did_for_restore = did.clone();
    let status = with_mls(&state, move |mgr| {
        let status = mgr.restore_passkey_prf(&did_for_restore, credential_id, prf_output32)?;
        let _ = mgr.set_opted_in(&did_for_restore, true);
        match mgr.restore_archived_conversations(&did_for_restore) {
            Ok(summary) => {
                log_catmos!(
                    "post-passkey archive restore: discovered={}, restored_convos={}, restored_msgs={}, errors={:?}",
                    summary.conversations_discovered,
                    summary.conversations_restored,
                    summary.messages_restored,
                    summary.errors
                );
            }
            Err(e) => {
                log_catmos!("post-passkey archive restore warning: {e}");
            }
        }
        Ok(status)
    })
    .await?;
    start_kp_monitor(&state, did.clone()).await;
    start_sync_loop(&state, did).await;
    Ok(status)
}

#[tauri::command]
pub async fn labyrinth_is_device_pending_approval(
    state: State<'_, AppState>,
    did: String,
) -> Result<bool, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.is_device_pending_approval(&did)).await
}

#[tauri::command]
pub async fn labyrinth_approve_device(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.approve_device(&did, &target_device_id)?;
        mgr.status(&did)?
            .ok_or_else(|| "Backup status isn't available after approving the device".to_string())
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_list_devices(
    state: State<'_, AppState>,
    did: String,
) -> Result<Vec<catbird_mls::client::RegisteredDeviceInfo>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.list_devices(&did)).await
}

#[tauri::command]
pub async fn labyrinth_revoke_device(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<catbird_mls::client::LabyrinthRevocationOutcome, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.revoke_device(&did, &target_device_id)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_revoke_device_live(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<catbird_mls::client::DeviceRevocationReport, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.revoke_device_live(&did, &target_device_id)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_initiate_otc(
    state: State<'_, AppState>,
    did: String,
) -> Result<catbird_mls::client::OtcPairingOffer, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.initiate_otc(&did)).await
}

#[tauri::command]
pub async fn labyrinth_start_otc(
    state: State<'_, AppState>,
    did: String,
    six_digit_code: String,
) -> Result<catbird_mls::client::OtcInitiatedSession, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.start_otc(&did, &six_digit_code)).await
}

#[tauri::command]
pub async fn labyrinth_respond_otc(
    state: State<'_, AppState>,
    did: String,
    session_id_hex: String,
    six_digit_code: Option<String>,
) -> Result<(), String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.respond_otc(&did, &session_id_hex, six_digit_code.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_complete_otc(
    state: State<'_, AppState>,
    did: String,
    six_digit_code: String,
) -> Result<catbird_mls::client::OtcPairingCompletion, String> {
    let did = require_session_did(&state, &did)?;
    let did_for_otc = did.clone();
    let completion = with_mls(&state, move |mgr| {
        let res = mgr.complete_otc(&did_for_otc, &six_digit_code)?;
        let _ = mgr.set_opted_in(&did_for_otc, true);
        match mgr.restore_archived_conversations(&did_for_otc) {
            Ok(summary) => {
                log_catmos!(
                    "post-otc archive restore: discovered={}, restored_convos={}, restored_msgs={}, errors={:?}",
                    summary.conversations_discovered,
                    summary.conversations_restored,
                    summary.messages_restored,
                    summary.errors
                );
            }
            Err(e) => {
                log_catmos!("post-otc archive restore warning: {e}");
            }
        }
        Ok(res)
    })
    .await?;
    start_kp_monitor(&state, did.clone()).await;
    start_sync_loop(&state, did).await;
    Ok(completion)
}

#[tauri::command]
pub async fn labyrinth_verify_and_reindex_history(
    state: State<'_, AppState>,
    did: String,
    conversation_id: String,
) -> Result<u32, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.verify_and_reindex_history(&did, &conversation_id)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_get_read_state(
    state: State<'_, AppState>,
    did: String,
    conversation_id: String,
) -> Result<Option<catbird_mls::client::MailboxReadStateRecord>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.get_read_state(&did, &conversation_id)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_advance_read_state(
    state: State<'_, AppState>,
    did: String,
    conversation_id: String,
    candidate_seq: u64,
) -> Result<catbird_mls::client::MailboxReadStateRecord, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.advance_read_state(&did, &conversation_id, candidate_seq)
    })
    .await
}

#[tauri::command]
pub async fn labyrinth_list_read_states(
    state: State<'_, AppState>,
    did: String,
) -> Result<Vec<catbird_mls::client::MailboxReadStateRecord>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.list_read_states(&did)).await
}

#[tauri::command]
pub async fn start_otc_with_generated_code(
    state: State<'_, AppState>,
    did: String,
) -> Result<catbird_mls::client::OtcInitiatedPairing, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.start_otc_with_generated_code(&did)).await
}

#[tauri::command]
pub async fn poll_otc(
    state: State<'_, AppState>,
    did: String,
    six_digit_code: String,
) -> Result<catbird_mls::client::OtcPairingPollOutcome, String> {
    let did = require_session_did(&state, &did)?;
    let did_for_poll = did.clone();
    let outcome = with_mls(&state, move |mgr| {
        let outcome = mgr.poll_otc(&did_for_poll, &six_digit_code)?;
        if matches!(
            outcome,
            catbird_mls::client::OtcPairingPollOutcome::Completed { .. }
        ) {
            let _ = mgr.set_opted_in(&did_for_poll, true);
            let _ = mgr.restore_archived_conversations(&did_for_poll);
        }
        Ok(outcome)
    })
    .await?;
    if matches!(
        outcome,
        catbird_mls::client::OtcPairingPollOutcome::Completed { .. }
    ) {
        start_kp_monitor(&state, did.clone()).await;
        start_sync_loop(&state, did).await;
    }
    Ok(outcome)
}

#[tauri::command]
pub async fn list_pending_otc(
    state: State<'_, AppState>,
    did: String,
) -> Result<Vec<catbird_mls::client::PendingOtcSessionInfo>, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.list_pending_otc(&did)).await
}

#[tauri::command]
pub async fn cancel_otc(state: State<'_, AppState>, did: String) -> Result<(), String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.cancel_otc(&did)).await
}

#[tauri::command]
pub async fn propose_peer_repin(
    state: State<'_, AppState>,
    did: String,
    peer_did: String,
) -> Result<catbird_mls::client::PeerRepinProposalInfo, String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.propose_peer_repin(&did, &peer_did)).await
}

#[tauri::command]
pub async fn repin_peer(
    state: State<'_, AppState>,
    did: String,
    peer_did: String,
    confirmed_head: Vec<u8>,
) -> Result<(), String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.repin_peer(&did, &peer_did, confirmed_head)
    })
    .await
}

#[tauri::command]
pub async fn set_witness_endpoint(
    state: State<'_, AppState>,
    did: String,
    endpoint: Option<String>,
) -> Result<(), String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| mgr.set_witness_endpoint(&did, endpoint)).await
}

#[tauri::command]
pub async fn cross_check_witness(
    state: State<'_, AppState>,
    did: String,
    target_did: Option<String>,
) -> Result<catbird_mls::client::WitnessCrossCheckReport, String> {
    let did = require_session_did(&state, &did)?;
    let target = target_did.unwrap_or_else(|| did.clone());
    with_mls(&state, move |mgr| mgr.cross_check_witness(&did, &target)).await
}

#[tauri::command]
pub async fn store_own_admission_proof(
    state: State<'_, AppState>,
    did: String,
    proof_json: String,
) -> Result<(), String> {
    let did = require_session_did(&state, &did)?;
    with_mls(&state, move |mgr| {
        mgr.store_own_admission_proof(&did, &proof_json)
    })
    .await
}

#[tauri::command]
pub async fn sign_sibling_leaf_approval(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
    target_signature_public_key: Vec<u8>,
    target_auth_generation: i64,
) -> Result<String, String> {
    let (_auth, session_did) = require_session(&state)?;
    if !session_did.eq_ignore_ascii_case(did.trim()) {
        return Err("Signed-in account does not match approval DID".to_string());
    }
    with_mls(&state, move |mgr| {
        mgr.sign_sibling_leaf_approval(
            &did,
            &target_device_id,
            &target_signature_public_key,
            target_auth_generation,
        )
    })
    .await
}

#[tauri::command]
pub async fn issued_sibling_leaf_approval(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<Option<String>, String> {
    let (_auth, session_did) = require_session(&state)?;
    if !session_did.eq_ignore_ascii_case(did.trim()) {
        return Err("Signed-in account does not match approval DID".to_string());
    }
    with_mls(&state, move |mgr| {
        mgr.issued_sibling_leaf_approval(&did, &target_device_id)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::classify_pds_spaces_probe_response;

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
}
