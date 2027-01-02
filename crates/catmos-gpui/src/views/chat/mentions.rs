//! Local-only `@handle` mention detection, group-member filtering/ranking, and
//! UTF-8-safe replacement math for the encrypted MLS composer.
//!
//! STRICT PRIVACY: Suggestions are derived strictly from the active MLS
//! conversation's local member DID roster (`ConversationStore`) and already-cached
//! local profiles (`ProfileStore`), excluding the signed-in user's own DID.
//! This module NEVER performs network calls or remote typeahead searches.

use std::collections::HashSet;
use std::ops::Range;

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::ProfileView;

use crate::state::profiles::ProfileStore;

/// Active `@query` span at the composer's current cursor position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMention {
    /// UTF-8 byte range in the composer text (`start` is the `@` byte offset,
    /// `end` is the cursor byte offset).
    pub range: Range<usize>,
    /// Text typed immediately after `@` up to the cursor (empty on bare `@`).
    pub query: String,
}

/// A local conversation member eligible for `@handle` mention completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionCandidate {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

impl MentionCandidate {
    /// Human-friendly primary label (display name when present, otherwise `@handle`).
    pub fn primary_label(&self) -> String {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("@{}", self.handle))
    }
}

fn normalize_member_did(did: &str) -> String {
    let bare = did.split('#').next().unwrap_or(did).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

fn is_mention_trigger_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '(' | '[' | '{' | '"' | '\'' | '<' | '/' | '“' | '‘' | '«'
        )
}

/// Match the whole handle, allowing sentence punctuation but not an email or longer handle.
pub(crate) fn mentions_handle(text: &str, handle: &str) -> bool {
    let handle = handle.trim().trim_start_matches('@');
    if handle.is_empty() {
        return false;
    }
    text.match_indices('@').any(|(at, _)| {
        let rest = &text[at + 1..];
        if !text[..at]
            .chars()
            .next_back()
            .is_none_or(is_mention_trigger_boundary)
            || !rest
                .get(..handle.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(handle))
        {
            return false;
        }
        let mut suffix = rest[handle.len()..].chars();
        let next = match suffix.next() {
            Some('.') => suffix.next(),
            next => next,
        };
        !next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    })
}

fn snap_to_char_boundary(text: &str, mut byte_idx: usize) -> usize {
    if byte_idx >= text.len() {
        return text.len();
    }
    while byte_idx > 0 && !text.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}

/// Detects an active `@query` mention immediately preceding `cursor_byte`.
///
/// Triggers only when `@` appears at the start of the text or immediately after
/// whitespace or opening punctuation (never mid-word or inside an email address
/// like `a@b.com`). Returns `None` if whitespace or another `@` intervenes
/// between the trigger and the cursor.
pub fn detect_active_mention(text: &str, cursor_byte: usize) -> Option<ActiveMention> {
    let cursor = snap_to_char_boundary(text, cursor_byte);
    let prefix = &text[..cursor];

    for (idx, ch) in prefix.char_indices().rev() {
        if ch == '@' {
            let prev_char = prefix[..idx].chars().next_back();
            let valid_boundary = prev_char.is_none_or(is_mention_trigger_boundary);
            if !valid_boundary {
                return None;
            }
            let query = &prefix[idx + 1..];
            if query.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return None;
            }
            return Some(ActiveMention {
                range: idx..cursor,
                query: query.to_string(),
            });
        }
        if ch.is_whitespace() || ch.is_control() {
            return None;
        }
    }

    None
}

/// Builds the local mention candidate list from the active conversation's member
/// DIDs and the local [`ProfileStore`], excluding the signed-in user's own DID
/// and skipping members without a resolved non-empty handle.
pub fn build_local_mention_candidates(
    member_dids: &[String],
    own_did: Option<&str>,
    profiles: &ProfileStore,
) -> Vec<MentionCandidate> {
    build_local_mention_candidates_with(member_dids, own_did, |did| profiles.get(did))
}

