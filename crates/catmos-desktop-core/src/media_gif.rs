//! 3B zero-FFmpeg MP4/H.264/YUV streaming GIF decoder and SSRF-hardened bounded fetcher.

use std::collections::VecDeque;
use std::fmt;
use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::num::NonZero;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use rust_h264::decoder::{ChromaFormat, Frame as H264Frame, OrderedDecoder};
use rust_h264::nal::{parse_avcc, parse_avcc_config};
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::video::well_known::CODEC_ID_H264;
use symphonia::core::codecs::video::well_known::extra_data::VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::TimeBase;
use symphonia::default::formats::IsoMp4Reader;
use url::Host;
use yuv::{
    YuvPlanarImage, YuvRange, YuvStandardMatrix, i010_to_bgra, i210_to_bgra, yuv420_to_bgra,
    yuv422_to_bgra,
};

/// Hard maximum MP4 GIF download size (10 MiB).
pub const GIF_MAX_DOWNLOAD_BYTES: usize = 10 * 1024 * 1024;

/// Hard wall-clock timeout for MP4 GIF fetches (15 seconds).
pub const GIF_FETCH_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum HTTP redirects allowed when fetching an MP4 GIF.
pub const GIF_MAX_REDIRECTS: usize = 5;

/// Maximum video width or height in pixels.
pub const GIF_MAX_DIMENSION: u32 = 1280;

/// Maximum pixel count per decoded frame (`width * height <= 1_000_000`).
pub const GIF_MAX_PIXELS: u64 = 1_000_000;

/// Maximum GIF MP4 duration in seconds.
pub const GIF_MAX_DURATION_SECS: f64 = 30.0;

/// Maximum number of MP4 video samples/frames allowed in a looping GIF.
pub const GIF_MAX_SAMPLES: usize = 900;

/// Minimum frame delay (caps playback at <= 30 FPS).
pub const GIF_MIN_FRAME_DELAY: Duration = Duration::from_millis(33);

/// Returned whenever an MP4 GIF cannot be safely fetched or decoded, instructing
/// the UI to fall back cleanly to `thumbnail_url` / external `tenor_url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GifFallbackRequired {
    pub reason: String,
}

impl GifFallbackRequired {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for GifFallbackRequired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GIF fallback required: {}", self.reason)
    }
}

impl std::error::Error for GifFallbackRequired {}

/// Normalized metadata parsed from an `embed.type == "gif"` message payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GifEmbedInfo {
    pub mp4_url: String,
    pub tenor_url: String,
    pub title: String,
    pub thumbnail_url: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// One decoded video frame in BGRA pixel order (`[B, G, R, A]`) ready for GPUI.
#[derive(Debug, Clone)]
pub struct TimedBgraFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub pts: Duration,
    pub duration: Duration,
}

fn non_empty_str<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<&'a str> {
    for &key in keys {
        if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn positive_u32(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<u32> {
    let val = obj.get(key)?.as_u64()?;
    let dim = u32::try_from(val).ok()?;
    (dim > 0).then_some(dim)
}

/// Parses a `gif` embed JSON value, accepting both wrapped `{"type":"gif","data":{...}}`
/// and unwrapped data objects, as well as both `snake_case` and legacy `camelCase` keys.
pub fn parse_gif_embed(value: &serde_json::Value) -> Option<GifEmbedInfo> {
    let root = value.as_object()?;
    let data = if let Some(kind) = root.get("type").and_then(|v| v.as_str()) {
        if kind != "gif" {
            return None;
        }
        root.get("data")?.as_object()?
    } else if let Some(inner) = root.get("data").and_then(|v| v.as_object()) {
        inner
    } else {
        root
    };

    let mp4_url = non_empty_str(data, &["mp4_url", "mp4URL"])?.to_string();
    let tenor_url = non_empty_str(data, &["tenor_url", "tenorURL"])
        .unwrap_or("")
        .to_string();
    let title = non_empty_str(data, &["title"]).unwrap_or("GIF").to_string();
    let thumbnail_url = non_empty_str(data, &["thumbnail_url", "thumbnailURL"]).map(str::to_string);
    let width = positive_u32(data, "width");
    let height = positive_u32(data, "height");

    Some(GifEmbedInfo {
        mp4_url,
        tenor_url,
        title,
        thumbnail_url,
        width,
        height,
    })
}

fn is_disallowed_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || o[0] == 0 // 0.0.0.0/8 "this network"
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // 100.64.0.0/10 CGNAT
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol assignments
        || (o[0] == 198 && (o[1] & 0b1111_1110) == 18) // 198.18.0.0/15 benchmarking
        || o[0] >= 240 // 240.0.0.0/4 reserved
}

fn is_disallowed_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_disallowed_ipv4(v4);
    }
    let seg = ip.segments();
    // Deprecated IPv4-compatible ::a.b.c.d
    if seg[0..6] == [0; 6] {
        let v4 = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            seg[6] as u8,
            (seg[7] >> 8) as u8,
            seg[7] as u8,
        );
        return ip.is_loopback() || ip.is_unspecified() || is_disallowed_ipv4(v4);
    }
    // NAT64 well-known prefix 64:ff9b::/96
    if seg[0] == 0x0064 && seg[1] == 0xFF9B && seg[2..6] == [0; 4] {
        let v4 = Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            seg[6] as u8,
            (seg[7] >> 8) as u8,
            seg[7] as u8,
        );
        return is_disallowed_ipv4(v4);
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg[0] & 0xFE00) == 0xFC00 // fc00::/7 Unique Local Address (ULA)
        || (seg[0] & 0xFFC0) == 0xFE80 // fe80::/10 link-local
        || (seg[0] & 0xFFC0) == 0xFEC0 // fec0::/10 deprecated site-local
        || (seg[0] == 0x2001 && seg[1] == 0x0DB8) // 2001:db8::/32 documentation
        || (seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0) // 100::/64 discard
}

