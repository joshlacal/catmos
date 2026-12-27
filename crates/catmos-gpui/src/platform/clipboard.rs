//! Cross-OS clipboard text and PNG image copy/paste helpers.
//!
//! GPUI 0.3 supports clipboard image *reads* on all 3 desktop OSes and clipboard image *writes*
//! on macOS & Windows, while Linux Wayland/X11 clipboard backends only write text in GPUI 0.3.
//! On Linux, [`copy_image_bytes`] therefore writes RGBA image data via `arboard = "3.7.0"`
//! (`wayland-data-control`).

use std::io::Cursor;
use std::path::PathBuf;

use gpui::{App, ClipboardEntry, ClipboardItem, ClipboardReadError, ImageFormat, Task};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Image payload read from the OS clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardImagePayload {
    pub format: ImageFormat,
    pub bytes: Vec<u8>,
}

/// Copies plain UTF-8 text to the OS clipboard via GPUI.
pub fn copy_text(cx: &App, text: impl Into<String>) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
}

/// Reads plain UTF-8 text from the OS clipboard via GPUI.
pub fn read_text(cx: &App) -> Option<String> {
    cx.read_from_clipboard().and_then(|item| item.text())
}

fn validate_png_bytes(png_bytes: &[u8]) -> Result<(), String> {
    if png_bytes.len() < PNG_MAGIC.len() || &png_bytes[..PNG_MAGIC.len()] != PNG_MAGIC {
        return Err("clipboard image payload is not valid PNG bytes".to_string());
    }
    Ok(())
}

/// Decodes PNG bytes into `(width, height, rgba8)` for Linux `arboard::ImageData` writes.
pub fn decode_png_to_rgba(png_bytes: &[u8]) -> Result<(usize, usize, Vec<u8>), String> {
    validate_png_bytes(png_bytes)?;
    let decoded = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
        .map_err(|e| format!("decode PNG image for clipboard: {e}"))?;
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err("clipboard PNG image has zero dimensions".to_string());
    }
    Ok((width as usize, height as usize, rgba.into_raw()))
}

/// Process-scoped Linux `arboard` handle so X11's selection-serving background thread stays alive
/// after [`copy_image_bytes`] returns (dropping the last `arboard::Clipboard` tears down the X11
/// selection owner, causing copied PNGs to vanish immediately on X11 without a clipboard manager).
#[cfg(target_os = "linux")]
static LINUX_CLIPBOARD: std::sync::Mutex<Option<arboard::Clipboard>> = std::sync::Mutex::new(None);

/// Runs `op` against a lazily initialized cached handle, clearing and re-initializing the handle
/// once if `op` fails (e.g., after a broken X11/Wayland display connection).
#[cfg(any(target_os = "linux", test))]
fn with_cached_handle_retry<H, T, E>(
    slot: &mut Option<H>,
    mut init: impl FnMut() -> Result<H, E>,
    mut op: impl FnMut(&mut H) -> Result<T, E>,
) -> Result<T, E> {
    if slot.is_none() {
        *slot = Some(init()?);
    }
    let handle = slot.as_mut().expect("handle initialized above");
    match op(handle) {
        Ok(val) => Ok(val),
        Err(_) => {
            *slot = None;
            let mut fresh = init()?;
            let result = op(&mut fresh);
            if result.is_ok() {
                *slot = Some(fresh);
            }
            result
        }
    }
}

/// Writes PNG bytes directly to the Linux clipboard using `arboard = "3.7.0"` (`wayland-data-control`)
/// while retaining the process-scoped clipboard handle so X11 selection serving remains active.
#[cfg(target_os = "linux")]
pub fn copy_image_bytes_arboard(png_bytes: &[u8]) -> Result<(), String> {
    let (width, height, rgba) = decode_png_to_rgba(png_bytes)?;
    let mut guard = LINUX_CLIPBOARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    with_cached_handle_retry(
        &mut guard,
        || arboard::Clipboard::new().map_err(|e| format!("open Linux clipboard via arboard: {e}")),
        |clipboard| {
            clipboard
                .set_image(arboard::ImageData {
                    width,
                    height,
                    bytes: std::borrow::Cow::Borrowed(&rgba),
                })
                .map_err(|e| format!("write PNG image to Linux clipboard via arboard: {e}"))
        },
    )
}

