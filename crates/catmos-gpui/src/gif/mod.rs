//! 3B streaming inline looping MP4 GIF player and GPU texture lifecycle (Task 7).
//!
//! Streams decoded H.264/avc1 MP4 frames from `catmos-desktop-core::media_gif`
//! as single-frame BGRA `Arc<RenderImage>` instances (`<= 30 FPS`, channel
//! capacity `2`, `<= 6` active decoders, `<= 32 MiB` compressed MP4 LRU cache)
//! and enforces `window.drop_image(prev)` on every frame swap, eviction, pause,
//! window hide, sign-out, and unmount.

pub mod manager;
pub mod view;

pub use manager::{
    DecoderLease, FRAME_CHANNEL_CAPACITY, GifManagerStats, GifPlayerManager, GifSlotId,
    MAX_ACTIVE_DECODERS, MAX_MP4_CACHE_BYTES, MIN_FRAME_DELAY, clamp_frame_delay,
    timed_frame_to_render_image,
};
pub use view::{GifEmbedView, GifPlaybackState};