/// Returns `true` if `ip` is loopback, RFC 1918 private, link-local, ULA, CGNAT,
/// unspecified, multicast, broadcast, or otherwise non-public.
pub fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_disallowed_ipv4(v4),
        IpAddr::V6(v6) => is_disallowed_ipv6(v6),
    }
}

/// Validates that a GIF media URL uses strict `https://`, contains no embedded
/// credentials, and does not target a localhost/local/private/link-local host.
pub fn validate_gif_url(raw: &str) -> Result<url::Url, GifFallbackRequired> {
    let parsed = url::Url::parse(raw.trim())
        .map_err(|e| GifFallbackRequired::new(format!("invalid GIF URL: {e}")))?;
    if parsed.scheme() != "https" {
        return Err(GifFallbackRequired::new(format!(
            "GIF URL must use https:// (got {}://)",
            parsed.scheme()
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(GifFallbackRequired::new(
            "GIF URL must not contain embedded credentials",
        ));
    }
    match parsed.host() {
        Some(Host::Ipv4(ip)) => {
            if is_disallowed_ipv4(ip) {
                return Err(GifFallbackRequired::new(format!(
                    "GIF URL targets disallowed IPv4 address {ip}"
                )));
            }
        }
        Some(Host::Ipv6(ip)) => {
            if is_disallowed_ipv6(ip) {
                return Err(GifFallbackRequired::new(format!(
                    "GIF URL targets disallowed IPv6 address {ip}"
                )));
            }
        }
        Some(Host::Domain(domain)) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            if normalized.is_empty()
                || normalized == "localhost"
                || normalized.ends_with(".localhost")
                || normalized.ends_with(".local")
                || normalized.ends_with(".internal")
                || normalized.ends_with(".home.arpa")
            {
                return Err(GifFallbackRequired::new(format!(
                    "GIF URL targets disallowed host `{domain}`"
                )));
            }
            if let Ok(ip) = normalized.parse::<IpAddr>()
                && is_disallowed_ip(ip)
            {
                return Err(GifFallbackRequired::new(format!(
                    "GIF URL targets disallowed IP `{ip}`"
                )));
            }
        }
        None => {
            return Err(GifFallbackRequired::new("GIF URL is missing a host"));
        }
    }
    Ok(parsed)
}

#[derive(Debug)]
struct PublicOnlyDnsResolver;

impl Resolve for PublicOnlyDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let resolved: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if resolved.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AddrNotAvailable,
                    format!("DNS returned no addresses for `{host}`"),
                )
                .into());
            }
            for addr in &resolved {
                if is_disallowed_ip(addr.ip()) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "blocked SSRF resolution for `{host}` -> disallowed IP {}",
                            addr.ip()
                        ),
                    )
                    .into());
                }
            }
            let addrs: Addrs = Box::new(resolved.into_iter());
            Ok(addrs)
        })
    }
}

/// Custom `reqwest` redirect policy blocking non-HTTPS hops, private/loopback/link-local
/// targets, and excessive redirect chains.
pub fn gif_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= GIF_MAX_REDIRECTS {
            return attempt.error(std::io::Error::other(format!(
                "exceeded max GIF redirects ({GIF_MAX_REDIRECTS})"
            )));
        }
        if let Err(err) = validate_gif_url(attempt.url().as_str()) {
            return attempt.error(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                err.reason,
            ));
        }
        attempt.follow()
    })
}

/// Builds a `reqwest::Client` hardened for MP4 GIF fetching (HTTPS-only,
/// SSRF redirect guard, public-IP-only DNS resolver, 15 s timeout).
pub fn build_gif_http_client() -> Result<reqwest::Client, GifFallbackRequired> {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(gif_redirect_policy())
        .dns_resolver(Arc::new(PublicOnlyDnsResolver))
        .connect_timeout(Duration::from_secs(10))
        .timeout(GIF_FETCH_TIMEOUT)
        .build()
        .map_err(|e| GifFallbackRequired::new(format!("failed to build GIF HTTP client: {e}")))
}

fn shared_safe_gif_client() -> Result<&'static reqwest::Client, GifFallbackRequired> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| build_gif_http_client().map_err(|e| e.reason))
        .as_ref()
        .map_err(|reason| GifFallbackRequired::new(reason.clone()))
}

async fn fetch_gif_mp4_with_client(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Bytes, GifFallbackRequired> {
    let deadline = Instant::now() + timeout;
    let remaining = || {
        deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(|| GifFallbackRequired::new("GIF MP4 download timed out"))
    };

    let mut response = tokio::time::timeout(remaining()?, client.get(url).send())
        .await
        .map_err(|_| GifFallbackRequired::new("GIF MP4 request timed out"))?
        .map_err(|e| GifFallbackRequired::new(format!("GIF MP4 fetch failed: {e}")))?;

    if !response.status().is_success() {
        return Err(GifFallbackRequired::new(format!(
            "GIF MP4 fetch returned HTTP {}",
            response.status()
        )));
    }

    if let Some(content_len) = response.content_length()
        && content_len > max_bytes as u64
    {
        return Err(GifFallbackRequired::new(format!(
            "GIF MP4 Content-Length {content_len} exceeds {max_bytes} byte cap"
        )));
    }

    let initial_cap = response
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .map(|n| n.min(max_bytes).min(256 * 1024))
        .unwrap_or(32 * 1024);
    let mut buf = BytesMut::with_capacity(initial_cap);

    loop {
        let chunk_opt = tokio::time::timeout(remaining()?, response.chunk())
            .await
            .map_err(|_| GifFallbackRequired::new("GIF MP4 body stream timed out"))?
            .map_err(|e| GifFallbackRequired::new(format!("GIF MP4 body read failed: {e}")))?;
        let Some(chunk) = chunk_opt else {
            break;
        };
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(GifFallbackRequired::new(format!(
                "GIF MP4 body exceeded {max_bytes} byte cap"
            )));
        }
        buf.extend_from_slice(&chunk);
    }

    if buf.is_empty() {
        return Err(GifFallbackRequired::new("GIF MP4 response body was empty"));
    }

    Ok(buf.freeze())
}

