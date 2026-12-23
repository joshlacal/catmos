//! Direct `0.2.1` Catbird Brand Tokens deserialization and `CatbirdTheme` GPUI global.
//!
//! Embeds `catmos/src/lib/brand/tokens.json` (`0.2.1`, tracked 1:1 with
//! `docs/brand/tokens/*.pkl`) and synchronizes all 7 accents × 3 schemes ×
//! contrast/density modes onto both [`CatbirdTheme`] and `gpui-kit`'s global
//! [`gpui_kit::component::theme::Theme`].

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use catmos_desktop_core::DesktopPreferences;
use gpui::{
    App, Background, BoxShadow, Global, Hsla, Pixels, Rgba, SharedString, WindowAppearance,
    WindowBackgroundAppearance, linear_color_stop, linear_gradient, point, px,
};
use gpui_kit::component::theme::{Theme as KitTheme, ThemeMode as KitThemeMode};
use serde::Deserialize;

const EMBEDDED_TOKENS_JSON: &str = include_str!("../../../src/lib/brand/tokens.json");

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrandTokens {
    pub version: String,
    pub generated_at: String,
    pub color: ColorTokens,
    pub control: ControlTokens,
    pub material: MaterialTokens,
    pub motion: MotionTokens,
    pub radius: RadiusTokens,
    pub space: SpaceTokens,
    #[serde(rename = "type")]
    pub type_tokens: TypeTokens,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColorTokens {
    pub all: HashMap<String, Palette>,
    pub aurora: Palette,
    pub catbird: Palette,
    pub dusk: Palette,
    pub lavender: Palette,
    pub midnight: Palette,
    pub sunrise: Palette,
    pub twilight: Palette,
    pub border: BorderSchemes,
    pub light: LightScheme,
    pub dim: DarkScheme,
    pub true_black: DarkScheme,
    pub semantic: SemanticColors,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Palette {
    pub accent_dark: String,
    pub accent_light: String,
    pub accent_text: String,
    pub accent_text_dark: String,
    pub gradient_partner: String,
    pub on_accent: OnAccent,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OnAccent {
    pub dark: String,
    pub light: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BorderSchemes {
    pub dim: BorderTokens,
    pub light: BorderTokens,
    pub true_black: BorderTokens,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BorderTokens {
    pub prominent: String,
    pub subtle: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LightScheme {
    pub border: BorderTokens,
    pub canvas: String,
    pub card: String,
    pub elevated: String,
    pub grouped: String,
    pub on_surface: String,
    pub on_surface_variant: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DarkScheme {
    pub background: String,
    pub border: BorderTokens,
    pub on_surface: String,
    pub on_surface_variant: String,
    pub surface: String,
    pub surface_container: String,
    pub surface_container_high: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SemanticColors {
    pub danger: String,
    pub encryption_shield: String,
    pub success: String,
    pub warning: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlTokens {
    pub avatar: AvatarSizes,
    pub height: ControlHeights,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AvatarSizes {
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xxl: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlHeights {
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub min_hit_target: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpaceTokens {
    pub fine: f32,
    pub s1: f32,
    pub s2: f32,
    pub s3: f32,
    pub s4: f32,
    pub s5: f32,
    pub s6: f32,
    pub s8: f32,
    pub s10: f32,
    pub s12: f32,
    pub s16: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RadiusTokens {
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub full: f32,
    pub pill: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypeTokens {
    pub body: TypeRole,
    pub caption: TypeRole,
    pub display: TypeRole,
    pub headline: TypeRole,
    pub primary: FontFamily,
    pub title: TypeRole,
    pub wordmark: TypeRole,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FontFamily {
    pub android: String,
    pub apple: String,
    pub web_stack: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TypeRole {
    pub max_size: f32,
    pub min_size: f32,
    pub tracking_em: f32,
    pub use_display_font: bool,
    pub weight: u16,
    pub width_percent: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MotionTokens {
    pub emphasis: MotionBinding,
    pub enter: MotionBinding,
    pub exit: MotionBinding,
    pub gesture: MotionBinding,
    pub instant: MotionBinding,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MotionBinding {
    pub android_compose: String,
    pub css_duration_ms: u32,
    pub css_timing: String,
    #[serde(default)]
    pub damping_fraction: Option<f32>,
    #[serde(default)]
    pub duration: Option<f32>,
    #[serde(rename = "iosSwiftUI")]
    pub ios_swift_ui: String,
    pub kind: String,
    pub reduce_motion_duration: f32,
    pub reduce_motion_fallback: String,
    #[serde(default)]
    pub response: Option<f32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialTokens {
    pub regular: GlassBinding,
    pub strong: GlassBinding,
    pub subtle: GlassBinding,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GlassBinding {
    pub android_elevation_dp: f32,
    pub android_surface_role: String,
    #[serde(rename = "iosSwiftUIMaterial")]
    pub ios_swift_ui_material: String,
    pub web_backdrop_filter: String,
}

impl BrandTokens {
    /// Parses the embedded `0.2.1` `tokens.json` file.
    pub fn embedded() -> Result<Self, String> {
        serde_json::from_str(EMBEDDED_TOKENS_JSON)
            .map_err(|e| format!("failed to deserialize embedded 0.2.1 tokens.json: {e}"))
    }

    /// Returns a process-wide cached `Arc<BrandTokens>`.
    pub fn shared() -> Arc<Self> {
        static CACHE: OnceLock<Arc<BrandTokens>> = OnceLock::new();
        Arc::clone(CACHE.get_or_init(|| {
            Arc::new(Self::embedded().expect("embedded tokens.json must be valid 0.2.1 JSON"))
        }))
    }

    /// Looks up the named palette for an [`AccentPalette`].
    pub fn palette(&self, accent: AccentPalette) -> &Palette {
        match accent {
            AccentPalette::Catbird => &self.color.catbird,
            AccentPalette::Twilight => &self.color.twilight,
            AccentPalette::Lavender => &self.color.lavender,
            AccentPalette::Sunrise => &self.color.sunrise,
            AccentPalette::Aurora => &self.color.aurora,
            AccentPalette::Dusk => &self.color.dusk,
            AccentPalette::Midnight => &self.color.midnight,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeScheme {
    #[default]
    System,
    Light,
    Dim,
    TrueBlack,
}

impl ThemeScheme {
    pub const ALL: [ThemeScheme; 4] = [
        ThemeScheme::System,
        ThemeScheme::Light,
        ThemeScheme::Dim,
        ThemeScheme::TrueBlack,
    ];

    pub fn from_pref_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dim" => Self::Dim,
            "trueblack" | "true_black" | "true-black" | "black" => Self::TrueBlack,
            _ => Self::System,
        }
    }

    pub const fn as_pref_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dim => "dim",
            Self::TrueBlack => "trueBlack",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dim => "Dim",
            Self::TrueBlack => "Black",
        }
    }

    pub fn resolve(self, appearance: WindowAppearance) -> ResolvedScheme {
        match self {
            Self::Light => ResolvedScheme::Light,
            Self::Dim => ResolvedScheme::Dim,
            Self::TrueBlack => ResolvedScheme::TrueBlack,
            Self::System => match appearance {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ResolvedScheme::Dim,
                WindowAppearance::Light | WindowAppearance::VibrantLight => ResolvedScheme::Light,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedScheme {
    Light,
    Dim,
    TrueBlack,
}

impl ResolvedScheme {
    pub const ALL: [ResolvedScheme; 3] = [
        ResolvedScheme::Light,
        ResolvedScheme::Dim,
        ResolvedScheme::TrueBlack,
    ];

    pub const fn is_dark(self) -> bool {
        !matches!(self, Self::Light)
    }

    pub const fn kit_mode(self) -> KitThemeMode {
        if self.is_dark() {
            KitThemeMode::Dark
        } else {
            KitThemeMode::Light
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccentPalette {
    #[default]
    Catbird,
    Twilight,
    Lavender,
    Sunrise,
    Aurora,
    Dusk,
    Midnight,
}

impl AccentPalette {
    pub const ALL: [AccentPalette; 7] = [
        AccentPalette::Catbird,
        AccentPalette::Twilight,
        AccentPalette::Lavender,
        AccentPalette::Sunrise,
        AccentPalette::Aurora,
        AccentPalette::Dusk,
        AccentPalette::Midnight,
    ];

    pub fn from_pref_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "twilight" => Self::Twilight,
            "lavender" => Self::Lavender,
            "sunrise" => Self::Sunrise,
            "aurora" => Self::Aurora,
            "dusk" => Self::Dusk,
            "midnight" => Self::Midnight,
            _ => Self::Catbird,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Catbird => "catbird",
            Self::Twilight => "twilight",
            Self::Lavender => "lavender",
            Self::Sunrise => "sunrise",
            Self::Aurora => "aurora",
            Self::Dusk => "dusk",
            Self::Midnight => "midnight",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Catbird => "Catbird",
            Self::Twilight => "Twilight",
            Self::Lavender => "Lavender",
            Self::Sunrise => "Sunrise",
            Self::Aurora => "Aurora",
            Self::Dusk => "Dusk",
            Self::Midnight => "Midnight",
        }
    }

    /// Deterministic Catbird-brand palette selection for avatar fallbacks.
    pub fn for_seed(seed: &str) -> Self {
        let hash = seed.bytes().fold(0u32, |acc, b| {
            acc.wrapping_mul(31).wrapping_add(u32::from(b))
        });
        Self::ALL[(hash as usize) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContrastMode {
    #[default]
    System,
    More,
}

impl ContrastMode {
    pub fn from_pref_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "more" | "high" => Self::More,
            _ => Self::System,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::More => "more",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DensityMode {
    #[default]
    Comfortable,
    Compact,
}

impl DensityMode {
    pub fn from_pref_str(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "compact" => Self::Compact,
            _ => Self::Comfortable,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Comfortable => "comfortable",
            Self::Compact => "compact",
        }
    }

    pub const fn scale(self) -> f32 {
        match self {
            Self::Comfortable => 1.0,
            Self::Compact => 0.85,
        }
    }
}

/// Parses `#RRGGBB` or `#RRGGBBAA` into a GPUI [`Hsla`].
pub fn hex_to_hsla(hex: &str) -> Result<Hsla, String> {
    let raw = hex
        .trim()
        .strip_prefix('#')
        .ok_or_else(|| format!("hex color missing `#`: {hex}"))?;
    let (r, g, b, a) = match raw.len() {
        6 => {
            let v = u32::from_str_radix(raw, 16)
                .map_err(|e| format!("invalid hex color `{hex}`: {e}"))?;
            (
                ((v >> 16) & 0xff) as f32 / 255.0,
                ((v >> 8) & 0xff) as f32 / 255.0,
                (v & 0xff) as f32 / 255.0,
                1.0,
            )
        }
        8 => {
            let v = u32::from_str_radix(raw, 16)
                .map_err(|e| format!("invalid hex color `{hex}`: {e}"))?;
            (
                ((v >> 24) & 0xff) as f32 / 255.0,
                ((v >> 16) & 0xff) as f32 / 255.0,
                ((v >> 8) & 0xff) as f32 / 255.0,
                (v & 0xff) as f32 / 255.0,
            )
        }
        _ => return Err(format!("hex color must be 6 or 8 hex digits: {hex}")),
    };
    Ok(Hsla::from(Rgba { r, g, b, a }))
}

fn parse_token_color(hex: &str) -> Hsla {
    hex_to_hsla(hex).unwrap_or_else(|e| panic!("invalid embedded brand token color `{hex}`: {e}"))
}

fn adjust_lightness(mut color: Hsla, delta: f32) -> Hsla {
    color.l = (color.l + delta).clamp(0.0, 1.0);
    color
}

fn with_alpha(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha.clamp(0.0, 1.0);
    color
}

/// Detects whether the user requested Reduced Transparency via env override or OS preference.
pub fn detect_system_reduce_transparency() -> bool {
    if let Ok(val) = std::env::var("CATMOS_REDUCE_TRANSPARENCY") {
        let lower = val.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
        if matches!(lower.as_str(), "0" | "false" | "no" | "off") {
            return false;
        }
    }

    #[cfg(all(target_os = "macos", not(test)))]
    {
        static MACOS_REDUCE_TRANSPARENCY: OnceLock<bool> = OnceLock::new();
        *MACOS_REDUCE_TRANSPARENCY.get_or_init(|| {
            std::process::Command::new("defaults")
                .args(["read", "com.apple.universalaccess", "reduceTransparency"])
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim() == "1")
                .unwrap_or(false)
        })
    }

    #[cfg(not(all(target_os = "macos", not(test))))]
    {
        false
    }
}

/// Returns whether translucent window vibrancy should be enabled on the current OS,
/// honoring High Contrast (`ContrastMode::More`), OS Reduce Transparency, and opaque
/// Linux fallback.
pub const fn compute_vibrancy_enabled(contrast: ContrastMode, reduce_transparency: bool) -> bool {
    let os_supports_vibrancy = cfg!(any(target_os = "macos", target_os = "windows"));
    os_supports_vibrancy && !matches!(contrast, ContrastMode::More) && !reduce_transparency
}

/// Concrete resolved colors for a `(ResolvedScheme, AccentPalette, ContrastMode)` triple.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedPalette {
    pub bg_app: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_container_high: Hsla,
    pub bg_input: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub border_subtle: Hsla,
    pub border_prominent: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    pub accent_soft: Hsla,
    pub accent_text: Hsla,
    pub on_accent: Hsla,
    pub gradient_partner: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub danger_bg: Hsla,
    pub encryption_shield: Hsla,
}

impl ResolvedPalette {
    pub fn resolve(
        tokens: &BrandTokens,
        scheme: ResolvedScheme,
        accent_choice: AccentPalette,
        contrast: ContrastMode,
    ) -> Self {
        let palette = tokens.palette(accent_choice);
        let is_dark = scheme.is_dark();

        let (
            bg_app,
            bg_surface,
            bg_elevated,
            bg_container_high,
            bg_input,
            text_primary,
            mut text_secondary,
            mut border_subtle,
            border_prominent,
        ) = match scheme {
            ResolvedScheme::Light => (
                parse_token_color(&tokens.color.light.canvas),
                parse_token_color(&tokens.color.light.card),
                parse_token_color(&tokens.color.light.elevated),
                parse_token_color(&tokens.color.light.grouped),
                parse_token_color(&tokens.color.light.elevated),
                parse_token_color(&tokens.color.light.on_surface),
                parse_token_color(&tokens.color.light.on_surface_variant),
                parse_token_color(&tokens.color.light.border.subtle),
                parse_token_color(&tokens.color.light.border.prominent),
            ),
            ResolvedScheme::Dim => (
                parse_token_color(&tokens.color.dim.background),
                parse_token_color(&tokens.color.dim.surface),
                parse_token_color(&tokens.color.dim.surface_container),
                parse_token_color(&tokens.color.dim.surface_container_high),
                parse_token_color(&tokens.color.dim.surface_container),
                parse_token_color(&tokens.color.dim.on_surface),
                parse_token_color(&tokens.color.dim.on_surface_variant),
                parse_token_color(&tokens.color.dim.border.subtle),
                parse_token_color(&tokens.color.dim.border.prominent),
            ),
            ResolvedScheme::TrueBlack => (
                parse_token_color(&tokens.color.true_black.background),
                parse_token_color(&tokens.color.true_black.surface),
                parse_token_color(&tokens.color.true_black.surface_container),
                parse_token_color(&tokens.color.true_black.surface_container_high),
                parse_token_color(&tokens.color.true_black.surface_container),
                parse_token_color(&tokens.color.true_black.on_surface),
                parse_token_color(&tokens.color.true_black.on_surface_variant),
                parse_token_color(&tokens.color.true_black.border.subtle),
                parse_token_color(&tokens.color.true_black.border.prominent),
            ),
        };

        if contrast == ContrastMode::More {
            border_subtle = border_prominent;
            text_secondary = if is_dark {
                adjust_lightness(text_secondary, 0.14)
            } else {
                adjust_lightness(text_secondary, -0.14)
            };
        }

        let accent = if is_dark {
            parse_token_color(&palette.accent_dark)
        } else {
            parse_token_color(&palette.accent_light)
        };
        let accent_text = if is_dark {
            parse_token_color(&palette.accent_text_dark)
        } else {
            parse_token_color(&palette.accent_text)
        };
        let on_accent = if is_dark {
            parse_token_color(&palette.on_accent.dark)
        } else {
            parse_token_color(&palette.on_accent.light)
        };
        let gradient_partner = parse_token_color(&palette.gradient_partner);

        let accent_hover = if is_dark {
            adjust_lightness(accent, 0.05)
        } else {
            adjust_lightness(accent, -0.05)
        };
        let accent_active = if is_dark {
            adjust_lightness(accent, 0.10)
        } else {
            adjust_lightness(accent, -0.10)
        };
        let accent_soft = with_alpha(accent, if is_dark { 0.18 } else { 0.12 });

        let success = parse_token_color(&tokens.color.semantic.success);
        let warning = parse_token_color(&tokens.color.semantic.warning);
        let danger = parse_token_color(&tokens.color.semantic.danger);
        let danger_bg = with_alpha(danger, if is_dark { 0.16 } else { 0.10 });
        // The semantic green works as a status dot. The small label and shield
        // need a deeper shade on light surfaces, especially over their own tint.
        let shield = parse_token_color(&tokens.color.semantic.encryption_shield);
        let encryption_shield = if is_dark {
            shield
        } else {
            adjust_lightness(shield, -0.235)
        };

        Self {
            bg_app,
            bg_surface,
            bg_elevated,
            bg_container_high,
            bg_input,
            text_primary,
            text_secondary,
            border_subtle,
            border_prominent,
            accent,
            accent_hover,
            accent_active,
            accent_soft,
            accent_text,
            on_accent,
            gradient_partner,
            success,
            warning,
            danger,
            danger_bg,
            encryption_shield,
        }
    }
}

/// Global Catbird theme state installed on GPUI's [`App`].
#[derive(Debug, Clone)]
pub struct CatbirdTheme {
    pub tokens: Arc<BrandTokens>,
    pub scheme: ThemeScheme,
    pub resolved_scheme: ResolvedScheme,
    pub accent: AccentPalette,
    pub contrast: ContrastMode,
    pub density: DensityMode,
    pub window_appearance: WindowAppearance,
    pub vibrancy_enabled: bool,
    pub colors: ResolvedPalette,
}

impl Global for CatbirdTheme {}

impl CatbirdTheme {
    pub fn build(
        tokens: Arc<BrandTokens>,
        scheme: ThemeScheme,
        accent: AccentPalette,
        contrast: ContrastMode,
        density: DensityMode,
        window_appearance: WindowAppearance,
    ) -> Self {
        let vibrancy_enabled =
            compute_vibrancy_enabled(contrast, detect_system_reduce_transparency());
        Self::build_with_vibrancy(
            tokens,
            scheme,
            accent,
            contrast,
            density,
            window_appearance,
            vibrancy_enabled,
        )
    }

    /// Builds a [`CatbirdTheme`] with an explicit vibrancy flag (useful for tests
    /// and platform fallback verification).
    pub fn build_with_vibrancy(
        tokens: Arc<BrandTokens>,
        scheme: ThemeScheme,
        accent: AccentPalette,
        contrast: ContrastMode,
        density: DensityMode,
        window_appearance: WindowAppearance,
        vibrancy_enabled: bool,
    ) -> Self {
        let resolved_scheme = scheme.resolve(window_appearance);
        let colors = ResolvedPalette::resolve(&tokens, resolved_scheme, accent, contrast);
        let effective_vibrancy = vibrancy_enabled && contrast != ContrastMode::More;
        Self {
            tokens,
            scheme,
            resolved_scheme,
            accent,
            contrast,
            density,
            window_appearance,
            vibrancy_enabled: effective_vibrancy,
            colors,
        }
    }

    /// Initializes the global [`CatbirdTheme`] from saved [`DesktopPreferences`] and
    /// synchronizes `gpui-kit`'s global theme if initialized.
    pub fn init(cx: &mut App, prefs: &DesktopPreferences, appearance: WindowAppearance) {
        let theme = Self::build(
            BrandTokens::shared(),
            ThemeScheme::from_pref_str(&prefs.scheme),
            AccentPalette::from_pref_str(&prefs.accent),
            ContrastMode::from_pref_str(&prefs.contrast),
            DensityMode::from_pref_str(&prefs.density),
            appearance,
        );
        cx.set_global(theme.clone());
        theme.sync_gpui_kit(cx);
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }

    pub fn apply_preferences(
        cx: &mut App,
        prefs: &DesktopPreferences,
        appearance: Option<WindowAppearance>,
    ) {
        let current_appearance = appearance
            .or_else(|| cx.try_global::<Self>().map(|t| t.window_appearance))
            .unwrap_or(WindowAppearance::Light);
        let tokens = cx
            .try_global::<Self>()
            .map(|t| Arc::clone(&t.tokens))
            .unwrap_or_else(BrandTokens::shared);
        let theme = Self::build(
            tokens,
            ThemeScheme::from_pref_str(&prefs.scheme),
            AccentPalette::from_pref_str(&prefs.accent),
            ContrastMode::from_pref_str(&prefs.contrast),
            DensityMode::from_pref_str(&prefs.density),
            current_appearance,
        );
        cx.set_global(theme.clone());
        theme.sync_gpui_kit(cx);
        cx.refresh_windows();
    }

    pub fn set_window_appearance(cx: &mut App, appearance: WindowAppearance) {
        let Some(existing) = cx.try_global::<Self>().cloned() else {
            return;
        };
        if existing.window_appearance == appearance {
            return;
        }
        let next = Self::build_with_vibrancy(
            existing.tokens,
            existing.scheme,
            existing.accent,
            existing.contrast,
            existing.density,
            appearance,
            existing.vibrancy_enabled,
        );
        cx.set_global(next.clone());
        next.sync_gpui_kit(cx);
        cx.refresh_windows();
    }

    pub fn set_scheme(cx: &mut App, scheme: ThemeScheme) {
        if let Some(existing) = cx.try_global::<Self>().cloned() {
            let next = Self::build_with_vibrancy(
                existing.tokens,
                scheme,
                existing.accent,
                existing.contrast,
                existing.density,
                existing.window_appearance,
                existing.vibrancy_enabled,
            );
            cx.set_global(next.clone());
            next.sync_gpui_kit(cx);
            cx.refresh_windows();
        }
    }

    pub fn set_accent(cx: &mut App, accent: AccentPalette) {
        if let Some(existing) = cx.try_global::<Self>().cloned() {
            let next = Self::build_with_vibrancy(
                existing.tokens,
                existing.scheme,
                accent,
                existing.contrast,
                existing.density,
                existing.window_appearance,
                existing.vibrancy_enabled,
            );
            cx.set_global(next.clone());
            next.sync_gpui_kit(cx);
            cx.refresh_windows();
        }
    }

    pub fn set_contrast(cx: &mut App, contrast: ContrastMode) {
        if let Some(existing) = cx.try_global::<Self>().cloned() {
            let next = Self::build(
                existing.tokens,
                existing.scheme,
                existing.accent,
                contrast,
                existing.density,
                existing.window_appearance,
            );
            cx.set_global(next.clone());
            next.sync_gpui_kit(cx);
            cx.refresh_windows();
        }
    }

    pub fn set_density(cx: &mut App, density: DensityMode) {
        if let Some(existing) = cx.try_global::<Self>().cloned() {
            let next = Self::build_with_vibrancy(
                existing.tokens,
                existing.scheme,
                existing.accent,
                existing.contrast,
                density,
                existing.window_appearance,
                existing.vibrancy_enabled,
            );
            cx.set_global(next.clone());
            next.sync_gpui_kit(cx);
            cx.refresh_windows();
        }
    }

    pub fn set_vibrancy_enabled(cx: &mut App, enabled: bool) {
        if let Some(existing) = cx.try_global::<Self>().cloned() {
            let next = Self::build_with_vibrancy(
                existing.tokens,
                existing.scheme,
                existing.accent,
                existing.contrast,
                existing.density,
                existing.window_appearance,
                enabled,
            );
            cx.set_global(next.clone());
            next.sync_gpui_kit(cx);
            cx.refresh_windows();
        }
    }

    /// Resolves the GPUI [`WindowBackgroundAppearance`] appropriate for the current
    /// OS and vibrancy policy (`Blurred` on macOS, `MicaBackdrop` on Windows, `Opaque`
    /// on Linux or when Reduce Transparency / High Contrast is active).
    pub fn preferred_window_background(&self) -> WindowBackgroundAppearance {
        if !self.vibrancy_enabled {
            return WindowBackgroundAppearance::Opaque;
        }
        #[cfg(target_os = "macos")]
        {
            WindowBackgroundAppearance::Blurred
        }
        #[cfg(target_os = "windows")]
        {
            WindowBackgroundAppearance::MicaBackdrop
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            WindowBackgroundAppearance::Opaque
        }
    }

    /// Airy translucent sidebar backdrop letting native vibrancy breathe through,
    /// falling back to opaque `bg_surface` on Linux or Reduce Transparency.
    pub fn sidebar_glass_bg(&self) -> Hsla {
        let base = self.colors.bg_surface;
        if !self.vibrancy_enabled {
            return base;
        }
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(base, 0.72),
            ResolvedScheme::Dim => with_alpha(base, 0.74),
            ResolvedScheme::TrueBlack => with_alpha(base, 0.84),
        }
    }

    /// Clean, calm chat canvas backdrop (near-opaque when vibrancy is active to keep
    /// message legibility razor-sharp, opaque when vibrancy is disabled).
    pub fn chat_canvas_bg(&self) -> Hsla {
        let base = self.colors.bg_app;
        if !self.vibrancy_enabled {
            return base;
        }
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(base, 0.96),
            ResolvedScheme::Dim => with_alpha(base, 0.94),
            ResolvedScheme::TrueBlack => with_alpha(base, 0.98),
        }
    }

    /// Frosted translucent surface for unified chat headers and top bars.
    pub fn glass_header_bg(&self) -> Hsla {
        let base = match self.resolved_scheme {
            ResolvedScheme::Light => self.colors.bg_elevated,
            ResolvedScheme::Dim | ResolvedScheme::TrueBlack => self.colors.bg_surface,
        };
        if !self.vibrancy_enabled {
            return base;
        }
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(base, 0.80),
            ResolvedScheme::Dim => with_alpha(base, 0.80),
            ResolvedScheme::TrueBlack => with_alpha(base, 0.88),
        }
    }

    /// Floating capsule surface for composer pills, search fields, date pills, and segmented controls.
    pub fn floating_pill_bg(&self) -> Hsla {
        let base = self.colors.bg_elevated;
        if !self.vibrancy_enabled {
            return base;
        }
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(base, 0.88),
            ResolvedScheme::Dim => with_alpha(base, 0.84),
            ResolvedScheme::TrueBlack => with_alpha(base, 0.90),
        }
    }

    /// Frosted card surface for Auth and Welcome cards sitting directly over the
    /// blurred OS window backdrop.
    pub fn frosted_card_bg(&self) -> Hsla {
        let base = match self.resolved_scheme {
            ResolvedScheme::Light => self.colors.bg_elevated,
            ResolvedScheme::Dim | ResolvedScheme::TrueBlack => self.colors.bg_surface,
        };
        if !self.vibrancy_enabled {
            return base;
        }
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(base, 0.84),
            ResolvedScheme::Dim => with_alpha(base, 0.82),
            ResolvedScheme::TrueBlack => with_alpha(base, 0.88),
        }
    }

    /// Elevated opaque sheet surface for modal overlays (`Settings`, `CommandPalette`,
    /// `Backup`, `NewConversation`) that float above in-app chat content where per-layer
    /// backdrop blur is not applied, preventing unblurred text bleed-through.
    pub fn modal_surface_bg(&self) -> Hsla {
        match self.resolved_scheme {
            ResolvedScheme::Light => self.colors.bg_elevated,
            ResolvedScheme::Dim | ResolvedScheme::TrueBlack => self.colors.bg_surface,
        }
    }

    /// Soft neutral fill for incoming chat message bubbles.
    pub fn bubble_incoming_bg(&self) -> Hsla {
        match self.resolved_scheme {
            ResolvedScheme::Light => self.colors.bg_surface,
            ResolvedScheme::Dim | ResolvedScheme::TrueBlack => self.colors.bg_container_high,
        }
    }

    /// The light accent text token is the palette's stronger shade. Use it
    /// behind white text, including in Dim where the default blue is too pale.
    /// Keep the gradient subtle so the timestamp stays readable at either end.
    pub fn bubble_outgoing_gradient_stops(&self) -> (Hsla, Hsla) {
        if self.colors.on_accent.l > 0.5 {
            let strong = parse_token_color(&self.tokens.palette(self.accent).accent_text);
            (strong, adjust_lightness(strong, -0.035))
        } else {
            let accent = self.colors.accent;
            (accent, adjust_lightness(accent, 0.035))
        }
    }

    /// Dark incoming bubbles use the highest surface, one step brighter
    /// than the canvas for which the brand's link token was designed.
    pub fn incoming_link_color(&self) -> Hsla {
        if self.resolved_scheme.is_dark() {
            adjust_lightness(self.colors.accent_text, 0.05)
        } else {
            self.colors.accent_text
        }
    }

    /// Compact, aligned sidebar, conversation and inspector toolbars.
    pub fn chat_bar_height(&self) -> Pixels {
        self.min_hit_target().max(px(48.0))
    }

    /// Sender labels sit on the canvas, independently of the bubble fill.
    pub fn sender_label_color(&self, seed: &str) -> Hsla {
        let palette = self.tokens.palette(AccentPalette::for_seed(seed));
        if self.contrast == ContrastMode::More {
            self.colors.text_primary
        } else if self.resolved_scheme.is_dark() {
            adjust_lightness(parse_token_color(&palette.accent_text_dark), 0.065)
        } else {
            adjust_lightness(parse_token_color(&palette.accent_text), -0.035)
        }
    }

    /// Near-solid outgoing bubble fill with a small shift in lightness.
    pub fn bubble_outgoing_gradient(&self) -> Background {
        let (start, end) = self.bubble_outgoing_gradient_stops();
        linear_gradient(
            135.0,
            linear_color_stop(start, 0.0),
            linear_color_stop(end, 1.0),
        )
    }

    /// Whisper-thin translucent divider hairline (or `border_prominent` under High Contrast).
    pub fn hairline_subtle(&self) -> Hsla {
        if self.contrast == ContrastMode::More {
            return self.colors.border_prominent;
        }
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(self.colors.text_primary, 0.08),
            ResolvedScheme::Dim => with_alpha(self.colors.text_primary, 0.09),
            ResolvedScheme::TrueBlack => with_alpha(self.colors.text_primary, 0.12),
        }
    }

    /// Subtle interactive hover fill for sidebar rows, buttons, and menu items.
    pub fn hover_surface(&self) -> Hsla {
        match self.resolved_scheme {
            ResolvedScheme::Light => with_alpha(self.colors.text_primary, 0.05),
            ResolvedScheme::Dim => with_alpha(self.colors.text_primary, 0.07),
            ResolvedScheme::TrueBlack => with_alpha(self.colors.text_primary, 0.09),
        }
    }

    /// Accent-tinted glass fill for active sidebar rows and selected chips.
    pub fn active_row_glass(&self) -> Hsla {
        let alpha = match (self.resolved_scheme, self.vibrancy_enabled) {
            (ResolvedScheme::Light, true) => 0.14,
            (ResolvedScheme::Light, false) => 0.16,
            (ResolvedScheme::Dim, true) => 0.22,
            (ResolvedScheme::Dim, false) => 0.24,
            (ResolvedScheme::TrueBlack, true) => 0.24,
            (ResolvedScheme::TrueBlack, false) => 0.26,
        };
        with_alpha(self.colors.accent, alpha)
    }

    fn shadow_ink(&self) -> Hsla {
        parse_token_color(&self.tokens.color.true_black.background)
    }

    /// Layered soft drop shadow for modal dialogs and frosted Auth/Welcome cards.
    pub fn modal_shadow(&self) -> Vec<BoxShadow> {
        let ink = self.shadow_ink();
        let (ambient_a, contact_a) = if self.resolved_scheme.is_dark() {
            (0.42, 0.26)
        } else {
            (0.10, 0.05)
        };
        vec![
            BoxShadow {
                color: with_alpha(ink, ambient_a),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(36.0),
                spread_radius: px(-4.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(ink, contact_a),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Lighter shadow for floating composer pills, segmented controls, popovers, and toasts.
    pub fn floating_shadow(&self) -> Vec<BoxShadow> {
        let ink = self.shadow_ink();
        let (ambient_a, contact_a) = if self.resolved_scheme.is_dark() {
            (0.32, 0.20)
        } else {
            (0.08, 0.04)
        };
        vec![
            BoxShadow {
                color: with_alpha(ink, ambient_a),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(16.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(ink, contact_a),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Soft ambient accent halo + crisp lift for the hero Catbird brand mark.
    pub fn brand_glow_shadow(&self) -> Vec<BoxShadow> {
        let ink = self.shadow_ink();
        let (glow_a, lift_a) = if self.resolved_scheme.is_dark() {
            (0.34, 0.32)
        } else {
            (0.24, 0.10)
        };
        vec![
            BoxShadow {
                color: with_alpha(self.colors.accent, glow_a),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(28.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: with_alpha(ink, lift_a),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(8.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Projects Catbird's `0.2.1` tokens onto `gpui-kit`'s global [`KitTheme`].
    ///
    /// Note: `KitTheme::change` reloads its base config when `ThemeMode` flips,
    /// so we switch `mode` first and apply Catbird colors in a subsequent
    /// `KitTheme::update` call so our brand colors are never overwritten.
    pub fn sync_gpui_kit(&self, cx: &mut App) {
        if !cx.has_global::<KitTheme>() {
            return;
        }
        let target_mode = self.resolved_scheme.kit_mode();
        if KitTheme::global(cx).mode != target_mode {
            KitTheme::change(target_mode, None, cx);
        }
        let c = self.colors;
        let radius_md = px(self.tokens.radius.md);
        let radius_lg = px(self.tokens.radius.lg);
        let body_size = self.font_size_body();

        KitTheme::update(cx, |theme| {
            theme.radius = radius_md;
            theme.radius_lg = radius_lg;
            theme.font_size = body_size;

            theme.colors.background = c.bg_app;
            theme.colors.foreground = c.text_primary;
            theme.colors.border = c.border_subtle;
            theme.colors.input = c.border_prominent;
            theme.colors.ring = c.accent;
            theme.colors.caret = c.accent;
            theme.colors.selection = c.accent_soft;

            theme.colors.primary = c.accent;
            theme.colors.primary_hover = c.accent_hover;
            theme.colors.primary_active = c.accent_active;
            theme.colors.primary_foreground = c.on_accent;

            theme.colors.secondary = c.bg_container_high;
            theme.colors.secondary_hover = c.bg_elevated;
            theme.colors.secondary_active = c.bg_surface;
            theme.colors.secondary_foreground = c.text_primary;

            theme.colors.accent = c.accent_soft;
            theme.colors.accent_foreground = c.text_primary;
            theme.colors.muted = c.bg_surface;
            theme.colors.muted_foreground = c.text_secondary;

            theme.colors.popover = c.bg_elevated;
            theme.colors.popover_foreground = c.text_primary;

            theme.colors.sidebar = c.bg_surface;
            theme.colors.sidebar_foreground = c.text_primary;
            theme.colors.sidebar_border = c.border_subtle;
            theme.colors.sidebar_accent = c.accent_soft;
            theme.colors.sidebar_accent_foreground = c.text_primary;
            theme.colors.sidebar_primary = c.accent;
            theme.colors.sidebar_primary_foreground = c.on_accent;

            theme.colors.link = c.accent_text;
            theme.colors.link_hover = c.accent_hover;
            theme.colors.link_active = c.accent_active;

            theme.colors.danger = c.danger;
            theme.colors.danger_foreground = parse_token_color("#FFFFFF");
            theme.colors.success = c.success;
            theme.colors.success_foreground = parse_token_color("#FFFFFF");
            theme.colors.warning = c.warning;
            theme.colors.warning_foreground = parse_token_color("#0B0D12");

            theme.colors.button_primary = c.accent;
            theme.colors.button_primary_hover = c.accent_hover;
            theme.colors.button_primary_active = c.accent_active;
            theme.colors.button_primary_foreground = c.on_accent;

            theme.colors.button_secondary = c.bg_container_high;
            theme.colors.button_secondary_hover = c.bg_elevated;
            theme.colors.button_secondary_active = c.bg_surface;
            theme.colors.button_secondary_foreground = c.text_primary;

            theme.colors.button_danger = c.danger;
            theme.colors.button_danger_foreground = parse_token_color("#FFFFFF");
        });
    }

    /// Density-scaled spacing helper (always preserves a 1px minimum).
    pub fn space(&self, raw: f32) -> Pixels {
        px((raw * self.density.scale()).round().max(1.0))
    }

    pub fn space_fine(&self) -> Pixels {
        px(self.tokens.space.fine)
    }

    pub fn space_1(&self) -> Pixels {
        self.space(self.tokens.space.s1)
    }

    pub fn space_2(&self) -> Pixels {
        self.space(self.tokens.space.s2)
    }

    pub fn space_3(&self) -> Pixels {
        self.space(self.tokens.space.s3)
    }

    pub fn space_4(&self) -> Pixels {
        self.space(self.tokens.space.s4)
    }

    pub fn space_5(&self) -> Pixels {
        self.space(self.tokens.space.s5)
    }

    pub fn space_6(&self) -> Pixels {
        self.space(self.tokens.space.s6)
    }

    pub fn radius_xs(&self) -> Pixels {
        px(self.tokens.radius.xs)
    }

    pub fn radius_sm(&self) -> Pixels {
        px(self.tokens.radius.sm)
    }

    pub fn radius_md(&self) -> Pixels {
        px(self.tokens.radius.md)
    }

    pub fn radius_lg(&self) -> Pixels {
        px(self.tokens.radius.lg)
    }

    pub fn radius_xl(&self) -> Pixels {
        px(self.tokens.radius.xl)
    }

    pub fn radius_pill(&self) -> Pixels {
        px(self.tokens.radius.pill)
    }

    /// Interactive hit-target floor (`44 px` from `tokens.control.height.minHitTarget`).
    pub fn min_hit_target(&self) -> Pixels {
        px(self.tokens.control.height.min_hit_target)
    }

    pub fn font_size_caption(&self) -> Pixels {
        px(self.tokens.type_tokens.caption.max_size)
    }

    pub fn font_size_body(&self) -> Pixels {
        px(self.tokens.type_tokens.body.min_size)
    }

    pub fn font_size_title(&self) -> Pixels {
        px(self.tokens.type_tokens.title.max_size)
    }

    pub fn font_size_headline(&self) -> Pixels {
        px(self.tokens.type_tokens.headline.max_size)
    }

    pub fn font_size_display(&self) -> Pixels {
        px(self.tokens.type_tokens.display.min_size)
    }

    pub fn primary_font_family(&self) -> SharedString {
        #[cfg(target_os = "macos")]
        {
            SharedString::from(self.tokens.type_tokens.primary.apple.clone())
        }
        #[cfg(not(target_os = "macos"))]
        {
            SharedString::from(".SystemUIFont")
        }
    }

    /// Resolves a deterministic avatar fill + high-contrast foreground color from `seed`.
    pub fn avatar_colors(&self, seed: &str) -> (Hsla, Hsla) {
        let choice = AccentPalette::for_seed(seed);
        let palette = self.tokens.palette(choice);
        if self.resolved_scheme.is_dark() {
            (
                parse_token_color(&palette.accent_dark),
                parse_token_color(&palette.on_accent.dark),
            )
        } else {
            (
                parse_token_color(&palette.accent_light),
                parse_token_color(&palette.on_accent.light),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn tokens_json_0_2_1_deserializes_all_7_palettes_3_schemes_and_acronyms() {
        let t = BrandTokens::embedded().expect("tokens.json must parse");
        assert_eq!(t.version, "0.2.1");
        assert_eq!(t.radius.xs, 4.0);
        assert_eq!(t.radius.sm, 8.0);
        assert_eq!(t.radius.md, 12.0);
        assert_eq!(t.radius.lg, 16.0);
        assert_eq!(t.radius.xl, 24.0);
        assert_eq!(t.radius.pill, 9999.0);
        assert_eq!(t.space.fine, 2.0);
        assert_eq!(t.space.s16, 64.0);
        assert_eq!(t.control.height.min_hit_target, 44.0);
        assert_eq!(t.color.all.len(), 7);
        assert_eq!(t.color.aurora.on_accent.light, "#0B0D12");
        assert_eq!(t.color.catbird.on_accent.dark, "#FFFFFF");
        assert!(!t.color.light.canvas.is_empty());
        assert!(!t.color.light.card.is_empty());
        assert!(!t.color.light.elevated.is_empty());
        assert!(!t.color.light.grouped.is_empty());
        assert_eq!(t.color.true_black.background, "#000000");
        assert!(t.motion.enter.duration.is_none() && t.motion.enter.response.is_some());
        assert!(t.motion.instant.duration.is_some() && t.motion.instant.response.is_none());
        assert!(!t.motion.instant.ios_swift_ui.is_empty());
        assert!(!t.material.regular.ios_swift_ui_material.is_empty());
    }

    #[test]
    fn resolved_palette_covers_all_7_accents_by_3_schemes_and_contrast_modes() {
        let tokens = BrandTokens::shared();
        for scheme in ResolvedScheme::ALL {
            for accent in AccentPalette::ALL {
                let standard =
                    ResolvedPalette::resolve(&tokens, scheme, accent, ContrastMode::System);
                let more = ResolvedPalette::resolve(&tokens, scheme, accent, ContrastMode::More);
                assert_ne!(standard.bg_app, standard.text_primary);
                assert_ne!(standard.accent, standard.on_accent);
                assert_eq!(more.border_subtle, more.border_prominent);
            }
        }
    }

    #[gpui::test]
    async fn catbird_theme_syncs_gpui_kit_theme_across_schemes_and_accents(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            let prefs = DesktopPreferences::default();
            CatbirdTheme::init(cx, &prefs, WindowAppearance::Light);

            assert_eq!(
                CatbirdTheme::global(cx).resolved_scheme,
                ResolvedScheme::Light
            );
            assert_eq!(KitTheme::global(cx).mode, KitThemeMode::Light);
            assert_eq!(
                KitTheme::global(cx).colors.primary,
                CatbirdTheme::global(cx).colors.accent
            );

            CatbirdTheme::set_scheme(cx, ThemeScheme::TrueBlack);
            CatbirdTheme::set_accent(cx, AccentPalette::Aurora);
            assert_eq!(
                CatbirdTheme::global(cx).resolved_scheme,
                ResolvedScheme::TrueBlack
            );
            assert_eq!(KitTheme::global(cx).mode, KitThemeMode::Dark);
            assert_eq!(
                KitTheme::global(cx).colors.background,
                hex_to_hsla("#000000").unwrap()
            );
            assert_eq!(
                KitTheme::global(cx).colors.primary,
                hex_to_hsla("#6FD0CE").unwrap()
            );
            assert_eq!(
                KitTheme::global(cx).colors.primary_foreground,
                hex_to_hsla("#0B0D12").unwrap()
            );

            CatbirdTheme::set_scheme(cx, ThemeScheme::Dim);
            CatbirdTheme::set_density(cx, DensityMode::Compact);
            assert_eq!(
                CatbirdTheme::global(cx).resolved_scheme,
                ResolvedScheme::Dim
            );
            assert_eq!(CatbirdTheme::global(cx).min_hit_target(), px(44.0));
        });
    }

    fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
        fn luminance(color: Hsla) -> f32 {
            let to_linear = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            let rgb = color.to_rgb();
            0.2126 * to_linear(rgb.r) + 0.7152 * to_linear(rgb.g) + 0.0722 * to_linear(rgb.b)
        }
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn vibrancy_material_and_gradient_tokens_valid_across_all_palettes_and_schemes() {
        let tokens = BrandTokens::shared();
        let scheme_pairs = [
            (ThemeScheme::Light, WindowAppearance::Light),
            (ThemeScheme::Dim, WindowAppearance::Dark),
            (ThemeScheme::TrueBlack, WindowAppearance::Dark),
        ];

        for (scheme, appearance) in scheme_pairs {
            for accent in AccentPalette::ALL {
                let vibrant = CatbirdTheme::build_with_vibrancy(
                    Arc::clone(&tokens),
                    scheme,
                    accent,
                    ContrastMode::System,
                    DensityMode::Comfortable,
                    appearance,
                    true,
                );
                assert!(vibrant.vibrancy_enabled);
                assert!(vibrant.sidebar_glass_bg().a > 0.0 && vibrant.sidebar_glass_bg().a < 1.0);
                assert!(vibrant.chat_canvas_bg().a > 0.9 && vibrant.chat_canvas_bg().a < 1.0);
                assert!(vibrant.glass_header_bg().a > 0.0 && vibrant.glass_header_bg().a < 1.0);
                assert!(vibrant.floating_pill_bg().a > 0.0 && vibrant.floating_pill_bg().a < 1.0);
                assert!(vibrant.frosted_card_bg().a > 0.0 && vibrant.frosted_card_bg().a < 1.0);
                assert_eq!(vibrant.modal_surface_bg().a, 1.0);
                assert_eq!(vibrant.bubble_incoming_bg().a, 1.0);
                let incoming = vibrant.bubble_incoming_bg();
                for foreground in [vibrant.incoming_link_color(), vibrant.colors.text_secondary] {
                    assert!(
                        contrast_ratio(incoming, foreground) >= 4.5,
                        "incoming text {scheme:?}/{accent:?}"
                    );
                }
                let shield = vibrant.colors.encryption_shield;
                let badge = vibrant.colors.bg_surface.blend(with_alpha(shield, 0.15));
                let ratio = contrast_ratio(shield, badge);
                assert!(ratio >= 4.5, "encryption label {scheme:?} contrast {ratio}");
                assert!(vibrant.hairline_subtle().a > 0.0 && vibrant.hairline_subtle().a < 0.2);
                assert!(vibrant.hover_surface().a > 0.0 && vibrant.hover_surface().a < 0.15);
                assert!(vibrant.active_row_glass().a > 0.0 && vibrant.active_row_glass().a < 0.3);

                let grad = vibrant.bubble_outgoing_gradient();
                let (grad_start, grad_end) = vibrant.bubble_outgoing_gradient_stops();
                assert!(
                    grad.as_solid().is_none(),
                    "outgoing bubble gradient must be a linear gradient for {scheme:?}/{accent:?}"
                );
                assert_ne!(
                    grad_start, grad_end,
                    "gradient stops must stay distinct for {scheme:?}/{accent:?}"
                );
                assert_eq!(grad_start.a, 1.0);
                assert_eq!(grad_end.a, 1.0);
                for stop in [grad_start, grad_end] {
                    let ratio = contrast_ratio(stop, vibrant.colors.on_accent);
                    assert!(
                        ratio >= 4.5,
                        "outgoing chat text {scheme:?}/{accent:?} contrast {ratio}"
                    );
                }

                assert!(!vibrant.modal_shadow().is_empty());
                assert!(!vibrant.floating_shadow().is_empty());
                assert!(!vibrant.brand_glow_shadow().is_empty());

                // Opaque fallback (Linux or Reduce Transparency)
                let opaque = CatbirdTheme::build_with_vibrancy(
                    Arc::clone(&tokens),
                    scheme,
                    accent,
                    ContrastMode::System,
                    DensityMode::Comfortable,
                    appearance,
                    false,
                );
                assert!(!opaque.vibrancy_enabled);
                assert_eq!(
                    opaque.preferred_window_background(),
                    WindowBackgroundAppearance::Opaque
                );
                assert_eq!(opaque.sidebar_glass_bg().a, 1.0);
                assert_eq!(opaque.chat_canvas_bg().a, 1.0);
                assert_eq!(opaque.glass_header_bg().a, 1.0);
                assert_eq!(opaque.floating_pill_bg().a, 1.0);
                assert_eq!(opaque.frosted_card_bg().a, 1.0);

                // High Contrast forces vibrancy off and promotes hairline to prominent border
                let more_contrast = CatbirdTheme::build_with_vibrancy(
                    Arc::clone(&tokens),
                    scheme,
                    accent,
                    ContrastMode::More,
                    DensityMode::Comfortable,
                    appearance,
                    true,
                );
                assert!(!more_contrast.vibrancy_enabled);
                assert_eq!(
                    more_contrast.hairline_subtle(),
                    more_contrast.colors.border_prominent
                );
            }
        }

        // Policy helper disables vibrancy on Reduce Transparency or High Contrast.
        assert!(!compute_vibrancy_enabled(ContrastMode::More, false));
        assert!(!compute_vibrancy_enabled(ContrastMode::System, true));
    }
}
