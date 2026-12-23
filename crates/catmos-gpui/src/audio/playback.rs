//! Seekable cross-client voice playback controller with single-active playback,
//! lock-free `cpal 0.18.2` output callback with live linear resampling, 30 Hz GPUI
//! progress notifications, and a bounded 2-clip / 64 MiB decoded PCM LRU cache.

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use catmos_desktop_core::DecodedAudio;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream};
use futures::future::Either;
use gpui::{Context, Global, Task};
use tokio::sync::watch;

use crate::audio::{
    AudioError, PLAYBACK_LRU_MAX_BYTES, PLAYBACK_LRU_MAX_CLIPS, PROGRESS_NOTIFY_INTERVAL,
};

/// Immutable snapshot of active voice playback state for UI rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackSnapshot {
    pub active_blob_id: Option<String>,
    pub is_playing: bool,
    pub playhead_frame: usize,
    pub total_frames: usize,
    pub sample_rate: u32,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub progress: f32,
    pub last_error: Option<String>,
}

impl PlaybackSnapshot {
    pub fn idle(last_error: Option<String>) -> Self {
        Self {
            active_blob_id: None,
            is_playing: false,
            playhead_frame: 0,
            total_frames: 0,
            sample_rate: 0,
            duration_ms: 0,
            position_ms: 0,
            progress: 0.0,
            last_error,
        }
    }
}

/// Lock-free atomic state shared between [`AudioPlayerController`] and the real-time
/// `cpal` output callback.
#[derive(Debug)]
pub struct PlaybackSharedAtomics {
    pub playhead_frame: AtomicUsize,
    pub is_playing: AtomicBool,
    pub seek_generation: AtomicU64,
    pub eof_reached: AtomicBool,
    stream_error: Mutex<Option<String>>,
}

impl PlaybackSharedAtomics {
    pub fn new(initial_frame: usize, initial_playing: bool) -> Self {
        Self {
            playhead_frame: AtomicUsize::new(initial_frame),
            is_playing: AtomicBool::new(initial_playing),
            seek_generation: AtomicU64::new(1),
            eof_reached: AtomicBool::new(false),
            stream_error: Mutex::new(None),
        }
    }

    pub fn record_stream_error(&self, message: String) {
        self.is_playing.store(false, Ordering::Release);
        if let Ok(mut guard) = self.stream_error.lock()
            && guard.is_none()
        {
            *guard = Some(message);
        }
    }

    pub fn stream_error(&self) -> Option<String> {
        self.stream_error.lock().ok().and_then(|g| g.clone())
    }
}

/// Handle representing a live output audio stream (real `cpal::Stream` or test double).
pub trait ActiveStreamHandle: Send {
    fn play(&self) -> Result<(), AudioError>;
    fn pause(&self) -> Result<(), AudioError>;
}

/// Pluggable output backend (hardware `cpal` in production, silent in headless tests).
pub trait PlaybackBackend: Send + Sync {
    fn open_stream(
        &self,
        audio: DecodedAudio,
        shared: Arc<PlaybackSharedAtomics>,
    ) -> Result<Box<dyn ActiveStreamHandle>, AudioError>;
}

struct CpalStreamHandle(Stream);

impl ActiveStreamHandle for CpalStreamHandle {
    fn play(&self) -> Result<(), AudioError> {
        self.0.play().map_err(|e| AudioError::from_cpal(&e))
    }

    fn pause(&self) -> Result<(), AudioError> {
        match self.0.pause() {
            Ok(()) => Ok(()),
            // Some backends cannot pause hardware directly; our callback already zeroes output.
            Err(err) if err.kind() == cpal::ErrorKind::UnsupportedOperation => Ok(()),
            Err(err) => Err(AudioError::from_cpal(&err)),
        }
    }
}

/// Mutable state owned exclusively by the real-time output audio callback.
#[derive(Debug, Clone)]
pub(crate) struct OutputRenderCursor {
    src_pos: f64,
    seek_gen: u64,
}

impl OutputRenderCursor {
    pub(crate) fn new(initial_frame: usize) -> Self {
        Self {
            src_pos: initial_frame as f64,
            seek_gen: 0,
        }
    }
}