/// Fetches an MP4 GIF over strict HTTPS with SSRF redirect protection,
/// `<= 10 MiB` streaming cutoff, and 15-second timeout.
///
/// Even if callers supply a default `reqwest::Client`, execution routes through
/// the module's SSRF-hardened HTTPS-only + private-IP-blocking redirect/DNS
/// client so redirects to loopback, RFC 1918, ULA, or link-local hosts can never
/// be followed.
pub async fn fetch_gif_mp4_bounded(
    _client: &reqwest::Client,
    url: &str,
) -> Result<Bytes, GifFallbackRequired> {
    let parsed = validate_gif_url(url)?;
    let safe_client = shared_safe_gif_client()?;
    fetch_gif_mp4_with_client(
        safe_client,
        parsed.as_str(),
        GIF_MAX_DOWNLOAD_BYTES,
        GIF_FETCH_TIMEOUT,
    )
    .await
}

fn validate_gif_dimensions(width: u32, height: u32) -> Result<(), GifFallbackRequired> {
    if width == 0
        || height == 0
        || width > GIF_MAX_DIMENSION
        || height > GIF_MAX_DIMENSION
        || u64::from(width).saturating_mul(u64::from(height)) > GIF_MAX_PIXELS
    {
        return Err(GifFallbackRequired::new(format!(
            "GIF MP4 dimensions {width}x{height} exceed bounds (<= {GIF_MAX_DIMENSION}px, <= {GIF_MAX_PIXELS} px)"
        )));
    }
    Ok(())
}

fn ticks_to_duration(ticks: u64, time_base: TimeBase) -> Duration {
    if let Some(time) = time_base.calc_duration(symphonia::core::units::Duration::new(ticks)) {
        let nanos = time.as_nanos().max(0).min(i128::from(u64::MAX)) as u64;
        Duration::from_nanos(nanos)
    } else {
        let nanos = u128::from(ticks)
            .saturating_mul(u128::from(time_base.numer.get()))
            .saturating_mul(1_000_000_000)
            / u128::from(time_base.denom.get());
        Duration::from_nanos(nanos.min(u128::from(u64::MAX)) as u64)
    }
}

fn le_bytes_to_u16_plane(plane: &[u8]) -> Result<Vec<u16>, GifFallbackRequired> {
    if !plane.len().is_multiple_of(2) {
        return Err(GifFallbackRequired::new(
            "10-bit H.264 plane byte length is not a multiple of 2",
        ));
    }
    let mut out = Vec::with_capacity(plane.len() / 2);
    for chunk in plane.as_chunks::<2>().0 {
        out.push(u16::from_le_bytes(*chunk));
    }
    Ok(out)
}

fn convert_h264_frame_to_bgra(frame: &H264Frame) -> Result<Vec<u8>, GifFallbackRequired> {
    validate_gif_dimensions(frame.width, frame.height)?;
    let width = frame.width;
    let height = frame.height;
    let chroma_w = frame.chroma_width();
    let chroma_h = frame.chroma_height();
    let bps = frame.bytes_per_sample();

    let expected_y = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(bps))
        .ok_or_else(|| GifFallbackRequired::new("luma plane size overflow"))?;
    let expected_uv = (chroma_w as usize)
        .checked_mul(chroma_h as usize)
        .and_then(|n| n.checked_mul(bps))
        .ok_or_else(|| GifFallbackRequired::new("chroma plane size overflow"))?;
    if frame.y.len() < expected_y || frame.u.len() < expected_uv || frame.v.len() < expected_uv {
        return Err(GifFallbackRequired::new(
            "decoded H.264 plane length smaller than frame dimensions",
        ));
    }

    let bgra_stride = width
        .checked_mul(4)
        .ok_or_else(|| GifFallbackRequired::new("BGRA stride overflow"))?;
    let bgra_len = (bgra_stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| GifFallbackRequired::new("BGRA buffer size overflow"))?;
    let mut bgra = vec![0u8; bgra_len];

    let range = YuvRange::Limited;
    let matrix = if height >= 720 {
        YuvStandardMatrix::Bt709
    } else {
        YuvStandardMatrix::Bt601
    };

    match (frame.bit_depth, frame.chroma_format) {
        (8, ChromaFormat::Yuv420) => {
            let planar = YuvPlanarImage {
                y_plane: &frame.y[..expected_y],
                y_stride: width,
                u_plane: &frame.u[..expected_uv],
                u_stride: chroma_w,
                v_plane: &frame.v[..expected_uv],
                v_stride: chroma_w,
                width,
                height,
            };
            yuv420_to_bgra(&planar, &mut bgra, bgra_stride, range, matrix)
                .map_err(|e| GifFallbackRequired::new(format!("yuv420_to_bgra failed: {e}")))?;
        }
        (8, ChromaFormat::Yuv422) => {
            let planar = YuvPlanarImage {
                y_plane: &frame.y[..expected_y],
                y_stride: width,
                u_plane: &frame.u[..expected_uv],
                u_stride: chroma_w,
                v_plane: &frame.v[..expected_uv],
                v_stride: chroma_w,
                width,
                height,
            };
            yuv422_to_bgra(&planar, &mut bgra, bgra_stride, range, matrix)
                .map_err(|e| GifFallbackRequired::new(format!("yuv422_to_bgra failed: {e}")))?;
        }
        (10, ChromaFormat::Yuv420) => {
            let y16 = le_bytes_to_u16_plane(&frame.y[..expected_y])?;
            let u16p = le_bytes_to_u16_plane(&frame.u[..expected_uv])?;
            let v16p = le_bytes_to_u16_plane(&frame.v[..expected_uv])?;
            let planar = YuvPlanarImage {
                y_plane: &y16,
                y_stride: width,
                u_plane: &u16p,
                u_stride: chroma_w,
                v_plane: &v16p,
                v_stride: chroma_w,
                width,
                height,
            };
            i010_to_bgra(&planar, &mut bgra, bgra_stride, range, matrix)
                .map_err(|e| GifFallbackRequired::new(format!("i010_to_bgra failed: {e}")))?;
        }
        (10, ChromaFormat::Yuv422) => {
            let y16 = le_bytes_to_u16_plane(&frame.y[..expected_y])?;
            let u16p = le_bytes_to_u16_plane(&frame.u[..expected_uv])?;
            let v16p = le_bytes_to_u16_plane(&frame.v[..expected_uv])?;
            let planar = YuvPlanarImage {
                y_plane: &y16,
                y_stride: width,
                u_plane: &u16p,
                u_stride: chroma_w,
                v_plane: &v16p,
                v_stride: chroma_w,
                width,
                height,
            };
            i210_to_bgra(&planar, &mut bgra, bgra_stride, range, matrix)
                .map_err(|e| GifFallbackRequired::new(format!("i210_to_bgra failed: {e}")))?;
        }
        (depth, chroma) => {
            return Err(GifFallbackRequired::new(format!(
                "unsupported H.264 pixel layout ({depth}-bit {chroma:?})"
            )));
        }
    }

    Ok(bgra)
}

