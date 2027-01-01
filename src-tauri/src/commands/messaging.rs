use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use catbird_mls::payload_types::MLSMessagePayload;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tauri::State;

use crate::chat_payload::{
    canonical_edit_payload_json, canonical_tombstone_payload_json, encode_user_text_payload_json,
    parse_chat_payload, EditRef, ParsedChatPayload, ReactionRef, TombstoneRef,
};
use crate::commands::blocking::{with_mls, with_mls_actionable};
use crate::commands::{
    log_catmos, require_authenticated_did, rfc3339_from_ms, trigger_background_sync,
};
use crate::recovery::actionable_error;
use crate::AppState;

const MAX_WAVEFORM_READ_SAMPLES: usize = 128;
const MAX_WAVEFORM_SEND_SAMPLES: usize = 256;

/// Embed kinds the UI renders as cards. Everything else (images, audio,
/// group invitations) has a dedicated projection or none.
const DISPLAY_EMBED_KINDS: [&str; 3] = ["post", "link", "gif"];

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
    /// Set on `messageType: "edit"` rows; folded onto the target message, never rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<EditRef>,
    /// Set on `messageType: "tombstone"` rows; folded onto the target message, never rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone: Option<TombstoneRef>,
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

fn default_message_type() -> String {
    "text".to_string()
}

fn display_embed_json(
    embed: &catbird_mls::payload_types::MLSEmbedData,
) -> Option<serde_json::Value> {
    if !DISPLAY_EMBED_KINDS.contains(&embed.kind.as_str()) || !embed.data.is_object() {
        return None;
    }
    Some(serde_json::json!({ "type": embed.kind, "data": embed.data }))
}

fn fallback_text_and_type_from_value(val: &serde_json::Value, raw: &str) -> (String, String) {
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
        .unwrap_or_else(|| raw.to_string());
    (msg_type, text)
}

pub(crate) fn extract_message_text_and_type(plaintext_json: &str) -> (String, String) {
    match parse_chat_payload(plaintext_json) {
        ParsedChatPayload::Control(control) => (control.message_type.to_string(), control.content),
        ParsedChatPayload::ContentJson(val) => {
            if let Ok(payload) = MLSMessagePayload::deserialize(&val) {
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
            fallback_text_and_type_from_value(&val, plaintext_json)
        }
        ParsedChatPayload::PlainText => ("text".to_string(), plaintext_json.to_string()),
    }
}

fn extract_reply_reference(value: &serde_json::Value) -> Option<ReplyReference> {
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
        edit: None,
        tombstone: None,
        reply: None,
    }
}

pub(crate) fn ui_message_from_row(row: catbird_mls::storage::MessageRow) -> Message {
    let val = match parse_chat_payload(&row.plaintext_json) {
        ParsedChatPayload::Control(control) => {
            // Reactions, receipts, settings changes, edits, tombstones: never a bubble. The Svelte
            // side folds mutations onto their target and hides the row (`foldReactionRows`).
            return Message {
                content: control.content,
                message_type: control.message_type.to_string(),
                reaction: control.reaction,
                edit: control.edit,
                tombstone: control.tombstone,
                ..ui_message_shell(row)
            };
        }
        ParsedChatPayload::PlainText => {
            let content = row.plaintext_json.clone();
            return Message {
                content,
                message_type: "text".to_string(),
                ..ui_message_shell(row)
            };
        }
        ParsedChatPayload::ContentJson(val) => val,
    };

    let mut image: Option<ImageAttachment> = None;
    let mut audio: Option<AudioAttachment> = None;
    let mut display_embed: Option<serde_json::Value> = None;
    let mut message_type = "text".to_string();
    let content: String;

    if let Ok(payload) = MLSMessagePayload::deserialize(&val) {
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
        let (mt, txt) = fallback_text_and_type_from_value(&val, &row.plaintext_json);
        message_type = mt;
        content = txt;
    }

    let reply = extract_reply_reference(&val);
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
        edit: None,
        tombstone: None,
        reply,
    }
}

