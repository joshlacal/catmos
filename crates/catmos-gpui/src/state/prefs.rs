//! Persistent UI preferences, drafts, read cursors, and onboarding state (`PrefsState`).

use std::collections::HashMap;
use std::sync::Arc;

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::{DesktopEngine, DesktopPreferences};
use gpui::Context;

use crate::theme::{AccentPalette, CatbirdTheme, ContrastMode, DensityMode, ThemeScheme};

const DEFAULT_DID_BUCKET: &str = "_default";

fn normalize_bucket(did: Option<&str>) -> String {
    match did.map(str::trim).filter(|s| !s.is_empty()) {
        Some(did) => normalize_account_did(did).unwrap_or_else(|_| did.to_string()),
        None => DEFAULT_DID_BUCKET.to_string(),
    }
}

/// Reactive GPUI store backed by `DesktopEngine::prefs()` (`<data_dir>/ui-state/`).
pub struct PrefsState {
    engine: Arc<DesktopEngine>,
    prefs: DesktopPreferences,
    active_did: Option<String>,
    drafts: HashMap<String, String>,
    cursors: HashMap<String, String>,
}

impl PrefsState {
    pub fn new(engine: Arc<DesktopEngine>) -> Self {
        let prefs = engine.prefs().load_preferences();
        Self {
            engine,
            prefs,
            active_did: None,
            drafts: HashMap::new(),
            cursors: HashMap::new(),
        }
    }

    pub fn preferences(&self) -> &DesktopPreferences {
        &self.prefs
    }

    pub fn active_did(&self) -> Option<&str> {
        self.active_did.as_deref()
    }

