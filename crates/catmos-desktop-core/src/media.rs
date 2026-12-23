//! Outbound image validation/resizing and inbound BGRA decoding for GPUI.

use std::fmt;
use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, GenericImageView, ImageFormat, ImageReader, Limits};

/// Maximum plaintext image bytes so encrypted ciphertext (`+ 16` byte AEAD tag)
/// stays within `catbird_mls::chat_v2::content::media::IMAGE_CIPHERTEXT_MAX` (10 MiB).
pub const IMAGE_PLAINTEXT_MAX_BYTES: usize = 10 * 1024 * 1024 - 16;

/// Maximum compressed input bytes accepted before refusing to decode an image
/// (guards against absurdly huge files before allocation).
pub const IMAGE_MAX_RAW_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Maximum image width or height accepted for outbound/inbound processing.
pub const IMAGE_MAX_DIMENSION: u32 = 16_384;

/// Maximum decoded pixel count (40 MP) to guard against decompression bombs.
pub const IMAGE_DECODE_MAX_PIXELS: u64 = 40_000_000;

/// Maximum memory allocation allowed inside `image` decoders (256 MiB).
const IMAGE_MAX_DECODE_ALLOC_BYTES: u64 = 256 * 1024 * 1024;

/// Errors returned by image and voice media processing helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaError {
    EmptyInput,
    InputTooLarge { size: usize, max: usize },
    UnsupportedFormat(String),
    InvalidDimensions { width: u32, height: u32 },
    DecodeFailed(String),
    EncodeFailed(String),
    DurationExceeded { duration_ms: u64, max_ms: u64 },
    DecodedTooLarge { bytes: usize, max: usize },
    PacketLimitExceeded { limit: usize },
    InvalidAudioSpec { sample_rate: u32, channels: u16 },
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "Media input is empty"),
            Self::InputTooLarge { size, max } => {
                write!(
                    f,
                    "Media input is too large ({size} bytes; max {max} bytes)"
                )
            }
            Self::UnsupportedFormat(msg) => write!(f, "Unsupported media format: {msg}"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "Invalid image dimensions ({width}x{height})")
            }
            Self::DecodeFailed(msg) => write!(f, "Failed to decode media: {msg}"),
            Self::EncodeFailed(msg) => write!(f, "Failed to encode media: {msg}"),
            Self::DurationExceeded {
                duration_ms,
                max_ms,
            } => write!(
                f,
                "Audio duration exceeded limit ({duration_ms} ms; max {max_ms} ms)"
            ),
            Self::DecodedTooLarge { bytes, max } => write!(
                f,
                "Decoded audio exceeded memory limit ({bytes} bytes; max {max} bytes)"
            ),
            Self::PacketLimitExceeded { limit } => {
                write!(f, "Audio packet count exceeded limit ({limit})")
            }
            Self::InvalidAudioSpec {
                sample_rate,
                channels,
            } => write!(
                f,
                "Unsupported audio specification ({sample_rate} Hz, {channels} channels)"
            ),
        }
    }
}

impl std::error::Error for MediaError {}

/// Validated (and downscaled/re-encoded if oversized) outbound image payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedImage {
    pub data: Vec<u8>,
    pub content_type: String,
    pub width: u32,
    pub height: u32,
}

/// Decoded image frame in BGRA pixel order (`[B, G, R, A]` per pixel) for GPUI `RenderImage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BgraFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl BgraFrame {
    /// Wraps this BGRA buffer in an [`image::RgbaImage`] with BGRA byte order,
    /// matching what GPUI `RenderImage` expects.
    pub fn into_rgba_image(self) -> Option<image::RgbaImage> {
        image::RgbaImage::from_raw(self.width, self.height, self.bgra)
    }
}

fn sniff_image_format(raw: &[u8]) -> Option<(ImageFormat, &'static str)> {
    if raw.len() >= 8 && raw[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some((ImageFormat::Png, "image/png"));
    }
    if raw.len() >= 3 && raw[0..3] == [0xFF, 0xD8, 0xFF] {
        return Some((ImageFormat::Jpeg, "image/jpeg"));
    }
    if raw.len() >= 6 && (&raw[0..6] == b"GIF87a" || &raw[0..6] == b"GIF89a") {
        return Some((ImageFormat::Gif, "image/gif"));
    }
    if raw.len() >= 12 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return Some((ImageFormat::WebP, "image/webp"));
    }
    None
}

