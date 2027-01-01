//! Conversation list, active selection, unread counts, and live WebSocket connection status.

use std::collections::HashSet;

use catmos_desktop_core::{Conversation, Message, WsConnectionStatus};
use gpui::{App, Context};

use super::AppStores;
use crate::runtime;

/// Unwraps structured JSON message payloads into a single-line preview string so raw JSON
/// never leaks into sidebar rows.
pub fn extract_message_preview(content: Option<&str>) -> String {
    let Some(raw) = content else {
        return String::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        if let Some(text) = parsed
            .get("text")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return text.to_string();
        }
        if let Some(text) = parsed
            .get("content")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return text.to_string();
        }
        if let Some(kind) = parsed
            .get("embed")
            .and_then(|e| e.get("type"))
            .and_then(|v| v.as_str())
        {
            return match kind {
                "image" => "Photo".to_string(),
                "audio" => "Voice message".to_string(),
                "gif" => "GIF".to_string(),
                "post" => "Shared post".to_string(),
                "link" => "Shared link".to_string(),
                _ => trimmed.to_string(),
            };
        }
    }
    trimmed.to_string()
}

/// Reactive GPUI store for conversations and WebSocket status.
#[derive(Debug)]
pub struct ConversationStore {
    pub items: Vec<Conversation>,
    pub selected_id: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub connection_status: WsConnectionStatus,
    pub filter_query: String,
}

impl Default for ConversationStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ConversationStore {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            selected_id: None,
            loading: false,
            error: None,
            connection_status: WsConnectionStatus::Disconnected,
            filter_query: String::new(),
        }
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        if loading {
            self.error = None;
        }
        cx.notify();
    }

    pub fn set_conversations(&mut self, raw: Vec<Conversation>, cx: &mut Context<Self>) {
        let mut seen = HashSet::new();
        let mut deduped: Vec<Conversation> = raw
            .into_iter()
            .filter(|c| seen.insert(c.id.clone()))
            .map(|mut c| {
                if let Some(preview) = c.last_message.as_deref() {
                    let clean = extract_message_preview(Some(preview));
                    c.last_message = if clean.is_empty() { None } else { Some(clean) };
                }
                c
            })
            .collect();
        deduped.sort_by(|a, b| b.last_message_at.cmp(&a.last_message_at));
        self.items = deduped;
        self.loading = false;
        self.error = None;
        if let Some(selected) = self.selected_id.as_deref()
            && !self.items.iter().any(|c| c.id == selected)
        {
            self.selected_id = None;
        }
        cx.notify();
    }

    pub fn set_error(&mut self, err: impl Into<String>, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = Some(err.into());
        cx.notify();
    }

    pub fn select(&mut self, conversation_id: Option<String>, cx: &mut Context<Self>) {
        if let Some(id) = conversation_id.as_deref()
            && let Some(convo) = self.items.iter_mut().find(|c| c.id == id)
        {
            convo.unread_count = 0;
        }
        self.selected_id = conversation_id;
        cx.notify();
    }

    pub fn selected(&self) -> Option<&Conversation> {
        let id = self.selected_id.as_deref()?;
        self.items.iter().find(|c| c.id == id)
    }

    pub fn apply_incoming_message(
        &mut self,
        message: &Message,
        is_own: bool,
        cx: &mut Context<Self>,
    ) {
        let is_selected = self.selected_id.as_deref() == Some(message.conversation_id.as_str());
        if let Some(convo) = self
            .items
            .iter_mut()
            .find(|c| c.id == message.conversation_id)
        {
            let preview = if message.image.is_some() && message.content.trim().is_empty() {
                "Photo".to_string()
            } else if (message.audio.is_some() || message.audio_attachment.is_some())
                && message.content.trim().is_empty()
            {
                "Voice message".to_string()
            } else {
                extract_message_preview(Some(&message.content))
            };
            if !preview.is_empty() {
                convo.last_message = Some(preview);
            }
            convo.last_message_at = Some(message.timestamp.clone());
            if !is_own && !is_selected {
                convo.unread_count = convo.unread_count.saturating_add(1);
            }
            self.items
                .sort_by(|a, b| b.last_message_at.cmp(&a.last_message_at));
            cx.notify();
        }
    }

    pub fn clear_unread(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        if let Some(convo) = self.items.iter_mut().find(|c| c.id == conversation_id)
            && convo.unread_count != 0
        {
            convo.unread_count = 0;
            cx.notify();
        }
    }

    pub fn set_connection_status(&mut self, status: WsConnectionStatus, cx: &mut Context<Self>) {
        if self.connection_status != status {
            self.connection_status = status;
            cx.notify();
        }
    }

    pub fn set_filter_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.filter_query != query {
            self.filter_query = query;
            cx.notify();
        }
    }

    pub fn total_unread(&self) -> u32 {
        self.items
            .iter()
            .fold(0u32, |acc, c| acc.saturating_add(c.unread_count))
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.items.clear();
        self.selected_id = None;
        self.loading = false;
        self.error = None;
        self.connection_status = WsConnectionStatus::Disconnected;
        self.filter_query.clear();
        cx.notify();
    }
}

/// Syncs with the servers and updates `ConversationStore`. For something the user did; react to
/// a change event with [`reload_conversations`] instead.
pub fn refresh_conversations(cx: &mut App) {
    load_conversations(true, cx);
}

/// Updates `ConversationStore` from the conversations already on this Mac.
pub fn reload_conversations(cx: &mut App) {
    load_conversations(false, cx);
}

fn load_conversations(sync_first: bool, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores
        .conversations
        .update(cx, |store, cx| store.set_loading(true, cx));

    let engine = stores.engine.clone();
    let conversations_entity = stores.conversations.clone();
    let task = runtime::spawn(cx, async move {
        if sync_first {
            engine.get_conversations().await
        } else {
            engine.get_local_conversations().await
        }
    });

    cx.spawn(async move |cx| match task.await {
        Ok(Ok(items)) => {
            cx.update(|cx| {
                conversations_entity.update(cx, |store, cx| store.set_conversations(items, cx));
            });
        }
        Ok(Err(err)) => {
            cx.update(|cx| {
                conversations_entity.update(cx, |store, cx| store.set_error(err, cx));
            });
        }
        Err(join_err) => {
            cx.update(|cx| {
                conversations_entity.update(cx, |store, cx| {
                    store.set_error(format!("Conversation refresh cancelled: {join_err}"), cx)
                });
            });
        }
    })
    .detach();
}
