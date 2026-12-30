use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::blocking::{run_blocking, run_blocking_raw};
use crate::commands::require_session;
use crate::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousStartView {
    pub channel_url: String,
    pub qr_json: String,
    pub expires_in: u64,
    pub jkt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousPollView {
    /// `"waiting" | "check_code" | "completed" | "oauth_required" | "expired"`
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub did: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_handoff: Option<catbird_mls::client::PartridgeAppHandoff>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousScannedView {
    pub channel_url: String,
    pub check_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_label: Option<String>,
    pub requested_jkt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousConfirmView {
    pub channel_url: String,
    pub handoff_sent: bool,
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

async fn delete_rendezvous_channel_best_effort(state: &AppState, url: String) {
    let tx = state.mls_manager.transport();
    let _ = run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(tx.as_ref(), &url)
    })
    .await;
}

#[tauri::command]
pub async fn qr_rendezvous_start_login(
    state: State<'_, AppState>,
    relay_url: Option<String>,
    device_label: Option<String>,
) -> Result<QrRendezvousStartView, String> {
    // Clean up any previous abandoned QR session before starting a fresh one.
    if let Some(prev) = state.qr_initiator.lock().await.take() {
        delete_rendezvous_channel_best_effort(&state, prev.channel_url).await;
    }

    let binding_nonce = generate_rendezvous_binding_nonce()?;
    let label = device_label
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(default_desktop_device_label);
    let client_id = state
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
        .unwrap_or_else(crate::mls::TauriMlsManager::default_rendezvous_relay_url);
    let offer_bytes = initiator.offer_bytes.clone();
    let tx = state.mls_manager.transport();
    let created = run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::post_rendezvous_offer(
            tx.as_ref(),
            &relay_base,
            &offer_bytes,
        )
    })
    .await?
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

    *state.qr_initiator.lock().await = Some(crate::PendingQrInitiatorState {
        initiator,
        channel_url: created.url,
        last_etag: created.etag,
        check_code: None,
    });

    Ok(view)
}

