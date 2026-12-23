//! 4-tab Settings modal (`SettingsDialogView` / `SettingsDialog`).
//!
//! Tabs:
//! - **Appearance**: Theme scheme (`System`/`Light`/`Dim`/`True Black`), 7 Catbird accents with
//!   live token swatches, Contrast (`System`/`More`), and Density (`Comfortable`/`Compact`).
//! - **Notifications**: OS notifications toggle, message preview toggle, and opt-in
//!   *"Keep running in system tray"* on Windows/Linux strictly gated on
//!   `cx.try_global::<TrayAvailability>().is_some_and(|t| t.is_available())` and
//!   `should_show_tray_residency_setting`.
//! - **Account**: Active profile, Copy DID, Encrypted Backup link, Sign Out w/ confirmation,
//!   and Delete Account Data w/ confirmation.
//! - **Shortcuts**: OS-accurate keyboard shortcut reference from
//!   `platform::menus::shortcut_cheatsheet`.

use gpui::{
    App, ClipboardItem, Context, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px,
};

use crate::platform::{
    DesktopOs, TrayAvailability, shortcut_cheatsheet, should_show_tray_residency_setting,
    sync_lifecycle_with_preferences,
};
use crate::runtime;
use crate::state::auth::logout_flow;
use crate::state::ui::{ActiveModal, SettingsTab, ToastKind};
use crate::state::{AppStores, reset_account_stores};
use crate::theme::{
    AccentPalette, CatbirdTheme, ContrastMode, DensityMode, ThemeScheme, hex_to_hsla,
};
use crate::views::panels::{
    ConditionalStyleExt, modal_backdrop_color, normalize_did, render_avatar_badge,
    render_switch_control, short_did,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccountConfirm {
    SignOut,
    DeleteAccountData,
}

/// 4-tab native Settings modal.
pub struct SettingsDialogView {
    focus_handle: FocusHandle,
    active_tab: SettingsTab,
    os_override: Option<DesktopOs>,
    account_confirm: Option<AccountConfirm>,
    account_busy: bool,
    account_error: Option<String>,
    copied_did: bool,
    _subscriptions: Vec<Subscription>,
}

/// Plan-interface alias matching Task 10 `SettingsDialog`.
pub type SettingsDialog = SettingsDialogView;

impl Focusable for SettingsDialogView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SettingsDialogView {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stores = AppStores::global(cx).clone();
        let initial_tab = match stores.ui.read(cx).active_modal {
            ActiveModal::Settings(tab) => tab,
            _ => SettingsTab::Appearance,
        };

        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let ui_sub = cx.observe(&stores.ui, |this, ui, cx| {
            if let ActiveModal::Settings(tab) = ui.read(cx).active_modal {
                this.active_tab = tab;
            }
            cx.notify();
        });

        Self {
            focus_handle: cx.focus_handle(),
            active_tab: initial_tab,
            os_override: None,
            account_confirm: None,
            account_busy: false,
            account_error: None,
            copied_did: false,
            _subscriptions: vec![prefs_sub, auth_sub, ui_sub],
        }
    }

    pub fn active_tab(&self) -> SettingsTab {
        self.active_tab
    }

    pub fn set_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.active_tab = tab;
        self.account_confirm = None;
        self.account_error = None;
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            if matches!(ui.active_modal, ActiveModal::Settings(_)) {
                ui.open_modal(ActiveModal::Settings(tab), cx);
            }
        });
        cx.notify();
    }

    /// Overrides the detected OS for deterministic cross-OS unit tests (e.g., testing Linux/Windows
    /// tray residency gating on a macOS test runner).
    pub fn set_os_override_for_test(&mut self, os: Option<DesktopOs>, cx: &mut Context<Self>) {
        self.os_override = os;
        cx.notify();
    }

    fn effective_os(&self, cx: &App) -> DesktopOs {
        self.os_override.unwrap_or_else(|| cx.platform_info().os)
    }

    /// Returns whether the Notifications tab should show *"Keep running in system tray"*.
    pub fn shows_tray_residency_toggle(&self, cx: &App) -> bool {
        let tray_available = cx
            .try_global::<TrayAvailability>()
            .is_some_and(|t| t.is_available());
        should_show_tray_residency_setting(self.effective_os(cx), tray_available)
    }

    pub fn set_scheme(&mut self, scheme: ThemeScheme, cx: &mut Context<Self>) {
        AppStores::global(cx)
            .prefs
            .clone()
            .update(cx, |p, cx| p.set_scheme(scheme, cx));
    }

    pub fn set_accent(&mut self, accent: AccentPalette, cx: &mut Context<Self>) {
        AppStores::global(cx)
            .prefs
            .clone()
            .update(cx, |p, cx| p.set_accent(accent, cx));
    }

    pub fn set_contrast(&mut self, contrast: ContrastMode, cx: &mut Context<Self>) {
        AppStores::global(cx)
            .prefs
            .clone()
            .update(cx, |p, cx| p.set_contrast(contrast, cx));
    }

    pub fn set_density(&mut self, density: DensityMode, cx: &mut Context<Self>) {
        AppStores::global(cx)
            .prefs
            .clone()
            .update(cx, |p, cx| p.set_density(density, cx));
    }

    pub fn toggle_notifications(&mut self, cx: &mut Context<Self>) {
        let prefs_entity = AppStores::global(cx).prefs.clone();
        let next = !prefs_entity.read(cx).preferences().notifications_enabled;
        prefs_entity.update(cx, |p, cx| p.set_notifications_enabled(next, cx));
    }

    pub fn toggle_notification_previews(&mut self, cx: &mut Context<Self>) {
        let prefs_entity = AppStores::global(cx).prefs.clone();
        if !prefs_entity.read(cx).preferences().notifications_enabled {
            return;
        }
        let next = !prefs_entity.read(cx).preferences().notification_previews;
        prefs_entity.update(cx, |p, cx| p.set_notification_previews(next, cx));
    }

    pub fn toggle_keep_in_tray(&mut self, cx: &mut Context<Self>) {
        if !self.shows_tray_residency_toggle(cx) {
            return;
        }
        let prefs_entity = AppStores::global(cx).prefs.clone();
        let next = !prefs_entity.read(cx).preferences().keep_in_tray;
        prefs_entity.update(cx, |p, cx| p.set_keep_in_tray(next, cx));
        let snapshot = prefs_entity.read(cx).preferences().clone();
        sync_lifecycle_with_preferences(cx, &snapshot);
    }

    pub fn open_backup_settings(&mut self, cx: &mut Context<Self>) {
        AppStores::global(cx)
            .ui
            .clone()
            .update(cx, |ui, cx| ui.open_modal(ActiveModal::BackupSettings, cx));
    }

    pub fn request_sign_out(&mut self, cx: &mut Context<Self>) {
        self.account_error = None;
        self.account_confirm = Some(AccountConfirm::SignOut);
        cx.notify();
    }

    pub fn request_delete_account_data(&mut self, cx: &mut Context<Self>) {
        self.account_error = None;
        self.account_confirm = Some(AccountConfirm::DeleteAccountData);
        cx.notify();
    }

    pub fn cancel_account_confirm(&mut self, cx: &mut Context<Self>) {
        if self.account_busy {
            return;
        }
        self.account_confirm = None;
        self.account_error = None;
        cx.notify();
    }

    pub fn confirm_account_action(&mut self, cx: &mut Context<Self>) {
        if self.account_busy {
            return;
        }
        let Some(action) = self.account_confirm else {
            return;
        };
        match action {
            AccountConfirm::SignOut => {
                self.account_confirm = None;
                AppStores::global(cx)
                    .ui
                    .clone()
                    .update(cx, |ui, cx| ui.close_modal(cx));
                logout_flow(cx);
            }
            AccountConfirm::DeleteAccountData => {
                let stores = AppStores::global(cx).clone();
                let did = stores.auth.read(cx).current_did().map(ToOwned::to_owned);
                self.account_busy = true;
                self.account_error = None;
                cx.notify();

                let engine = stores.engine.clone();
                let task = runtime::spawn(cx, async move { engine.delete_account_data(did).await });

                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.account_busy = false;
                        match outcome {
                            Ok(Ok(())) => {
                                view.account_confirm = None;
                                reset_account_stores(cx);
                                AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                    ui.push_toast(
                                        "Encrypted account data deleted.",
                                        ToastKind::Info,
                                        cx,
                                    );
                                });
                            }
                            Ok(Err(err)) => {
                                view.account_error = Some(err);
                            }
                            Err(e) => {
                                view.account_error = Some(format!("Delete failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub fn copy_did(&mut self, cx: &mut Context<Self>) {
        let Some(did) = AppStores::global(cx)
            .auth
            .read(cx)
            .current_did()
            .map(normalize_did)
        else {
            return;
        };
        if did.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(did));
        self.copied_did = true;
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            ui.push_toast("Copied DID to clipboard.", ToastKind::Info, cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.account_busy {
            return;
        }
        AppStores::global(cx)
            .ui
            .clone()
            .update(cx, |ui, cx| ui.close_modal(cx));
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            cx.stop_propagation();
            self.close(cx);
        }
    }

    fn render_appearance_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let prefs = AppStores::global(cx).prefs.read(cx).preferences().clone();
        let active_scheme = ThemeScheme::from_pref_str(&prefs.scheme);
        let active_accent = AccentPalette::from_pref_str(&prefs.accent);
        let active_contrast = ContrastMode::from_pref_str(&prefs.contrast);
        let active_density = DensityMode::from_pref_str(&prefs.density);
        let is_dark = theme.resolved_scheme.is_dark();

        div()
            .flex()
            .flex_col()
            .gap(theme.space_5())
            // Scheme selector
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child("Theme"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .p(theme.space_1())
                            .gap(theme.space_1())
                            .rounded(theme.radius_md())
                            .bg(c.bg_elevated)
                            .border_1()
                            .border_color(c.border_subtle)
                            .children(ThemeScheme::ALL.into_iter().map(|scheme| {
                                let selected = scheme == active_scheme;
                                let label = match scheme {
                                    ThemeScheme::TrueBlack => "True Black",
                                    other => other.label(),
                                };
                                div()
                                    .id(SharedString::from(format!(
                                        "settings-scheme-{}",
                                        scheme.as_pref_str()
                                    )))
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .px(theme.space_2())
                                    .rounded(theme.radius_sm())
                                    .bg(if selected { c.accent } else { c.bg_elevated })
                                    .text_color(if selected {
                                        c.on_accent
                                    } else {
                                        c.text_secondary
                                    })
                                    .text_size(theme.font_size_caption())
                                    .font_weight(if selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        this.set_scheme(scheme, cx);
                                    }))
                                    .child(label)
                            })),
                    ),
            )
            // 7 Catbird Accents with live token swatches
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child("Accent color"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap(theme.space_2())
                            .children(AccentPalette::ALL.into_iter().map(|accent| {
                                let selected = accent == active_accent;
                                let palette = theme.tokens.palette(accent);
                                let swatch_hex = if is_dark {
                                    &palette.accent_dark
                                } else {
                                    &palette.accent_light
                                };
                                let on_swatch_hex = if is_dark {
                                    &palette.on_accent.dark
                                } else {
                                    &palette.on_accent.light
                                };
                                let swatch_bg = hex_to_hsla(swatch_hex).unwrap_or(c.accent);
                                let swatch_fg = hex_to_hsla(on_swatch_hex).unwrap_or(c.on_accent);

                                div()
                                    .id(SharedString::from(format!(
                                        "settings-accent-{}",
                                        accent.as_str()
                                    )))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_2())
                                    .min_h(min_h)
                                    .px(theme.space_3())
                                    .rounded(theme.radius_sm())
                                    .bg(if selected {
                                        c.accent_soft
                                    } else {
                                        c.bg_elevated
                                    })
                                    .border_1()
                                    .border_color(if selected { c.accent } else { c.border_subtle })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                                        this.set_accent(accent, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(theme.tokens.space.s5))
                                            .h(px(theme.tokens.space.s5))
                                            .rounded(theme.radius_pill())
                                            .bg(swatch_bg)
                                            .text_color(swatch_fg)
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::BOLD)
                                            .child(if selected { "✓" } else { "" }),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .font_weight(if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(c.text_primary)
                                            .child(accent.label()),
                                    )
                            })),
                    ),
            )
            // Contrast mode (System / More)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child("Contrast"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .p(theme.space_1())
                            .gap(theme.space_1())
                            .rounded(theme.radius_md())
                            .bg(c.bg_elevated)
                            .border_1()
                            .border_color(c.border_subtle)
                            .children(
                                [
                                    (ContrastMode::System, "System"),
                                    (ContrastMode::More, "More contrast"),
                                ]
                                .into_iter()
                                .map(|(mode, label)| {
                                    let selected = mode == active_contrast;
                                    div()
                                        .id(SharedString::from(format!(
                                            "settings-contrast-{}",
                                            mode.as_str()
                                        )))
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .min_h(min_h)
                                        .rounded(theme.radius_sm())
                                        .bg(if selected { c.accent } else { c.bg_elevated })
                                        .text_color(if selected {
                                            c.on_accent
                                        } else {
                                            c.text_secondary
                                        })
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.set_contrast(mode, cx);
                                        }))
                                        .child(label)
                                }),
                            ),
                    ),
            )
            // Density mode (Comfortable / Compact)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child("Message density"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .p(theme.space_1())
                            .gap(theme.space_1())
                            .rounded(theme.radius_md())
                            .bg(c.bg_elevated)
                            .border_1()
                            .border_color(c.border_subtle)
                            .children(
                                [
                                    (DensityMode::Comfortable, "Comfortable"),
                                    (DensityMode::Compact, "Compact"),
                                ]
                                .into_iter()
                                .map(|(mode, label)| {
                                    let selected = mode == active_density;
                                    div()
                                        .id(SharedString::from(format!(
                                            "settings-density-{}",
                                            mode.as_str()
                                        )))
                                        .flex_1()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .min_h(min_h)
                                        .rounded(theme.radius_sm())
                                        .bg(if selected { c.accent } else { c.bg_elevated })
                                        .text_color(if selected {
                                            c.on_accent
                                        } else {
                                            c.text_secondary
                                        })
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            this.set_density(mode, cx);
                                        }))
                                        .child(label)
                                }),
                            ),
                    ),
            )
    }

    fn render_notifications_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let prefs = AppStores::global(cx).prefs.read(cx).preferences().clone();
        let show_tray_residency = self.shows_tray_residency_toggle(cx);

        let mut stack = div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .min_h(min_h)
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(theme.space_fine())
                            .child(
                                div()
                                    .text_size(theme.font_size_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Enable OS notifications"),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child("Deliver native alerts when messages arrive in unmuted conversations."),
                            ),
                    )
                    .child(
                        render_switch_control(
                            "settings-notif-enabled",
                            prefs.notifications_enabled,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.toggle_notifications(cx);
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .min_h(min_h)
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(theme.space_fine())
                            .child(
                                div()
                                    .text_size(theme.font_size_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if prefs.notifications_enabled {
                                        c.text_primary
                                    } else {
                                        c.text_secondary
                                    })
                                    .child("Show message previews"),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child("Display decrypted message text in notifications. Turn off for private lock screens."),
                            ),
                    )
                    .child(
                        render_switch_control(
                            "settings-notif-previews",
                            prefs.notification_previews,
                            !prefs.notifications_enabled,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.toggle_notification_previews(cx);
                        })),
                    ),
            );

        // Opt-in tray residency toggle: ONLY visible on Windows/Linux when TrayAvailability::Available.
        if show_tray_residency {
            stack = stack.child(
                div()
                    .id("settings-tray-residency-row")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .min_h(min_h)
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(theme.space_fine())
                            .child(
                                div()
                                    .text_size(theme.font_size_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Keep running in system tray"),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child("Minimize to the system tray instead of quitting when you close the window."),
                            ),
                    )
                    .child(
                        render_switch_control(
                            "settings-keep-in-tray",
                            prefs.keep_in_tray,
                            false,
                            &theme,
                        )
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.toggle_keep_in_tray(cx);
                        })),
                    ),
            );
        }

        stack
    }

    fn render_account_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let auth = AppStores::global(cx).auth.read(cx);
        let display_name = auth.display_name();
        let handle = auth
            .user
            .as_ref()
            .map(|u| {
                if u.handle.trim().is_empty() || u.handle.starts_with("did:") {
                    short_did(&u.did)
                } else {
                    format!("@{}", u.handle.trim())
                }
            })
            .unwrap_or_else(|| "Not signed in".to_string());
        let did = auth.current_did().map(normalize_did).unwrap_or_default();

        let mut stack = div()
            .flex()
            .flex_col()
            .gap(theme.space_4())
            // Profile card
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_3())
                    .p(theme.space_4())
                    .rounded(theme.radius_md())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(render_avatar_badge(
                        &display_name,
                        &did,
                        theme.tokens.control.avatar.lg,
                        false,
                        &theme,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(theme.space_fine())
                            .child(
                                div()
                                    .text_size(theme.font_size_title())
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c.text_primary)
                                    .child(display_name),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child(handle),
                            )
                            .when(!did.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.text_secondary)
                                        .child(did.clone()),
                                )
                            }),
                    )
                    .when(!did.is_empty(), |el| {
                        el.child(
                            div()
                                .id("settings-copy-did")
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_h(min_h)
                                .px(theme.space_3())
                                .rounded(theme.radius_sm())
                                .bg(c.bg_container_high)
                                .border_1()
                                .border_color(c.border_subtle)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.copy_did(cx);
                                }))
                                .child(if self.copied_did { "Copied" } else { "Copy DID" }),
                        )
                    }),
            )
            // Encrypted Backup entry
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_3())
                    .p(theme.space_4())
                    .rounded(theme.radius_md())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("Encrypted backup & devices"),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Manage your recovery code, link another device, verify archived history, and revoke old devices."),
                    )
                    .child(
                        div()
                            .id("settings-open-backup")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w_full()
                            .min_h(min_h)
                            .px(theme.space_4())
                            .rounded(theme.radius_sm())
                            .bg(c.accent)
                            .text_color(c.on_accent)
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.open_backup_settings(cx);
                            }))
                            .child("Open Encrypted Backup"),
                    ),
            );

        if let Some(confirm) = self.account_confirm {
            let (title, copy, action_label, danger) = match confirm {
                AccountConfirm::SignOut => (
                    "Sign out of Catbird Chat?",
                    "Your encrypted session on this device will be closed. You can sign back in with Bluesky anytime.",
                    "Sign out",
                    false,
                ),
                AccountConfirm::DeleteAccountData => (
                    "Delete all encrypted account data?",
                    "This permanently erases your encrypted backup, chat keys, and local chats on this device, then signs you out. Your Bluesky account stays intact.",
                    "Delete account data",
                    true,
                ),
            };
            stack = stack.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_3())
                    .p(theme.space_4())
                    .rounded(theme.radius_md())
                    .bg(if danger { c.danger_bg } else { c.bg_elevated })
                    .border_1()
                    .border_color(if danger { c.danger } else { c.border_prominent })
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child(copy),
                    )
                    .when_some(self.account_error.clone(), |el, err| {
                        el.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.danger)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .id("settings-account-confirm-cancel")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .rounded(theme.radius_sm())
                                    .bg(c.bg_surface)
                                    .border_1()
                                    .border_color(c.border_subtle)
                                    .text_size(theme.font_size_caption())
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.cancel_account_confirm(cx);
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("settings-account-confirm-ok")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .rounded(theme.radius_sm())
                                    .bg(if danger { c.danger } else { c.accent })
                                    .text_color(c.on_accent)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.confirm_account_action(cx);
                                    }))
                                    .child(if self.account_busy {
                                        "Working…"
                                    } else {
                                        action_label
                                    }),
                            ),
                    ),
            );
        }

        stack.child(
            div()
                .flex()
                .flex_row()
                .gap(theme.space_2())
                .child(
                    div()
                        .id("settings-sign-out")
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_h(min_h)
                        .px(theme.space_3())
                        .rounded(theme.radius_sm())
                        .bg(c.bg_elevated)
                        .border_1()
                        .border_color(c.border_subtle)
                        .text_size(theme.font_size_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.request_sign_out(cx);
                        }))
                        .child("Sign out"),
                )
                .child(
                    div()
                        .id("settings-delete-account-data")
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_h(min_h)
                        .px(theme.space_3())
                        .rounded(theme.radius_sm())
                        .bg(c.danger_bg)
                        .border_1()
                        .border_color(c.danger)
                        .text_size(theme.font_size_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.danger)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.request_delete_account_data(cx);
                        }))
                        .child("Delete account data"),
                ),
        )
    }

    fn render_shortcuts_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let entries = shortcut_cheatsheet(self.effective_os(cx));

        div()
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .children(entries.into_iter().map(|entry| {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .min_h(min_h)
                    .px(theme.space_3())
                    .rounded(theme.radius_sm())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .text_color(c.text_primary)
                            .child(entry.label),
                    )
                    .child(
                        div()
                            .px(theme.space_2())
                            .py(theme.space_1())
                            .rounded(theme.radius_xs())
                            .bg(c.bg_container_high)
                            .border_1()
                            .border_color(c.border_subtle)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child(entry.shortcut),
                    )
            }))
    }
}

