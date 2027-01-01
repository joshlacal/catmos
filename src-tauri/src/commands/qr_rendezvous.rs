use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::Digest;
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

fn delete_rendezvous_channel_blocking(url: &str, allowlist: &[QrRelayOrigin]) {
    if let Ok(validated_url) = validate_qr_channel_url(url, allowlist, None) {
        let tx = crate::mls::qr_rendezvous_transport();
        let _ = catbird_mls::client::qr_rendezvous::relay_http::delete_rendezvous_channel(
            tx.as_ref(),
            &validated_url,
        );
    }
}

async fn delete_rendezvous_channel_best_effort(url: String) {
    let allowlist = default_allowed_qr_relay_origins();
    if let Ok(validated_url) = validate_qr_channel_url(&url, &allowlist, None) {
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
        delete_rendezvous_channel_best_effort(prev.channel_url).await;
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
            delete_rendezvous_channel_best_effort(active.channel_url.clone()).await;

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
        delete_rendezvous_channel_best_effort(prev.channel_url).await;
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

#[derive(Debug, Clone)]
struct QrApprovalTargetInput {
    target_device_id: String,
    expected_signature_public_key: [u8; 32],
    expected_auth_generation: i64,
}

fn compute_device_key_id(signature_public_key: &[u8; 32]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(signature_public_key))
}

fn is_backup_ready_for_handoff(
    status: &catbird_mls::client::LabyrinthBackupStatus,
    device_pending_approval: bool,
) -> bool {
    !device_pending_approval
        && status.backup_enabled
        && status.archive_established
        && !status.mailbox_space_uri.trim().is_empty()
}

fn build_partridge_epoch_root(
    status: &catbird_mls::client::LabyrinthBackupStatus,
    approver_device_id: Option<&str>,
    requested_jkt: &str,
) -> String {
    let payload = serde_json::json!({
        "v": 1,
        "mailboxSpaceUri": status.mailbox_space_uri.trim(),
        "epochSeq": status.epoch_seq,
        "approverDeviceId": approver_device_id,
        "requestedJkt": requested_jkt.trim(),
    });
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes())
}

fn verify_issued_sibling_leaf_approval_for_target(
    cert_json: &str,
    expected_did: &str,
    expected_device_id: &str,
    expected_signature_public_key: &[u8; 32],
    expected_auth_generation: i64,
) -> Result<(String, String), String> {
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
    Ok((
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&sig_bytes),
        approver_device_id.trim().to_string(),
    ))
}

#[allow(clippy::too_many_arguments)]
fn confirm_qr_rendezvous_handoff_flow<
    FDelete,
    FStatus,
    FPending,
    FCurrentDeviceId,
    FList,
    FApprove,
    FIssued,
    FSeal,
    FPut,
