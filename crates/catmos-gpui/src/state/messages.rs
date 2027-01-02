//! Per-conversation message cache, pagination metadata, folded reactions, and reply targets.

use std::collections::{HashMap, HashSet};

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::{Message, ReactionEvent};
use gpui::{App, Context};

use super::AppStores;
use crate::runtime;

pub const DEFAULT_MESSAGE_PAGE_SIZE: usize = 50;

pub(crate) fn is_channel(conversation_id: &str, cx: &App) -> bool {
    let stores = AppStores::global(cx);
    let workspaces = stores.workspaces.read(cx);
    stores
        .conversations
        .read(cx)
        .items
        .iter()
        .find(|c| c.id == conversation_id)
        .map_or_else(
            || {
                workspaces
                    .workspace_for_conversation(conversation_id)
                    .is_some()
            },
            |c| workspaces.is_channel_conversation(c),
        )
}

/// Exhausting the local cache says nothing about the channel archive.
pub(crate) fn local_page_has_more(is_channel: bool, rows: usize) -> bool {
    is_channel || rows >= DEFAULT_MESSAGE_PAGE_SIZE
}

/// Reactive GPUI entity caching messages keyed by conversation ID.
#[derive(Debug, Default)]
pub struct MessageStore {
    pub by_conversation: HashMap<String, Vec<Message>>,
    pub loading_conversations: HashSet<String>,
    pub has_more: HashMap<String, bool>,
    // A filtered archive page can advance without adding a visible message.
    archive_before: HashMap<String, u64>,
    pub error_by_conversation: HashMap<String, String>,
    pub reply_target_by_conversation: HashMap<String, Message>,
    pub highlight_message_id: Option<String>,
}