fn init_ordered_decoder_with_avcc(
    avcc_raw: &[u8],
) -> Result<(OrderedDecoder<u64>, usize), GifFallbackRequired> {
    let cfg = parse_avcc_config(avcc_raw)
        .map_err(|e| GifFallbackRequired::new(format!("invalid avcC configuration: {e}")))?;
    if cfg.sps_nals.is_empty() || cfg.pps_nals.is_empty() {
        return Err(GifFallbackRequired::new(
            "avcC configuration missing SPS or PPS NAL units",
        ));
    }
    let mut decoder = OrderedDecoder::<u64>::new();
    for nal in cfg.sps_nals.iter().chain(cfg.pps_nals.iter()) {
        decoder
            .decode_nal_with_meta(nal, 0)
            .map_err(|e| GifFallbackRequired::new(format!("H.264 parameter set rejected: {e}")))?;
    }
    Ok((decoder, cfg.length_size))
}

fn open_mp4_reader(mp4_bytes: &Bytes) -> Result<IsoMp4Reader<'static>, GifFallbackRequired> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(mp4_bytes.clone())), Default::default());
    IsoMp4Reader::try_new(mss, FormatOptions::default())
        .map_err(|e| GifFallbackRequired::new(format!("MP4 demux open failed: {e}")))
}

fn iter_mp4_boxes(mut slice: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        if slice.len() < 8 {
            return None;
        }
        let size32 = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize;
        let kind = [slice[4], slice[5], slice[6], slice[7]];
        let (box_size, header_len) = match size32 {
            0 => (slice.len(), 8),
            1 => {
                if slice.len() < 16 {
                    return None;
                }
                let size64 = u64::from_be_bytes(slice[8..16].try_into().ok()?);
                let size = usize::try_from(size64).ok()?;
                (size, 16)
            }
            n => (n, 8),
        };
        if box_size < header_len || box_size > slice.len() {
            return None;
        }
        let payload = &slice[header_len..box_size];
        slice = &slice[box_size..];
        Some((kind, payload))
    })
}

#[derive(Default)]
struct Mp4VideoBoxMeta {
    sample_count: Option<u64>,
    /// Per-sample composition time offsets (`ctts`), indexed by 0-based decode
    /// sample index. Symphonia `0.6.1`'s `isomp4` demuxer ignores `ctts` and
    /// sets `packet.pts = dts`, so we add `ctts_offsets[idx]` to recover true
    /// composition PTS for B-frame H.264 streams.
    ctts_offsets: Vec<i64>,
}