/// Inspects magic bytes and returns the canonical MIME type for supported
/// desktop image formats (`image/png`, `image/jpeg`, `image/webp`, `image/gif`).
pub fn sniff_image_mime(raw: &[u8]) -> Option<&'static str> {
    sniff_image_format(raw).map(|(_, mime)| mime)
}

fn image_decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(IMAGE_MAX_DIMENSION);
    limits.max_image_height = Some(IMAGE_MAX_DIMENSION);
    limits.max_alloc = Some(IMAGE_MAX_DECODE_ALLOC_BYTES);
    limits
}

fn validate_dimensions(width: u32, height: u32) -> Result<(), MediaError> {
    if width == 0
        || height == 0
        || width > IMAGE_MAX_DIMENSION
        || height > IMAGE_MAX_DIMENSION
        || u64::from(width).saturating_mul(u64::from(height)) > IMAGE_DECODE_MAX_PIXELS
    {
        return Err(MediaError::InvalidDimensions { width, height });
    }
    Ok(())
}

fn read_image_dimensions(raw: &[u8], format: ImageFormat) -> Result<(u32, u32), MediaError> {
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    reader.limits(image_decode_limits());
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| MediaError::DecodeFailed(e.to_string()))?;
    validate_dimensions(w, h)?;
    Ok((w, h))
}

fn decode_dynamic_image(raw: &[u8], format: ImageFormat) -> Result<DynamicImage, MediaError> {
    let (w, h) = read_image_dimensions(raw, format)?;
    validate_dimensions(w, h)?;
    let mut reader = ImageReader::with_format(Cursor::new(raw), format);
    reader.limits(image_decode_limits());
    let img = reader
        .decode()
        .map_err(|e| MediaError::DecodeFailed(e.to_string()))?;
    let (dw, dh) = img.dimensions();
    validate_dimensions(dw, dh)?;
    Ok(img)
}