#[tauri::command]
pub async fn send_message(
    state: State<'_, AppState>,
    conversation_id: String,
    content: String,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!(" send_message invoked");

    let encoded_content = encode_user_text_payload_json(&content);
    let row = with_mls(&state, move |mgr| {
        mgr.send_message(&did, &conversation_id, &encoded_content)
            .map_err(|e| {
                log_catmos!(" send_message error: {}", e);
                actionable_error(e)
            })
    })
    .await?;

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendImageMeta {
    conversation_id: String,
    #[serde(default)]
    content: String,
    content_type: String,
    width: u32,
    height: u32,
    #[serde(default)]
    alt_text: Option<String>,
    #[serde(default)]
    reply: Option<ReplyReference>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendVoiceMeta {
    conversation_id: String,
    duration_ms: u64,
    #[serde(default)]
    waveform: Vec<f32>,
    #[serde(default)]
    content_type: Option<String>,
    #[serde(default)]
    transcript: Option<String>,
}

fn decode_ipc_meta_header<T: serde::de::DeserializeOwned>(
    request: &tauri::ipc::Request<'_>,
) -> Result<T, String> {
    let raw = request
        .headers()
        .get("x-catmos-meta")
        .ok_or_else(|| "Missing attachment metadata header".to_string())?
        .to_str()
        .map_err(|e| format!("Invalid attachment metadata header encoding: {e}"))?;
    let json_bytes = B64
        .decode(raw.trim())
        .map_err(|e| format!("Invalid attachment metadata base64: {e}"))?;
    serde_json::from_slice(&json_bytes)
        .map_err(|e| format!("Invalid attachment metadata JSON: {e}"))
}

fn extract_raw_ipc_body(request: &tauri::ipc::Request<'_>) -> Result<Vec<u8>, String> {
    match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => Ok(bytes.clone()),
        tauri::ipc::InvokeBody::Json(_) => Err("Expected raw binary IPC payload".to_string()),
    }
}

#[tauri::command]
pub async fn send_image(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    let meta: SendImageMeta = decode_ipc_meta_header(&request)?;
    let data = extract_raw_ipc_body(&request)?;
    if !meta.content_type.starts_with("image/") {
        return Err(format!(
            "Unsupported image content type: {}",
            meta.content_type
        ));
    }
    if data.len() > 10 * 1024 * 1024 {
        return Err("Image too large (max 10MB)".to_string());
    }
    log_catmos!(" send_image (Space attachment): bytes={}", data.len());

    let reply_value = meta.reply.and_then(|r| serde_json::to_value(r).ok());
    let convo_id = meta.conversation_id;
    let content = meta.content;
    let content_type = meta.content_type;
    let width = meta.width;
    let height = meta.height;
    let alt_text = meta.alt_text;
    let row = with_mls_actionable(&state, move |mgr| {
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
    .await?;

    Ok(ui_message_from_row(row))
}

#[tauri::command]
pub async fn send_voice(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    let meta: SendVoiceMeta = decode_ipc_meta_header(&request)?;
    let audio_data = extract_raw_ipc_body(&request)?;
    let _ = meta.transcript;
    if audio_data.is_empty() {
        return Err("Voice recording is empty".to_string());
    }
    if audio_data.len() > 15 * 1024 * 1024 {
        return Err("Voice message too large (max 15MB)".to_string());
    }
    let bounded_waveform = normalize_waveform(&meta.waveform, MAX_WAVEFORM_SEND_SAMPLES);
    let mime = meta
        .content_type
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "audio/mp4".to_string());
    let duration_ms = meta.duration_ms;
    log_catmos!(
        " send_voice (Space attachment): bytes={} duration_ms={}",
        audio_data.len(),
        duration_ms
    );

    let convo_id = meta.conversation_id;
    let row = with_mls_actionable(&state, move |mgr| {
        mgr.send_voice_message(
            &did,
            &convo_id,
            audio_data,
            duration_ms,
            bounded_waveform,
            mime,
        )
    })
    .await?;

    Ok(ui_message_from_row(row))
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
) -> Result<tauri::ipc::Response, String> {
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
    let plaintext = with_mls_actionable(&state, move |mgr| {
        mgr.download_conversation_attachment(
            &did,
            &blob_id,
            &key_bytes,
            &iv_bytes,
            &sha256,
            declared_size,
        )
    })
    .await?;

    Ok(tauri::ipc::Response::new(plaintext))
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
    let rows = with_mls(&state, move |mgr| {
        let listed = mgr.list_messages(&did, &conversation_id, before_seq, 50)?;
        if before_seq.is_none() && mark_read.unwrap_or(true) {
            if let Some(max_seq) = listed.iter().map(|r| r.seq).max().filter(|s| *s > 0) {
                let _ = mgr.advance_read_state(&did, &conversation_id, max_seq as u64);
            }
        }
        Ok(listed)
    })
    .await?;

    let mut messages: Vec<Message> = rows.into_iter().map(ui_message_from_row).collect();
    messages.sort_by_key(|m| m.sequence_number);
    Ok(messages)
}

#[tauri::command]
pub async fn fetch_new_messages(
    state: State<'_, AppState>,
    conversation_id: String,
    sync: Option<bool>,
) -> Result<Vec<Message>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let did_for_read = did.clone();
    let rows = with_mls(&state, move |mgr| {
        let listed = mgr.list_messages(&did_for_read, &conversation_id, None, 50)?;
        if let Some(max_seq) = listed.iter().map(|r| r.seq).max().filter(|s| *s > 0) {
            let _ = mgr.advance_read_state(&did_for_read, &conversation_id, max_seq as u64);
        }
        Ok(listed)
    })
    .await?;

    if sync.unwrap_or(true) {
        trigger_background_sync(state.mls_manager.clone(), did);
    }

    let mut messages: Vec<Message> = rows.into_iter().map(ui_message_from_row).collect();
    messages.sort_by_key(|m| m.sequence_number);
    Ok(messages)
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
    with_mls_actionable(&state, move |mgr| {
        mgr.send_message(&did, &conversation_id, &payload_json)
            .map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn edit_message(
    state: State<'_, AppState>,
    conversation_id: String,
    target_message_id: String,
    replacement_text: String,
    target_seq: Option<u64>,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Err(actionable_error(
            "Enable encrypted chat before editing messages",
        ));
    }
    with_mls_actionable(&state, move |mgr| {
        let (resolved_target_id, resolved_seq) =
            mgr.resolve_mutation_target(&did, &conversation_id, &target_message_id, target_seq)?;
        let payload_json = canonical_edit_payload_json(
            &resolved_target_id,
            Some(resolved_seq),
            &replacement_text,
        )?;
        mgr.send_message(&did, &conversation_id, &payload_json)
            .map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn delete_message_for_everyone(
    state: State<'_, AppState>,
    conversation_id: String,
    target_message_id: String,
    target_seq: Option<u64>,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Err(actionable_error(
            "Enable encrypted chat before deleting messages",
        ));
    }
    with_mls_actionable(&state, move |mgr| {
        let (resolved_target_id, resolved_seq) =
            mgr.resolve_mutation_target(&did, &conversation_id, &target_message_id, target_seq)?;
        let payload_json =
            canonical_tombstone_payload_json(&resolved_target_id, Some(resolved_seq))?;
        mgr.send_message(&did, &conversation_id, &payload_json)
            .map(|_| ())
    })
    .await
}

#[tauri::command]
pub async fn delete_message_locally(
    state: State<'_, AppState>,
    conversation_id: String,
    message_id: String,
) -> Result<(), String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Err(actionable_error(
            "Enable encrypted chat before removing local messages",
        ));
    }
    with_mls_actionable(&state, move |mgr| {
        mgr.delete_local_message(&did, &conversation_id, &message_id)
    })
    .await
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
    with_mls_actionable(&state, move |mgr| {
        mgr.send_typing(&did, &conversation_id, is_typing)
    })
    .await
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
        with_mls_actionable(&state, move |mgr| {
            mgr.acknowledge_entries_up_to(&did, &conversation_id, seq)?;
            if seq > 0 {
                let _ = mgr.advance_read_state(&did, &conversation_id, seq as u64);
            }
            Ok(())
        })
        .await?;
    }
    Ok(())
}

/// Fast pre-filter for desktop search that skips JSON parsing on ordinary
/// non-matching rows. Payloads whose display text may be synthesized or
/// unescaped from raw JSON (system/boundary rows, audio embeds with default
/// `"Voice message"` text, reactions, admin settings, or JSON escape sequences)
/// are never skipped.
fn raw_payload_may_match(raw: &str, lower_query: &str) -> bool {
    if raw.contains("system")
        || raw.contains("history_boundary")
        || raw.contains("audio")
        || raw.contains("reaction")
        || raw.contains("adminRoster")
        || raw.contains("adminAction")
        || raw.contains('\\')
    {
        return true;
    }
    if raw.is_ascii() && lower_query.is_ascii() {
        let needle = lower_query.as_bytes();
        if needle.is_empty() {
            return true;
        }
        return raw
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle));
    }
    raw.to_lowercase().contains(lower_query)
}

