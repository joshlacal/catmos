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

#[derive(Debug, Clone, PartialEq, Eq)]
struct QrRelayOrigin {
    host: String,
    port: u16,
}

fn parse_https_qr_relay_origin(raw: &str) -> Result<(url::Url, QrRelayOrigin), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("QR rendezvous URL must not be empty".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("QR rendezvous URL must not contain whitespace".to_string());
    }
    if trimmed.contains('\\') || trimmed.contains('?') || trimmed.contains('#') {
        return Err(
            "QR rendezvous URL must not contain query strings, fragments, or backslashes"
                .to_string(),
        );
    }
    if let Some(after_scheme) = trimmed.split_once("://").map(|(_, rest)| rest) {
        let authority = after_scheme.split('/').next().unwrap_or(after_scheme);
        if authority.contains('@') {
            return Err("QR rendezvous URL must not contain userinfo".to_string());
        }
    }
    let parsed =
        url::Url::parse(trimmed).map_err(|_| "QR rendezvous URL is not a valid URL".to_string())?;
    if parsed.scheme() != "https" {
        return Err("QR rendezvous URL must use the https scheme".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("QR rendezvous URL must not contain userinfo".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("QR rendezvous URL must not contain query strings or fragments".to_string());
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| "QR rendezvous URL must include a host".to_string())?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    Ok((parsed, QrRelayOrigin { host, port }))
}

fn allowed_qr_relay_origins_from_urls(urls: &[&str]) -> Vec<QrRelayOrigin> {
    let mut origins = Vec::new();
    for raw in urls {
        if let Ok((_, origin)) = parse_https_qr_relay_origin(raw) {
            if !origins.contains(&origin) {
                origins.push(origin);
            }
        }
    }
    origins
}

fn default_allowed_qr_relay_origins() -> Vec<QrRelayOrigin> {
    let default_relay = crate::mls::TauriMlsManager::default_rendezvous_relay_url();
    allowed_qr_relay_origins_from_urls(&[default_relay.as_str()])
}

fn raw_url_path(trimmed: &str) -> &str {
    let Some((_, after_scheme)) = trimmed.split_once("://") else {
        return "";
    };
    match after_scheme.find('/') {
        Some(idx) => &after_scheme[idx..],
        None => "",
    }
}

fn validate_raw_qr_path_safety(trimmed: &str) -> Result<(), String> {
    let raw_path = raw_url_path(trimmed);
    let lower = raw_path.to_ascii_lowercase();
    if lower.contains("/xrpc/") || lower.ends_with("/xrpc") {
        return Err("QR rendezvous URL must not target /xrpc/ endpoints".to_string());
    }
    if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
        return Err(
            "QR rendezvous URL must not contain encoded path traversal or separator characters"
                .to_string(),
        );
    }
    if raw_path.split('/').any(|seg| seg == "." || seg == "..") {
        return Err("QR rendezvous URL must not contain path traversal segments".to_string());
    }
    Ok(())
}

fn validate_qr_relay_base_url(
    raw: &str,
    allowlist: &[QrRelayOrigin],
) -> Result<(String, QrRelayOrigin), String> {
    let trimmed = raw.trim();
    let (parsed, origin) = parse_https_qr_relay_origin(trimmed)?;
    validate_raw_qr_path_safety(trimmed)?;
    if !allowlist.contains(&origin) {
        return Err("QR rendezvous relay origin is not in the trusted allowlist".to_string());
    }
    if !parsed.path().is_empty() && parsed.path() != "/" {
        return Err("QR rendezvous relay base URL must not include a path".to_string());
    }
    let canonical = trimmed.trim_end_matches('/').to_string();
    Ok((canonical, origin))
}

fn validate_qr_channel_url(
    raw: &str,
    allowlist: &[QrRelayOrigin],
    expected_origin: Option<&QrRelayOrigin>,
) -> Result<String, String> {
    let trimmed = raw.trim();
    let (parsed, origin) = parse_https_qr_relay_origin(trimmed)?;
    validate_raw_qr_path_safety(trimmed)?;
    if !allowlist.contains(&origin) {
        return Err("QR rendezvous channel origin is not in the trusted allowlist".to_string());
    }
    if let Some(expected) = expected_origin {
        if &origin != expected {
            return Err(
                "QR rendezvous channel origin does not match the requested relay origin"
                    .to_string(),
            );
        }
    }
    let channel_id = parsed.path().strip_prefix("/rendezvous/").ok_or_else(|| {
        "QR rendezvous channel URL must use the /rendezvous/<id> path format".to_string()
    })?;
    if channel_id.is_empty()
        || channel_id.len() > 256
        || !channel_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("QR rendezvous channel URL contains an invalid channel identifier".to_string());
    }
    Ok(trimmed.to_string())
}