    pub fn set_active_did(&mut self, did: Option<String>, cx: &mut Context<Self>) {
        let normalized = did.and_then(|d| {
            let trimmed = d.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(normalize_account_did(trimmed).unwrap_or_else(|_| trimmed.to_string()))
            }
        });
        if self.active_did != normalized {
            self.active_did = normalized;
            self.drafts.clear();
            self.cursors.clear();
            cx.notify();
        }
    }

    fn persist_and_sync_theme(&self, cx: &mut Context<Self>) {
        if let Err(err) = self.engine.prefs().save_preferences(&self.prefs) {
            tracing::warn!("failed to persist desktop preferences: {err}");
        }
        CatbirdTheme::apply_preferences(cx, &self.prefs, None);
    }

    pub fn set_scheme(&mut self, scheme: ThemeScheme, cx: &mut Context<Self>) {
        let next = scheme.as_pref_str().to_string();
        if self.prefs.scheme != next {
            self.prefs.scheme = next;
            self.persist_and_sync_theme(cx);
            cx.notify();
        }
    }

    pub fn set_accent(&mut self, accent: AccentPalette, cx: &mut Context<Self>) {
        let next = accent.as_str().to_string();
        if self.prefs.accent != next {
            self.prefs.accent = next;
            self.persist_and_sync_theme(cx);
            cx.notify();
        }
    }

    pub fn set_contrast(&mut self, contrast: ContrastMode, cx: &mut Context<Self>) {
        let next = contrast.as_str().to_string();
        if self.prefs.contrast != next {
            self.prefs.contrast = next;
            self.persist_and_sync_theme(cx);
            cx.notify();
        }
    }

    pub fn set_density(&mut self, density: DensityMode, cx: &mut Context<Self>) {
        let next = density.as_str().to_string();
        if self.prefs.density != next {
            self.prefs.density = next;
            self.persist_and_sync_theme(cx);
            cx.notify();
        }
    }

    pub fn is_pinned(&self, conversation_id: &str) -> bool {
        let bucket = normalize_bucket(self.active_did.as_deref());
        self.prefs
            .pinned_by_did
            .get(&bucket)
            .is_some_and(|ids| ids.iter().any(|id| id == conversation_id))
    }

    pub fn toggle_pin(&mut self, conversation_id: &str, cx: &mut Context<Self>) -> bool {
        let bucket = normalize_bucket(self.active_did.as_deref());
        let entry = self.prefs.pinned_by_did.entry(bucket.clone()).or_default();
        let pinned_now = if let Some(pos) = entry.iter().position(|id| id == conversation_id) {
            entry.remove(pos);
            false
        } else {
            entry.push(conversation_id.to_string());
            true
        };
        if entry.is_empty() {
            self.prefs.pinned_by_did.remove(&bucket);
        }
        let _ = self.engine.prefs().save_preferences(&self.prefs);
        cx.notify();
        pinned_now
    }

    pub fn is_muted(&self, conversation_id: &str) -> bool {
        let bucket = normalize_bucket(self.active_did.as_deref());
        self.prefs
            .muted_by_did
            .get(&bucket)
            .is_some_and(|ids| ids.iter().any(|id| id == conversation_id))
    }

    pub fn toggle_mute(&mut self, conversation_id: &str, cx: &mut Context<Self>) -> bool {
        let bucket = normalize_bucket(self.active_did.as_deref());
        let entry = self.prefs.muted_by_did.entry(bucket.clone()).or_default();
        let muted_now = if let Some(pos) = entry.iter().position(|id| id == conversation_id) {
            entry.remove(pos);
            false
        } else {
            entry.push(conversation_id.to_string());
            true
        };
        if entry.is_empty() {
            self.prefs.muted_by_did.remove(&bucket);
        }
        let _ = self.engine.prefs().save_preferences(&self.prefs);
        cx.notify();
        muted_now
    }

    pub fn set_notifications_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.prefs.notifications_enabled != enabled {
            self.prefs.notifications_enabled = enabled;
            let _ = self.engine.prefs().save_preferences(&self.prefs);
            cx.notify();
        }
    }

    pub fn set_notification_previews(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.prefs.notification_previews != show {
            self.prefs.notification_previews = show;
            let _ = self.engine.prefs().save_preferences(&self.prefs);
            cx.notify();
        }
    }

    pub fn set_keep_in_tray(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.prefs.keep_in_tray != keep {
            self.prefs.keep_in_tray = keep;
            let _ = self.engine.prefs().save_preferences(&self.prefs);
            crate::platform::lifecycle::sync_lifecycle_with_preferences(cx, &self.prefs);
            cx.notify();
        }
    }

    pub fn draft_for(&self, conversation_id: &str) -> Option<String> {
        if let Some(cached) = self.drafts.get(conversation_id) {
            return Some(cached.clone());
        }
        let did = self.active_did.as_deref()?;
        self.engine.prefs().load_draft(did, conversation_id)
    }

    pub fn save_draft(
        &mut self,
        conversation_id: &str,
        draft: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        match draft.filter(|s| !s.is_empty()) {
            Some(text) => {
                self.drafts
                    .insert(conversation_id.to_string(), text.to_string());
            }
            None => {
                self.drafts.remove(conversation_id);
            }
        }
        if let Some(did) = self.active_did.as_deref() {
            let _ = self.engine.prefs().save_draft(did, conversation_id, draft);
        }
        cx.notify();
    }

    pub fn cursor_for(&self, conversation_id: &str) -> Option<String> {
        if let Some(cached) = self.cursors.get(conversation_id) {
            return Some(cached.clone());
        }
        let did = self.active_did.as_deref()?;
        self.engine.prefs().load_cursor(did, conversation_id)
    }

    pub fn save_cursor(&mut self, conversation_id: &str, cursor: &str, cx: &mut Context<Self>) {
        self.cursors
            .insert(conversation_id.to_string(), cursor.to_string());
        if let Some(did) = self.active_did.as_deref() {
            let _ = self
                .engine
                .prefs()
                .save_cursor(did, conversation_id, cursor);
        }
        cx.notify();
    }

    pub fn is_welcome_completed(&self, did: &str) -> bool {
        self.engine.prefs().is_welcome_completed(did)
    }

    pub fn set_welcome_completed(
        &mut self,
        did: &str,
        completed: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.engine.prefs().set_welcome_completed(did, completed)?;
        cx.notify();
        Ok(())
    }
}