/// Scans `moov -> trak(vide) -> mdia -> minf -> stbl -> {stsz, stts, ctts}` to obtain
/// the declared video sample count upfront and per-sample `ctts` composition offsets.
fn parse_mp4_video_box_meta(mp4_bytes: &[u8]) -> Mp4VideoBoxMeta {
    let mut meta = Mp4VideoBoxMeta::default();
    for (top_kind, top_payload) in iter_mp4_boxes(mp4_bytes) {
        if &top_kind != b"moov" {
            continue;
        }
        for (moov_kind, trak_payload) in iter_mp4_boxes(top_payload) {
            if &moov_kind != b"trak" {
                continue;
            }
            let Some((_, mdia_payload)) = iter_mp4_boxes(trak_payload).find(|(k, _)| k == b"mdia")
            else {
                continue;
            };
            let is_video = iter_mp4_boxes(mdia_payload).any(|(k, payload)| {
                &k == b"hdlr" && payload.len() >= 12 && &payload[8..12] == b"vide"
            });
            if !is_video {
                continue;
            }
            let Some((_, minf_payload)) = iter_mp4_boxes(mdia_payload).find(|(k, _)| k == b"minf")
            else {
                continue;
            };
            let Some((_, stbl_payload)) = iter_mp4_boxes(minf_payload).find(|(k, _)| k == b"stbl")
            else {
                continue;
            };
            for (stbl_kind, payload) in iter_mp4_boxes(stbl_payload) {
                if &stbl_kind == b"stsz" && payload.len() >= 12 {
                    let count = u64::from(u32::from_be_bytes([
                        payload[8],
                        payload[9],
                        payload[10],
                        payload[11],
                    ]));
                    if count > 0 {
                        meta.sample_count =
                            Some(meta.sample_count.map_or(count, |prev| prev.max(count)));
                    }
                } else if &stbl_kind == b"stts" && payload.len() >= 8 {
                    let entry_count =
                        u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]])
                            as usize;
                    let max_entries = ((payload.len() - 8) / 8).min(entry_count);
                    let mut sum = 0u64;
                    for idx in 0..max_entries {
                        let off = 8 + idx * 8;
                        let sample_count = u64::from(u32::from_be_bytes([
                            payload[off],
                            payload[off + 1],
                            payload[off + 2],
                            payload[off + 3],
                        ]));
                        sum = sum.saturating_add(sample_count);
                        if sum > GIF_MAX_SAMPLES as u64 {
                            break;
                        }
                    }
                    if sum > 0 {
                        meta.sample_count =
                            Some(meta.sample_count.map_or(sum, |prev| prev.max(sum)));
                    }
                } else if &stbl_kind == b"ctts"
                    && payload.len() >= 8
                    && meta.ctts_offsets.is_empty()
                {
                    let version = payload[0];
                    let entry_count =
                        u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]])
                            as usize;
                    let max_entries = ((payload.len() - 8) / 8).min(entry_count);
                    let mut offsets = Vec::new();
                    for idx in 0..max_entries {
                        let off = 8 + idx * 8;
                        let sample_count = u32::from_be_bytes([
                            payload[off],
                            payload[off + 1],
                            payload[off + 2],
                            payload[off + 3],
                        ]) as usize;
                        let raw_offset = u32::from_be_bytes([
                            payload[off + 4],
                            payload[off + 5],
                            payload[off + 6],
                            payload[off + 7],
                        ]);
                        let signed_offset = if version == 0 {
                            i64::from(raw_offset)
                        } else {
                            i64::from(raw_offset as i32)
                        };
                        let remaining = GIF_MAX_SAMPLES.saturating_sub(offsets.len());
                        if remaining == 0 {
                            break;
                        }
                        let take = sample_count.min(remaining);
                        offsets.resize(offsets.len() + take, signed_offset);
                    }
                    meta.ctts_offsets = offsets;
                }
            }
        }
    }
    meta
}

/// Streaming pure-Rust MP4 → H.264 (`rust_h264::decoder::OrderedDecoder<u64>`) → BGRA decoder.
pub struct GifStreamDecoder {
    mp4_bytes: Bytes,
    reader: IsoMp4Reader<'static>,
    track_id: u32,
    time_base: TimeBase,
    width: u32,
    height: u32,
    nal_length_size: usize,
    avcc_raw: Box<[u8]>,
    ctts_offsets: Vec<i64>,
    pts_origin: Option<i64>,
    decoder: OrderedDecoder<u64>,
    pending_frames: VecDeque<(H264Frame, u64)>,
    samples_seen: usize,
    eof_flushed: bool,
    default_frame_duration: Duration,
    last_pts: Option<Duration>,
}

