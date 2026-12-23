//! Shared media caches, avatar rendering, Bluesky post hydration, strict HTTPS
//! URL validation, and timestamp/duration helpers for Task 9 chat views.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use catmos_desktop_core::media::{BgraFrame, decode_image_to_bgra};
use catmos_desktop_core::media_gif::{build_gif_http_client, validate_gif_url};
use chrono::{DateTime, Datelike, Local, NaiveDate, TimeZone, Utc};
use gpui::{
    AnyElement, App, Context, FontWeight, Global, Hsla, IntoElement, ObjectFit, ParentElement,
    RenderImage, Styled, StyledImage, Window, div, img, px,
};
use sha2::{Digest, Sha256};
use smallvec::SmallVec;
use url::Url;

use crate::theme::CatbirdTheme;

/// Maximum decoded encrypted message image bytes kept in GPU/RAM cache (64 MiB).
pub const MAX_CHAT_IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum avatar images kept in memory.
pub const MAX_AVATAR_CACHE_ENTRIES: usize = 128;

/// Maximum avatar image bytes kept in memory (16 MiB).
pub const MAX_AVATAR_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum raw bytes accepted when downloading a remote avatar image (4 MiB).
pub const MAX_AVATAR_DOWNLOAD_BYTES: usize = 4 * 1024 * 1024;

/// Public Bluesky AppView base URL for unauthenticated post hydration & follows lookup.
pub const PUBLIC_APPVIEW_URL: &str = "https://public.api.bsky.app";

const HTTP_FETCH_TIMEOUT: Duration = Duration::from_secs(10);

/// Returns `color` with its alpha channel adjusted (clamped to `[0.0, 1.0]`).
pub fn with_alpha(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha.clamp(0.0, 1.0);
    color
}

/// Strictly validates that `raw` is a well-formed `https://` URL with a non-empty host.
/// Rejects `http://`, `javascript:`, `file:`, `data:`, and malformed URLs.
pub fn validate_https_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    Some(parsed.to_string())
}

/// Validates a remote avatar URL using the SSRF-hardened HTTPS policy
/// (blocking `http://`, loopback, RFC 1918, ULA, and link-local hosts).
pub fn validate_avatar_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    validate_gif_url(trimmed).ok().map(|u| u.to_string())
}

/// Opens an external URL in the OS browser after strictly enforcing `https://`.
pub fn open_https_url(raw: &str) -> Result<(), String> {
    let safe = validate_https_url(raw)
        .ok_or_else(|| "Only valid https:// URLs can be opened externally.".to_string())?;
    open::that_detached(&safe).map_err(|e| format!("Could not open link: {e}"))
}

/// Parsed reference to a Bluesky post from either a `bsky.app` web URL or an `at://` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueskyPostRef {
    pub actor: String,
    pub rkey: String,
}

impl BlueskyPostRef {
    pub fn canonical_web_url(&self, resolved_handle: Option<&str>) -> Option<String> {
        let profile_seg = resolved_handle
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.actor.as_str());
        let encoded_actor: String =
            url::form_urlencoded::byte_serialize(profile_seg.as_bytes()).collect();
        let encoded_rkey: String =
            url::form_urlencoded::byte_serialize(self.rkey.as_bytes()).collect();
        validate_https_url(&format!(
            "https://bsky.app/profile/{encoded_actor}/post/{encoded_rkey}"
        ))
    }
}

/// Extracts a Bluesky post `(actor, rkey)` from an `https://bsky.app/profile/.../post/...`
/// URL or an `at://did:.../app.bsky.feed.post/...` URI.
pub fn parse_bluesky_post_ref(input: &str) -> Option<BlueskyPostRef> {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("at://") {
        let mut parts = rest.split('/');
        let actor = parts.next()?.trim();
        let collection = parts.next()?.trim();
        let rkey = parts.next()?.split(['?', '#', ' ']).next()?.trim();
        if actor.starts_with("did:")
            && collection == "app.bsky.feed.post"
            && !rkey.is_empty()
            && rkey.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Some(BlueskyPostRef {
                actor: actor.to_string(),
                rkey: rkey.to_string(),
            });
        }
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host != "bsky.app" && host != "www.bsky.app" {
        return None;
    }
    let segments: Vec<&str> = parsed.path_segments()?.collect();
    if segments.len() >= 4 && segments[0] == "profile" && segments[2] == "post" {
        let actor = segments[1].trim();
        let rkey = segments[3].trim();
        if !actor.is_empty() && !rkey.is_empty() && rkey.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Some(BlueskyPostRef {
                actor: actor.to_string(),
                rkey: rkey.to_string(),
            });
        }
    }
    None
}