impl Render for SettingsDialogView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();

        let tabs = [
            (SettingsTab::Appearance, "Appearance"),
            (SettingsTab::Notifications, "Notifications"),
            (SettingsTab::Account, "Account"),
            (SettingsTab::Shortcuts, "Shortcuts"),
        ];

        let panel_body: gpui::AnyElement = match self.active_tab {
            SettingsTab::Appearance => self.render_appearance_tab(cx).into_any_element(),
            SettingsTab::Notifications => self.render_notifications_tab(cx).into_any_element(),
            SettingsTab::Account => self.render_account_tab(cx).into_any_element(),
            SettingsTab::Shortcuts => self.render_shortcuts_tab(cx).into_any_element(),
        };

        div()
            .id("settings-dialog-backdrop")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .p(theme.space_6())
            .bg(modal_backdrop_color(&theme))
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .id("settings-dialog-card")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.0))
                    .max_h(px(620.0))
                    .rounded(theme.radius_lg())
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(c.border_prominent)
                    .text_color(c.text_primary)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(theme.space_5())
                            .py(theme.space_4())
                            .border_b_1()
                            .border_color(c.border_subtle)
                            .child(
                                div()
                                    .text_size(theme.font_size_title())
                                    .font_weight(FontWeight::BOLD)
                                    .child("Settings"),
                            )
                            .child(
                                div()
                                    .id("settings-close")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_w(min_h)
                                    .min_h(min_h)
                                    .rounded(theme.radius_sm())
                                    .text_color(c.text_secondary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.close(cx);
                                    }))
                                    .child("×"),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_row()
                            .min_h(px(0.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .w(px(184.0))
                                    .flex_shrink_0()
                                    .p(theme.space_3())
                                    .gap(theme.space_1())
                                    .border_r_1()
                                    .border_color(c.border_subtle)
                                    .children(tabs.into_iter().map(|(tab, label)| {
                                        let active = self.active_tab == tab;
                                        div()
                                            .id(SharedString::from(format!("settings-tab-{label}")))
                                            .flex()
                                            .items_center()
                                            .min_h(min_h)
                                            .px(theme.space_3())
                                            .rounded(theme.radius_sm())
                                            .bg(if active { c.accent_soft } else { c.bg_surface })
                                            .text_color(if active {
                                                c.accent_text
                                            } else {
                                                c.text_secondary
                                            })
                                            .text_size(theme.font_size_body())
                                            .font_weight(if active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                                this.set_tab(tab, cx);
                                            }))
                                            .child(label)
                                    })),
                            )
                            .child(
                                div()
                                    .id("settings-panel-scroll")
                                    .flex_1()
                                    .overflow_y_scroll()
                                    .p(theme.space_5())
                                    .child(panel_body),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{OperatingSystem, TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn settings_switches_theme_notifications_and_hides_tray_toggle_when_unavailable(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.keep(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |auth, cx| {
                auth.set_user(
                    AuthResponse {
                        did: "did:plc:alice0000000000000000001".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: None,
                        granted_scopes: Vec::new(),
                    },
                    cx,
                );
            });
            stores.ui.update(cx, |ui, cx| {
                ui.open_modal(ActiveModal::Settings(SettingsTab::Appearance), cx);
            });
        });

        let (view, cx) = cx.add_window_view(SettingsDialogView::new);

        // 1. Cycle all 7 accents x 3 explicit schemes + contrast & density, asserting CatbirdTheme updates.
        view.update_in(cx, |dialog, _window, cx| {
            for scheme in [ThemeScheme::Light, ThemeScheme::Dim, ThemeScheme::TrueBlack] {
                dialog.set_scheme(scheme, cx);
                for accent in AccentPalette::ALL {
                    dialog.set_accent(accent, cx);
                    let theme = CatbirdTheme::global(cx);
                    assert_eq!(theme.scheme, scheme);
                    assert_eq!(theme.accent, accent);
                }
            }
            dialog.set_contrast(ContrastMode::More, cx);
            assert_eq!(CatbirdTheme::global(cx).contrast, ContrastMode::More);
            dialog.set_density(DensityMode::Compact, cx);
            assert_eq!(CatbirdTheme::global(cx).density, DensityMode::Compact);
        });
        cx.refresh().unwrap();

        // 2. Notifications toggles + TrayAvailability gating (Review Focus #5).
        cx.update(|_window, cx| {
            cx.set_global(TrayAvailability::Unavailable);
        });
        view.update_in(cx, |dialog, _window, cx| {
            dialog.set_tab(SettingsTab::Notifications, cx);

            // Tray unavailable on Linux & Windows => tray residency toggle MUST be hidden and ignored.
            for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
                dialog.set_os_override_for_test(Some(os), cx);
                assert!(!dialog.shows_tray_residency_toggle(cx));
                dialog.toggle_keep_in_tray(cx);
                assert!(
                    !AppStores::global(cx)
                        .prefs
                        .read(cx)
                        .preferences()
                        .keep_in_tray
                );
            }

            // Notifications & preview toggles persist cleanly.
            assert!(
                AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .preferences()
                    .notifications_enabled
            );
            dialog.toggle_notification_previews(cx);
            assert!(
                !AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .preferences()
                    .notification_previews
            );
            dialog.toggle_notifications(cx);
            assert!(
                !AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .preferences()
                    .notifications_enabled
            );
        });
        cx.refresh().unwrap();

        // Tray available on Linux/Windows => visible & toggleable; still hidden on macOS!
        cx.update(|_window, cx| {
            cx.set_global(TrayAvailability::Available);
        });
        view.update_in(cx, |dialog, _window, cx| {
            dialog.set_os_override_for_test(Some(OperatingSystem::Mac), cx);
            assert!(!dialog.shows_tray_residency_toggle(cx));

            dialog.set_os_override_for_test(Some(OperatingSystem::Linux), cx);
            assert!(dialog.shows_tray_residency_toggle(cx));
            dialog.toggle_keep_in_tray(cx);
            assert!(
                AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .preferences()
                    .keep_in_tray
            );

            dialog.set_os_override_for_test(Some(OperatingSystem::Windows), cx);
            assert!(dialog.shows_tray_residency_toggle(cx));
        });
        cx.refresh().unwrap();

        // 3. Shortcuts tab reflects OS-appropriate shortcuts; Account tab opens BackupSettings and gates confirmations.
        view.update_in(cx, |dialog, _window, cx| {
            dialog.set_tab(SettingsTab::Shortcuts, cx);
            dialog.set_os_override_for_test(Some(OperatingSystem::Mac), cx);
            assert!(
                shortcut_cheatsheet(dialog.effective_os(cx))
                    .iter()
                    .any(|e| e.shortcut == "⌘K")
            );
            dialog.set_os_override_for_test(Some(OperatingSystem::Linux), cx);
            assert!(
                shortcut_cheatsheet(dialog.effective_os(cx))
                    .iter()
                    .any(|e| e.shortcut == "Ctrl+K")
            );
        });
        cx.refresh().unwrap();

        view.update_in(cx, |dialog, _window, cx| {
            dialog.set_tab(SettingsTab::Account, cx);
            dialog.request_sign_out(cx);
            assert_eq!(dialog.account_confirm, Some(AccountConfirm::SignOut));
            dialog.cancel_account_confirm(cx);

            dialog.request_delete_account_data(cx);
            assert_eq!(
                dialog.account_confirm,
                Some(AccountConfirm::DeleteAccountData)
            );
            dialog.cancel_account_confirm(cx);

            dialog.open_backup_settings(cx);
            assert_eq!(
                AppStores::global(cx).ui.read(cx).active_modal,
                ActiveModal::BackupSettings
            );
        });
        cx.refresh().unwrap();
    }
}