fn encode_jpeg(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, MediaError> {
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode(&rgb, w, h, ColorType::Rgb8.into())
        .map_err(|e| MediaError::EncodeFailed(e.to_string()))?;
    Ok(out)
}

/// Validates magic bytes and dimensions, downscaling/re-encoding oversized
/// images so the resulting payload fits within `max_bytes`.
pub fn prepare_outbound_image(raw: &[u8], max_bytes: usize) -> Result<PreparedImage, MediaError> {
    if raw.is_empty() {
        return Err(MediaError::EmptyInput);
    }
    if max_bytes == 0 {
        return Err(MediaError::InputTooLarge {
            size: raw.len(),
            max: max_bytes,
        });
    }
    if raw.len() > IMAGE_MAX_RAW_INPUT_BYTES {
        return Err(MediaError::InputTooLarge {
            size: raw.len(),
            max: IMAGE_MAX_RAW_INPUT_BYTES,
        });
    }

    let (format, mime) = sniff_image_format(raw).ok_or_else(|| {
        MediaError::UnsupportedFormat(
            "expected PNG, JPEG, WebP, or GIF image magic bytes".to_string(),
        )
    })?;

    let (width, height) = read_image_dimensions(raw, format)?;
    if raw.len() <= max_bytes {
        // Verify full decodeability so malformed/truncated payloads never get uploaded.
        let _ = decode_dynamic_image(raw, format)?;
        return Ok(PreparedImage {
            data: raw.to_vec(),
            content_type: mime.to_string(),
            width,
            height,
        });
    }

    let decoded = decode_dynamic_image(raw, format)?;
    let scale_factors: &[f32] = &[1.0, 0.75, 0.5, 0.35, 0.25, 0.15, 0.1];
    let qualities: &[u8] = &[85, 72, 60, 48];
    let mut smallest_seen = raw.len();

    for &scale in scale_factors {
        let target_w = ((width as f32 * scale).round() as u32).max(1);
        let target_h = ((height as f32 * scale).round() as u32).max(1);
        let candidate = if target_w == width && target_h == height {
            decoded.clone()
        } else {
            decoded.resize_exact(target_w, target_h, FilterType::Lanczos3)
        };
        for &quality in qualities {
            let encoded = encode_jpeg(&candidate, quality)?;
            smallest_seen = smallest_seen.min(encoded.len());
            if encoded.len() <= max_bytes {
                return Ok(PreparedImage {
                    data: encoded,
                    content_type: "image/jpeg".to_string(),
                    width: target_w,
                    height: target_h,
                });
            }
        }
    }

    Err(MediaError::InputTooLarge {
        size: smallest_seen,
        max: max_bytes,
    })
}

/// Validates and decodes an image buffer to BGRA pixel order for GPUI.
pub fn decode_image_to_bgra(raw: &[u8]) -> Result<BgraFrame, MediaError> {
    if raw.is_empty() {
        return Err(MediaError::EmptyInput);
    }
    if raw.len() > IMAGE_MAX_RAW_INPUT_BYTES {
        return Err(MediaError::InputTooLarge {
            size: raw.len(),
            max: IMAGE_MAX_RAW_INPUT_BYTES,
        });
    }

    let (format, _) = sniff_image_format(raw).ok_or_else(|| {
        MediaError::UnsupportedFormat(
            "expected PNG, JPEG, WebP, or GIF image magic bytes".to_string(),
        )
    })?;

    let decoded = decode_dynamic_image(raw, format)?;
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for pixel in bgra.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(BgraFrame {
        width,
        height,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_solid_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode solid png");
        out.into_inner()
    }

    fn make_noisy_png(width: u32, height: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(width, height);
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        for px in img.pixels_mut() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let r = (state >> 24) as u8;
            let g = (state >> 32) as u8;
            let b = (state >> 40) as u8;
            *px = image::Rgba([r, g, b, 255]);
        }
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("encode noisy png");
        out.into_inner()
    }

    #[test]
    fn prepare_outbound_image_validates_magic_bytes_and_downscales_oversized_images() {
        assert!(matches!(
            prepare_outbound_image(&[], IMAGE_PLAINTEXT_MAX_BYTES),
            Err(MediaError::EmptyInput)
        ));
        assert!(matches!(
            prepare_outbound_image(b"not an image at all", IMAGE_PLAINTEXT_MAX_BYTES),
            Err(MediaError::UnsupportedFormat(_))
        ));

        let small_png = make_solid_png(16, 12, [200, 100, 50, 255]);
        let prepared =
            prepare_outbound_image(&small_png, IMAGE_PLAINTEXT_MAX_BYTES).expect("small png");
        assert_eq!(prepared.content_type, "image/png");
        assert_eq!(prepared.width, 16);
        assert_eq!(prepared.height, 12);
        assert_eq!(prepared.data, small_png);

        let noisy = make_noisy_png(256, 256);
        assert!(noisy.len() > 24_000, "noisy png should exceed 24 KB");
        let shrunk = prepare_outbound_image(&noisy, 16_000).expect("shrink oversized png");
        assert!(
            shrunk.data.len() <= 16_000,
            "shrunk payload {} exceeds 16000",
            shrunk.data.len()
        );
        assert!(shrunk.width > 0 && shrunk.height > 0);
        assert!(sniff_image_mime(&shrunk.data).is_some());
    }

    #[test]
    fn decode_image_to_bgra_swaps_red_and_blue_channels_for_gpui() {
        let png = make_solid_png(4, 4, [220, 40, 15, 255]);
        let frame = decode_image_to_bgra(&png).expect("decode png to bgra");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 4);
        assert_eq!(frame.bgra.len(), 4 * 4 * 4);
        assert_eq!(
            &frame.bgra[0..4],
            &[15, 40, 220, 255],
            "GPUI expects [B, G, R, A] channel order"
        );
        let rgba_img = frame.into_rgba_image().expect("valid image dimensions");
        assert_eq!(rgba_img.dimensions(), (4, 4));
    }
}
