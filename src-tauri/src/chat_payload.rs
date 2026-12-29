//! Decrypted chat payloads that are not ordinary messages: reactions, group settings changes,
//! receipts, typing frames and unknown types.
//!
//! Rust twin of `src/lib/chat-payload.ts` (joshlacal/catmos#33). The desktop backend projects
//! these rows the same way the web worker does, so the shared Svelte code folds reactions onto
//! their target message (`foldReactionRows`), hides control rows and previews them in plain
//! language. Raw JSON never reaches the screen.

use catbird_mls::client::chat_wire;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A reaction add/remove aimed at another message. Serialized as the TS `Message.reaction`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionRef {
    pub message_id: String,
    pub emoji: String,
    /// `"add"` or `"remove"`.
    pub action: String,
}

/// How a control payload shows up: its UI message type, the one line a person reads (empty when
/// there is nothing to say) and, for reactions, the reaction to fold onto its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlDisplay {
    pub message_type: &'static str,
    pub content: String,
    pub reaction: Option<ReactionRef>,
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

fn extract_double_wrapped_reaction(payload: &Map<String, Value>) -> Option<ReactionRef> {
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
    parse_reaction(inner_obj)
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
        });
    }
    if message_type == "text" {
        if let Some(reaction) = extract_double_wrapped_reaction(payload) {
            let content = if reaction.action == "add" {
                reacted_preview(&reaction.emoji)
            } else {
                String::new()
            };
            return Some(ControlDisplay {
                message_type: "reaction",
                content,
                reaction: Some(reaction),
            });
        }
    }
    if message_type == "adminRoster" || message_type == "adminAction" {
        return Some(ControlDisplay {
            message_type: "event",
            content: GROUP_SETTINGS_PREVIEW.to_string(),
            reaction: None,
        });
    }
    if message_type == "system" {
        if let Some(line) = system_status_line(payload) {
            return Some(ControlDisplay {
                message_type: "event",
                content: line.to_string(),
                reaction: None,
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
            r#"{"messageType":"edit","edit":{"messageId":"m","text":"x"}}"#,
            r#"{"messageType":"typing"}"#,
        ] {
            let c = classify_control_payload(raw).unwrap();
            assert_eq!(c.message_type, "control", "{raw}");
            assert!(c.content.is_empty());
        }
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
