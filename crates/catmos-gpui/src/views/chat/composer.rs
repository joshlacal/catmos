//! Message composer (`ComposerView`): multi-line auto-growing IME-safe input via
//! `gpui-kit` (`Enter` sends, `Shift+Enter` newline), throttled `send_typing`,
//! per-conversation draft persistence, `ReplyPreview` strip, staged image preview +
//! alt-text (file picker / drag-and-drop / clipboard paste), and inline `VoiceRecorder`
//! bar with live 50 ms RMS waveform + elapsed timer + raw Ogg/Opus `send_voice`.

mod catalog;
mod image_delivery;
mod voice_delivery;
use image_delivery::Delivery;
use voice_delivery::VoiceDelivery;
mod picker;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::media::{
    IMAGE_PLAINTEXT_MAX_BYTES, PreparedImage, decode_image_to_bgra, prepare_outbound_image,
};
use gpui::{
    AnyElement, App, AppContext, BoxShadow, Context, Entity, ExternalPaths, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement,
    PathPromptOptions, Render, RenderImage, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, Subscription, Task, Window, deferred, div, img, point,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::input::{Enter, Escape, IndentInline, InputEvent, MoveDown, MoveUp, Undo};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::tooltip::Tooltip;

use crate::assets::{CatmosIcon, catmos_icon};
use crate::audio::{RMS_WINDOW_MS, VOICE_MAX_DURATION_MS, VoiceRecorder};
use crate::platform::clipboard;
use crate::runtime;
use crate::state::conversations::extract_message_preview;
use crate::state::{AppStores, ToastKind};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{
    ChatImageCache, bgra_frame_to_render_image, format_duration_ms, render_avatar_badge,
    validate_avatar_url, with_alpha,
};
use crate::views::chat::mentions::{
    MentionCandidate, build_local_mention_candidates, detect_active_mention,
    filter_and_rank_mentions, format_mention_insertion,
};
use crate::views::chat::message_bubble::format_reply_payload;

const TYPING_PULSE_INTERVAL: Duration = Duration::from_millis(3_500);
const TYPING_IDLE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RMS_HISTORY_BARS: usize = 48;
/// Maximum visible height of the floating `@mention` list (~5 compact rows, scrollable).
const MENTION_POPUP_MAX_HEIGHT_PX: f32 = 236.0;

/// Staged outbound image ready for encrypted upload via `DesktopEngine::send_image`.
#[derive(Clone)]
pub struct StagedImage {
    pub prepared: PreparedImage,
    pub render_image: Arc<RenderImage>,
    pub file_name: String,
    // Local review only. Never include the source in PreparedImage or alt text.
    bluemoji_source: Option<String>,
    delivery: Delivery,
}

// Keep unsent photos local to this composer. Never write the image or its
// description to preferences, and never evict another room's work silently.
const PHOTO_DRAFT_BYTES: usize = 32 * 1024 * 1024;
const PHOTO_DRAFT_LIMIT: usize = 32;
const PREVIEW_EDGE: u32 = 192;
const PHOTO_UNDO_WINDOW: Duration = Duration::from_secs(15);

struct RemovedPhoto {
    // Identifies this removal only. Opening or editing a picker changes the
    // attachment revision, but must not extend or discard this Undo window.
    removal_id: u64,
    draft: PhotoDraft,
    _expiry: Task<()>,
}

struct PhotoDraft {
    image: StagedImage,
    description: String,
}

fn normalize_did(did: &str) -> String {
    let bare = did.split('#').next().unwrap_or(did).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

/// Multi-line encrypted message composer with drafts, replies, image staging,
/// and inline day-1 voice recording.
pub struct ComposerView {
    input_state: Entity<TextareaState>,
    alt_text_input: Entity<InputState>,
    staged_image: Option<StagedImage>,
    photo_drafts: HashMap<String, PhotoDraft>,
    removed_photo: Option<RemovedPhoto>,
    picker: Option<picker::Picker>,
    // Invalidate outstanding file dialogs even on a round trip back to the same chat.
    attachment_revision: u64,
    attachment_account: Option<String>,
    account_revision: u64,
    active_conversation_id: Option<String>,
    sending: bool,
    error: Option<String>,
    is_typing_active: bool,
    last_typing_sent_at: Option<Instant>,
    typing_signals: Vec<(String, bool)>,
    _typing_idle_task: Option<Task<()>>,
    voice_recorder: Option<VoiceRecorder>,
    voice_rms_bars: Vec<f32>,
    voice_elapsed_ms: u64,
    voice_delivery: Option<VoiceDelivery>,
    voice_focus: gpui::FocusHandle,
    _voice_poll_task: Option<Task<()>>,
    mention_span: Option<Range<usize>>,
    mention_query: String,
    mention_suggestions: Vec<MentionCandidate>,
    mention_selected_index: usize,
    mention_dismissed_token: Option<(usize, String)>,
    mention_scroll_handle: ScrollHandle,
    last_observed_cursor: usize,
    last_observed_selection: Range<usize>,
    _subscriptions: Vec<Subscription>,
}

impl ComposerView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Message…")
                .auto_grow(1, 6)
                .submit_on_enter(true)
        });
        let alt_text_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Image description (optional)"));

        let stores = AppStores::global(cx).clone();
        let convos_sub = cx.observe_in(&stores.conversations, window, |this, _, window, cx| {
            let prev = this.active_conversation_id.clone();
            this.sync_active_conversation(window, cx);
            if this.active_conversation_id == prev {
                this.refresh_mention_suggestions(window, cx);
            }
        });
        let msgs_sub = cx.observe(&stores.messages, |_, _, cx| cx.notify());
        let quarantine_sub = cx.observe_in(&stores.quarantine, window, |this, _, window, cx| {
            if this.is_disabled(cx) {
                this.removed_photo = None;
                this.close_picker(window);
                this.stop_typing_immediately(cx);
                this.reset_voice(cx);
                this.clear_mention_state(true);
            }
            cx.notify();
        });
        let profiles_sub = cx.observe_in(&stores.profiles, window, |this, _, window, cx| {
            this.refresh_mention_suggestions(window, cx);
            cx.notify();
        });
        let prefs_sub = cx.observe_in(&stores.prefs, window, |this, _, window, cx| {
            if this.attachment_account.as_deref() != Self::draft_account(cx) {
                this.sync_active_conversation(window, cx);
            }
        });
        let auth_sub = cx.observe_in(&stores.auth, window, |this, _, window, cx| {
            this.sync_active_conversation(window, cx);
            this.refresh_mention_suggestions(window, cx);
            cx.notify();
        });
        let input_observe_sub = cx.observe_in(&input_state, window, |this, state, window, cx| {
            let s = state.read(cx);
            let cursor = s.cursor();
            let selection = s.selected_range();
            if cursor != this.last_observed_cursor || selection != this.last_observed_selection {
                this.refresh_mention_suggestions(window, cx);
            }
        });

        let input_sub = cx.subscribe_in(
            &input_state,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.handle_text_changed(window, cx);
                }
                InputEvent::PressEnter {
                    shift: false,
                    secondary: false,
                } => {
                    if this.is_mention_popup_open() {
                        this.accept_selected_mention(window, cx);
                    } else {
                        this.send_current(window, cx);
                    }
                }
                InputEvent::PressEnter {
                    shift: false,
                    secondary: true,
                } => {
                    this.send_current(window, cx);
                }
                InputEvent::PressEnter { shift: true, .. } => {}
                InputEvent::Focus => {
                    this.handle_focus(cx);
                    this.refresh_mention_suggestions(window, cx);
                }
                InputEvent::Blur => {
                    this.stop_typing_immediately(cx);
                    if this.clear_mention_state(false) {
                        cx.notify();
                    }
                }
            },
        );

        let release_in_sub = cx.on_release_in(window, |this, window, cx| {
            this.close_picker(window);
            this.stop_typing_immediately(cx);
            if let Some(recorder) = this.voice_recorder.take() {
                recorder.cancel();
            }
            if let Some(staged) = this.staged_image.take() {
                let _ = window.drop_image(staged.render_image);
            }
        });
        let release_app_sub = cx.on_release(|this, cx| {
            if let Some(picker) = this.picker.take() {
                picker.release(cx);
            }
            if let Some(recorder) = this.voice_recorder.take() {
                recorder.cancel();
            }
            if let Some(staged) = this.staged_image.take() {
                cx.drop_image(staged.render_image, None);
            }
        });

        let mut view = Self {
            input_state,
            alt_text_input,
            staged_image: None,
            photo_drafts: HashMap::new(),
            removed_photo: None,
            picker: None,
            attachment_revision: 0,
            attachment_account: None,
            account_revision: 0,
            active_conversation_id: None,
            sending: false,
            error: None,
            is_typing_active: false,
            last_typing_sent_at: None,
            typing_signals: Vec::new(),
            _typing_idle_task: None,
            voice_recorder: None,
            voice_rms_bars: Vec::new(),
            voice_elapsed_ms: 0,
            voice_delivery: None,
            voice_focus: cx.focus_handle(),
            _voice_poll_task: None,
            mention_span: None,
            mention_query: String::new(),
            mention_suggestions: Vec::new(),
            mention_selected_index: 0,
            mention_dismissed_token: None,
            mention_scroll_handle: ScrollHandle::new(),
            last_observed_cursor: 0,
            last_observed_selection: 0..0,
            _subscriptions: vec![
                convos_sub,
                msgs_sub,
                quarantine_sub,
                profiles_sub,
                auth_sub,
                prefs_sub,
                input_observe_sub,
                input_sub,
                release_in_sub,
                release_app_sub,
            ],
        };
        view.sync_active_conversation(window, cx);
        view
    }

    pub fn text(&self, cx: &App) -> String {
        self.input_state.read(cx).value().to_string()
    }

    pub fn cursor_offset(&self, cx: &App) -> usize {
        self.input_state.read(cx).cursor()
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_active() {
            self.voice_focus.focus(window, cx);
            return;
        }
        self.input_state.update(cx, |state, cx| {
            state.focus(window, cx);
        });
    }

    pub fn is_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.input_state
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    pub fn set_text(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input_state.update(cx, |state, cx| {
            state.set_value(value, window, cx);
        });
        self.handle_text_changed(window, cx);
    }

    /// Sets composer text and positions the collapsed cursor at `cursor_byte` (UTF-8 byte offset),
    /// refreshing draft persistence, typing signals, and local `@mention` suggestions.
    pub fn set_text_and_cursor(
        &mut self,
        value: &str,
        cursor_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = cursor_byte.min(value.len());
        self.input_state.update(cx, |state, cx| {
            state.set_value(value, window, cx);
            state.set_selected_range(clamped..clamped, cx);
        });
        self.handle_text_changed(window, cx);
    }

    pub fn is_mention_popup_open(&self) -> bool {
        self.mention_span.is_some() && !self.mention_suggestions.is_empty()
    }

    /// Whether the popup owns navigation keys. The composer root captures them for every child,
    /// so they must pass through when another input (e.g. alt text) has focus.
    fn mention_popup_takes_keys(&self, window: &Window, cx: &App) -> bool {
        self.is_mention_popup_open()
            && self.is_input_focused(window, cx)
            && !self.input_state.read(cx).is_composing()
    }

    pub fn mention_suggestions(&self) -> &[MentionCandidate] {
        &self.mention_suggestions
    }

    pub fn mention_selected_index(&self) -> usize {
        self.mention_selected_index
    }

    pub fn mention_span(&self) -> Option<Range<usize>> {
        self.mention_span.clone()
    }

    fn clear_mention_state(&mut self, reset_dismissal: bool) -> bool {
        let was_open = self.is_mention_popup_open() || self.mention_span.is_some();
        self.mention_span = None;
        self.mention_query.clear();
        self.mention_suggestions.clear();
        self.mention_selected_index = 0;
        if reset_dismissal {
            self.mention_dismissed_token = None;
        }
        was_open
    }

    /// Recomputes local `@mention` suggestions from the active conversation's
    /// local member roster and cached profiles (STRICT PRIVACY: 100% local, zero network calls).
    fn refresh_mention_suggestions(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (text, cursor, selection) = {
            let input = self.input_state.read(cx);
            (input.value(), input.cursor(), input.selected_range())
        };
        self.last_observed_cursor = cursor;
        self.last_observed_selection = selection.clone();

        // Store updates (an incoming message, a loaded profile) land here while the user may be
        // typing somewhere else, like the alt-text input. `InputEvent::Focus` refreshes again.
        if !self.is_input_focused(window, cx) {
            if self.clear_mention_state(false) {
                cx.notify();
            }
            return;
        }

        if self.is_disabled(cx) || self.voice_active() {
            if self.clear_mention_state(true) {
                cx.notify();
            }
            return;
        }

        // Only show type-ahead suggestions for a collapsed caret (not a non-empty text selection).
        if selection.start != selection.end {
            if self.clear_mention_state(true) {
                cx.notify();
            }
            return;
        }

        let Some(active) = detect_active_mention(text.as_ref(), cursor) else {
            if self.clear_mention_state(true) {
                cx.notify();
            }
            return;
        };

        if self
            .mention_dismissed_token
            .as_ref()
            .is_some_and(|(start, query)| *start == active.range.start && *query == active.query)
        {
            if self.clear_mention_state(false) {
                cx.notify();
            }
            return;
        }
        self.mention_dismissed_token = None;

        let stores = AppStores::global(cx).clone();
        let convos = stores.conversations.read(cx);
        let Some(convo) = convos
            .selected()
            .filter(|c| self.active_conversation_id.as_deref() == Some(c.id.as_str()))
        else {
            if self.clear_mention_state(true) {
                cx.notify();
            }
            return;
        };

        let own_did = stores.auth.read(cx).current_did();
        let profiles = stores.profiles.read(cx);
        let candidates = build_local_mention_candidates(&convo.members, own_did, profiles);
        let suggestions = filter_and_rank_mentions(&candidates, &active.query);

        if suggestions.is_empty() {
            if self.clear_mention_state(false) {
                cx.notify();
            }
            return;
        }

        let query_changed =
            self.mention_query != active.query || self.mention_span.as_ref() != Some(&active.range);
        self.mention_span = Some(active.range);
        self.mention_query = active.query;
        self.mention_suggestions = suggestions;
        if query_changed || self.mention_selected_index >= self.mention_suggestions.len() {
            self.mention_selected_index = 0;
        }
        self.mention_scroll_handle
            .scroll_to_item(self.mention_selected_index);
        cx.notify();
    }

    pub fn move_mention_selection_up(&mut self, cx: &mut Context<Self>) {
        let len = self.mention_suggestions.len();
        if len == 0 {
            return;
        }
        self.mention_selected_index = (self.mention_selected_index + len - 1) % len;
        self.mention_scroll_handle
            .scroll_to_item(self.mention_selected_index);
        cx.notify();
    }

    pub fn move_mention_selection_down(&mut self, cx: &mut Context<Self>) {
        let len = self.mention_suggestions.len();
        if len == 0 {
            return;
        }
        self.mention_selected_index = (self.mention_selected_index + 1) % len;
        self.mention_scroll_handle
            .scroll_to_item(self.mention_selected_index);
        cx.notify();
    }

    pub fn dismiss_mentions(&mut self, cx: &mut Context<Self>) {
        if let Some(span) = self.mention_span.as_ref() {
            self.mention_dismissed_token = Some((span.start, self.mention_query.clone()));
        }
        if self.clear_mention_state(false) {
            cx.notify();
        }
    }

    pub fn accept_selected_mention(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.accept_mention_at(self.mention_selected_index, window, cx)
    }

    /// Replaces the active `@query` span with `@<handle> `, preserves trailing text,
    /// keeps focus in the textarea with the cursor right after the inserted space,
    /// and dismisses the mention popup.
    pub fn accept_mention_at(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(span) = self.mention_span.clone() else {
            return false;
        };
        let Some(candidate) = self.mention_suggestions.get(index).cloned() else {
            return false;
        };

        let inserted = format_mention_insertion(&candidate.handle);
        self.clear_mention_state(true);

        self.input_state.update(cx, |state, cx| {
            state.set_selected_range(span.start..span.end, cx);
            state.replace(inserted, window, cx);
            state.focus(window, cx);
        });
        self.handle_text_changed(window, cx);
        true
    }

    fn handle_composer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.voice_focus.is_focused(window) {
            if event.keystroke.key == "escape"
                && !matches!(self.voice_delivery, Some(VoiceDelivery::Sending(_)))
            {
                cx.stop_propagation();
                self.dismiss_voice(window, cx);
            }
            return;
        }
        // Let attachment shortcuts pass through while suggestions own navigation and acceptance.
        let mods = event.keystroke.modifiers;
        if !self.mention_popup_takes_keys(window, cx) || mods.control || mods.platform || mods.alt {
            return self.attachment_key(event, window, cx);
        }
        match event.keystroke.key.as_str() {
            "up" if !mods.shift => {
                cx.stop_propagation();
                self.move_mention_selection_up(cx);
            }
            "down" if !mods.shift => {
                cx.stop_propagation();
                self.move_mention_selection_down(cx);
            }
            "enter" if !mods.shift => {
                cx.stop_propagation();
                self.accept_selected_mention(window, cx);
            }
            "tab" if !mods.shift => {
                cx.stop_propagation();
                self.accept_selected_mention(window, cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.dismiss_mentions(cx);
            }
            _ => self.attachment_key(event, window, cx),
        }
    }

    fn render_mention_popup(
        &self,
        theme: &CatbirdTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.is_mention_popup_open() {
            return None;
        }
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_bg = theme.active_row_glass();
        let selected_idx = self
            .mention_selected_index
            .min(self.mention_suggestions.len().saturating_sub(1));
        let avatar_cache = ChatImageCache::try_global(cx).cloned();

        let mut list = div()
            .id("composer-mention-list")
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(theme.space_1())
            .max_h(px(MENTION_POPUP_MAX_HEIGHT_PX))
            .overflow_y_scroll()
            .track_scroll(&self.mention_scroll_handle);

        for (idx, candidate) in self.mention_suggestions.iter().enumerate() {
            let is_selected = idx == selected_idx;
            let primary_label = candidate.primary_label();
            let handle_label = format!("@{}", candidate.handle);
            let avatar_img = avatar_cache.as_ref().and_then(|cache| {
                candidate.avatar_url.as_deref().and_then(|raw| {
                    cache
                        .get_avatar(raw)
                        .or_else(|| validate_avatar_url(raw).and_then(|k| cache.get_avatar(&k)))
                })
            });

            let mut text_col = div().flex_1().min_w_0().flex().flex_col().gap(px(1.0));
            if let Some(display_name) = candidate.display_name.as_ref() {
                text_col = text_col
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(display_name.clone()),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(theme.font_size_caption())
                            .text_color(if is_selected {
                                c.accent_text
                            } else {
                                c.text_secondary
                            })
                            .child(handle_label),
                    );
            } else {
                text_col = text_col.child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(theme.font_size_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_primary)
                        .child(handle_label),
                );
            }

            let row = div()
                .id(SharedString::from(format!("composer-mention-row-{idx}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(theme.space_2())
                .px(theme.space_2())
                .py(px(6.0))
                .rounded_xl()
                .cursor_pointer()
                .when(is_selected, |el| el.bg(active_bg))
                .when(!is_selected, |el| el.hover(move |s| s.bg(hover_bg)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _ev, window, cx| {
                        cx.stop_propagation();
                        this.accept_mention_at(idx, window, cx);
                    }),
                )
                .child(render_avatar_badge(
                    avatar_img,
                    &primary_label,
                    &candidate.did,
                    28.0,
                    theme,
                ))
                .child(text_col);

            list = list.child(row);
        }

        Some(
            deferred(
                div()
                    .id("composer-mention-popup")
                    .absolute()
                    .left(theme.space_4())
                    .right(theme.space_4())
                    .bottom_full()
                    .mb(theme.space_1())
                    .max_w(px(380.0))
                    .rounded_2xl()
                    .overflow_hidden()
                    .bg(theme.modal_surface_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    pub fn set_alt_text(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.alt_text_input.update(cx, |state, cx| {
            state.set_value(value, window, cx);
        });
        cx.notify();
    }

    pub fn alt_text(&self, cx: &App) -> String {
        self.alt_text_input.read(cx).value().to_string()
    }

    pub fn staged_image(&self) -> Option<&StagedImage> {
        self.staged_image.as_ref()
    }

    fn voice_active(&self) -> bool {
        self.is_recording_voice() || self.voice_delivery.is_some()
    }

    pub fn is_recording_voice(&self) -> bool {
        self.voice_recorder.is_some()
    }

    pub fn voice_rms_bars(&self) -> &[f32] {
        &self.voice_rms_bars
    }

    pub fn voice_elapsed_ms(&self) -> u64 {
        self.voice_elapsed_ms
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn typing_signals(&self) -> &[(String, bool)] {
        &self.typing_signals
    }

    pub fn is_quarantined(&self, cx: &App) -> bool {
        let Some(cid) = self.active_conversation_id.as_deref() else {
            return false;
        };
        AppStores::global(cx).quarantine.read(cx).get(cid).is_some()
    }

    /// Returns a human-readable reason if the active workspace `#channel` forbids the viewer
    /// from posting (`archived` or `postPolicy != allMembers`).
    pub fn channel_post_block_reason(&self, cx: &App) -> Option<&'static str> {
        let cid = self.active_conversation_id.as_deref()?;
        let stores = AppStores::global(cx);
        let ws_store = stores.workspaces.read(cx);
        let (ws, ch) = ws_store.workspace_for_conversation(cid)?;
        if ch.archived {
            return Some("This channel is archived and read-only.");
        }
        match ch.post_policy {
            catmos_desktop_core::ChannelPostPolicy::AllMembers => None,
            catmos_desktop_core::ChannelPostPolicy::ModeratorsAndAdmins => {
                if matches!(
                    ws.viewer_mls_role,
                    catmos_desktop_core::MemberRole::Admin
                        | catmos_desktop_core::MemberRole::Moderator
                ) {
                    None
                } else {
                    Some("Only workspace moderators and admins can post in this channel.")
                }
            }
            catmos_desktop_core::ChannelPostPolicy::AdminsOnly => {
                if ws.viewer_mls_role == catmos_desktop_core::MemberRole::Admin {
                    None
                } else {
                    Some("Only workspace admins can post in this channel.")
                }
            }
        }
    }

    // Auth and preferences can transition in separate updates. Never load or
    // flush a caption until both stores agree on its owner.
    fn draft_account(cx: &App) -> Option<&str> {
        let stores = AppStores::global(cx);
        let did = stores.auth.read(cx).current_did()?;
        let owner = stores.prefs.read(cx).active_did()?;
        (did == owner || normalize_account_did(did).as_deref().ok() == Some(owner)).then_some(did)
    }

    fn current_draft(&self, cx: &App) -> bool {
        self.attachment_account.is_some()
            && self.attachment_account.as_deref() == Self::draft_account(cx)
            && self.active_conversation_id.is_some()
            && self.active_conversation_id
                == AppStores::global(cx).conversations.read(cx).selected_id
    }

    pub fn is_disabled(&self, cx: &App) -> bool {
        !self.current_draft(cx)
            || self.is_quarantined(cx)
            || self.channel_post_block_reason(cx).is_some()
            || self.uploading_image()
    }

    fn sync_active_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx);
        let conversations = stores.conversations.read(cx);
        let owner = Self::draft_account(cx);
        let same_account = self.attachment_account.as_deref() == owner;
        let next_cid = owner.and(conversations.selected_id.as_ref()).cloned();
        let still_joined = |cid: &str| conversations.items.iter().any(|room| room.id == cid);
        self.photo_drafts
            .retain(|cid, _| same_account && still_joined(cid));
        let keep_photo = same_account
            && self
                .active_conversation_id
                .as_deref()
                .is_some_and(still_joined);
        if same_account && next_cid == self.active_conversation_id {
            return;
        }

        if !same_account {
            // Each edit is already saved with its author. A final flush here
            // would overwrite the incoming account's draft for a shared room.
            self.attachment_account = owner.map(str::to_owned);
            self.account_revision += 1;
            self.sending = false;
            self._typing_idle_task = None;
            self.is_typing_active = false;
            self.last_typing_sent_at = None;
        } else if let Some(prev_cid) = self.active_conversation_id.clone() {
            let current_text = self.input_state.read(cx).value().to_string();
            let draft_val = if current_text.trim().is_empty() {
                None
            } else {
                Some(current_text.as_str())
            };
            let prefs = AppStores::global(cx).prefs.clone();
            prefs.update(cx, |p, cx| p.save_draft(&prev_cid, draft_val, cx));
            self.emit_typing_for(&prev_cid, false, cx);
            if keep_photo && let Some(image) = self.staged_image.take() {
                // Keep just the thumbnail and validated bytes, not a GPU texture.
                let _ = window.drop_image(image.render_image.clone());
                self.photo_drafts.insert(
                    prev_cid,
                    PhotoDraft {
                        image,
                        description: self.alt_text(cx),
                    },
                );
            }
        }

        // Also invalidate file dialogs and picker searches, even on a round trip.
        self.clear_staged_image(window, cx);
        self.reset_voice(cx);
        self.clear_mention_state(true);
        self.error = None;
        self.active_conversation_id = next_cid.clone();
        if let Some(photo) = next_cid
            .as_ref()
            .and_then(|cid| self.photo_drafts.remove(cid))
        {
            self.restore_photo(photo, window, cx);
        }

        let restored = next_cid
            .as_deref()
            .and_then(|cid| AppStores::global(cx).prefs.read(cx).draft_for(cid))
            .unwrap_or_default();
        let placeholder = AppStores::global(cx)
            .conversations
            .read(cx)
            .selected()
            .map(|conversation| super::sidebar::resolve_conversation_title(conversation, cx))
            .filter(|name| !name.is_empty() && name.chars().count() <= 32)
            .map(|name| format!("Message {name}…"))
            .unwrap_or_else(|| "Message…".to_string());
        self.input_state.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            // set_value leaves the caret at byte zero after an empty chat.
            // Resume at the end without triggering typing or saving again.
            let end = restored.len();
            state.set_value(restored, window, cx);
            state.set_selected_range(end..end, cx);
        });
        {
            let input = self.input_state.read(cx);
            self.last_observed_cursor = input.cursor();
            self.last_observed_selection = input.selected_range();
        }
        cx.notify();
    }

    fn handle_focus(&mut self, cx: &mut Context<Self>) {
        if crate::demo::DemoMode::is_active(cx) || self.is_disabled(cx) {
            return;
        }
        let Some(cid) = self.active_conversation_id.clone() else {
            return;
        };
        let engine = AppStores::global(cx).engine.clone();
        runtime::spawn(cx, async move {
            let _ = engine.warm_send_service_auth(Some(cid)).await;
        })
        .detach();
    }

    fn handle_text_changed(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.current_draft(cx) {
            return;
        }
        // Once the caption changes, Undo belongs to the text editor again.
        self.removed_photo = None;
        let Some(cid) = self.active_conversation_id.clone() else {
            return;
        };
        let current = self.input_state.read(cx).value().to_string();
        let draft_val = if current.trim().is_empty() {
            None
        } else {
            Some(current.as_str())
        };
        let prefs = AppStores::global(cx).prefs.clone();
        prefs.update(cx, |p, cx| p.save_draft(&cid, draft_val, cx));

        if self.is_disabled(cx) {
            self.clear_mention_state(true);
            return;
        }

        if current.trim().is_empty() {
            self.stop_typing_immediately(cx);
        } else {
            self.emit_typing_throttled(&cid, cx);
            self.schedule_typing_idle_stop(cid, cx);
        }
        self.refresh_mention_suggestions(window, cx);
        cx.notify();
    }

    fn emit_typing_throttled(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        let now = Instant::now();
        let should_send = !self.is_typing_active
            || self
                .last_typing_sent_at
                .is_none_or(|last| now.saturating_duration_since(last) >= TYPING_PULSE_INTERVAL);
        if should_send {
            self.last_typing_sent_at = Some(now);
            self.emit_typing_for(conversation_id, true, cx);
        }
    }

    fn emit_typing_for(&mut self, conversation_id: &str, is_typing: bool, cx: &mut App) {
        if !is_typing && !self.is_typing_active {
            return;
        }
        self.is_typing_active = is_typing;
        if !is_typing {
            self.last_typing_sent_at = None;
            self._typing_idle_task = None;
        }
        self.typing_signals
            .push((conversation_id.to_string(), is_typing));
        if self.typing_signals.len() > 32 {
            self.typing_signals.remove(0);
        }

        if crate::demo::DemoMode::is_active(cx) {
            return;
        }
        let engine = AppStores::global(cx).engine.clone();
        let cid = conversation_id.to_string();
        runtime::spawn(cx, async move {
            let _ = engine.send_typing(cid, is_typing).await;
        })
        .detach();
    }

    fn stop_typing_immediately(&mut self, cx: &mut App) {
        self._typing_idle_task = None;
        if let Some(cid) = self.active_conversation_id.clone() {
            self.emit_typing_for(&cid, false, cx);
        } else {
            self.is_typing_active = false;
            self.last_typing_sent_at = None;
        }
    }

    fn schedule_typing_idle_stop(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        self._typing_idle_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_IDLE_TIMEOUT).await;
            let _ = this.update(cx, |view, cx| {
                view.emit_typing_for(&conversation_id, false, cx);
            });
        }));
    }

    pub fn clear_reply_target(&mut self, cx: &mut Context<Self>) {
        if let Some(cid) = self.active_conversation_id.as_deref() {
            let messages = AppStores::global(cx).messages.clone();
            messages.update(cx, |m, cx| m.clear_reply_target(cid, cx));
            cx.notify();
        }
    }

    /// Validates, downscales (if needed), decodes to BGRA preview, and stages an image.
    pub fn stage_image_bytes(
        &mut self,
        raw: Vec<u8>,
        file_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.voice_delivery.is_some() {
            return Err("Finish the voice message before attaching an image.".into());
        }
        if self.is_disabled(cx) {
            return Err("Cannot attach images while this conversation is paused.".to_string());
        }
        let prepared =
            prepare_outbound_image(&raw, IMAGE_PLAINTEXT_MAX_BYTES).map_err(|e| e.to_string())?;
        let parked_bytes: usize = self
            .photo_drafts
            .values()
            .map(|draft| draft.image.prepared.data.len())
            .sum();
        if self.photo_drafts.len() >= PHOTO_DRAFT_LIMIT
            || parked_bytes + prepared.data.len() > PHOTO_DRAFT_BYTES
        {
            return Err(
                "Photo drafts are full. Remove an unsent photo in another chat first.".into(),
            );
        }

        // A full-size decoded photo can exceed 150 MB. Retain a small preview
        // for the composer and leave the prepared upload bytes untouched.
        let mut bgra = decode_image_to_bgra(&prepared.data).map_err(|e| e.to_string())?;
        if bgra.width.max(bgra.height) > PREVIEW_EDGE {
            let pixels = bgra
                .into_rgba_image()
                .ok_or("Invalid staged image dimensions.")?;
            let thumb = image::DynamicImage::ImageRgba8(pixels)
                .thumbnail(PREVIEW_EDGE, PREVIEW_EDGE)
                .into_rgba8();
            bgra = catmos_desktop_core::media::BgraFrame {
                width: thumb.width(),
                height: thumb.height(),
                bgra: thumb.into_raw(),
            };
        }
        let render_image = bgra_frame_to_render_image(bgra)
            .ok_or_else(|| "Invalid staged image dimensions.".to_string())?;

        self.removed_photo = None;
        self.cancel_voice_recording(cx);
        self.close_picker(window);
        self.attachment_revision += 1;
        if let Some(prev) = self.staged_image.replace(StagedImage {
            prepared,
            render_image,
            file_name,
            bluemoji_source: None,
            delivery: Delivery::Ready,
        }) {
            let _ = window.drop_image(prev.render_image);
        }
        self.alt_text_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        self.error = None;
        cx.notify();
        Ok(())
    }

    /// Reads an image file from disk (from file picker or drag-and-drop) and stages it.
    pub fn stage_image_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let bytes = std::fs::read(path)
            .map_err(|_| "Couldn’t read this file. Choose another image.".to_string())?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image")
            .to_string();
        self.stage_image_bytes(bytes, name, window, cx)
    }

    pub fn clear_staged_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.removed_photo = None;
        self.close_picker(window);
        self.attachment_revision += 1;
        if let Some(prev) = self.staged_image.take() {
            let _ = window.drop_image(prev.render_image);
        }
        self.alt_text_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    fn remove_attachment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.uploading_image() {
            return;
        }
        let Some(image) = self.staged_image.take() else {
            return;
        };
        let _ = window.drop_image(image.render_image.clone());
        let draft = PhotoDraft {
            image,
            description: self.alt_text(cx),
        };
        self.clear_staged_image(window, cx);
        self.focus_input(window, cx);
        if self.is_disabled(cx) {
            return;
        }
        let removal_id = self.attachment_revision;
        self.removed_photo = Some(RemovedPhoto {
            removal_id,
            draft,
            _expiry: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PHOTO_UNDO_WINDOW).await;
                let _ = this.update(cx, |view, cx| {
                    if view
                        .removed_photo
                        .as_ref()
                        .is_some_and(|photo| photo.removal_id == removal_id)
                    {
                        view.removed_photo = None;
                        cx.notify();
                    }
                });
            }),
        });
        cx.notify();
    }

    fn restore_photo(&mut self, photo: PhotoDraft, window: &mut Window, cx: &mut Context<Self>) {
        self.staged_image = Some(photo.image);
        self.alt_text_input.update(cx, |state, cx| {
            let end = photo.description.len();
            state.set_value(photo.description, window, cx);
            state.set_selected_range(end..end, cx);
        });
    }

    fn undo_remove_photo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(removed) = self.removed_photo.take() else {
            return;
        };
        if !self.sending && !self.is_disabled(cx) && self.staged_image.is_none() {
            self.close_picker(window);
            self.attachment_revision += 1;
            self.error = None;
            self.restore_photo(removed.draft, window, cx);
            self.focus_input(window, cx);
        }
        cx.notify();
    }

    fn attachment_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let mut mods = key.modifiers;
        let draft = self.is_input_focused(window, cx);
        let description = self.alt_text_input.read(cx);
        if !(draft || description.focus_handle(cx).is_focused(window))
            || description.is_composing()
            || self.input_state.read(cx).is_composing()
        {
            return;
        }
        let shortcut = if cfg!(target_os = "macos") {
            std::mem::take(&mut mods.platform)
        } else {
            std::mem::take(&mut mods.control)
        };
        if shortcut
            && mods.shift
            && key.key == "r"
            && !mods.alt
            && !mods.control
            && !mods.platform
            && self.image_needs_review()
        {
            if !event.is_held {
                self.acknowledge_image(window, cx);
            }
        } else if shortcut
            && mods.shift
            && key.key == "e"
            && !mods.alt
            && !mods.control
            && !mods.platform
        {
            if !event.is_held {
                self.toggle_picker(window, cx);
            }
        } else if self.picker.is_some() && key.key == "escape" && !key.modifiers.modified() {
            self.toggle_picker(window, cx);
        } else if shortcut && !mods.modified() && key.key == "o" {
            self.open_image_picker(window, cx);
        } else if self.staged_image.is_some() {
            let shift = std::mem::take(&mut mods.shift);
            if shortcut || mods.modified() {
                return;
            }
            match key.key.as_str() {
                "escape" if !shift => self.remove_attachment(window, cx),
                "escape" if self.photo_reply_conflict(cx) => {
                    self.remove_conflicting_reply(window, cx)
                }
                "tab" if draft && shift => {
                    self.alt_text_input.update(cx, |s, cx| s.focus(window, cx))
                }
                "tab" if !draft && !shift => self.focus_input(window, cx),
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn accepts_picker_result(&self, revision: u64, cx: &App) -> bool {
        revision == self.attachment_revision && !self.sending && !self.is_disabled(cx)
    }

    pub fn open_image_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled(cx) || self.sending {
            return;
        }
        if self.picker.is_some() {
            self.close_picker(window);
            self.focus_input(window, cx);
            cx.notify();
        }
        self.attachment_revision += 1;
        let revision = self.attachment_revision;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from("Attach image")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if !view.accepts_picker_result(revision, cx) {
                            return;
                        }
                        if let Err(err) = view.stage_image_path(&path, window, cx) {
                            view.error = Some(err);
                            cx.notify();
                        }
                    });
                });
            }
        })
        .detach();
    }

    /// Attempts to stage an image or copied image file path from the OS clipboard.
    pub fn paste_image_from_clipboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_disabled(cx) {
            return false;
        }
        cx.read_from_clipboard()
            .is_some_and(|item| self.paste_item(&item, window, cx))
    }

    fn paste_item(
        &mut self,
        item: &gpui::ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_disabled(cx) {
            return false;
        }
        match clipboard::image_as_png(item) {
            Ok(Some(png_bytes)) => {
                if let Err(err) =
                    self.stage_image_bytes(png_bytes, "pasted-image.png".to_string(), window, cx)
                {
                    self.error = Some(err);
                    cx.notify();
                }
                return true;
            }
            Ok(None) => {}
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return true;
            }
        }

        // GPUI falls back to inserting local paths as text when a file paste
        // propagates. Consume the file list even if no image could be staged.
        let mut failure = None;
        for path in clipboard::external_paths(item) {
            match self.stage_image_path(path, window, cx) {
                Ok(()) => return true,
                Err(err) => failure = Some(err),
            }
        }
        if let Some(err) = failure {
            self.error = Some(err);
            cx.notify();
            return true;
        }
        false
    }

    pub fn handle_external_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_disabled(cx) {
            return;
        }
        for path in paths.paths() {
            match self.stage_image_path(path, window, cx) {
                Ok(()) => return,
                Err(err) => {
                    self.error = Some(err);
                    cx.notify();
                }
            }
        }
    }

    // A send can finish after a round trip to a different account. It must
    // never update a new session's messages, errors or pending-send state.
    fn accepts_send_result(&self, revision: u64, cx: &App) -> bool {
        revision == self.account_revision
            && self.attachment_account.is_some()
            && self.attachment_account.as_deref() == Self::draft_account(cx)
    }

    pub fn send_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled(cx) || self.sending || self.picker.is_some() || self.voice_active() {
            return;
        }
        let Some(cid) = self.active_conversation_id.clone() else {
            return;
        };

        // Enter can submit even when the preview has no send button. Keep the
        // draft, reply target and staged photo intact in the temporary session.
        if crate::demo::DemoMode::is_active(cx) {
            return;
        }

        if self.staged_image.is_some() {
            let engine = AppStores::global(cx).engine.clone();
            self.submit_image(window, cx, move |request| async move {
                let prepared = request.prepared;
                engine
                    .send_image(
                        request.room,
                        request.caption,
                        prepared.data,
                        prepared.content_type,
                        prepared.width,
                        prepared.height,
                        request.description,
                    )
                    .await
            });
            return;
        }

        let account_revision = self.account_revision;
        let trimmed = self.text(cx).trim().to_string();
        if trimmed.is_empty() {
            return;
        }

        self.removed_photo = None;
        self.attachment_revision += 1;
        self.error = None;
        self.clear_mention_state(true);
        self.stop_typing_immediately(cx);

        let stores = AppStores::global(cx).clone();
        stores
            .prefs
            .update(cx, |p, cx| p.save_draft(&cid, None, cx));

        let reply_target = stores.messages.read(cx).reply_target(&cid).cloned();
        if reply_target.is_some() {
            stores
                .messages
                .update(cx, |m, cx| m.clear_reply_target(&cid, cx));
        }

        self.input_state
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.alt_text_input
            .update(cx, |state, cx| state.set_value("", window, cx));

        let engine = stores.engine.clone();
        let messages_entity = stores.messages.clone();
        let convos_entity = stores.conversations.clone();
        let ui_entity = stores.ui.clone();

        let payload = match reply_target.as_ref() {
            Some(target) => format_reply_payload(&trimmed, target),
            None => trimmed,
        };

        self.sending = true;
        cx.notify();

        let task = runtime::spawn(cx, async move { engine.send_message(cid, payload).await });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.accepts_send_result(account_revision, cx) {
                    return;
                }
                view.sending = false;
                match outcome {
                    Ok(Ok(msg)) => {
                        let sent_cid = msg.conversation_id.clone();
                        convos_entity.update(cx, |c, cx| {
                            c.apply_incoming_message(&msg, true, cx);
                        });
                        messages_entity.update(cx, |m, cx| m.upsert_message(msg, cx));
                        crate::state::workspaces::refresh_channel_auth_outage(sent_cid, cx);
                    }
                    Ok(Err(err)) => {
                        let friendly = catmos_desktop_core::format_channel_error_for_display(&err);
                        view.error = Some(friendly.clone());
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(format!("Send failed: {friendly}"), ToastKind::Error, cx);
                        });
                    }
                    Err(join_err) => {
                        view.error = Some(format!("Send cancelled: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn start_voice_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::demo::DemoMode::is_active(cx)
            || self.is_disabled(cx)
            || self.sending
            || self.staged_image.is_some()
            || self.voice_active()
        {
            return;
        }
        match VoiceRecorder::start() {
            Ok(recorder) => {
                self.start_voice_recording_with_recorder(recorder, window, cx);
            }
            Err(err) => {
                self.error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    /// Starts inline voice recording with a supplied [`VoiceRecorder`] (used both
    /// internally after `VoiceRecorder::start()` and in headless tests with `PcmWriterSession`).
    pub fn start_voice_recording_with_recorder(
        &mut self,
        recorder: VoiceRecorder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::demo::DemoMode::is_active(cx) || self.staged_image.is_some() {
            recorder.cancel();
            return;
        }
        self.clear_staged_image(window, cx);
        self.clear_mention_state(true);
        self.stop_typing_immediately(cx);
        self.error = None;
        self.voice_rms_bars.clear();
        self.voice_elapsed_ms = 0;
        self.voice_recorder = Some(recorder);
        self.voice_focus.focus(window, cx);

        self._voice_poll_task = Some(cx.spawn(async move |this, cx| {
            let poll_interval = Duration::from_millis(RMS_WINDOW_MS);
            loop {
                cx.background_executor().timer(poll_interval).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let Some(recorder) = view.voice_recorder.as_ref() else {
                            return false;
                        };
                        if let Some(err) = recorder.error() {
                            if let Some(rec) = view.voice_recorder.take() {
                                rec.cancel();
                            }
                            view._voice_poll_task = None;
                            view.error = Some(err.to_string());
                            cx.notify();
                            return false;
                        }
                        let rms = recorder.rms_level().clamp(0.0, 1.0);
                        view.voice_elapsed_ms = recorder.elapsed_ms();
                        view.voice_rms_bars.push(rms);
                        if view.voice_rms_bars.len() > MAX_RMS_HISTORY_BARS {
                            view.voice_rms_bars.remove(0);
                        }
                        let hit_cap = recorder.max_duration_reached();
                        cx.notify();
                        if hit_cap {
                            view.stop_and_send_voice_recording(cx);
                            return false;
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
        cx.notify();
    }
}

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let pill_bg = theme.floating_pill_bg();

        let stores = AppStores::global(cx).clone();
        let disabled = self.is_disabled(cx);
        let quarantined = self.is_quarantined(cx);
        // Return to the draft on completion only if the voice row still owns
        // focus. The user may have started searching or changed conversations.
        if !self.voice_active() && !disabled && self.voice_focus.is_focused(window) {
            cx.defer_in(window, |view, window, cx| {
                if view.voice_focus.is_focused(window) && !view.is_disabled(cx) {
                    view.focus_input(window, cx);
                }
            });
        }
        let reply_target = self
            .active_conversation_id
            .as_deref()
            .and_then(|cid| stores.messages.read(cx).reply_target(cid).cloned());
        let own_norm = stores.auth.read(cx).current_did().map(normalize_did);
        let demo = crate::demo::DemoMode::is_active(cx);
        let photo_conflict = !disabled && self.photo_reply_conflict(cx);
        let can_send = !disabled
            && !photo_conflict
            && !self.image_needs_review()
            && self.picker.is_none()
            && !self.sending
            && !self.voice_active()
            && (!self.input_state.read(cx).value().trim().is_empty()
                || self.staged_image.is_some());

        let mut root = div()
            .id("composer-root")
            .relative()
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .w_full()
            .bg(theme.chat_canvas_bg())
            .font_family(theme.primary_font_family())
            .capture_action(cx.listener(|this, _: &Undo, window, cx| {
                if this.removed_photo.is_some()
                    && this.is_input_focused(window, cx)
                    && !this.input_state.read(cx).is_composing()
                {
                    this.undo_remove_photo(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                if this.mention_popup_takes_keys(window, cx) {
                    this.move_mention_selection_up(cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, window, cx| {
                if this.mention_popup_takes_keys(window, cx) {
                    this.move_mention_selection_down(cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, action: &Enter, window, cx| {
                if this.mention_popup_takes_keys(window, cx) && !action.shift && !action.secondary {
                    this.accept_selected_mention(window, cx);
                    cx.stop_propagation();
                } else if !action.shift
                    && (crate::demo::DemoMode::is_active(cx) || this.photo_reply_conflict(cx))
                    && this.is_input_focused(window, cx)
                    && !this.input_state.read(cx).is_composing()
                {
                    // A propagated submit can fall through to native newline insertion.
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                if this.mention_popup_takes_keys(window, cx) {
                    this.accept_selected_mention(window, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.mention_popup_takes_keys(window, cx) {
                    this.dismiss_mentions(cx);
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(Self::handle_composer_key_down))
            .drag_over::<ExternalPaths>(move |style, _paths, _w, _cx| style.bg(c.accent_soft))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_drop(paths, window, cx);
            }));

        if !disabled
            && !quarantined
            && !self.voice_active()
            && let Some(popup) = self.render_mention_popup(&theme, cx)
        {
            root = root.child(popup);
        }

        if let Some(panel) = self.render_picker(&theme, cx) {
            root = root.child(panel);
        }

        if self.image_needs_review() && !disabled {
            root = root.child(self.image_review_notice(&theme, cx));
        }
        // Channel read-only / postPolicy gating banner
        if let Some(reason) = self.channel_post_block_reason(cx) {
            root = root.child(
                div()
                    .id("composer-post-policy-banner")
                    .mx_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded_xl()
                    .bg(with_alpha(c.warning, 0.14))
                    .border_1()
                    .border_color(with_alpha(c.warning, 0.35))
                    .child(catmos_icon(CatmosIcon::Megaphone, 14.0, c.warning))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_primary)
                            .child(reason),
                    ),
            );
        }

        // Inline error notice
        if let Some(err) = self.error.clone() {
            root = root.child(
                div()
                    .id("composer-error-banner")
                    .debug_selector(|| "composer-error-banner".into())
                    .role(gpui::Role::Status)
                    .aria_label(err.clone())
                    .mx_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_2())
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded_xl()
                    .bg(c.danger_bg)
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                    .child(
                        div()
                            .flex_1()
                            .text_size(theme.font_size_caption())
                            .text_color(c.danger)
                            .child(err),
                    )
                    .child(
                        div()
                            .id("composer-error-dismiss")
                            .role(gpui::Role::Button)
                            .aria_label("Dismiss error")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.error = None;
                                cx.notify();
                            }))
                            .child(catmos_icon(CatmosIcon::X, 13.0, c.danger)),
                    ),
            );
        }

        // ReplyPreview strip cleanly attached above the floating pill
        if let Some(reply) = reply_target {
            let reply_sender =
                if own_norm.as_deref() == Some(normalize_did(&reply.sender_did).as_str()) {
                    "yourself".to_string()
                } else {
                    stores.profiles.read(cx).display_label(&reply.sender_did)
                };
            let reply_snippet = {
                let text = extract_message_preview(Some(&reply.content));
                if !text.is_empty() {
                    text
                } else if reply.image.is_some() {
                    "Photo".to_string()
                } else if reply.audio.is_some() || reply.audio_attachment.is_some() {
                    "Voice message".to_string()
                } else {
                    "Message".to_string()
                }
            };

            root = root.child(
                div()
                    .id("composer-reply-preview")
                    .mx_4()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .rounded_xl()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(hairline)
                    .child(div().w(px(3.0)).flex_shrink_0().bg(c.accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_2())
                            .px(theme.space_3())
                            .py(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(catmos_icon(
                                                CatmosIcon::Reply,
                                                12.0,
                                                c.accent_text,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_caption())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.accent_text)
                                                    .child(format!("Replying to {reply_sender}")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(reply_snippet),
                                    ),
                            )
                            .when(!photo_conflict, |panel| {
                                panel.child(
                                    div()
                                        .id("composer-reply-cancel")
                                        .role(gpui::Role::Button)
                                        .aria_label("Remove reply")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded_full()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.clear_reply_target(cx);
                                        }))
                                        .child(catmos_icon(CatmosIcon::X, 14.0, c.text_secondary)),
                                )
                            }),
                    ),
            );
        }

        if self.removed_photo.is_some() && !disabled {
            let shortcut = if cfg!(target_os = "macos") {
                "⌘Z"
            } else {
                "Ctrl+Z"
            };
            root =
                root.child(
                    div()
                        .mx_4()
                        .flex()
                        .items_center()
                        .justify_between()
                        .pl(theme.space_3())
                        .pr(theme.space_1())
                        .rounded_xl()
                        .bg(theme.modal_surface_bg())
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child(
                            div()
                                .id("composer-remove-status")
                                .role(gpui::Role::Status)
                                .aria_label("Image removed")
                                .child("Image removed"),
                        )
                        .child(
                            div()
                                .id("composer-undo-remove")
                                .debug_selector(|| "composer-undo-remove".into())
                                .role(gpui::Role::Button)
                                .aria_label(format!("Undo image removal ({shortcut})"))
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_h(min_h)
                                .px(theme.space_3())
                                .rounded_full()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_primary)
                                .hover(move |s| s.bg(hover_bg))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.undo_remove_photo(window, cx)
                                }))
                                .child(format!("Undo  {shortcut}")),
                        ),
                );
        }

        // Borrow the prepared payload. A render must not copy up to 10 MB per keystroke.
        if let Some(staged) = self.staged_image.as_ref() {
            let name = staged.file_name.clone();
            let details = format!(
                "{}×{} · {:.0} KB",
                staged.prepared.width,
                staged.prepared.height,
                (staged.prepared.data.len() as f32 / 1024.0).max(1.0)
            );
            let weak_description = cx.weak_entity();
            let description_focused = self
                .alt_text_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);

            let attachment_hint = if self.uploading_image() {
                "Sending…"
            } else if description_focused {
                "Tab to message"
            } else {
                "Shift+Tab to edit"
            };
            let image_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_3())
                    .child(
                        div()
                            .flex_shrink_0()
                            .id("composer-image-preview")
                            .role(gpui::Role::Image)
                            .aria_label(format!("Attached image, {name}, {details}"))
                            .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
                            .w(px(84.))
                            .h(px(84.))
                            .rounded(theme.radius_md())
                            .overflow_hidden()
                            .bg(c.bg_container_high)
                            .child(
                                img(Arc::clone(&staged.render_image))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(staged.file_name.clone()),
                            )
                            .child(Input::new(&self.alt_text_input).disabled(disabled).on_paste(move |item, _window, cx| {
                                if clipboard::external_paths(item).next().is_none() {
                                    return false;
                                }
                                let _ = weak_description.update(cx, |view, cx| {
                                    view.error = Some("Paste text here. To attach a photo, paste it in the message.".into());
                                    cx.notify();
                                });
                                true
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(theme.space_2())
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(details),
                                    )
                                    .child(div().flex_shrink_0().child(attachment_hint)),
                            ),
                    )
                    .when(!self.uploading_image() && !photo_conflict, |panel| panel.child(
                        div()
                            .id("composer-staged-image-remove")
                            .role(gpui::Role::Button)
                            .aria_label("Remove image")
                            .tooltip(|window, cx| {
                                Tooltip::new("Remove image (Esc)").build(window, cx)
                            })
                            .flex_shrink_0()
                            .group("composer-staged-image-remove-grp")
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.remove_attachment(window, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(32.0))
                                    .h(px(32.0))
                                    .rounded_full()
                                    .group_hover("composer-staged-image-remove-grp", move |s| {
                                        s.bg(hover_bg)
                                    })
                                    .child(catmos_icon(CatmosIcon::X, 15.0, c.text_secondary)),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child("Esc"),
                            ),
                    ));
            root = root.child(
                div()
                    .id("composer-staged-image")
                    .debug_selector(|| "composer-staged-image".into())
                    .mx_4()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .child(image_row)
                    .when(photo_conflict, |panel| {
                        panel.child(self.photo_reply_choice(&theme, cx))
                    })
                    .when_some(staged.bluemoji_source.as_ref(), |panel, source| {
                        let label = format!("Source · {source}");
                        panel.child(
                            div()
                                .id("composer-bluemoji-source")
                                .debug_selector(|| "composer-bluemoji-source".into())
                                .role(gpui::Role::Label)
                                .aria_label(label.clone())
                                .min_w_0()
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .child(label),
                        )
                    }),
            );
        }

        let accent_glow = vec![BoxShadow {
            color: with_alpha(c.accent, 0.36),
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(10.0),
            spread_radius: px(0.0),
            inset: false,
        }];

        // Detached floating pill bar: VoiceRecorder mode, Quarantined pill, or Standard Composer
        if let Some(delivery) = self.voice_delivery {
            root = root.child(self.voice_progress(delivery, &theme, cx));
        } else if self.voice_recorder.is_some() {
            let elapsed_label = format_duration_ms(self.voice_elapsed_ms);
            let max_label = format_duration_ms(VOICE_MAX_DURATION_MS);
            let bars: Vec<f32> = if self.voice_rms_bars.is_empty() {
                vec![0.12; 16]
            } else {
                self.voice_rms_bars.clone()
            };
            let rec_dot_glow = vec![BoxShadow {
                color: with_alpha(c.danger, 0.45),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(6.0),
                spread_radius: px(1.0),
                inset: false,
            }];

            root = root.child(
                div()
                    .id("composer-voice-recorder-bar")
                    .track_focus(&self.voice_focus)
                    .mx_4()
                    .mb_4()
                    .mt_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded_2xl()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(with_alpha(c.danger, 0.42))
                    .shadow(theme.floating_shadow())
                    .child(
                        div()
                            .id("composer-voice-cancel")
                            .role(gpui::Role::Button)
                            .aria_label("Cancel voice message")
                            .aria_keyshortcuts("Escape")
                            .group("composer-voice-cancel-grp")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.dismiss_voice(window, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded_full()
                                    .group_hover("composer-voice-cancel-grp", move |s| {
                                        s.bg(hover_bg)
                                    })
                                    .child(catmos_icon(CatmosIcon::X, 16.0, c.text_secondary)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .w(px(8.0))
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(c.danger)
                                    .shadow(rec_dot_glow),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child(elapsed_label),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(c.text_secondary)
                                    .child(format!("/ {max_label}")),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(2.5))
                            .h(px(30.0))
                            .overflow_hidden()
                            .children(bars.into_iter().map(|amp| {
                                let h = (amp.sqrt() * 26.0).clamp(4.0, 26.0);
                                div().w(px(3.0)).h(px(h)).rounded_full().bg(c.accent)
                            })),
                    )
                    .child(
                        div()
                            .id("composer-voice-send")
                            .role(gpui::Role::Button)
                            .aria_label("Send voice message")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.stop_and_send_voice_recording(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded_full()
                                    .bg(theme.bubble_outgoing_gradient())
                                    .shadow(accent_glow)
                                    .child(catmos_icon(CatmosIcon::ArrowUp, 17.0, c.on_accent)),
                            ),
                    ),
            );
        } else if quarantined {
            root = root.child(
                div()
                    .id("composer-quarantined-notice")
                    .debug_selector(|| "composer-quarantined-notice".to_owned())
                    .mx_4()
                    .mb_4()
                    .mt_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_2())
                    .min_h(min_h)
                    .px(theme.space_4())
                    .rounded_2xl()
                    .bg(with_alpha(c.warning, 0.12))
                    .border_1()
                    .border_color(with_alpha(c.warning, 0.30))
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_primary)
                    .child(catmos_icon(CatmosIcon::ShieldAlert, 15.0, c.warning))
                    .child(
                        div()
                            .id("composer-quarantined-text")
                            .debug_selector(|| "composer-quarantined-text".to_owned())
                            .min_w_0()
                            .text_center()
                            .child("Sending paused. See Details above."),
                    ),
            );
        } else {
            const PREVIEW_HINT: &str =
                "Offline preview. Messages aren’t sent. Drafts disappear when you quit.";
            let weak_paste = cx.weak_entity();
            let icon_fg = if disabled {
                with_alpha(c.text_secondary, 0.45)
            } else {
                c.text_secondary
            };

            root = root.child(
                div()
                    .id("composer-floating-pill")
                    .debug_selector(|| "composer-input".to_owned())
                    .mx_4()
                    .mb_4()
                    .mt_2()
                    .flex()
                    .flex_row()
                    .items_end()
                    .gap(px(2.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded_2xl()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .child(
                        div()
                            .id("composer-attach-image")
                            .role(gpui::Role::Button)
                            .aria_label("Attach image")
                            .aria_keyshortcuts(if cfg!(target_os = "macos") {
                                "Meta+O"
                            } else {
                                "Control+O"
                            })
                            .tooltip(|window, cx| {
                                Tooltip::new(if cfg!(target_os = "macos") {
                                    "Attach image (⌘O)"
                                } else {
                                    "Attach image (Ctrl+O)"
                                })
                                .build(window, cx)
                            })
                            .group("composer-attach-image-grp")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.open_image_picker(window, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded_full()
                                    .group_hover("composer-attach-image-grp", move |s| {
                                        s.bg(hover_bg)
                                    })
                                    .child(catmos_icon(CatmosIcon::Image, 18.0, icon_fg)),
                            ),
                    )
                    .when(self.staged_image.is_none(), |pill| {
                        pill.child(
                            div()
                                .id("composer-bluemoji")
                                .role(gpui::Role::Button)
                                .aria_label("Bluemoji image picker")
                                .aria_expanded(self.picker.is_some())
                                .aria_keyshortcuts(if cfg!(target_os = "macos") {
                                    "Meta+Shift+E"
                                } else {
                                    "Control+Shift+E"
                                })
                                .debug_selector(|| "composer-bluemoji".into())
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .w(min_h)
                                .h(min_h)
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .tooltip(|window, cx| {
                                    Tooltip::new(if cfg!(target_os = "macos") {
                                        "Bluemoji (⇧⌘E)"
                                    } else {
                                        "Bluemoji (Ctrl+Shift+E)"
                                    })
                                    .build(window, cx)
                                })
                                .on_click(
                                    cx.listener(|view, _, window, cx| {
                                        view.toggle_picker(window, cx)
                                    }),
                                )
                                .child(catmos_icon(
                                    CatmosIcon::Smile,
                                    18.,
                                    if self.picker.is_some() {
                                        c.accent
                                    } else {
                                        icon_fg
                                    },
                                )),
                        )
                    })
                    .children(
                        (!demo && self.staged_image.is_none()).then_some(
                            div()
                                .id("composer-start-voice")
                                .role(gpui::Role::Button)
                                .aria_label("Record voice message")
                                .group("composer-start-voice-grp")
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .min_w(min_h)
                                .min_h(min_h)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _ev, window, cx| {
                                    this.start_voice_recording(window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .rounded_full()
                                        .group_hover("composer-start-voice-grp", move |s| {
                                            s.bg(hover_bg)
                                        })
                                        .child(catmos_icon(CatmosIcon::Mic, 18.0, icon_fg)),
                                ),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().py(px(4.0)).child(
                            Textarea::new(&self.input_state)
                                .appearance(false)
                                .bordered(false)
                                .disabled(disabled)
                                .on_paste(move |item, window, cx| {
                                    weak_paste
                                        .update(cx, |this, cx| this.paste_item(item, window, cx))
                                        .unwrap_or(false)
                                }),
                        ),
                    )
                    .when(demo, |el| {
                        el.child(
                            div()
                                .id("composer-offline")
                                .debug_selector(|| "composer-offline".to_owned())
                                .role(gpui::Role::Status)
                                .aria_label(PREVIEW_HINT)
                                .tooltip(|window, cx| Tooltip::new(PREVIEW_HINT).build(window, cx))
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .min_h(min_h)
                                .px(theme.space_2())
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .child(if can_send { "Draft only" } else { "Offline" }),
                        )
                    })
                    .children(
                        (!demo).then_some(
                            div()
                                .id("composer-send")
                                .role(gpui::Role::Button)
                                .aria_label(if photo_conflict {
                                    "Choose a photo or reply before sending"
                                } else if self.uploading_image() {
                                    "Sending image"
                                } else if self.image_needs_review() {
                                    "Check this chat before sending again"
                                } else if self.staged_image.is_some() {
                                    "Send image"
                                } else {
                                    "Send message"
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .min_w(min_h)
                                .min_h(min_h)
                                .when(can_send, |button| {
                                    button.cursor_pointer().on_click(cx.listener(
                                        |this, _ev, window, cx| {
                                            this.send_current(window, cx);
                                        },
                                    ))
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .rounded_full()
                                        .when(can_send || self.sending, |el| {
                                            el.bg(theme.bubble_outgoing_gradient())
                                                .shadow(accent_glow)
                                        })
                                        .when(!can_send && !self.sending, |el| el.bg(hover_bg))
                                        .child(catmos_icon(
                                            if self.sending {
                                                CatmosIcon::RefreshCw
                                            } else {
                                                CatmosIcon::ArrowUp
                                            },
                                            17.0,
                                            if can_send || self.sending {
                                                c.on_accent
                                            } else {
                                                with_alpha(c.text_secondary, 0.55)
                                            },
                                        )),
                                ),
                        ),
                    ),
            );
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::PcmWriterSession;
    use catmos_desktop_core::{
        AuthResponse, BrowserOpener, Conversation, DesktopEngine, DesktopPreferences, Message,
    };
    use gpui::{EntityInputHandler, TestAppContext, WindowAppearance};
    use std::collections::HashMap;
    use std::io::Cursor;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    pub(super) fn sample_png() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 120, 220, 255]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    fn convo(id: &str, name: &str) -> Conversation {
        Conversation {
            id: id.to_string(),
            group_id: format!("g-{id}"),
            display_name: name.to_string(),
            description: None,
            members: vec!["did:plc:self00000000000000000000".to_string()],
            last_message: None,
            last_message_at: None,
            unread_count: 0,
            is_group: false,
            avatar_data_url: None,
            conversation_kind: None,
            workspace_binding: None,
            post_policy: None,
        }
    }

    pub(super) fn composer_fixture(cx: &mut TestAppContext) -> (tempfile::TempDir, AppStores) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:self00000000000000000000".to_string(),
                        handle: "self.bsky.social".to_string(),
                        display_name: Some("Self".to_string()),
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.prefs.update(cx, |p, cx| {
                p.set_active_did(Some("did:plc:self00000000000000000000".to_string()), cx);
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(vec![convo("c1", "One"), convo("c2", "Two")], cx);
                c.select(Some("c1".to_string()), cx);
            });
            stores
        });

        (tmp, stores)
    }

    #[gpui::test]
    async fn undo_photo_removal_restores_description_then_yields_to_text_undo(
        cx: &mut TestAppContext,
    ) {
        let (_tmp, _) = composer_fixture(cx);
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.simulate_resize(gpui::size(px(320.), px(520.)));
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| view.focus_input(window, cx));
        });
        visual.refresh().unwrap();
        visual.simulate_keystrokes("h i");
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.stage_image_bytes(sample_png(), "photo.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Blue 🟦", window, cx);
            });
        });
        visual.simulate_keystrokes("escape");
        visual.refresh().unwrap();
        let undo = if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        };
        visual.simulate_keystrokes(undo);
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.is_input_focused(window, cx));
            assert_eq!(view.text(cx), "hi");
            assert_eq!(view.alt_text(cx), "Blue 🟦");
            assert_eq!(view.staged_image().unwrap().prepared.data, sample_png());
            assert!(view.removed_photo.is_none());
        });
        visual.simulate_keystrokes("escape");
        visual.refresh().unwrap();
        let button = visual.debug_bounds("composer-undo-remove").unwrap();
        assert!(button.right() <= px(320.));
        visual.simulate_click(button.center(), gpui::Modifiers::none());
        visual.update(|_, cx| {
            assert_eq!(
                composer.read(cx).staged_image().unwrap().file_name,
                "photo.png"
            );
            assert_eq!(composer.read(cx).alt_text(cx), "Blue 🟦");
        });
        visual.simulate_keystrokes("escape t");
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_eq!(view.text(cx), "hit");
            assert!(view.removed_photo.is_none());
        });
        visual.simulate_keystrokes(undo);
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_ne!(view.text(cx), "hit");
            assert!(view.staged_image().is_none());
        });
    }

    #[gpui::test]
    async fn photo_undo_survives_cancelled_pickers_and_failed_replacement(cx: &mut TestAppContext) {
        let (tmp, _) = composer_fixture(cx);
        let invalid = tmp.path().join("invalid.png");
        std::fs::write(&invalid, b"not an image").unwrap();
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        let (open, emoji, undo, redo) = if cfg!(target_os = "macos") {
            ("cmd-o", "cmd-shift-e", "cmd-z", "cmd-shift-z")
        } else {
            ("ctrl-o", "ctrl-shift-e", "ctrl-z", "ctrl-y")
        };
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| view.focus_input(window, cx));
        });
        visual.refresh().unwrap();
        visual.simulate_keystrokes("h i");
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.stage_image_bytes(sample_png(), "original.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Snowy path", window, cx);
            });
        });
        for step in ["bluemoji", "cancel", "invalid"] {
            visual.simulate_keystrokes("escape");
            if step == "bluemoji" {
                visual.simulate_keystrokes(emoji);
                visual.update(|_, cx| assert!(composer.read(cx).picker.is_some()));
                visual.simulate_keystrokes("c a t escape");
            } else {
                visual.simulate_keystrokes(open);
                assert!(visual.did_prompt_for_paths());
                visual.simulate_path_prompt_response(|_| {
                    (step == "invalid").then(|| vec![invalid.clone()])
                });
            }
            visual.run_until_parked();
            visual.update(|_, cx| {
                let view = composer.read(cx);
                assert_eq!(view.error().is_some(), step == "invalid");
                assert!(
                    view.picker.is_none() && view.removed_photo.is_some(),
                    "{step}"
                );
            });
            visual.simulate_keystrokes(undo);
            visual.update(|_, cx| {
                let view = composer.read(cx);
                assert_eq!(view.text(cx), "hi", "{step}");
                assert_eq!(view.alt_text(cx), "Snowy path", "{step}");
                assert_eq!(view.staged_image().unwrap().file_name, "original.png");
                assert!(view.removed_photo.is_none() && view.error().is_none());
            });
        }
        // Once the photo is back, ordinary text undo/redo belongs to the editor.
        visual.simulate_keystrokes(undo);
        visual.update(|_, cx| assert_ne!(composer.read(cx).text(cx), "hi"));
        visual.simulate_keystrokes(redo);
        visual.update(|_, cx| {
            assert_eq!(composer.read(cx).text(cx), "hi");
            assert_eq!(composer.read(cx).alt_text(cx), "Snowy path");
        });
    }

    #[gpui::test]
    async fn removed_photo_expires_and_never_crosses_room_or_account_boundaries(
        cx: &mut TestAppContext,
    ) {
        let clock = cx.executor();
        let (_tmp, stores) = composer_fixture(cx);
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        for step in ["timeout", "switch", "replace", "account"] {
            visual.update(|window, cx| {
                composer.update(cx, |view, cx| {
                    view.stage_image_bytes(sample_png(), "photo.png".into(), window, cx)
                        .unwrap();
                    view.set_alt_text("Private", window, cx);
                    view.remove_attachment(window, cx);
                    assert!(view.removed_photo.is_some());
                });
            });
            visual.run_until_parked();
            match step {
                "timeout" => {
                    clock.advance_clock(PHOTO_UNDO_WINDOW - Duration::from_secs(1));
                    visual.update(|window, cx| {
                        composer.update(cx, |view, cx| view.toggle_picker(window, cx))
                    });
                    visual.simulate_keystrokes("c a t escape");
                    visual.update(|_, cx| assert!(composer.read(cx).removed_photo.is_some()));
                    clock.advance_clock(Duration::from_secs(2));
                }
                "switch" => {
                    for room in ["c2", "c1"] {
                        visual.update(|_, cx| {
                            stores
                                .conversations
                                .update(cx, |c, cx| c.select(Some(room.into()), cx))
                        });
                        visual.run_until_parked();
                    }
                }
                "replace" => visual.update(|window, cx| {
                    composer.update(cx, |view, cx| {
                        view.stage_image_bytes(sample_png(), "new.png".into(), window, cx)
                            .unwrap();
                    })
                }),
                _ => visual.update(|_, cx| stores.auth.update(cx, |a, cx| a.reset(cx))),
            }
            visual.run_until_parked();
            visual.update(|window, cx| {
                composer.update(cx, |view, cx| {
                    assert!(view.removed_photo.is_none(), "{step}");
                    view.undo_remove_photo(window, cx);
                    assert!(view.alt_text(cx).is_empty());
                    assert_eq!(
                        view.staged_image().map(|img| img.file_name.as_str()),
                        (step == "replace").then_some("new.png")
                    );
                });
            });
        }
    }

    #[gpui::test]
    async fn photo_drafts_follow_their_room_without_reopening_the_source(cx: &mut TestAppContext) {
        let (_tmp, stores) = composer_fixture(cx);
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(512, 256, image::Rgba([20, 120, 220, 255]))
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let original = bytes.into_inner();
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.set_text("Caption 🐈", window, cx);
                view.stage_image_bytes(original.clone(), "a.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Description A", window, cx);
            });
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c2".into()), cx));
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert_eq!(view.text(cx), "");
                assert!(view.staged_image().is_none() && view.alt_text(cx).is_empty());
                view.stage_image_bytes(sample_png(), "b.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Description B", window, cx);
            });
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c1".into()), cx));
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert_eq!(view.text(cx), "Caption 🐈");
                assert_eq!(view.cursor_offset(cx), "Caption 🐈".len());
                assert_eq!(view.alt_text(cx), "Description A");
                assert_eq!(view.alt_text_input.read(cx).cursor(), "Description A".len());
                let photo = view.staged_image().unwrap();
                assert_eq!(photo.file_name, "a.png");
                assert_eq!(photo.prepared.data, original);
                assert_eq!(photo.prepared.width, 512);
                assert_eq!(photo.render_image.size(0).width.0, PREVIEW_EDGE as i32);
                view.remove_attachment(window, cx);
            });
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c2".into()), cx));
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_eq!(view.staged_image().unwrap().file_name, "b.png");
            assert_eq!(view.alt_text(cx), "Description B");
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c1".into()), cx));
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert!(view.staged_image().is_none() && view.alt_text(cx).is_empty());
            assert_eq!(view.text(cx), "Caption 🐈");
        });
    }

    const PASTE: &str = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };

    #[gpui::test]
    async fn file_paste_rejected_by_photo_limit_preserves_the_room_draft(cx: &mut TestAppContext) {
        let (tmp, stores) = composer_fixture(cx);
        let path = tmp.path().join("replacement.png");
        std::fs::write(&path, sample_png()).unwrap();
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.set_text("Keep my caption", window, cx);
                view.stage_image_bytes(sample_png(), "original.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Blue square", window, cx);
                for index in 0..PHOTO_DRAFT_LIMIT {
                    view.photo_drafts.insert(
                        format!("other-{index}"),
                        PhotoDraft {
                            image: view.staged_image().unwrap().clone(),
                            description: index.to_string(),
                        },
                    );
                }
                view.focus_input(window, cx);
                view.input_state
                    .update(cx, |state, cx| state.set_selected_range(8..15, cx));
            });
            cx.write_to_clipboard(gpui::ClipboardItem::from(
                gpui::ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![path])),
            ));
        });
        visual.refresh().unwrap();
        visual.simulate_keystrokes(PASTE);
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert_eq!(view.text(cx), "Keep my caption");
            assert_eq!(view.input_state.read(cx).selected_range(), 8..15);
            assert!(view.is_input_focused(window, cx));
            assert!(view.error().unwrap().contains("Photo drafts are full"));
            assert_eq!(view.staged_image().unwrap().file_name, "original.png");
            assert_eq!(view.alt_text(cx), "Blue square");
            assert_eq!(
                stores.prefs.read(cx).draft_for("c1").as_deref(),
                Some("Keep my caption")
            );
        });
        for id in ["c2", "c1"] {
            visual.update(|_, cx| {
                stores
                    .conversations
                    .update(cx, |rooms, cx| rooms.select(Some(id.into()), cx));
            });
            visual.run_until_parked();
        }
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_eq!(view.text(cx), "Keep my caption");
            assert_eq!(view.staged_image().unwrap().file_name, "original.png");
            assert_eq!(view.alt_text(cx), "Blue square");
        });
    }

    #[gpui::test]
    async fn file_paste_handles_unreadable_files_and_keeps_plain_text_paste(
        cx: &mut TestAppContext,
    ) {
        let (tmp, _stores) = composer_fixture(cx);
        let missing = tmp.path().join("private-missing.png");
        let valid = tmp.path().join("valid.png");
        std::fs::write(&valid, sample_png()).unwrap();
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor("Caption: ", 9, window, cx);
            });
            // Finder can supply both a file and a text representation of its path.
            let mut item = gpui::ClipboardItem::new_string(missing.display().to_string());
            item.entries
                .push(gpui::ClipboardEntry::ExternalPaths(ExternalPaths(
                    smallvec::smallvec![missing.clone()],
                )));
            cx.write_to_clipboard(item);
        });
        visual.refresh().unwrap();
        visual.simulate_keystrokes(PASTE);
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("composer-error-banner").is_some());
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_eq!(view.text(cx), "Caption: ");
            assert!(view.staged_image().is_none());
            assert!(!view.error().unwrap().contains("private-missing"));
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("example.png".into()));
        });
        visual.simulate_keystrokes(PASTE);
        visual.update(|_, cx| {
            assert_eq!(composer.read(cx).text(cx), "Caption: example.png");
            cx.write_to_clipboard(gpui::ClipboardItem::from(
                gpui::ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![
                    missing, valid
                ])),
            ));
        });
        visual.simulate_keystrokes(PASTE);
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert_eq!(view.text(cx), "Caption: example.png");
            assert_eq!(view.staged_image().unwrap().file_name, "valid.png");
            assert!(view.error().is_none());
            assert!(
                view.alt_text_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
        });

        // A second Paste lands in the description, which receives focus after staging.
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| view.set_alt_text("Blue sky", window, cx));
        });
        visual.simulate_keystrokes(PASTE);
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_eq!(view.alt_text(cx), "Blue sky");
            assert!(view.error().unwrap().contains("Paste text"));
            assert_eq!(view.staged_image().unwrap().file_name, "valid.png");
            assert_eq!(view.text(cx), "Caption: example.png");
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("Clouds".into()));
        });
        visual.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        visual.simulate_keystrokes(PASTE);
        visual.update(|_, cx| assert_eq!(composer.read(cx).alt_text(cx), "Clouds"));
    }

    #[gpui::test]
    async fn full_photo_drafts_do_not_evict_or_replace_an_existing_photo(cx: &mut TestAppContext) {
        let (_tmp, _stores) = composer_fixture(cx);
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.stage_image_bytes(sample_png(), "original.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Keep this", window, cx);
                for index in 0..PHOTO_DRAFT_LIMIT {
                    view.photo_drafts.insert(
                        format!("other-{index}"),
                        PhotoDraft {
                            image: view.staged_image().unwrap().clone(),
                            description: index.to_string(),
                        },
                    );
                }
                let result =
                    view.stage_image_bytes(sample_png(), "replacement.png".into(), window, cx);
                assert!(result.unwrap_err().contains("Photo drafts are full"));
                assert_eq!(view.staged_image().unwrap().file_name, "original.png");
                assert_eq!(view.alt_text(cx), "Keep this");
                assert_eq!(view.photo_drafts.len(), PHOTO_DRAFT_LIMIT);
            });
        });
    }

    #[gpui::test]
    async fn account_switch_keeps_each_caption_with_its_owner_in_the_same_room(
        cx: &mut TestAppContext,
    ) {
        let (tmp, stores) = composer_fixture(cx);
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        let path = tmp.path().join("late.png");
        std::fs::write(&path, sample_png()).unwrap();
        let original = visual.update(|_, cx| stores.auth.read(cx).user.clone().unwrap());
        let mut other = original.clone();
        other.did = "did:plc:other0000000000000000000".to_string();
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.set_text("First caption", window, cx);
                view.stage_image_bytes(sample_png(), "first.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("First description", window, cx);
                view.open_image_picker(window, cx);
            });
        });

        // Authentication can change before preferences or the room list catch up.
        let first_session = visual.update(|_, cx| {
            let revision = composer.read(cx).account_revision;
            assert!(composer.read(cx).accepts_send_result(revision, cx));
            stores
                .auth
                .update(cx, |auth, cx| auth.set_user(other.clone(), cx));
            // Even before the observers run, send and import must be disabled.
            assert!(composer.read(cx).is_disabled(cx));
            assert!(!composer.read(cx).accepts_send_result(revision, cx));
            revision
        });
        visual.run_until_parked();
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert_eq!(view.text(cx), "");
                assert!(view.alt_text(cx).is_empty() && view.staged_image().is_none());
                assert!(view.is_disabled(cx));
                assert!(
                    view.stage_image_bytes(sample_png(), "stale.png".into(), window, cx)
                        .is_err()
                );
            });
            stores.prefs.update(cx, |prefs, cx| {
                prefs.set_active_did(Some(other.did.clone()), cx);
                prefs.save_draft("c1", Some("Second caption"), cx);
            });
        });
        visual.run_until_parked();
        visual.simulate_path_prompt_response(|_| Some(vec![path]));
        visual.run_until_parked();
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert_eq!(view.text(cx), "Second caption");
                assert!(view.staged_image().is_none());
                assert!(!view.is_disabled(cx));
                view.set_text("Edited second caption", window, cx);
            });
            stores
                .auth
                .update(cx, |auth, cx| auth.set_user(original.clone(), cx));
            stores.prefs.update(cx, |prefs, cx| {
                prefs.set_active_did(Some(original.did.clone()), cx)
            });
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert_eq!(view.text(cx), "First caption");
            assert!(!view.accepts_send_result(first_session, cx));
            assert!(view.staged_image().is_none());
            assert_eq!(
                stores.prefs.read(cx).draft_for("c1").as_deref(),
                Some("First caption")
            );
            stores.auth.update(cx, |auth, cx| auth.reset(cx));
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert!(composer.read(cx).text(cx).is_empty());
            stores.prefs.update(cx, |prefs, cx| {
                prefs.set_active_did(Some(other.did.clone()), cx)
            });
            stores
                .auth
                .update(cx, |auth, cx| auth.set_user(other.clone(), cx));
        });
        visual.run_until_parked();
        visual.update(|_, cx| assert_eq!(composer.read(cx).text(cx), "Edited second caption"));
    }

    #[gpui::test]
    async fn photo_drafts_are_forgotten_on_room_removal_and_account_reset(cx: &mut TestAppContext) {
        let (_tmp, stores) = composer_fixture(cx);
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        for reset_account in [false, true] {
            visual.update(|window, cx| {
                composer.update(cx, |view, cx| {
                    view.stage_image_bytes(sample_png(), "private.png".into(), window, cx)
                        .unwrap();
                    view.set_alt_text("Private", window, cx);
                });
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some("c2".into()), cx));
            });
            visual.run_until_parked();
            visual.update(|_, cx| {
                assert_eq!(composer.read(cx).photo_drafts.len(), 1);
                if reset_account {
                    stores.auth.update(cx, |a, cx| a.reset(cx));
                } else {
                    stores.conversations.update(cx, |c, cx| {
                        c.set_conversations(vec![convo("c2", "Two")], cx)
                    });
                }
            });
            visual.run_until_parked();
            visual.update(|_, cx| {
                assert!(composer.read(cx).photo_drafts.is_empty());
                stores.conversations.update(cx, |c, cx| {
                    c.set_conversations(vec![convo("c1", "One"), convo("c2", "Two")], cx);
                    c.select(Some("c1".into()), cx);
                });
            });
            visual.run_until_parked();
            visual.update(|_, cx| {
                let view = composer.read(cx);
                assert!(view.staged_image().is_none() && view.alt_text(cx).is_empty());
            });
        }
    }

    #[gpui::test]
    async fn image_picker_review_and_cancel_keep_the_draft(cx: &mut TestAppContext) {
        let (tmp, stores) = composer_fixture(cx);
        let path = tmp.path().join("winter.png");
        std::fs::write(&path, sample_png()).unwrap();
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.set_text("Caption", window, cx);
                view.focus_input(window, cx);
            });
        });
        visual.refresh().unwrap();
        let open = if cfg!(target_os = "macos") {
            "cmd-o"
        } else {
            "ctrl-o"
        };
        visual.simulate_keystrokes(open);
        assert!(visual.did_prompt_for_paths());
        visual.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        visual.run_until_parked();
        visual.update(|window, cx| {
            assert_eq!(
                composer.read(cx).staged_image().unwrap().file_name,
                "winter.png"
            );
            assert!(
                composer
                    .read(cx)
                    .alt_text_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            composer.update(cx, |view, cx| view.set_alt_text("Blue square", window, cx));
        });
        // Cancelling the system dialog must leave the original selection alone.
        visual.simulate_keystrokes(open);
        visual.simulate_path_prompt_response(|_| None);
        visual.run_until_parked();
        visual.simulate_keystrokes("tab");
        visual.update(|window, cx| assert!(composer.read(cx).is_input_focused(window, cx)));
        visual.simulate_keystrokes("shift-tab");
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(
                view.alt_text_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert_eq!(view.alt_text(cx), "Blue square");
            assert!(view.staged_image().is_some());
        });
        visual.simulate_keystrokes("escape");
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.is_input_focused(window, cx));
            assert!(view.staged_image().is_none());
            assert!(view.alt_text(cx).is_empty());
            assert_eq!(view.text(cx), "Caption");
            assert_eq!(
                stores.prefs.read(cx).draft_for("c1").as_deref(),
                Some("Caption")
            );
        });

        // A dialog opened in c1 cannot attach after a c1 → c2 → c1 round trip.
        visual.simulate_keystrokes(open);
        for cid in ["c2", "c1"] {
            visual.update(|_, cx| {
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some(cid.into()), cx))
            });
            visual.run_until_parked();
        }
        visual.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        visual.run_until_parked();
        visual.update(|window, cx| {
            assert!(composer.read(cx).staged_image().is_none());
            composer.update(cx, |view, cx| {
                view.stage_image_path(&path, window, cx).unwrap();
                view.set_alt_text("Private description", window, cx);
                view.open_image_picker(window, cx);
            });
            stores.auth.update(cx, |a, cx| a.reset(cx));
        });
        visual.run_until_parked();
        visual.simulate_path_prompt_response(|_| Some(vec![path]));
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert!(composer.read(cx).staged_image().is_none());
            assert!(composer.read(cx).alt_text(cx).is_empty());
        });
    }

    #[gpui::test]
    async fn composer_persists_drafts_handles_reply_image_staging_clipboard_and_voice_cancel(
        cx: &mut TestAppContext,
    ) {
        let (tmp, stores) = composer_fixture(cx);
        let (composer, visual_cx) = cx.add_window_view(ComposerView::new);

        // 1. Draft persistence across conversation switches + typing dispatch.
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| view.set_text("Draft for c1", window, cx));
            assert_eq!(composer.read(cx).text(cx), "Draft for c1");
            assert_eq!(
                composer.read(cx).typing_signals(),
                &[("c1".to_string(), true)]
            );
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c2".to_string()), cx));
        });
        visual_cx.refresh().unwrap();

        visual_cx.update(|window, cx| {
            assert_eq!(composer.read(cx).text(cx), "");
            assert_eq!(
                composer.read(cx).typing_signals(),
                &[("c1".to_string(), true), ("c1".to_string(), false)]
            );
            composer.update(cx, |view, cx| view.set_text("Draft for c2", window, cx));
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c1".to_string()), cx));
        });
        visual_cx.refresh().unwrap();

        visual_cx.update(|window, cx| {
            assert_eq!(composer.read(cx).text(cx), "Draft for c1");

            // 2. Reply target + send clears draft, input, reply target, and emits is_typing=false.
            stores.messages.update(cx, |m, cx| {
                m.set_reply_target(
                    "c1".to_string(),
                    Message {
                        id: "m-target".to_string(),
                        conversation_id: "c1".to_string(),
                        sender_did: "did:plc:alice0000000000000000000".to_string(),
                        sender_handle: "alice.bsky.social".to_string(),
                        content: "Hello!".to_string(),
                        timestamp: "2026-12-23T12:00:00Z".to_string(),
                        sequence_number: 1,
                        status: "delivered".to_string(),
                        is_own: Some(false),
                        message_type: "text".to_string(),
                        image: None,
                        audio: None,
                        audio_attachment: None,
                        embed: None,
                        reaction: None,
                        reactions: HashMap::new(),
                        collapsed_by_local_block: false,
                    },
                    cx,
                );
            });
            composer.update(cx, |view, cx| view.send_current(window, cx));
            assert_eq!(composer.read(cx).text(cx), "");
            assert!(stores.prefs.read(cx).draft_for("c1").is_none());
            assert!(stores.messages.read(cx).reply_target("c1").is_none());

            // 3. Clipboard image paste stages PNG and alt text cleanly.
            let png = sample_png();
            clipboard::copy_image_bytes(cx, png.clone()).expect("write png to clipboard");
            let pasted =
                composer.update(cx, |view, cx| view.paste_image_from_clipboard(window, cx));
            assert!(pasted);
            let staged = composer
                .read(cx)
                .staged_image()
                .expect("staged image present");
            assert_eq!(staged.prepared.width, 8);
            assert_eq!(staged.prepared.height, 8);
            composer.update(cx, |view, cx| view.set_alt_text("Blue square", window, cx));
            assert_eq!(composer.read(cx).alt_text(cx), "Blue square");

            // 4. Drag-and-drop ExternalPaths replaces staged image cleanly.
            let drop_path = tmp.path().join("dropped.png");
            std::fs::write(&drop_path, &png).expect("write dropped png");
            let ext = ExternalPaths(smallvec::smallvec![drop_path]);
            composer.update(cx, |view, cx| view.handle_external_drop(&ext, window, cx));
            assert_eq!(
                composer
                    .read(cx)
                    .staged_image()
                    .map(|s| s.file_name.as_str()),
                Some("dropped.png")
            );

            // 5. Recording cannot silently discard a photo, even if a stale
            // microphone action arrives after staging.
            let blocked = PcmWriterSession::start(48_000, 1).expect("test recorder");
            let path = blocked.temp_pcm_path();
            composer.update(cx, |view, cx| {
                view.start_voice_recording_with_recorder(
                    VoiceRecorder::from_session(blocked),
                    window,
                    cx,
                );
                assert!(!view.is_recording_voice() && !path.exists());
                assert_eq!(view.staged_image().unwrap().file_name, "dropped.png");
                view.remove_attachment(window, cx);
            });

            let session = PcmWriterSession::start(48_000, 1).expect("start pcm session");
            let pcm_path = session.temp_pcm_path();
            assert!(pcm_path.exists());
            composer.update(cx, |view, cx| {
                view.start_voice_recording_with_recorder(
                    VoiceRecorder::from_session(session),
                    window,
                    cx,
                );
            });
            assert!(composer.read(cx).is_recording_voice());
            assert!(composer.read(cx).staged_image().is_none());

            composer.update(cx, |view, cx| view.cancel_voice_recording(cx));
            assert!(!composer.read(cx).is_recording_voice());
            assert!(
                !pcm_path.exists(),
                "cancelling voice recorder must unlink 0700 temp PCM file"
            );

            // 6. Quarantined conversation disables composer immediately.
            stores.quarantine.update(cx, |q, cx| {
                q.set_quarantine(
                    "c1".to_string(),
                    catmos_desktop_core::QuarantineStateView {
                        reason_tag: "fork_detected".to_string(),
                        since_ms: 1_734_950_000_000,
                        suspected_dids: vec![],
                    },
                    cx,
                );
            });
            assert!(composer.read(cx).is_disabled(cx));
        });
        visual_cx.refresh().unwrap();
    }

    fn test_profile(
        did: &str,
        handle: &str,
        display_name: Option<&str>,
    ) -> catmos_desktop_core::ProfileView {
        catmos_desktop_core::ProfileView {
            did: did.to_string(),
            handle: handle.to_string(),
            display_name: display_name.map(ToOwned::to_owned),
            avatar: None,
        }
    }

    #[gpui::test]
    async fn composer_local_mentions_keyboard_navigation_acceptance_and_privacy(
        cx: &mut TestAppContext,
    ) {
        use crate::theme::{AccentPalette, ThemeScheme};

        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let self_did = "did:plc:self00000000000000000000";
        let alice_did = "did:plc:alice0000000000000000000";
        let malice_did = "did:plc:malice000000000000000000";
        let bob_did = "did:plc:bob000000000000000000000";
        let carol_did = "did:plc:carol0000000000000000000";
        let dave_did = "did:plc:dave00000000000000000000";
        let erin_did = "did:plc:erin00000000000000000000";
        let empty_did = "did:plc:empty0000000000000000000";
        let raw_did = "did:plc:rawdid000000000000000000";
        let uncached_did = "did:plc:uncached0000000000000000";
        let outsider_did = "did:plc:outsider0000000000000000";

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: self_did.to_string(),
                        handle: "self.bsky.social".to_string(),
                        display_name: Some("Self".to_string()),
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.prefs.update(cx, |p, cx| {
                p.set_active_did(Some(self_did.to_string()), cx);
            });
            stores.profiles.update(cx, |p, cx| {
                p.upsert_many(
                    vec![
                        test_profile(self_did, "self.bsky.social", Some("Self")),
                        test_profile(alice_did, "alice.bsky.social", Some("Alice")),
                        test_profile(malice_did, "malice.bsky.social", Some("Malice")),
                        test_profile(bob_did, "bob.bsky.social", Some("Bob")),
                        test_profile(carol_did, "carol.bsky.social", Some("Carol")),
                        test_profile(dave_did, "dave.bsky.social", Some("Dave")),
                        test_profile(erin_did, "erin.bsky.social", None),
                        test_profile(empty_did, "", Some("Empty Handle")),
                        test_profile(raw_did, raw_did, Some("Unresolved")),
                        test_profile(outsider_did, "outsider.bsky.social", Some("Outsider")),
                    ],
                    cx,
                );
            });

            let mut c1 = convo("c1", "Encrypted Group");
            c1.is_group = true;
            c1.members = vec![
                self_did.to_string(),
                alice_did.to_string(),
                malice_did.to_string(),
                bob_did.to_string(),
                carol_did.to_string(),
                dave_did.to_string(),
                erin_did.to_string(),
                empty_did.to_string(),
                raw_did.to_string(),
                uncached_did.to_string(),
            ];
            let mut c2 = convo("c2", "Other DM");
            c2.members = vec![self_did.to_string(), outsider_did.to_string()];

            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(vec![c1, c2], cx);
                c.select(Some("c1".to_string()), cx);
            });
            stores
        });

        let (composer, visual_cx) = cx.add_window_view(ComposerView::new);
        visual_cx.refresh().unwrap();

        // 1. Bare `@` shows all 6 eligible local members (never self, outsider, empty/raw/uncached).
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor("@", 1, window, cx);
            });
            let view = composer.read(cx);
            assert!(view.is_mention_popup_open());
            let handles: Vec<&str> = view
                .mention_suggestions()
                .iter()
                .map(|m| m.handle.as_str())
                .collect();
            assert_eq!(handles.len(), 6);
            assert!(!handles.contains(&"self.bsky.social"));
            assert!(!handles.contains(&"outsider.bsky.social"));
            assert!(handles.contains(&"alice.bsky.social"));
            assert!(handles.contains(&"erin.bsky.social"));
        });
        // Render scrollable popup (>5 rows) across all 3 theme schemes.
        for (scheme, accent) in [
            (ThemeScheme::Light, AccentPalette::Catbird),
            (ThemeScheme::Dim, AccentPalette::Aurora),
            (ThemeScheme::TrueBlack, AccentPalette::Twilight),
        ] {
            visual_cx.update(|_, cx| {
                CatbirdTheme::set_scheme(cx, scheme);
                CatbirdTheme::set_accent(cx, accent);
            });
            visual_cx.refresh().unwrap();
        }

        // 2. Mid-word / email does NOT trigger popup.
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.set_text_and_cursor("email alice@bsky.social", 23, window, cx);
            });
            assert!(!composer.read(cx).is_mention_popup_open());
        });

        // 3. Query `@ali` ranks prefix (`alice.bsky.social`) before substring (`malice.bsky.social`).
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor("Hi @ali", 7, window, cx);
            });
            let view = composer.read(cx);
            assert!(view.is_mention_popup_open());
            let handles: Vec<&str> = view
                .mention_suggestions()
                .iter()
                .map(|m| m.handle.as_str())
                .collect();
            assert_eq!(handles, vec!["alice.bsky.social", "malice.bsky.social"]);
            assert_eq!(view.mention_selected_index(), 0);
        });
        visual_cx.refresh().unwrap();

        // 4. Real GPUI keyboard dispatch: Down moves highlight to index 1, Enter accepts WITHOUT sending!
        visual_cx.simulate_keystrokes("down");
        visual_cx.update(|_, cx| {
            assert_eq!(composer.read(cx).mention_selected_index(), 1);
            assert!(composer.read(cx).is_mention_popup_open());
        });
        visual_cx.simulate_keystrokes("up");
        visual_cx.update(|_, cx| {
            assert_eq!(composer.read(cx).mention_selected_index(), 0);
        });
        visual_cx.simulate_keystrokes("down");
        visual_cx.simulate_keystrokes("enter");
        visual_cx.update(|window, cx| {
            let view = composer.read(cx);
            assert!(
                !view.is_mention_popup_open(),
                "popup must close after Enter accepts mention"
            );
            assert!(
                !view.sending,
                "Enter must accept mention rather than sending the message"
            );
            assert_eq!(view.text(cx), "Hi @malice.bsky.social ");
            assert_eq!(view.cursor_offset(cx), "Hi @malice.bsky.social ".len());
            assert!(
                view.is_input_focused(window, cx),
                "textarea must keep focus after accepting mention"
            );
        });

        // 5. Tab accepts mid-string UTF-8 mention while preserving trailing text & cursor offset.
        let mid_utf8 = "🎉 Hey @ali check this";
        let cursor_after_ali = mid_utf8.find(" check").unwrap();
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor(mid_utf8, cursor_after_ali, window, cx);
            });
            assert!(composer.read(cx).is_mention_popup_open());
        });
        visual_cx.refresh().unwrap();
        visual_cx.simulate_keystrokes("tab");
        visual_cx.update(|window, cx| {
            let view = composer.read(cx);
            assert!(!view.is_mention_popup_open());
            assert_eq!(view.text(cx), "🎉 Hey @alice.bsky.social  check this");
            assert_eq!(view.cursor_offset(cx), "🎉 Hey @alice.bsky.social ".len());
            assert!(view.is_input_focused(window, cx));
        });

        // 6. Escape dismisses popup without altering `@query` text, and editing reopens it.
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor("@bob", 4, window, cx);
            });
            assert!(composer.read(cx).is_mention_popup_open());
        });
        visual_cx.refresh().unwrap();
        visual_cx.simulate_keystrokes("escape");
        visual_cx.update(|_, cx| {
            let view = composer.read(cx);
            assert!(!view.is_mention_popup_open());
            assert_eq!(view.text(cx), "@bob");
        });

        // 7. Clicking / accepting an explicit row index inserts `@<handle> ` and closes popup.
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor("(@car", 5, window, cx);
            });
            assert!(composer.read(cx).is_mention_popup_open());
            let accepted = composer.update(cx, |view, cx| view.accept_mention_at(0, window, cx));
            assert!(accepted);
            let view = composer.read(cx);
            assert!(!view.is_mention_popup_open());
            assert_eq!(view.text(cx), "(@carol.bsky.social ");
            assert_eq!(view.cursor_offset(cx), "(@carol.bsky.social ".len());
        });

        // 8. Switching conversations resets popup and scopes local suggestions to the new conversation.
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.set_text_and_cursor("@", 1, window, cx);
            });
            assert!(composer.read(cx).is_mention_popup_open());
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c2".to_string()), cx));
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|window, cx| {
            assert!(!composer.read(cx).is_mention_popup_open());
            composer.update(cx, |view, cx| {
                view.set_text_and_cursor("@", 1, window, cx);
            });
            let handles: Vec<&str> = composer
                .read(cx)
                .mention_suggestions()
                .iter()
                .map(|m| m.handle.as_str())
                .collect();
            assert_eq!(handles, vec!["outsider.bsky.social"]);
        });
    }

    #[gpui::test]
    async fn attachment_shortcuts_work_while_completing_a_mention(cx: &mut TestAppContext) {
        let (_tmp, stores) = composer_fixture(cx);
        let alice = "did:plc:alice0000000000000000000";
        cx.update(|cx| {
            stores.profiles.update(cx, |profiles, cx| {
                profiles.upsert_many(
                    vec![test_profile(alice, "alice.bsky.social", Some("Alice"))],
                    cx,
                );
            });
            let mut room = convo("c1", "One");
            room.members.push(alice.to_string());
            stores.conversations.update(cx, |rooms, cx| {
                rooms.set_conversations(vec![room], cx);
                rooms.select(Some("c1".into()), cx);
            });
        });
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.focus_input(window, cx);
                view.set_text_and_cursor("Hi @ali", 7, window, cx);
            });
        });
        visual.refresh().unwrap();
        visual.run_until_parked();
        let (open, emoji) = if cfg!(target_os = "macos") {
            ("cmd-o", "cmd-shift-e")
        } else {
            ("ctrl-o", "ctrl-shift-e")
        };
        // A platform preedit can itself match a mention. Shortcuts must not steal its focus.
        visual.update(|window, cx| {
            let input = composer.read(cx).input_state.clone();
            input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(Some(4..7), "ali", Some(3..3), window, cx);
            });
        });
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.is_mention_popup_open());
            assert!(!view.mention_popup_takes_keys(window, cx));
        });
        visual.simulate_keystrokes(emoji);
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.is_input_focused(window, cx));
            assert!(view.picker.is_none());
            let input = view.input_state.clone();
            assert!(input.read(cx).is_composing());
            input.update(cx, |state, cx| state.unmark_text(window, cx));
        });
        visual.update(|_, cx| assert!(composer.read(cx).is_mention_popup_open()));
        visual.simulate_keystrokes(open);
        assert!(
            visual.did_prompt_for_paths(),
            "mention popup blocked image chooser"
        );
        visual.simulate_path_prompt_response(|_| None);
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert_eq!(composer.read(cx).text(cx), "Hi @ali");
            assert!(composer.read(cx).is_mention_popup_open());
        });
        visual.simulate_keystrokes(emoji);
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.picker.is_some(), "mention popup blocked Bluemoji");
            assert!(!view.is_input_focused(window, cx));
            assert!(!view.is_mention_popup_open());
        });
        visual.simulate_keystrokes("escape");
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert_eq!(view.text(cx), "Hi @ali");
                view.stage_image_bytes(sample_png(), "photo.png".into(), window, cx)
                    .unwrap();
                view.set_alt_text("Blue square", window, cx);
                view.focus_input(window, cx);
            });
        });
        visual.refresh().unwrap();
        visual.run_until_parked();
        visual.update(|_, cx| assert!(composer.read(cx).is_mention_popup_open()));
        visual.simulate_keystrokes("shift-tab");
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(
                view.alt_text_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert_eq!(view.alt_text(cx), "Blue square");
            assert_eq!(view.text(cx), "Hi @ali");
        });
        visual.simulate_keystrokes("tab");
        visual.update(|_, cx| assert!(composer.read(cx).is_mention_popup_open()));
        visual.simulate_keystrokes("escape");
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert!(!view.is_mention_popup_open());
            assert!(view.staged_image().is_some());
            assert_eq!(view.text(cx), "Hi @ali");
        });
    }

    #[gpui::test]
    async fn mention_popup_stays_closed_and_ignores_keys_while_alt_text_input_is_focused(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let self_did = "did:plc:self00000000000000000000";
        let alice_did = "did:plc:alice0000000000000000000";
        let own_user = AuthResponse {
            did: self_did.to_string(),
            handle: "self.bsky.social".to_string(),
            display_name: Some("Self".to_string()),
            avatar: None,
            granted_scopes: vec![],
            approving_member_did: None,
        };

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores
                .auth
                .update(cx, |a, cx| a.set_user(own_user.clone(), cx));
            stores.prefs.update(cx, |p, cx| {
                p.set_active_did(Some(self_did.to_string()), cx);
            });
            stores.profiles.update(cx, |p, cx| {
                p.upsert_many(
                    vec![test_profile(alice_did, "alice.bsky.social", Some("Alice"))],
                    cx,
                );
            });
            let mut c1 = convo("c1", "Group");
            c1.members = vec![self_did.to_string(), alice_did.to_string()];
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(vec![c1], cx);
                c.select(Some("c1".to_string()), cx);
            });
            stores
        });

        let (composer, visual_cx) = cx.add_window_view(ComposerView::new);
        visual_cx.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.stage_image_bytes(sample_png(), "photo.png".to_string(), window, cx)
                    .expect("stage image");
                view.focus_input(window, cx);
                view.set_text_and_cursor("Hi @ali", 7, window, cx);
            });
            assert!(composer.read(cx).is_mention_popup_open());
        });
        visual_cx.refresh().unwrap();
        visual_cx.run_until_parked();

        let alt_focused = |window: &Window, cx: &App| {
            let alt_text_input = composer.read(cx).alt_text_input.clone();
            alt_text_input.read(cx).focus_handle(cx).is_focused(window)
        };

        // 1. A key that arrives before the textarea's blur is handled belongs to the alt-text input.
        visual_cx.update(|window, cx| {
            let alt_text_input = composer.read(cx).alt_text_input.clone();
            alt_text_input.update(cx, |state, cx| state.focus(window, cx));
            assert!(composer.read(cx).is_mention_popup_open());
            window.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
            assert_eq!(composer.read(cx).text(cx), "Hi @ali");
            assert!(alt_focused(window, cx));
        });
        visual_cx.refresh().unwrap();
        visual_cx.run_until_parked();
        visual_cx.update(|_, cx| assert!(!composer.read(cx).is_mention_popup_open()));

        // 2. Conversation, profile, and auth updates must not reopen the popup.
        visual_cx.update(|_, cx| stores.conversations.update(cx, |_, cx| cx.notify()));
        visual_cx.run_until_parked();
        visual_cx.update(|_, cx| assert!(!composer.read(cx).is_mention_popup_open()));
        visual_cx.update(|_, cx| stores.profiles.update(cx, |_, cx| cx.notify()));
        visual_cx.run_until_parked();
        visual_cx.update(|_, cx| assert!(!composer.read(cx).is_mention_popup_open()));
        visual_cx.update(|_, cx| {
            stores
                .auth
                .update(cx, |a, cx| a.set_user(own_user.clone(), cx));
        });
        visual_cx.run_until_parked();
        visual_cx.update(|_, cx| assert!(!composer.read(cx).is_mention_popup_open()));

        // 3. Navigation keys leave the draft and the alt-text focus alone.
        for key in ["down", "up", "enter"] {
            visual_cx.simulate_keystrokes(key);
            visual_cx.update(|window, cx| {
                assert_eq!(
                    composer.read(cx).text(cx),
                    "Hi @ali",
                    "{key} changed the draft"
                );
                assert!(alt_focused(window, cx), "{key} moved focus");
            });
        }

        // 4. Returning to the textarea brings the suggestions back, and Tab accepts again.
        visual_cx.update(|window, cx| {
            composer.update(cx, |view, cx| view.focus_input(window, cx));
        });
        visual_cx.refresh().unwrap();
        visual_cx.run_until_parked();
        visual_cx.update(|_, cx| assert!(composer.read(cx).is_mention_popup_open()));
        visual_cx.simulate_keystrokes("tab");
        visual_cx.update(|_, cx| {
            assert_eq!(composer.read(cx).text(cx), "Hi @alice.bsky.social ");
        });
    }
}
