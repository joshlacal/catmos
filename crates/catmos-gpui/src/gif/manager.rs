//! Global `GifPlayerManager`: compressed MP4 LRU cache, active decoder cap,
//! window-visibility/sign-out pause controls, and strict GPU `RenderImage` drop
//! accounting.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use catmos_desktop_core::media_gif::{
    GIF_MIN_FRAME_DELAY, GifFallbackRequired, TimedBgraFrame, fetch_gif_mp4_bounded,
    validate_gif_url,
};
use gpui::{App, Global, ImageId, RenderImage, Window};
use smallvec::SmallVec;
use tokio::sync::{oneshot, watch};

/// Maximum compressed MP4 bytes retained in the shared LRU cache (32 MiB).
pub const MAX_MP4_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum concurrent active MP4 GIF decoders across the viewport.
pub const MAX_ACTIVE_DECODERS: usize = 6;

/// Bounded double-buffered channel capacity per active decoder.
pub const FRAME_CHANNEL_CAPACITY: usize = 2;

/// Minimum frame interval (`33 ms` => `<= 30 FPS`).
pub const MIN_FRAME_DELAY: Duration = GIF_MIN_FRAME_DELAY;

/// Unique identifier for a mounted [`super::GifEmbedView`] slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GifSlotId(pub u64);

/// Lease granted to an active GIF decoder slot.
///
/// When [`GifPlayerManager`] evicts the slot (due to the [`MAX_ACTIVE_DECODERS`]
/// LRU cap, [`GifPlayerManager::pause_all_for_window_hidden`], or
/// [`GifPlayerManager::clear_on_sign_out`]), `cancel` is set to `true` and
/// `evict_rx` resolves immediately so the owning view tears down its decoder
/// and calls `window.drop_image(prev)`.
pub struct DecoderLease {
    pub slot_id: GifSlotId,
    pub cancel: Arc<AtomicBool>,
    pub evict_rx: oneshot::Receiver<()>,
}

/// Snapshot of [`GifPlayerManager`] metrics for diagnostics and verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GifManagerStats {
    pub active_decoders: usize,
    pub max_active_decoders: usize,
    pub cache_bytes: usize,
    pub max_cache_bytes: usize,
    pub cache_entries: usize,
    pub uploaded_images: usize,
    pub dropped_images: usize,
    pub live_images: usize,
    pub evictions: usize,
}

/// Clamps any frame display delay to at least [`MIN_FRAME_DELAY`] (`<= 30 FPS`).
pub fn clamp_frame_delay(raw: Duration) -> Duration {
    raw.max(MIN_FRAME_DELAY)
}

/// Converts one decoded BGRA frame into a strictly 1-frame GPUI [`RenderImage`].
///
/// Never constructs a multi-frame `RenderImage`; `catmos-desktop-core::media_gif`
/// already converts YUV directly into GPUI's `[B, G, R, A]` byte order.
pub fn timed_frame_to_render_image(frame: TimedBgraFrame) -> Option<Arc<RenderImage>> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let expected_bytes = (frame.width as usize)
        .checked_mul(frame.height as usize)?
        .checked_mul(4)?;
    if frame.bgra.len() != expected_bytes {
        return None;
    }
    let bgra_img = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra)?;
    let img_frame = image::Frame::new(bgra_img);
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(
        img_frame, 1,
    ))))
}

struct CompressedMp4Lru {
    entries: HashMap<String, Bytes>,
    order: VecDeque<String>,
    total_bytes: usize,
    max_bytes: usize,
}

impl CompressedMp4Lru {
    fn new(max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            max_bytes,
        }
    }

    fn promote(&mut self, url: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == url)
            && let Some(key) = self.order.remove(pos)
        {
            self.order.push_back(key);
        }
    }

    fn get(&mut self, url: &str) -> Option<Bytes> {
        let bytes = self.entries.get(url)?.clone();
        self.promote(url);
        Some(bytes)
    }

    fn insert(&mut self, url: String, bytes: Bytes) -> bool {
        let new_len = bytes.len();
        if new_len > self.max_bytes {
            return false;
        }

        if let Some(old) = self.entries.remove(&url) {
            self.total_bytes = self.total_bytes.saturating_sub(old.len());
            if let Some(pos) = self.order.iter().position(|k| k == &url) {
                self.order.remove(pos);
            }
        }

        while self.total_bytes.saturating_add(new_len) > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(new_len);
        self.entries.insert(url.clone(), bytes);
        self.order.push_back(url);
        true
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
}