/// Hydrated Bluesky post preview fetched from the public AppView `app.bsky.feed.getPosts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueskyPostPreview {
    pub uri: String,
    pub web_url: String,
    pub author_did: String,
    pub author_handle: String,
    pub author_display_name: Option<String>,
    pub author_avatar: Option<String>,
    pub text: String,
    pub created_at: String,
    pub reply_count: Option<u64>,
    pub repost_count: Option<u64>,
    pub like_count: Option<u64>,
}

/// Decoded inline encrypted image stored in [`ChatImageCache`].
#[derive(Clone)]
pub struct CachedChatImage {
    pub render_image: Arc<RenderImage>,
    pub raw_bytes: Vec<u8>,
    pub content_type: String,
    pub width: u32,
    pub height: u32,
    pub byte_size: usize,
}

/// Converts a BGRA [`BgraFrame`] directly into a 1-frame GPUI [`RenderImage`].
pub fn bgra_frame_to_render_image(frame: BgraFrame) -> Option<Arc<RenderImage>> {
    let rgba_img = frame.into_rgba_image()?;
    let frame = image::Frame::new(rgba_img);
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1))))
}

/// Normalizes PNG/JPEG/WebP/GIF bytes into PNG bytes for `platform::clipboard::copy_image_bytes`.
pub fn transcode_to_png(raw: &[u8]) -> Result<Vec<u8>, String> {
    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if raw.len() >= PNG_MAGIC.len() && &raw[..PNG_MAGIC.len()] == PNG_MAGIC {
        return Ok(raw.to_vec());
    }
    let decoded = image::load_from_memory(raw)
        .map_err(|e| format!("Failed to decode image for copy: {e}"))?;
    let mut out = Cursor::new(Vec::new());
    decoded
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode PNG for clipboard: {e}"))?;
    Ok(out.into_inner())
}

/// Returns the on-disk avatar cache directory (`<cache_dir>/catmos/avatars/`).
pub fn avatar_disk_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("catmos")
        .join("avatars")
}

fn avatar_cache_file_path(url: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest = hex::encode(hasher.finalize());
    avatar_disk_cache_dir().join(format!("{digest}.img"))
}

#[derive(Clone)]
struct CachedAvatar {
    render_image: Arc<RenderImage>,
    byte_size: usize,
}

struct CacheInner {
    max_image_bytes: usize,
    image_bytes: usize,
    image_order: VecDeque<String>,
    images: HashMap<String, CachedChatImage>,
    image_in_flight: HashSet<String>,
    image_errors: HashMap<String, String>,

    avatar_bytes: usize,
    avatar_order: VecDeque<String>,
    avatars: HashMap<String, CachedAvatar>,
    avatar_in_flight: HashSet<String>,
    avatar_failed: HashSet<String>,

    bsky_posts: HashMap<String, BlueskyPostPreview>,
    bsky_in_flight: HashSet<String>,
    bsky_failed: HashSet<String>,
}

impl CacheInner {
    fn new(max_image_bytes: usize) -> Self {
        Self {
            max_image_bytes,
            image_bytes: 0,
            image_order: VecDeque::new(),
            images: HashMap::new(),
            image_in_flight: HashSet::new(),
            image_errors: HashMap::new(),
            avatar_bytes: 0,
            avatar_order: VecDeque::new(),
            avatars: HashMap::new(),
            avatar_in_flight: HashSet::new(),
            avatar_failed: HashSet::new(),
            bsky_posts: HashMap::new(),
            bsky_in_flight: HashSet::new(),
            bsky_failed: HashSet::new(),
        }
    }

