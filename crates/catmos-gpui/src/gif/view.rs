//! Streaming 1-frame inline looping MP4 [`GifEmbedView`] with strict GPU
//! `window.drop_image` hygiene, reduce-motion poster mode, and fallback cards.

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bytes::Bytes;
use catmos_desktop_core::media_gif::{
    GifEmbedInfo, GifFallbackRequired, GifStreamDecoder, TimedBgraFrame, validate_gif_url,
};
use futures::future::{Either, select};
use gpui::{
    App, Context, FontWeight, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render,
    RenderImage, SharedString, SharedUri, StatefulInteractiveElement, Styled, StyledImage,
    Subscription, Task, Window, WindowAppearance, div, img, px,
};
use tokio::sync::mpsc;

use crate::gif::manager::{
    FRAME_CHANNEL_CAPACITY, GifPlayerManager, GifSlotId, MIN_FRAME_DELAY, clamp_frame_delay,
    timed_frame_to_render_image,
};
use crate::runtime::{AbortOnDrop, try_handle as try_tokio_handle};
use crate::theme::{
    AccentPalette, BrandTokens, CatbirdTheme, ContrastMode, DensityMode, ThemeScheme,
};

const DEFAULT_GIF_SIZE_PX: f32 = 240.0;
const MAX_GIF_DISPLAY_WIDTH_PX: f32 = 360.0;
const MAX_GIF_DISPLAY_HEIGHT_PX: f32 = 320.0;
const MIN_GIF_DISPLAY_DIM_PX: f32 = 96.0;

type ExternalUrlOpener = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

struct PresentedFrame {
    generation: u64,
    image: Arc<RenderImage>,
    dims: (u32, u32),
    late_dropped: u64,
}

/// Playback lifecycle state of a [`GifEmbedView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GifPlaybackState {
    /// Scrolled outside the viewport or cleared after sign-out.
    Idle,
    /// Fetching compressed MP4 or decoding frame 0 (renders `thumbnail_url` poster).
    Loading,
    /// Streaming 1-frame `Arc<RenderImage>` loop at `<= 30 FPS`.
    Playing,
    /// Paused (due to `cx.reduce_motion()`, user toggle, unfocused/hidden window,
    /// or LRU eviction from the active decoder pool).
    Paused,
    /// Fetch, SSRF/bounds check, or H.264 decode returned [`GifFallbackRequired`].
    Fallback { reason: String },
}

fn validate_optional_https_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    validate_gif_url(trimmed).ok().map(|u| u.to_string())
}

/// Drops stale queued frames when the playback consumer wakes more than one
/// minimum frame interval past `due`, keeping only the freshest decoded frame
/// and propagating any buffered [`GifFallbackRequired`] error immediately.
fn drain_late_frames(
    mut current: TimedBgraFrame,
    now: std::time::Instant,
    due: Option<std::time::Instant>,
    frame_rx: &mut mpsc::Receiver<Result<TimedBgraFrame, GifFallbackRequired>>,
) -> Result<(TimedBgraFrame, u64), GifFallbackRequired> {
    let mut dropped = 0u64;
    if let Some(due) = due
        && now.saturating_duration_since(due) > MIN_FRAME_DELAY
    {
        loop {
            match frame_rx.try_recv() {
                Ok(Ok(newer)) => {
                    current = newer;
                    dropped = dropped.saturating_add(1);
                }
                Ok(Err(fallback)) => return Err(fallback),
                Err(_) => break,
            }
        }
    }
    Ok((current, dropped))
}

fn run_streaming_decode_loop(
    mp4_bytes: Bytes,
    cancel: Arc<AtomicBool>,
    frame_tx: mpsc::Sender<Result<TimedBgraFrame, GifFallbackRequired>>,
) {
    let mut decoder = match GifStreamDecoder::open(mp4_bytes) {
        Ok(d) => d,
        Err(fallback) => {
            let _ = frame_tx.blocking_send(Err(fallback));
            return;
        }
    };

    let mut frames_in_pass = 0usize;
    while !cancel.load(Ordering::Acquire) {
        match decoder.next_bgra_frame() {
            Ok(Some(frame)) => {
                frames_in_pass = frames_in_pass.saturating_add(1);
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                if frame_tx.blocking_send(Ok(frame)).is_err() {
                    break;
                }
            }
            Ok(None) => {
                if frames_in_pass == 0 {
                    let _ = frame_tx.blocking_send(Err(GifFallbackRequired::new(
                        "MP4 GIF contained zero decodable frames",
                    )));
                    break;
                }
                frames_in_pass = 0;
                if let Err(fallback) = decoder.rewind() {
                    let _ = frame_tx.blocking_send(Err(fallback));
                    break;
                }
            }
            Err(fallback) => {
                let _ = frame_tx.blocking_send(Err(fallback));
                break;
            }
        }
    }
}

/// Inline looping MP4 GIF embed view.
///
/// Renders `thumbnail_url` poster while loading frame 0, streams 1-frame BGRA
/// `Arc<RenderImage>` instances at `<= 30 FPS` (`min_delay = 33 ms`, dropping
/// late frames) over a bounded `capacity = 2` channel, calls
/// `window.drop_image(prev)` on every frame swap, pause, eviction, window hide,
/// sign-out, and unmount, honors `cx.reduce_motion()` with poster + click-to-toggle,
/// and falls back cleanly to `thumbnail_url` + clickable `https://` `tenor_url`
/// on [`GifFallbackRequired`].
pub struct GifEmbedView {
    embed: GifEmbedInfo,
    manager: GifPlayerManager,
    slot_id: GifSlotId,
    state: GifPlaybackState,
    current_frame: Option<Arc<RenderImage>>,
    decoded_dimensions: Option<(u32, u32)>,
    frames_presented: u64,
    dropped_late_frames: u64,
    in_viewport: bool,
    window_visible: bool,
    window_active: bool,
    last_reduce_motion: bool,
    user_play_override: bool,
    user_paused: bool,
    playback_generation: u64,
    active_cancel: Option<Arc<AtomicBool>>,
    playback_task: Option<Task<()>>,
    _manager_watch_task: Task<()>,
    _subscriptions: Vec<Subscription>,
    validated_thumbnail_url: Option<String>,
    validated_tenor_url: Option<String>,
    external_url_opener: Option<ExternalUrlOpener>,
}