#[tauri::command]
pub async fn qr_rendezvous_poll_login(
    state: State<'_, AppState>,
) -> Result<QrRendezvousPollView, String> {
    let (channel_url, last_etag, current_check_code) = {
        let guard = state.qr_initiator.lock().await;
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

    let tx = state.mls_manager.transport();
    let poll_url = channel_url.clone();
    let etag_for_poll = last_etag.clone();
    let polled = run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::get_rendezvous_frame(
            tx.as_ref(),
            &poll_url,
            Some(etag_for_poll.as_str()),
        )
    })
    .await?
    .map_err(|e| format!("QR poll failed: {e}"))?;

    match polled {
        catbird_mls::client::RendezvousPollResult::NotModified { .. } => Ok(QrRendezvousPollView {
            stage: if current_check_code.is_some() {
                "check_code".to_string()
            } else {
                "waiting".to_string()
            },
            check_code: current_check_code,
            did: None,
            app_handoff: None,
        }),
        catbird_mls::client::RendezvousPollResult::ExpiredOrNotFound => {
            let _ = state.qr_initiator.lock().await.take();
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
                let mut guard = state.qr_initiator.lock().await;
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
            let active = {
                let mut guard = state.qr_initiator.lock().await;
                guard
                    .take()
                    .ok_or_else(|| "QR session expired".to_string())?
            };
            delete_rendezvous_channel_best_effort(&state, active.channel_url.clone()).await;

            let bundle = active
                .initiator
                .finish_handoff(&body)
                .map_err(|e| format!("Could not decrypt QR handoff bundle: {e}"))?;
            let app_handoff = bundle.app_handoff.clone();

            let already_signed_in = state
                .current_did()
                .as_deref()
                .is_some_and(|current| current.eq_ignore_ascii_case(&bundle.did));
            if already_signed_in {
                if let Some(ref handoff) = app_handoff {
                    if !handoff.sibling_leaf_cert_json.trim().is_empty() {
                        let mgr = state.mls_manager.clone();
                        let did_copy = bundle.did.clone();
                        let cert = handoff.sibling_leaf_cert_json.clone();
                        let _ = run_blocking_raw(move || {
                            let _ = mgr.store_own_admission_proof(&did_copy, &cert);
                        })
                        .await;
                    }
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

#[tauri::command]
pub async fn qr_rendezvous_cancel_login(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(prev) = state.qr_initiator.lock().await.take() {
        delete_rendezvous_channel_best_effort(&state, prev.channel_url).await;
    }
    Ok(())
}

#[tauri::command]
pub async fn qr_rendezvous_scan_offer(
    state: State<'_, AppState>,
    qr_json: String,
) -> Result<QrRendezvousScannedView, String> {
    let (_auth, _did) = require_session(&state)?;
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

    let tx = state.mls_manager.transport();
    let get_url = channel_url.clone();
    let offer_bytes = match run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::get_rendezvous_frame(
            tx.as_ref(),
            &get_url,
            None,
        )
    })
    .await?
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

    let tx_put = state.mls_manager.transport();
    let put_url = channel_url.clone();
    run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::put_rendezvous_frame(
            tx_put.as_ref(),
            &put_url,
            "\"1\"",
            &kem_accept_bytes,
        )
    })
    .await?
    .map_err(|e| format!("Could not send QR acceptance frame: {e}"))?;

    *state.qr_responder.lock().await = Some(crate::PendingQrResponderState {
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

#[derive(Debug, Clone)]
struct QrApprovalTargetInput {
    target_device_id: String,
    expected_signature_public_key: [u8; 32],
    expected_auth_generation: i64,
}

fn verify_issued_sibling_leaf_approval_for_target(
    cert_json: &str,
    expected_did: &str,
    expected_device_id: &str,
    expected_signature_public_key: &[u8; 32],
    expected_auth_generation: i64,
) -> Result<String, String> {
    let parsed: serde_json::Value = serde_json::from_str(cert_json)
        .map_err(|e| format!("parse issued siblingLeafApproval JSON: {e}"))?;
    let approver_device_id = parsed
        .get("approverDeviceId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "issued siblingLeafApproval missing approverDeviceId".to_string())?;
    let approver_pk_val = parsed
        .get("approverSigningPublicKey")
        .ok_or_else(|| "issued siblingLeafApproval missing approverSigningPublicKey".to_string())?;
    let approver_pk_vec = catbird_mls::client::chat_wire::json_bytes(approver_pk_val)
        .map_err(|e| format!("decode issued siblingLeafApproval approverSigningPublicKey: {e}"))?;
    let approver_pk: [u8; 32] = approver_pk_vec.try_into().map_err(|_| {
        "issued siblingLeafApproval approverSigningPublicKey must be 32 bytes".to_string()
    })?;
    if &approver_pk == expected_signature_public_key {
        return Err(
            "issued siblingLeafApproval approverSigningPublicKey cannot equal requesterSigningPublicKey"
                .to_string(),
        );
    }

    let approver_leaf = vec![(
        expected_did.to_owned(),
        approver_device_id.to_owned(),
        approver_pk,
    )];
    catbird_mls::client::chat_wire::verify_sibling_leaf_approval(
        &parsed,
        expected_did,
        expected_device_id,
        expected_signature_public_key,
        expected_auth_generation,
        &approver_leaf,
    )
    .map_err(|e| format!("issued siblingLeafApproval verification failed: {e}"))?;

    let sig_val = parsed
        .get("signature")
        .ok_or_else(|| "issued siblingLeafApproval missing signature".to_string())?;
    let sig_bytes = catbird_mls::client::chat_wire::json_bytes(sig_val)
        .map_err(|e| format!("decode issued siblingLeafApproval signature: {e}"))?;
    if sig_bytes.len() != 64 {
        return Err(format!(
            "expected 64-byte Ed25519 signature in siblingLeafApproval, got {} bytes",
            sig_bytes.len()
        ));
    }
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&sig_bytes))
}

#[allow(clippy::too_many_arguments)]
fn confirm_qr_rendezvous_handoff_flow<FDelete, FList, FApprove, FIssued, FSeal, FPut>(
    did: &str,
    channel_url: &str,
    expected_check_code: &str,
    entered_check_code: &str,
    target: Option<QrApprovalTargetInput>,
    epoch_root: String,
    mut delete_channel: FDelete,
    mut list_devices: FList,
    mut approve_device: FApprove,
    mut issued_sibling_leaf_approval: FIssued,
    seal_bundle: FSeal,
    mut put_frame: FPut,
) -> Result<QrRendezvousConfirmView, String>
where
    FDelete: FnMut(),
    FList: FnMut() -> Result<Vec<catbird_mls::client::RegisteredDeviceInfo>, String>,
    FApprove: FnMut(&str) -> Result<(), String>,
    FIssued: FnMut(&str) -> Result<Option<String>, String>,
    FSeal: FnOnce(&str, &catbird_mls::client::RendezvousHandoffBundle) -> Result<Vec<u8>, String>,
    FPut: FnMut(&[u8]) -> Result<(), String>,
{
    // Constant-time check-code verification BEFORE any device lookup, DS/PDS approval,
    // signing, or secret release; on mismatch destroy the relay channel immediately.
    if !ct_eq_code(entered_check_code, expected_check_code) {
        delete_channel();
        return Err(
            "The 2-digit security check code did not match. Approval aborted for your safety."
                .to_string(),
        );
    }

    let app_handoff = if let Some(target) = target {
        let canonical_target = target.target_device_id.trim();
        let build_res: Result<catbird_mls::client::PartridgeAppHandoff, String> = (|| {
            let live_target = list_devices()?
                .into_iter()
                .find(|d| d.device_id.eq_ignore_ascii_case(canonical_target))
                .ok_or_else(|| {
                    format!("target device {canonical_target} no longer present in device list")
                })?;
            if live_target.signature_public_key.as_slice() != target.expected_signature_public_key {
                return Err(format!(
                    "live target device {canonical_target} requesterSigningPublicKey changed since confirmation"
                ));
            }
            if live_target.auth_generation != target.expected_auth_generation {
                return Err(format!(
                    "live target device {canonical_target} requesterAuthGeneration {} changed from confirmed {}",
                    live_target.auth_generation, target.expected_auth_generation
                ));
            }
            approve_device(canonical_target)?;
            let sibling_leaf_cert_json = issued_sibling_leaf_approval(canonical_target)?
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "device {canonical_target} was approved but no issued siblingLeafApproval certificate was persisted"
                    )
                })?;
            let sibling_approve_sig = verify_issued_sibling_leaf_approval_for_target(
                &sibling_leaf_cert_json,
                did,
                canonical_target,
                &target.expected_signature_public_key,
                target.expected_auth_generation,
            )?;
            Ok(catbird_mls::client::PartridgeAppHandoff {
                partridge_epoch_root: epoch_root,
                sibling_approve_sig,
                sibling_leaf_cert_json: sibling_leaf_cert_json.trim().to_string(),
            })
        })();
        match build_res {
            Ok(handoff) => Some(handoff),
            Err(err) => {
                delete_channel();
                return Err(err);
            }
        }
    } else {
        None
    };

    let handoff_sent = app_handoff.is_some();
    let bundle = catbird_mls::client::RendezvousHandoffBundle {
        v: 1,
        did: did.to_string(),
        issuer: None,
        token_endpoint: None,
        delegated_auth_code: None,
        scope: None,
        app_handoff,
    };

    let sealed_frame = match seal_bundle(entered_check_code, &bundle) {
        Ok(frame) => frame,
        Err(err) => {
            delete_channel();
            return Err(format!("Could not seal QR handoff bundle: {err}"));
        }
    };

    put_frame(&sealed_frame)?;
    Ok(QrRendezvousConfirmView {
        channel_url: channel_url.to_string(),
        handoff_sent,
    })
}