/// Lock-free real-time output callback body: linearly resamples `audio` from `audio.sample_rate`
/// to `dst_rate`, handles mono/stereo channel mapping, O(1) seek via `seek_generation`, and
/// zeroes output when paused or at EOF. Zero allocations, zero locks, zero syscalls.
pub(crate) fn render_output_frames<T>(
    out: &mut [T],
    audio: &DecodedAudio,
    dst_rate: u32,
    dst_channels: u16,
    shared: &PlaybackSharedAtomics,
    cursor: &mut OutputRenderCursor,
) where
    T: SizedSample + FromSample<f32>,
{
    let dst_ch = usize::from(dst_channels.max(1));
    if !shared.is_playing.load(Ordering::Acquire) {
        out.fill(T::EQUILIBRIUM);
        return;
    }

    let total_frames = audio.total_frames();
    let src_ch = usize::from(audio.channels);
    if total_frames == 0 || src_ch == 0 || dst_rate == 0 || audio.sample_rate == 0 {
        out.fill(T::EQUILIBRIUM);
        shared.is_playing.store(false, Ordering::Release);
        shared.eof_reached.store(true, Ordering::Release);
        return;
    }

    let seek_gen = shared.seek_generation.load(Ordering::Acquire);
    if seek_gen != cursor.seek_gen {
        cursor.seek_gen = seek_gen;
        cursor.src_pos = shared.playhead_frame.load(Ordering::Acquire) as f64;
    }

    let samples = &audio.samples;
    let step = f64::from(audio.sample_rate) / f64::from(dst_rate);
    let mut hit_eof = false;

    for frame in out.chunks_exact_mut(dst_ch) {
        let idx0 = cursor.src_pos as usize;
        if idx0 >= total_frames {
            frame.fill(T::EQUILIBRIUM);
            hit_eof = true;
            continue;
        }

        let frac = (cursor.src_pos - idx0 as f64) as f32;
        let idx1 = (idx0 + 1).min(total_frames - 1);

        let (left, right) = if src_ch == 1 {
            let s0 = samples[idx0];
            let s1 = samples[idx1];
            let s = s0 + frac * (s1 - s0);
            (s, s)
        } else {
            let base0 = idx0 * src_ch;
            let base1 = idx1 * src_ch;
            let l = samples[base0] + frac * (samples[base1] - samples[base0]);
            let r = samples[base0 + 1] + frac * (samples[base1 + 1] - samples[base0 + 1]);
            (l, r)
        };

        if dst_ch == 1 {
            frame[0] = T::from_sample(((left + right) * 0.5).clamp(-1.0, 1.0));
        } else {
            frame[0] = T::from_sample(left.clamp(-1.0, 1.0));
            frame[1] = T::from_sample(right.clamp(-1.0, 1.0));
            for ch in &mut frame[2..] {
                *ch = T::EQUILIBRIUM;
            }
        }

        cursor.src_pos += step;
    }

    if hit_eof || (cursor.src_pos as usize) >= total_frames {
        shared.playhead_frame.store(total_frames, Ordering::Release);
        shared.is_playing.store(false, Ordering::Release);
        shared.eof_reached.store(true, Ordering::Release);
    } else {
        shared.playhead_frame.store(
            (cursor.src_pos as usize).min(total_frames),
            Ordering::Release,
        );
    }
}

struct CpalPlaybackBackend;

impl PlaybackBackend for CpalPlaybackBackend {
    fn open_stream(
        &self,
        audio: DecodedAudio,
        shared: Arc<PlaybackSharedAtomics>,
    ) -> Result<Box<dyn ActiveStreamHandle>, AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(AudioError::NoOutputDevice)?;
        let supported = device
            .default_output_config()
            .map_err(|e| AudioError::from_cpal(&e))?;
        let config = supported.config();
        let dst_rate = config.sample_rate;
        let dst_channels = config.channels;
        let sample_format = supported.sample_format();
        let initial_frame = shared.playhead_frame.load(Ordering::Acquire);

        let err_shared = Arc::clone(&shared);
        let err_callback = move |err: cpal::Error| {
            if err.kind() == cpal::ErrorKind::DeviceChanged {
                tracing::info!("voice output device route changed: {err}");
                return;
            }
            if err.kind() == cpal::ErrorKind::Xrun {
                tracing::warn!("voice output buffer underrun: {err}");
                return;
            }
            tracing::error!("voice playback stream error: {err}");
            err_shared.record_stream_error(AudioError::from_cpal(&err).to_string());
        };

        let mut cursor = OutputRenderCursor::new(initial_frame);
        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    render_output_frames(
                        data,
                        &audio,
                        dst_rate,
                        dst_channels,
                        &shared,
                        &mut cursor,
                    );
                },
                err_callback,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    render_output_frames(
                        data,
                        &audio,
                        dst_rate,
                        dst_channels,
                        &shared,
                        &mut cursor,
                    );
                },
                err_callback,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    render_output_frames(
                        data,
                        &audio,
                        dst_rate,
                        dst_channels,
                        &shared,
                        &mut cursor,
                    );
                },
                err_callback,
                None,
            ),
            SampleFormat::I32 => device.build_output_stream(
                config,
                move |data: &mut [i32], _| {
                    render_output_frames(
                        data,
                        &audio,
                        dst_rate,
                        dst_channels,
                        &shared,
                        &mut cursor,
                    );
                },
                err_callback,
                None,
            ),
            other => {
                return Err(AudioError::UnsupportedConfig(format!(
                    "unsupported audio output sample format `{other}`"
                )));
            }
        }
        .map_err(|e| AudioError::from_cpal(&e))?;

        Ok(Box::new(CpalStreamHandle(stream)))
    }
}

struct NullStreamHandle;

impl ActiveStreamHandle for NullStreamHandle {
    fn play(&self) -> Result<(), AudioError> {
        Ok(())
    }

    fn pause(&self) -> Result<(), AudioError> {
        Ok(())
    }
}

struct NullPlaybackBackend;

impl PlaybackBackend for NullPlaybackBackend {
    fn open_stream(
        &self,
        _audio: DecodedAudio,
        _shared: Arc<PlaybackSharedAtomics>,
    ) -> Result<Box<dyn ActiveStreamHandle>, AudioError> {
        Ok(Box::new(NullStreamHandle))
    }
}

