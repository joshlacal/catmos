use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::blocking::run_blocking_raw;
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
            let mut active = {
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

#[tauri::command]
pub async fn qr_rendezvous_confirm_handoff(
    state: State<'_, AppState>,
    entered_check_code: String,
    partridge_epoch_root: Option<String>,
    sibling_approve_sig: Option<String>,
    sibling_leaf_cert_json: Option<String>,
) -> Result<QrRendezvousConfirmView, String> {
    let (_auth, did) = require_session(&state)?;
    let mut active = {
        let mut guard = state.qr_responder.lock().await;
        guard
            .take()
            .ok_or_else(|| "No pending QR approval session".to_string())?
    };

    // Constant-time check-code verification BEFORE any secret release;
    // on mismatch, destroy the relay channel immediately per draft spec §4.4.
    if !ct_eq_code(&entered_check_code, active.responder.check_code()) {
        delete_rendezvous_channel_best_effort(&state, active.channel_url.clone()).await;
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

    let handoff_sent = app_handoff.is_some();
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
            delete_rendezvous_channel_best_effort(&state, channel_url.clone()).await;
            return Err(format!("Could not seal QR handoff bundle: {err}"));
        }
    };

    let tx_put = state.mls_manager.transport();
    let put_url = channel_url.clone();
    run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::put_rendezvous_frame(
            tx_put.as_ref(),
            &put_url,
            "\"2\"",
            &sealed_frame,
        )
    })
    .await?
    .map_err(|e| format!("Could not deliver encrypted QR handoff: {e}"))?;

    Ok(QrRendezvousConfirmView {
        channel_url,
        handoff_sent,
    })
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
}
