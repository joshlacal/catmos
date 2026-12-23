//! Per-conversation quarantine state store (`fork_detected:{cid}` / `needs_rejoin`).

use std::collections::HashMap;

use catmos_desktop_core::QuarantineStateView;
use gpui::Context;

/// Reactive GPUI store tracking quarantined conversations.
#[derive(Debug, Default)]
pub struct QuarantineStore {
    pub by_conversation: HashMap<String, QuarantineStateView>,
}

impl QuarantineStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_quarantine(
        &mut self,
        conversation_id: String,
        state: QuarantineStateView,
        cx: &mut Context<Self>,
    ) {
        self.by_conversation.insert(conversation_id, state);
        cx.notify();
    }

    pub fn clear_quarantine(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        if self.by_conversation.remove(conversation_id).is_some() {
            cx.notify();
        }
    }

    pub fn get(&self, conversation_id: &str) -> Option<&QuarantineStateView> {
        self.by_conversation.get(conversation_id)
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        if !self.by_conversation.is_empty() {
            self.by_conversation.clear();
            cx.notify();
        }
    }
}