>(
    did: &str,
    channel_url: &str,
    expected_check_code: &str,
    entered_check_code: &str,
    requested_jkt: &str,
    target: Option<QrApprovalTargetInput>,
    mut delete_channel: FDelete,
    mut get_status: FStatus,
    mut is_pending_approval: FPending,
    mut current_device_id: FCurrentDeviceId,
    mut list_devices: FList,
    mut approve_device: FApprove,
    mut issued_sibling_leaf_approval: FIssued,
    seal_bundle: FSeal,
    mut put_frame: FPut,
) -> Result<QrRendezvousConfirmView, String>
where
    FDelete: FnMut(),
    FStatus: FnMut() -> Result<Option<catbird_mls::client::LabyrinthBackupStatus>, String>,
    FPending: FnMut() -> Result<bool, String>,
    FCurrentDeviceId: FnMut() -> Result<Option<String>, String>,
    FList: FnMut() -> Result<Vec<catbird_mls::client::RegisteredDeviceInfo>, String>,
    FApprove: FnMut(&str, &[u8; 32], i64) -> Result<(), String>,
    FIssued: FnMut(&str) -> Result<Option<String>, String>,
    FSeal: FnOnce(&str, &catbird_mls::client::RendezvousHandoffBundle) -> Result<Vec<u8>, String>,
    FPut: FnMut(&[u8]) -> Result<(), String>,
{
    // Constant-time check-code verification BEFORE any status check, device lookup, DS/PDS
    // approval, signing, or secret release; on mismatch destroy the relay channel immediately.
    if !ct_eq_code(entered_check_code, expected_check_code) {
        delete_channel();
        return Err(
            "The 2-digit security check code did not match. Approval aborted for your safety."
                .to_string(),
        );
    }

    let app_handoff = if let Some(target) = target {
        let canonical_target = target.target_device_id.trim();
        let canonical_requested_jkt = requested_jkt.trim();
        let build_res: Result<catbird_mls::client::PartridgeAppHandoff, String> = (|| {
            if canonical_requested_jkt.is_empty() {
                return Err(
                    "QR offer requestedJkt is required to bind sibling device approval".to_string(),
                );
            }
            if target.expected_auth_generation < 1 {
                return Err(
                    "expectedAuthGeneration (>= 1) is required when approving a target device"
                        .to_string(),
                );
            }

            // Fresh pre-approval backup status & readiness check.
            let pre_status = get_status()?
                .ok_or_else(|| "Backup status is unavailable on this device.".to_string())?;
            let pre_pending = is_pending_approval()?;
            if !is_backup_ready_for_handoff(&pre_status, pre_pending) {
                return Err("Encrypted backup is not unlocked on this device.".to_string());
            }

            // Re-verify live receiver identity, key, generation, pending status, and cryptographic
            // binding to the scanned QR offer's requestedJkt BEFORE calling approve_device.
            let live_target = list_devices()?
                .into_iter()
                .find(|d| d.device_id.eq_ignore_ascii_case(canonical_target))
                .ok_or_else(|| {
                    format!("target device {canonical_target} no longer present in device list")
                })?;
            if live_target.is_current_device {
                return Err(format!(
                    "target device {canonical_target} cannot be the current approving device"
                ));
            }
            if live_target.status != "pending_approval" {
                return Err(format!(
                    "target device {canonical_target} is not pending approval"
                ));
            }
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
            let derived_key_id = compute_device_key_id(&target.expected_signature_public_key);
            if !live_target.key_id.trim().is_empty()
                && !ct_eq_code(live_target.key_id.trim(), &derived_key_id)
            {
                return Err(format!(
                    "live target device {canonical_target} key_id does not match its signing public key"
                ));
            }
            if !ct_eq_code(&derived_key_id, canonical_requested_jkt) {
                return Err(format!(
                    "target device {canonical_target} does not match the QR offer's requesting device (requestedJkt)"
                ));
            }

            approve_device(
                canonical_target,
                &target.expected_signature_public_key,
                target.expected_auth_generation,
            )?;

            // Re-fetch fresh post-approval backup status so partridge_epoch_root never uses stale
            // or missing state.
            let fresh_status = get_status()?.ok_or_else(|| {
                "Backup status is unavailable after approving the device.".to_string()
            })?;
            let post_pending = is_pending_approval()?;
            if !is_backup_ready_for_handoff(&fresh_status, post_pending) {
                return Err("Encrypted backup is not ready after approving the device.".to_string());
            }
            if fresh_status.epoch_seq < pre_status.epoch_seq {
                return Err("Backup status is stale (epoch regressed after approval).".to_string());
            }
            if fresh_status.mailbox_space_uri.trim() != pre_status.mailbox_space_uri.trim() {
                return Err(
                    "Backup mailbox space changed unexpectedly during approval.".to_string()
                );
            }

            let sibling_leaf_cert_json = issued_sibling_leaf_approval(canonical_target)?
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    format!(
                        "device {canonical_target} was approved but no issued siblingLeafApproval certificate was persisted"
                    )
                })?;
            let (sibling_approve_sig, verified_approver_device_id) =
                verify_issued_sibling_leaf_approval_for_target(
                    &sibling_leaf_cert_json,
                    did,
                    canonical_target,
                    &target.expected_signature_public_key,
                    target.expected_auth_generation,
                )?;
            let _ = current_device_id();
            let epoch_root = build_partridge_epoch_root(
                &fresh_status,
                Some(verified_approver_device_id.as_str()),
                canonical_requested_jkt,
            );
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

    if let Err(err) = put_frame(&sealed_frame) {
        delete_channel();
        return Err(err);
    }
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
    let allowlist = default_allowed_qr_relay_origins();
    let active = {
        let mut guard = state.qr_responder.lock().await;
        guard
            .take()
            .ok_or_else(|| "No pending QR approval session".to_string())?
    };
    let channel_url = validate_qr_channel_url(&active.channel_url, &allowlist, None)?;

    let target_res: Result<Option<QrApprovalTargetInput>, String> = match target_device_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        Some(device_id) => (|| {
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
            Ok(Some(QrApprovalTargetInput {
                target_device_id: device_id,
                expected_signature_public_key: pk,
                expected_auth_generation: auth_gen,
            }))
        })(),
        None => Ok(None),
    };
    let target = match target_res {
        Ok(target) => target,
        Err(err) => {
            delete_rendezvous_channel_best_effort(channel_url).await;
            return Err(err);
        }
    };

    let mgr = state.mls_manager.clone();
    let expected_code = active.responder.check_code().to_string();
    let requested_jkt = active.responder.offer.jkt_new.clone();
    let mut responder = active.responder;

    run_blocking(move || {
        let delete_url = channel_url.clone();
        let delete_allowlist = allowlist.clone();
        let tx_put = crate::mls::qr_rendezvous_transport();
        let put_url = channel_url.clone();
        let mgr_status = mgr.clone();
        let did_status = did.clone();
        let mgr_pending = mgr.clone();
        let did_pending = did.clone();
        let mgr_cur_dev = mgr.clone();
        let did_cur_dev = did.clone();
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
            &requested_jkt,
            target,
            || delete_rendezvous_channel_blocking(&delete_url, &delete_allowlist),
            || mgr_status.status(&did_status),
            || mgr_pending.is_device_pending_approval(&did_pending),
            || mgr_cur_dev.current_device_id(&did_cur_dev),
            || mgr_list.list_devices(&did_list),
            // Note: pinned `catbird_mls::MlsClient::approve_device_with_key` currently omits
            // `fetch_and_cache_authorized_pds_device_keys` (PDS account check) and pre-write
            // `getOwnDevices` verification. Keep `approve_device` until the companion SDK update
            // preserves those checks on the key+generation-bound approval path.
            |target_id, _expected_pk, _expected_auth_gen| {
                mgr_approve.approve_device(&did_approve, target_id)
            },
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
        delete_rendezvous_channel_best_effort(prev.channel_url).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{compute_device_key_id, ct_eq_code, generate_rendezvous_binding_nonce};
    use base64::Engine as _;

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

    fn make_backup_status(
        did: &str,
        epoch_seq: u64,
        backup_enabled: bool,
        archive_established: bool,
    ) -> catbird_mls::client::LabyrinthBackupStatus {
        catbird_mls::client::LabyrinthBackupStatus {
            backup_enabled,
            archive_established,
            mailbox_space_uri: format!("at:space://{did}/blue.catbird.partridge.mailbox/self"),
            has_recovery_code: true,
            has_passkey_prf: false,
            recovery_needs_attention: false,
            recovery_generation: 1,
            epoch_seq,
            active_device_ids: vec!["11111111-1111-4111-8111-111111111111".to_string()],
            recovery_method_stale: false,
            rotation_exclusions: Vec::new(),
            pending_directory_epoch: None,
            directory_publication_stalled: false,
            directory_publication_retry_count: 0,
            directory_publication_error: None,
        }
    }

    fn make_registered_device(
        device_id: &str,
        signature_public_key: &[u8; 32],
        auth_generation: i64,
    ) -> catbird_mls::client::RegisteredDeviceInfo {
        catbird_mls::client::RegisteredDeviceInfo {
            device_id: device_id.to_string(),
            device_name: Some("New Device".to_string()),
            signature_public_key: signature_public_key.to_vec(),
            key_id: compute_device_key_id(signature_public_key),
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
        let target_pk = [0x3bu8; 32];
        let offer_jkt = compute_device_key_id(&target_pk);
        let mut deleted = 0usize;
        let mut status_calls = 0usize;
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
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || {
                status_calls += 1;
                Ok(Some(make_backup_status(did, 7, true, true)))
            },
            || Ok(false),
            || Ok(Some("11111111-1111-4111-8111-111111111111".to_string())),
            || {
                listed += 1;
                Ok(vec![make_registered_device(target_id, &target_pk, 2)])
            },
            |_, _, _| {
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
        assert_eq!(status_calls, 0, "must not read status on mismatch");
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
    fn qr_confirm_handoff_matching_device_uses_fresh_status_and_offer_requested_jkt() {
        let did = "did:plc:alice0000000000000000001";
        let approver_id = "11111111-1111-4111-8111-111111111111";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x3bu8; 32];
        let offer_jkt = compute_device_key_id(&target_pk);
        let valid_cert = VALID_SIBLING_CERT_VECTOR.to_string();

        let mut status_reads = 0usize;
        let mut approved_targets: Vec<(String, [u8; 32], i64)> = Vec::new();
        let mut captured_epoch_root = String::new();

        let ok = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-match",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || panic!("must not delete channel on success"),
            || {
                status_reads += 1;
                // First read (pre-approval): epoch 7; second read (fresh post-approval): epoch 8.
                let epoch = if status_reads == 1 { 7 } else { 8 };
                Ok(Some(make_backup_status(did, epoch, true, true)))
            },
            || Ok(false),
            || Ok(Some(approver_id.to_string())),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |id, pk, auth_gen| {
                approved_targets.push((id.to_string(), *pk, auth_gen));
                Ok(())
            },
            |_| Ok(Some(valid_cert.clone())),
            |_, bundle| {
                captured_epoch_root = bundle
                    .app_handoff
                    .as_ref()
                    .expect("app_handoff present")
                    .partridge_epoch_root
                    .clone();
                Ok(vec![9, 9, 9])
            },
            |_| Ok(()),
        )
        .expect("matching device approval must succeed");

        assert!(ok.handoff_sent);
        assert_eq!(
            status_reads, 2,
            "must read fresh status pre- and post-approval"
        );
        assert_eq!(
            approved_targets,
            vec![(target_id.to_string(), target_pk, 2)],
            "approval callback must receive the confirmed device_id, key, and auth_generation"
        );

        let decoded_root = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&captured_epoch_root)
            .expect("decode partridge_epoch_root");
        let root_json: serde_json::Value =
            serde_json::from_slice(&decoded_root).expect("parse partridge_epoch_root JSON");
        assert_eq!(root_json["v"], serde_json::json!(1));
        assert_eq!(root_json["epochSeq"], serde_json::json!(8));
        assert_eq!(
            root_json["approverDeviceId"],
            serde_json::json!(approver_id)
        );
        assert_eq!(
            root_json["requestedJkt"],
            serde_json::json!(offer_jkt),
            "partridge_epoch_root.requestedJkt must carry the offer's requestedJkt, not the UUID"
        );
    }

    #[test]
    fn qr_confirm_handoff_rejects_different_device_and_keeps_ordinary_signin_independent() {
        let did = "did:plc:alice0000000000000000001";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x3bu8; 32];
        // Offer belongs to a DIFFERENT device (or random pre-OAuth challenge), not target_pk.
        let different_offer_jkt = compute_device_key_id(&[0xaa; 32]);

        let mut deleted = 0usize;
        let mut approved = 0usize;
        let mut sealed = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-diff",
            "47",
            "47",
            &different_offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(Some("11111111-1111-4111-8111-111111111111".to_string())),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| {
                approved += 1;
                Ok(())
            },
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| {
                sealed += 1;
                Ok(vec![1])
            },
            |_| Ok(()),
        )
        .expect_err("different pending device must be rejected");

        assert!(
            err.contains("does not match the QR offer's requesting device"),
            "unexpected error: {err}"
        );
        assert_eq!(
            deleted, 1,
            "relay channel must be deleted on binding mismatch"
        );
        assert_eq!(
            approved, 0,
            "must never call approve_device for a different device"
        );
        assert_eq!(sealed, 0, "must never seal handoff for a different device");

        // Ordinary QR sign-in (target = None) remains independent with random challenge.
        let mut ordinary_approved = 0usize;
        let mut ordinary_handoff_is_none = false;
        let ordinary_ok = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-ordinary",
            "47",
            "47",
            &different_offer_jkt,
            None,
            || panic!("must not delete channel on ordinary QR sign-in success"),
            || panic!("ordinary QR sign-in must not require backup status"),
            || panic!("ordinary QR sign-in must not require pending approval probe"),
            || Ok(None),
            || panic!("ordinary QR sign-in must not list devices"),
            |_, _, _| {
                ordinary_approved += 1;
                Ok(())
            },
            |_| Ok(None),
            |_, bundle| {
                ordinary_handoff_is_none = bundle.app_handoff.is_none();
                Ok(vec![7, 7, 7])
            },
            |_| Ok(()),
        )
        .expect("ordinary QR sign-in must succeed independently");
        assert!(!ordinary_ok.handoff_sent);
        assert!(ordinary_handoff_is_none);
        assert_eq!(ordinary_approved, 0);
    }

    #[test]
    fn qr_confirm_handoff_rejects_stale_and_missing_status_and_cleans_up_on_put_failure() {
        let did = "did:plc:alice0000000000000000001";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x3bu8; 32];
        let offer_jkt = compute_device_key_id(&target_pk);

        // 1. Missing pre-approval status -> fail closed before list_devices/approve_device.
        let mut deleted = 0usize;
        let mut approved = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-missing-pre",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(None),
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| {
                approved += 1;
                Ok(())
            },
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| Ok(vec![1]),
            |_| Ok(()),
        )
        .expect_err("missing pre-approval status must fail closed");
        assert!(err.contains("unavailable"), "unexpected error: {err}");
        assert_eq!(deleted, 1);
        assert_eq!(approved, 0);

        // 2. Missing post-approval status -> fail closed before sealing.
        let mut deleted = 0usize;
        let mut sealed = 0usize;
        let mut reads = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-missing-post",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || {
                reads += 1;
                if reads == 1 {
                    Ok(Some(make_backup_status(did, 7, true, true)))
                } else {
                    Ok(None)
                }
            },
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| Ok(()),
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| {
                sealed += 1;
                Ok(vec![1])
            },
            |_| Ok(()),
        )
        .expect_err("missing post-approval status must fail closed");
        assert!(
            err.contains("unavailable after approving"),
            "unexpected error: {err}"
        );
        assert_eq!(deleted, 1);
        assert_eq!(sealed, 0);

        // 3. Stale post-approval status (epoch regressed from 7 -> 6) -> fail closed before sealing.
        let mut deleted = 0usize;
        let mut sealed = 0usize;
        let mut reads = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-stale-epoch",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || {
                reads += 1;
                let epoch = if reads == 1 { 7 } else { 6 };
                Ok(Some(make_backup_status(did, epoch, true, true)))
            },
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| Ok(()),
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| {
                sealed += 1;
                Ok(vec![1])
            },
            |_| Ok(()),
        )
        .expect_err("stale regressed epoch must fail closed");
        assert!(err.contains("stale"), "unexpected error: {err}");
        assert_eq!(deleted, 1);
        assert_eq!(sealed, 0);

        // 4. Backup not ready (archive_established = false) -> fail closed before approve_device.
        let mut deleted = 0usize;
        let mut approved = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-not-ready",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, false))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| {
                approved += 1;
                Ok(())
            },
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| Ok(vec![1]),
            |_| Ok(()),
        )
        .expect_err("unready backup must fail closed");
        assert!(err.contains("not unlocked"), "unexpected error: {err}");
        assert_eq!(deleted, 1);
        assert_eq!(approved, 0);

        // 5. PUT failure cleans up the relay channel.
        let mut deleted = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-put-fail",
            "47",
            "47",
            &offer_jkt,
            None,
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![]),
            |_, _, _| Ok(()),
            |_| Ok(None),
            |_, _| Ok(vec![1, 2, 3]),
            |_| Err("Could not deliver encrypted QR handoff: HTTP 502".to_string()),
        )
        .expect_err("PUT failure must fail closed");
        assert!(err.contains("502"));
        assert_eq!(deleted, 1, "relay channel must be deleted on PUT failure");
    }

    #[test]
    fn qr_confirm_handoff_rejects_missing_or_already_active_target_with_zero_approval_calls() {
        let did = "did:plc:alice0000000000000000001";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x3bu8; 32];
        let offer_jkt = compute_device_key_id(&target_pk);

        // 1. Target missing from live inventory -> fail closed with zero approve_device calls.
        let mut deleted = 0usize;
        let mut approved = 0usize;
        let mut sealed = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-missing-target",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![]),
            |_, _, _| {
                approved += 1;
                Ok(())
            },
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| {
                sealed += 1;
                Ok(vec![1])
            },
            |_| Ok(()),
        )
        .expect_err("target missing from inventory must fail closed");
        assert!(
            err.contains("no longer present in device list"),
            "unexpected error: {err}"
        );
        assert_eq!(
            deleted, 1,
            "relay channel must be deleted on missing target"
        );
        assert_eq!(
            approved, 0,
            "must never call approve_device when target is missing from inventory"
        );
        assert_eq!(sealed, 0, "must never seal when target is missing");

        // 2. Target already active -> fail closed with zero approve_device calls.
        let mut active_device = make_registered_device(target_id, &target_pk, 2);
        active_device.status = "active".to_string();

        let mut deleted = 0usize;
        let mut approved = 0usize;
        let mut sealed = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-active-target",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![active_device.clone()]),
            |_, _, _| {
                approved += 1;
                Ok(())
            },
            |_| Ok(Some(VALID_SIBLING_CERT_VECTOR.to_string())),
            |_, _| {
                sealed += 1;
                Ok(vec![1])
            },
            |_| Ok(()),
        )
        .expect_err("already-active target must fail closed");
        assert!(
            err.contains("is not pending approval"),
            "unexpected error: {err}"
        );
        assert_eq!(deleted, 1, "relay channel must be deleted on active target");
        assert_eq!(
            approved, 0,
            "must never call approve_device when target is already active"
        );
        assert_eq!(sealed, 0, "must never seal when target is already active");
    }

    #[test]
    fn qr_confirm_handoff_fails_closed_on_key_rotation_gen_change_ds_error_or_tampered_cert() {
        let did = "did:plc:alice0000000000000000001";
        let target_id = "22222222-2222-4222-8222-222222222222";
        let target_pk = [0x3bu8; 32];
        let rotated_pk = [0x99u8; 32];
        let offer_jkt = compute_device_key_id(&target_pk);

        // 1. Live key changed since confirmation -> fail closed before approve_device.
        let mut deleted = 0usize;
        let mut approved = 0usize;
        let err = super::confirm_qr_rendezvous_handoff_flow(
            did,
            "https://chat.catbird.blue/rendezvous/chan-1",
            "47",
            "47",
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &rotated_pk, 2)]),
            |_, _, _| {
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
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 3)]),
            |_, _, _| {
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
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| Err("PDS blue.catbird.chat.device mismatch".to_string()),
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
            &offer_jkt,
            Some(super::QrApprovalTargetInput {
                target_device_id: target_id.to_string(),
                expected_signature_public_key: target_pk,
                expected_auth_generation: 2,
            }),
            || deleted += 1,
            || Ok(Some(make_backup_status(did, 7, true, true))),
            || Ok(false),
            || Ok(None),
            || Ok(vec![make_registered_device(target_id, &target_pk, 2)]),
            |_, _, _| Ok(()),
            |_| Ok(Some(tampered_cert.clone())),
            |_, _| Ok(vec![1]),
            |_| Ok(()),
        )
        .expect_err("tampered cert must fail closed");
        assert!(err.contains("verification failed"));
        assert_eq!(deleted, 1);
    }

    #[test]
    fn qr_relay_validator_accepts_allowlisted_https_and_rejects_untrusted_cleanup_urls() {
        let allowlist = super::allowed_qr_relay_origins_from_urls(&[
            "https://chat.catbird.blue",
            "http://chat.catbird.blue",
        ]);
        assert_eq!(allowlist.len(), 1);

        let (base, origin) =
            super::validate_qr_relay_base_url("https://chat.catbird.blue/", &allowlist)
                .expect("allowlisted base");
        assert_eq!(base, "https://chat.catbird.blue");

        assert!(super::validate_qr_channel_url(
            "https://chat.catbird.blue/rendezvous/chan_ok-1",
            &allowlist,
            Some(&origin),
        )
        .is_ok());

        for bad in [
            "http://chat.catbird.blue/rendezvous/chan1",
            "https://evil.example/rendezvous/chan1",
            "https://chat.catbird.blue/xrpc/blue.catbird.chat.sendMessage",
            "https://chat.catbird.blue/rendezvous/../xrpc/foo",
            "https://user:pass@chat.catbird.blue/rendezvous/chan1",
            "https://chat.catbird.blue/rendezvous/chan1?x=1",
        ] {
            assert!(
                super::validate_qr_channel_url(bad, &allowlist, None).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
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
    async fn qr_relay_transport_cleanup_strips_auth_headers_and_rejects_redirects() {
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
        let url = format!("http://127.0.0.1:{relay_port}/rendezvous/cleanup-1");
        let result = tokio::task::spawn_blocking(move || {
            transport.execute_http(PlatformHttpRequest {
                method: "DELETE".to_string(),
                url,
                headers: vec![
                    PlatformHttpHeader {
                        name: "Authorization".to_string(),
                        value: "Bearer must-never-be-sent".to_string(),
                    },
                    PlatformHttpHeader {
                        name: "DPoP".to_string(),
                        value: "dpop-must-never-be-sent".to_string(),
                    },
                ],
                body: None,
            })
        })
        .await
        .unwrap();

        relay_task.await.unwrap();
        target_task.abort();

        let err = result.expect_err("302 redirect on DELETE cleanup must fail cleanly");
        assert!(
            err.to_string().contains("302") || err.to_string().to_lowercase().contains("redirect")
        );
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);

        let raw_req = captured_request.lock().await.to_ascii_lowercase();
        assert!(raw_req.starts_with("delete /rendezvous/cleanup-1 "));
        assert!(!raw_req.contains("authorization:"));
        assert!(!raw_req.contains("dpop:"));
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