    fn touch_key(order: &mut VecDeque<String>, key: &str) {
        if let Some(pos) = order.iter().position(|k| k == key) {
            order.remove(pos);
        }
        order.push_back(key.to_string());
    }
}

/// Process-wide bounded LRU cache for decrypted message images, remote avatars,
/// and hydrated Bluesky post cards.
///
/// Enforces `<= 64 MiB` for decoded encrypted images and returns evicted
/// `Arc<RenderImage>` handles so callers immediately reclaim VRAM via
/// `window.drop_image` / `cx.drop_image`.
#[derive(Clone)]
pub struct ChatImageCache {
    inner: Arc<Mutex<CacheInner>>,
    http: reqwest::Client,
}

impl Global for ChatImageCache {}

impl Default for ChatImageCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatImageCache {
    pub fn new() -> Self {
        Self::with_max_bytes(MAX_CHAT_IMAGE_CACHE_BYTES)
    }

    pub fn with_max_bytes(max_image_bytes: usize) -> Self {
        let http = build_gif_http_client().unwrap_or_else(|_| {
            reqwest::Client::builder()
                .timeout(HTTP_FETCH_TIMEOUT)
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        });
        Self {
            inner: Arc::new(Mutex::new(CacheInner::new(max_image_bytes))),
            http,
        }
    }