impl GifStreamDecoder {
    pub fn open(mp4_bytes: Bytes) -> Result<Self, GifFallbackRequired> {
        if mp4_bytes.is_empty() {
            return Err(GifFallbackRequired::new("MP4 GIF input is empty"));
        }
        if mp4_bytes.len() > GIF_MAX_DOWNLOAD_BYTES {
            return Err(GifFallbackRequired::new(format!(
                "MP4 GIF size {} exceeds {} byte cap",
                mp4_bytes.len(),
                GIF_MAX_DOWNLOAD_BYTES
            )));
        }

        let reader = open_mp4_reader(&mp4_bytes)?;
        let track = reader
            .default_track(TrackType::Video)
            .or_else(|| reader.first_track(TrackType::Video))
            .ok_or_else(|| GifFallbackRequired::new("MP4 container has no video track"))?;

        let track_id = track.id;
        let time_base = track.time_base.unwrap_or_else(|| {
            TimeBase::new(
                NonZero::new(1).expect("1"),
                NonZero::new(1000).expect("1000"),
            )
        });

        let video_params = match track.codec_params.as_ref() {
            Some(CodecParameters::Video(params)) => params,
            _ => {
                return Err(GifFallbackRequired::new(
                    "MP4 video track missing video codec parameters",
                ));
            }
        };

        if video_params.codec != CODEC_ID_H264 {
            return Err(GifFallbackRequired::new(format!(
                "unsupported video codec {} (only H.264/avc1 is supported)",
                video_params.codec
            )));
        }

        let width = u32::from(video_params.width.unwrap_or(0));
        let height = u32::from(video_params.height.unwrap_or(0));
        if width > 0 || height > 0 {
            validate_gif_dimensions(width, height)?;
        }

        let box_meta = parse_mp4_video_box_meta(&mp4_bytes);
        let declared_samples = track.num_frames.or(box_meta.sample_count);
        if let Some(num_frames) = declared_samples
            && num_frames > GIF_MAX_SAMPLES as u64
        {
            return Err(GifFallbackRequired::new(format!(
                "GIF MP4 sample count {num_frames} exceeds {GIF_MAX_SAMPLES}"
            )));
        }

        let track_duration = track
            .duration
            .map(|d| ticks_to_duration(d.get(), time_base));
        if let Some(dur) = track_duration
            && dur.as_secs_f64() > GIF_MAX_DURATION_SECS
        {
            return Err(GifFallbackRequired::new(format!(
                "GIF MP4 duration {:.2}s exceeds {:.0}s limit",
                dur.as_secs_f64(),
                GIF_MAX_DURATION_SECS
            )));
        }

        let default_frame_duration = match (track_duration, declared_samples) {
            (Some(dur), Some(n)) if n > 0 => {
                let per_frame = dur.div_f64(n as f64);
                per_frame.clamp(GIF_MIN_FRAME_DELAY, Duration::from_secs(1))
            }
            _ => GIF_MIN_FRAME_DELAY,
        };

        let avcc_extra = video_params
            .extra_data
            .iter()
            .find(|ed| ed.id == VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG)
            .ok_or_else(|| GifFallbackRequired::new("H.264 track missing avcC extra data"))?;
        let avcc_raw = avcc_extra.data.clone();
        let (decoder, nal_length_size) = init_ordered_decoder_with_avcc(&avcc_raw)?;

        Ok(Self {
            mp4_bytes,
            reader,
            track_id,
            time_base,
            width,
            height,
            nal_length_size,
            avcc_raw,
            ctts_offsets: box_meta.ctts_offsets,
            pts_origin: None,
            decoder,
            pending_frames: VecDeque::new(),
            samples_seen: 0,
            eof_flushed: false,
            default_frame_duration,
            last_pts: None,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    fn emit_next_pending(&mut self) -> Result<Option<TimedBgraFrame>, GifFallbackRequired> {
        let Some((frame, pts_ticks)) = self.pending_frames.pop_front() else {
            return Ok(None);
        };
        let bgra = convert_h264_frame_to_bgra(&frame)?;
        if self.width == 0 || self.height == 0 {
            self.width = frame.width;
            self.height = frame.height;
        }
        let pts = ticks_to_duration(pts_ticks, self.time_base);
        if pts.as_secs_f64() > GIF_MAX_DURATION_SECS + 0.5 {
            return Err(GifFallbackRequired::new(format!(
                "GIF MP4 PTS {:.2}s exceeds {:.0}s limit",
                pts.as_secs_f64(),
                GIF_MAX_DURATION_SECS
            )));
        }

        let duration = if let Some((_, next_ticks)) = self.pending_frames.front() {
            let next_pts = ticks_to_duration(*next_ticks, self.time_base);
            let delta = next_pts.saturating_sub(pts);
            if delta.is_zero() {
                self.default_frame_duration
            } else {
                delta.clamp(GIF_MIN_FRAME_DELAY, Duration::from_secs(1))
            }
        } else if let Some(prev_pts) = self.last_pts {
            let delta = pts.saturating_sub(prev_pts);
            if delta.is_zero() {
                self.default_frame_duration
            } else {
                delta.clamp(GIF_MIN_FRAME_DELAY, Duration::from_secs(1))
            }
        } else {
            self.default_frame_duration
        };
        self.last_pts = Some(pts);

        Ok(Some(TimedBgraFrame {
            width: frame.width,
            height: frame.height,
            bgra,
            pts,
            duration,
        }))
    }

    pub fn next_bgra_frame(&mut self) -> Result<Option<TimedBgraFrame>, GifFallbackRequired> {
        loop {
            if !self.pending_frames.is_empty() {
                return self.emit_next_pending();
            }
            if self.eof_flushed {
                return Ok(None);
            }

            let packet = match self.reader.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) => {
                    self.eof_flushed = true;
                    for item in self.decoder.flush_with_meta() {
                        self.pending_frames.push_back(item);
                    }
                    continue;
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    self.eof_flushed = true;
                    for item in self.decoder.flush_with_meta() {
                        self.pending_frames.push_back(item);
                    }
                    continue;
                }
                Err(err) => {
                    return Err(GifFallbackRequired::new(format!(
                        "MP4 packet demux failed: {err}"
                    )));
                }
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let sample_idx = self.samples_seen;
            self.samples_seen = self.samples_seen.saturating_add(1);
            if self.samples_seen > GIF_MAX_SAMPLES {
                return Err(GifFallbackRequired::new(format!(
                    "GIF MP4 exceeded {GIF_MAX_SAMPLES} video samples"
                )));
            }

            let ctts_offset = self.ctts_offsets.get(sample_idx).copied().unwrap_or(0);
            let raw_pts = packet.pts.get().saturating_add(ctts_offset);
            let origin = *self.pts_origin.get_or_insert(raw_pts);
            let pts_ticks = raw_pts.saturating_sub(origin).max(0) as u64;
            let pts_dur = ticks_to_duration(pts_ticks, self.time_base);
            if pts_dur.as_secs_f64() > GIF_MAX_DURATION_SECS + 0.5 {
                return Err(GifFallbackRequired::new(format!(
                    "GIF MP4 packet PTS {:.2}s exceeds {:.0}s limit",
                    pts_dur.as_secs_f64(),
                    GIF_MAX_DURATION_SECS
                )));
            }

            let nals = parse_avcc(&packet.data, self.nal_length_size);
            for nal in &nals {
                let decoded = self
                    .decoder
                    .decode_nal_with_meta(nal, pts_ticks)
                    .map_err(|e| {
                        GifFallbackRequired::new(format!("H.264 slice decode failed: {e}"))
                    })?;
                for item in decoded {
                    self.pending_frames.push_back(item);
                }
            }
        }
    }

    pub fn rewind(&mut self) -> Result<(), GifFallbackRequired> {
        let reader = open_mp4_reader(&self.mp4_bytes)?;
        let (decoder, nal_length_size) = init_ordered_decoder_with_avcc(&self.avcc_raw)?;
        self.reader = reader;
        self.decoder = decoder;
        self.nal_length_size = nal_length_size;
        self.pending_frames.clear();
        self.samples_seen = 0;
        self.eof_flushed = false;
        self.pts_origin = None;
        self.last_pts = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const FIXTURE_H264_HIGH_BFRAMES: &[u8] =
        include_bytes!("../tests/fixtures/h264_high_bframes.mp4");
    const FIXTURE_HEVC: &[u8] = include_bytes!("../tests/fixtures/hevc_unsupported.mp4");
    const FIXTURE_AV1: &[u8] = include_bytes!("../tests/fixtures/av1_unsupported.mp4");
    const FIXTURE_TOO_WIDE: &[u8] = include_bytes!("../tests/fixtures/h264_too_wide.mp4");
    const FIXTURE_TOO_LONG: &[u8] = include_bytes!("../tests/fixtures/h264_too_long.mp4");
    const FIXTURE_TOO_MANY_SAMPLES: &[u8] =
        include_bytes!("../tests/fixtures/h264_too_many_samples.mp4");
    const FIXTURE_H264_HIGH10: &[u8] = include_bytes!("../tests/fixtures/h264_high10.mp4");
    const FIXTURE_H264_HIGH422: &[u8] = include_bytes!("../tests/fixtures/h264_high422.mp4");

    #[test]
    fn parse_gif_embed_accepts_snake_and_legacy_camel_keys() {
        let snake = serde_json::json!({
            "type": "gif",
            "data": {
                "mp4_url": "https://media.tenor.com/abc/clip.mp4",
                "tenor_url": "https://tenor.com/view/abc",
                "thumbnail_url": "https://media.tenor.com/abc/thumb.gif",
                "title": "Happy Cat",
                "width": 480,
                "height": 320
            }
        });
        let parsed = parse_gif_embed(&snake).expect("snake_case wrapped gif");
        assert_eq!(parsed.mp4_url, "https://media.tenor.com/abc/clip.mp4");
        assert_eq!(parsed.tenor_url, "https://tenor.com/view/abc");
        assert_eq!(
            parsed.thumbnail_url.as_deref(),
            Some("https://media.tenor.com/abc/thumb.gif")
        );
        assert_eq!(parsed.title, "Happy Cat");
        assert_eq!(parsed.width, Some(480));
        assert_eq!(parsed.height, Some(320));

        let camel = serde_json::json!({
            "mp4URL": "https://static.klipy.com/xyz/clip.mp4",
            "tenorURL": "https://tenor.com/view/xyz",
            "thumbnailURL": "https://static.klipy.com/xyz/poster.gif",
            "width": 0,
            "height": 0
        });
        let parsed_camel = parse_gif_embed(&camel).expect("camelCase unwrapped gif");
        assert_eq!(
            parsed_camel.mp4_url,
            "https://static.klipy.com/xyz/clip.mp4"
        );
        assert_eq!(parsed_camel.tenor_url, "https://tenor.com/view/xyz");
        assert_eq!(
            parsed_camel.thumbnail_url.as_deref(),
            Some("https://static.klipy.com/xyz/poster.gif")
        );
        assert_eq!(parsed_camel.title, "GIF");
        assert_eq!(parsed_camel.width, None);
        assert_eq!(parsed_camel.height, None);

        let wrong_type = serde_json::json!({
            "type": "link",
            "data": { "mp4_url": "https://media.tenor.com/abc/clip.mp4" }
        });
        assert_eq!(parse_gif_embed(&wrong_type), None);
    }

    #[tokio::test]
    async fn gif_download_blocks_ssrf_redirects_and_oversized_or_hevc_streams() {
        let client = reqwest::Client::new();

        // 1. Reject non-HTTPS and direct private/loopback/link-local/ULA/localhost targets.
        let blocked_urls = [
            "http://media.tenor.com/clip.mp4",
            "ftp://media.tenor.com/clip.mp4",
            "https://127.0.0.1/clip.mp4",
            "https://10.0.0.1/clip.mp4",
            "https://172.16.0.5/clip.mp4",
            "https://192.168.1.1/clip.mp4",
            "https://169.254.169.254/latest/meta-data",
            "https://100.64.0.1/clip.mp4",
            "https://[::1]/clip.mp4",
            "https://[fc00::1]/clip.mp4",
            "https://[fe80::1]/clip.mp4",
            "https://[::ffff:127.0.0.1]/clip.mp4",
            "https://localhost/clip.mp4",
            "https://user:pass@media.tenor.com/clip.mp4",
        ];
        for url in blocked_urls {
            assert!(
                fetch_gif_mp4_bounded(&client, url).await.is_err(),
                "SSRF guard must block URL: {url}"
            );
        }

        // 2. Verify gif_redirect_policy() blocks hostile redirects from a live server to
        // loopback / RFC1918 / link-local without touching the target.
        let trap = TcpListener::bind("127.0.0.1:0").await.expect("bind trap");
        let trap_addr = trap.local_addr().unwrap();
        let trap_hits = Arc::new(AtomicUsize::new(0));
        let trap_hits_bg = Arc::clone(&trap_hits);
        let trap_task = tokio::spawn(async move {
            while let Ok((mut s, _)) = trap.accept().await {
                trap_hits_bg.fetch_add(1, Ordering::SeqCst);
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nSECRET")
                    .await;
            }
        });

        let redirect_targets = [
            format!("http://{trap_addr}/secret"),
            "https://10.0.0.1/secret.mp4".to_string(),
            "https://169.254.169.254/latest/meta-data".to_string(),
        ];
        let policy_client = reqwest::Client::builder()
            .redirect(gif_redirect_policy())
            .timeout(Duration::from_secs(5))
            .build()
            .expect("policy client");

        for target in &redirect_targets {
            let server = TcpListener::bind("127.0.0.1:0").await.expect("bind redir");
            let addr = server.local_addr().unwrap();
            let loc = target.clone();
            let srv = tokio::spawn(async move {
                if let Ok((mut s, _)) = server.accept().await {
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf).await;
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                }
            });
            let res = fetch_gif_mp4_with_client(
                &policy_client,
                &format!("http://{addr}/start.mp4"),
                GIF_MAX_DOWNLOAD_BYTES,
                Duration::from_secs(5),
            )
            .await;
            assert!(
                res.is_err(),
                "gif_redirect_policy must block redirect to {target}"
            );
            let _ = srv.await;
        }
        assert_eq!(
            trap_hits.load(Ordering::SeqCst),
            0,
            "trap loopback endpoint must receive zero requests"
        );
        trap_task.abort();

        // 2b. Verify > 10 MiB Content-Length and > 10 MiB chunked streaming body both fail closed.
        let oversized_cl = TcpListener::bind("127.0.0.1:0").await.expect("bind cl");
        let cl_addr = oversized_cl.local_addr().unwrap();
        let cl_srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = oversized_cl.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    GIF_MAX_DOWNLOAD_BYTES + 1
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        let cl_err = fetch_gif_mp4_with_client(
            &policy_client,
            &format!("http://{cl_addr}/huge.mp4"),
            GIF_MAX_DOWNLOAD_BYTES,
            Duration::from_secs(5),
        )
        .await
        .expect_err("Content-Length > 10 MiB must be rejected");
        assert!(cl_err.reason.contains("Content-Length"));
        let _ = cl_srv.await;

        let chunked_srv_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind chunked");
        let chunked_addr = chunked_srv_listener.local_addr().unwrap();
        let chunked_srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = chunked_srv_listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let chunk = vec![0x42u8; 1024];
                let hdr = format!("{:x}\r\n", chunk.len());
                for _ in 0..8 {
                    if s.write_all(hdr.as_bytes()).await.is_err()
                        || s.write_all(&chunk).await.is_err()
                        || s.write_all(b"\r\n").await.is_err()
                    {
                        break;
                    }
                }
                let _ = s.write_all(b"0\r\n\r\n").await;
            }
        });
        let stream_err = fetch_gif_mp4_with_client(
            &policy_client,
            &format!("http://{chunked_addr}/stream.mp4"),
            4096, // small cap exercising the exact streaming cutoff
            Duration::from_secs(5),
        )
        .await
        .expect_err("streaming body exceeding cap must abort");
        assert!(stream_err.reason.contains("exceeded"));
        let _ = chunked_srv.await;