/// Generic local candidate builder backed by an arbitrary in-memory profile lookup.
pub fn build_local_mention_candidates_with<'a>(
    member_dids: &[String],
    own_did: Option<&str>,
    lookup: impl Fn(&str) -> Option<&'a ProfileView>,
) -> Vec<MentionCandidate> {
    let own_norm = own_did.map(normalize_member_did).filter(|d| !d.is_empty());
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for raw_did in member_dids {
        let norm = normalize_member_did(raw_did);
        if norm.is_empty() {
            continue;
        }
        if own_norm.as_deref() == Some(norm.as_str()) {
            continue;
        }
        if !seen.insert(norm.clone()) {
            continue;
        }

        let Some(profile) = lookup(&norm) else {
            continue;
        };

        let handle = profile.handle.trim().trim_start_matches('@');
        if handle.is_empty()
            || handle.chars().any(char::is_whitespace)
            || handle.to_ascii_lowercase().starts_with("did:")
            || handle.eq_ignore_ascii_case("handle.invalid")
        {
            continue;
        }

        let display_name = profile
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let avatar_url = profile
            .avatar
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        out.push(MentionCandidate {
            did: norm,
            handle: handle.to_string(),
            display_name,
            avatar_url,
        });
    }

    out
}

/// Filters and ranks local mention candidates case-insensitively by `handle`
/// and `display_name`.
///
/// - On bare `@` (empty query), returns all candidates sorted deterministically.
/// - On a non-empty query, ranks prefix matches strictly ahead of substring
///   matches (`handle` prefix → `display_name` prefix → `display_name` word
///   prefix → `handle` substring → `display_name` substring).
pub fn filter_and_rank_mentions(
    candidates: &[MentionCandidate],
    query: &str,
) -> Vec<MentionCandidate> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        let mut all = candidates.to_vec();
        all.sort_by(|a, b| {
            let a_label = a
                .display_name
                .as_deref()
                .unwrap_or(a.handle.as_str())
                .to_lowercase();
            let b_label = b
                .display_name
                .as_deref()
                .unwrap_or(b.handle.as_str())
                .to_lowercase();
            a_label
                .cmp(&b_label)
                .then_with(|| a.handle.to_lowercase().cmp(&b.handle.to_lowercase()))
                .then_with(|| a.did.cmp(&b.did))
        });
        return all;
    }

    let mut ranked: Vec<(u8, String, MentionCandidate)> = candidates
        .iter()
        .filter_map(|candidate| {
            let handle_lower = candidate.handle.to_lowercase();
            let name_lower = candidate.display_name.as_deref().map(str::to_lowercase);

            let tier = if handle_lower.starts_with(&q) {
                0
            } else if name_lower
                .as_deref()
                .is_some_and(|name| name.starts_with(&q))
            {
                1
            } else if name_lower.as_deref().is_some_and(|name| {
                name.split_whitespace()
                    .skip(1)
                    .any(|word| word.starts_with(&q))
            }) {
                2
            } else if handle_lower.contains(&q) {
                3
            } else if name_lower.as_deref().is_some_and(|name| name.contains(&q)) {
                4
            } else {
                return None;
            };

            Some((tier, handle_lower, candidate.clone()))
        })
        .collect();

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.did.cmp(&b.2.did))
    });

    ranked
        .into_iter()
        .map(|(_, _, candidate)| candidate)
        .collect()
}

/// Formats the inserted mention string (`@<handle> `) for a selected candidate.
pub fn format_mention_insertion(handle: &str) -> String {
    let clean = handle.trim().trim_start_matches('@');
    format!("@{clean} ")
}