    pub fn global_or_init(cx: &mut App) -> Self {
        if let Some(existing) = cx.try_global::<Self>() {
            return existing.clone();
        }
        let cache = Self::new();
        cx.set_global(cache.clone());
        cache
    }

    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }

    pub fn get_image(&self, blob_id: &str) -> Option<CachedChatImage> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.images.get(blob_id).cloned()?;
        CacheInner::touch_key(&mut guard.image_order, blob_id);
        Some(entry)
    }

    pub fn image_error(&self, blob_id: &str) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.image_errors.get(blob_id).cloned()
    }

    pub fn is_image_loading(&self, blob_id: &str) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.image_in_flight.contains(blob_id)
    }

    pub fn claim_image_fetch(&self, blob_id: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.images.contains_key(blob_id)
            || guard.image_in_flight.contains(blob_id)
            || guard.image_errors.contains_key(blob_id)
        {
            return false;
        }
        guard.image_in_flight.insert(blob_id.to_string());
        true
    }

    pub fn release_image_fetch(&self, blob_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.image_in_flight.remove(blob_id);
    }

    pub fn mark_image_failed(&self, blob_id: String, reason: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.image_in_flight.remove(&blob_id);
        guard.image_errors.insert(blob_id, reason);
    }

    pub fn clear_image_error(&self, blob_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.image_errors.remove(blob_id);
    }

    /// Inserts a decoded image into the bounded LRU cache and returns any evicted
    /// `Arc<RenderImage>` handles so the caller can invoke `window.drop_image`.
    pub fn insert_image(&self, blob_id: String, entry: CachedChatImage) -> Vec<Arc<RenderImage>> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.image_in_flight.remove(&blob_id);
        guard.image_errors.remove(&blob_id);

        let mut evicted = Vec::new();
        if let Some(prev) = guard.images.remove(&blob_id) {
            guard.image_bytes = guard.image_bytes.saturating_sub(prev.byte_size);
            evicted.push(prev.render_image);
        }

        let entry_bytes = entry.byte_size;
        guard.images.insert(blob_id.clone(), entry);
        guard.image_bytes = guard.image_bytes.saturating_add(entry_bytes);
        CacheInner::touch_key(&mut guard.image_order, &blob_id);

        while guard.image_bytes > guard.max_image_bytes && guard.image_order.len() > 1 {
            let Some(oldest) = guard.image_order.pop_front() else {
                break;
            };
            if let Some(removed) = guard.images.remove(&oldest) {
                guard.image_bytes = guard.image_bytes.saturating_sub(removed.byte_size);
                evicted.push(removed.render_image);
            }
        }
        evicted
    }

    pub fn image_cache_bytes(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .image_bytes
    }

    pub fn image_cache_len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .images
            .len()
    }

    pub fn get_avatar(&self, url: &str) -> Option<Arc<RenderImage>> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.avatars.get(url).cloned()?;
        CacheInner::touch_key(&mut guard.avatar_order, url);
        Some(entry.render_image)
    }

    /// The first visible consumer loads a photo. Refresh the shared window so
    /// the sidebar, header and group timeline can all use the same decode.
    pub fn avatar_for<T: 'static>(
        &self,
        url: Option<&str>,
        window: &Window,
        cx: &mut Context<T>,
    ) -> Option<Arc<RenderImage>> {
        let raw = url?;
        if crate::demo::DemoMode::is_active(cx) {
            return self.get_avatar(raw);
        }
        let key = validate_avatar_url(raw)?;
        if let Some(image) = self.get_avatar(&key) {
            return Some(image);
        }
        if !self.claim_avatar_fetch(&key) {
            return None;
        }

        let loader = self.clone();
        let url = key.clone();
        let task = crate::runtime::spawn(
            cx,
            async move { loader.fetch_and_decode_avatar(&url).await },
        );
        let cache = self.clone();
        cx.spawn_in(window, async move |_, cx| {
            let outcome = task.await;
            let _ = cx.update(|window, _| {
                if let Ok(Ok((image, bytes))) = outcome {
                    for previous in cache.insert_avatar(key, image, bytes) {
                        let _ = window.drop_image(previous);
                    }
                    window.refresh();
                } else {
                    cache.mark_avatar_failed(key);
                }
            });
        })
        .detach();
        None
    }

    pub fn claim_avatar_fetch(&self, url: &str) -> bool {
        let Some(valid_url) = validate_avatar_url(url) else {
            return false;
        };
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.avatars.contains_key(&valid_url)
            || guard.avatar_in_flight.contains(&valid_url)
            || guard.avatar_failed.contains(&valid_url)
        {
            return false;
        }
        guard.avatar_in_flight.insert(valid_url);
        true
    }

    pub fn insert_avatar(
        &self,
        url: String,
        render_image: Arc<RenderImage>,
        byte_size: usize,
    ) -> Vec<Arc<RenderImage>> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.avatar_in_flight.remove(&url);
        guard.avatar_failed.remove(&url);

        let mut evicted = Vec::new();
        if let Some(prev) = guard.avatars.remove(&url) {
            guard.avatar_bytes = guard.avatar_bytes.saturating_sub(prev.byte_size);
            evicted.push(prev.render_image);
        }

        guard.avatars.insert(
            url.clone(),
            CachedAvatar {
                render_image,
                byte_size,
            },
        );
        guard.avatar_bytes = guard.avatar_bytes.saturating_add(byte_size);
        CacheInner::touch_key(&mut guard.avatar_order, &url);

        while (guard.avatar_bytes > MAX_AVATAR_CACHE_BYTES
            || guard.avatar_order.len() > MAX_AVATAR_CACHE_ENTRIES)
            && guard.avatar_order.len() > 1
        {
            let Some(oldest) = guard.avatar_order.pop_front() else {
                break;
            };
            if let Some(removed) = guard.avatars.remove(&oldest) {
                guard.avatar_bytes = guard.avatar_bytes.saturating_sub(removed.byte_size);
                evicted.push(removed.render_image);
            }
        }
        evicted
    }

    pub fn mark_avatar_failed(&self, url: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.avatar_in_flight.remove(&url);
        guard.avatar_failed.insert(url);
    }

    /// Fetches a remote SSRF-validated `https://` avatar (reading/writing
    /// `<cache_dir>/catmos/avatars/`), decodes it to BGRA, and returns `(render_image, byte_size)`.
    pub async fn fetch_and_decode_avatar(
        &self,
        url: &str,
    ) -> Result<(Arc<RenderImage>, usize), String> {
        let safe_url = validate_avatar_url(url).ok_or_else(|| {
            "Avatar URL must be a public https:// address (private/loopback hosts blocked)"
                .to_string()
        })?;
        let cache_path = avatar_cache_file_path(&safe_url);

        let bytes = if let Ok(disk_bytes) = std::fs::read(&cache_path)
            && !disk_bytes.is_empty()
            && disk_bytes.len() <= MAX_AVATAR_DOWNLOAD_BYTES
        {
            disk_bytes
        } else {
            let resp = self
                .http
                .get(&safe_url)
                .send()
                .await
                .map_err(|e| format!("Avatar fetch failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Avatar HTTP {}", resp.status()));
            }
            if let Some(len) = resp.content_length()
                && len as usize > MAX_AVATAR_DOWNLOAD_BYTES
            {
                return Err("Avatar exceeds 4 MiB limit".to_string());
            }
            let body = resp
                .bytes()
                .await
                .map_err(|e| format!("Avatar body read failed: {e}"))?;
            if body.is_empty() || body.len() > MAX_AVATAR_DOWNLOAD_BYTES {
                return Err("Avatar size out of bounds".to_string());
            }
            if let Some(parent) = cache_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&cache_path, &body);
            body.to_vec()
        };

        let frame = decode_image_to_bgra(&bytes).map_err(|e| e.to_string())?;
        let byte_size = frame.bgra.len();
        let render_image = bgra_frame_to_render_image(frame)
            .ok_or_else(|| "Invalid decoded avatar dimensions".to_string())?;
        Ok((render_image, byte_size))
    }

    pub fn get_bsky_post(&self, key: &str) -> Option<BlueskyPostPreview> {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .bsky_posts
            .get(key)
            .cloned()
    }

    pub fn is_bsky_post_failed(&self, key: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .bsky_failed
            .contains(key)
    }

    pub fn claim_bsky_post_fetch(&self, key: &str) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if guard.bsky_posts.contains_key(key)
            || guard.bsky_in_flight.contains(key)
            || guard.bsky_failed.contains(key)
        {
            return false;
        }
        guard.bsky_in_flight.insert(key.to_string());
        true
    }

    pub fn insert_bsky_post(&self, key: String, post: BlueskyPostPreview) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.bsky_in_flight.remove(&key);
        guard.bsky_failed.remove(&key);
        guard.bsky_posts.insert(key, post);
    }

    pub fn mark_bsky_post_failed(&self, key: String) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.bsky_in_flight.remove(&key);
        guard.bsky_failed.insert(key);
    }

    /// Hydrates a Bluesky post via public AppView `app.bsky.feed.getPosts`.
    pub async fn fetch_bluesky_post(&self, raw_ref: &str) -> Result<BlueskyPostPreview, String> {
        let parsed = parse_bluesky_post_ref(raw_ref)
            .ok_or_else(|| "Not a valid Bluesky post URL or AT-URI".to_string())?;

        let did = if parsed.actor.starts_with("did:") {
            parsed.actor.clone()
        } else {
            let resolve_url = format!(
                "{PUBLIC_APPVIEW_URL}/xrpc/com.atproto.identity.resolveHandle?handle={}",
                url::form_urlencoded::byte_serialize(parsed.actor.as_bytes()).collect::<String>()
            );
            let resp = self
                .http
                .get(&resolve_url)
                .send()
                .await
                .map_err(|e| format!("Handle lookup failed: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Handle lookup HTTP {}", resp.status()));
            }
            let val: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| format!("Invalid resolveHandle JSON: {e}"))?;
            val.get("did")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Missing DID from resolveHandle".to_string())?
                .to_string()
        };

        let at_uri = format!("at://{did}/app.bsky.feed.post/{}", parsed.rkey);
        let posts_url = format!(
            "{PUBLIC_APPVIEW_URL}/xrpc/app.bsky.feed.getPosts?uris={}",
            url::form_urlencoded::byte_serialize(at_uri.as_bytes()).collect::<String>()
        );
        let resp = self
            .http
            .get(&posts_url)
            .send()
            .await
            .map_err(|e| format!("Post fetch failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Post fetch HTTP {}", resp.status()));
        }
        let body: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid getPosts JSON: {e}"))?;
        let post = body
            .get("posts")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .ok_or_else(|| "Bluesky post not found".to_string())?;

        let author = post.get("author");
        let author_did = author
            .and_then(|a| a.get("did"))
            .and_then(|v| v.as_str())
            .unwrap_or(&did)
            .to_string();
        let author_handle = author
            .and_then(|a| a.get("handle"))
            .and_then(|v| v.as_str())
            .unwrap_or(&parsed.actor)
            .to_string();
        let author_display_name = author
            .and_then(|a| a.get("displayName"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let author_avatar = author
            .and_then(|a| a.get("avatar"))
            .and_then(|v| v.as_str())
            .and_then(validate_avatar_url);

        let record = post.get("record");
        let text = record
            .and_then(|r| r.get("text"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let created_at = record
            .and_then(|r| r.get("createdAt"))
            .and_then(|v| v.as_str())
            .or_else(|| post.get("indexedAt").and_then(|v| v.as_str()))
            .unwrap_or("")
            .to_string();
        let web_url = parsed
            .canonical_web_url(Some(&author_handle))
            .unwrap_or_else(|| {
                format!(
                    "https://bsky.app/profile/{author_handle}/post/{}",
                    parsed.rkey
                )
            });

        Ok(BlueskyPostPreview {
            uri: at_uri,
            web_url,
            author_did,
            author_handle,
            author_display_name,
            author_avatar,
            text,
            created_at,
            reply_count: post.get("replyCount").and_then(|v| v.as_u64()),
            repost_count: post.get("repostCount").and_then(|v| v.as_u64()),
            like_count: post.get("likeCount").and_then(|v| v.as_u64()),
        })
    }

    fn drain_all_render_images(&self) -> Vec<Arc<RenderImage>> {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut dropped = Vec::new();
        for (_, entry) in guard.images.drain() {
            dropped.push(entry.render_image);
        }
        guard.image_order.clear();
        guard.image_bytes = 0;
        guard.image_in_flight.clear();
        guard.image_errors.clear();

        for (_, entry) in guard.avatars.drain() {
            dropped.push(entry.render_image);
        }
        guard.avatar_order.clear();
        guard.avatar_bytes = 0;
        guard.avatar_in_flight.clear();
        guard.avatar_failed.clear();

        guard.bsky_posts.clear();
        guard.bsky_in_flight.clear();
        guard.bsky_failed.clear();
        dropped
    }

    /// Clears all cached decrypted images, avatars, and Bluesky previews on sign-out,
    /// releasing GPU textures via `cx.drop_image`.
    pub fn clear_on_sign_out(&self, cx: &mut App) {
        for image in self.drain_all_render_images() {
            cx.drop_image(image, None);
        }
    }

    /// Clears cached images within a live window context via `window.drop_image`.
    pub fn clear_in_window(&self, window: &mut Window) {
        for image in self.drain_all_render_images() {
            let _ = window.drop_image(image);
        }
    }
}

/// Extracts 1–2 uppercase initials from a display name, handle, or DID.
pub fn avatar_initials(name: &str) -> String {
    let cleaned = name.trim().trim_start_matches('@');
    if cleaned.is_empty() {
        return "?".to_string();
    }
    let words: Vec<&str> = cleaned
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 2 {
        let first = words[0].chars().next().unwrap_or('?');
        let second = words[1].chars().next().unwrap_or('?');
        format!("{}{}", first.to_uppercase(), second.to_uppercase())
    } else {
        cleaned.chars().take(2).collect::<String>().to_uppercase()
    }
}

/// Renders a circular avatar backed by a decoded `RenderImage` when available,
/// falling back to deterministic Catbird-palette initials.
pub fn render_avatar_badge(
    image: Option<Arc<RenderImage>>,
    name: &str,
    seed: &str,
    size_px: f32,
    theme: &CatbirdTheme,
) -> AnyElement {
    let (bg, fg) = theme.avatar_colors(seed);
    let dim = px(size_px);
    let radius = theme.radius_pill();

    if let Some(render_image) = image {
        div()
            .flex_shrink_0()
            .w(dim)
            .h(dim)
            .rounded(radius)
            .overflow_hidden()
            .bg(bg)
            .child(
                img(render_image)
                    .w(dim)
                    .h(dim)
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        let font_size = px((size_px * 0.38).max(11.0));
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .w(dim)
            .h(dim)
            .rounded(radius)
            .bg(bg)
            .text_color(fg)
            .text_size(font_size)
            .font_weight(FontWeight::SEMIBOLD)
            .child(avatar_initials(name))
            .into_any_element()
    }
}

/// Formats an RFC 3339 timestamp concisely for sidebar conversation rows.
pub fn format_sidebar_time(iso: &str) -> String {
    let Ok(parsed) = DateTime::parse_from_rfc3339(iso.trim()) else {
        return String::new();
    };
    let local = parsed.with_timezone(&Local);
    let now = Local::now();
    let today = now.date_naive();
    let date = local.date_naive();

    if date == today {
        local.format("%H:%M").to_string()
    } else if date.succ_opt() == Some(today) {
        "Yesterday".to_string()
    } else if (today - date).num_days() < 7 && (today - date).num_days() > 0 {
        local.format("%a").to_string()
    } else if date.year() == today.year() {
        local.format("%b %-d").to_string()
    } else {
        local.format("%b %-d, %Y").to_string()
    }
}

/// Formats an RFC 3339 timestamp as a local `HH:MM` clock label for message bubbles.
pub fn format_clock_time(iso: &str) -> String {
    let Ok(parsed) = DateTime::parse_from_rfc3339(iso.trim()) else {
        return String::new();
    };
    parsed.with_timezone(&Local).format("%H:%M").to_string()
}

/// Extracts the local calendar date (`YYYY-MM-DD`) for an RFC 3339 timestamp.
pub fn local_calendar_date(iso: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(iso.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Local).date_naive())
}

/// Formats a calendar date relative to `today` for timeline date separator pills
/// (`"Today"`, `"Yesterday"`, `"Dec 23"`, or `"Dec 23, 2025"`).
pub fn format_date_separator(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        "Today".to_string()
    } else if date.succ_opt() == Some(today) {
        "Yesterday".to_string()
    } else if date.year() == today.year() {
        date.format("%b %-d").to_string()
    } else {
        date.format("%b %-d, %Y").to_string()
    }
}

/// Returns `(date_key, human_label)` for an RFC 3339 timestamp relative to the current local day.
pub fn format_date_separator_iso(iso: &str) -> Option<(String, String)> {
    let date = local_calendar_date(iso)?;
    let today = Local::now().date_naive();
    Some((
        date.format("%Y-%m-%d").to_string(),
        format_date_separator(date, today),
    ))
}

/// Formats epoch milliseconds as a readable local timestamp string.
pub fn format_timestamp_ms(ms: i64) -> String {
    match Utc.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.with_timezone(&Local).format("%b %-d, %H:%M").to_string(),
        None => String::new(),
    }
}