#[tauri::command]
pub async fn qr_rendezvous_confirm_handoff(
    state: State<'_, AppState>,
    entered_check_code: String,
    target_device_id: Option<String>,
    expected_signature_public_key: Option<Vec<u8>>,
    expected_auth_generation: Option<i64>,
) -> Result<QrRendezvousConfirmView, String> {
    let (_auth, did) = require_session(&state)?;
    let active = {
        let mut guard = state.qr_responder.lock().await;
        guard
            .take()
            .ok_or_else(|| "No pending QR approval session".to_string())?
    };

    let target = match target_device_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(device_id) => {
            let pk_vec = expected_signature_public_key.ok_or_else(|| {
                "expectedSignaturePublicKey is required when approving a target device".to_string()
            })?;
            let pk: [u8; 32] = pk_vec
                .try_into()
                .map_err(|_| "expectedSignaturePublicKey must be 32 bytes".to_string())?;
            let auth_gen = expected_auth_generation
                .filter(|g| *g >= 1)
                .ok_or_else(|| {
                    "expectedAuthGeneration (>= 1) is required when approving a target device"
                        .to_string()
                })?;
            Some(QrApprovalTargetInput {
                target_device_id: device_id,
                expected_signature_public_key: pk,
                expected_auth_generation: auth_gen,
            })
        }
        None => None,
    };

    let mgr = state.mls_manager.clone();
    let tx = state.mls_manager.transport();
    let channel_url = active.channel_url.clone();
    let expected_code = active.responder.check_code().to_string();
    let responder = active.responder;

    run_blocking(move || {
        let epoch_root = if target.is_some() {
            let status = mgr.status(&did)?;
            let approver_device_id = mgr.current_device_id(&did).ok().flatten();
            let payload = serde_json::json!({
                "v": 1,
                "mailboxSpaceUri": status.as_ref().map(|s| s.mailbox_space_uri.clone()).unwrap_or_default(),
                "epochSeq": status.as_ref().map(|s| s.epoch_seq).unwrap_or(0),
                "approverDeviceId": approver_device_id,
                "requestedJkt": target.as_ref().map(|t| t.target_device_id.clone()).unwrap_or_default(),
            });
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(payload.to_string().as_bytes())
        } else {
            String::new()
        };

        let tx_delete = tx.clone();
        let delete_url = channel_url.clone();
        let tx_put = tx.clone();
        let put_url = channel_url.clone();
        let mgr_list = mgr.clone();
        let did_list = did.clone();
        let mgr_approve = mgr.clone();
        let did_approve = did.clone();
        let mgr_issued = mgr.clone();
        let did_issued = did.clone();

        confirm_qr_rendezvous_handoff_flow(
            &did,
            &channel_url,
            &expected_code,
            &entered_check_code,
            target,
            epoch_root,
            || {
                let _ = catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                    tx_delete.as_ref(),
                    &delete_url,
                );
            },
            || mgr_list.list_devices(&did_list),
            |target_id| mgr_approve.approve_device(&did_approve, target_id),
            |target_id| mgr_issued.issued_sibling_leaf_approval(&did_issued, target_id),
            |code, bundle| {
                responder
                    .seal_confirmed_handoff(code, bundle)
                    .map_err(|e| e.to_string())
            },
            |frame| {
                catbird_mls::client::qr_rendezvous::relay_http::put_rendezvous_frame(
                    tx_put.as_ref(),
                    &put_url,
                    "\"2\"",
                    frame,
                )
                .map(|_| ())
                .map_err(|e| format!("Could not deliver encrypted QR handoff: {e}"))
            },
        )
    })
    .await
}