impl GifEmbedView {
    pub fn new(embed: GifEmbedInfo, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let manager = GifPlayerManager::global_or_init(cx);
        Self::new_with_manager(embed, manager, window, cx)
    }

    pub fn new_with_manager(
        embed: GifEmbedInfo,
        manager: GifPlayerManager,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let slot_id = manager.next_slot_id();
        let validated_thumbnail_url = validate_optional_https_url(embed.thumbnail_url.as_deref());
        let validated_tenor_url = validate_optional_https_url(Some(embed.tenor_url.as_str()));

        let initial_state = match validate_gif_url(&embed.mp4_url) {
            Ok(_) => GifPlaybackState::Idle,
            Err(fallback) => GifPlaybackState::Fallback {
                reason: fallback.reason,
            },
        };

        let visibility_sub =
            cx.observe_window_visibility(window, |this, visibility, window, cx| {
                this.window_visible = visibility.is_visible();
                this.sync_playback_state(window, cx);
            });
        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            this.window_active = window.is_window_active();
            this.sync_playback_state(window, cx);
        });
        let release_in_sub = cx.on_release_in(window, |this, window, _cx| {
            this.teardown_in_window(window);
        });
        let release_app_sub = cx.on_release(|this, cx| {
            this.teardown_in_app(cx);
        });

        let weak_self = cx.weak_entity();
        let mut pause_rx = manager.subscribe_pause();
        let mut resume_rx = manager.subscribe_resume();
        let mut sign_out_rx = manager.subscribe_sign_out();

        let manager_watch_task = window.spawn(cx, async move |cx| {
            loop {
                enum ManagerSignal {
                    Pause,
                    Resume,
                    SignOut,
                    Closed,
                }

                let signal = {
                    let p = pin!(pause_rx.changed());
                    let r = pin!(resume_rx.changed());
                    let s = pin!(sign_out_rx.changed());
                    let pr = pin!(select(p, r));
                    match select(pr, s).await {
                        Either::Left((Either::Left((res, _)), _)) => {
                            if res.is_ok() {
                                ManagerSignal::Pause
                            } else {
                                ManagerSignal::Closed
                            }
                        }
                        Either::Left((Either::Right((res, _)), _)) => {
                            if res.is_ok() {
                                ManagerSignal::Resume
                            } else {
                                ManagerSignal::Closed
                            }
                        }
                        Either::Right((res, _)) => {
                            if res.is_ok() {
                                ManagerSignal::SignOut
                            } else {
                                ManagerSignal::Closed
                            }
                        }
                    }
                };

                match signal {
                    ManagerSignal::Closed => break,
                    ManagerSignal::Pause => {
                        let alive = cx
                            .update(|window, cx| {
                                weak_self
                                    .update(cx, |this, cx| {
                                        this.pause_and_drop_frame(window, cx);
                                    })
                                    .is_ok()
                            })
                            .unwrap_or(false);
                        if !alive {
                            break;
                        }
                    }
                    ManagerSignal::Resume => {
                        let alive = cx
                            .update(|window, cx| {
                                weak_self
                                    .update(cx, |this, cx| {
                                        this.sync_playback_state(window, cx);
                                    })
                                    .is_ok()
                            })
                            .unwrap_or(false);
                        if !alive {
                            break;
                        }
                    }
                    ManagerSignal::SignOut => {
                        let alive = cx
                            .update(|window, cx| {
                                weak_self
                                    .update(cx, |this, cx| {
                                        this.handle_sign_out(window, cx);
                                    })
                                    .is_ok()
                            })
                            .unwrap_or(false);
                        if !alive {
                            break;
                        }
                    }
                }
            }
        });

        let mut view = Self {
            embed,
            manager,
            slot_id,
            state: initial_state,
            current_frame: None,
            decoded_dimensions: None,
            frames_presented: 0,
            dropped_late_frames: 0,
            in_viewport: true,
            window_visible: window.is_visible(),
            window_active: window.is_window_active(),
            last_reduce_motion: cx.reduce_motion(),
            user_play_override: false,
            user_paused: false,
            playback_generation: 0,
            active_cancel: None,
            playback_task: None,
            _manager_watch_task: manager_watch_task,
            _subscriptions: vec![
                visibility_sub,
                activation_sub,
                release_in_sub,
                release_app_sub,
            ],
            validated_thumbnail_url,
            validated_tenor_url,
            external_url_opener: None,
        };

        view.sync_playback_state(window, cx);
        view
    }

    pub fn slot_id(&self) -> GifSlotId {
        self.slot_id
    }

    pub fn embed(&self) -> &GifEmbedInfo {
        &self.embed
    }

    pub fn state(&self) -> &GifPlaybackState {
        &self.state
    }

    pub fn current_frame(&self) -> Option<&Arc<RenderImage>> {
        self.current_frame.as_ref()
    }

    pub fn frames_presented(&self) -> u64 {
        self.frames_presented
    }

    pub fn dropped_late_frames(&self) -> u64 {
        self.dropped_late_frames
    }

    pub fn is_in_viewport(&self) -> bool {
        self.in_viewport
    }

    /// Updates whether this GIF view is currently inside the visible scroll
    /// viewport. Scrolling out of viewport immediately stops decoding and drops
    /// the resident GPU texture via `window.drop_image`.
    pub fn set_in_viewport(
        &mut self,
        in_viewport: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.in_viewport == in_viewport {
            return;
        }
        self.in_viewport = in_viewport;
        self.sync_playback_state(window, cx);
    }

    /// Toggles playback when clicked (especially under `cx.reduce_motion()`).
    pub fn toggle_playback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.state, GifPlaybackState::Fallback { .. }) {
            let _ = self.open_external_tenor();
            return;
        }
        if cx.reduce_motion() {
            self.user_play_override = !self.user_play_override;
        } else {
            let is_active = matches!(
                self.state,
                GifPlaybackState::Playing | GifPlaybackState::Loading
            );
            self.user_paused = is_active;
        }
        self.sync_playback_state(window, cx);
    }

    /// Stops decoding and immediately drops any resident GPU texture in `window`.
    pub fn pause_and_drop_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_streaming_and_drop_frame(window);
        if !matches!(self.state, GifPlaybackState::Fallback { .. }) {
            self.state = if self.in_viewport {
                GifPlaybackState::Paused
            } else {
                GifPlaybackState::Idle
            };
        }
        cx.notify();
    }

    /// Returns the validated `https://` thumbnail poster URL, if any.
    pub fn fallback_thumbnail_url(&self) -> Option<&str> {
        self.validated_thumbnail_url.as_deref()
    }

    /// Returns the validated `https://` external Tenor/GIF link URL, if any.
    pub fn fallback_tenor_url(&self) -> Option<&str> {
        self.validated_tenor_url.as_deref()
    }

    /// Strictly validates `tenor_url` as a public `https://` URL and opens it.
    pub fn open_external_tenor(&self) -> Result<(), String> {
        let url = self.validated_tenor_url.as_deref().ok_or_else(|| {
            "GIF external link is missing or not a valid public https:// URL".to_string()
        })?;
        validate_gif_url(url).map_err(|e| e.reason)?;
        if let Some(opener) = &self.external_url_opener {
            opener(url)
        } else {
            open::that_detached(url).map_err(|e| format!("failed to open GIF link: {e}"))
        }
    }

    pub fn set_external_url_opener(&mut self, opener: ExternalUrlOpener) {
        self.external_url_opener = Some(opener);
    }

    /// Aspect-ratio-preserving bounded display dimensions (fallback 1:1 if absent/0).
    pub fn display_size(&self) -> (f32, f32) {
        let dims = self
            .decoded_dimensions
            .or(match (self.embed.width, self.embed.height) {
                (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                _ => None,
            });
        let Some((w, h)) = dims else {
            return (DEFAULT_GIF_SIZE_PX, DEFAULT_GIF_SIZE_PX);
        };
        let wf = w as f32;
        let hf = h as f32;
        let max_scale = (MAX_GIF_DISPLAY_WIDTH_PX / wf)
            .min(MAX_GIF_DISPLAY_HEIGHT_PX / hf)
            .min(1.0);
        let mut out_w = wf * max_scale;
        let mut out_h = hf * max_scale;
        if out_w < MIN_GIF_DISPLAY_DIM_PX && out_h < MIN_GIF_DISPLAY_DIM_PX {
            let up = (MIN_GIF_DISPLAY_DIM_PX / out_w.max(out_h))
                .min((MAX_GIF_DISPLAY_WIDTH_PX / out_w).min(MAX_GIF_DISPLAY_HEIGHT_PX / out_h));
            out_w *= up;
            out_h *= up;
        }
        (out_w.round().max(1.0), out_h.round().max(1.0))
    }

    fn should_play(&self, cx: &App) -> bool {
        if matches!(self.state, GifPlaybackState::Fallback { .. }) {
            return false;
        }
        if !self.in_viewport
            || !self.window_visible
            || !self.window_active
            || self.manager.is_window_hidden()
        {
            return false;
        }
        if cx.reduce_motion() {
            self.user_play_override
        } else {
            !self.user_paused
        }
    }

    fn sync_playback_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.state, GifPlaybackState::Fallback { .. }) {
            self.stop_streaming_and_drop_frame(window);
            cx.notify();
            return;
        }

        if self.should_play(cx) {
            if self.playback_task.is_none() {
                self.start_streaming(window, cx);
            }
        } else {
            self.pause_and_drop_frame(window, cx);
        }
    }

    fn stop_streaming_and_drop_frame(&mut self, window: &mut Window) {
        self.playback_generation = self.playback_generation.wrapping_add(1);
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.playback_task = None;
        self.manager.release_decoder_slot(self.slot_id);
        if let Some(prev) = self.current_frame.take() {
            self.manager.drop_image_in_window(prev, window);
        }
    }

    fn teardown_in_window(&mut self, window: &mut Window) {
        self.stop_streaming_and_drop_frame(window);
    }

    fn teardown_in_app(&mut self, cx: &mut App) {
        self.playback_generation = self.playback_generation.wrapping_add(1);
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.playback_task = None;
        self.manager.release_decoder_slot(self.slot_id);
        if let Some(prev) = self.current_frame.take() {
            self.manager.drop_image_in_app(prev, cx);
        }
    }

    fn handle_sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.user_play_override = false;
        self.user_paused = false;
        self.stop_streaming_and_drop_frame(window);
        if !matches!(self.state, GifPlaybackState::Fallback { .. }) {
            self.state = GifPlaybackState::Idle;
        }
        cx.notify();
    }

    fn handle_evicted(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.playback_generation != generation {
            return;
        }
        self.playback_generation = self.playback_generation.wrapping_add(1);
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.playback_task = None;
        if let Some(prev) = self.current_frame.take() {
            self.manager.drop_image_in_window(prev, window);
        }
        if !matches!(self.state, GifPlaybackState::Fallback { .. }) {
            self.state = if self.in_viewport {
                GifPlaybackState::Paused
            } else {
                GifPlaybackState::Idle
            };
        }
        cx.notify();
    }

    fn enter_fallback(
        &mut self,
        generation: u64,
        fallback: GifFallbackRequired,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playback_generation != generation {
            return;
        }
        self.stop_streaming_and_drop_frame(window);
        self.state = GifPlaybackState::Fallback {
            reason: fallback.reason,
        };
        cx.notify();
    }

    fn present_frame(
        &mut self,
        frame: PresentedFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.playback_generation != frame.generation
            || matches!(
                self.state,
                GifPlaybackState::Fallback { .. }
                    | GifPlaybackState::Paused
                    | GifPlaybackState::Idle
            )
        {
            return false;
        }

        debug_assert_eq!(frame.image.frame_count(), 1);
        self.manager
            .record_image_uploaded(self.slot_id, frame.image.id);
        if let Some(prev) = self.current_frame.replace(frame.image) {
            self.manager.drop_image_in_window(prev, window);
        }
        self.decoded_dimensions = Some(frame.dims);
        self.state = GifPlaybackState::Playing;
        self.frames_presented = self.frames_presented.saturating_add(1);
        self.dropped_late_frames = self.dropped_late_frames.saturating_add(frame.late_dropped);
        cx.notify();
        true
    }

    fn start_streaming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_streaming_and_drop_frame(window);
        self.state = GifPlaybackState::Loading;
        let generation = self.playback_generation;

        let lease = self
            .manager
            .acquire_decoder_slot(self.slot_id, self.embed.mp4_url.clone());
        let cancel = Arc::clone(&lease.cancel);
        self.active_cancel = Some(Arc::clone(&cancel));
        let mut evict_rx = lease.evict_rx;

        let mp4_url = self.embed.mp4_url.clone();
        let manager = self.manager.clone();
        let tokio_handle = try_tokio_handle(cx).cloned();
        let weak_view = cx.weak_entity();
        let bg = cx.background_executor().clone();

        self.playback_task = Some(window.spawn(cx, async move |cx| {
            // Phase A: resolve compressed MP4 bytes from shared <= 32 MiB LRU or bounded HTTPS fetch.
            let mp4_bytes = if let Some(cached) = manager.get_cached_mp4(&mp4_url) {
                cached
            } else {
                let fetch_result = if let Some(handle) = tokio_handle.as_ref() {
                    let mgr = manager.clone();
                    let url = mp4_url.clone();
                    let join = handle.spawn(async move { mgr.fetch_mp4(&url).await });
                    let mut abort_guard = AbortOnDrop::new(join.abort_handle());
                    let fetch_fut = pin!(async move {
                        let res = join.await;
                        abort_guard.disarm();
                        res
                    });
                    match select(fetch_fut, &mut evict_rx).await {
                        Either::Left((Ok(res), _)) => res,
                        Either::Left((Err(_join_err), _)) => {
                            Err(GifFallbackRequired::new("GIF MP4 fetch task cancelled"))
                        }
                        Either::Right(_) => {
                            let _ = cx.update(|window, cx| {
                                let _ = weak_view.update(cx, |this, cx| {
                                    this.handle_evicted(generation, window, cx);
                                });
                            });
                            return;
                        }
                    }
                } else {
                    Err(GifFallbackRequired::new(
                        "Tokio runtime unavailable for GIF MP4 fetch",
                    ))
                };

                match fetch_result {
                    Ok(bytes) => bytes,
                    Err(fallback) => {
                        let _ = cx.update(|window, cx| {
                            let _ = weak_view.update(cx, |this, cx| {
                                this.enter_fallback(generation, fallback, window, cx);
                            });
                        });
                        return;
                    }
                }
            };

            if cancel.load(Ordering::Acquire) {
                let _ = cx.update(|window, cx| {
                    let _ = weak_view.update(cx, |this, cx| {
                        this.handle_evicted(generation, window, cx);
                    });
                });
                return;
            }

            // Phase B: double-buffered (capacity = 2) streaming H.264 -> BGRA decode loop.
            let (frame_tx, mut frame_rx) = mpsc::channel::<
                Result<TimedBgraFrame, GifFallbackRequired>,
            >(FRAME_CHANNEL_CAPACITY);
            let cancel_worker = Arc::clone(&cancel);
            if let Some(handle) = tokio_handle {
                handle.spawn_blocking(move || {
                    run_streaming_decode_loop(mp4_bytes, cancel_worker, frame_tx);
                });
            } else {
                let _ = std::thread::Builder::new()
                    .name("catmos-gif-decode".to_string())
                    .spawn(move || {
                        run_streaming_decode_loop(mp4_bytes, cancel_worker, frame_tx);
                    });
            }

            // Phase C: <= 30 FPS paced consumer dropping late frames & handling instant eviction.
            let mut next_due: Option<std::time::Instant> = None;
            loop {
                let maybe_item = {
                    let recv_fut = pin!(frame_rx.recv());
                    match select(recv_fut, &mut evict_rx).await {
                        Either::Left((item, _)) => item,
                        Either::Right(_) => {
                            let _ = cx.update(|window, cx| {
                                let _ = weak_view.update(cx, |this, cx| {
                                    this.handle_evicted(generation, window, cx);
                                });
                            });
                            break;
                        }
                    }
                };

                let Some(item) = maybe_item else {
                    break;
                };

                let frame = match item {
                    Ok(f) => f,
                    Err(fallback) => {
                        let _ = cx.update(|window, cx| {
                            let _ = weak_view.update(cx, |this, cx| {
                                this.enter_fallback(generation, fallback, window, cx);
                            });
                        });
                        break;
                    }
                };

                if let Some(due) = next_due {
                    let now = bg.now();
                    if let Some(wait) = due.checked_duration_since(now)
                        && !wait.is_zero()
                    {
                        let timer = pin!(bg.timer(wait));
                        if let Either::Right(_) = select(timer, &mut evict_rx).await {
                            let _ = cx.update(|window, cx| {
                                let _ = weak_view.update(cx, |this, cx| {
                                    this.handle_evicted(generation, window, cx);
                                });
                            });
                            break;
                        }
                    }
                }

                // Drop late buffered frames if playback fell behind schedule (> 1 frame interval).
                let (frame, late_dropped) =
                    match drain_late_frames(frame, bg.now(), next_due, &mut frame_rx) {
                        Ok(pair) => pair,
                        Err(fallback) => {
                            let _ = cx.update(|window, cx| {
                                let _ = weak_view.update(cx, |this, cx| {
                                    this.enter_fallback(generation, fallback, window, cx);
                                });
                            });
                            break;
                        }
                    };

                if cancel.load(Ordering::Acquire) {
                    let _ = cx.update(|window, cx| {
                        let _ = weak_view.update(cx, |this, cx| {
                            this.handle_evicted(generation, window, cx);
                        });
                    });
                    break;
                }

                let delay = clamp_frame_delay(frame.duration);
                let dims = (frame.width, frame.height);
                let Some(next_image) = timed_frame_to_render_image(frame) else {
                    let _ = cx.update(|window, cx| {
                        let _ = weak_view.update(cx, |this, cx| {
                            this.enter_fallback(
                                generation,
                                GifFallbackRequired::new(
                                    "decoded GIF frame had invalid dimensions",
                                ),
                                window,
                                cx,
                            );
                        });
                    });
                    break;
                };

                let mut keep_running = false;
                let _ = cx.update(|window, cx| {
                    let _ = weak_view.update(cx, |this, cx| {
                        keep_running = this.present_frame(
                            PresentedFrame {
                                generation,
                                image: next_image,
                                dims,
                                late_dropped,
                            },
                            window,
                            cx,
                        );
                    });
                });
                if !keep_running {
                    break;
                }

                next_due = Some(bg.now() + delay);
            }
        }));

        cx.notify();
    }

    fn resolve_theme(&self, cx: &App) -> CatbirdTheme {
        CatbirdTheme::try_global(cx).cloned().unwrap_or_else(|| {
            CatbirdTheme::build(
                BrandTokens::shared(),
                ThemeScheme::Light,
                AccentPalette::Catbird,
                ContrastMode::System,
                DensityMode::Comfortable,
                WindowAppearance::Light,
            )
        })
    }

    fn render_poster_layer(&self, theme: &CatbirdTheme) -> gpui::AnyElement {
        let c = theme.colors;
        let title = self.embed.title.clone();

        if let Some(thumb_url) = &self.validated_thumbnail_url {
            let fallback_bg = c.bg_container_high;
            let fallback_text = c.text_secondary;
            let caption_size = theme.font_size_caption();
            let fallback_title = title.clone();
            img(SharedUri::from(thumb_url.clone()))
                .size_full()
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || {
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size_full()
                        .bg(fallback_bg)
                        .text_color(fallback_text)
                        .text_size(caption_size)
                        .child(fallback_title.clone())
                        .into_any_element()
                })
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_full()
                .bg(c.bg_container_high)
                .text_color(c.text_secondary)
                .text_size(theme.font_size_caption())
                .child(title)
                .into_any_element()
        }
    }
}