struct ActiveDecoderSlot {
    slot_id: GifSlotId,
    _mp4_url: String,
    cancel: Arc<AtomicBool>,
    evict_tx: Option<oneshot::Sender<()>>,
}

struct ManagerInner {
    mp4_cache: CompressedMp4Lru,
    active_slots: VecDeque<ActiveDecoderSlot>,
    max_active_decoders: usize,
    window_hidden: bool,
    live_images: HashSet<ImageId>,
    uploaded_images: usize,
    dropped_images: usize,
    evictions: usize,
    drop_observer: Option<Arc<dyn Fn(ImageId) + Send + Sync>>,
}

struct ManagerState {
    next_slot_id: AtomicU64,
    http_client: reqwest::Client,
    pause_tx: watch::Sender<u64>,
    resume_tx: watch::Sender<u64>,
    sign_out_tx: watch::Sender<u64>,
    inner: Mutex<ManagerInner>,
}

/// Shared GPUI [`Global`] managing compressed MP4 caching (`<= 32 MiB`), active
/// decoder LRU eviction (`<= 6`), window-hidden pauses, sign-out cleanup, and
/// exact `window.drop_image` accounting.
#[derive(Clone)]
pub struct GifPlayerManager {
    state: Arc<ManagerState>,
}

impl Global for GifPlayerManager {}

impl Default for GifPlayerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl GifPlayerManager {
    pub fn new() -> Self {
        Self::with_limits(MAX_MP4_CACHE_BYTES, MAX_ACTIVE_DECODERS)
    }

    pub fn with_limits(max_cache_bytes: usize, max_active_decoders: usize) -> Self {
        let (pause_tx, _) = watch::channel(0u64);
        let (resume_tx, _) = watch::channel(0u64);
        let (sign_out_tx, _) = watch::channel(0u64);

        Self {
            state: Arc::new(ManagerState {
                next_slot_id: AtomicU64::new(1),
                http_client: reqwest::Client::new(),
                pause_tx,
                resume_tx,
                sign_out_tx,
                inner: Mutex::new(ManagerInner {
                    mp4_cache: CompressedMp4Lru::new(max_cache_bytes),
                    active_slots: VecDeque::new(),
                    max_active_decoders,
                    window_hidden: false,
                    live_images: HashSet::new(),
                    uploaded_images: 0,
                    dropped_images: 0,
                    evictions: 0,
                    drop_observer: None,
                }),
            }),
        }
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }

    /// Returns the registered global [`GifPlayerManager`], installing one if absent.
    pub fn global_or_init(cx: &mut App) -> Self {
        if let Some(existing) = cx.try_global::<Self>() {
            existing.clone()
        } else {
            let mgr = Self::new();
            cx.set_global(mgr.clone());
            mgr
        }
    }

    pub fn next_slot_id(&self) -> GifSlotId {
        GifSlotId(self.state.next_slot_id.fetch_add(1, Ordering::Relaxed))
    }

    pub fn get_cached_mp4(&self, url: &str) -> Option<Bytes> {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.mp4_cache.get(url)
    }

    pub fn insert_cached_mp4(&self, url: String, bytes: Bytes) -> bool {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.mp4_cache.insert(url, bytes)
    }

    pub fn cache_bytes(&self) -> usize {
        let inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.mp4_cache.total_bytes
    }

    pub fn cache_len(&self) -> usize {
        let inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.mp4_cache.entries.len()
    }

    /// Validates `url` for strict HTTPS/non-private-IP, serves from the shared
    /// `<= 32 MiB` LRU cache on hit, or fetches via `fetch_gif_mp4_bounded`.
    pub async fn fetch_mp4(&self, url: &str) -> Result<Bytes, GifFallbackRequired> {
        let parsed = validate_gif_url(url)?;
        if let Some(cached) = self.get_cached_mp4(parsed.as_str()) {
            return Ok(cached);
        }
        if parsed.as_str() != url
            && let Some(cached) = self.get_cached_mp4(url)
        {
            return Ok(cached);
        }

        let bytes = fetch_gif_mp4_bounded(&self.state.http_client, parsed.as_str()).await?;
        self.insert_cached_mp4(parsed.as_str().to_string(), bytes.clone());
        Ok(bytes)
    }