#[tauri::command]
pub async fn qr_rendezvous_abort_responder(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(prev) = state.qr_responder.lock().await.take() {
        delete_rendezvous_channel_best_effort(&state, prev.channel_url).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ct_eq_code, generate_rendezvous_binding_nonce};

    #[test]
    fn qr_check_code_ct_eq_rejects_mismatches_and_wrong_lengths() {
        assert!(ct_eq_code("42", "42"));
        assert!(!ct_eq_code("42", "43"));
        assert!(!ct_eq_code("42", "420"));
        assert!(!ct_eq_code("", "42"));
    }

    #[test]
    fn qr_rendezvous_initiator_responder_roundtrip_derives_matching_check_code_and_envelope() {
        let binding_nonce = generate_rendezvous_binding_nonce().expect("binding nonce");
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

        let responder = catbird_mls::client::QrRendezvousResponder::accept_offer(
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
        let responder_bad = catbird_mls::client::QrRendezvousResponder::accept_offer(
            &parsed,
            &initiator.offer_bytes,
        )
        .expect("accept offer (negative case)");
        let wrong_code = if responder_bad.check_code() == "00" {
            "01"
        } else {
            "00"
        };
        assert!(responder_bad
            .seal_confirmed_handoff(wrong_code, &bundle)
            .is_err());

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

        let confirm_with_handoff = super::QrRendezvousConfirmView {
            channel_url: channel_url.to_string(),
            handoff_sent: opened.app_handoff.is_some(),
        };
        let serialized = serde_json::to_value(&confirm_with_handoff).expect("serialize confirm");
        assert_eq!(serialized["handoffSent"], serde_json::json!(true));
        let confirm_without_handoff = super::QrRendezvousConfirmView {
            channel_url: channel_url.to_string(),
            handoff_sent: false,
        };
        let serialized_none =
            serde_json::to_value(&confirm_without_handoff).expect("serialize confirm");
        assert_eq!(serialized_none["handoffSent"], serde_json::json!(false));
    }

    fn make_registered_device(
        device_id: &str,
        signature_public_key: &[u8; 32],
        auth_generation: i64,
    ) -> catbird_mls::client::RegisteredDeviceInfo {
        use base64::Engine as _;
        use sha2::Digest as _;
        catbird_mls::client::RegisteredDeviceInfo {
            device_id: device_id.to_string(),
            device_name: Some("New Device".to_string()),
            signature_public_key: signature_public_key.to_vec(),
            key_id: base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(sha2::Sha256::digest(signature_public_key)),
            auth_generation,
            status: "pending_approval".to_string(),
            created_at: "2026-12-29T12:00:00.000Z".to_string(),
            last_active_at: None,
            dormant_at: None,
            labyrinth_device_key_hex: None,
            is_current_device: false,
            unrecognized: true,
            predates_this_device: false,
            admitted_this_device: false,
        }
    }

    const VALID_SIBLING_CERT_VECTOR: &str = r#"{"$type":"blue.catbird.chat.defs#siblingLeafApproval","approverDeviceId":"11111111-1111-4111-8111-111111111111","approverKeyId":"ht5cgTeh7Dk-5dvmebgjDUSSvFUI9wVjzYk3lgRKG0Y","approverSigningPublicKey":{"$bytes":"/xAe9BT/V4bzELfwo2hvRC482flYpNmGy4UGq1tXe+s="},"requesterDeviceId":"22222222-2222-4222-8222-222222222222","requesterSigningPublicKey":{"$bytes":"Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs="},"requesterAuthGeneration":2,"issuedAt":"2026-12-29T12:00:00.000Z","signature":{"$bytes":"3cEqjHkSxJc9/t8aXCxtnFUz7zTqqEV9fvEkg3N5/R5KpyYo//sgQQOWFG3kR67RdFiI2Hm2Y16BckOktkGHDQ=="}}"#;

    #[test]
    fn qr_confirm_handoff_mismatched_check_code_aborts_before_any_ds_or_approval_call() {
        let did = "did:plc:alice0000000000000000001";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x33u8; 32];
        let mut deleted = 0usize;
        let mut listed = 0usize;
        let mut approved = 0usize;
        let mut issued_reads = 0usize;
        let mut sealed = 0usize;
        let mut put_calls = 0usize;

        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-bad",
            "47",
            "99",
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 1,
            }),
            "epoch-root".to_string(),
            || deleted += 1,
            || {
                listed += 1;
                Ok(vec![make_registered_device(target_id, &target_pk, 1)])
            },
            |_| {
                approved += 1;
                Ok(())
            },
            |_| {
                issued_reads += 1;
                Ok(None)
            },
            |_, _| {
                sealed += 1;
                Ok(vec![1, 2, 3])
            },
            |_| {
                put_calls += 1;
                Ok(())
            },
        )
        .expect_err("mismatched check code must abort");

        assert!(err.contains("did not match"), "unexpected error: {err}");
        assert_eq!(deleted, 1, "relay channel must be deleted on mismatch");
        assert_eq!(listed, 0, "must not call list_devices on mismatch");
        assert_eq!(approved, 0, "must not call approve_device on mismatch");
        assert_eq!(
            issued_reads, 0,
            "must not read issued_sibling_leaf_approval on mismatch"
        );
        assert_eq!(sealed, 0, "must not seal handoff on mismatch");
        assert_eq!(put_calls, 0, "must not upload Stage-3 frame on mismatch");
    }

    #[test]
    fn qr_confirm_handoff_fails_closed_on_key_rotation_gen_change_ds_error_or_tampered_cert() {
        let did = "did:plc:alice0000000000000000001";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x3bu8; 32];
        let rotated_pk = [0x99u8; 32];

        // 1. Live key changed since confirmation -> fail closed before approve_device.
        let mut deleted = 0usize;
        let mut approved = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-1",
            "47",
            "47",
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            "epoch-root".to_string(),
            || deleted += 1,
            || Ok(vec![make_registered_device(target_id, &rotated_pk, 2)]),
            |_| {
                approved += 1;
                Ok(())
            },
            |_| Ok(None),
            |_, _| Ok(vec![1]),
            |_| Ok(()),
        )
        .expect_err("rotated key must fail closed");
        assert!(err.contains("requesterSigningPublicKey changed"));
        assert_eq!(deleted, 1);
        assert_eq!(approved, 0);

        // 2. Live auth_generation changed -> fail closed before approve_device.
        let mut deleted = 0usize;
        let mut approved = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-2",
            "47",
            "47",
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            "epoch-root".to_string(),
            || deleted += 1,
            || Ok(vec![make_registered_device(target_id, &target_pk, 3)]),
            |_| {
                approved += 1;
                Ok(())
            },
            |_| Ok(None),
            |_, _| Ok(vec![1]),
            |_| Ok(()),
        )
        .expect_err("auth_generation change must fail closed");
        assert!(err.contains("requesterAuthGeneration"));
        assert_eq!(deleted, 1);
        assert_eq!(approved, 0);

        // 3. approve_device (DS / PDS verification) fails -> fail closed, delete channel, no seal.
        let mut deleted = 0usize;
        let mut sealed = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-3",
            "47",
            "47",
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            "epoch-root".to_string(),
            || deleted += 1,
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_| Err("PDS blue.catbird.chat.device mismatch".to_string()),
            |_| Ok(None),
            |_, _| {
                sealed += 1;
                Ok(vec![1])
            },
            |_| Ok(()),
        )
        .expect_err("PDS/DS error must fail closed");
        assert!(err.contains("PDS"));
        assert_eq!(deleted, 1);
        assert_eq!(sealed, 0);

        // 4. Tampered issued certificate fails closed.
        let valid_cert = VALID_SIBLING_CERT_VECTOR.to_string();
        let mut tampered_val: serde_json::Value = serde_json::from_str(&valid_cert).unwrap();
        let mut sig_bytes =
            catbird_mls::client::chat_wire::json_bytes(&tampered_val["signature"]).unwrap();
        sig_bytes[0] ^= 0xff;
        use base64::Engine as _;
        tampered_val["signature"] = serde_json::json!({
            "$bytes": base64::engine::general_purpose::STANDARD.encode(&sig_bytes)
        });
        let tampered_cert = tampered_val.to_string();

        let mut deleted = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-4",
            "47",
            "47",
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            "epoch-root".to_string(),
            || deleted += 1,
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_| Ok(()),
            |_| Ok(Some(tampered_cert.clone())),
            |_, _| Ok(vec![1]),
            |_| Ok(()),
        )
        .expect_err("tampered cert must fail closed");
        assert!(err.contains("verification failed"));
        assert_eq!(deleted, 1);

        // 5. Valid live approval succeeds and seals verified PartridgeAppHandoff.
        let mut approved_ids = Vec::new();
        let mut sealed_handoff_present = false;
        let ok = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-5",
            "47",
            "47",
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            "epoch-root-ok".to_string(),
            || panic!("must not delete channel on success"),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |id| {
                approved_ids.push(id.to_string());
                Ok(())
            },
            |_| Ok(Some(valid_cert.clone())),
            |_, bundle| {
                sealed_handoff_present = bundle.app_handoff.is_some();
                Ok(vec![9, 9, 9])
            },
            |_| Ok(()),
        )
        .expect("valid approval must succeed");
        assert!(ok.handoff_sent);
        assert!(sealed_handoff_present);
        assert_eq!(approved_ids, vec![target_id.to_string()]);
    }
}
