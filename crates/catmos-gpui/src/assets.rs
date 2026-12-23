//! Embedded Catmos SVG iconography, Catbird brand artwork, and GPUI [`AssetSource`].
//!
//! All SVGs (`assets/icons/svg/*.svg`) and brand WebP assets (`assets/brand/*.webp`)
//! are embedded directly in the binary via `include_bytes!`, so release bundles work
//! offline on macOS, Linux, and Windows with zero filesystem asset lookups. Unknown
//! paths fall back to [`gpui_kit::assets::Assets`] so `gpui-kit` controls keep their
//! bundled icons.

use std::borrow::Cow;
use std::collections::HashSet;

use gpui::{
    AssetSource, Div, Hsla, ObjectFit, ParentElement, Result, SharedString, Styled, StyledImage,
    Svg, div, img, px, svg,
};

use crate::theme::CatbirdTheme;

/// Embedded 256×256 transparent Catbird bird mark (`static/brand/bird-256.webp`).
pub const BRAND_BIRD_256_PATH: &str = "brand/bird-256.webp";

/// Embedded 512×512 Retina transparent Catbird bird mark (`static/brand/bird-512.webp`).
pub const BRAND_BIRD_512_PATH: &str = "brand/bird-512.webp";

const BRAND_BIRD_256_BYTES: &[u8] = include_bytes!("../assets/brand/bird-256.webp");
const BRAND_BIRD_512_BYTES: &[u8] = include_bytes!("../assets/brand/bird-512.webp");

macro_rules! define_catmos_icons {
    ($( $variant:ident => $file:literal ),+ $(,)?) => {
        /// Complete embedded SVG icon catalog shared across Auth, Welcome, Chat, and Panels.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum CatmosIcon {
            $( $variant, )+
        }

        impl CatmosIcon {
            /// Every icon variant in the embedded catalog.
            pub const ALL: &'static [CatmosIcon] = &[
                $( Self::$variant, )+
            ];

            /// Asset path resolved by [`CatmosAssets`].
            pub const fn path(self) -> &'static str {
                match self {
                    $( Self::$variant => concat!("icons/svg/", $file), )+
                }
            }

            /// Embedded SVG source bytes for this icon.
            pub const fn bytes(self) -> &'static [u8] {
                match self {
                    $( Self::$variant => include_bytes!(concat!("../assets/icons/svg/", $file)), )+
                }
            }
        }

        fn lookup_embedded_icon(path: &str) -> Option<&'static [u8]> {
            match path {
                $( concat!("icons/svg/", $file) => Some(include_bytes!(concat!("../assets/icons/svg/", $file))), )+
                _ => None,
            }
        }

        const ALL_EMBEDDED_PATHS: &[&str] = &[
            BRAND_BIRD_256_PATH,
            BRAND_BIRD_512_PATH,
            $( concat!("icons/svg/", $file), )+
        ];
    };
}

define_catmos_icons! {
    Catbird => "catbird-mark.svg",
    ShieldCheck => "shield-check.svg",
    Shield => "shield.svg",
    ShieldAlert => "shield-alert.svg",
    Lock => "lock.svg",
    Search => "search.svg",
    SquarePen => "square-pen.svg",
    Plus => "plus.svg",
    Settings => "settings.svg",
    PanelLeft => "panel-left.svg",
    PanelRight => "panel-right.svg",
    Pin => "pin.svg",
    Bell => "bell.svg",
    BellOff => "bell-off.svg",
    Image => "image.svg",
    Paperclip => "paperclip.svg",
    Mic => "mic.svg",
    Square => "square.svg",
    Send => "send.svg",
    ArrowUp => "arrow-up.svg",
    ArrowRight => "arrow-right.svg",
    Smile => "smile.svg",
    Reply => "reply.svg",
    Copy => "copy.svg",
    Check => "check.svg",
    CheckCheck => "check-check.svg",
    Play => "play.svg",
    Pause => "pause.svg",
    X => "x.svg",
    MoreHorizontal => "more-horizontal.svg",
    MoreVertical => "more-vertical.svg",
    ExternalLink => "external-link.svg",
    Download => "download.svg",
    Trash => "trash.svg",
    LogOut => "log-out.svg",
    User => "user.svg",
    Users => "users.svg",
    UserPlus => "user-plus.svg",
    Palette => "palette.svg",
    Keyboard => "keyboard.svg",
    Command => "command.svg",
    Sun => "sun.svg",
    Moon => "moon.svg",
    Sparkles => "sparkles.svg",
    Monitor => "monitor.svg",
    Contrast => "contrast.svg",
    Edit => "edit.svg",
    RefreshCw => "refresh-cw.svg",
    ChevronLeft => "chevron-left.svg",
    ChevronRight => "chevron-right.svg",
    ChevronDown => "chevron-down.svg",
    ArrowDown => "arrow-down.svg",
    Flag => "flag.svg",
    Ban => "ban.svg",
    WifiOff => "wifi-off.svg",
    AlertTriangle => "alert-triangle.svg",
    Info => "info.svg",
    Key => "key.svg",
    Smartphone => "smartphone.svg",
}