fn search_conversations_with<FMsgs, FName>(
    convos: Vec<catbird_mls::storage::ConversationRow>,
    lower_query: &str,
    search_generation: &AtomicU64,
    expected_generation: u64,
    mut load_messages: FMsgs,
    mut resolve_name: FName,
) -> Vec<SearchHit>
where
    FMsgs: FnMut(&str) -> Result<Vec<catbird_mls::storage::MessageRow>, String>,
    FName: FnMut(
        &catbird_mls::storage::ConversationRow,
        &[catbird_mls::storage::MessageRow],
    ) -> String,
{
    let mut hits = Vec::new();
    for row in convos {
        if search_generation.load(Ordering::Acquire) != expected_generation {
            return Vec::new();
        }
        let Ok(msgs) = load_messages(&row.conversation_id) else {
            continue;
        };
        let mut convo_name: Option<String> = None;
        for msg in &msgs {
            if !raw_payload_may_match(&msg.plaintext_json, lower_query) {
                continue;
            }
            let (_mt, content) = extract_message_text_and_type(&msg.plaintext_json);
            if content.to_lowercase().contains(lower_query) {
                let name = convo_name
                    .get_or_insert_with(|| resolve_name(&row, &msgs))
                    .clone();
                hits.push(SearchHit {
                    message_id: msg.message_id.clone(),
                    conversation_id: msg.conversation_id.clone(),
                    conversation_name: name,
                    sender_did: msg.sender_did.clone(),
                    content,
                    timestamp: rfc3339_from_ms(msg.created_at_ms),
                });
            }
        }
    }
    if search_generation.load(Ordering::Acquire) != expected_generation {
        return Vec::new();
    }
    hits.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    hits.truncate(100);
    hits
}

