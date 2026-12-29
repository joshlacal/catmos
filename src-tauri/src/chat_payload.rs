//! Decrypted chat payloads that are not ordinary messages: reactions, group settings changes,
//! receipts, typing frames and unknown types.
//!
//! Rust twin of `src/lib/chat-payload.ts` (joshlacal/catmos#33). The desktop backend projects
//! these rows the same way the web worker does, so the shared Svelte code folds reactions onto
//! their target message (`foldReactionRows`), hides control rows and previews them in plain
//! language. Raw JSON never reaches the screen.

use catbird_mls::client::chat_wire;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_EDIT_REPLACEMENT_BYTES: usize = 16_384;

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

fn parse_positive_seq(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_u64).filter(|s| *s >= 1)
}

fn parse_target_ref(obj: &Map<String, Value>) -> Option<(String, Option<u64>)> {
    if let Some(target) = obj.get("target").and_then(Value::as_object) {
        if let Some(mid) = non_empty_str(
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
            return Some((mid.to_lowercase(), seq));
        }
    }
    let mid = non_empty_str(
        obj.get("targetMessageId")
            .or_else(|| obj.get("target_message_id"))
            .or_else(|| obj.get("messageId"))
            .or_else(|| obj.get("message_id")),
    )?;
    let seq = parse_positive_seq(obj.get("targetSeq").or_else(|| obj.get("target_seq")));
    Some((mid.to_lowercase(), seq))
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

/// Build a canonical `blue.catbird.chat.defs#editFrameBody`-backed payload JSON string.
pub fn canonical_edit_payload_json(
    target_message_id: &str,
    target_seq: Option<u64>,
    replacement_text: &str,
) -> Result<String, String> {
    let trimmed_target = target_message_id.trim();
    if trimmed_target.is_empty() {
        return Err("targetMessageId must not be empty".to_string());
    }
    if replacement_text.trim().is_empty() {
        return Err("replacementText must not be empty".to_string());
    }
    if replacement_text.len() > MAX_EDIT_REPLACEMENT_BYTES {
        return Err(format!(
            "replacementText exceeds maximum length of {MAX_EDIT_REPLACEMENT_BYTES} bytes"
        ));
    }
    let mut target = Map::new();
    target.insert(
        "targetMessageId".to_string(),
        Value::String(trimmed_target.to_string()),
    );
    if let Some(seq) = target_seq.filter(|s| *s >= 1) {
        target.insert("targetSeq".to_string(), Value::from(seq));
    }
    let payload = json!({
        "version": 1,
        "messageType": "edit",
        "edit": {
            "$type": "blue.catbird.chat.defs#editFrameBody",
            "target": Value::Object(target),
            "messageId": trimmed_target,
            "replacementText": replacement_text,
        }
    });
    serde_json::to_string(&payload).map_err(|e| format!("serialize edit payload: {e}"))
}

/// Build a canonical `blue.catbird.chat.defs#tombstoneFrameBody`-backed payload JSON string.
pub fn canonical_tombstone_payload_json(
    target_message_id: &str,
    target_seq: Option<u64>,
) -> Result<String, String> {
    let trimmed_target = target_message_id.trim();
    if trimmed_target.is_empty() {
        return Err("targetMessageId must not be empty".to_string());
    }
    let mut target = Map::new();
    target.insert(
        "targetMessageId".to_string(),
        Value::String(trimmed_target.to_string()),
    );
    if let Some(seq) = target_seq.filter(|s| *s >= 1) {
        target.insert("targetSeq".to_string(), Value::from(seq));
    }
    let payload = json!({
        "version": 1,
        "messageType": "tombstone",
        "tombstone": {
            "$type": "blue.catbird.chat.defs#tombstoneFrameBody",
            "target": Value::Object(target),
            "messageId": trimmed_target,
        }
    });
    serde_json::to_string(&payload).map_err(|e| format!("serialize tombstone payload: {e}"))
}

fn extract_double_wrapped_control(payload: &Map<String, Value>) -> Option<ControlDisplay> {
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
    match inner_type {
        Some("reaction") => {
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
        Some("edit") => {
            let edit = parse_edit(inner_obj)?;
            Some(ControlDisplay {
                message_type: "edit",
                content: String::new(),
                reaction: None,
                edit: Some(edit),
                tombstone: None,
            })
        }
        Some("tombstone") | Some("delete") => {
            let tombstone = parse_tombstone(inner_obj)?;
            Some(ControlDisplay {
                message_type: "tombstone",
                content: String::new(),
                reaction: None,
                edit: None,
                tombstone: Some(tombstone),
            })
        }
        _ => None,
    }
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
        if let Some(recovered) = extract_double_wrapped_control(payload) {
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

#[cfg_attr(not(test), allow(dead_code))]
fn bare_account_did(did: &str) -> &str {
    let trimmed = did.trim();
    trimmed.split('#').next().unwrap_or(trimmed).trim()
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

/// Fold raw `(id, seq, sender_did, plaintext_json)` rows into resolved message states, enforcing:
/// - author-only DID verification for edits and tombstones,
/// - greatest-seq-wins ordering for edits,
/// - permanent tombstone dominance over earlier/later edits and reactions regardless of arrival order.
#[cfg_attr(not(test), allow(dead_code))]
pub fn resolve_payload_rows(rows: &[(String, u64, String, String)]) -> Vec<ResolvedMessage> {
    let mut originals: BTreeMap<String, ResolvedMessage> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut edits: Vec<(String, u64, String, EditRef)> = Vec::new();
    let mut tombstones: Vec<(String, TombstoneRef)> = Vec::new();
    let mut reactions: Vec<(String, u64, String, ReactionRef)> = Vec::new();

    for (id, seq, sender_did, plaintext) in rows {
        if let Some(control) = classify_control_payload(plaintext) {
            if let Some(t) = control.tombstone {
                tombstones.push((sender_did.clone(), t));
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

    // Pass 1: tombstones dominate permanently (author-only).
    for (sender_did, tombstone) in tombstones {
        if let Some(target) = originals.get_mut(&tombstone.message_id) {
            let seq_ok = tombstone
                .target_seq
                .is_none_or(|s| target.seq == 0 || s == target.seq);
            if seq_ok && bare_account_did(&sender_did) == bare_account_did(&target.sender_did) {
                target.deleted = true;
                target.edited = false;
                target.content.clear();
                target.reactions.clear();
            }
        }
    }

    // Pass 2: greatest-seq-wins edits for non-tombstoned targets (author-only).
    let mut winning: BTreeMap<String, (u64, String, String)> = BTreeMap::new();
    for (id, seq, sender_did, edit) in edits {
        let Some(target) = originals.get(&edit.message_id) else {
            continue;
        };
        if target.deleted {
            continue;
        }
        let seq_ok = edit
            .target_seq
            .is_none_or(|s| target.seq == 0 || s == target.seq);
        if !seq_ok || bare_account_did(&sender_did) != bare_account_did(&target.sender_did) {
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

        let canonical_edit = canonical_edit_payload_json("MSG-2", Some(9), "updated").unwrap();
        let parsed_edit = classify_control_payload(&canonical_edit).unwrap();
        assert_eq!(parsed_edit.message_type, "edit");
        assert_eq!(
            parsed_edit.edit,
            Some(EditRef {
                message_id: "msg-2".to_string(),
                target_seq: Some(9),
                replacement_text: "updated".to_string(),
            })
        );

        let canonical_tombstone = canonical_tombstone_payload_json("MSG-2", Some(9)).unwrap();
        let parsed_tombstone = classify_control_payload(&canonical_tombstone).unwrap();
        assert_eq!(parsed_tombstone.message_type, "tombstone");
        assert!(parsed_tombstone.content.is_empty());
        assert_eq!(
            parsed_tombstone.tombstone,
            Some(TombstoneRef {
                message_id: "msg-2".to_string(),
                target_seq: Some(9),
            })
        );
    }

    #[test]
    fn resolve_payload_rows_enforces_author_greatest_seq_and_tombstone_dominance() {
        let rows = vec![
            (
                "m1".to_string(),
                1,
                "did:plc:alice#dev1".to_string(),
                r#"{"messageType":"text","text":"initial"}"#.to_string(),
            ),
            (
                "e-spoof".to_string(),
                50,
                "did:plc:mallory#dev1".to_string(),
                canonical_edit_payload_json("m1", Some(1), "spoofed").unwrap(),
            ),
            (
                "e-newer".to_string(),
                5,
                "did:plc:alice#dev2".to_string(),
                canonical_edit_payload_json("m1", Some(1), "newer edit").unwrap(),
            ),
            (
                "e-older".to_string(),
                3,
                "did:plc:alice#dev1".to_string(),
                canonical_edit_payload_json("m1", Some(1), "older edit").unwrap(),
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
            canonical_tombstone_payload_json("m1", Some(1)).unwrap(),
        ));
        let still_alive = resolve_payload_rows(&with_tombstones);
        assert!(!still_alive[0].deleted);
        assert_eq!(still_alive[0].content, "newer edit");

        with_tombstones.push((
            "r1".to_string(),
            7,
            "did:plc:bob#dev1".to_string(),
            r#"{"messageType":"reaction","reaction":{"messageId":"m1","emoji":"❤️","action":"add"}}"#
                .to_string(),
        ));
        with_tombstones.push((
            "t-author".to_string(),
            8,
            "did:plc:alice#dev1".to_string(),
            canonical_tombstone_payload_json("m1", Some(1)).unwrap(),
        ));
        with_tombstones.push((
            "e-after".to_string(),
            9,
            "did:plc:alice#dev1".to_string(),
            canonical_edit_payload_json("m1", Some(1), "resurrect").unwrap(),
        ));
        let tombstoned = resolve_payload_rows(&with_tombstones);
        assert!(tombstoned[0].deleted);
        assert!(!tombstoned[0].edited);
        assert!(tombstoned[0].content.is_empty());
        assert!(tombstoned[0].reactions.is_empty());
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
}