/// Copies PNG-encoded image bytes to the OS clipboard.
///
/// - **macOS & Windows:** writes `ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png_bytes))`.
/// - **Linux:** decodes PNG → RGBA8 and writes through `arboard::Clipboard` (`wayland-data-control`)
///   whenever a Wayland/X11 display is active (falling back to GPUI's in-memory clipboard only
///   under headless test contexts with no display server).
pub fn copy_image_bytes(cx: &App, png_bytes: Vec<u8>) -> Result<(), String> {
    validate_png_bytes(&png_bytes)?;

    #[cfg(all(target_os = "linux", not(test)))]
    {
        let _ = cx;
        copy_image_bytes_arboard(&png_bytes)
    }

    #[cfg(not(all(target_os = "linux", not(test))))]
    {
        let img = gpui::Image::from_bytes(ImageFormat::Png, png_bytes);
        cx.write_to_clipboard(ClipboardItem::new_image(&img));
        Ok(())
    }
}

fn extract_image_from_item(item: &ClipboardItem) -> Option<ClipboardImagePayload> {
    item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::Image(img) => Some(ClipboardImagePayload {
            format: img.format,
            bytes: img.bytes.clone(),
        }),
        _ => None,
    })
}

/// Reads the first image entry from the OS clipboard (works across macOS, Linux, and Windows).
pub fn read_image(cx: &App) -> Option<ClipboardImagePayload> {
    let item = cx.read_from_clipboard()?;
    extract_image_from_item(&item)
}

/// Reads the first image entry from the OS clipboard and normalizes it to PNG bytes.
pub fn read_image_as_png(cx: &App) -> Result<Option<Vec<u8>>, String> {
    cx.read_from_clipboard()
        .map_or(Ok(None), |item| image_as_png(&item))
}

pub(crate) fn image_as_png(item: &ClipboardItem) -> Result<Option<Vec<u8>>, String> {
    let Some(payload) = extract_image_from_item(item) else {
        return Ok(None);
    };
    if payload.format == ImageFormat::Png {
        validate_png_bytes(&payload.bytes)?;
        return Ok(Some(payload.bytes));
    }

    let decoded = image::load_from_memory(&payload.bytes)
        .map_err(|e| format!("decode clipboard {:?} image: {e}", payload.format))?;
    let mut out = Cursor::new(Vec::new());
    decoded
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("re-encode clipboard image as PNG: {e}"))?;
    Ok(Some(out.into_inner()))
}

/// Asynchronously reads the first image entry from the OS clipboard via GPUI.
pub fn read_image_async(
    cx: &App,
) -> Task<Result<Option<ClipboardImagePayload>, ClipboardReadError>> {
    let read_task = cx.read_from_clipboard_async();
    cx.background_executor().spawn(async move {
        let maybe_item = read_task.await?;
        Ok(maybe_item.as_ref().and_then(extract_image_from_item))
    })
}

/// Reads any copied filesystem paths from the OS clipboard.
pub fn read_external_paths(cx: &App) -> Vec<PathBuf> {
    let Some(item) = cx.read_from_clipboard() else {
        return Vec::new();
    };
    external_paths(&item).cloned().collect()
}