    /// Acquires an active decoder slot for `slot_id`, evicting the least recently
    /// used decoder(s) whenever the pool reaches `max_active_decoders` (`<= 6`).
    pub fn acquire_decoder_slot(&self, slot_id: GifSlotId, mp4_url: String) -> DecoderLease {
        let mut evicted_notifiers = Vec::new();
        let lease = {
            let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());

            // Cancel any previous lease belonging to the same slot before re-acquiring.
            if let Some(pos) = inner.active_slots.iter().position(|s| s.slot_id == slot_id)
                && let Some(mut old) = inner.active_slots.remove(pos)
            {
                old.cancel.store(true, Ordering::Release);
                let _ = old.evict_tx.take();
            }

            let cancel = Arc::new(AtomicBool::new(false));
            let (evict_tx, evict_rx) = oneshot::channel();

            if inner.max_active_decoders == 0 {
                cancel.store(true, Ordering::Release);
                let _ = evict_tx.send(());
                return DecoderLease {
                    slot_id,
                    cancel,
                    evict_rx,
                };
            }

            while inner.active_slots.len() >= inner.max_active_decoders {
                let Some(mut evicted) = inner.active_slots.pop_front() else {
                    break;
                };
                evicted.cancel.store(true, Ordering::Release);
                if let Some(tx) = evicted.evict_tx.take() {
                    evicted_notifiers.push(tx);
                }
                inner.evictions = inner.evictions.saturating_add(1);
            }

            inner.active_slots.push_back(ActiveDecoderSlot {
                slot_id,
                _mp4_url: mp4_url,
                cancel: Arc::clone(&cancel),
                evict_tx: Some(evict_tx),
            });

            DecoderLease {
                slot_id,
                cancel,
                evict_rx,
            }
        };

        for tx in evicted_notifiers {
            let _ = tx.send(());
        }