        // 3. Reject unsupported codecs (HEVC, AV1) and out-of-bounds MP4s cleanly.
        assert!(validate_gif_dimensions(1280, 720).is_ok());
        assert!(
            validate_gif_dimensions(1024, 1024).is_err(),
            "1024x1024 exceeds 1_000_000 pixel cap even though both sides <= 1280"
        );
        assert!(GifStreamDecoder::open(Bytes::from_static(FIXTURE_HEVC)).is_err());
        assert!(GifStreamDecoder::open(Bytes::from_static(FIXTURE_AV1)).is_err());
        assert!(GifStreamDecoder::open(Bytes::from_static(FIXTURE_TOO_WIDE)).is_err());
        assert!(GifStreamDecoder::open(Bytes::from_static(FIXTURE_TOO_LONG)).is_err());
        assert!(GifStreamDecoder::open(Bytes::from_static(FIXTURE_TOO_MANY_SAMPLES)).is_err());
        assert!(GifStreamDecoder::open(Bytes::from_static(b"not an mp4")).is_err());

        // 4. Decode valid High-profile B-frame avc1 MP4 -> ordered BGRA frames + clean rewind.
        let mut decoder = GifStreamDecoder::open(Bytes::from_static(FIXTURE_H264_HIGH_BFRAMES))
            .expect("open High-profile B-frame H.264 MP4");
        assert_eq!(decoder.width(), 64);
        assert_eq!(decoder.height(), 48);