struct CachedClip {
    blob_id: String,
    audio: DecodedAudio,
}

struct ActivePlayback {
    activation_id: u64,
    blob_id: String,
    total_frames: usize,
    sample_rate: u32,
    duration_ms: u64,
    shared: Arc<PlaybackSharedAtomics>,
    stream: Option<Box<dyn ActiveStreamHandle>>,
}

struct PlaybackState {
    next_activation_id: u64,
    active: Option<ActivePlayback>,
    lru: VecDeque<CachedClip>,
    lru_bytes: usize,
    last_error: Option<String>,
}

impl PlaybackState {
    fn new() -> Self {
        Self {
            next_activation_id: 1,
            active: None,
            lru: VecDeque::with_capacity(PLAYBACK_LRU_MAX_CLIPS + 1),
            lru_bytes: 0,
            last_error: None,
        }
    }

    fn alloc_activation_id(&mut self) -> u64 {
        let id = self.next_activation_id;
        self.next_activation_id = self.next_activation_id.wrapping_add(1).max(1);
        id
    }

    fn take_active_stream_and_clear(&mut self) -> Option<Box<dyn ActiveStreamHandle>> {
        if let Some(mut active) = self.active.take() {
            active.shared.is_playing.store(false, Ordering::Release);
            active.stream.take()
        } else {
            None
        }
    }

    fn insert_lru(&mut self, blob_id: String, audio: DecodedAudio) {
        if let Some(pos) = self.lru.iter().position(|c| c.blob_id == blob_id)
            && let Some(removed) = self.lru.remove(pos)
        {
            self.lru_bytes = self.lru_bytes.saturating_sub(removed.audio.byte_len());
        }
        let added_bytes = audio.byte_len();
        self.lru.push_back(CachedClip { blob_id, audio });
        self.lru_bytes = self.lru_bytes.saturating_add(added_bytes);

        while self.lru.len() > PLAYBACK_LRU_MAX_CLIPS
            || (self.lru_bytes > PLAYBACK_LRU_MAX_BYTES && self.lru.len() > 1)
        {
            if let Some(evicted) = self.lru.pop_front() {
                self.lru_bytes = self.lru_bytes.saturating_sub(evicted.audio.byte_len());
            } else {
                break;
            }
        }
    }

    fn get_cached(&mut self, blob_id: &str) -> Option<DecodedAudio> {
        let pos = self.lru.iter().position(|c| c.blob_id == blob_id)?;
        let clip = self.lru.remove(pos)?;
        let audio = clip.audio.clone();
        self.lru.push_back(clip);
        Some(audio)
    }

    fn clear_cache(&mut self) {
        self.lru.clear();
        self.lru_bytes = 0;
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        let Some(active) = self.active.as_ref() else {
            return PlaybackSnapshot::idle(self.last_error.clone());
        };
        let playhead_frame = active
            .shared
            .playhead_frame
            .load(Ordering::Acquire)
            .min(active.total_frames);
        let is_playing = active.shared.is_playing.load(Ordering::Acquire);
        let progress = if active.total_frames == 0 {
            0.0
        } else {
            (playhead_frame as f32 / active.total_frames as f32).clamp(0.0, 1.0)
        };
        let position_ms = if active.sample_rate == 0 {
            0
        } else {
            ((playhead_frame as u128 * 1000) / u128::from(active.sample_rate))
                .min(u128::from(active.duration_ms)) as u64
        };
        let last_error = active
            .shared
            .stream_error()
            .or_else(|| self.last_error.clone());

        PlaybackSnapshot {
            active_blob_id: Some(active.blob_id.clone()),
            is_playing,
            playhead_frame,
            total_frames: active.total_frames,
            sample_rate: active.sample_rate,
            duration_ms: active.duration_ms,
            position_ms,
            progress,
            last_error,
        }
    }
}

struct AudioPlayerInner {
    state: Mutex<PlaybackState>,
    backend: Arc<dyn PlaybackBackend>,
    version_tx: watch::Sender<u64>,
}

impl AudioPlayerInner {
    fn notify_state_change(&self) {
        self.version_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    fn snapshot(&self) -> PlaybackSnapshot {
        self.state
            .lock()
            .map(|g| g.snapshot())
            .unwrap_or_else(|_| PlaybackSnapshot::idle(None))
    }
}

/// App-global seekable voice playback controller (`impl gpui::Global`).
///
/// Enforces single-active playback across the entire application, lock-free O(1)
/// click-to-seek, 30 Hz progress notifications while playing, and a bounded
/// `<= 2` clip / `<= 64 MiB` decoded PCM LRU cache evicted on conversation switch
/// and cleared on sign-out.
#[derive(Clone)]
pub struct AudioPlayerController {
    inner: Arc<AudioPlayerInner>,
}

impl Global for AudioPlayerController {}

impl Default for AudioPlayerController {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayerController {
    /// Creates a production playback controller backed by `cpal 0.18.2`.
    pub fn new() -> Self {
        Self::with_backend(Arc::new(CpalPlaybackBackend))
    }

    /// Creates a silent playback controller backed by a no-op stream for headless tests.
    pub fn new_headless() -> Self {
        Self::with_backend(Arc::new(NullPlaybackBackend))
    }