        lease
    }

    /// Promotes `slot_id` to most-recently-used if it is currently active.
    pub fn touch_decoder_slot(&self, slot_id: GifSlotId) {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = inner.active_slots.iter().position(|s| s.slot_id == slot_id)
            && let Some(slot) = inner.active_slots.remove(pos)
        {
            inner.active_slots.push_back(slot);
        }
    }

    /// Releases `slot_id` from the active decoder pool and signals cancellation.
    pub fn release_decoder_slot(&self, slot_id: GifSlotId) {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = inner.active_slots.iter().position(|s| s.slot_id == slot_id)
            && let Some(mut slot) = inner.active_slots.remove(pos)
        {
            slot.cancel.store(true, Ordering::Release);
            let _ = slot.evict_tx.take();
        }
    }

    pub fn active_decoder_count(&self) -> usize {
        let inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.active_slots.len()
    }

    pub fn is_decoder_active(&self, slot_id: GifSlotId) -> bool {
        let inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.active_slots.iter().any(|s| s.slot_id == slot_id)
    }

    /// Pauses and tears down all active decoders when the app window hides or
    /// loses visibility, keeping the compressed MP4 cache warm for quick resume.
    pub fn pause_all_for_window_hidden(&self) {
        let evicted_notifiers = {
            let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.window_hidden = true;
            let mut notifiers = Vec::with_capacity(inner.active_slots.len());
            while let Some(mut slot) = inner.active_slots.pop_front() {
                slot.cancel.store(true, Ordering::Release);
                if let Some(tx) = slot.evict_tx.take() {
                    notifiers.push(tx);
                }
            }
            notifiers
        };

        for tx in evicted_notifiers {
            let _ = tx.send(());
        }
        let next = self.state.pause_tx.borrow().wrapping_add(1);
        let _ = self.state.pause_tx.send(next);
    }

    /// Marks the window visible again and notifies mounted GIF views to resume
    /// if eligible (in viewport, active, not paused, and honoring reduce-motion).
    pub fn resume_for_window_visible(&self) {
        {
            let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.window_hidden = false;
        }
        let next = self.state.resume_tx.borrow().wrapping_add(1);
        let _ = self.state.resume_tx.send(next);
    }

    pub fn set_window_visible(&self, visible: bool) {
        if visible {
            self.resume_for_window_visible();
        } else {
            self.pause_all_for_window_hidden();
        }
    }

    pub fn is_window_hidden(&self) -> bool {
        let inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.window_hidden
    }

    /// Evicts all active decoders, notifies mounted views to drop GPU textures,
    /// and clears the compressed MP4 cache on account sign-out.
    pub fn clear_on_sign_out(&self) {
        let evicted_notifiers = {
            let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.mp4_cache.clear();
            let mut notifiers = Vec::with_capacity(inner.active_slots.len());
            while let Some(mut slot) = inner.active_slots.pop_front() {
                slot.cancel.store(true, Ordering::Release);
                if let Some(tx) = slot.evict_tx.take() {
                    notifiers.push(tx);
                }
            }
            notifiers
        };

        for tx in evicted_notifiers {
            let _ = tx.send(());
        }
        let next = self.state.sign_out_tx.borrow().wrapping_add(1);
        let _ = self.state.sign_out_tx.send(next);
    }

    pub(crate) fn subscribe_pause(&self) -> watch::Receiver<u64> {
        self.state.pause_tx.subscribe()
    }

    pub(crate) fn subscribe_resume(&self) -> watch::Receiver<u64> {
        self.state.resume_tx.subscribe()
    }

    pub(crate) fn subscribe_sign_out(&self) -> watch::Receiver<u64> {
        self.state.sign_out_tx.subscribe()
    }

    /// Records that a single-frame [`RenderImage`] has been installed for GPU paint.
    pub fn record_image_uploaded(&self, _slot_id: GifSlotId, image_id: ImageId) {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.live_images.insert(image_id) {
            inner.uploaded_images = inner.uploaded_images.saturating_add(1);
        }
    }

    /// Drops `image` from the window's GPU sprite atlas (`window.drop_image`)
    /// and records the drop idempotently.
    pub fn drop_image_in_window(&self, image: Arc<RenderImage>, window: &mut Window) {
        self.drop_image_with_callback(image, |img| {
            let _ = window.drop_image(img);
        });
    }

    /// Drops `image` across all open windows (`cx.drop_image(img, None)`) when a
    /// `&mut Window` handle is no longer available (e.g. during `App` release).
    pub fn drop_image_in_app(&self, image: Arc<RenderImage>, cx: &mut App) {
        self.drop_image_with_callback(image, |img| {
            cx.drop_image(img, None);
        });
    }

    /// Core idempotent drop accounting helper invoking `drop_fn` and any
    /// registered observer at most once per tracked [`ImageId`], keeping state
    /// strictly `O(active views)` without retaining dropped tombstones.
    pub fn drop_image_with_callback(
        &self,
        image: Arc<RenderImage>,
        drop_fn: impl FnOnce(Arc<RenderImage>),
    ) {
        let id = image.id;
        let (should_drop, observer) = {
            let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.live_images.remove(&id) {
                inner.dropped_images = inner.dropped_images.saturating_add(1);
                (true, inner.drop_observer.clone())
            } else {
                (false, None)
            }
        };

        if should_drop {
            drop_fn(image);
            if let Some(cb) = observer {
                cb(id);
            }
        }
    }

    /// Installs a diagnostic/test observer invoked on every `drop_image` call.
    pub fn set_drop_image_observer(&self, observer: Arc<dyn Fn(ImageId) + Send + Sync>) {
        let mut inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.drop_observer = Some(observer);
    }

    pub fn stats(&self) -> GifManagerStats {
        let inner = self.state.inner.lock().unwrap_or_else(|e| e.into_inner());
        GifManagerStats {
            active_decoders: inner.active_slots.len(),
            max_active_decoders: inner.max_active_decoders,
            cache_bytes: inner.mp4_cache.total_bytes,
            max_cache_bytes: inner.mp4_cache.max_bytes,
            cache_entries: inner.mp4_cache.entries.len(),
            uploaded_images: inner.uploaded_images,
            dropped_images: inner.dropped_images,
            live_images: inner.live_images.len(),
            evictions: inner.evictions,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::media_gif::GifStreamDecoder;

    const FIXTURE_H264_HIGH_BFRAMES: &[u8] =
        include_bytes!("../../../catmos-desktop-core/tests/fixtures/h264_high_bframes.mp4");

    fn synthetic_render_image(seed: u8) -> Arc<RenderImage> {
        let frame = TimedBgraFrame {
            width: 4,
            height: 4,
            bgra: vec![seed; 4 * 4 * 4],
            pts: Duration::ZERO,
            duration: MIN_FRAME_DELAY,
        };
        timed_frame_to_render_image(frame).expect("valid 1-frame RenderImage")
    }

    #[test]
    fn gif_manager_caps_active_decoders_and_drops_textures_on_evict() {
        let manager = GifPlayerManager::new();
        let dropped = Arc::new(Mutex::new(Vec::<ImageId>::new()));
        let dropped_hook = Arc::clone(&dropped);
        manager.set_drop_image_observer(Arc::new(move |id| {
            dropped_hook.lock().unwrap().push(id);
        }));

        // Verify compressed MP4 LRU stays <= 32 MiB and rejects single items > 32 MiB.
        let oversized = Bytes::from(vec![0u8; MAX_MP4_CACHE_BYTES + 1]);
        assert!(!manager.insert_cached_mp4(
            "https://media.tenor.com/cache/huge.mp4".to_string(),
            oversized,
        ));
        assert_eq!(manager.cache_bytes(), 0);

        let chunk_9_mib = Bytes::from(vec![0x5Au8; 9 * 1024 * 1024]);
        for idx in 0..5 {
            assert!(manager.insert_cached_mp4(
                format!("https://media.tenor.com/cache/{idx}.mp4"),
                chunk_9_mib.clone(),
            ));
            assert!(
                manager.cache_bytes() <= MAX_MP4_CACHE_BYTES,
                "MP4 LRU cache {} exceeded 32 MiB cap",
                manager.cache_bytes()
            );
        }
        assert!(
            manager
                .get_cached_mp4("https://media.tenor.com/cache/0.mp4")
                .is_none()
        );
        assert!(
            manager
                .get_cached_mp4("https://media.tenor.com/cache/4.mp4")
                .is_some()
        );

        // Register 10 GIF embeds in viewport; assert active decoders <= 6 at every step
        // and LRU eviction cancels the oldest decoders.
        let mut leases: Vec<DecoderLease> = Vec::new();
        let mut uploaded_ids = HashSet::new();
        let mut slot_frames: Vec<(GifSlotId, Option<Arc<RenderImage>>)> = Vec::new();

        for idx in 0..10u8 {
            let slot_id = manager.next_slot_id();
            let lease = manager
                .acquire_decoder_slot(slot_id, format!("https://media.tenor.com/clip/{idx}.mp4"));
            assert!(
                manager.active_decoder_count() <= MAX_ACTIVE_DECODERS,
                "active decoders {} exceeded cap {}",
                manager.active_decoder_count(),
                MAX_ACTIVE_DECODERS
            );

            // Simulate uploading 1-frame RenderImage for this slot.
            let img = synthetic_render_image(idx);
            assert_eq!(img.frame_count(), 1);
            uploaded_ids.insert(img.id);
            manager.record_image_uploaded(slot_id, img.id);

            // Any previously evicted leases must drop their textures immediately.
            for (prev_idx, prev_lease) in leases.iter_mut().enumerate() {
                if prev_lease.cancel.load(Ordering::Acquire)
                    && let Some(prev_img) = slot_frames[prev_idx].1.take()
                {
                    manager.drop_image_with_callback(prev_img, |_| {});
                }
            }

            leases.push(lease);
            slot_frames.push((slot_id, Some(img)));
        }

        assert_eq!(manager.active_decoder_count(), MAX_ACTIVE_DECODERS);
        for lease in &leases[0..4] {
            assert!(
                lease.cancel.load(Ordering::Acquire),
                "LRU slots 0..4 must be cancelled upon eviction"
            );
        }
        for lease in &leases[4..10] {
            assert!(
                !lease.cancel.load(Ordering::Acquire),
                "MRU slots 4..10 must remain active"
            );
        }

        // Touch slot 4 so it becomes MRU, then add slot 10 => slot 5 (not slot 4) is evicted.
        manager.touch_decoder_slot(slot_frames[4].0);
        let slot_10 = manager.next_slot_id();
        let lease_10 =
            manager.acquire_decoder_slot(slot_10, "https://media.tenor.com/clip/10.mp4".into());
        assert!(
            !leases[4].cancel.load(Ordering::Acquire),
            "touched slot 4 must survive eviction"
        );
        assert!(
            leases[5].cancel.load(Ordering::Acquire),
            "untouched oldest slot 5 must be evicted"
        );
        if let Some(evicted_5) = slot_frames[5].1.take() {
            manager.drop_image_with_callback(evicted_5, |_| {});
        }
        leases.push(lease_10);
        slot_frames.push((slot_10, None));

        // Evict / unmount all remaining slots.
        for (slot_id, maybe_img) in &mut slot_frames {
            manager.release_decoder_slot(*slot_id);
            if let Some(img) = maybe_img.take() {
                manager.drop_image_with_callback(img, |_| {});
            }
        }

        assert_eq!(manager.active_decoder_count(), 0);
        let stats = manager.stats();
        assert_eq!(stats.live_images, 0, "zero leaked frames allowed");
        assert_eq!(stats.uploaded_images, uploaded_ids.len());
        assert_eq!(stats.dropped_images, uploaded_ids.len());

        let dropped_set: HashSet<ImageId> = dropped.lock().unwrap().iter().copied().collect();
        assert_eq!(
            dropped_set, uploaded_ids,
            "every uploaded RenderImage id must have triggered drop_image exactly once"
        );
    }

    #[test]
    fn gif_manager_pause_all_for_window_hidden_and_clear_on_sign_out() {
        let manager = GifPlayerManager::new();
        assert!(manager.insert_cached_mp4(
            "https://media.tenor.com/a.mp4".to_string(),
            Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES),
        ));

        let mut leases: Vec<DecoderLease> = Vec::new();
        for i in 0..MAX_ACTIVE_DECODERS {
            let id = manager.next_slot_id();
            leases.push(
                manager.acquire_decoder_slot(id, format!("https://media.tenor.com/v{i}.mp4")),
            );
        }
        assert_eq!(manager.active_decoder_count(), MAX_ACTIVE_DECODERS);

        manager.pause_all_for_window_hidden();
        assert!(manager.is_window_hidden());
        assert_eq!(manager.active_decoder_count(), 0);
        assert!(leases.iter().all(|l| l.cancel.load(Ordering::Acquire)));
        // Compressed MP4 LRU stays warm while window is hidden.
        assert!(manager.cache_bytes() > 0);

        manager.resume_for_window_visible();
        assert!(!manager.is_window_hidden());
        let id = manager.next_slot_id();
        let lease = manager.acquire_decoder_slot(id, "https://media.tenor.com/a.mp4".to_string());
        assert_eq!(manager.active_decoder_count(), 1);

        manager.clear_on_sign_out();
        assert_eq!(manager.active_decoder_count(), 0);
        assert!(lease.cancel.load(Ordering::Acquire));
        assert_eq!(manager.cache_bytes(), 0);
        assert_eq!(manager.cache_len(), 0);
    }

    #[test]
    fn gif_manager_builds_single_frame_bgra_render_image_and_clamps_delay() {
        assert_eq!(clamp_frame_delay(Duration::from_millis(0)), MIN_FRAME_DELAY);
        assert_eq!(
            clamp_frame_delay(Duration::from_millis(16)),
            MIN_FRAME_DELAY
        );
        assert_eq!(
            clamp_frame_delay(Duration::from_millis(80)),
            Duration::from_millis(80)
        );

        let mut decoder =
            GifStreamDecoder::open(Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES)).expect("open");
        let frame = decoder.next_bgra_frame().expect("decode").expect("frame 0");
        let img = timed_frame_to_render_image(frame).expect("single-frame RenderImage");
        assert_eq!(img.frame_count(), 1);
        let size = img.size(0);
        assert_eq!(size.width.0, 64);
        assert_eq!(size.height.0, 48);
        let bytes = img.as_bytes(0).expect("frame 0 bytes");
        assert_eq!(bytes.len(), 64 * 48 * 4);
    }

    #[test]
    fn gif_manager_drop_tracking_is_idempotent_and_bounded_memory() {
        let manager = GifPlayerManager::new();
        let slot = manager.next_slot_id();
        let drop_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let drop_calls_obs = Arc::clone(&drop_calls);
        manager.set_drop_image_observer(Arc::new(move |_| {
            drop_calls_obs.fetch_add(1, Ordering::SeqCst);
        }));

        // Duplicate drops of the same RenderImage invoke drop_fn and observer strictly once.
        let img = synthetic_render_image(1);
        manager.record_image_uploaded(slot, img.id);
        let mut fn_calls = 0usize;
        manager.drop_image_with_callback(Arc::clone(&img), |_| fn_calls += 1);
        manager.drop_image_with_callback(img, |_| fn_calls += 1);
        assert_eq!(fn_calls, 1);
        assert_eq!(drop_calls.load(Ordering::SeqCst), 1);
        assert_eq!(manager.stats().live_images, 0);

        // Long-running frame churn leaves zero retained ImageIds in live_images.
        for step in 0..500u16 {
            let frame = synthetic_render_image((step & 0xff) as u8);
            manager.record_image_uploaded(slot, frame.id);
            manager.drop_image_with_callback(frame, |_| {});
        }
        let stats = manager.stats();
        assert_eq!(stats.live_images, 0);
        assert_eq!(stats.uploaded_images, 501);
        assert_eq!(stats.dropped_images, 501);
        assert_eq!(drop_calls.load(Ordering::SeqCst), 501);
    }
}