impl Drop for GifEmbedView {
    fn drop(&mut self) {
        if let Some(cancel) = self.active_cancel.take() {
            cancel.store(true, Ordering::Release);
        }
        self.manager.release_decoder_slot(self.slot_id);
    }
}

impl Render for GifEmbedView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reduce_motion = cx.reduce_motion();
        if reduce_motion != self.last_reduce_motion {
            self.last_reduce_motion = reduce_motion;
            if reduce_motion {
                self.user_play_override = false;
            }
            self.sync_playback_state(window, cx);
        }

        if matches!(
            self.state,
            GifPlaybackState::Playing | GifPlaybackState::Loading
        ) {
            self.manager.touch_decoder_slot(self.slot_id);
        }

        let theme = self.resolve_theme(cx);
        let c = theme.colors;
        let (width_px, height_px) = self.display_size();
        let min_hit = theme.min_hit_target();

        let container = div()
            .id(SharedString::from(format!("gif-embed-{}", self.slot_id.0)))
            .relative()
            .overflow_hidden()
            .w(px(width_px))
            .h(px(height_px))
            .rounded(theme.radius_md())
            .bg(c.bg_elevated)
            .border_1()
            .border_color(c.border_subtle);

        match &self.state {
            GifPlaybackState::Playing => {
                let frame_el = if let Some(frame) = &self.current_frame {
                    img(Arc::clone(frame))
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    self.render_poster_layer(&theme)
                };

                container
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.toggle_playback(window, cx);
                    }))
                    .child(frame_el)
                    .child(
                        div()
                            .absolute()
                            .bottom(theme.space_2())
                            .left(theme.space_2())
                            .px(theme.space_2())
                            .py(theme.space_fine())
                            .rounded(theme.radius_pill())
                            .bg(c.bg_surface)
                            .border_1()
                            .border_color(c.border_subtle)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("GIF"),
                    )
                    .into_any_element()
            }
            GifPlaybackState::Loading | GifPlaybackState::Paused | GifPlaybackState::Idle => {
                let is_loading = matches!(self.state, GifPlaybackState::Loading);
                let badge_label = if is_loading {
                    "Loading GIF…"
                } else {
                    "▶ GIF"
                };

                container
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.toggle_playback(window, cx);
                    }))
                    .child(self.render_poster_layer(&theme))
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_hit)
                                    .min_w(min_hit)
                                    .px(theme.space_3())
                                    .rounded(theme.radius_pill())
                                    .bg(c.bg_surface)
                                    .border_1()
                                    .border_color(c.border_prominent)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child(badge_label),
                            ),
                    )
                    .into_any_element()
            }
            GifPlaybackState::Fallback { .. } => {
                let has_external = self.validated_tenor_url.is_some();
                let mut card = container.child(self.render_poster_layer(&theme));

                if has_external {
                    card = card.child(
                        div()
                            .absolute()
                            .bottom(theme.space_2())
                            .right(theme.space_2())
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "gif-open-external-{}",
                                        self.slot_id.0
                                    )))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_hit)
                                    .px(theme.space_3())
                                    .rounded(theme.radius_sm())
                                    .bg(c.accent)
                                    .text_color(c.on_accent)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _window, _cx| {
                                        let _ = this.open_external_tenor();
                                    }))
                                    .child("Open GIF ↗"),
                            ),
                    );
                } else {
                    card = card.child(
                        div()
                            .absolute()
                            .bottom(theme.space_2())
                            .left(theme.space_2())
                            .px(theme.space_2())
                            .py(theme.space_1())
                            .rounded(theme.radius_sm())
                            .bg(c.bg_surface)
                            .border_1()
                            .border_color(c.border_subtle)
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("GIF unavailable"),
                    );
                }

                card.into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    use catmos_desktop_core::DesktopPreferences;
    use gpui::{AppContext, Entity, ImageId, TestAppContext, VisualContext, WindowVisibility};

    use crate::gif::manager::MAX_ACTIVE_DECODERS;

    const FIXTURE_H264_HIGH_BFRAMES: &[u8] =
        include_bytes!("../../../catmos-desktop-core/tests/fixtures/h264_high_bframes.mp4");
    const FIXTURE_HEVC_UNSUPPORTED: &[u8] =
        include_bytes!("../../../catmos-desktop-core/tests/fixtures/hevc_unsupported.mp4");

    fn test_embed(mp4_url: &str) -> GifEmbedInfo {
        GifEmbedInfo {
            mp4_url: mp4_url.to_string(),
            tenor_url: "https://tenor.com/view/test-cat-gif".to_string(),
            title: "Test Cat GIF".to_string(),
            thumbnail_url: Some("https://media.tenor.com/test/thumb.gif".to_string()),
            width: Some(64),
            height: Some(48),
        }
    }

    fn init_test_globals(cx: &mut TestAppContext) -> GifPlayerManager {
        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let manager = GifPlayerManager::new();
            cx.set_global(manager.clone());
            manager
        })
    }

    struct MultiGifHost {
        views: Vec<Entity<GifEmbedView>>,
    }

    impl Render for MultiGifHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().children(self.views.iter().cloned())
        }
    }

    #[gpui::test]
    async fn gif_view_honors_reduce_motion_and_falls_back_on_decode_error(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let manager = init_test_globals(cx);
        let mp4_url = "https://media.tenor.com/reduce-motion/clip.mp4";
        manager.insert_cached_mp4(
            mp4_url.to_string(),
            Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES),
        );

        cx.update(|cx| cx.set_reduce_motion(true));

        let (view, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            GifEmbedView::new(test_embed(mp4_url), window, cx)
        });

        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();

        // Under reduce_motion, view stays paused on poster with zero active decoders.
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Paused);
            assert_eq!(v.frames_presented(), 0);
            assert!(v.current_frame().is_none());
            assert_eq!(
                v.fallback_thumbnail_url(),
                Some("https://media.tenor.com/test/thumb.gif")
            );
        });
        assert_eq!(manager.active_decoder_count(), 0);

        // Clicking toggles playback on, streaming 1-frame BGRA RenderImages.
        view.update_in(cx, |v, window, cx| v.toggle_playback(window, cx));
        for _ in 0..30 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.frames_presented() >= 2) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Playing);
            assert!(v.frames_presented() >= 2);
            let frame = v.current_frame().expect("playing frame");
            assert_eq!(frame.frame_count(), 1);
        });

        // Clicking again toggles pause and drops GPU frame.
        view.update_in(cx, |v, window, cx| v.toggle_playback(window, cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Paused);
            assert!(v.current_frame().is_none());
        });
        assert_eq!(manager.active_decoder_count(), 0);
        assert_eq!(manager.stats().live_images, 0);

        // Test GifFallbackRequired on unsupported codec (HEVC).
        cx.update(|_window, cx| cx.set_reduce_motion(false));
        let hevc_url = "https://media.tenor.com/fallback/hevc.mp4";
        manager.insert_cached_mp4(
            hevc_url.to_string(),
            Bytes::from_static(FIXTURE_HEVC_UNSUPPORTED),
        );
        let opened_urls = Arc::new(Mutex::new(Vec::<String>::new()));
        let opened_capture = Arc::clone(&opened_urls);
        let fallback_view = cx.update(|window, cx| {
            cx.new(|cx| {
                let mut v = GifEmbedView::new(test_embed(hevc_url), window, cx);
                v.set_external_url_opener(Arc::new(move |url| {
                    opened_capture.lock().unwrap().push(url.to_string());
                    Ok(())
                }));
                v
            })
        });

        for _ in 0..30 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if fallback_view.read_with(cx, |v, _| {
                matches!(v.state(), GifPlaybackState::Fallback { .. })
            }) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        fallback_view.read_with(cx, |v, _| {
            assert!(
                matches!(v.state(), GifPlaybackState::Fallback { .. }),
                "expected Fallback state, got {:?}",
                v.state()
            );
            assert_eq!(
                v.fallback_thumbnail_url(),
                Some("https://media.tenor.com/test/thumb.gif")
            );
            assert_eq!(
                v.fallback_tenor_url(),
                Some("https://tenor.com/view/test-cat-gif")
            );
            v.open_external_tenor()
                .expect("valid https tenor_url opens cleanly");
        });
        assert_eq!(
            opened_urls.lock().unwrap().as_slice(),
            &["https://tenor.com/view/test-cat-gif".to_string()]
        );

        // Hostile non-HTTPS / SSRF URLs must enter Fallback immediately and refuse open().
        let hostile_embed = GifEmbedInfo {
            mp4_url: "http://127.0.0.1/evil.mp4".to_string(),
            tenor_url: "javascript:alert(1)".to_string(),
            title: "Hostile".to_string(),
            thumbnail_url: Some("https://10.0.0.1/internal.gif".to_string()),
            width: None,
            height: None,
        };
        let hostile_view =
            cx.update(|window, cx| cx.new(|cx| GifEmbedView::new(hostile_embed, window, cx)));
        hostile_view.read_with(cx, |v, _| {
            assert!(matches!(v.state(), GifPlaybackState::Fallback { .. }));
            assert_eq!(v.fallback_thumbnail_url(), None);
            assert_eq!(v.fallback_tenor_url(), None);
            assert!(v.open_external_tenor().is_err());
            assert_eq!(v.display_size(), (DEFAULT_GIF_SIZE_PX, DEFAULT_GIF_SIZE_PX));
        });
    }

    #[gpui::test]
    async fn gif_view_streams_bgra_1frame_loop_and_drops_prev_image_on_every_swap(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let manager = init_test_globals(cx);
        let dropped = Arc::new(Mutex::new(Vec::<ImageId>::new()));
        let dropped_hook = Arc::clone(&dropped);
        manager.set_drop_image_observer(Arc::new(move |id| {
            dropped_hook.lock().unwrap().push(id);
        }));

        let mp4_url = "https://media.tenor.com/loop/bframes.mp4";
        manager.insert_cached_mp4(
            mp4_url.to_string(),
            Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES),
        );

        let (view, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            GifEmbedView::new(test_embed(mp4_url), window, cx)
        });

        // Advance through more than 12 frames to verify EOF rewind looping.
        for _ in 0..80 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.frames_presented() >= 14) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let presented = view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Playing);
            let frame = v.current_frame().expect("current 1-frame RenderImage");
            assert_eq!(frame.frame_count(), 1);
            assert_eq!(frame.size(0).width.0, 64);
            assert_eq!(frame.size(0).height.0, 48);
            v.frames_presented()
        });
        assert!(
            presented >= 14,
            "expected looping across 12-frame fixture (>= 14 frames), got {presented}"
        );

        let mid_stats = manager.stats();
        assert_eq!(
            mid_stats.live_images, 1,
            "strictly 1 GPU texture resident while streaming"
        );
        assert_eq!(
            mid_stats.dropped_images + 1,
            mid_stats.uploaded_images,
            "every previous frame must be dropped via window.drop_image on swap"
        );

        // Window hidden -> pauses and drops current texture immediately.
        let handle = cx.window_handle();
        cx.simulate_window_visibility_change(handle, WindowVisibility::Hidden);
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Paused);
            assert!(v.current_frame().is_none());
        });
        assert_eq!(manager.active_decoder_count(), 0);
        assert_eq!(manager.stats().live_images, 0);
        assert_eq!(
            manager.stats().dropped_images,
            manager.stats().uploaded_images
        );

        // Window visible again -> resumes streaming cleanly.
        cx.simulate_window_visibility_change(handle, WindowVisibility::Visible);
        for _ in 0..30 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.current_frame().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Playing);
            assert!(v.current_frame().is_some());
        });

        // Global pause_all_for_window_hidden() drops active decoder and GPU frame.
        manager.pause_all_for_window_hidden();
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Paused);
            assert!(v.current_frame().is_none());
        });
        assert_eq!(manager.active_decoder_count(), 0);
        assert_eq!(manager.stats().live_images, 0);

        // Resume window visibility -> resumes playback, then blur window -> pauses & drops texture.
        manager.resume_for_window_visible();
        for _ in 0..30 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.current_frame().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Playing);
            assert!(v.current_frame().is_some());
        });

        cx.deactivate_window();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Paused);
            assert!(v.current_frame().is_none());
        });
        assert_eq!(manager.active_decoder_count(), 0);
        assert_eq!(manager.stats().live_images, 0);

        // Reactivate window -> resumes, then toggling reduce_motion at runtime pauses & drops texture.
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        for _ in 0..30 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.current_frame().is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(view.read_with(cx, |v, _| v.current_frame().is_some()));

        cx.update(|_window, cx| cx.set_reduce_motion(true));
        cx.refresh().unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Paused);
            assert!(v.current_frame().is_none());
        });
        assert_eq!(manager.active_decoder_count(), 0);
        assert_eq!(manager.stats().live_images, 0);

        // Sign-out clears compressed MP4 cache and keeps active decoders & textures at 0.
        manager.clear_on_sign_out();
        cx.run_until_parked();
        assert_eq!(manager.cache_bytes(), 0);
        assert_eq!(manager.active_decoder_count(), 0);
        assert_eq!(manager.stats().live_images, 0);
        assert_eq!(
            manager.stats().dropped_images,
            manager.stats().uploaded_images
        );
    }

    #[gpui::test]
    async fn gif_view_rapid_scroll_over_6_views_caps_decoders_and_drops_textures_on_evict_and_unmount(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let manager = init_test_globals(cx);
        let dropped = Arc::new(Mutex::new(Vec::<ImageId>::new()));
        let dropped_hook = Arc::clone(&dropped);
        manager.set_drop_image_observer(Arc::new(move |id| {
            dropped_hook.lock().unwrap().push(id);
        }));

        for i in 0..10 {
            manager.insert_cached_mp4(
                format!("https://media.tenor.com/scroll/{i}.mp4"),
                Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES),
            );
        }

        // Phase 1: Mount first 6 GIF views and wait until all 6 have active GPU textures.
        let (host, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            let mut views = Vec::new();
            for i in 0..MAX_ACTIVE_DECODERS {
                let url = format!("https://media.tenor.com/scroll/{i}.mp4");
                views.push(cx.new(|cx| GifEmbedView::new(test_embed(&url), window, cx)));
            }
            MultiGifHost { views }
        });

        for _ in 0..40 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            if manager.stats().live_images == MAX_ACTIVE_DECODERS {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(manager.active_decoder_count(), MAX_ACTIVE_DECODERS);
        assert_eq!(manager.stats().live_images, MAX_ACTIVE_DECODERS);

        // Phase 2: Rapidly scroll 4 more GIF views into viewport (10 total mounted).
        // Oldest 4 must be LRU-evicted and drop their GPU textures immediately.
        host.update_in(cx, |h, window, cx| {
            for i in MAX_ACTIVE_DECODERS..10 {
                let url = format!("https://media.tenor.com/scroll/{i}.mp4");
                let v = cx.new(|cx| GifEmbedView::new(test_embed(&url), window, cx));
                assert!(
                    manager.active_decoder_count() <= MAX_ACTIVE_DECODERS,
                    "active decoders {} exceeded {} while mounting GIF #{i}",
                    manager.active_decoder_count(),
                    MAX_ACTIVE_DECODERS
                );
                h.views.push(v);
            }
            cx.notify();
        });

        for _ in 0..40 {
            cx.executor().advance_clock(MIN_FRAME_DELAY);
            cx.run_until_parked();
            assert!(manager.active_decoder_count() <= MAX_ACTIVE_DECODERS);
            let evicted_dropped = host.read_with(cx, |h, cx| {
                h.views[0..4]
                    .iter()
                    .all(|v| v.read(cx).current_frame().is_none())
            });
            if evicted_dropped && manager.stats().uploaded_images >= 14 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(manager.active_decoder_count(), MAX_ACTIVE_DECODERS);
        assert!(manager.stats().evictions >= 4);
        assert!(
            manager.stats().live_images <= MAX_ACTIVE_DECODERS,
            "live GPU textures {} must not exceed active decoder cap {}",
            manager.stats().live_images,
            MAX_ACTIVE_DECODERS
        );
        host.read_with(cx, |h, cx| {
            for (idx, v) in h.views[0..4].iter().enumerate() {
                assert!(
                    v.read(cx).current_frame().is_none(),
                    "evicted GIF #{idx} must have dropped its GPU texture"
                );
            }
        });

        // Phase 3: Scroll 2 active views off-screen via set_in_viewport(false).
        host.update_in(cx, |h, window, cx| {
            for v in &h.views[4..6] {
                v.update(cx, |gif, cx| gif.set_in_viewport(false, window, cx));
            }
        });
        cx.run_until_parked();
        assert_eq!(manager.active_decoder_count(), 4);
        assert!(manager.stats().live_images <= 4);

        // Phase 4: Unmount all 10 GIF views and verify zero leaked GPU textures.
        host.update(cx, |h, cx| {
            h.views.clear();
            cx.notify();
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        assert_eq!(manager.active_decoder_count(), 0);
        let final_stats = manager.stats();
        assert!(final_stats.uploaded_images > 0);
        assert_eq!(
            final_stats.live_images, 0,
            "unmounting all GIF views must leak 0 RenderImages"
        );
        assert_eq!(
            final_stats.dropped_images, final_stats.uploaded_images,
            "drop_image must be recorded for every uploaded RenderImage"
        );
        assert_eq!(dropped.lock().unwrap().len(), final_stats.uploaded_images);
    }

    #[test]
    fn drain_late_frames_drops_stale_buffered_frames_only_when_behind_schedule() {
        let mk = |pts_ms: u64| TimedBgraFrame {
            width: 2,
            height: 2,
            bgra: vec![pts_ms as u8; 16],
            pts: Duration::from_millis(pts_ms),
            duration: MIN_FRAME_DELAY,
        };

        let base = std::time::Instant::now();
        let (tx, mut rx) = mpsc::channel(FRAME_CHANNEL_CAPACITY);
        tx.try_send(Ok(mk(20))).unwrap();
        tx.try_send(Ok(mk(30))).unwrap();

        // On time (now == due): keeps current frame and leaves buffered frames untouched.
        let (kept, dropped) = drain_late_frames(mk(10), base, Some(base), &mut rx).unwrap();
        assert_eq!(kept.pts, Duration::from_millis(10));
        assert_eq!(dropped, 0);

        // Late (now > due + MIN_FRAME_DELAY): drains buffered frames and returns freshest.
        let late_now = base + Duration::from_millis(100);
        let (latest, dropped) = drain_late_frames(mk(10), late_now, Some(base), &mut rx).unwrap();
        assert_eq!(latest.pts, Duration::from_millis(30));
        assert_eq!(dropped, 2);

        // Buffered fallback error propagates cleanly even when draining late frames.
        tx.try_send(Err(GifFallbackRequired::new("corrupt frame")))
            .unwrap();
        let err = drain_late_frames(mk(40), late_now, Some(base), &mut rx)
            .expect_err("fallback error must propagate");
        assert!(err.reason.contains("corrupt"));
    }

    #[gpui::test]
    async fn gif_view_enforces_30fps_pacing_and_renders_across_all_theme_schemes(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let manager = init_test_globals(cx);
        let mp4_url = "https://media.tenor.com/pacing/bframes.mp4";
        manager.insert_cached_mp4(
            mp4_url.to_string(),
            Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES),
        );

        let (view, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            GifEmbedView::new(test_embed(mp4_url), window, cx)
        });

        // Wait for frame 0 to present.
        for _ in 0..30 {
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.frames_presented() >= 1) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let start_frames = view.read_with(cx, |v, _| v.frames_presented());
        assert_eq!(start_frames, 1);

        // Advancing 100 ms must present at most floor(100/33) = 3 additional frames (<= 30 FPS).
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        let after_100ms = view.read_with(cx, |v, _| v.frames_presented());
        assert!(
            after_100ms - start_frames <= 3,
            "GIF playback exceeded 30 FPS pacing: +{} frames in 100ms",
            after_100ms - start_frames
        );

        // Render across Light, Dim, and TrueBlack schemes cleanly.
        for scheme in [ThemeScheme::Light, ThemeScheme::Dim, ThemeScheme::TrueBlack] {
            cx.update(|_window, cx| CatbirdTheme::set_scheme(cx, scheme));
            cx.refresh().unwrap();
        }

        view.read_with(cx, |v, _| {
            assert_eq!(v.state(), &GifPlaybackState::Playing);
            assert_eq!(v.current_frame().expect("frame").frame_count(), 1);
        });
        assert_eq!(manager.stats().live_images, 1);

        // Clean pause releases texture with 0 leaks.
        view.update_in(cx, |v, window, cx| v.pause_and_drop_frame(window, cx));
        cx.run_until_parked();
        assert_eq!(manager.stats().live_images, 0);
        assert_eq!(
            manager.stats().dropped_images,
            manager.stats().uploaded_images
        );
    }
}