    /// Creates a playback controller backed by a custom [`PlaybackBackend`].
    pub fn with_backend(backend: Arc<dyn PlaybackBackend>) -> Self {
        let (version_tx, _version_rx) = watch::channel(0u64);
        Self {
            inner: Arc::new(AudioPlayerInner {
                state: Mutex::new(PlaybackState::new()),
                backend,
                version_tx,
            }),
        }
    }

    /// Loads `audio` for `blob_id` into the bounded LRU cache, pauses/drops any
    /// previously active voice clip (single-active playback), and starts playing
    /// from frame 0.
    pub fn load_and_play(&self, blob_id: String, audio: DecodedAudio) -> Result<(), AudioError> {
        if audio.channels == 0 || audio.channels > 2 || audio.sample_rate == 0 {
            return Err(AudioError::DecodeFailed(format!(
                "invalid decoded audio spec ({} Hz, {} ch)",
                audio.sample_rate, audio.channels
            )));
        }
        let total_frames = audio.total_frames();
        if total_frames == 0 {
            return Err(AudioError::DecodeFailed(
                "decoded voice clip contains zero frames".to_string(),
            ));
        }
        if audio.byte_len() > PLAYBACK_LRU_MAX_BYTES {
            return Err(AudioError::DecodeFailed(format!(
                "decoded voice clip ({} bytes) exceeds {} byte cache ceiling",
                audio.byte_len(),
                PLAYBACK_LRU_MAX_BYTES
            )));
        }

        let shared = Arc::new(PlaybackSharedAtomics::new(0, false));
        let (old_stream, activation_id) = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            let old_stream = state.take_active_stream_and_clear();
            state.insert_lru(blob_id.clone(), audio.clone());
            let activation_id = state.alloc_activation_id();
            state.last_error = None;
            state.active = Some(ActivePlayback {
                activation_id,
                blob_id,
                total_frames,
                sample_rate: audio.sample_rate,
                duration_ms: audio.duration_ms,
                shared: Arc::clone(&shared),
                stream: None,
            });
            (old_stream, activation_id)
        };

        // Always drop previous OS audio stream outside the state lock to avoid callback deadlocks.
        drop(old_stream);

        let stream = match self.inner.backend.open_stream(audio, Arc::clone(&shared)) {
            Ok(stream) => stream,
            Err(err) => {
                if let Ok(mut state) = self.inner.state.lock()
                    && state
                        .active
                        .as_ref()
                        .is_some_and(|a| a.activation_id == activation_id)
                {
                    state.last_error = Some(err.to_string());
                }
                self.inner.notify_state_change();
                return Err(err);
            }
        };

        shared.is_playing.store(true, Ordering::Release);
        if let Err(err) = stream.play() {
            shared.is_playing.store(false, Ordering::Release);
            drop(stream);
            if let Ok(mut state) = self.inner.state.lock()
                && state
                    .active
                    .as_ref()
                    .is_some_and(|a| a.activation_id == activation_id)
            {
                state.last_error = Some(err.to_string());
            }
            self.inner.notify_state_change();
            return Err(err);
        }

        let superseded_stream = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            if let Some(active) = state
                .active
                .as_mut()
                .filter(|a| a.activation_id == activation_id)
            {
                active.stream = Some(stream);
                None
            } else {
                shared.is_playing.store(false, Ordering::Release);
                Some(stream)
            }
        };
        drop(superseded_stream);

        self.inner.notify_state_change();
        Ok(())
    }

