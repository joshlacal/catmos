use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use catbird_mls::payload_types::MLSMessagePayload;
use petrel::xrpc::{CallOptions, XrpcBody, XrpcClient};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::{Emitter, Manager, State};
use tauri_plugin_shell::ShellExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::auth::{AuthFailure, DesktopAuth, SessionSigner, SignedIn};
use crate::chat_payload::{classify_control_payload, ReactionRef};
use crate::recovery::actionable_error;
use crate::{AppState, WsHandle};

const MAX_LOG_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_WAVEFORM_READ_SAMPLES: usize = 128;
const MAX_WAVEFORM_SEND_SAMPLES: usize = 256;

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

async fn cleanup_ws_handle(
    handles: &Arc<tokio::sync::Mutex<std::collections::HashMap<String, WsHandle>>>,
    key: &str,
    owner: &tokio::sync::watch::Sender<bool>,
) {
    let mut handles = handles.lock().await;
    if handles.get(key).is_some_and(|handle| handle.owns(owner)) {
        handles.remove(key);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

macro_rules! log_catmos {
    ($($arg:tt)*) => {
        let msg = format!($($arg)*);
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let line = format!("[catmos {}] {}\n", ts, msg);
        crate::commands::append_log_line(&line);
    };
}

fn spawn_unified_kp_monitor(
    mgr: Arc<crate::mls::TauriMlsManager>,
    did: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let mgr_tick = mgr.clone();
            let did_tick = did.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(e) = mgr_tick.replenish_key_packages(&did_tick, 10) {
                    log_catmos!("Unified key package replenishment warning: {}", e);
                }
                let _ = mgr_tick.flush_labyrinth_queue(&did_tick);
            })
            .await;
        }
    })
}

async fn start_kp_monitor(state: &AppState, did: String) {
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
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(SYNC_INTERVAL_SECS)).await;
            let mgr_tick = mgr.clone();
            let did_tick = did.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(e) = mgr_tick.sync(&did_tick) {
                    tracing::debug!("Unified sync cycle warning: {}", e);
                }
            })
            .await;
        }
    })
}

async fn start_sync_loop(state: &AppState, did: String) {
    let mut guard = state.sync_loop.lock().await;
    if let Some(handle) = guard.take() {
        handle.abort();
    }
    *guard = Some(spawn_unified_sync_loop(state.mls_manager.clone(), did));
}

async fn stop_background_tasks_and_subscriptions(state: &AppState) {
    if let Some(handle) = state.kp_monitor.lock().await.take() {
        handle.abort();
    }
    if let Some(handle) = state.sync_loop.lock().await.take() {
        handle.abort();
    }
    let mut handles = state.ws_handles.lock().await;
    for (_, handle) in handles.drain() {
        let _ = handle.shutdown.send(true);
    }
}

