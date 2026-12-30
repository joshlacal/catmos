//! Decrypted chat payloads that are not ordinary messages: reactions, group settings changes,
//! receipts, typing frames and unknown types.
//!
//! Rust twin of `src/lib/chat-payload.ts` (joshlacal/catmos#33). The desktop backend projects
//! these rows the same way the web worker does, so the shared Svelte code folds reactions onto
//! their target message (`foldReactionRows`), hides control rows and previews them in plain
//! language. Raw JSON never reaches the screen.

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use catbird_mls::client::chat_wire;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const MAX_EDIT_REPLACEMENT_BYTES: usize = 16_384;
pub const MAX_SAFE_TARGET_SEQ: u64 = 9_007_199_254_740_991;

/// A reaction add/remove aimed at another message. Serialized as the TS `Message.reaction`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionRef {
    pub message_id: String,
    pub emoji: String,
    /// `"add"` or `"remove"`.
    pub action: String,
}

/// An edit aimed at another message. Serialized as the TS `Message.edit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditRef {
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_seq: Option<u64>,
    pub replacement_text: String,
}

/// A tombstone ("delete for everyone") aimed at another message. Serialized as the TS `Message.tombstone`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TombstoneRef {
    pub message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_seq: Option<u64>,
}

/// How a control payload shows up: its UI message type, the one line a person reads (empty when
/// there is nothing to say) and, for reactions/edits/tombstones, the mutation to fold onto its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlDisplay {
    pub message_type: &'static str,
    pub content: String,
    pub reaction: Option<ReactionRef>,
    pub edit: Option<EditRef>,
    pub tombstone: Option<TombstoneRef>,
}

pub const GROUP_SETTINGS_PREVIEW: &str = "Group settings updated";

/// Fixed wording for the few system rows that are a status rather than something a person wrote:
/// a history backup change and the engine's stand-ins for a missing message. The conditions match
/// the ones the engine applies before it acts on a backup change. Everything else typed as a
/// system message is its sender's own text.
fn system_status_line(payload: &Map<String, Value>) -> Option<&'static str> {
    let flag = |key: &str| payload.get(key).and_then(Value::as_bool);
    if payload.get("backupPolicy").and_then(Value::as_i64) == Some(1)
        && flag("noBackup") == Some(true)
    {
        if let Some(enabled) = flag("historyBackupChange") {
            return Some(if enabled {
                "History backup turned on"
            } else {
                "History backup turned off"
            });
        }
    }
    match payload.get("text").and_then(Value::as_str)? {
        chat_wire::UNDECRYPTABLE_MESSAGE_NOTICE => {
            Some("This message couldn't be decrypted on this device")
        }
        chat_wire::UNAVAILABLE_MESSAGE_NOTICE => Some("This message is no longer available"),
        _ => None,
    }
}

pub fn reacted_preview(emoji: &str) -> String {
    format!("Reacted {emoji} to a message")
}

const MESSAGE_TYPES: [&str; 5] = ["text", "image", "voice", "system", "event"];

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn parse_reaction(payload: &Map<String, Value>) -> Option<ReactionRef> {
    let reaction = payload.get("reaction")?.as_object()?;
    let message_id = non_empty_str(
        reaction
            .get("messageId")
            .or_else(|| reaction.get("message_id")),
    )?;
    let emoji = non_empty_str(reaction.get("emoji"))?;
    let action = reaction
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("add");
    Some(ReactionRef {
        message_id: message_id.to_lowercase(),
        emoji: emoji.to_string(),
        action: if action.eq_ignore_ascii_case("remove") {
            "remove".to_string()
        } else {
            "add".to_string()
        },
    })
}

fn is_valid_safe_seq(seq: u64) -> bool {
    (1..=MAX_SAFE_TARGET_SEQ).contains(&seq)
}

fn parse_positive_seq(value: Option<&Value>) -> Option<u64> {
    value
        .and_then(Value::as_u64)
        .filter(|&s| is_valid_safe_seq(s))
}

pub fn parse_target_message_uuid(target_message_id: &str) -> Result<Uuid, String> {
    let trimmed = target_message_id.trim();
    if trimmed.is_empty() {
        return Err("targetMessageId must not be empty".to_string());
    }
    Uuid::parse_str(trimmed).map_err(|_| {
        format!("targetMessageId must be a valid UUID (16 identifier bytes): {trimmed}")
    })
}

pub fn validate_target_seq(target_seq: Option<u64>) -> Result<u64, String> {
    let seq = target_seq
        .ok_or_else(|| format!("targetSeq is required (expected 1..={MAX_SAFE_TARGET_SEQ})"))?;
    if seq == 0 || seq > MAX_SAFE_TARGET_SEQ {
        return Err(format!(
            "targetSeq {seq} is out of range (expected 1..={MAX_SAFE_TARGET_SEQ})"
        ));
    }
    Ok(seq)
}

pub fn decode_identifier_bytes(value: &Value) -> Result<String, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "expected ATProto $bytes object for #identifierBytes".to_string())?;
    if obj.len() != 1 {
        return Err("$bytes object must contain only the $bytes key".to_string());
    }
    let encoded = obj
        .get("$bytes")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing string $bytes field for #identifierBytes".to_string())?;
    let bytes = STANDARD
        .decode(encoded)
        .or_else(|_| STANDARD_NO_PAD.decode(encoded))
        .or_else(|_| URL_SAFE.decode(encoded))
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .map_err(|_| "invalid base64 in $bytes".to_string())?;
    let raw: [u8; 16] = bytes
        .try_into()
        .map_err(|v: Vec<u8>| format!("expected 16 identifier bytes, got {}", v.len()))?;
    Ok(Uuid::from_bytes(raw).hyphenated().to_string())
}

pub fn is_original_message_body(plaintext_json: &str) -> bool {
    let trimmed = plaintext_json.trim();
    if trimmed.is_empty() {
        return false;
    }
    if !trimmed.starts_with('{') {
        return true;
    }
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
        return true;
    };
    let message_type = obj
        .get("messageType")
        .or_else(|| obj.get("type"))
        .and_then(Value::as_str);
    match message_type {
        None => true,
        Some(ty) => MESSAGE_TYPES.contains(&ty),
    }
}

