//! Inspector, admin controls, dialogs, command palette, settings, and encrypted backup views (Task 10).

pub mod backup;
pub mod command_palette;
pub mod inspector;
pub mod new_conversation;
pub mod settings;

pub use backup as backup_settings;
pub use backup::BackupSettingsView;
pub use command_palette::{
    CommandPaletteAction, CommandPaletteItem, CommandPaletteModal, CommandPaletteView,
    OnSelectMessage,
};
pub use inspector::{ConversationInspectorView, MemberList};
pub use new_conversation::{CreationMode, NewConversationDialog};
pub use settings::{SettingsDialog, SettingsDialogView};

use catbird_mls::client::normalize_account_did;
use gpui::{
    FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div, px,
};

use crate::theme::CatbirdTheme;

/// Normalizes an account DID, stripping any `#device` fragment.
pub(crate) fn normalize_did(raw: &str) -> String {
    let bare = raw.split('#').next().unwrap_or("").trim();
    if bare.is_empty() {
        return String::new();
    }
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_ascii_lowercase())
}

/// Returns whether two DIDs (with or without `#device` fragments) refer to the same account.
pub(crate) fn is_same_account_did(left: &str, right: &str) -> bool {
    let a = normalize_did(left);
    let b = normalize_did(right);
    !a.is_empty() && a == b
}

/// Abbreviates a long DID for compact labels.
pub(crate) fn short_did(raw: &str) -> String {
    let clean = normalize_did(raw);
    if clean.len() <= 24 {
        return clean;
    }
    format!("{}…{}", &clean[..14], &clean[clean.len() - 6..])
}

/// Computes 1–2 uppercase initials from a display name or handle for avatar fallbacks.
pub(crate) fn avatar_initials(name: &str) -> String {
    let trimmed = name.trim().trim_start_matches('@');
    if trimmed.is_empty() {
        return "?".to_string();
    }
    let words: Vec<&str> = trimmed
        .split(|c: char| c.is_whitespace() || c == '.' || c == '-' || c == '_')
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 2 {
        let mut out = String::new();
        if let Some(c) = words[0].chars().next() {
            out.extend(c.to_uppercase());
        }
        if let Some(c) = words[1].chars().next() {
            out.extend(c.to_uppercase());
        }
        if !out.is_empty() {
            return out;
        }
    }
    trimmed
        .chars()
        .take(2)
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// Derives a translucent modal scrim strictly from `CatbirdTheme` tokens (no hardcoded colors).
pub(crate) fn modal_backdrop_color(theme: &CatbirdTheme) -> Hsla {
    let mut scrim = theme.colors.bg_app;
    scrim.a = if theme.resolved_scheme.is_dark() {
        0.72
    } else {
        0.52
    };
    scrim
}

/// Renders a themed circular or squircle avatar badge sized from `theme.tokens.control.avatar`.
pub(crate) fn render_avatar_badge(
    label: &str,
    seed: &str,
    size_px: f32,
    is_group: bool,
    theme: &CatbirdTheme,
) -> impl IntoElement {
    let (bg, fg) = theme.avatar_colors(seed);
    let radius = if is_group {
        theme.radius_md()
    } else {
        theme.radius_pill()
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(size_px))
        .h(px(size_px))
        .rounded(radius)
        .bg(bg)
        .text_color(fg)
        .text_size(if size_px >= theme.tokens.control.avatar.lg {
            theme.font_size_title()
        } else {
            theme.font_size_caption()
        })
        .font_weight(FontWeight::BOLD)
        .child(avatar_initials(label))
}

/// Renders an accessible switch pill honoring the 44px hit-target floor and `CatbirdTheme` tokens.
pub(crate) fn render_switch_control(
    id: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    theme: &CatbirdTheme,
) -> gpui::Stateful<gpui::Div> {
    let c = theme.colors;
    let track_bg = if disabled {
        c.bg_container_high
    } else if checked {
        c.accent
    } else {
        c.border_prominent
    };
    let thumb_color = if checked && !disabled {
        c.on_accent
    } else {
        c.bg_elevated
    };

    div()
        .id(id.into())
        .flex()
        .items_center()
        .justify_center()
        .min_w(theme.min_hit_target())
        .min_h(theme.min_hit_target())
        .flex_shrink_0()
        .cursor_pointer()
        .child(
            div()
                .flex()
                .items_center()
                .w(px(theme.tokens.control.height.lg))
                .h(px(theme.tokens.space.s6))
                .p(theme.space_fine())
                .rounded(theme.radius_pill())
                .bg(track_bg)
                .border_1()
                .border_color(if checked && !disabled {
                    c.accent
                } else {
                    c.border_subtle
                })
                .when(checked, |el| el.justify_end())
                .when(!checked, |el| el.justify_start())
                .child(
                    div()
                        .w(px(theme.tokens.space.s5))
                        .h(px(theme.tokens.space.s5))
                        .rounded(theme.radius_pill())
                        .bg(thumb_color),
                ),
        )
}

pub(crate) trait ConditionalStyleExt: Sized {
    fn when(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond { f(self) } else { self }
    }

    fn when_some<T>(self, opt: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match opt {
            Some(v) => f(self, v),
            None => self,
        }
    }
}

impl<E> ConditionalStyleExt for E {}