/// Formats milliseconds as `M:SS` (for voice notes and recorder elapsed timer).
pub fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins}:{secs:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    #[test]
    fn validate_https_url_blocks_non_https_schemes() {
        assert_eq!(
            validate_https_url("https://bsky.app/profile/alice.bsky.social").as_deref(),
            Some("https://bsky.app/profile/alice.bsky.social")
        );
        assert!(validate_https_url("http://example.com").is_none());
        assert!(validate_https_url("javascript:alert(1)").is_none());
        assert!(validate_https_url("file:///etc/passwd").is_none());
        assert!(validate_https_url("data:text/html,hi").is_none());
        assert!(validate_https_url("not-a-url").is_none());
    }

    #[test]
    fn parse_bluesky_post_ref_accepts_web_and_at_uris() {
        let web = parse_bluesky_post_ref("https://bsky.app/profile/alice.bsky.social/post/3k2abc")
            .expect("web bsky url");
        assert_eq!(web.actor, "alice.bsky.social");
        assert_eq!(web.rkey, "3k2abc");

        let at = parse_bluesky_post_ref(
            "at://did:plc:abcdefghijklmnopqrstuvwx/app.bsky.feed.post/3k2xyz",
        )
        .expect("at uri");
        assert_eq!(at.actor, "did:plc:abcdefghijklmnopqrstuvwx");
        assert_eq!(at.rkey, "3k2xyz");

        assert!(parse_bluesky_post_ref("http://bsky.app/profile/alice/post/123").is_none());
        assert!(parse_bluesky_post_ref("https://example.com/profile/alice/post/123").is_none());
    }

    #[test]
    fn image_cache_evicts_lru_and_returns_dropped_render_images() {
        let cache = ChatImageCache::with_max_bytes(100);
        let png = make_solid_png(2, 2, [255, 0, 0, 255]);
        let frame1 = decode_image_to_bgra(&png).expect("decode 1");
        let ri1 = bgra_frame_to_render_image(frame1).expect("ri 1");
        let evicted1 = cache.insert_image(
            "blob-1".to_string(),
            CachedChatImage {
                render_image: ri1,
                raw_bytes: png.clone(),
                content_type: "image/png".to_string(),
                width: 2,
                height: 2,
                byte_size: 60,
            },
        );
        assert!(evicted1.is_empty());

        let frame2 = decode_image_to_bgra(&png).expect("decode 2");
        let ri2 = bgra_frame_to_render_image(frame2).expect("ri 2");
        let evicted2 = cache.insert_image(
            "blob-2".to_string(),
            CachedChatImage {
                render_image: ri2,
                raw_bytes: png,
                content_type: "image/png".to_string(),
                width: 2,
                height: 2,
                byte_size: 60,
            },
        );
        assert_eq!(evicted2.len(), 1);
        assert!(cache.get_image("blob-1").is_none());
        assert!(cache.get_image("blob-2").is_some());
        assert_eq!(cache.image_cache_bytes(), 60);
    }

    #[test]
    fn validate_avatar_url_blocks_ssrf_private_and_loopback_hosts() {
        assert!(
            validate_avatar_url("https://cdn.bsky.app/img/avatar/plain/did:plc:abc/cid@jpeg")
                .is_some()
        );
        assert!(validate_avatar_url("https://127.0.0.1/avatar.png").is_none());
        assert!(validate_avatar_url("https://localhost/avatar.png").is_none());
        assert!(validate_avatar_url("https://10.0.0.1/avatar.png").is_none());
        assert!(validate_avatar_url("https://169.254.169.254/latest/meta-data").is_none());
        assert!(validate_avatar_url("https://192.168.1.10/avatar.png").is_none());
        assert!(validate_avatar_url("https://[::1]/avatar.png").is_none());
        assert!(validate_avatar_url("http://cdn.bsky.app/avatar.png").is_none());

        let cache = ChatImageCache::new();
        assert!(!cache.claim_avatar_fetch("https://127.0.0.1/avatar.png"));
        assert!(!cache.claim_avatar_fetch("https://169.254.169.254/avatar.png"));
    }

    #[test]
    fn avatar_initials_and_duration_formatting() {
        assert_eq!(avatar_initials("Alice Wonderland"), "AW");
        assert_eq!(avatar_initials("@bob.bsky.social"), "BB");
        assert_eq!(avatar_initials("Single"), "SI");
        assert_eq!(avatar_initials(""), "?");
        assert_eq!(format_duration_ms(0), "0:00");
        assert_eq!(format_duration_ms(65_400), "1:05");
    }

    #[test]
    fn format_date_separator_handles_today_yesterday_same_year_and_prior_year() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 23).unwrap();
        assert_eq!(format_date_separator(today, today), "Today");
        assert_eq!(
            format_date_separator(NaiveDate::from_ymd_opt(2026, 12, 22).unwrap(), today),
            "Yesterday"
        );
        assert_eq!(
            format_date_separator(NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(), today),
            "Dec 10"
        );
        assert_eq!(
            format_date_separator(NaiveDate::from_ymd_opt(2025, 11, 5).unwrap(), today),
            "Nov 5, 2025"
        );
        assert!(format_date_separator_iso("2026-12-23T15:00:00Z").is_some());
        assert!(format_date_separator_iso("not-a-timestamp").is_none());
    }
}