        let mut pass1_pts = Vec::new();
        let mut pass1_first_bgra = None;
        while let Some(frame) = decoder.next_bgra_frame().expect("decode frame") {
            assert_eq!(frame.width, 64);
            assert_eq!(frame.height, 48);
            assert_eq!(frame.bgra.len(), 64 * 48 * 4);
            assert!(
                frame.bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
                "decoded opaque frame must have alpha == 255"
            );
            assert!(
                frame
                    .bgra
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0),
                "decoded frame must contain non-zero pixel data"
            );
            if pass1_first_bgra.is_none() {
                pass1_first_bgra = Some(frame.bgra.clone());
            }
            pass1_pts.push(frame.pts);
        }
        assert_eq!(pass1_pts.len(), 12, "expected all 12 frames decoded");
        for pair in pass1_pts.windows(2) {
            assert!(
                pair[1] >= pair[0],
                "OrderedDecoder must output display-order PTS: {:?} -> {:?}",
                pair[0],
                pair[1]
            );
        }

        decoder.rewind().expect("rewind on EOF");
        let mut pass2_count = 0usize;
        let mut pass2_first_bgra = None;
        while let Some(frame) = decoder.next_bgra_frame().expect("decode after rewind") {
            if pass2_first_bgra.is_none() {
                pass2_first_bgra = Some(frame.bgra.clone());
            }
            pass2_count += 1;
        }
        assert_eq!(pass2_count, 12, "rewind must replay all 12 frames");
        assert_eq!(
            pass1_first_bgra, pass2_first_bgra,
            "first frame after rewind must match initial first frame"
        );

        // 5. Verify 10-bit High10 (red) and 4:2:2 High422 (green) BGRA conversion paths.
        let mut dec10 =
            GifStreamDecoder::open(Bytes::from_static(FIXTURE_H264_HIGH10)).expect("open high10");
        let f10 = dec10
            .next_bgra_frame()
            .expect("decode high10")
            .expect("high10 frame");
        assert_eq!((f10.width, f10.height), (32, 32));
        let px10 = &f10.bgra[0..4]; // [B, G, R, A] for pure red
        assert!(
            px10[2] > 180 && px10[1] < 40 && px10[0] < 40 && px10[3] == 255,
            "High10 red pixel in BGRA should have high R and low B/G: {:?}",
            px10
        );

        let mut dec422 =
            GifStreamDecoder::open(Bytes::from_static(FIXTURE_H264_HIGH422)).expect("open high422");
        let f422 = dec422
            .next_bgra_frame()
            .expect("decode high422")
            .expect("high422 frame");
        assert_eq!((f422.width, f422.height), (32, 32));
        let px422 = &f422.bgra[0..4]; // [B, G, R, A] for green
        assert!(
            px422[1] > 100 && px422[2] < 40 && px422[0] < 40 && px422[3] == 255,
            "High422 green pixel in BGRA should have high G and low B/R: {:?}",
            px422
        );
    }
}