/// Validate a locally loaded target row before constructing an outgoing edit or tombstone frame.
pub fn validate_resolved_mutation_target(
    conversation_id: &str,
    canonical_target_id: &str,
    caller_target_seq: Option<u64>,
    row: Option<(&str, &str, i64)>,
) -> Result<u64, String> {
    if let Some(seq) = caller_target_seq {
        validate_target_seq(Some(seq))?;
    }
    let (row_conversation_id, row_plaintext_json, row_seq) = row.ok_or_else(|| {
        format!("unavailable target: message {canonical_target_id} not found locally")
    })?;
    let trimmed_cid = conversation_id.trim();
    if !row_conversation_id.eq_ignore_ascii_case(trimmed_cid) {
        return Err("unavailable target: message belongs to a different conversation".to_string());
    }
    if !is_original_message_body(row_plaintext_json) {
        return Err("unavailable target: row is not an original message body".to_string());
    }
    let resolved_seq = validate_target_seq(u64::try_from(row_seq).ok())
        .map_err(|e| format!("unavailable target: original message has invalid seq: {e}"))?;
    if let Some(caller_seq) = caller_target_seq {
        if caller_seq != resolved_seq {
            return Err(format!(
                "unavailable target: targetSeq {caller_seq} does not match original message seq {resolved_seq}"
            ));
        }
    }
    Ok(resolved_seq)
}

fn parse_target_id_value(value: Option<&Value>) -> Option<String> {
    let val = value?;
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_lowercase());
        }
        return None;
    }
    decode_identifier_bytes(val).ok()
}

fn parse_target_ref(obj: &Map<String, Value>) -> Option<(String, Option<u64>)> {
    if let Some(target) = obj.get("target").and_then(Value::as_object) {
        if let Some(mid) = parse_target_id_value(
            target
                .get("targetMessageId")
                .or_else(|| target.get("target_message_id"))
                .or_else(|| target.get("messageId"))
                .or_else(|| target.get("message_id")),
        ) {
            let seq = parse_positive_seq(
                target
                    .get("targetSeq")
                    .or_else(|| target.get("target_seq"))
                    .or_else(|| target.get("seq")),
            );
            return Some((mid, seq));
        }
    }
    let mid = parse_target_id_value(
        obj.get("targetMessageId")
            .or_else(|| obj.get("target_message_id"))
            .or_else(|| obj.get("messageId"))
            .or_else(|| obj.get("message_id")),
    )?;
    let seq = parse_positive_seq(obj.get("targetSeq").or_else(|| obj.get("target_seq")));
    Some((mid, seq))
}

fn parse_edit(payload: &Map<String, Value>) -> Option<EditRef> {
    let edit = payload.get("edit")?.as_object()?;
    let (message_id, target_seq) = parse_target_ref(edit)?;
    let replacement = edit
        .get("replacementText")
        .or_else(|| edit.get("replacement_text"))
        .or_else(|| edit.get("text"))
        .and_then(Value::as_str)?;
    if replacement.trim().is_empty() || replacement.len() > MAX_EDIT_REPLACEMENT_BYTES {
        return None;
    }
    Some(EditRef {
        message_id,
        target_seq,
        replacement_text: replacement.to_string(),
    })
}

fn parse_tombstone(payload: &Map<String, Value>) -> Option<TombstoneRef> {
    let tombstone = payload
        .get("tombstone")
        .or_else(|| payload.get("delete"))?
        .as_object()?;
    let (message_id, target_seq) = parse_target_ref(tombstone)?;
    Some(TombstoneRef {
        message_id,
        target_seq,
    })
}

fn build_message_target(target_message_id: &str, target_seq: Option<u64>) -> Result<Value, String> {
    let uuid = parse_target_message_uuid(target_message_id)?;
    let seq = validate_target_seq(target_seq)?;
    Ok(json!({
        "targetSeq": seq,
        "targetMessageId": { "$bytes": STANDARD.encode(uuid.as_bytes()) },
    }))
}

/// Build a canonical `blue.catbird.chat.defs#editFrameBody`-backed payload JSON string.
pub fn canonical_edit_payload_json(
    target_message_id: &str,
    target_seq: Option<u64>,
    replacement_text: &str,
) -> Result<String, String> {
    let target = build_message_target(target_message_id, target_seq)?;
    if replacement_text.trim().is_empty() {
        return Err("replacementText must not be empty".to_string());
    }
    if replacement_text.len() > MAX_EDIT_REPLACEMENT_BYTES {
        return Err(format!(
            "replacementText exceeds maximum length of {MAX_EDIT_REPLACEMENT_BYTES} bytes"
        ));
    }
    let payload = json!({
        "version": 1,
        "messageType": "edit",
        "edit": {
            "$type": "blue.catbird.chat.defs#editFrameBody",
            "target": target,
            "replacementText": replacement_text,
        }
    });
    serde_json::to_string(&payload).map_err(|e| format!("serialize edit payload: {e}"))
}

/// Explicitly mark user-authored text as a `messageType: "text"` payload before native
/// submission so pasted JSON examples describing edits or tombstones are never misinterpreted as
/// control frames by `canonical_labyrinth_frame_for_text`.
///
/// Only an explicit Composer reply envelope (`{"text": string, "reply": ReplyReference}` with no
/// other keys) preserves its top-level `reply` object alongside `messageType: "text"`.
pub fn encode_user_text_payload_json(content: &str) -> String {
    let trimmed = content.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
            if obj.len() == 2 && obj.contains_key("text") && obj.contains_key("reply") {
                if let (Some(text), Some(reply)) = (
                    obj.get("text").and_then(Value::as_str),
                    obj.get("reply").and_then(Value::as_object),
                ) {
                    let valid_reply = non_empty_str(reply.get("messageId")).is_some()
                        && non_empty_str(reply.get("senderDid")).is_some();
                    if valid_reply {
                        let payload = json!({
                            "version": 1,
                            "messageType": "text",
                            "text": text,
                            "reply": Value::Object(reply.clone()),
                        });
                        if let Ok(encoded) = serde_json::to_string(&payload) {
                            return encoded;
                        }
                    }
                }
            }
        }
    }
    json!({
        "version": 1,
        "messageType": "text",
        "text": content,
    })
    .to_string()
}

