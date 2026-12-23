//! Ephemeral per-conversation typing indicator state backed by `TypingTracker`.

use catmos_desktop_core::{TypingEvent, TypingTracker};
use chrono::Utc;
use gpui::Context;

/// Reactive GPUI store tracking active typers per conversation with 8s TTL expiry.
#[derive(Debug, Default)]
pub struct TypingStore {
    tracker: TypingTracker,
}

impl TypingStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_event(&mut self, event: TypingEvent, cx: &mut Context<Self>) {
        self.tracker.record_event(event, Utc::now());
        cx.notify();
    }

    pub fn prune_expired(&mut self, cx: &mut Context<Self>) -> bool {
        let expired = self.tracker.prune_expired(Utc::now());
        if !expired.is_empty() {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn active_typers(&self, conversation_id: &str) -> Vec<String> {
        self.tracker.active_typers(conversation_id, Utc::now())
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.tracker = TypingTracker::new();
        cx.notify();
    }
}