#[tauri::command]
pub async fn search_messages(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<SearchHit>, String> {
    let my_generation = state
        .search_generation
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1);
    if query.trim().is_empty() {
        return Ok(vec![]);
    }

    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }

    let search_generation = Arc::clone(&state.search_generation);
    let lower_query = query.to_lowercase();
    with_mls(&state, move |mgr| {
        if search_generation.load(Ordering::Acquire) != my_generation {
            return Ok(vec![]);
        }
        let convos = mgr.list_conversations_lean(&did, 200)?;
        let hits = search_conversations_with(
            convos,
            &lower_query,
            &search_generation,
            my_generation,
            |convo_id| mgr.list_messages(&did, convo_id, None, 500),
            |row, msgs| mgr.resolve_conversation_name(&did, row, msgs),
        );
        Ok(hits)
    })
    .await
}

#[cfg(test)]
mod tests {
    use catbird_mls::payload_types::{
        MLSAudioEmbed, MLSEmbedData, MLSImageEmbed, MLSMessagePayload,
    };
    use catbird_mls::storage::MessageRow;

    use super::{
        normalize_waveform, ui_message_from_row, MAX_WAVEFORM_READ_SAMPLES,
        MAX_WAVEFORM_SEND_SAMPLES,
    };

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
        let read_bounded = normalize_waveform(&oversized, MAX_WAVEFORM_READ_SAMPLES);
        assert_eq!(read_bounded.len(), MAX_WAVEFORM_READ_SAMPLES);
        assert!(read_bounded
            .iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(v)));

        let send_bounded = normalize_waveform(&oversized, MAX_WAVEFORM_SEND_SAMPLES);
        assert_eq!(send_bounded.len(), MAX_WAVEFORM_SEND_SAMPLES);
    }
}

#[cfg(test)]
mod search_and_single_pass_tests {
    use super::{
        extract_message_text_and_type, raw_payload_may_match, search_conversations_with,
        ui_message_from_row,
    };
    use catbird_mls::payload_types::{MLSAudioEmbed, MLSEmbedData, MLSMessagePayload};
    use catbird_mls::storage::{ConversationRow, MessageRow};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn make_convo(id: &str, title: Option<&str>) -> ConversationRow {
        ConversationRow {
            conversation_id: id.to_string(),
            group_id: vec![1, 2, 3, 4],
            generation: 0,
            epoch: 1,
            last_seq: 10,
            sequencer_did: "did:web:chat.catbird.blue".to_string(),
            space_uri: None,
            title: title.map(str::to_string),
            unread_count: 0,
            updated_at_ms: 1_763_120_000_000,
        }
    }