pub(crate) fn external_paths(item: &ClipboardItem) -> impl Iterator<Item = &PathBuf> {
    item.entries().iter().flat_map(|entry| match entry {
        ClipboardEntry::ExternalPaths(paths) => paths.paths(),
        _ => &[],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ClipboardItem, ExternalPaths, Image, TestAppContext};
    use image::{ImageBuffer, Rgba};
    use std::io::Cursor;

    fn sample_png_bytes() -> Vec<u8> {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_fn(4, 4, |x, y| Rgba([x as u8 * 40, y as u8 * 50, 200, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)
            .expect("encode sample png");
        buf.into_inner()
    }

    fn sample_jpeg_bytes() -> Vec<u8> {
        let img =
            image::RgbImage::from_fn(4, 4, |x, y| image::Rgb([x as u8 * 50, y as u8 * 50, 128]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Jpeg)
            .expect("encode sample jpeg");
        buf.into_inner()
    }

    #[gpui::test]
    async fn clipboard_text_and_png_image_roundtrip(cx: &mut TestAppContext) {
        cx.update(|cx| {
            copy_text(cx, "hello catmos");
            assert_eq!(read_text(cx).as_deref(), Some("hello catmos"));
        });

        let png = sample_png_bytes();
        cx.update(|cx| {
            assert!(copy_image_bytes(cx, Vec::new()).is_err());
            assert!(copy_image_bytes(cx, b"not-a-valid-png".to_vec()).is_err());

            copy_image_bytes(cx, png.clone()).expect("copy valid png");
            let read_back = read_image(cx).expect("image present in clipboard");
            assert_eq!(read_back.format, ImageFormat::Png);
            assert_eq!(read_back.bytes, png);

            let normalized = read_image_as_png(cx).expect("read png").expect("some png");
            assert_eq!(normalized, png);
        });

        let async_read = cx
            .update(|cx| read_image_async(cx))
            .await
            .expect("async clipboard read")
            .expect("async image payload");
        assert_eq!(async_read.format, ImageFormat::Png);
        assert_eq!(async_read.bytes, png);

        cx.update(|cx| {
            let paths = ExternalPaths(smallvec::smallvec![PathBuf::from("/tmp/catmos.png")]);
            cx.write_to_clipboard(ClipboardItem::from(ClipboardEntry::ExternalPaths(paths)));
            assert_eq!(
                read_external_paths(cx),
                vec![PathBuf::from("/tmp/catmos.png")]
            );
        });
    }

    #[gpui::test]
    async fn clipboard_transcodes_non_png_image_to_png(cx: &mut TestAppContext) {
        let jpeg = sample_jpeg_bytes();
        cx.update(|cx| {
            let img = Image::from_bytes(ImageFormat::Jpeg, jpeg);
            cx.write_to_clipboard(ClipboardItem::new_image(&img));

            let png = read_image_as_png(cx)
                .expect("transcode jpeg to png")
                .expect("some png");
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            let (w, h, rgba) = decode_png_to_rgba(&png).expect("decode transcoded png");
            assert_eq!((w, h), (4, 4));
            assert_eq!(rgba.len(), 4 * 4 * 4);
        });
    }

    #[test]
    fn decode_png_to_rgba_validates_pixels_for_linux_arboard() {
        let png = sample_png_bytes();
        let (w, h, rgba) = decode_png_to_rgba(&png).expect("decode valid png");
        assert_eq!((w, h), (4, 4));
        assert_eq!(rgba.len(), 64);
        // Pixel (1, 2) => [40, 100, 200, 255]
        let offset = (2 * 4 + 1) * 4;
        assert_eq!(&rgba[offset..offset + 4], &[40, 100, 200, 255]);

        assert!(decode_png_to_rgba(&[]).is_err());
        assert!(decode_png_to_rgba(b"corrupt").is_err());
    }

    #[test]
    fn cached_linux_clipboard_handle_persists_and_retries_once_on_failure() {
        let mut slot: Option<usize> = None;
        let mut init_calls = 0usize;

        // First call initializes and retains handle #1.
        let r1 = with_cached_handle_retry(
            &mut slot,
            || {
                init_calls += 1;
                Ok::<usize, &'static str>(init_calls)
            },
            |h| Ok(*h),
        );
        assert_eq!(r1, Ok(1));
        assert_eq!(slot, Some(1));
        assert_eq!(init_calls, 1);

        // Second call reuses the retained handle without re-initializing.
        let r2 = with_cached_handle_retry(
            &mut slot,
            || {
                init_calls += 1;
                Ok::<usize, &'static str>(init_calls)
            },
            |h| Ok(*h),
        );
        assert_eq!(r2, Ok(1));
        assert_eq!(init_calls, 1);

        // Simulated broken connection fails on stale handle #1, reconnects once as #2, and keeps #2.
        let r3 = with_cached_handle_retry(
            &mut slot,
            || {
                init_calls += 1;
                Ok::<usize, &'static str>(init_calls)
            },
            |h| if *h == 1 { Err("disconnected") } else { Ok(*h) },
        );
        assert_eq!(r3, Ok(2));
        assert_eq!(slot, Some(2));
        assert_eq!(init_calls, 2);

        // Persistent error clears the slot after a single retry so no broken handle lingers.
        let r4 = with_cached_handle_retry(
            &mut slot,
            || {
                init_calls += 1;
                Ok::<usize, &'static str>(init_calls)
            },
            |_h| Err::<usize, &'static str>("still broken"),
        );
        assert_eq!(r4, Err("still broken"));
        assert_eq!(slot, None);
        assert_eq!(init_calls, 3);
    }
}
