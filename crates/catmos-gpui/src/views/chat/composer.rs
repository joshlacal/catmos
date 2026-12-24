//! Message composer (`ComposerView`): multi-line auto-growing IME-safe input via
//! `gpui-kit` (`Enter` sends, `Shift+Enter` newline), throttled `send_typing`,
//! per-conversation draft persistence, `ReplyPreview` strip, staged image preview +
//! alt-text (file picker / drag-and-drop / clipboard paste), and inline `VoiceRecorder`
//! bar with live 50 ms RMS waveform + elapsed timer + raw Ogg/Opus `send_voice`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::media::{
    IMAGE_PLAINTEXT_MAX_BYTES, PreparedImage, decode_image_to_bgra, prepare_outbound_image,
};
use gpui::{
    App, AppContext, BoxShadow, Context, Entity, ExternalPaths, FontWeight, InteractiveElement,
    IntoElement, ObjectFit, ParentElement, PathPromptOptions, Render, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, div, img, point,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::audio::{RMS_WINDOW_MS, VOICE_MAX_DURATION_MS, VoiceRecorder};
use crate::platform::clipboard;
use crate::runtime;
use crate::state::conversations::extract_message_preview;
use crate::state::{AppStores, ToastKind};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{bgra_frame_to_render_image, format_duration_ms, with_alpha};
use crate::views::chat::message_bubble::format_reply_payload;

const TYPING_PULSE_INTERVAL: Duration = Duration::from_millis(3_500);
const TYPING_IDLE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RMS_HISTORY_BARS: usize = 48;

/// Staged outbound image ready for encrypted upload via `DesktopEngine::send_image`.
#[derive(Clone)]
pub struct StagedImage {
    pub prepared: PreparedImage,
    pub render_image: Arc<RenderImage>,
    pub file_name: String,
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
    voice_encoding: bool,
    _voice_poll_task: Option<Task<()>>,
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
            cx.new(|cx| InputState::new(window, cx).placeholder("Add alt text (optional)"));

        let stores = AppStores::global(cx).clone();
        let convos_sub = cx.observe_in(&stores.conversations, window, |this, _, window, cx| {
            this.sync_active_conversation(window, cx);
        });
        let msgs_sub = cx.observe(&stores.messages, |_, _, cx| cx.notify());
        let quarantine_sub = cx.observe(&stores.quarantine, |this, _, cx| {
            if this.is_disabled(cx) {
                this.stop_typing_immediately(cx);
                this.cancel_voice_recording(cx);
            }
            cx.notify();
        });
        let profiles_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());

        let input_sub = cx.subscribe_in(
            &input_state,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.handle_text_changed(cx);
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.send_current(window, cx);
                }
                InputEvent::PressEnter { shift: true, .. } => {}
                InputEvent::Focus => {
                    this.handle_focus(cx);
                }
                InputEvent::Blur => {
                    this.stop_typing_immediately(cx);
                }
            },
        );

        let release_in_sub = cx.on_release_in(window, |this, window, cx| {
            this.stop_typing_immediately(cx);
            if let Some(recorder) = this.voice_recorder.take() {
                recorder.cancel();
            }
            if let Some(staged) = this.staged_image.take() {
                let _ = window.drop_image(staged.render_image);
            }
        });
        let release_app_sub = cx.on_release(|this, cx| {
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
            voice_encoding: false,
            _voice_poll_task: None,
            _subscriptions: vec![
                convos_sub,
                msgs_sub,
                quarantine_sub,
                profiles_sub,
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

    pub fn set_text(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input_state.update(cx, |state, cx| {
            state.set_value(value, window, cx);
        });
        self.handle_text_changed(cx);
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

    pub fn is_disabled(&self, cx: &App) -> bool {
        self.active_conversation_id.is_none() || self.is_quarantined(cx)
    }

    fn sync_active_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_cid = AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone();
        if next_cid == self.active_conversation_id {
            return;
        }

        // Flush previous conversation's draft and typing indicator.
        if let Some(prev_cid) = self.active_conversation_id.clone() {
            let current_text = self.input_state.read(cx).value().to_string();
            let draft_val = if current_text.trim().is_empty() {
                None
            } else {
                Some(current_text.as_str())
            };
            let prefs = AppStores::global(cx).prefs.clone();
            prefs.update(cx, |p, cx| p.save_draft(&prev_cid, draft_val, cx));
            self.emit_typing_for(&prev_cid, false, cx);
        }

        self.clear_staged_image(window, cx);
        self.cancel_voice_recording(cx);
        self.error = None;
        self.active_conversation_id = next_cid.clone();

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
            state.set_value(restored, window, cx);
        });
        cx.notify();
    }

    fn handle_focus(&mut self, cx: &mut Context<Self>) {
        if self.is_disabled(cx) {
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

    fn handle_text_changed(&mut self, cx: &mut Context<Self>) {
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
            return;
        }

        if current.trim().is_empty() {
            self.stop_typing_immediately(cx);
        } else {
            self.emit_typing_throttled(&cid, cx);
            self.schedule_typing_idle_stop(cid, cx);
        }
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
        if self.is_disabled(cx) {
            return Err("Cannot attach images while this conversation is paused.".to_string());
        }
        let prepared =
            prepare_outbound_image(&raw, IMAGE_PLAINTEXT_MAX_BYTES).map_err(|e| e.to_string())?;
        let bgra = decode_image_to_bgra(&prepared.data).map_err(|e| e.to_string())?;
        let render_image = bgra_frame_to_render_image(bgra)
            .ok_or_else(|| "Invalid staged image dimensions.".to_string())?;

        self.cancel_voice_recording(cx);
        if let Some(prev) = self.staged_image.replace(StagedImage {
            prepared,
            render_image,
            file_name,
        }) {
            let _ = window.drop_image(prev.render_image);
        }
        self.alt_text_input
            .update(cx, |state, cx| state.set_value("", window, cx));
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
        let bytes =
            std::fs::read(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image")
            .to_string();
        self.stage_image_bytes(bytes, name, window, cx)
    }

    pub fn clear_staged_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.staged_image.take() {
            let _ = window.drop_image(prev.render_image);
        }
        self.alt_text_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    pub fn open_image_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled(cx) || self.sending {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from("Choose an image to encrypt and send")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = cx.update(|window, cx| {
                    let _ = this.update(cx, |view, cx| {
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
        match clipboard::read_image_as_png(cx) {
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

        let paths = clipboard::read_external_paths(cx);
        for path in paths {
            if self.stage_image_path(&path, window, cx).is_ok() {
                return true;
            }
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

    pub fn send_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled(cx) || self.sending {
            return;
        }
        let Some(cid) = self.active_conversation_id.clone() else {
            return;
        };

        let raw_text = self.input_state.read(cx).value().to_string();
        let trimmed = raw_text.trim().to_string();
        let staged = self.staged_image.take();

        if trimmed.is_empty() && staged.is_none() {
            return;
        }

        self.error = None;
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

        let alt_text = self.alt_text_input.read(cx).value().trim().to_string();
        self.input_state
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.alt_text_input
            .update(cx, |state, cx| state.set_value("", window, cx));

        let engine = stores.engine.clone();
        let messages_entity = stores.messages.clone();
        let convos_entity = stores.conversations.clone();
        let ui_entity = stores.ui.clone();

        if let Some(staged_img) = staged {
            let _ = window.drop_image(staged_img.render_image);
            self.sending = true;
            cx.notify();

            let prepared = staged_img.prepared;
            let alt = (!alt_text.is_empty()).then_some(alt_text);
            let task = runtime::spawn(cx, async move {
                engine
                    .send_image(
                        cid,
                        trimmed,
                        prepared.data,
                        prepared.content_type,
                        prepared.width,
                        prepared.height,
                        alt,
                    )
                    .await
            });

            cx.spawn(async move |this, cx| {
                let outcome = task.await;
                let _ = this.update(cx, |view, cx| {
                    view.sending = false;
                    match outcome {
                        Ok(Ok(msg)) => {
                            convos_entity.update(cx, |c, cx| {
                                c.apply_incoming_message(&msg, true, cx);
                            });
                            messages_entity.update(cx, |m, cx| m.upsert_message(msg, cx));
                        }
                        Ok(Err(err)) => {
                            view.error = Some(err.clone());
                            ui_entity.update(cx, |u, cx| {
                                u.push_toast(
                                    format!("Image send failed: {err}"),
                                    ToastKind::Error,
                                    cx,
                                );
                            });
                        }
                        Err(join_err) => {
                            view.error = Some(format!("Image send cancelled: {join_err}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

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
                view.sending = false;
                match outcome {
                    Ok(Ok(msg)) => {
                        convos_entity.update(cx, |c, cx| {
                            c.apply_incoming_message(&msg, true, cx);
                        });
                        messages_entity.update(cx, |m, cx| m.upsert_message(msg, cx));
                    }
                    Ok(Err(err)) => {
                        view.error = Some(err.clone());
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(format!("Send failed: {err}"), ToastKind::Error, cx);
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
        if self.is_disabled(cx)
            || self.sending
            || self.voice_encoding
            || self.voice_recorder.is_some()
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
        self.clear_staged_image(window, cx);
        self.stop_typing_immediately(cx);
        self.error = None;
        self.voice_rms_bars.clear();
        self.voice_elapsed_ms = 0;
        self.voice_recorder = Some(recorder);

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

    pub fn cancel_voice_recording(&mut self, cx: &mut Context<Self>) {
        self._voice_poll_task = None;
        if let Some(recorder) = self.voice_recorder.take() {
            recorder.cancel();
            self.voice_rms_bars.clear();
            self.voice_elapsed_ms = 0;
            cx.notify();
        }
    }

    pub fn stop_and_send_voice_recording(&mut self, cx: &mut Context<Self>) {
        self._voice_poll_task = None;
        let Some(recorder) = self.voice_recorder.take() else {
            return;
        };
        let Some(cid) = self.active_conversation_id.clone() else {
            recorder.cancel();
            return;
        };

        self.voice_encoding = true;
        self.error = None;
        cx.notify();

        let stores = AppStores::global(cx).clone();
        let engine = stores.engine.clone();
        let messages_entity = stores.messages.clone();
        let convos_entity = stores.conversations.clone();
        let ui_entity = stores.ui.clone();

        // Always pass raw unencrypted `prepared.opus_data` + `"audio/ogg; codecs=opus"` to
        // `DesktopEngine::send_voice` (never double-encrypt!).
        let task = runtime::spawn(cx, async move {
            let prepared = recorder
                .stop_and_prepare()
                .await
                .map_err(|e| e.to_string())?;
            engine
                .send_voice(
                    cid,
                    prepared.opus_data,
                    prepared.duration_ms,
                    prepared.waveform,
                    Some(prepared.content_type),
                    None,
                )
                .await
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.voice_encoding = false;
                view.voice_rms_bars.clear();
                view.voice_elapsed_ms = 0;
                match outcome {
                    Ok(Ok(msg)) => {
                        convos_entity.update(cx, |c, cx| {
                            c.apply_incoming_message(&msg, true, cx);
                        });
                        messages_entity.update(cx, |m, cx| m.upsert_message(msg, cx));
                    }
                    Ok(Err(err)) => {
                        view.error = Some(err.clone());
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Voice message failed: {err}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                    Err(join_err) => {
                        view.error = Some(format!("Voice send cancelled: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ComposerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let pill_bg = theme.floating_pill_bg();

        let stores = AppStores::global(cx);
        let disabled = self.is_disabled(cx);
        let quarantined = self.is_quarantined(cx);
        let reply_target = self
            .active_conversation_id
            .as_deref()
            .and_then(|cid| stores.messages.read(cx).reply_target(cid).cloned());
        let own_norm = stores.auth.read(cx).current_did().map(normalize_did);
        let can_send = !disabled
            && !self.sending
            && !self.voice_encoding
            && (!self.input_state.read(cx).value().trim().is_empty()
                || self.staged_image.is_some());

        let mut root = div()
            .id("composer-root")
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .w_full()
            .bg(theme.chat_canvas_bg())
            .font_family(theme.primary_font_family())
            .drag_over::<ExternalPaths>(move |style, _paths, _w, _cx| style.bg(c.accent_soft))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_drop(paths, window, cx);
            }));

        // Inline error notice
        if let Some(err) = self.error.clone() {
            root = root.child(
                div()
                    .id("composer-error-banner")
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
                            .child(
                                div()
                                    .id("composer-reply-cancel")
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
                            ),
                    ),
            );
        }

        // Staged image preview + alt text input cleanly above the floating pill
        if let Some(staged) = self.staged_image.clone() {
            let size_kb = (staged.prepared.data.len() as f32 / 1024.0).max(1.0);
            root = root.child(
                div()
                    .id("composer-staged-image")
                    .mx_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_3())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(theme.tokens.space.s16))
                            .h(px(theme.tokens.space.s16))
                            .rounded(theme.radius_md())
                            .overflow_hidden()
                            .bg(c.bg_container_high)
                            .child(
                                img(staged.render_image)
                                    .w(px(theme.tokens.space.s16))
                                    .h(px(theme.tokens.space.s16))
                                    .object_fit(ObjectFit::Cover),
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
                                    .child(format!(
                                        "{} ({}×{}, {:.0} KB)",
                                        staged.file_name,
                                        staged.prepared.width,
                                        staged.prepared.height,
                                        size_kb
                                    )),
                            )
                            .child(Input::new(&self.alt_text_input)),
                    )
                    .child(
                        div()
                            .id("composer-staged-image-remove")
                            .group("composer-staged-image-remove-grp")
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.clear_staged_image(window, cx);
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
                            ),
                    ),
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
        if self.voice_recorder.is_some() || self.voice_encoding {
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
                            .group("composer-voice-cancel-grp")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.cancel_voice_recording(cx);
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
                                    .child(catmos_icon(
                                        if self.voice_encoding {
                                            CatmosIcon::RefreshCw
                                        } else {
                                            CatmosIcon::ArrowUp
                                        },
                                        17.0,
                                        c.on_accent,
                                    )),
                            ),
                    ),
            );
        } else if quarantined {
            root = root.child(
                div()
                    .id("composer-quarantined-notice")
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
                        "Conversation paused — reset encryption above before sending new messages.",
                    ),
            );
        } else {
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
                    .child(
                        div()
                            .id("composer-start-voice")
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
                    )
                    .child(
                        div().flex_1().min_w_0().py(px(4.0)).child(
                            Textarea::new(&self.input_state)
                                .appearance(false)
                                .bordered(false)
                                .disabled(disabled)
                                .on_paste(move |_item, window, cx| {
                                    weak_paste
                                        .update(cx, |this, cx| {
                                            this.paste_image_from_clipboard(window, cx)
                                        })
                                        .unwrap_or(false)
                                }),
                        ),
                    )
                    .child(
                        div()
                            .id("composer-send")
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .min_w(min_h)
                            .min_h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                this.send_current(window, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded_full()
                                    .when(can_send || self.sending, |el| {
                                        el.bg(theme.bubble_outgoing_gradient()).shadow(accent_glow)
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
    use gpui::{TestAppContext, WindowAppearance};
    use std::collections::HashMap;
    use std::io::Cursor;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn sample_png() -> Vec<u8> {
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
        }
    }

    #[gpui::test]
    async fn composer_persists_drafts_handles_reply_image_staging_clipboard_and_voice_cancel(
        cx: &mut TestAppContext,
    ) {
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

            // 5. Starting voice recording clears staged image; cancelling unlinks temp PCM file.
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
}