    fn make_msg(convo_id: &str, msg_id: &str, payload: String, created_at_ms: i64) -> MessageRow {
        MessageRow {
            message_id: msg_id.to_string(),
            conversation_id: convo_id.to_string(),
            group_id: vec![1, 2, 3, 4],
            seq: 1,
            epoch: 1,
            sender_did: "did:plc:bob".to_string(),
            sender_device_id: "00000000-0000-4000-8000-000000000002".to_string(),
            plaintext_json: payload,
            created_at_ms,
            is_own: false,
        }
    }

    #[test]
    fn single_pass_handles_boundary_fallback_voice_plain_and_malformed_payloads() {
        for boundary in [
            "history_boundary.new_member",
            "history_boundary.device_rejoined",
        ] {
            let raw = format!(r#"{{"version":1,"messageType":"system","text":"{boundary}"}}"#);
            assert_eq!(
                extract_message_text_and_type(&raw),
                ("text".to_string(), boundary.to_string())
            );
            let msg = ui_message_from_row(make_msg("c1", "m1", raw, 1_763_120_000_000));
            assert_eq!(msg.message_type, "text");
            assert_eq!(msg.content, boundary);
        }

        // Legacy fallback JSON object missing `version` and using `type` + `content`.
        let fallback_raw = r#"{"type":"text","content":"legacy hello"}"#;
        assert_eq!(
            extract_message_text_and_type(fallback_raw),
            ("text".to_string(), "legacy hello".to_string())
        );
        let fallback_msg = ui_message_from_row(make_msg(
            "c1",
            "m2",
            fallback_raw.to_string(),
            1_763_120_000_000,
        ));
        assert_eq!(fallback_msg.message_type, "text");
        assert_eq!(fallback_msg.content, "legacy hello");

        // Plain non-JSON text and malformed JSON preserve raw text.
        for raw in ["plain text message", r#"{"broken": "#] {
            assert_eq!(
                extract_message_text_and_type(raw),
                ("text".to_string(), raw.to_string())
            );
            let msg = ui_message_from_row(make_msg("c1", "m3", raw.to_string(), 1_763_120_000_000));
            assert_eq!(msg.message_type, "text");
            assert_eq!(msg.content, raw);
        }

        // Voice embed with `text: None` defaults to "Voice message" in preview/search.
        let aud_embed = MLSEmbedData::audio(MLSAudioEmbed {
            blob_id: "blob-1".to_string(),
            key: vec![0x11; 32],
            iv: vec![0x22; 12],
            sha256: "aa".repeat(32),
            content_type: "audio/webm;codecs=opus".to_string(),
            size: 1024,
            duration_ms: 2000,
            waveform: vec![0.2, 0.8],
            transcript: None,
        })
        .unwrap();
        let voice_payload = MLSMessagePayload {
            version: 1,
            message_type: catbird_mls::payload_types::MLSMessageType::Text,
            text: None,
            embed: Some(aud_embed),
            reply_to: None,
            reaction: None,
            delivery_ack: None,
            recovery_request: None,
        };
        let voice_json = serde_json::to_string(&voice_payload).unwrap();
        assert_eq!(
            extract_message_text_and_type(&voice_json),
            ("voice".to_string(), "Voice message".to_string())
        );
        assert!(raw_payload_may_match(&voice_json, "voice message"));
    }

    #[test]
    fn search_resolves_conversation_names_lazily_and_matches_edge_cases() {
        let aud_embed = MLSEmbedData::audio(MLSAudioEmbed {
            blob_id: "blob-2".to_string(),
            key: vec![0x11; 32],
            iv: vec![0x22; 12],
            sha256: "bb".repeat(32),
            content_type: "audio/webm;codecs=opus".to_string(),
            size: 512,
            duration_ms: 1500,
            waveform: vec![0.5],
            transcript: None,
        })
        .unwrap();
        let voice_json = serde_json::to_string(&MLSMessagePayload {
            version: 1,
            message_type: catbird_mls::payload_types::MLSMessageType::Text,
            text: None,
            embed: Some(aud_embed),
            reply_to: None,
            reaction: None,
            delivery_ack: None,
            recovery_request: None,
        })
        .unwrap();

        let convos = vec![
            make_convo("convo-no-hit", Some("Quiet")),
            make_convo("convo-multi-hit", Some("Active")),
        ];
        let mut by_convo: HashMap<&str, Vec<MessageRow>> = HashMap::new();
        by_convo.insert(
            "convo-no-hit",
            vec![make_msg(
                "convo-no-hit",
                "m0",
                r#"{"version":1,"messageType":"text","text":"completely unrelated"}"#.to_string(),
                1_763_120_000_000,
            )],
        );
        by_convo.insert(
            "convo-multi-hit",
            vec![
                make_msg("convo-multi-hit", "m1", voice_json, 1_763_120_001_000),
                make_msg(
                    "convo-multi-hit",
                    "m2",
                    r#"{"version":1,"messageType":"text","text":"Leave a Voice Message later"}"#
                        .to_string(),
                    1_763_120_002_000,
                ),
            ],
        );

        let gen = AtomicU64::new(1);
        let mut resolved_ids = Vec::new();
        let hits = search_conversations_with(
            convos,
            "voice message",
            &gen,
            1,
            |cid| Ok(by_convo.get(cid).cloned().unwrap_or_default()),
            |row, _msgs| {
                resolved_ids.push(row.conversation_id.clone());
                row.title
                    .clone()
                    .unwrap_or_else(|| row.conversation_id.clone())
            },
        );

        assert_eq!(resolved_ids, vec!["convo-multi-hit".to_string()]);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].message_id, "m2");
        assert_eq!(hits[1].message_id, "m1");
        assert_eq!(hits[0].conversation_name, "Active");
        assert_eq!(hits[1].conversation_name, "Active");
    }

    #[test]
    fn search_aborts_early_when_generation_advances() {
        let convos = vec![
            make_convo("convo-1", Some("First")),
            make_convo("convo-2", Some("Second")),
            make_convo("convo-3", Some("Third")),
        ];
        let gen = AtomicU64::new(5);
        let mut loaded_convos = Vec::new();
        let mut resolved_names = 0usize;

        let hits = search_conversations_with(
            convos,
            "needle",
            &gen,
            5,
            |cid| {
                loaded_convos.push(cid.to_string());
                if cid == "convo-1" {
                    // Simulate a newer search superseding this scan while scanning convo-1.
                    gen.fetch_add(1, Ordering::SeqCst);
                }
                Ok(vec![make_msg(
                    cid,
                    "m1",
                    r#"{"version":1,"messageType":"text","text":"needle in haystack"}"#.to_string(),
                    1_763_120_000_000,
                )])
            },
            |row, _msgs| {
                resolved_names += 1;
                row.conversation_id.clone()
            },
        );

        assert!(hits.is_empty(), "superseded scan must return empty hits");
        assert_eq!(
            loaded_convos,
            vec!["convo-1".to_string()],
            "must not load remaining conversations once generation advances"
        );
        assert_eq!(resolved_names, 1);
    }

    #[test]
    fn search_matches_system_status_boundary_and_escaped_json() {
        let convos = vec![make_convo("c1", Some("Room"))];
        let msgs = vec![
            make_msg(
                "c1",
                "m-backup",
                r#"{"version":1,"messageType":"system","historyBackupChange":false,"backupPolicy":1,"noBackup":true}"#
                    .to_string(),
                1_763_120_001_000,
            ),
            make_msg(
                "c1",
                "m-boundary",
                r#"{"version":1,"messageType":"system","text":"history_boundary.device_rejoined"}"#
                    .to_string(),
                1_763_120_002_000,
            ),
            make_msg(
                "c1",
                "m-escaped",
                r#"{"version":1,"messageType":"text","text":"caf\u00e9"}"#.to_string(),
                1_763_120_003_000,
            ),
        ];

        let gen = AtomicU64::new(1);
        let backup_hits = search_conversations_with(
            convos.clone(),
            "backup turned off",
            &gen,
            1,
            |_| Ok(msgs.clone()),
            |row, _| row.title.clone().unwrap(),
        );
        assert_eq!(backup_hits.len(), 1);
        assert_eq!(backup_hits[0].message_id, "m-backup");

        let boundary_hits = search_conversations_with(
            convos.clone(),
            "device_rejoined",
            &gen,
            1,
            |_| Ok(msgs.clone()),
            |row, _| row.title.clone().unwrap(),
        );
        assert_eq!(boundary_hits.len(), 1);
        assert_eq!(boundary_hits[0].message_id, "m-boundary");

        let escaped_hits = search_conversations_with(
            convos,
            "café",
            &gen,
            1,
            |_| Ok(msgs.clone()),
            |row, _| row.title.clone().unwrap(),
        );
        assert_eq!(escaped_hits.len(), 1);
        assert_eq!(escaped_hits[0].message_id, "m-escaped");
        assert_eq!(escaped_hits[0].content, "café");
    }
}