/// Build a canonical `blue.catbird.chat.defs#tombstoneFrameBody`-backed payload JSON string.
pub fn canonical_tombstone_payload_json(
    target_message_id: &str,
    target_seq: Option<u64>,
) -> Result<String, String> {
    let target = build_message_target(target_message_id, target_seq)?;
    let payload = json!({
        "version": 1,
        "messageType": "tombstone",
        "tombstone": {
            "$type": "blue.catbird.chat.defs#tombstoneFrameBody",
            "target": target,
        }
    });
    serde_json::to_string(&payload).map_err(|e| format!("serialize tombstone payload: {e}"))
}

fn extract_double_wrapped_reaction(payload: &Map<String, Value>) -> Option<ControlDisplay> {
    if payload.get("embed").is_some_and(Value::is_object) {
        return None;
    }
    let raw_text = non_empty_str(payload.get("text"))?;
    if !raw_text.starts_with('{') {
        return None;
    }
    let inner: Value = serde_json::from_str(raw_text).ok()?;
    let inner_obj = inner.as_object()?;
    let inner_type = inner_obj
        .get("messageType")
        .or_else(|| inner_obj.get("type"))
        .and_then(Value::as_str);
    if inner_type != Some("reaction") {
        return None;
    }
    let reaction = parse_reaction(inner_obj)?;
    let content = if reaction.action == "add" {
        reacted_preview(&reaction.emoji)
    } else {
        String::new()
    };
    Some(ControlDisplay {
        message_type: "reaction",
        content,
        reaction: Some(reaction),
        edit: None,
        tombstone: None,
    })
}

/// Result of parsing a decrypted chat payload in a single pass.
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedChatPayload {
    /// Control, reaction, or fixed-wording status event payload.
    Control(ControlDisplay),
    /// Valid JSON object payload representing ordinary content (text, attachment, embed).
    ContentJson(Value),
    /// Non-JSON plain text, non-object JSON, or malformed JSON.
    PlainText,
}

fn classify_control_object(payload: &Map<String, Value>) -> Option<ControlDisplay> {
    let message_type = payload
        .get("messageType")
        .or_else(|| payload.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("text");

    if message_type == "reaction" {
        let reaction = parse_reaction(payload);
        let content = match &reaction {
            Some(r) if r.action == "add" => reacted_preview(&r.emoji),
            _ => String::new(),
        };
        return Some(ControlDisplay {
            message_type: "reaction",
            content,
            reaction,
            edit: None,
            tombstone: None,
        });
    }
    if message_type == "edit" {
        return Some(ControlDisplay {
            message_type: "edit",
            content: String::new(),
            reaction: None,
            edit: parse_edit(payload),
            tombstone: None,
        });
    }
    if message_type == "tombstone" || message_type == "delete" {
        return Some(ControlDisplay {
            message_type: "tombstone",
            content: String::new(),
            reaction: None,
            edit: None,
            tombstone: parse_tombstone(payload),
        });
    }
    if message_type == "text" {
        if let Some(recovered) = extract_double_wrapped_reaction(payload) {
            return Some(recovered);
        }
    }
    if message_type == "adminRoster" || message_type == "adminAction" {
        return Some(ControlDisplay {
            message_type: "event",
            content: GROUP_SETTINGS_PREVIEW.to_string(),
            reaction: None,
            edit: None,
            tombstone: None,
        });
    }
    if message_type == "system" {
        if let Some(line) = system_status_line(payload) {
            return Some(ControlDisplay {
                message_type: "event",
                content: line.to_string(),
                reaction: None,
                edit: None,
                tombstone: None,
            });
        }
    }
    let has_body = non_empty_str(payload.get("text")).is_some()
        || non_empty_str(payload.get("content")).is_some()
        || payload.get("embed").is_some_and(Value::is_object);
    if has_body || MESSAGE_TYPES.contains(&message_type) {
        return None;
    }
    Some(ControlDisplay {
        message_type: "control",
        content: String::new(),
        reaction: None,
        edit: None,
        tombstone: None,
    })
}

/// Parse and classify a decrypted payload in a single JSON pass.
///
/// Ordinary JSON object payloads are returned as `ParsedChatPayload::ContentJson(Value)`
/// so callers can deserialize `MLSMessagePayload` or read fallback fields without
/// re-parsing `plaintext_json`.
pub fn parse_chat_payload(plaintext_json: &str) -> ParsedChatPayload {
    let trimmed = plaintext_json.trim();
    if !trimmed.starts_with('{') {
        return ParsedChatPayload::PlainText;
    }
    let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
        return ParsedChatPayload::PlainText;
    };
    let Some(payload) = value.as_object() else {
        return ParsedChatPayload::PlainText;
    };
    if let Some(control) = classify_control_object(payload) {
        return ParsedChatPayload::Control(control);
    }
    ParsedChatPayload::ContentJson(value)
}

/// Classify a decrypted payload. `None` means ordinary content (text, attachment, embed): the
/// caller keeps its normal projection. Mirrors `classifyPayload` in TS: apart from the fixed event
/// lines, a payload with its own `text`/`content`/`embed` is content whatever its `messageType`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn classify_control_payload(plaintext_json: &str) -> Option<ControlDisplay> {
    match parse_chat_payload(plaintext_json) {
        ParsedChatPayload::Control(control) => Some(control),
        ParsedChatPayload::ContentJson(_) | ParsedChatPayload::PlainText => None,
    }
}

fn bare_account_did(did: &str) -> &str {
    let trimmed = did.trim();
    trimmed.split('#').next().unwrap_or(trimmed).trim()
}

pub(crate) fn matches_mutation_target_parts(
    mutation_seq: u64,
    mutation_sender_did: &str,
    target_seq_actual: u64,
    target_sender_did: &str,
    target_seq_claimed: Option<u64>,
) -> bool {
    let Some(expected_seq) = target_seq_claimed else {
        return false;
    };
    if !is_valid_safe_seq(expected_seq)
        || !is_valid_safe_seq(target_seq_actual)
        || !is_valid_safe_seq(mutation_seq)
    {
        return false;
    }
    if expected_seq != target_seq_actual || target_seq_actual >= mutation_seq {
        return false;
    }
    bare_account_did(mutation_sender_did) == bare_account_did(target_sender_did)
}