    /// Plays `blob_id` directly from the decoded LRU cache if present.
    /// Returns `Ok(true)` on cache hit or `Ok(false)` on cache miss.
    pub fn play_cached(&self, blob_id: &str) -> Result<bool, AudioError> {
        let cached = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            state.get_cached(blob_id)
        };
        match cached {
            Some(audio) => {
                self.load_and_play(blob_id.to_string(), audio)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Toggles pause/resume on the currently active voice clip.
    ///
    /// If playback previously finished at EOF, resuming rewinds to frame 0 automatically.
    pub fn toggle_pause(&self) {
        let rebuild_request = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            let Some(active) = state.active.as_mut() else {
                return;
            };

            let currently_playing = active.shared.is_playing.load(Ordering::Acquire);
            if currently_playing {
                active.shared.is_playing.store(false, Ordering::Release);
                if let Some(stream) = active.stream.as_ref() {
                    let _ = stream.pause();
                }
                None
            } else {
                let current_frame = active.shared.playhead_frame.load(Ordering::Acquire);
                if current_frame >= active.total_frames {
                    active.shared.playhead_frame.store(0, Ordering::Release);
                    active.shared.eof_reached.store(false, Ordering::Release);
                    active
                        .shared
                        .seek_generation
                        .fetch_add(1, Ordering::Release);
                }

                if let Some(stream) = active.stream.as_ref() {
                    active.shared.is_playing.store(true, Ordering::Release);
                    if stream.play().is_ok() {
                        None
                    } else {
                        active.shared.is_playing.store(false, Ordering::Release);
                        let dropped = active.stream.take();
                        let activation_id = active.activation_id;
                        let blob_id = active.blob_id.clone();
                        let shared = Arc::clone(&active.shared);
                        let audio = state.get_cached(&blob_id);
                        Some((dropped, activation_id, shared, audio))
                    }
                } else {
                    let activation_id = active.activation_id;
                    let blob_id = active.blob_id.clone();
                    let shared = Arc::clone(&active.shared);
                    let audio = state.get_cached(&blob_id);
                    Some((None, activation_id, shared, audio))
                }
            }
        };

        if let Some((old_stream, activation_id, shared, Some(audio))) = rebuild_request {
            drop(old_stream);
            match self.inner.backend.open_stream(audio, Arc::clone(&shared)) {
                Ok(stream) => {
                    shared.is_playing.store(true, Ordering::Release);
                    if let Err(err) = stream.play() {
                        shared.is_playing.store(false, Ordering::Release);
                        drop(stream);
                        if let Ok(mut state) = self.inner.state.lock()
                            && state
                                .active
                                .as_ref()
                                .is_some_and(|a| a.activation_id == activation_id)
                        {
                            state.last_error = Some(err.to_string());
                        }
                    } else {
                        let superseded = {
                            let mut state = self.inner.state.lock().expect("playback state lock");
                            if let Some(active) = state
                                .active
                                .as_mut()
                                .filter(|a| a.activation_id == activation_id)
                            {
                                active.stream = Some(stream);
                                state.last_error = None;
                                None
                            } else {
                                shared.is_playing.store(false, Ordering::Release);
                                Some(stream)
                            }
                        };
                        drop(superseded);
                    }
                }
                Err(err) => {
                    if let Ok(mut state) = self.inner.state.lock()
                        && state
                            .active
                            .as_ref()
                            .is_some_and(|a| a.activation_id == activation_id)
                    {
                        state.last_error = Some(err.to_string());
                    }
                }
            }
        }

        self.inner.notify_state_change();
    }

    /// Lock-free O(1) click-to-seek to `ratio` clamped to `[0.0, 1.0]`.
    ///
    /// Non-finite `NaN` ratios clamp safely to `0.0`.
    pub fn seek_ratio(&self, ratio: f32) {
        let clamped = if ratio.is_nan() {
            0.0
        } else {
            ratio.clamp(0.0, 1.0)
        };

        let changed = {
            let state = self.inner.state.lock().expect("playback state lock");
            if let Some(active) = state.active.as_ref() {
                let target = ((f64::from(clamped) * active.total_frames as f64) as usize)
                    .min(active.total_frames);
                active
                    .shared
                    .playhead_frame
                    .store(target, Ordering::Release);
                if target < active.total_frames {
                    active.shared.eof_reached.store(false, Ordering::Release);
                }
                active
                    .shared
                    .seek_generation
                    .fetch_add(1, Ordering::Release);
                true
            } else {
                false
            }
        };

        if changed {
            self.inner.notify_state_change();
        }
    }

    /// Seeks only if `blob_id` is currently the active voice clip.
    pub fn seek_ratio_for(&self, blob_id: &str, ratio: f32) {
        let is_active = self
            .inner
            .state
            .lock()
            .ok()
            .and_then(|g| g.active.as_ref().map(|a| a.blob_id == blob_id))
            .unwrap_or(false);
        if is_active {
            self.seek_ratio(ratio);
        }
    }

    /// Stops active playback and drops the OS audio stream while retaining cached PCM clips.
    pub fn stop(&self) {
        let old_stream = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            state.take_active_stream_and_clear()
        };
        drop(old_stream);
        self.inner.notify_state_change();
    }