/// Self-contained GPUI [`AssetSource`] serving Catmos SVGs, brand artwork, and
/// `gpui-kit` fallback component icons.
#[derive(Debug, Clone, Copy, Default)]
pub struct CatmosAssets;

impl CatmosAssets {
    fn load_embedded(path: &str) -> Option<&'static [u8]> {
        match path {
            BRAND_BIRD_256_PATH => Some(BRAND_BIRD_256_BYTES),
            BRAND_BIRD_512_PATH => Some(BRAND_BIRD_512_BYTES),
            other => lookup_embedded_icon(other),
        }
    }
}

impl AssetSource for CatmosAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.is_empty() {
            return Ok(None);
        }
        if let Some(bytes) = Self::load_embedded(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        match gpui_kit::assets::Assets.load(path) {
            Ok(Some(bytes)) => Ok(Some(bytes)),
            Ok(None) | Err(_) => Ok(None),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &embedded in ALL_EMBEDDED_PATHS {
            if embedded.starts_with(path) && seen.insert(embedded.to_string()) {
                out.push(SharedString::from(embedded));
            }
        }
        if let Ok(kit_paths) = gpui_kit::assets::Assets.list(path) {
            for kit_path in kit_paths {
                if seen.insert(kit_path.to_string()) {
                    out.push(kit_path);
                }
            }
        }
        Ok(out)
    }
}

/// Renders a crisp embedded SVG [`CatmosIcon`] tinted to `color` at `size` logical pixels.
pub fn catmos_icon(icon: CatmosIcon, size: f32, color: Hsla) -> Svg {
    svg()
        .path(icon.path())
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// Renders the real Catbird bird mark (`bird-256.webp` / `bird-512.webp`), optionally
/// framed inside the `#dcebff → #b9d6ff` squircle tile from `BrandMark.svelte`.
pub fn catbird_brand_mark(size: f32, tile: bool) -> Div {
    let bird_path = if size > 64.0 {
        BRAND_BIRD_512_PATH
    } else {
        BRAND_BIRD_256_PATH
    };

    let bird_img = img(bird_path).size_full().object_fit(ObjectFit::Contain);

    if tile {
        let radius = (size * 0.24).round();
        let inset = (size * 0.10).round().max(2.0);
        div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(px(size))
            .h(px(size))
            .p(px(inset))
            .rounded(px(radius))
            .bg(CatbirdTheme::brand_tile_gradient())
            .child(bird_img)
    } else {
        div()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .w(px(size))
            .h(px(size))
            .child(bird_img)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_catmos_icon_resolves_valid_embedded_svg_bytes() {
        let mut unique_paths = HashSet::new();
        assert!(CatmosIcon::ALL.len() >= 55);

        for &icon in CatmosIcon::ALL {
            let path = icon.path();
            assert!(
                unique_paths.insert(path),
                "duplicate icon asset path: {path}"
            );

            let loaded = CatmosAssets
                .load(path)
                .expect("AssetSource::load should not error")
                .unwrap_or_else(|| panic!("missing embedded SVG for {icon:?} at {path}"));
            assert!(!loaded.is_empty(), "empty SVG for {icon:?}");

            let text = std::str::from_utf8(&loaded)
                .unwrap_or_else(|e| panic!("non-UTF-8 SVG for {icon:?}: {e}"));
            let trimmed = text.trim();
            assert!(
                trimmed.starts_with("<svg"),
                "SVG for {icon:?} must start with `<svg`, got: {}",
                &trimmed[..trimmed.len().min(32)]
            );
            assert!(
                trimmed.ends_with("</svg>"),
                "SVG for {icon:?} must end with `</svg>`"
            );
            assert!(
                trimmed.contains("viewBox="),
                "SVG for {icon:?} must define a viewBox"
            );
            assert_eq!(loaded.as_ref(), icon.bytes());
        }

        let listed = CatmosAssets.list("icons/svg/").expect("list svg icons");
        assert_eq!(listed.len(), CatmosIcon::ALL.len());
    }

    #[test]
    fn catbird_brand_mark_assets_load_and_decode_cleanly() {
        for (path, expected_dim) in [(BRAND_BIRD_256_PATH, 256), (BRAND_BIRD_512_PATH, 512)] {
            let bytes = CatmosAssets
                .load(path)
                .expect("AssetSource::load brand asset")
                .unwrap_or_else(|| panic!("missing embedded brand asset at {path}"));
            assert!(!bytes.is_empty(), "empty brand asset at {path}");

            let format = image::guess_format(&bytes).expect("detect brand image format");
            assert_eq!(format, image::ImageFormat::WebP);

            let decoded = image::load_from_memory(&bytes).expect("decode brand WebP");
            assert_eq!(decoded.width(), expected_dim);
            assert_eq!(decoded.height(), expected_dim);
        }

        let brand_list = CatmosAssets.list("brand/").expect("list brand assets");
        assert_eq!(brand_list.len(), 2);
        assert!(CatmosAssets.load("does/not/exist.svg").unwrap().is_none());
        assert!(CatmosAssets.load("").unwrap().is_none());
    }
}