impl MessageStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn messages_for(&self, conversation_id: &str) -> &[Message] {
        self.by_conversation
            .get(conversation_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn is_loading(&self, conversation_id: &str) -> bool {
        self.loading_conversations.contains(conversation_id)
    }

    pub fn has_more(&self, conversation_id: &str) -> bool {
        self.has_more.get(conversation_id).copied().unwrap_or(false)
    }

    pub fn set_loading(&mut self, conversation_id: &str, loading: bool, cx: &mut Context<Self>) {
        if loading {
            self.loading_conversations
                .insert(conversation_id.to_string());
            self.error_by_conversation.remove(conversation_id);
        } else {
            self.loading_conversations.remove(conversation_id);
        }
        cx.notify();
    }

    pub fn set_messages(
        &mut self,
        conversation_id: String,
        mut messages: Vec<Message>,
        has_more: bool,
        cx: &mut Context<Self>,
    ) {
        messages.sort_by(|a, b| {
            a.sequence_number
                .cmp(&b.sequence_number)
                .then_with(|| a.timestamp.cmp(&b.timestamp))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.loading_conversations.remove(&conversation_id);
        self.error_by_conversation.remove(&conversation_id);
        self.archive_before.remove(&conversation_id);
        self.has_more.insert(conversation_id.clone(), has_more);
        self.by_conversation.insert(conversation_id, messages);
        cx.notify();
    }

    pub fn prepend_older_messages(
        &mut self,
        conversation_id: &str,
        older: Vec<Message>,
        has_more: bool,
        cx: &mut Context<Self>,
    ) {
        let entry = self
            .by_conversation
            .entry(conversation_id.to_string())
            .or_default();
        let existing_ids: HashSet<String> = entry.iter().map(|m| m.id.clone()).collect();
        let mut combined: Vec<Message> = older
            .into_iter()
            .filter(|m| !existing_ids.contains(&m.id))
            .collect();
        combined.append(entry);
        combined.sort_by(|a, b| {
            a.sequence_number
                .cmp(&b.sequence_number)
                .then_with(|| a.timestamp.cmp(&b.timestamp))
                .then_with(|| a.id.cmp(&b.id))
        });
        *entry = combined;
        self.loading_conversations.remove(conversation_id);
        self.has_more.insert(conversation_id.to_string(), has_more);
        cx.notify();
    }

    pub(crate) fn archive_cursor(&self, conversation_id: &str) -> Option<u64> {
        self.archive_before.get(conversation_id).copied()
    }

    pub(crate) fn prepend_archive_page(
        &mut self,
        conversation_id: &str,
        older: Vec<Message>,
        has_more: bool,
        next_before_seq: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if let Some(cursor) = next_before_seq.filter(|s| has_more && *s > 0) {
            self.archive_before
                .insert(conversation_id.to_owned(), cursor);
        } else {
            self.archive_before.remove(conversation_id);
        }
        self.prepend_older_messages(conversation_id, older, has_more, cx);
    }

    pub fn upsert_message(&mut self, message: Message, cx: &mut Context<Self>) {
        let entry = self
            .by_conversation
            .entry(message.conversation_id.clone())
            .or_default();
        if let Some(existing) = entry.iter_mut().find(|m| m.id == message.id) {
            *existing = message;
        } else {
            entry.push(message);
            entry.sort_by(|a, b| {
                a.sequence_number
                    .cmp(&b.sequence_number)
                    .then_with(|| a.timestamp.cmp(&b.timestamp))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        cx.notify();
    }

    pub fn apply_reaction_event(&mut self, event: &ReactionEvent, cx: &mut Context<Self>) {
        let Some(rows) = self.by_conversation.get_mut(&event.conversation_id) else {
            return;
        };
        let Some(target) = rows.iter_mut().find(|m| m.id == event.message_id) else {
            return;
        };
        let normalized_sender = normalize_account_did(&event.sender_did)
            .unwrap_or_else(|_| event.sender_did.trim().to_string());
        let is_remove = event.action.eq_ignore_ascii_case("remove");

        if is_remove {
            if let Some(senders) = target.reactions.get_mut(&event.emoji) {
                senders.retain(|s| {
                    let norm = normalize_account_did(s).unwrap_or_else(|_| s.trim().to_string());
                    norm != normalized_sender
                });
                if senders.is_empty() {
                    target.reactions.remove(&event.emoji);
                }
            }
        } else {
            let senders = target.reactions.entry(event.emoji.clone()).or_default();
            let already = senders.iter().any(|s| {
                let norm = normalize_account_did(s).unwrap_or_else(|_| s.trim().to_string());
                norm == normalized_sender
            });
            if !already {
                senders.push(normalized_sender);
            }
        }
        cx.notify();
    }

    pub fn set_error(
        &mut self,
        conversation_id: String,
        error: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.loading_conversations.remove(&conversation_id);
        self.error_by_conversation
            .insert(conversation_id, error.into());
        cx.notify();
    }

    pub fn set_reply_target(
        &mut self,
        conversation_id: String,
        target: Message,
        cx: &mut Context<Self>,
    ) {
        self.reply_target_by_conversation
            .insert(conversation_id, target);
        cx.notify();
    }

    pub fn clear_reply_target(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        if self
            .reply_target_by_conversation
            .remove(conversation_id)
            .is_some()
        {
            cx.notify();
        }
    }

    pub fn reply_target(&self, conversation_id: &str) -> Option<&Message> {
        self.reply_target_by_conversation.get(conversation_id)
    }

    pub fn set_highlight(&mut self, message_id: Option<String>, cx: &mut Context<Self>) {
        if self.highlight_message_id != message_id {
            self.highlight_message_id = message_id;
            cx.notify();
        }
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.by_conversation.clear();
        self.loading_conversations.clear();
        self.has_more.clear();
        self.archive_before.clear();
        self.error_by_conversation.clear();
        self.reply_target_by_conversation.clear();
        self.highlight_message_id = None;
        cx.notify();
    }
}

/// Loads the latest page of messages for `conversation_id` via `DesktopEngine`.
pub fn load_conversation_messages(conversation_id: String, cx: &mut App) {
    // The sidebar and command palette can both select a demo room. Its
    // history is already in memory and the temporary engine has none.
    if crate::demo::DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    stores.messages.update(cx, |store, cx| {
        store.set_loading(&conversation_id, true, cx)
    });

    let engine = stores.engine.clone();
    let messages_entity = stores.messages.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine.get_messages(cid_for_task, None, None).await
    });

    cx.spawn(async move |cx| match task.await {
        Ok(Ok(messages)) => {
            cx.update(|cx| {
                let has_more =
                    local_page_has_more(is_channel(&conversation_id, cx), messages.len());
                messages_entity.update(cx, |store, cx| {
                    store.set_messages(conversation_id, messages, has_more, cx)
                });
            });
        }
        Ok(Err(err)) => {
            cx.update(|cx| {
                messages_entity.update(cx, |store, cx| store.set_error(conversation_id, err, cx));
            });
        }
        Err(join_err) => {
            cx.update(|cx| {
                messages_entity.update(cx, |store, cx| {
                    store.set_error(
                        conversation_id,
                        format!("Message load cancelled: {join_err}"),
                        cx,
                    )
                });
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn short_channel_pages_can_continue_until_the_archive_ends(cx: &mut TestAppContext) {
        for size in [0, 1, 49, 50] {
            assert!(local_page_has_more(true, size));
            assert_eq!(
                local_page_has_more(false, size),
                size == DEFAULT_MESSAGE_PAGE_SIZE
            );
        }

        let messages = cx.new(|_| MessageStore::new());
        messages.update(cx, |store, cx| {
            store.set_messages("room".into(), vec![], local_page_has_more(true, 0), cx);
            assert!(store.has_more("room"));
            store.prepend_archive_page("room", vec![], true, Some(27), cx);
            assert_eq!(store.archive_cursor("room"), Some(27));
            assert!(store.has_more("room"));
            store.prepend_archive_page("room", vec![], false, None, cx);
            assert!(!store.has_more("room"));
            assert_eq!(store.archive_cursor("room"), None);
            store.prepend_archive_page("room", vec![], true, Some(20), cx);
            store.set_messages("room".into(), vec![], true, cx);
            assert_eq!(store.archive_cursor("room"), None);
        });
    }
}