    /// Stops playback and evicts the decoded PCM cache when switching conversations.
    pub fn evict_on_conversation_switch(&self) {
        let old_stream = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            let stream = state.take_active_stream_and_clear();
            state.clear_cache();
            stream
        };
        drop(old_stream);
        self.inner.notify_state_change();
    }

    /// Stops playback and wipes all cached decrypted PCM buffers and errors on sign-out.
    pub fn clear_on_sign_out(&self) {
        let old_stream = {
            let mut state = self.inner.state.lock().expect("playback state lock");
            let stream = state.take_active_stream_and_clear();
            state.clear_cache();
            state.last_error = None;
            stream
        };
        drop(old_stream);
        self.inner.notify_state_change();
    }

    /// Returns a consistent snapshot of the active voice clip and playhead position.
    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.inner.snapshot()
    }

    /// Returns `true` if `blob_id` is currently cached in the decoded PCM LRU.
    pub fn is_cached(&self, blob_id: &str) -> bool {
        self.inner
            .state
            .lock()
            .map(|g| g.lru.iter().any(|c| c.blob_id == blob_id))
            .unwrap_or(false)
    }

    /// Number of decoded voice clips currently held in the LRU cache (`<= 2`).
    pub fn cache_len(&self) -> usize {
        self.inner.state.lock().map(|g| g.lru.len()).unwrap_or(0)
    }

    /// Total heap bytes of decoded `f32` PCM currently held in the LRU cache (`<= 64 MiB`).
    pub fn cache_bytes(&self) -> usize {
        self.inner.state.lock().map(|g| g.lru_bytes).unwrap_or(0)
    }

    /// Subscribes to playback state-change notifications (play, pause, seek, stop, switch).
    pub fn subscribe_state(&self) -> watch::Receiver<u64> {
        self.inner.version_tx.subscribe()
    }

    /// Spawns a GPUI view progress notifier that calls `cx.notify()` at ~30 Hz (every 33 ms)
    /// while audio is actively playing, immediately on any state transition (play/pause/seek/stop),
    /// and parks with zero CPU usage while paused or idle.
    ///
    /// Dropping the returned [`Task`] stops the notifier cleanly.
    pub fn spawn_progress_notifier<V: 'static>(&self, cx: &mut Context<V>) -> Task<()> {
        let inner = Arc::clone(&self.inner);
        let mut state_rx = self.subscribe_state();

        cx.spawn(async move |this, cx| {
            loop {
                let is_playing = inner.snapshot().is_playing;
                if is_playing {
                    let tick = pin!(cx.background_executor().timer(PROGRESS_NOTIFY_INTERVAL));
                    let changed = pin!(state_rx.changed());
                    match futures::future::select(tick, changed).await {
                        Either::Left(_) => {}
                        Either::Right((Err(_), _)) => break,
                        Either::Right((Ok(()), _)) => {}
                    }
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                } else {
                    if state_rx.changed().await.is_err() {
                        break;
                    }
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, IntoElement, Render, TestAppContext, Window, div};
    use std::time::Duration;

    fn make_clip(frames: usize, rate: u32, channels: u16, amplitude: f32) -> DecodedAudio {
        let total_samples = frames * usize::from(channels);
        let mut samples = Vec::with_capacity(total_samples);
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * amplitude;
            for _ in 0..channels {
                samples.push(s);
            }
        }
        DecodedAudio {
            samples: Arc::new(samples),
            sample_rate: rate,
            channels,
            duration_ms: (frames as u64 * 1000) / u64::from(rate),
        }
    }

    struct TrackingStreamHandle {
        blob_id: String,
        shared: Arc<PlaybackSharedAtomics>,
        paused_events: Arc<Mutex<Vec<String>>>,
        dropped_events: Arc<Mutex<Vec<String>>>,
    }

    impl ActiveStreamHandle for TrackingStreamHandle {
        fn play(&self) -> Result<(), AudioError> {
            Ok(())
        }

        fn pause(&self) -> Result<(), AudioError> {
            self.paused_events
                .lock()
                .unwrap()
                .push(self.blob_id.clone());
            Ok(())
        }
    }

    impl Drop for TrackingStreamHandle {
        fn drop(&mut self) {
            assert!(
                !self.shared.is_playing.load(Ordering::Acquire),
                "previous stream must be paused/silenced before being dropped"
            );
            self.dropped_events
                .lock()
                .unwrap()
                .push(self.blob_id.clone());
        }
    }

    struct TrackingBackend {
        opened_count: AtomicUsize,
        paused_events: Arc<Mutex<Vec<String>>>,
        dropped_events: Arc<Mutex<Vec<String>>>,
    }

    impl TrackingBackend {
        fn new() -> Self {
            Self {
                opened_count: AtomicUsize::new(0),
                paused_events: Arc::new(Mutex::new(Vec::new())),
                dropped_events: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl PlaybackBackend for TrackingBackend {
        fn open_stream(
            &self,
            _audio: DecodedAudio,
            shared: Arc<PlaybackSharedAtomics>,
        ) -> Result<Box<dyn ActiveStreamHandle>, AudioError> {
            let idx = self.opened_count.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(TrackingStreamHandle {
                blob_id: format!("stream-{idx}"),
                shared,
                paused_events: Arc::clone(&self.paused_events),
                dropped_events: Arc::clone(&self.dropped_events),
            }))
        }
    }

    #[test]
    fn playback_controller_seeks_o1_enforces_single_active_and_2_clip_lru() {
        let backend = Arc::new(TrackingBackend::new());
        let controller = AudioPlayerController::with_backend(Arc::clone(&backend) as _);

        // Load clip A (2 s @ 48 kHz mono = 96_000 frames).
        controller
            .load_and_play("clip-a".to_string(), make_clip(96_000, 48_000, 1, 0.5))
            .expect("load clip-a");
        let snap = controller.snapshot();
        assert_eq!(snap.active_blob_id.as_deref(), Some("clip-a"));
        assert!(snap.is_playing);
        assert_eq!(snap.total_frames, 96_000);
        assert_eq!(snap.playhead_frame, 0);

        // O(1) seek to 50% => exact total_frames / 2.
        controller.seek_ratio(0.5);
        let snap = controller.snapshot();
        assert_eq!(snap.playhead_frame, 48_000);
        assert_eq!(snap.position_ms, 1_000);
        assert!((snap.progress - 0.5).abs() < 1e-4);

        // Seek clamping on out-of-range and non-finite inputs.
        controller.seek_ratio(-0.75);
        assert_eq!(controller.snapshot().playhead_frame, 0);
        controller.seek_ratio(1.5);
        assert_eq!(controller.snapshot().playhead_frame, 96_000);
        controller.seek_ratio(f32::NAN);
        assert_eq!(controller.snapshot().playhead_frame, 0);
        controller.seek_ratio(f32::INFINITY);
        assert_eq!(controller.snapshot().playhead_frame, 96_000);
        controller.seek_ratio(f32::NEG_INFINITY);
        assert_eq!(controller.snapshot().playhead_frame, 0);

        // Pause and resume, plus auto-rewind when resuming from EOF.
        controller.toggle_pause();
        assert!(!controller.snapshot().is_playing);
        assert_eq!(backend.paused_events.lock().unwrap().len(), 1);
        controller.seek_ratio(1.0);
        assert_eq!(controller.snapshot().playhead_frame, 96_000);
        controller.toggle_pause();
        assert!(controller.snapshot().is_playing);
        assert_eq!(
            controller.snapshot().playhead_frame,
            0,
            "resuming at EOF must rewind to frame 0"
        );

        // Single-active-playback switching: loading clip B pauses & drops clip A's stream.
        controller
            .load_and_play("clip-b".to_string(), make_clip(48_000, 48_000, 1, 0.5))
            .expect("load clip-b");
        assert_eq!(
            backend.dropped_events.lock().unwrap().as_slice(),
            &["stream-0"]
        );
        assert_eq!(
            controller.snapshot().active_blob_id.as_deref(),
            Some("clip-b")
        );
        assert!(controller.snapshot().is_playing);
        assert_eq!(controller.cache_len(), 2);

        // Loading clip C evicts clip A so LRU stays <= 2 clips and <= 64 MiB.
        controller
            .load_and_play("clip-c".to_string(), make_clip(48_000, 48_000, 1, 0.5))
            .expect("load clip-c");
        assert_eq!(controller.cache_len(), 2);
        assert!(!controller.is_cached("clip-a"));
        assert!(controller.is_cached("clip-b"));
        assert!(controller.is_cached("clip-c"));
        assert!(controller.cache_bytes() <= PLAYBACK_LRU_MAX_BYTES);

        // Byte-budget LRU eviction: two 36 MiB clips exceed 64 MiB so only the newest stays.
        let clip_36mib = DecodedAudio {
            samples: Arc::new(vec![0.1f32; 9 * 1024 * 1024]), // 36 MiB
            sample_rate: 48_000,
            channels: 1,
            duration_ms: 196_608,
        };
        controller
            .load_and_play("big-1".to_string(), clip_36mib.clone())
            .expect("load big-1");
        controller
            .load_and_play("big-2".to_string(), clip_36mib)
            .expect("load big-2");
        assert_eq!(controller.cache_len(), 1);
        assert!(!controller.is_cached("big-1"));
        assert!(controller.is_cached("big-2"));
        assert!(controller.cache_bytes() <= PLAYBACK_LRU_MAX_BYTES);

        // Conversation switch stops playback and evicts cache.
        controller.evict_on_conversation_switch();
        assert_eq!(controller.snapshot().active_blob_id, None);
        assert!(!controller.snapshot().is_playing);
        assert_eq!(controller.cache_len(), 0);
        assert_eq!(controller.cache_bytes(), 0);

        // Reload then clear on sign-out wipes active stream and cache completely.
        controller
            .load_and_play("clip-d".to_string(), make_clip(24_000, 48_000, 1, 0.5))
            .expect("load clip-d");
        assert_eq!(controller.cache_len(), 1);
        controller.clear_on_sign_out();
        assert_eq!(controller.snapshot().active_blob_id, None);
        assert!(!controller.snapshot().is_playing);
        assert_eq!(controller.cache_len(), 0);
        assert_eq!(controller.cache_bytes(), 0);
    }

    #[test]
    fn output_renderer_resamples_seeks_pauses_and_stops_at_eof() {
        // 24 kHz mono ramp (0..1000) -> 48 kHz stereo output (ratio = 0.5).
        let frames = 100usize;
        let samples: Vec<f32> = (0..frames).map(|i| i as f32 / frames as f32).collect();
        let audio = DecodedAudio {
            samples: Arc::new(samples),
            sample_rate: 24_000,
            channels: 1,
            duration_ms: 4,
        };
        let shared = Arc::new(PlaybackSharedAtomics::new(0, true));
        let mut cursor = OutputRenderCursor::new(0);

        // Render 40 stereo output frames (= 20 source frames at 24 kHz -> 48 kHz).
        let mut out_f32 = vec![0.0f32; 40 * 2];
        render_output_frames(&mut out_f32, &audio, 48_000, 2, &shared, &mut cursor);
        assert_eq!(shared.playhead_frame.load(Ordering::Acquire), 20);
        // Frame 0 = source 0.0, Frame 1 = interpolated source 0.5 (0.005).
        assert!((out_f32[0] - 0.0).abs() < 1e-5);
        assert_eq!(out_f32[0], out_f32[1]);
        assert!((out_f32[2] - 0.005).abs() < 1e-4);
        assert_eq!(out_f32[2], out_f32[3]);

        // Paused state fills silence and leaves playhead untouched.
        shared.is_playing.store(false, Ordering::Release);
        out_f32.fill(0.99);
        render_output_frames(&mut out_f32, &audio, 48_000, 2, &shared, &mut cursor);
        assert!(out_f32.iter().all(|&s| s == 0.0));
        assert_eq!(shared.playhead_frame.load(Ordering::Acquire), 20);

        // Mid-playback O(1) seek to frame 90, resume, and run past EOF.
        shared.playhead_frame.store(90, Ordering::Release);
        shared.seek_generation.fetch_add(1, Ordering::Release);
        shared.is_playing.store(true, Ordering::Release);

        // 10 remaining source frames = 20 stereo output frames; render 40 stereo frames -> tail is silence.
        let mut out_i16 = vec![i16::MAX; 40 * 2];
        render_output_frames(&mut out_i16, &audio, 48_000, 2, &shared, &mut cursor);
        assert!(!shared.is_playing.load(Ordering::Acquire));
        assert!(shared.eof_reached.load(Ordering::Acquire));
        assert_eq!(shared.playhead_frame.load(Ordering::Acquire), frames);
        // First rendered sample corresponds to source frame 90 (0.90).
        let first_val = f32::from(out_i16[0]) / f32::from(i16::MAX);
        assert!((first_val - 0.90).abs() < 0.02);
        // Tail past frame 20 must be exact silence.
        assert!(out_i16[40..].iter().all(|&s| s == 0));

        // Verify stereo source -> mono output downmix across U16 and I32 output formats.
        let stereo_audio = DecodedAudio {
            samples: Arc::new(vec![0.8f32, 0.2f32, -0.8f32, -0.2f32]),
            sample_rate: 48_000,
            channels: 2,
            duration_ms: 1,
        };
        let shared_u16 = Arc::new(PlaybackSharedAtomics::new(0, true));
        let mut cursor_u16 = OutputRenderCursor::new(0);
        let mut out_u16 = vec![0u16; 2];
        render_output_frames(
            &mut out_u16,
            &stereo_audio,
            48_000,
            1,
            &shared_u16,
            &mut cursor_u16,
        );
        // Downmixed mono values are +0.5 (~49_152) and -0.5 (~16_384).
        assert!((i32::from(out_u16[0]) - 49_152).abs() <= 4);
        assert!((i32::from(out_u16[1]) - 16_384).abs() <= 4);

        let shared_i32 = Arc::new(PlaybackSharedAtomics::new(0, true));
        let mut cursor_i32 = OutputRenderCursor::new(0);
        let mut out_i32 = vec![0i32; 2];
        render_output_frames(
            &mut out_i32,
            &stereo_audio,
            48_000,
            1,
            &shared_i32,
            &mut cursor_i32,
        );
        assert!((out_i32[0] - i32::MAX / 2).abs() <= 256);
        assert!((out_i32[1] + i32::MAX / 2).abs() <= 256);
    }

    struct ProgressWatcherView {
        _notifier: Task<()>,
    }

    impl Render for ProgressWatcherView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    async fn playback_controller_global_and_30hz_progress_notifier(cx: &mut TestAppContext) {
        let controller = AudioPlayerController::new_headless();
        cx.update(|cx| {
            cx.set_global(controller.clone());
        });

        let notify_count = Arc::new(AtomicUsize::new(0));
        let notify_count_obs = Arc::clone(&notify_count);

        let view = cx.update(|cx| {
            let ctrl = cx.global::<AudioPlayerController>().clone();
            let view = cx.new(|cx| ProgressWatcherView {
                _notifier: ctrl.spawn_progress_notifier(cx),
            });
            cx.observe(&view, move |_, _| {
                notify_count_obs.fetch_add(1, Ordering::SeqCst);
            })
            .detach();
            view
        });

        cx.run_until_parked();
        assert_eq!(notify_count.load(Ordering::SeqCst), 0);

        // Starting playback wakes notifier immediately and ticks at 30 Hz (every 33 ms).
        cx.update(|cx| {
            cx.global::<AudioPlayerController>()
                .load_and_play("clip-30hz".to_string(), make_clip(48_000, 48_000, 1, 0.4))
                .expect("load clip");
        });
        cx.run_until_parked();
        let after_start = notify_count.load(Ordering::SeqCst);
        assert!(
            after_start >= 1,
            "starting playback must notify immediately"
        );

        for _ in 0..4 {
            cx.executor().advance_clock(PROGRESS_NOTIFY_INTERVAL);
            cx.run_until_parked();
        }
        let after_ticks = notify_count.load(Ordering::SeqCst);
        assert!(
            after_ticks >= after_start + 4,
            "expected >= 4 progress ticks at 30 Hz, got {} -> {}",
            after_start,
            after_ticks
        );

        // Pausing stops 30 Hz polling so advancing clock produces zero extra ticks.
        cx.update(|cx| {
            cx.global::<AudioPlayerController>().toggle_pause();
        });
        cx.run_until_parked();
        let after_pause = notify_count.load(Ordering::SeqCst);
        cx.executor().advance_clock(Duration::from_millis(330));
        cx.run_until_parked();
        assert_eq!(
            notify_count.load(Ordering::SeqCst),
            after_pause,
            "paused playback must not spin 30 Hz notifications"
        );

        // Seeking while paused immediately notifies the UI.
        cx.update(|cx| {
            cx.global::<AudioPlayerController>().seek_ratio(0.25);
        });
        cx.run_until_parked();
        assert!(notify_count.load(Ordering::SeqCst) > after_pause);

        drop(view);
    }
}