fn require_authenticated_did(state: &AppState) -> Result<String, String> {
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
fn require_session(state: &AppState) -> Result<(Arc<DesktopAuth>, String), String> {
    let did = state
        .current_did()
        .filter(|did| !did.trim().is_empty())
        .ok_or_else(|| "Not authenticated".to_string())?;
    Ok((state.auth()?, did))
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

fn extract_reply_reference(plaintext_json: &str) -> Option<ReplyReference> {
    let value: serde_json::Value = serde_json::from_str(plaintext_json.trim()).ok()?;
    let reply = value.get("reply")?.as_object()?;
    let message_id = reply
        .get("messageId")
        .or_else(|| reply.get("message_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let sender_did = reply
        .get("senderDid")
        .or_else(|| reply.get("sender_did"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let preview = reply
        .get("preview")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(ReplyReference {
        message_id,
        sender_did,
        preview,
    })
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

    let reply = extract_reply_reference(&row.plaintext_json);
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
        reply,
    }
}

/// A row's identity, timing and status with no content.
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
        message_type: default_message_type(),
        image: None,
        audio: None,
        audio_attachment: None,
        embed: None,
        reaction: None,
        reply: None,
    }
}

/// Embed kinds the UI renders as cards. Everything else (images, audio,
/// group invitations) has a dedicated projection or none.
const DISPLAY_EMBED_KINDS: [&str; 3] = ["post", "link", "gif"];

fn display_embed_json(
    embed: &catbird_mls::payload_types::MLSEmbedData,
) -> Option<serde_json::Value> {
    if !DISPLAY_EMBED_KINDS.contains(&embed.kind.as_str()) || !embed.data.is_object() {
        return None;
    }
    Some(serde_json::json!({ "type": embed.kind, "data": embed.data }))
}

fn ui_conversation_from_row(
    row: catbird_mls::storage::ConversationRow,
    members: Vec<String>,
    meta: Option<catbird_mls::storage::GroupMetadataRow>,
    last_msg: Option<catbird_mls::storage::MessageRow>,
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
    let (last_message, last_message_at) = match last_msg {
        Some(m) => {
            let (_mt, txt) = extract_message_text_and_type(&m.plaintext_json);
            (Some(txt), Some(rfc3339_from_ms(m.created_at_ms)))
        }
        None => (None, None),
    };
    let is_group = members.len() > 2 || members.len() <= 1 || meta.is_some();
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
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub granted_scopes: Vec<String>,
}

fn clear_saved_session_credentials() {
    for key in ["session_id", "user_did", "chat_dpop_jkt"] {
        if let Ok(entry) = crate::native_keyring::entry("catmos", key) {
            let _ = entry.delete_credential();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub group_id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub members: Vec<String>,
    pub last_message: Option<String>,
    pub last_message_at: Option<String>,
    pub unread_count: u32,
    pub is_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReplyReference {
    pub message_id: String,
    pub sender_did: String,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub sender_did: String,
    pub sender_handle: String,
    pub content: String,
    pub timestamp: String,
    #[serde(default)]
    pub sequence_number: u64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_own: Option<bool>,
    #[serde(default = "default_message_type")]
    pub message_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_attachment: Option<AudioAttachment>,
    /// Display-only rich embed (`post`, `link`, `gif`) in the Catbird wire
    /// shape `{"type": kind, "data": {...snake_case...}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<serde_json::Value>,
    /// Set on `messageType: "reaction"` rows; folded onto the target message, never rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<ReactionRef>,
    /// Optional top-level reply reference (used by image replies and other rich envelopes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<ReplyReference>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageAttachment {
    pub blob_id: String,
    pub key_b64: String,
    pub iv_b64: String,
    pub sha256: String,
    pub content_type: String,
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub alt_text: Option<String>,
    pub blurhash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioAttachment {
    pub blob_id: String,
    pub key: Vec<u8>,
    pub iv: Vec<u8>,
    pub key_b64: String,
    pub iv_b64: String,
    pub sha256: String,
    pub content_type: String,
    pub size: u64,
    pub duration_ms: u64,
    pub waveform: Vec<f32>,
    pub transcript: Option<String>,
}

fn default_message_type() -> String {
    "text".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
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

const CALLBACK_PAGE_SIGNED_IN: &str = r#"<!DOCTYPE html><html><body style="font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#1a1a2e;color:#e0e0e0"><div style="text-align:center"><h1>Almost there</h1><p>You can close this tab and return to Catbird Chat.</p></div></body></html>"#;
const CALLBACK_PAGE_CANCELLED: &str = r#"<!DOCTYPE html><html><body style="font-family:system-ui;display:flex;justify-content:center;align-items:center;height:100vh;margin:0;background:#1a1a2e;color:#e0e0e0"><div style="text-align:center"><h1>Sign-in cancelled</h1><p>You can close this tab and return to Catbird Chat.</p></div></body></html>"#;

/// What the callback listener makes of one request line's query string.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CallbackQuery {
    /// Not an answer to this sign-in: keep listening.
    Ignore,
    /// The authorization server's answer, to hand to the OAuth client.
    Answer { denied: bool },
}

/// Accepts only a callback that names this sign-in's `state`. Anything else
/// on the loopback port (another local process, a stale tab) is ignored, so
/// it cannot end the wait.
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

/// Waits for the browser to deliver the authorization server's answer and
/// returns its query string unchanged.
async fn wait_for_callback(listener: TcpListener, expected_state: &str) -> Result<String, String> {
    const MAX_REQUEST_SIZE: usize = 8192;

    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("Accept failed: {}", e))?;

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

/// Opens the account's sign-in page in the browser and finishes the flow in
/// the background. The UI hears the result as `oauth-signed-in` or
/// `oauth-error`. Starting another sign-in, [`cancel_login`] or [`logout`]
/// makes this flow stale: it then stops waiting, emits nothing and never
/// activates its account, even if the browser tab is still completed.
#[tauri::command]
pub async fn start_login(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    identifier: String,
) -> Result<(), String> {
    let auth = state.auth().map_err(actionable_error)?;

    let generation = {
        let _gate = state.login_gate.lock().await;
        state.invalidate_pending_login()
    };
    let mut current = state.login_generation.subscribe();

    let bind_port = auth.fixed_callback_port().unwrap_or(0);
    let listener = bind_callback_listener(bind_port).await?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to get port: {}", e))?
        .port();

    let flow = auth
        .begin_login(&identifier, port)
        .await
        .map_err(actionable_error)?;

    #[allow(deprecated)]
    {
        if let Err(e) = app.shell().open(flow.authorize_url.as_str(), None) {
            auth.cancel_login(&flow.state).await;
            return Err(e.to_string());
        }
    }

    let app_handle = app.clone();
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
        let state = app_handle.state::<AppState>();
        // One flow at a time from here: a flow that is still current exchanges
        // its code and, if it became stale meanwhile, clears its session before
        // a replacement flow can store one for the same account.
        let _completion = state.login_completion.lock().await;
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
        let _gate = state.login_gate.lock().await;
        if !is_current(&current) {
            // Cancelled while the authorization was being completed: drop the
            // session it just stored rather than leave it for the next launch.
            if let Ok(signed_in) = &outcome {
                if let Err(e) = auth.logout(&signed_in.did).await {
                    log_catmos!("A cancelled sign-in could not clear its session: {}", e);
                }
            }
            return;
        }
        match outcome {
            Ok(signed_in) => {
                let response = activate_session(&state, &auth, signed_in).await;
                let _ = app_handle.emit("oauth-signed-in", &response);
            }
            Err(e) => {
                log_catmos!("OAuth sign-in error: {}", e);
                let _ = app_handle.emit("oauth-error", &actionable_error(e));
            }
        }
    });

    Ok(())
}

/// Binds the loopback callback listener. A fixed port can still be held for a
/// moment by the sign-in this one replaced, which releases it as soon as it
/// sees that it is stale.
async fn bind_callback_listener(port: u16) -> Result<TcpListener, String> {
    let mut attempts = 0;
    loop {
        match TcpListener::bind(("127.0.0.1", port)).await {
            Ok(listener) => return Ok(listener),
            Err(e) if port != 0 && e.kind() == std::io::ErrorKind::AddrInUse && attempts < 20 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => return Err(format!("Failed to bind callback server: {}", e)),
        }
    }
}

/// Abandons the pending desktop sign-in, if any. A browser tab that is still
/// completed afterwards signs no one in.
#[tauri::command]
pub async fn cancel_login(state: State<'_, AppState>) -> Result<(), String> {
    let _gate = state.login_gate.lock().await;
    state.invalidate_pending_login();
    Ok(())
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
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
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
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_restore_archived_conversations(
    state: State<'_, AppState>,
    did: String,
) -> Result<crate::mls::LabyrinthArchiveRestoreSummary, String> {
    let mgr = state.mls_manager.clone();
    let summary = tokio::task::spawn_blocking(move || mgr.restore_archived_conversations(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))??;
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
    let mgr = state.mls_manager.clone();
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

/// Binds the app to a signed-in account: the transport signs with its
/// session, and background sync starts if the account has opted in.
async fn activate_session(
    state: &AppState,
    auth: &Arc<DesktopAuth>,
    signed_in: SignedIn,
) -> AuthResponse {
    state.set_session_did(signed_in.did.clone());
    state
        .mls_manager
        .set_account_did(Some(signed_in.did.clone()));
    state.mls_manager.set_account_auth(Some((
        signed_in.pds.clone(),
        Arc::new(SessionSigner::new(Arc::clone(auth), signed_in.did.clone())),
    )));

    // ctl #2: Chat/Spaces is strictly OFF by default on fresh sign-ins.
    if state.mls_manager.is_opted_in(&signed_in.did) {
        let mgr = state.mls_manager.clone();
        let did_for_sync = signed_in.did.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(e) = mgr.sync(&did_for_sync) {
                log_catmos!("Initial unified MLS sync warning: {}", e);
            }
        })
        .await;
        start_kp_monitor(state, signed_in.did.clone()).await;
        start_sync_loop(state, signed_in.did.clone()).await;
    }

    if let Ok(entry) = crate::native_keyring::entry("catmos", "user_did") {
        let _ = entry.set_password(&signed_in.did);
    }

    AuthResponse {
        did: signed_in.did,
        handle: signed_in.handle,
        display_name: None,
        avatar: None,
        granted_scopes: signed_in.granted_scopes,
    }
}

fn sign_out_locally(state: &AppState) {
    state.mls_manager.set_account_did(None);
    state.mls_manager.set_account_auth(None);
    state.clear_session_auth();
    clear_saved_session_credentials();
}

#[tauri::command]
pub async fn try_restore_session(
    state: State<'_, AppState>,
) -> Result<Option<AuthResponse>, String> {
    // A session id from the gateway this app used to sign in through is of
    // no use to the direct client. Dropping it means one more sign-in.
    if let Ok(entry) = crate::native_keyring::entry("catmos", "session_id") {
        let _ = entry.delete_credential();
    }

    let auth = state.auth().map_err(actionable_error)?;
    match auth.restore().await {
        Ok(Some(signed_in)) => {
            log_catmos!("Restoring saved desktop session");
            let response = activate_session(&state, &auth, signed_in).await;
            log_catmos!("Desktop session restored");
            Ok(Some(response))
        }
        Ok(None) => Ok(None),
        Err(AuthFailure::SignedOut(reason)) => {
            log_catmos!(
                "Stored session is no longer usable; clearing saved login: {}",
                reason
            );
            sign_out_locally(&state);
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

#[tauri::command]
pub async fn logout(state: State<'_, AppState>) -> Result<(), String> {
    {
        let _gate = state.login_gate.lock().await;
        state.invalidate_pending_login();
    }
    stop_background_tasks_and_subscriptions(&state).await;
    if let Ok(did) = require_authenticated_did(&state) {
        let mgr = state.mls_manager.clone();
        let did_for_wipe = did.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = mgr.sign_out_and_wipe(&did_for_wipe);
        })
        .await;
        if let Ok(auth) = state.auth() {
            if let Err(e) = auth.logout(&did).await {
                log_catmos!("Sign-out could not clear the saved session: {}", e);
            }
        }
    }
    sign_out_locally(&state);
    purge_diagnostic_logs();
    Ok(())
}

#[tauri::command]
pub async fn retire_current_device(
    state: State<'_, AppState>,
    did: Option<String>,
) -> Result<(), String> {
    let target_did = match did.filter(|d| !d.trim().is_empty()) {
        Some(d) => d,
        None => require_authenticated_did(&state)?,
    };
    if !state.mls_manager.is_opted_in(&target_did) {
        return Ok(());
    }
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.retire_current_device(&target_did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

/// Fail-closed account deletion (`D-3`): executes remote Space/PDS/DS deletion FIRST.
/// If any remote delete fails, returns `Err` BEFORE tearing down background tasks,
/// session credentials, OS keyring entries, or local encrypted SQLite state.
#[tauri::command]
pub async fn delete_account_data(
    state: State<'_, AppState>,
    did: Option<String>,
) -> Result<(), String> {
    let target_did = match did.filter(|d| !d.trim().is_empty()) {
        Some(d) => d,
        None => require_authenticated_did(&state)?,
    };
    if state.mls_manager.is_opted_in(&target_did) {
        let mgr = state.mls_manager.clone();
        let did_for_delete = target_did.clone();
        tokio::task::spawn_blocking(move || mgr.delete_account_data(&did_for_delete))
            .await
            .map_err(|e| format!("task join error: {e}"))?
            .map_err(actionable_error)?;
    }

    stop_background_tasks_and_subscriptions(&state).await;
    if let Ok(auth) = state.auth() {
        if let Err(e) = auth.logout(&target_did).await {
            log_catmos!("Account deletion could not clear the saved session: {}", e);
        }
    }
    sign_out_locally(&state);
    purge_diagnostic_logs();
    Ok(())
}

#[tauri::command]
pub async fn get_conversations(state: State<'_, AppState>) -> Result<Vec<Conversation>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }

    let mgr = state.mls_manager.clone();
    let rows = tokio::task::spawn_blocking(move || {
        if let Err(e) = mgr.sync(&did) {
            log_catmos!(" unified sync warning in get_conversations: {}", e);
        }
        mgr.list_conversations_detailed(&did, 100)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;

    Ok(rows
        .into_iter()
        .map(|(row, members, meta, last_msg)| {
            ui_conversation_from_row(row, members, meta, last_msg)
        })
        .collect())
}

#[tauri::command]
pub async fn list_direct_requests(
    state: State<'_, AppState>,
    consent_filter: Option<String>,
) -> Result<Vec<catbird_mls::storage::RequestRow>, String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    let manager = state.mls_manager.clone();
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

#[tauri::command]
pub async fn accept_direct_request(
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    let manager = state.mls_manager.clone();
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

#[tauri::command]
pub async fn decline_direct_request(
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), String> {
    let did = state.current_did().ok_or("Not authenticated")?;
    let manager = state.mls_manager.clone();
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

#[tauri::command]
pub async fn create_group(
    state: State<'_, AppState>,
    name: String,
    member_dids: Vec<String>,
    description: Option<String>,
) -> Result<Conversation, String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!(" create_group called: member_count={}", member_dids.len());

    let mgr = state.mls_manager.clone();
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
    Ok(ui_conversation_from_row(row, members, meta, None))
}

#[tauri::command]
pub async fn send_message(
    state: State<'_, AppState>,
    conversation_id: String,
    content: String,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!(" send_message invoked");

    let mgr = state.mls_manager.clone();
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

#[tauri::command]
pub async fn warm_send_service_auth(
    state: State<'_, AppState>,
    _conversation_id: Option<String>,
) -> Result<bool, String> {
    let Ok(did) = require_authenticated_did(&state) else {
        return Ok(false);
    };
    state.mls_manager.warm_send_service_auth(&did).await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn send_image(
    state: State<'_, AppState>,
    conversation_id: String,
    content: String,
    data: Vec<u8>,
    content_type: String,
    width: u32,
    height: u32,
    alt_text: Option<String>,
    reply: Option<ReplyReference>,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    if !content_type.starts_with("image/") {
        return Err(format!("Unsupported image content type: {content_type}"));
    }
    if data.len() > 10 * 1024 * 1024 {
        return Err("Image too large (max 10MB)".to_string());
    }
    log_catmos!(" send_image (Space attachment): bytes={}", data.len());

    let reply_value = reply.and_then(|r| serde_json::to_value(r).ok());
    let mgr = state.mls_manager.clone();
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
            reply_value,
        )
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)?;

    Ok(ui_message_from_row(row))
}

#[tauri::command]
pub async fn send_voice(
    state: State<'_, AppState>,
    conversation_id: String,
    audio_data: Vec<u8>,
    duration_ms: u64,
    waveform: Vec<f32>,
    content_type: Option<String>,
    transcript: Option<String>,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    let _ = transcript;
    if audio_data.is_empty() {
        return Err("Voice recording is empty".to_string());
    }
    if audio_data.len() > 15 * 1024 * 1024 {
        return Err("Voice message too large (max 15MB)".to_string());
    }
    let bounded_waveform = normalize_waveform(&waveform, MAX_WAVEFORM_SEND_SAMPLES);
    let mime = content_type
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "audio/webm;codecs=opus".to_string());
    log_catmos!(
        " send_voice (Space attachment): bytes={} duration_ms={}",
        audio_data.len(),
        duration_ms
    );

    let mgr = state.mls_manager.clone();
    let convo_id = conversation_id.clone();
    let row = tokio::task::spawn_blocking(move || {
        mgr.send_voice_message(
            &did,
            &convo_id,
            audio_data,
            duration_ms,
            bounded_waveform,
            mime,
        )
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)?;

    Ok(ui_message_from_row(row))
}

#[tauri::command]
pub async fn get_image_attachment(
    state: State<'_, AppState>,
    blob_id: String,
    key_b64: String,
    iv_b64: String,
    sha256: String,
    content_type: String,
    declared_size: Option<u64>,
) -> Result<String, String> {
    let did = require_authenticated_did(&state)?;
    let key = B64
        .decode(key_b64)
        .map_err(|e| format!("Invalid image key: {e}"))?;
    let iv = B64
        .decode(iv_b64)
        .map_err(|e| format!("Invalid image IV: {e}"))?;
    let mgr = state.mls_manager.clone();
    let plaintext = tokio::task::spawn_blocking(move || {
        mgr.download_conversation_attachment(&did, &blob_id, &key, &iv, &sha256, declared_size)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)?;

    let safe_mime = sanitize_raster_image_mime(&content_type);
    Ok(format!(
        "data:{};base64,{}",
        safe_mime,
        B64.encode(plaintext)
    ))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn fetch_and_decrypt_blob(
    state: State<'_, AppState>,
    blob_id: String,
    key: Option<Vec<u8>>,
    iv: Option<Vec<u8>>,
    key_b64: Option<String>,
    iv_b64: Option<String>,
    sha256: String,
    declared_size: Option<u64>,
) -> Result<Vec<u8>, String> {
    let did = require_authenticated_did(&state)?;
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
    let mgr = state.mls_manager.clone();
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

#[tauri::command]
pub async fn get_messages(
    state: State<'_, AppState>,
    conversation_id: String,
    before: Option<String>,
    mark_read: Option<bool>,
) -> Result<Vec<Message>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let before_seq = before.and_then(|b| b.parse::<i64>().ok());
    let mgr = state.mls_manager.clone();
    let convo_id = conversation_id.clone();
    let rows = tokio::task::spawn_blocking(move || {
        let listed = mgr.list_messages(&did, &convo_id, before_seq, 50)?;
        if before_seq.is_none() && mark_read.unwrap_or(true) {
            if let Some(max_seq) = listed.iter().map(|r| r.seq).max().filter(|s| *s > 0) {
                let _ = mgr.advance_read_state(&did, &convo_id, max_seq as u64);
            }
        }
        Ok::<_, String>(listed)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;

    let mut messages: Vec<Message> = rows.into_iter().map(ui_message_from_row).collect();
    messages.sort_by_key(|m| m.sequence_number);
    Ok(messages)
}

#[cfg(test)]
fn group_members_from_roles(members: Vec<(String, String)>) -> Vec<GroupMember> {
    members
        .into_iter()
        .map(|(member_did, role)| GroupMember {
            did: member_did,
            handle: String::new(),
            display_name: None,
            role,
            status: None,
        })
        .collect()
}

fn group_members_from_roles_and_status(members: Vec<(String, String, String)>) -> Vec<GroupMember> {
    members
        .into_iter()
        .map(|(member_did, role, status)| GroupMember {
            did: member_did,
            handle: String::new(),
            display_name: None,
            role,
            status: Some(status),
        })
        .collect()
}

#[tauri::command]
pub async fn get_group_members(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<GroupMember>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let mgr = state.mls_manager.clone();
    let members = tokio::task::spawn_blocking(move || {
        mgr.list_members_with_roles_and_status(&did, &conversation_id)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;

    Ok(group_members_from_roles_and_status(members))
}

async fn run_unified_sync_subscription(
    app: tauri::AppHandle,
    mgr: std::sync::Arc<crate::mls::TauriMlsManager>,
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
                        .map(|(row, _, _, _)| row.conversation_id)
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
                        .map(|(row, _, _, _)| row.conversation_id)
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
                    let _ = app.emit("mls-incoming-message", &ui_msg);
                    let _ = app.emit("mls-refresh-group", &cid);
                }
            }
        }
    }
}

#[tauri::command]
pub async fn subscribe_conversation(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    {
        let handles = state.ws_handles.lock().await;
        if handles.contains_key(&conversation_id) {
            return Ok(());
        }
    }

    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let owner = shutdown_tx.clone();
    state.ws_handles.lock().await.insert(
        conversation_id.clone(),
        WsHandle {
            shutdown: shutdown_tx,
        },
    );
    let mgr = state.mls_manager.clone();
    let ws_handles = state.ws_handles.clone();
    let convo_id = conversation_id.clone();
    let task_convo_id = convo_id.clone();
    tokio::spawn(async move {
        run_unified_sync_subscription(app, mgr, did, Some(task_convo_id), shutdown_rx).await;
        cleanup_ws_handle(&ws_handles, &convo_id, &owner).await;
    });
    log_catmos!(" subscribe_conversation (unified) opened");
    Ok(())
}

#[tauri::command]
pub async fn unsubscribe_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    if let Some(handle) = state.ws_handles.lock().await.remove(&conversation_id) {
        let _ = handle.shutdown.send(true);
        log_catmos!(" unsubscribe_conversation closed");
    }
    Ok(())
}

#[tauri::command]
pub async fn subscribe_all_events(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    const GLOBAL_KEY: &str = "__global__";

    {
        let handles = state.ws_handles.lock().await;
        if handles.contains_key(GLOBAL_KEY) {
            return Ok(());
        }
    }

    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let owner = shutdown_tx.clone();
    state.ws_handles.lock().await.insert(
        GLOBAL_KEY.to_string(),
        WsHandle {
            shutdown: shutdown_tx,
        },
    );
    let mgr = state.mls_manager.clone();
    let ws_handles = state.ws_handles.clone();
    tokio::spawn(async move {
        run_unified_sync_subscription(app, mgr, did, None, shutdown_rx).await;
        cleanup_ws_handle(&ws_handles, GLOBAL_KEY, &owner).await;
    });
    log_catmos!(" subscribe_all_events (unified): global sync loop opened");
    Ok(())
}

#[tauri::command]
pub async fn unsubscribe_all_events(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(handle) = state.ws_handles.lock().await.remove("__global__") {
        let _ = handle.shutdown.send(true);
        log_catmos!(" unsubscribe_all_events: global sync loop torn down");
    }
    Ok(())
}

#[tauri::command]
pub async fn fetch_new_messages(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<Message>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let mgr = state.mls_manager.clone();
    let convo_id = conversation_id.clone();
    let rows = tokio::task::spawn_blocking(move || {
        if let Err(e) = mgr.sync(&did) {
            log_catmos!(" unified sync warning in fetch_new_messages: {}", e);
        }
        let listed = mgr.list_messages(&did, &convo_id, None, 50)?;
        if let Some(max_seq) = listed.iter().map(|r| r.seq).max().filter(|s| *s > 0) {
            let _ = mgr.advance_read_state(&did, &convo_id, max_seq as u64);
        }
        Ok::<_, String>(listed)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;

    let mut messages: Vec<Message> = rows.into_iter().map(ui_message_from_row).collect();
    messages.sort_by_key(|m| m.sequence_number);
    Ok(messages)
}

const PUBLIC_APPVIEW: &str = "https://public.api.bsky.app";
/// `app.bsky.actor.getProfiles` accepts at most this many actors per call.
const PROFILES_PER_REQUEST: usize = 25;

#[tauri::command]
pub async fn get_profiles(
    state: State<'_, AppState>,
    dids: Vec<String>,
) -> Result<Vec<ProfileView>, String> {
    use petrel_api::generated::app::bsky::actor::get_profiles::{GetProfiles, Parameters};

    if dids.is_empty() {
        return Ok(vec![]);
    }
    let (auth, _) = require_session(&state)?;
    // Public profile data: sent without the account's credentials.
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

#[tauri::command]
pub async fn send_reaction(
    state: State<'_, AppState>,
    conversation_id: String,
    message_id: String,
    emoji: String,
    action: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Err(actionable_error(
            "Enable encrypted chat before sending reactions",
        ));
    }
    log_catmos!(" send_reaction (unified): action={}", action);
    let reaction_action = if action == "remove" {
        catbird_mls::payload_types::ReactionAction::Remove
    } else {
        catbird_mls::payload_types::ReactionAction::Add
    };
    let payload = MLSMessagePayload::reaction(&message_id, &emoji, reaction_action);
    let payload_json = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.send_message(&did, &conversation_id, &payload_json))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map(|_| ())
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn send_typing(
    state: State<'_, AppState>,
    conversation_id: String,
    is_typing: bool,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.send_typing(&did, &conversation_id, is_typing))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn update_cursor(
    state: State<'_, AppState>,
    conversation_id: String,
    cursor: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(());
    }
    log_catmos!(" update_cursor invoked");

    if let Ok(seq) = cursor.parse::<i64>() {
        let mgr = state.mls_manager.clone();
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

#[tauri::command]
pub async fn search_users(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<SearchResult>, String> {
    use petrel_api::generated::app::bsky::actor::search_actors_typeahead::{
        Parameters, SearchActorsTypeahead,
    };

    if query.trim().is_empty() {
        return Ok(vec![]);
    }
    let (auth, _) = require_session(&state)?;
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

/// An XRPC client for the delivery service and the options that carry a
/// token the account's server minted for `method`.
async fn delivery_service_call(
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptInStatusResult {
    pub did: String,
    pub opted_in: bool,
}

#[tauri::command]
pub async fn check_opt_in_status(
    state: State<'_, AppState>,
    dids: Vec<String>,
) -> Result<Vec<OptInStatusResult>, String> {
    use petrel_catbird::generated::blue::catbird::chat::get_devices;

    // The delivery service wants 1 to 5 bare DIDs, strictly ascending by
    // bytes, plus the caller's own device id.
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
    let (auth, own_did) = require_session(&state)?;
    let mgr = state.mls_manager.clone();
    let device_did = own_did.clone();
    let device_id = tokio::task::spawn_blocking(move || mgr.current_device_id(&device_did))
        .await
        .map_err(|e| format!("task join error: {e}"))??;
    // This device is not enrolled yet, so nobody is reachable from here.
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

#[tauri::command]
pub async fn promote_member(
    state: State<'_, AppState>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("promote_member invoked");

    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.promote_member(&did, &conversation_id, &target_did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn demote_member(
    state: State<'_, AppState>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("demote_member invoked");

    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.demote_member(&did, &conversation_id, &target_did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn remove_group_member(
    state: State<'_, AppState>,
    conversation_id: String,
    target_did: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("remove_group_member invoked");

    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.remove_group_member(&did, &conversation_id, &target_did)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)
}

#[tauri::command]
pub async fn get_group_metadata(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Option<serde_json::Value>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(None);
    }
    let mgr = state.mls_manager.clone();
    let row = tokio::task::spawn_blocking(move || mgr.get_group_metadata(&did, &conversation_id))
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

#[tauri::command]
pub async fn update_group_metadata(
    state: State<'_, AppState>,
    conversation_id: String,
    name: Option<String>,
    description: Option<String>,
    avatar_blob_locator: Option<String>,
    avatar_content_type: Option<String>,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    let _ = (&avatar_blob_locator, &avatar_content_type);
    log_catmos!(
        "update_group_metadata: has_name={}, has_description={}",
        name.is_some(),
        description.is_some()
    );

    let mgr = state.mls_manager.clone();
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

#[tauri::command]
pub async fn add_group_members(
    state: State<'_, AppState>,
    conversation_id: String,
    member_dids: Vec<String>,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("add_group_members: count={}", member_dids.len());

    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.add_group_members(&did, &conversation_id, member_dids)
            .map(|_| ())
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)
}

#[tauri::command]
pub async fn leave_conversation(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!("leave_conversation invoked");

    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.leave_conversation(&did, &conversation_id).map(|_| ()))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub message_id: String,
    pub conversation_id: String,
    pub conversation_name: String,
    pub sender_did: String,
    pub content: String,
    pub timestamp: String,
}

#[tauri::command]
pub async fn search_messages(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    if query.trim().is_empty() {
        return Ok(vec![]);
    }

    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }

    let mgr = state.mls_manager.clone();
    let lower_query = query.to_lowercase();
    tokio::task::spawn_blocking(move || {
        let convos = mgr.list_conversations_detailed(&did, 200)?;
        let mut hits = Vec::new();
        for (row, members, meta, _) in convos {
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

#[tauri::command]
pub async fn report_spam(
    state: State<'_, AppState>,
    conversation_id: String,
    reported_did: String,
    reason: Option<String>,
) -> Result<(), String> {
    const METHOD: &str = "blue.catbird.chat.reportSpam";
    let (auth, did) = require_session(&state)?;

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

#[tauri::command]
pub async fn reset_group(
    _state: State<'_, AppState>,
    conversation_id: String,
    reason: Option<String>,
) -> Result<serde_json::Value, String> {
    let _ = (&conversation_id, &reason);
    Err(actionable_error(
        "Group reset isn't needed. Use Verify and re-index in Backup settings instead",
    ))
}

#[tauri::command]
pub async fn republish_group_metadata(
    _state: State<'_, AppState>,
    conversation_id: String,
    new_group_id: String,
    new_reset_generation: i64,
) -> Result<(), String> {
    let _ = (&conversation_id, &new_group_id, new_reset_generation);
    Ok(())
}

const BLOCK_COLLECTION: &str = "app.bsky.graph.block";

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

#[tauri::command]
pub async fn create_block(
    state: State<'_, AppState>,
    subject_did: String,
) -> Result<String, String> {
    use petrel_api::generated::app::bsky::graph::block::Block;
    use petrel_api::generated::com::atproto::repo::create_record::{CreateRecord, Input};
    use petrel_core::ToValue;

    let (auth, did) = require_session(&state)?;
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

#[tauri::command]
pub async fn list_own_blocks(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    use petrel_api::generated::com::atproto::repo::list_records::{ListRecords, Parameters};

    let (auth, did) = require_session(&state)?;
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
            if let petrel_core::Value::Object(mut fields) = record.value {
                if let Some(petrel_core::Value::String(subject)) = fields.remove("subject") {
                    blocked.push(subject);
                }
            }
        }
        if page.cursor.is_none() || record_count == 0 || page.cursor == cursor {
            break;
        }
        cursor = page.cursor;
    }

    Ok(blocked)
}

#[tauri::command]
pub async fn delete_block(
    state: State<'_, AppState>,
    subject_did: String,
) -> Result<usize, String> {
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

    let (auth, did) = require_session(&state)?;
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
            if let petrel_core::Value::Object(mut fields) = record.value {
                if let Some(petrel_core::Value::String(subject)) = fields.remove("subject") {
                    let subj_bare = subject.trim().split('#').next().unwrap_or("").trim();
                    if subj_bare == target_bare {
                        matched_rkeys.push(extract_block_record_key(record.uri.as_ref())?);
                    }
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineStateView {
    pub reason_tag: String,
    pub since_ms: i64,
    pub suspected_dids: Vec<String>,
}

#[tauri::command]
pub async fn get_quarantine_state(
    _state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Option<QuarantineStateView>, String> {
    let _ = conversation_id;
    Ok(None)
}

#[tauri::command]
pub async fn confirm_manual_reset(
    _state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    let _ = conversation_id;
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Unified Clean-Slate Labyrinth 1.1 & Spaces Commands
// ─────────────────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn labyrinth_enable_and_enroll(
    state: State<'_, AppState>,
    did: String,
    granted_scopes: Option<Vec<String>>,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let mgr = state.mls_manager.clone();
    let did_for_enroll = did.clone();
    let status =
        tokio::task::spawn_blocking(move || mgr.enable_and_enroll(&did_for_enroll, granted_scopes))
            .await
            .map_err(|e| format!("task join error: {e}"))??;

    start_kp_monitor(&state, did.clone()).await;
    start_sync_loop(&state, did).await;
    Ok(status)
}

#[tauri::command]
pub async fn labyrinth_status(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<catbird_mls::client::LabyrinthBackupStatus>, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.status(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_current_device_id(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<String>, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.current_device_id(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_setup_recovery_code(
    state: State<'_, AppState>,
    did: String,
) -> Result<String, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.setup_recovery_code(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_restore_recovery_code(
    state: State<'_, AppState>,
    did: String,
    recovery_code_input: String,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let mgr = state.mls_manager.clone();
    let did_for_restore = did.clone();
    let status = tokio::task::spawn_blocking(move || {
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
        Ok::<_, String>(status)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;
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
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.register_passkey_prf(&did, credential_id, prf_output32, rp_id)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn list_passkey_bundles_for_rp_id(
    state: State<'_, AppState>,
    did: String,
    rp_id: String,
) -> Result<Vec<catbird_mls::client::PasskeyBundleView>, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.list_passkey_bundles_for_rp_id(&did, rp_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_restore_passkey_prf(
    state: State<'_, AppState>,
    did: String,
    credential_id: Vec<u8>,
    prf_output32: Vec<u8>,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let mgr = state.mls_manager.clone();
    let did_for_restore = did.clone();
    let status = tokio::task::spawn_blocking(move || {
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
        Ok::<_, String>(status)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;
    start_kp_monitor(&state, did.clone()).await;
    start_sync_loop(&state, did).await;
    Ok(status)
}

#[tauri::command]
pub async fn labyrinth_is_device_pending_approval(
    state: State<'_, AppState>,
    did: String,
) -> Result<bool, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.is_device_pending_approval(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_approve_device(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<catbird_mls::client::LabyrinthBackupStatus, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.approve_device(&did, &target_device_id)?;
        mgr.status(&did)?
            .ok_or_else(|| "Backup status isn't available after approving the device".to_string())
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_list_devices(
    state: State<'_, AppState>,
    did: String,
) -> Result<Vec<catbird_mls::client::RegisteredDeviceInfo>, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.list_devices(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_revoke_device(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<catbird_mls::client::LabyrinthRevocationOutcome, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.revoke_device(&did, &target_device_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_revoke_device_live(
    state: State<'_, AppState>,
    did: String,
    target_device_id: String,
) -> Result<catbird_mls::client::DeviceRevocationReport, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.revoke_device_live(&did, &target_device_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_initiate_otc(
    state: State<'_, AppState>,
    did: String,
) -> Result<catbird_mls::client::OtcPairingOffer, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.initiate_otc(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_start_otc(
    state: State<'_, AppState>,
    did: String,
    six_digit_code: String,
) -> Result<catbird_mls::client::OtcInitiatedSession, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.start_otc(&did, &six_digit_code))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_respond_otc(
    state: State<'_, AppState>,
    did: String,
    session_id_hex: String,
    six_digit_code: Option<String>,
) -> Result<(), String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.respond_otc(&did, &session_id_hex, six_digit_code.as_deref())
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_complete_otc(
    state: State<'_, AppState>,
    did: String,
    six_digit_code: String,
) -> Result<catbird_mls::client::OtcPairingCompletion, String> {
    let mgr = state.mls_manager.clone();
    let did_for_otc = did.clone();
    let completion = tokio::task::spawn_blocking(move || {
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
        Ok::<_, String>(res)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;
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
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.verify_and_reindex_history(&did, &conversation_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_get_read_state(
    state: State<'_, AppState>,
    did: String,
    conversation_id: String,
) -> Result<Option<catbird_mls::client::MailboxReadStateRecord>, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.get_read_state(&did, &conversation_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_advance_read_state(
    state: State<'_, AppState>,
    did: String,
    conversation_id: String,
    candidate_seq: u64,
) -> Result<catbird_mls::client::MailboxReadStateRecord, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.advance_read_state(&did, &conversation_id, candidate_seq)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn labyrinth_list_read_states(
    state: State<'_, AppState>,
    did: String,
) -> Result<Vec<catbird_mls::client::MailboxReadStateRecord>, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.list_read_states(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn get_contact_invite_policy(
    state: State<'_, AppState>,
    did: String,
) -> Result<Option<String>, String> {
    require_authenticated_did(&state)?;
    state.mls_manager.contact_invite_policy(&did).await
}

#[tauri::command]
pub async fn parse_invite_link_url(
    raw_url_or_fragment: String,
) -> Result<catbird_mls::client::ParsedInviteLinkDto, String> {
    crate::mls::TauriMlsManager::parse_invite_link_url(&raw_url_or_fragment)
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn create_invite_link(
    state: State<'_, AppState>,
    input: catbird_mls::client::CreateInviteLinkInput,
) -> Result<catbird_mls::client::InviteLinkInfo, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.create_invite_link(&did, input))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn revoke_invite_link(
    state: State<'_, AppState>,
    conversation_id: String,
    invite_link_id: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.revoke_invite_link(&did, &conversation_id, &invite_link_id)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)
}

#[tauri::command]
pub async fn preview_invite_link(
    state: State<'_, AppState>,
    raw_url_or_fragment: String,
) -> Result<catbird_mls::client::InviteLinkPreviewInfo, String> {
    let did = require_authenticated_did(&state).ok();
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.preview_invite_link(did.as_deref(), &raw_url_or_fragment)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)
}

#[tauri::command]
pub async fn list_invite_links(
    state: State<'_, AppState>,
    conversation_id: String,
    include_revoked: Option<bool>,
) -> Result<Vec<catbird_mls::client::InviteLinkInfo>, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    let include = include_revoked.unwrap_or(false);
    tokio::task::spawn_blocking(move || mgr.list_invite_links(&did, &conversation_id, include))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn redeem_invite_link(
    state: State<'_, AppState>,
    raw_url_or_fragment: String,
) -> Result<catbird_mls::client::RedeemInviteLinkResult, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.redeem_invite_link(&did, &raw_url_or_fragment))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn resolve_join_request(
    state: State<'_, AppState>,
    conversation_id: String,
    join_request_id: String,
    approve: bool,
) -> Result<catbird_mls::client::ResolveJoinRequestResult, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.resolve_join_request(&did, &conversation_id, &join_request_id, approve)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)
}

#[tauri::command]
pub async fn withdraw_join_request(
    state: State<'_, AppState>,
    conversation_id: String,
    sequencer_did: String,
    join_request_id: String,
) -> Result<catbird_mls::client::OwnJoinRequestInfo, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.withdraw_join_request(&did, &conversation_id, &sequencer_did, &join_request_id)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
    .map_err(actionable_error)
}

#[tauri::command]
pub async fn list_join_requests(
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<Vec<catbird_mls::client::JoinRequestInfo>, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.list_join_requests(&did, &conversation_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

#[tauri::command]
pub async fn list_own_join_requests(
    state: State<'_, AppState>,
    include_resolved: Option<bool>,
) -> Result<Vec<catbird_mls::client::OwnJoinRequestInfo>, String> {
    let did = require_authenticated_did(&state)?;
    let mgr = state.mls_manager.clone();
    let include = include_resolved.unwrap_or(false);
    tokio::task::spawn_blocking(move || mgr.list_own_join_requests(&did, include))
        .await
        .map_err(|e| format!("task join error: {e}"))?
        .map_err(actionable_error)
}

// ─────────────────────────────────────────────────────────────────────────────
// Partridge OTC Polling, Peer Repin, Witness & P2 QR Rendezvous Commands
// ─────────────────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn start_otc_with_generated_code(
    state: State<'_, AppState>,
    did: String,
) -> Result<catbird_mls::client::OtcInitiatedPairing, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.start_otc_with_generated_code(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn poll_otc(
    state: State<'_, AppState>,
    did: String,
    six_digit_code: String,
) -> Result<catbird_mls::client::OtcPairingPollOutcome, String> {
    let mgr = state.mls_manager.clone();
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
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.list_pending_otc(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn cancel_otc(state: State<'_, AppState>, did: String) -> Result<(), String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.cancel_otc(&did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn propose_peer_repin(
    state: State<'_, AppState>,
    did: String,
    peer_did: String,
) -> Result<catbird_mls::client::PeerRepinProposalInfo, String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.propose_peer_repin(&did, &peer_did))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn repin_peer(
    state: State<'_, AppState>,
    did: String,
    peer_did: String,
    confirmed_head: Vec<u8>,
) -> Result<(), String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.repin_peer(&did, &peer_did, confirmed_head))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn set_witness_endpoint(
    state: State<'_, AppState>,
    did: String,
    endpoint: Option<String>,
) -> Result<(), String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.set_witness_endpoint(&did, endpoint))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn cross_check_witness(
    state: State<'_, AppState>,
    did: String,
    target_did: Option<String>,
) -> Result<catbird_mls::client::WitnessCrossCheckReport, String> {
    let mgr = state.mls_manager.clone();
    let target = target_did.unwrap_or_else(|| did.clone());
    tokio::task::spawn_blocking(move || mgr.cross_check_witness(&did, &target))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn store_own_admission_proof(
    state: State<'_, AppState>,
    did: String,
    proof_json: String,
) -> Result<(), String> {
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.store_own_admission_proof(&did, &proof_json))
        .await
        .map_err(|e| format!("task join error: {e}"))?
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
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || {
        mgr.sign_sibling_leaf_approval(
            &did,
            &target_device_id,
            &target_signature_public_key,
            target_auth_generation,
        )
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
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
    let mgr = state.mls_manager.clone();
    tokio::task::spawn_blocking(move || mgr.issued_sibling_leaf_approval(&did, &target_device_id))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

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

#[tauri::command]
pub async fn qr_rendezvous_start_login(
    state: State<'_, AppState>,
    relay_url: Option<String>,
    device_label: Option<String>,
) -> Result<QrRendezvousStartView, String> {
    // Clean up any previous abandoned QR session before starting a fresh one.
    if let Some(prev) = state.qr_initiator.lock().await.take() {
        let tx = state.mls_manager.transport();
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
            let tx_del = state.mls_manager.transport();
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
                        let _ = tokio::task::spawn_blocking(move || {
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
        let tx = state.mls_manager.transport();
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

    let tx_put = state.mls_manager.transport();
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
    use base64::Engine as _;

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

    tokio::task::spawn_blocking(move || {
        use base64::Engine as _;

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
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
pub async fn qr_rendezvous_abort_responder(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(prev) = state.qr_responder.lock().await.take() {
        let tx = state.mls_manager.transport();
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

#[cfg(test)]
mod tests {
    use super::{
        classify_callback_query, classify_pds_spaces_probe_response, cleanup_ws_handle,
        ui_message_from_row, wait_for_callback, CallbackQuery,
    };
    use catbird_mls::payload_types::{
        MLSAudioEmbed, MLSEmbedData, MLSImageEmbed, MLSMessagePayload,
    };
    use catbird_mls::storage::MessageRow;
    use std::collections::HashMap;
    use std::sync::Arc;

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
        assert!(serde_json::to_value(&text)
            .unwrap()
            .get("reaction")
            .is_none());
    }

    #[test]
    fn ui_message_from_row_projects_post_link_and_gif_embeds() {
        // Shape Catbird iOS sends for a quoted Bluesky post with no text.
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
        // Serialized for the Svelte side under the camelCase `embed` key.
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

        // Kinds without a card are not projected.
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

    #[test]
    fn ui_message_from_row_preserves_reply_on_received_image_after_reload() {
        let img_embed = MLSEmbedData::image(MLSImageEmbed {
            blob_id:
                "at://did:plc:bob/blue.catbird.partridge.conversation/tid1|did:plc:bob|bafyreiimg2"
                    .to_string(),
            key: vec![0x11; 32],
            iv: vec![0x22; 12],
            sha256: "cc".repeat(32),
            content_type: "image/jpeg".to_string(),
            size: 2048,
            width: 800,
            height: 600,
            alt_text: Some("mountain".to_string()),
            blurhash: None,
        })
        .expect("image embed");
        let mut payload_val = serde_json::to_value(MLSMessagePayload::text_with_embed(
            "Here is the view",
            img_embed,
        ))
        .expect("payload value");
        payload_val.as_object_mut().unwrap().insert(
            "reply".to_string(),
            serde_json::json!({
                "messageId": "orig-parent-1",
                "senderDid": "did:plc:alice",
                "preview": "Send a photo!"
            }),
        );
        let reloaded = ui_message_from_row(MessageRow {
            message_id: "msg-img-reply-1".to_string(),
            conversation_id: "01900000-0000-7000-8000-000000000001".to_string(),
            group_id: vec![1, 2, 3, 4],
            seq: 9,
            epoch: 1,
            sender_did: "did:plc:bob".to_string(),
            sender_device_id: "00000000-0000-4000-8000-000000000002".to_string(),
            plaintext_json: serde_json::to_string(&payload_val).expect("serialize"),
            created_at_ms: 1_763_120_010_000,
            is_own: false,
        });
        assert_eq!(reloaded.message_type, "image");
        assert_eq!(reloaded.is_own, Some(false));
        assert_eq!(reloaded.content, "Here is the view");
        assert!(reloaded.image.is_some());
        assert_eq!(
            reloaded.reply,
            Some(super::ReplyReference {
                message_id: "orig-parent-1".to_string(),
                sender_did: "did:plc:alice".to_string(),
                preview: "Send a photo!".to_string(),
            })
        );
    }

    #[tokio::test]
    async fn websocket_exit_only_removes_its_current_handle() {
        let handles = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let (old_owner, _old_rx) = tokio::sync::watch::channel(false);
        let (new_owner, _new_rx) = tokio::sync::watch::channel(false);
        handles.lock().await.insert(
            "conversation".to_string(),
            crate::WsHandle {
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
        assert!(get(addr, "/callback?code=forged&state=1.forged")
            .await
            .starts_with("HTTP/1.1 404"));
        let query = format!("code=real&state={state}&iss=https%3A%2F%2Fas.example");
        assert!(get(addr, &format!("/callback?{query}"))
            .await
            .starts_with("HTTP/1.1 200"));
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
        assert!(read_bounded
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));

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
