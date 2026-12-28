use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use catbird_mls::payload_types::MLSMessagePayload;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::chat_payload::{classify_control_payload, ReactionRef};
use crate::commands::blocking::{with_mls, with_mls_actionable};
use crate::commands::{log_catmos, require_authenticated_did, rfc3339_from_ms};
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

pub(crate) fn extract_message_text_and_type(plaintext_json: &str) -> (String, String) {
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

#[tauri::command]
pub async fn send_message(
    state: State<'_, AppState>,
    conversation_id: String,
    content: String,
) -> Result<Message, String> {
    let did = require_authenticated_did(&state)?;
    log_catmos!(" send_message invoked");

    let row = with_mls(&state, move |mgr| {
        mgr.send_message(&did, &conversation_id, &content)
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
    let row = with_mls_actionable(&state, move |mgr| {
        mgr.send_image_message(
            &did,
            &conversation_id,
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

    let row = with_mls_actionable(&state, move |mgr| {
        mgr.send_voice_message(
            &did,
            &conversation_id,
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
    with_mls_actionable(&state, move |mgr| {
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
) -> Result<Vec<Message>, String> {
    let did = require_authenticated_did(&state)?;
    if !state.mls_manager.is_opted_in(&did) {
        return Ok(vec![]);
    }
    let rows = with_mls(&state, move |mgr| {
        if let Err(e) = mgr.sync(&did) {
            log_catmos!(" unified sync warning in fetch_new_messages: {}", e);
        }
        let listed = mgr.list_messages(&did, &conversation_id, None, 50)?;
        if let Some(max_seq) = listed.iter().map(|r| r.seq).max().filter(|s| *s > 0) {
            let _ = mgr.advance_read_state(&did, &conversation_id, max_seq as u64);
        }
        Ok(listed)
    })
    .await?;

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

    let lower_query = query.to_lowercase();
    with_mls(&state, move |mgr| {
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