/// Resolved message state produced by applying edit, tombstone, and reaction payloads
/// according to `blue.catbird.chat.defs` rules.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedMessage {
    pub id: String,
    pub seq: u64,
    pub sender_did: String,
    pub content: String,
    pub edited: bool,
    pub deleted: bool,
    pub reactions: BTreeMap<String, BTreeSet<String>>,
}

#[cfg_attr(not(test), allow(dead_code))]
fn matches_mutation_target(
    mutation_seq: u64,
    mutation_sender_did: &str,
    target: &ResolvedMessage,
    target_seq: Option<u64>,
) -> bool {
    matches_mutation_target_parts(
        mutation_seq,
        mutation_sender_did,
        target.seq,
        &target.sender_did,
        target_seq,
    )
}

/// Fold raw `(id, seq, sender_did, plaintext_json)` rows into resolved message states, enforcing:
/// - target identifier and original positive safe `targetSeq` matching (`1..=9007199254740991`),
/// - causal ordering where the target strictly predates the mutation (`target.seq < mutation.seq`),
/// - author-only DID verification for edits and tombstones,
/// - greatest-seq-wins ordering for edits,
/// - permanent tombstone dominance over earlier/later edits and reactions regardless of arrival order.
#[cfg_attr(not(test), allow(dead_code))]
pub fn resolve_payload_rows(rows: &[(String, u64, String, String)]) -> Vec<ResolvedMessage> {
    let mut originals: BTreeMap<String, ResolvedMessage> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut edits: Vec<(String, u64, String, EditRef)> = Vec::new();
    let mut tombstones: Vec<(u64, String, TombstoneRef)> = Vec::new();
    let mut reactions: Vec<(String, u64, String, ReactionRef)> = Vec::new();

    for (id, seq, sender_did, plaintext) in rows {
        if let Some(control) = classify_control_payload(plaintext) {
            if let Some(t) = control.tombstone {
                tombstones.push((*seq, sender_did.clone(), t));
            } else if let Some(e) = control.edit {
                edits.push((id.clone(), *seq, sender_did.clone(), e));
            } else if let Some(r) = control.reaction {
                reactions.push((id.clone(), *seq, sender_did.clone(), r));
            }
            continue;
        }
        let key = id.to_ascii_lowercase();
        let text = serde_json::from_str::<Value>(plaintext)
            .ok()
            .and_then(|v| {
                v.get("text")
                    .or_else(|| v.get("content"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| plaintext.clone());
        if !originals.contains_key(&key) {
            order.push(key.clone());
        }
        originals.insert(
            key,
            ResolvedMessage {
                id: id.clone(),
                seq: *seq,
                sender_did: sender_did.clone(),
                content: text,
                edited: false,
                deleted: false,
                reactions: BTreeMap::new(),
            },
        );
    }

    // Pass 1: tombstones dominate permanently (author-only, matching targetSeq, predating target).
    for (seq, sender_did, tombstone) in tombstones {
        if let Some(target) = originals.get_mut(&tombstone.message_id) {
            if matches_mutation_target(seq, &sender_did, target, tombstone.target_seq) {
                target.deleted = true;
                target.edited = false;
                target.content.clear();
                target.reactions.clear();
            }
        }
    }

    // Pass 2: greatest-seq-wins edits for non-tombstoned targets (author-only, matching targetSeq, predating target).
    let mut winning: BTreeMap<String, (u64, String, String)> = BTreeMap::new();
    for (id, seq, sender_did, edit) in edits {
        let Some(target) = originals.get(&edit.message_id) else {
            continue;
        };
        if target.deleted {
            continue;
        }
        if !matches_mutation_target(seq, &sender_did, target, edit.target_seq) {
            continue;
        }
        let replace = match winning.get(&edit.message_id) {
            None => true,
            Some((best_seq, best_id, _)) => seq > *best_seq || (seq == *best_seq && id > *best_id),
        };
        if replace {
            winning.insert(edit.message_id, (seq, id, edit.replacement_text));
        }
    }
    for (key, (_, _, replacement_text)) in winning {
        if let Some(target) = originals.get_mut(&key) {
            if !target.deleted {
                target.content = replacement_text;
                target.edited = true;
            }
        }
    }

    // Pass 3: reactions in seq order, suppressed on tombstoned targets.
    reactions.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    for (_, _, sender_did, reaction) in reactions {
        let Some(target) = originals.get_mut(&reaction.message_id) else {
            continue;
        };
        if target.deleted {
            continue;
        }
        let actor = bare_account_did(&sender_did).to_string();
        if reaction.action == "add" {
            target
                .reactions
                .entry(reaction.emoji)
                .or_default()
                .insert(actor);
        } else if let Some(senders) = target.reactions.get_mut(&reaction.emoji) {
            senders.remove(&actor);
            if senders.is_empty() {
                target.reactions.remove(&reaction.emoji);
            }
        }
    }

    order
        .into_iter()
        .filter_map(|k| originals.remove(&k))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaction_add_previews_and_carries_target() {
        let c = classify_control_payload(
            r#"{"version":1,"messageType":"reaction","reaction":{"action":"add","emoji":"👍","messageId":"ABC-1"}}"#,
        )
        .expect("reaction is control");
        assert_eq!(c.message_type, "reaction");
        assert_eq!(c.content, "Reacted 👍 to a message");
        let r = c.reaction.expect("reaction parsed");
        assert_eq!(r.message_id, "abc-1");
        assert_eq!(r.emoji, "👍");
        assert_eq!(r.action, "add");
    }

    #[test]
    fn reaction_remove_is_silent() {
        let c = classify_control_payload(
            r#"{"messageType":"reaction","reaction":{"action":"remove","emoji":"🔥","message_id":"m1"}}"#,
        )
        .unwrap();
        assert_eq!(c.message_type, "reaction");
        assert_eq!(c.content, "");
        assert_eq!(c.reaction.unwrap().action, "remove");
    }

    #[test]
    fn malformed_reaction_is_hidden_without_target() {
        let c = classify_control_payload(r#"{"messageType":"reaction","reaction":{"emoji":"x"}}"#)
            .unwrap();
        assert_eq!(c.message_type, "reaction");
        assert!(c.reaction.is_none());
        assert_eq!(c.content, "");
    }

    #[test]
    fn group_settings_and_unknown_types() {
        let roster = classify_control_payload(r#"{"messageType":"adminRoster"}"#).unwrap();
        assert_eq!(roster.message_type, "event");
        assert_eq!(roster.content, GROUP_SETTINGS_PREVIEW);
        for raw in [
            r#"{"messageType":"readReceipt","readReceipt":{"messageId":"m"}}"#,
            r#"{"messageType":"typing"}"#,
        ] {
            let c = classify_control_payload(raw).unwrap();
            assert_eq!(c.message_type, "control", "{raw}");
            assert!(c.content.is_empty());
        }
    }

    #[test]
    fn edit_and_tombstone_payloads_classify_with_targets() {
        let shorthand = classify_control_payload(
            r#"{"messageType":"edit","edit":{"messageId":"M-1","text":"fixed"}}"#,
        )
        .unwrap();
        assert_eq!(shorthand.message_type, "edit");
        assert!(shorthand.content.is_empty());
        assert_eq!(
            shorthand.edit,
            Some(EditRef {
                message_id: "m-1".to_string(),
                target_seq: None,
                replacement_text: "fixed".to_string(),
            })
        );

        let target_id = "032abf74-1111-4222-8333-444455556666";
        let canonical_edit =
            canonical_edit_payload_json(target_id, Some(42), "Fixed typo").unwrap();
        let framed_edit = chat_wire::canonical_labyrinth_frame_json(&canonical_edit);
        assert_eq!(framed_edit, canonical_edit);
        let edit_val: Value = serde_json::from_str(&framed_edit).unwrap();
        assert_eq!(
            edit_val,
            json!({
                "version": 1,
                "messageType": "edit",
                "edit": {
                    "$type": "blue.catbird.chat.defs#editFrameBody",
                    "target": {
                        "targetSeq": 42,
                        "targetMessageId": { "$bytes": "Ayq/dBERQiKDM0REVVVmZg==" }
                    },
                    "replacementText": "Fixed typo"
                }
            })
        );

        let parsed_edit = classify_control_payload(&framed_edit).unwrap();
        assert_eq!(parsed_edit.message_type, "edit");
        assert_eq!(
            parsed_edit.edit,
            Some(EditRef {
                message_id: target_id.to_string(),
                target_seq: Some(42),
                replacement_text: "Fixed typo".to_string(),
            })
        );

        let canonical_tombstone = canonical_tombstone_payload_json(target_id, Some(42)).unwrap();
        let framed_tombstone = chat_wire::canonical_labyrinth_frame_json(&canonical_tombstone);
        assert_eq!(framed_tombstone, canonical_tombstone);
        let tomb_val: Value = serde_json::from_str(&framed_tombstone).unwrap();
        assert_eq!(
            tomb_val,
            json!({
                "version": 1,
                "messageType": "tombstone",
                "tombstone": {
                    "$type": "blue.catbird.chat.defs#tombstoneFrameBody",
                    "target": {
                        "targetSeq": 42,
                        "targetMessageId": { "$bytes": "Ayq/dBERQiKDM0REVVVmZg==" }
                    }
                }
            })
        );

        let parsed_tombstone = classify_control_payload(&framed_tombstone).unwrap();
        assert_eq!(parsed_tombstone.message_type, "tombstone");
        assert!(parsed_tombstone.content.is_empty());
        assert_eq!(
            parsed_tombstone.tombstone,
            Some(TombstoneRef {
                message_id: target_id.to_string(),
                target_seq: Some(42),
            })
        );

        // Reject missing, zero, oversized sequences and non-UUID targets.
        assert!(canonical_edit_payload_json(target_id, None, "x").is_err());
        assert!(canonical_edit_payload_json(target_id, Some(0), "x").is_err());
        assert!(
            canonical_edit_payload_json(target_id, Some(MAX_SAFE_TARGET_SEQ + 1), "x").is_err()
        );
        assert!(canonical_edit_payload_json("not-a-uuid", Some(1), "x").is_err());
        assert!(canonical_tombstone_payload_json(target_id, None).is_err());
        assert!(canonical_tombstone_payload_json(target_id, Some(0)).is_err());
        assert!(
            canonical_tombstone_payload_json(target_id, Some(MAX_SAFE_TARGET_SEQ + 1)).is_err()
        );
        assert!(canonical_tombstone_payload_json("not-a-uuid", Some(1)).is_err());
    }

    #[test]
    fn validate_resolved_mutation_target_rejects_unavailable_and_invalid_rows() {
        let cid = "11111111-1111-4111-8111-111111111111";
        let target_id = "032abf74-1111-4222-8333-444455556666";
        let orig_body = r#"{"version":1,"messageType":"text","text":"hello"}"#;

        // Valid original row resolves sequence whether caller omits or matches targetSeq.
        assert_eq!(
            validate_resolved_mutation_target(cid, target_id, None, Some((cid, orig_body, 42))),
            Ok(42)
        );
        assert_eq!(
            validate_resolved_mutation_target(cid, target_id, Some(42), Some((cid, orig_body, 42))),
            Ok(42)
        );

        // Unavailable target row fails even if caller supplied a sequence.
        let missing_err =
            validate_resolved_mutation_target(cid, target_id, Some(42), None).unwrap_err();
        assert!(missing_err.contains("unavailable target"));

        // Different conversation, non-original control row, invalid original seq, and mismatched caller seq all fail.
        assert!(validate_resolved_mutation_target(
            cid,
            target_id,
            None,
            Some(("22222222-2222-4222-8222-222222222222", orig_body, 42)),
        )
        .is_err());
        let edit_row_body =
            canonical_edit_payload_json(target_id, Some(42), "already an edit").unwrap();
        assert!(validate_resolved_mutation_target(
            cid,
            target_id,
            None,
            Some((cid, &edit_row_body, 43)),
        )
        .is_err());
        assert!(
            validate_resolved_mutation_target(cid, target_id, None, Some((cid, orig_body, 0)))
                .is_err()
        );
        assert!(validate_resolved_mutation_target(
            cid,
            target_id,
            None,
            Some((cid, orig_body, -5))
        )
        .is_err());
        assert!(validate_resolved_mutation_target(
            cid,
            target_id,
            None,
            Some((cid, orig_body, (MAX_SAFE_TARGET_SEQ + 1) as i64)),
        )
        .is_err());
        assert!(validate_resolved_mutation_target(
            cid,
            target_id,
            Some(99),
            Some((cid, orig_body, 42)),
        )
        .is_err());
    }

    #[test]
    fn resolve_payload_rows_enforces_author_greatest_seq_and_tombstone_dominance() {
        let m1 = "032abf74-1111-4222-8333-444455556666";
        let rows = vec![
            (
                m1.to_string(),
                1,
                "did:plc:alice#dev1".to_string(),
                r#"{"messageType":"text","text":"initial"}"#.to_string(),
            ),
            (
                "e-spoof".to_string(),
                50,
                "did:plc:mallory#dev1".to_string(),
                canonical_edit_payload_json(m1, Some(1), "spoofed").unwrap(),
            ),
            (
                "e-newer".to_string(),
                5,
                "did:plc:alice#dev2".to_string(),
                canonical_edit_payload_json(m1, Some(1), "newer edit").unwrap(),
            ),
            (
                "e-older".to_string(),
                3,
                "did:plc:alice#dev1".to_string(),
                canonical_edit_payload_json(m1, Some(1), "older edit").unwrap(),
            ),
        ];
        let resolved = resolve_payload_rows(&rows);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].content, "newer edit");
        assert!(resolved[0].edited);
        assert!(!resolved[0].deleted);

        // Non-author tombstone is ignored; author tombstone dominates earlier & later edits/reactions.
        let mut with_tombstones = rows;
        with_tombstones.push((
            "t-spoof".to_string(),
            6,
            "did:plc:mallory#dev1".to_string(),
            canonical_tombstone_payload_json(m1, Some(1)).unwrap(),
        ));
        let still_alive = resolve_payload_rows(&with_tombstones);
        assert!(!still_alive[0].deleted);
        assert_eq!(still_alive[0].content, "newer edit");

        with_tombstones.push((
            "r1".to_string(),
            7,
            "did:plc:bob#dev1".to_string(),
            format!(
                r#"{{"messageType":"reaction","reaction":{{"messageId":"{m1}","emoji":"❤️","action":"add"}}}}"#
            ),
        ));
        with_tombstones.push((
            "t-author".to_string(),
            8,
            "did:plc:alice#dev1".to_string(),
            canonical_tombstone_payload_json(m1, Some(1)).unwrap(),
        ));
        with_tombstones.push((
            "e-after".to_string(),
            9,
            "did:plc:alice#dev1".to_string(),
            canonical_edit_payload_json(m1, Some(1), "resurrect").unwrap(),
        ));
        let tombstoned = resolve_payload_rows(&with_tombstones);
        assert!(tombstoned[0].deleted);
        assert!(!tombstoned[0].edited);
        assert!(tombstoned[0].content.is_empty());
        assert!(tombstoned[0].reactions.is_empty());
    }

    #[test]
    fn resolve_payload_rows_rejects_incoming_mutations_with_invalid_target_seq_or_order() {
        let msg_42_id = "032abf74-1111-4222-8333-444455556666";
        let other_id = "99999999-1111-4222-8333-444455556666";
        let author = "did:plc:alice#dev1";
        let original = (
            msg_42_id.to_string(),
            42,
            author.to_string(),
            r#"{"version":1,"messageType":"text","text":"message 42"}"#.to_string(),
        );

        let negative_mutations = vec![
            // Missing targetSeq (edit & tombstone)
            (
                "e-missing-seq".to_string(),
                43,
                author.to_string(),
                json!({
                    "version": 1,
                    "messageType": "edit",
                    "edit": {
                        "$type": "blue.catbird.chat.defs#editFrameBody",
                        "target": { "targetMessageId": { "$bytes": "Ayq/dBERQiKDM0REVVVmZg==" } },
                        "replacementText": "missing seq edit"
                    }
                })
                .to_string(),
            ),
            (
                "t-missing-seq".to_string(),
                44,
                author.to_string(),
                json!({
                    "version": 1,
                    "messageType": "tombstone",
                    "tombstone": {
                        "$type": "blue.catbird.chat.defs#tombstoneFrameBody",
                        "target": { "targetMessageId": { "$bytes": "Ayq/dBERQiKDM0REVVVmZg==" } }
                    }
                })
                .to_string(),
            ),
            // Zero targetSeq (edit & tombstone)
            (
                "e-zero-seq".to_string(),
                45,
                author.to_string(),
                json!({
                    "version": 1,
                    "messageType": "edit",
                    "edit": {
                        "$type": "blue.catbird.chat.defs#editFrameBody",
                        "target": {
                            "targetSeq": 0,
                            "targetMessageId": { "$bytes": "Ayq/dBERQiKDM0REVVVmZg==" }
                        },
                        "replacementText": "zero seq edit"
                    }
                })
                .to_string(),
            ),
            (
                "t-zero-seq".to_string(),
                46,
                author.to_string(),
                json!({
                    "version": 1,
                    "messageType": "tombstone",
                    "tombstone": {
                        "$type": "blue.catbird.chat.defs#tombstoneFrameBody",
                        "target": {
                            "targetSeq": 0,
                            "targetMessageId": { "$bytes": "Ayq/dBERQiKDM0REVVVmZg==" }
                        }
                    }
                })
                .to_string(),
            ),
            // Mismatched targetSeq (edit & tombstone)
            (
                "e-wrong-seq".to_string(),
                47,
                author.to_string(),
                canonical_edit_payload_json(msg_42_id, Some(41), "wrong seq edit").unwrap(),
            ),
            (
                "t-wrong-seq".to_string(),
                48,
                author.to_string(),
                canonical_tombstone_payload_json(msg_42_id, Some(41)).unwrap(),
            ),
            // Mismatched identifier with matching targetSeq (edit & tombstone)
            (
                "e-wrong-id".to_string(),
                49,
                author.to_string(),
                canonical_edit_payload_json(other_id, Some(42), "wrong id edit").unwrap(),
            ),
            (
                "t-wrong-id".to_string(),
                50,
                author.to_string(),
                canonical_tombstone_payload_json(other_id, Some(42)).unwrap(),
            ),
            // Mutation precedes target (seq 41 < 42)
            (
                "e-precedes".to_string(),
                41,
                author.to_string(),
                canonical_edit_payload_json(msg_42_id, Some(42), "early edit").unwrap(),
            ),
            (
                "t-precedes".to_string(),
                41,
                author.to_string(),
                canonical_tombstone_payload_json(msg_42_id, Some(42)).unwrap(),
            ),
            // Mutation has same sequence as target (seq 42 == 42)
            (
                "e-same-seq".to_string(),
                42,
                author.to_string(),
                canonical_edit_payload_json(msg_42_id, Some(42), "same seq edit").unwrap(),
            ),
            (
                "t-same-seq".to_string(),
                42,
                author.to_string(),
                canonical_tombstone_payload_json(msg_42_id, Some(42)).unwrap(),
            ),
            // Mutation row itself has seq 0
            (
                "e-mutation-zero".to_string(),
                0,
                author.to_string(),
                canonical_edit_payload_json(msg_42_id, Some(42), "mutation seq 0").unwrap(),
            ),
            (
                "t-mutation-zero".to_string(),
                0,
                author.to_string(),
                canonical_tombstone_payload_json(msg_42_id, Some(42)).unwrap(),
            ),
        ];

        let mut rows = vec![original.clone()];
        rows.extend(negative_mutations);
        let resolved = resolve_payload_rows(&rows);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].content, "message 42");
        assert!(!resolved[0].edited);
        assert!(!resolved[0].deleted);

        // Original message with seq 0 cannot be mutated even by a positive-seq mutation.
        let zero_original = (
            msg_42_id.to_string(),
            0,
            author.to_string(),
            r#"{"version":1,"messageType":"text","text":"unsequenced"}"#.to_string(),
        );
        let resolved_zero = resolve_payload_rows(&[
            zero_original,
            (
                "e-valid-shape".to_string(),
                43,
                author.to_string(),
                canonical_edit_payload_json(msg_42_id, Some(42), "nope").unwrap(),
            ),
            (
                "t-valid-shape".to_string(),
                44,
                author.to_string(),
                canonical_tombstone_payload_json(msg_42_id, Some(42)).unwrap(),
            ),
        ]);
        assert_eq!(resolved_zero.len(), 1);
        assert_eq!(resolved_zero[0].content, "unsequenced");
        assert!(!resolved_zero[0].edited);
        assert!(!resolved_zero[0].deleted);

        // Valid later edit and tombstone targeting message 42 (seq 42) are accepted.
        let mut with_valid_edit = rows.clone();
        with_valid_edit.push((
            "e-valid".to_string(),
            51,
            "did:plc:alice#dev2".to_string(),
            canonical_edit_payload_json(msg_42_id, Some(42), "updated 42").unwrap(),
        ));
        let edited = resolve_payload_rows(&with_valid_edit);
        assert_eq!(edited.len(), 1);
        assert_eq!(edited[0].content, "updated 42");
        assert!(edited[0].edited);
        assert!(!edited[0].deleted);

        let mut with_valid_tombstone = with_valid_edit;
        with_valid_tombstone.push((
            "t-valid".to_string(),
            52,
            "did:plc:alice#dev2".to_string(),
            canonical_tombstone_payload_json(msg_42_id, Some(42)).unwrap(),
        ));
        let deleted = resolve_payload_rows(&with_valid_tombstone);
        assert_eq!(deleted.len(), 1);
        assert!(deleted[0].deleted);
        assert!(!deleted[0].edited);
        assert!(deleted[0].content.is_empty());
    }

    #[test]
    fn double_wrapped_reaction_is_recovered_as_reaction() {
        let inner_add = r#"{"version":1,"messageType":"reaction","reaction":{"messageId":"MSG-42","emoji":"🎉","action":"add"}}"#;
        let wrapped_add = serde_json::json!({ "text": inner_add }).to_string();
        let c = classify_control_payload(&wrapped_add).expect("double-wrapped add is reaction");
        assert_eq!(c.message_type, "reaction");
        assert_eq!(c.content, "Reacted 🎉 to a message");
        let r = c.reaction.expect("reaction parsed");
        assert_eq!(r.message_id, "msg-42");
        assert_eq!(r.emoji, "🎉");
        assert_eq!(r.action, "add");

        let inner_rm = r#"{"version":1,"messageType":"reaction","reaction":{"messageId":"MSG-42","emoji":"🎉","action":"remove"}}"#;
        let wrapped_rm = serde_json::json!({
            "version": 1,
            "messageType": "text",
            "text": inner_rm
        })
        .to_string();
        let c_rm =
            classify_control_payload(&wrapped_rm).expect("double-wrapped remove is reaction");
        assert_eq!(c_rm.message_type, "reaction");
        assert_eq!(c_rm.content, "");
        assert_eq!(c_rm.reaction.unwrap().action, "remove");
    }

    #[test]
    fn content_payloads_are_not_control() {
        assert!(classify_control_payload(r#"{"messageType":"text","text":"hi"}"#).is_none());
        assert!(classify_control_payload(r#"{"messageType":"text"}"#).is_none());
        assert!(classify_control_payload(r#"{"messageType":"future","text":"hi"}"#).is_none());
        assert!(classify_control_payload("plain words").is_none());
    }

    #[test]
    fn parse_chat_payload_preserves_value_for_content_and_handles_plain_or_malformed() {
        match parse_chat_payload(r#"{"version":1,"messageType":"text","text":"hello"}"#) {
            ParsedChatPayload::ContentJson(val) => {
                assert_eq!(val["text"], "hello");
                assert_eq!(val["version"], 1);
            }
            other => panic!("expected ContentJson, got {other:?}"),
        }

        match parse_chat_payload(
            r#"{"version":1,"messageType":"system","text":"history_boundary.new_member"}"#,
        ) {
            ParsedChatPayload::ContentJson(val) => {
                assert_eq!(val["text"], "history_boundary.new_member");
            }
            other => panic!("expected ContentJson for system boundary text, got {other:?}"),
        }

        match parse_chat_payload(
            r#"{"version":1,"messageType":"system","historyBackupChange":true,"backupPolicy":1,"noBackup":true}"#,
        ) {
            ParsedChatPayload::Control(c) => {
                assert_eq!(c.message_type, "event");
                assert_eq!(c.content, "History backup turned on");
            }
            other => panic!("expected Control for backup change, got {other:?}"),
        }

        assert_eq!(
            parse_chat_payload("plain words"),
            ParsedChatPayload::PlainText
        );
        assert_eq!(
            parse_chat_payload("[1, 2, 3]"),
            ParsedChatPayload::PlainText
        );
        assert_eq!(
            parse_chat_payload(r#"{"broken": "#),
            ParsedChatPayload::PlainText
        );
    }

    #[test]
    fn pasted_edit_and_tombstone_json_stays_literal_text_and_does_not_mutate_target() {
        let target_id = "032abf74-1111-4222-8333-444455556666";
        let edit_json =
            canonical_edit_payload_json(target_id, Some(42), "spoofed edit").expect("edit json");
        let tombstone_json =
            canonical_tombstone_payload_json(target_id, Some(42)).expect("tombstone json");

        let pasted_edit_payload = serde_json::json!({
            "version": 1,
            "messageType": "text",
            "text": edit_json,
        })
        .to_string();
        let pasted_tombstone_payload = serde_json::json!({
            "version": 1,
            "messageType": "text",
            "text": tombstone_json,
        })
        .to_string();

        // Ordinary text containing edit or tombstone JSON must NOT be classified as a control/mutation.
        assert!(classify_control_payload(&pasted_edit_payload).is_none());
        assert!(classify_control_payload(&pasted_tombstone_payload).is_none());

        match parse_chat_payload(&pasted_edit_payload) {
            ParsedChatPayload::ContentJson(val) => {
                assert_eq!(val["text"].as_str(), Some(edit_json.as_str()));
            }
            other => panic!("expected ContentJson for pasted edit text, got {other:?}"),
        }
        match parse_chat_payload(&pasted_tombstone_payload) {
            ParsedChatPayload::ContentJson(val) => {
                assert_eq!(val["text"].as_str(), Some(tombstone_json.as_str()));
            }
            other => panic!("expected ContentJson for pasted tombstone text, got {other:?}"),
        }

        // In the reducer, pasted control text stays visible as its own literal message and never
        // mutates the target message, whereas an explicit typed edit/tombstone event does.
        let rows = vec![
            (
                target_id.to_string(),
                42,
                "did:plc:alice".to_string(),
                r#"{"version":1,"messageType":"text","text":"original body"}"#.to_string(),
            ),
            (
                "032abf74-1111-4222-8333-444455556667".to_string(),
                43,
                "did:plc:alice".to_string(),
                pasted_edit_payload.clone(),
            ),
            (
                "032abf74-1111-4222-8333-444455556668".to_string(),
                44,
                "did:plc:alice".to_string(),
                pasted_tombstone_payload.clone(),
            ),
        ];
        let resolved = resolve_payload_rows(&rows);
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0].content, "original body");
        assert!(!resolved[0].edited);
        assert!(!resolved[0].deleted);
        assert_eq!(resolved[1].content, edit_json);
        assert_eq!(resolved[2].content, tombstone_json);
    }

    #[test]
    fn encode_user_text_payload_json_preserves_pasted_edit_and_tombstone_json_through_wire_framing()
    {
        let target_id = "032abf74-1111-4222-8333-444455556666";
        let edit_json =
            canonical_edit_payload_json(target_id, Some(42), "spoofed edit").expect("edit json");
        let tombstone_json =
            canonical_tombstone_payload_json(target_id, Some(42)).expect("tombstone json");
        let shorthand_edit = r#"{"messageType":"edit","edit":{"messageId":"032abf74-1111-4222-8333-444455556666","text":"shorthand"}}"#;

        for literal in [edit_json.as_str(), tombstone_json.as_str(), shorthand_edit] {
            let encoded = encode_user_text_payload_json(literal);
            let framed = chat_wire::canonical_labyrinth_frame_json(&encoded);
            assert!(
                classify_control_payload(&framed).is_none(),
                "encoded literal JSON must not classify as control: {literal}"
            );
            match parse_chat_payload(&framed) {
                ParsedChatPayload::ContentJson(val) => {
                    assert_eq!(val["messageType"].as_str(), Some("text"));
                    assert_eq!(val["text"].as_str(), Some(literal));
                }
                other => panic!("expected ContentJson for encoded literal JSON, got {other:?}"),
            }
        }

        // Strict Composer reply envelope with pasted edit JSON keeps reply metadata AND literal text.
        let reply_envelope = serde_json::json!({
            "text": edit_json,
            "reply": {
                "messageId": target_id,
                "senderDid": "did:plc:bob",
                "preview": "original body"
            }
        })
        .to_string();
        let encoded_reply = encode_user_text_payload_json(&reply_envelope);
        let framed_reply = chat_wire::canonical_labyrinth_frame_json(&encoded_reply);
        assert!(classify_control_payload(&framed_reply).is_none());
        match parse_chat_payload(&framed_reply) {
            ParsedChatPayload::ContentJson(val) => {
                assert_eq!(val["messageType"].as_str(), Some("text"));
                assert_eq!(val["text"].as_str(), Some(edit_json.as_str()));
                assert_eq!(val["reply"]["messageId"].as_str(), Some(target_id));
            }
            other => panic!("expected ContentJson for encoded reply envelope, got {other:?}"),
        }

        // Resolving rows containing the framed encoded payloads leaves target seq 42 untouched.
        let rows = vec![
            (
                target_id.to_string(),
                42,
                "did:plc:alice".to_string(),
                r#"{"version":1,"messageType":"text","text":"original body"}"#.to_string(),
            ),
            (
                "032abf74-1111-4222-8333-444455556667".to_string(),
                43,
                "did:plc:alice".to_string(),
                chat_wire::canonical_labyrinth_frame_json(&encode_user_text_payload_json(
                    &edit_json,
                )),
            ),
            (
                "032abf74-1111-4222-8333-444455556668".to_string(),
                44,
                "did:plc:alice".to_string(),
                chat_wire::canonical_labyrinth_frame_json(&encode_user_text_payload_json(
                    &tombstone_json,
                )),
            ),
        ];
        let resolved = resolve_payload_rows(&rows);
        assert_eq!(resolved.len(), 3);
        assert_eq!(resolved[0].content, "original body");
        assert!(!resolved[0].edited);
        assert!(!resolved[0].deleted);
        assert_eq!(resolved[1].content, edit_json);
        assert_eq!(resolved[2].content, tombstone_json);
    }
}