/// Replaces `span` in `text` with `@<handle> `, returning `(updated_text, next_cursor_byte)`.
///
/// Preserves all text before `span.start` and after `span.end`, placing the
/// returned cursor byte offset immediately after the inserted trailing space.
pub fn apply_mention_replacement(text: &str, span: Range<usize>, handle: &str) -> (String, usize) {
    let start = snap_to_char_boundary(text, span.start);
    let end = snap_to_char_boundary(text, span.end).max(start);
    let inserted = format_mention_insertion(handle);

    let mut out = String::with_capacity(text.len() - (end - start) + inserted.len());
    out.push_str(&text[..start]);
    out.push_str(&inserted);
    let next_cursor = start + inserted.len();
    out.push_str(&text[end..]);
    (out, next_cursor)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn profile(did: &str, handle: &str, display_name: Option<&str>) -> ProfileView {
        ProfileView {
            did: did.to_string(),
            handle: handle.to_string(),
            display_name: display_name.map(ToOwned::to_owned),
            avatar: None,
        }
    }

    #[test]
    fn detect_active_mention_triggers_at_start_whitespace_and_opening_punct() {
        assert_eq!(
            detect_active_mention("@", 1),
            Some(ActiveMention {
                range: 0..1,
                query: String::new(),
            })
        );
        assert_eq!(
            detect_active_mention("@ali", 4),
            Some(ActiveMention {
                range: 0..4,
                query: "ali".to_string(),
            })
        );
        assert_eq!(
            detect_active_mention("Hello @bob", 10),
            Some(ActiveMention {
                range: 6..10,
                query: "bob".to_string(),
            })
        );
        assert_eq!(
            detect_active_mention("line1\n@carol", 12),
            Some(ActiveMention {
                range: 6..12,
                query: "carol".to_string(),
            })
        );
        for prefix in ["(", "[", "{", "\"", "'", "<", "/", "“"] {
            let text = format!("hi {prefix}@dan");
            let cursor = text.len();
            let at_pos = text.rfind('@').unwrap();
            assert_eq!(
                detect_active_mention(&text, cursor),
                Some(ActiveMention {
                    range: at_pos..cursor,
                    query: "dan".to_string(),
                }),
                "opening punctuation `{prefix}` should allow mention trigger"
            );
        }
    }

    #[test]
    fn detect_active_mention_rejects_mid_word_emails_and_whitespace() {
        assert_eq!(detect_active_mention("a@b.com", 7), None);
        assert_eq!(detect_active_mention("email alice@example.com", 23), None);
        assert_eq!(detect_active_mention("foo_@bar", 8), None);
        assert_eq!(detect_active_mention("foo.@bar", 8), None);
        assert_eq!(detect_active_mention("@@alice", 7), None);
        assert_eq!(detect_active_mention("@a@b", 4), None);
        assert_eq!(detect_active_mention("@alice ", 7), None);
        assert_eq!(detect_active_mention("hi @alice there", 15), None);
        assert_eq!(detect_active_mention("no mentions here", 16), None);
        assert_eq!(detect_active_mention("", 0), None);
    }

    #[test]
    fn detect_active_mention_respects_mid_string_cursor_and_utf8_boundaries() {
        let text = "Hey @ali check this";
        assert_eq!(
            detect_active_mention(text, 8),
            Some(ActiveMention {
                range: 4..8,
                query: "ali".to_string(),
            })
        );
        assert_eq!(detect_active_mention(text, 4), None);

        let utf8 = "🎉 café (@alé) world";
        let at_idx = utf8.find('@').unwrap();
        let after_ale = utf8.find(')').unwrap();
        assert_eq!(
            detect_active_mention(utf8, after_ale),
            Some(ActiveMention {
                range: at_idx..after_ale,
                query: "alé".to_string(),
            })
        );
        // Mid-codepoint cursor offset clamps safely without panicking.
        let mid_emoji = 2;
        assert_eq!(detect_active_mention(utf8, mid_emoji), None);
        // Past-end cursor clamps safely.
        assert_eq!(
            detect_active_mention("@é", 999),
            Some(ActiveMention {
                range: 0.."@é".len(),
                query: "é".to_string(),
            })
        );
    }

    #[test]
    fn build_local_candidates_excludes_self_dedupes_and_skips_unresolved_handles() {
        let mut map = HashMap::new();
        map.insert(
            "did:plc:self00000000000000000000".to_string(),
            profile(
                "did:plc:self00000000000000000000",
                "self.bsky.social",
                Some("Self"),
            ),
        );
        map.insert(
            "did:plc:alice0000000000000000000".to_string(),
            profile(
                "did:plc:alice0000000000000000000",
                "@alice.bsky.social",
                Some("Alice"),
            ),
        );
        map.insert(
            "did:plc:empty0000000000000000000".to_string(),
            profile("did:plc:empty0000000000000000000", "   ", Some("No Handle")),
        );
        map.insert(
            "did:plc:rawdid000000000000000000".to_string(),
            profile(
                "did:plc:rawdid000000000000000000",
                "did:plc:rawdid000000000000000000",
                None,
            ),
        );
        map.insert(
            "did:plc:invalid00000000000000000".to_string(),
            profile(
                "did:plc:invalid00000000000000000",
                "handle.invalid",
                Some("Invalid"),
            ),
        );

        let members = vec![
            "did:plc:self00000000000000000000".to_string(),
            "did:plc:self00000000000000000000#device-1".to_string(),
            "did:plc:alice0000000000000000000".to_string(),
            "did:plc:alice0000000000000000000#device-2".to_string(),
            "did:plc:empty0000000000000000000".to_string(),
            "did:plc:rawdid000000000000000000".to_string(),
            "did:plc:invalid00000000000000000".to_string(),
            "did:plc:missing00000000000000000".to_string(),
        ];

        let candidates = build_local_mention_candidates_with(
            &members,
            Some("did:plc:self00000000000000000000"),
            |did| map.get(did),
        );

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].did, "did:plc:alice0000000000000000000");
        assert_eq!(candidates[0].handle, "alice.bsky.social");
        assert_eq!(candidates[0].display_name.as_deref(), Some("Alice"));
    }

    #[test]
    fn filter_and_rank_mentions_ranks_prefix_ahead_of_substring_and_handles_bare_at() {
        let candidates = vec![
            MentionCandidate {
                did: "did:plc:1".into(),
                handle: "zoe.bsky.social".into(),
                display_name: Some("Zoe Cal".into()),
                avatar_url: None,
            },
            MentionCandidate {
                did: "did:plc:2".into(),
                handle: "malice.bsky.social".into(),
                display_name: Some("Malice".into()),
                avatar_url: None,
            },
            MentionCandidate {
                did: "did:plc:3".into(),
                handle: "dev.example.com".into(),
                display_name: Some("Alice Wonderland".into()),
                avatar_url: None,
            },
            MentionCandidate {
                did: "did:plc:4".into(),
                handle: "alice.bsky.social".into(),
                display_name: Some("A. Smith".into()),
                avatar_url: None,
            },
            MentionCandidate {
                did: "did:plc:5".into(),
                handle: "bob.bsky.social".into(),
                display_name: Some("Palace Guard".into()),
                avatar_url: None,
            },
        ];

        // Bare `@` returns all candidates in deterministic order.
        let bare = filter_and_rank_mentions(&candidates, "");
        assert_eq!(bare.len(), 5);
        assert_eq!(bare[0].handle, "alice.bsky.social");

        // Case-insensitive `ALI` query:
        // 0: handle prefix (`alice.bsky.social`)
        // 1: displayName prefix (`Alice Wonderland` / `dev.example.com`)
        // 3: handle substring (`malice.bsky.social`)
        let filtered = filter_and_rank_mentions(&candidates, "ALI");
        let handles: Vec<&str> = filtered.iter().map(|c| c.handle.as_str()).collect();
        assert_eq!(
            handles,
            vec!["alice.bsky.social", "dev.example.com", "malice.bsky.social",]
        );

        // Display name substring match (`palace` -> `lac`)
        let sub = filter_and_rank_mentions(&candidates, "lac");
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].handle, "bob.bsky.social");
    }

    #[test]
    fn apply_mention_replacement_preserves_trailing_text_and_utf8_cursor() {
        let (next, cursor) = apply_mention_replacement("@ali", 0..4, "alice.bsky.social");
        assert_eq!(next, "@alice.bsky.social ");
        assert_eq!(cursor, next.len());

        let text = "Hey @ali check this!";
        let span = detect_active_mention(text, 8).unwrap().range;
        let (next, cursor) = apply_mention_replacement(text, span, "@alice.bsky.social");
        assert_eq!(next, "Hey @alice.bsky.social  check this!");
        assert_eq!(cursor, "Hey @alice.bsky.social ".len());
        assert_eq!(&next[cursor..], " check this!");

        // UTF-8 prefix & trailing text with punctuation.
        let utf8 = "🎉 (@alé) ok";
        let end = utf8.find(')').unwrap();
        let span = detect_active_mention(utf8, end).unwrap().range;
        let (next, cursor) = apply_mention_replacement(utf8, span, "alexei.social");
        assert_eq!(next, "🎉 (@alexei.social ) ok");
        assert_eq!(&next[..cursor], "🎉 (@alexei.social ");
        assert_eq!(&next[cursor..], ") ok");
    }

    #[test]
    fn notifications_match_only_whole_mentions() {
        for text in [
            "@Alice.Test!",
            "👋 (@alice.test)",
            "hi @alice.test.",
            "@ALICE.test",
        ] {
            assert!(mentions_handle(text, "alice.test"), "{text}");
        }
        for text in [
            "mail@alice.test",
            "@alice.test.evil",
            "hi @alice.test-user",
            "@alice.test2",
            "@alice.té",
        ] {
            assert!(!mentions_handle(text, "@alice.test"), "{text}");
        }
        assert!(!mentions_handle("@", ""));
    }
}