async fn delete_rendezvous_channel_best_effort(allowlist: &[QrRelayOrigin], url: &str) {
    if let Ok(validated_url) = validate_qr_channel_url(url, allowlist, None) {
        let tx = crate::mls::qr_rendezvous_transport();
        let _ = run_blocking_raw(move || {
            catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
                tx.as_ref(),
                &validated_url,
            )
        })
        .await;
    }
}

#[tauri::command]
pub async fn qr_rendezvous_start_login(
    state: State<'_, AppState>,
    relay_url: Option<String>,
    device_label: Option<String>,
) -> Result<QrRendezvousStartView, String> {
    let allowlist = default_allowed_qr_relay_origins();
    let raw_relay_base = relay_url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(crate::mls::TauriMlsManager::default_rendezvous_relay_url);
    let (relay_base, relay_origin) = validate_qr_relay_base_url(&raw_relay_base, &allowlist)?;

    // Clean up any previous abandoned QR session before starting a fresh one.
    if let Some(prev) = state.qr_initiator.lock().await.take() {
        delete_rendezvous_channel_best_effort(&allowlist, &prev.channel_url).await;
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

    let offer_bytes = initiator.offer_bytes.clone();
    let tx = crate::mls::qr_rendezvous_transport();
    let created = run_blocking_raw(move || {
        catbird_mls::client::qr_rendezvous::relay_http::post_rendezvous_offer(
            tx.as_ref(),
            &relay_base,
            &offer_bytes,
        )
    })
    .await?
    .map_err(|err| format!("Could not open QR rendezvous relay channel: {err}"))?;

    let validated_channel_url =
        validate_qr_channel_url(&created.url, &allowlist, Some(&relay_origin))?;

    let qr_json = initiator
        .qr_payload(&validated_channel_url)
        .and_then(|payload| payload.to_qr_json())
        .map_err(|e| format!("Could not encode QR payload: {e}"))?;

    let view = QrRendezvousStartView {
        channel_url: validated_channel_url.clone(),
        qr_json,
        expires_in: created.expires_in,
        jkt: binding_nonce,
    };

    *state.qr_initiator.lock().await = Some(crate::PendingQrInitiatorState {
        initiator,
        channel_url: validated_channel_url,
        last_etag: created.etag,
        check_code: None,
    });

    Ok(view)
}

#[tauri::command]
pub async fn qr_rendezvous_poll_login(
    state: State<'_, AppState>,
) -> Result<QrRendezvousPollView, String> {
    let allowlist = default_allowed_qr_relay_origins();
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

    let poll_url = validate_qr_channel_url(&channel_url, &allowlist, None)?;
    let tx = crate::mls::qr_rendezvous_transport();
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
            delete_rendezvous_channel_best_effort(&allowlist, &active.channel_url).await;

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
    let allowlist = default_allowed_qr_relay_origins();
    if let Some(prev) = state.qr_initiator.lock().await.take() {
        delete_rendezvous_channel_best_effort(&allowlist, &prev.channel_url).await;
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

    let allowlist = default_allowed_qr_relay_origins();
    let channel_url = validate_qr_channel_url(&parsed_qr.r, &allowlist, None)?;

    let tx = crate::mls::qr_rendezvous_transport();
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

    let tx_put = crate::mls::qr_rendezvous_transport();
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
    let allowlist = default_allowed_qr_relay_origins();
    let mut active = {
        let mut guard = state.qr_responder.lock().await;
        guard
            .take()
            .ok_or_else(|| "No pending QR approval session".to_string())?
    };
    let channel_url = validate_qr_channel_url(&active.channel_url, &allowlist, None)?;

    // Constant-time check-code verification BEFORE any secret release;
    // on mismatch, destroy the relay channel immediately per draft spec §4.4.
    if !ct_eq_code(&entered_check_code, active.responder.check_code()) {
        delete_rendezvous_channel_best_effort(&allowlist, &channel_url).await;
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

    let sealed_frame = match active
        .responder
        .seal_confirmed_handoff(&entered_check_code, &bundle)
    {
        Ok(frame) => frame,
        Err(err) => {
            delete_rendezvous_channel_best_effort(&allowlist, &channel_url).await;
            return Err(format!("Could not seal QR handoff bundle: {err}"));
        }
    };

    let tx_put = crate::mls::qr_rendezvous_transport();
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
    let allowlist = default_allowed_qr_relay_origins();
    if let Some(prev) = state.qr_responder.lock().await.take() {
        delete_rendezvous_channel_best_effort(&allowlist, &prev.channel_url).await;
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

    #[test]
    fn qr_relay_validator_accepts_allowlisted_https_relay_and_channel_urls() {
        let allowlist = super::allowed_qr_relay_origins_from_urls(&[
            "https://chat.catbird.blue",
            "https://relay.selfhosted.example:8443",
        ]);

        let (base, origin) =
            super::validate_qr_relay_base_url("https://chat.catbird.blue/", &allowlist)
                .expect("default allowlisted relay");
        assert_eq!(base, "https://chat.catbird.blue");

        let channel = super::validate_qr_channel_url(
            "https://chat.catbird.blue/rendezvous/0123456789abcdef_ABC-123",
            &allowlist,
            Some(&origin),
        )
        .expect("matching allowlisted channel url");
        assert_eq!(
            channel,
            "https://chat.catbird.blue/rendezvous/0123456789abcdef_ABC-123"
        );

        // Custom self-hosted HTTPS relay origin (non-default port) is accepted when allowlisted.
        let (custom_base, custom_origin) =
            super::validate_qr_relay_base_url("https://relay.selfhosted.example:8443", &allowlist)
                .expect("custom allowlisted relay");
        assert_eq!(custom_base, "https://relay.selfhosted.example:8443");
        assert!(super::validate_qr_channel_url(
            "https://relay.selfhosted.example:8443/rendezvous/chan_99",
            &allowlist,
            Some(&custom_origin),
        )
        .is_ok());
    }

    #[test]
    fn qr_relay_validator_rejects_http_non_allowlisted_xrpc_userinfo_traversal_and_origin_mismatch()
    {
        let allowlist = super::allowed_qr_relay_origins_from_urls(&[
            "https://chat.catbird.blue",
            "https://relay.alt.example",
            // Insecure HTTP entry must never be added to the allowlist.
            "http://chat.catbird.blue",
        ]);
        assert_eq!(allowlist.len(), 2);

        // Relay base URL rejections.
        for bad_base in [
            "http://chat.catbird.blue",
            "http://127.0.0.1:8080",
            "https://evil.example.com",
            "https://user:pass@chat.catbird.blue",
            "https://@chat.catbird.blue",
            "https://chat.catbird.blue/xrpc/blue.catbird.chat.sendMessage",
            "https://chat.catbird.blue/rendezvous/abc",
            "https://chat.catbird.blue?foo=1",
            "https://chat.catbird.blue#frag",
        ] {
            assert!(
                super::validate_qr_relay_base_url(bad_base, &allowlist).is_err(),
                "expected relay base `{bad_base}` to be rejected"
            );
        }

        let (_, expected_origin) =
            super::validate_qr_relay_base_url("https://chat.catbird.blue", &allowlist)
                .expect("valid base");

        // Channel URL rejections.
        for bad_channel in [
            "http://chat.catbird.blue/rendezvous/abc123",
            "http://127.0.0.1:8080/rendezvous/abc123",
            "https://evil.example.com/rendezvous/abc123",
            "https://chat.catbird.blue/xrpc/blue.catbird.chat.getMessages",
            "https://chat.catbird.blue/xrpc/com.atproto.server.getServiceAuth",
            "https://user:pass@chat.catbird.blue/rendezvous/abc123",
            "https://@chat.catbird.blue/rendezvous/abc123",
            "https://chat.catbird.blue/rendezvous/",
            "https://chat.catbird.blue/rendezvous/..",
            "https://chat.catbird.blue/rendezvous/abc/../xrpc/foo",
            "https://chat.catbird.blue/foo/../rendezvous/abc123",
            "https://chat.catbird.blue/rendezvous/%2e%2e/xrpc/foo",
            "https://chat.catbird.blue/rendezvous/abc/extra",
            "https://chat.catbird.blue/rendezvous/abc123?redirect=https://evil.example",
            "https://chat.catbird.blue/rendezvous/abc123#frag",
        ] {
            assert!(
                super::validate_qr_channel_url(bad_channel, &allowlist, Some(&expected_origin))
                    .is_err(),
                "expected channel URL `{bad_channel}` to be rejected"
            );
        }

        // Mismatched created.url origin must be rejected even when both origins are allowlisted.
        assert!(super::validate_qr_channel_url(
            "https://relay.alt.example/rendezvous/abc123",
            &allowlist,
            Some(&expected_origin),
        )
        .is_err());
    }
}

#[cfg(test)]
mod qr_relay_transport_tests {
    use catbird_mls::client::{PlatformHttpHeader, PlatformHttpRequest, PlatformTransport};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn read_raw_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[tokio::test]
    async fn qr_relay_transport_rejects_302_redirect_without_following_and_sends_no_auth_headers() {
        // Second listener representing a redirect target that must never be contacted.
        let target_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let target_port = target_listener.local_addr().unwrap().port();
        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_bg = Arc::clone(&target_hits);
        let target_task = tokio::spawn(async move {
            if let Ok((mut s, _)) = target_listener.accept().await {
                target_hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await;
            }
        });

        // Mock relay returning 302 Found pointing at the target listener.
        let relay_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        let captured_request = Arc::new(tokio::sync::Mutex::new(String::new()));
        let captured_bg = Arc::clone(&captured_request);
        let relay_task = tokio::spawn(async move {
            let (mut stream, _) = relay_listener.accept().await.unwrap();
            let req = read_raw_http_request(&mut stream).await;
            *captured_bg.lock().await = req;
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/xrpc/stolen\r\nContent-Length: 0\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await.unwrap();
            let _ = stream.shutdown().await;
        });

        let transport = crate::mls::QrRendezvousTransport::new();
        let url = format!("http://127.0.0.1:{relay_port}/rendezvous/test123");
        let result = tokio::task::spawn_blocking(move || {
            transport.execute_http(PlatformHttpRequest {
                method: "GET".to_string(),
                url,
                // Even if a caller somehow included Authorization or DPoP, the isolated
                // transport must strip them and never attach credentials.
                headers: vec![
                    PlatformHttpHeader {
                        name: "Authorization".to_string(),
                        value: "Bearer secret-should-never-be-sent".to_string(),
                    },
                    PlatformHttpHeader {
                        name: "DPoP".to_string(),
                        value: "dpop-proof-should-never-be-sent".to_string(),
                    },
                ],
                body: None,
            })
        })
        .await
        .unwrap();

        relay_task.await.unwrap();
        target_task.abort();

        let err = result.expect_err("302 redirect must fail cleanly");
        assert!(
            err.to_string().contains("302")
                || err.to_string().to_ascii_lowercase().contains("redirect"),
            "unexpected error: {err}"
        );
        assert_eq!(
            target_hits.load(Ordering::SeqCst),
            0,
            "redirect target must never be contacted"
        );

        let raw_req = captured_request.lock().await.to_ascii_lowercase();
        assert!(
            !raw_req.contains("authorization:"),
            "Authorization header must never be sent: {raw_req}"
        );
        assert!(
            !raw_req.contains("dpop:"),
            "DPoP header must never be sent: {raw_req}"
        );
    }

    #[tokio::test]
    async fn qr_relay_transport_allows_304_not_modified_and_rejects_oversized_responses() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_task = tokio::spawn(async move {
            // Request 1: 304 Not Modified (normal QR poll response).
            {
                let (mut stream, _) = listener.accept().await.unwrap();
                let _ = read_raw_http_request(&mut stream).await;
                stream
                    .write_all(b"HTTP/1.1 304 Not Modified\r\nETag: \"1\"\r\n\r\n")
                    .await
                    .unwrap();
                let _ = stream.shutdown().await;
            }
            // Request 2: Chunked body exceeding the transport's max_response_bytes (64 bytes).
            {
                let (mut stream, _) = listener.accept().await.unwrap();
                let _ = read_raw_http_request(&mut stream).await;
                let oversized = "A".repeat(128);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{oversized}\r\n0\r\n\r\n",
                    oversized.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let transport = Arc::new(crate::mls::QrRendezvousTransport::with_max_response_bytes(
            64,
        ));

        // 1) 304 Not Modified must succeed cleanly.
        let tx1 = Arc::clone(&transport);
        let url1 = format!("http://127.0.0.1:{port}/rendezvous/chan1");
        let resp_304 = tokio::task::spawn_blocking(move || {
            tx1.execute_http(PlatformHttpRequest {
                method: "GET".to_string(),
                url: url1,
                headers: vec![PlatformHttpHeader {
                    name: "If-None-Match".to_string(),
                    value: "\"1\"".to_string(),
                }],
                body: None,
            })
        })
        .await
        .unwrap()
        .expect("304 poll must succeed");
        assert_eq!(resp_304.status, 304);
        assert_eq!(resp_304.header("etag"), Some("\"1\""));

        // 2) Oversized chunked response must be rejected cleanly.
        let tx2 = Arc::clone(&transport);
        let url2 = format!("http://127.0.0.1:{port}/rendezvous/chan1");
        let oversized_err = tokio::task::spawn_blocking(move || {
            tx2.execute_http(PlatformHttpRequest {
                method: "GET".to_string(),
                url: url2,
                headers: Vec::new(),
                body: None,
            })
        })
        .await
        .unwrap()
        .expect_err("oversized body must be rejected");
        assert!(
            oversized_err.to_string().contains("limit"),
            "expected size limit error, got: {oversized_err}"
        );

        server_task.await.unwrap();
    }
}
