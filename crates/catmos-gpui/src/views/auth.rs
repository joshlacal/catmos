//! Native GPUI sign-in screen (`AuthScreen`) matching `AuthScreen.svelte`.
//!
//! Supports Bluesky handle, `did:plc`/`did:web`, and `https://` PDS URLs,
//! browser OAuth launch with waiting + Cancel state, actionable error banners
//! with session restore retry, session restore spinner, and live theme scheme
//! switching using `0.2.1` [`CatbirdTheme`] tokens.

use gpui::{
    AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};

use crate::state::AppStores;
use crate::state::auth::{
    cancel_login_flow, start_login_flow, try_restore_session_flow, validate_login_identifier,
};
use crate::theme::{CatbirdTheme, ThemeScheme};

pub struct AuthScreen {
    identifier_input: Entity<InputState>,
    validation_error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl AuthScreen {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let identifier_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("alice.bsky.social"));

        let stores = AppStores::global(cx).clone();
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let input_sub = cx.subscribe_in(
            &identifier_input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if this.validation_error.take().is_some() {
                        cx.notify();
                    }
                    let auth = AppStores::global(cx).auth.clone();
                    auth.update(cx, |a, cx| a.clear_error(cx));
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_login(window, cx);
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );

        Self {
            identifier_input,
            validation_error: None,
            _subscriptions: vec![auth_sub, prefs_sub, input_sub],
        }
    }

    pub fn set_identifier_for_test(
        &mut self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.identifier_input.update(cx, |state, cx| {
            state.set_value(value, window, cx);
        });
    }

    pub fn validation_error(&self) -> Option<&str> {
        self.validation_error.as_deref()
    }

    pub fn submit_login(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if AppStores::global(cx).auth.read(cx).loading {
            return;
        }
        let raw = self.identifier_input.read(cx).value().to_string();
        match validate_login_identifier(&raw) {
            Ok(valid) => {
                self.validation_error = None;
                start_login_flow(valid, cx);
                cx.notify();
            }
            Err(err) => {
                self.validation_error = Some(err);
                cx.notify();
            }
        }
    }

    fn cancel_waiting(&mut self, cx: &mut Context<Self>) {
        self.validation_error = None;
        cancel_login_flow(cx);
        cx.notify();
    }

    fn retry_restore(&mut self, cx: &mut Context<Self>) {
        if AppStores::global(cx).auth.read(cx).loading {
            return;
        }
        self.validation_error = None;
        try_restore_session_flow(cx);
        cx.notify();
    }

    fn select_scheme(&mut self, scheme: ThemeScheme, cx: &mut Context<Self>) {
        let prefs = AppStores::global(cx).prefs.clone();
        prefs.update(cx, |p, cx| p.set_scheme(scheme, cx));
    }

    fn render_theme_switcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx);
        let c = theme.colors;
        let current_scheme =
            ThemeScheme::from_pref_str(&AppStores::global(cx).prefs.read(cx).preferences().scheme);
        let min_h = theme.min_hit_target();

        div()
            .flex()
            .flex_row()
            .w_full()
            .p(theme.space_1())
            .gap(theme.space_1())
            .bg(c.bg_surface)
            .border_1()
            .border_color(c.border_subtle)
            .rounded(theme.radius_md())
            .children(ThemeScheme::ALL.into_iter().map(|scheme| {
                let selected = scheme == current_scheme;
                let id = SharedString::from(format!("auth-scheme-{}", scheme.as_pref_str()));
                div()
                    .id(id)
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_h(min_h)
                    .px(theme.space_2())
                    .rounded(theme.radius_sm())
                    .cursor_pointer()
                    .bg(if selected { c.accent } else { c.bg_surface })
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
                    .on_click(cx.listener(move |this, _ev, _window, cx| {
                        this.select_scheme(scheme, cx);
                    }))
                    .child(scheme.label())
            }))
    }
}

impl Render for AuthScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let auth = AppStores::global(cx).auth.read(cx);
        let loading = auth.loading;
        let restoring = auth.restoring;
        let waiting = auth.waiting_for_oauth;
        let auth_error = auth.error.clone();
        let validation_error = self.validation_error.clone();
        let min_h = theme.min_hit_target();

        let body: gpui::AnyElement = if restoring {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(theme.space_4())
                .py(theme.space_6())
                .child(
                    div()
                        .text_size(theme.font_size_title())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child("Restoring your session…"),
                )
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child("Checking saved Bluesky credentials in your OS keyring."),
                )
                .into_any_element()
        } else if waiting {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(theme.space_4())
                .py(theme.space_3())
                .child(
                    div()
                        .px(theme.space_3())
                        .py(theme.space_1())
                        .rounded(theme.radius_pill())
                        .bg(c.accent_soft)
                        .text_color(c.accent_text)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Waiting for browser sign-in…"),
                )
                .child(
                    div()
                        .text_size(theme.font_size_body())
                        .text_color(c.text_primary)
                        .child("Finish signing in using the browser window that opened."),
                )
                .child(
                    div()
                        .id("auth-cancel-oauth")
                        .flex()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .min_h(min_h)
                        .px(theme.space_4())
                        .rounded(theme.radius_sm())
                        .bg(c.bg_container_high)
                        .border_1()
                        .border_color(c.border_subtle)
                        .text_color(c.text_primary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.cancel_waiting(cx);
                        }))
                        .child("Cancel"),
                )
                .into_any_element()
        } else {
            let mut form = div().flex().flex_col().gap(theme.space_4()).w_full().child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_1())
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("Your Bluesky handle, DID, or PDS"),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child(
                                "For example, alice.bsky.social, did:plc:…, or https://pds.example",
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_h(min_h)
                            .child(Input::new(&self.identifier_input).h(min_h)),
                    )
                    .when_some(validation_error, |el, err| {
                        el.child(
                            div()
                                .pt(theme.space_1())
                                .text_size(theme.font_size_caption())
                                .text_color(c.danger)
                                .child(err),
                        )
                    }),
            );

            if let Some(err) = auth_error {
                form = form.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.space_3())
                        .p(theme.space_3())
                        .rounded(theme.radius_sm())
                        .bg(c.danger_bg)
                        .border_1()
                        .border_color(c.danger)
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.danger)
                                .child(err),
                        )
                        .child(
                            div()
                                .id("auth-retry-restore")
                                .flex()
                                .items_center()
                                .justify_center()
                                .w_full()
                                .min_h(min_h)
                                .px(theme.space_3())
                                .rounded(theme.radius_sm())
                                .bg(c.bg_elevated)
                                .border_1()
                                .border_color(c.border_subtle)
                                .text_color(c.text_primary)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.retry_restore(cx);
                                }))
                                .child("Try restoring previous session"),
                        ),
                );
            }

            form = form.child(
                div()
                    .id("auth-submit")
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
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.submit_login(window, cx);
                    }))
                    .child(if loading {
                        "Signing in…"
                    } else {
                        "Continue with Bluesky"
                    }),
            );

            form.into_any_element()
        };

        div()
            .id("auth-workspace")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .overflow_y_scroll()
            .p(theme.space_6())
            .bg(c.bg_app)
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(432.0))
                    .gap(theme.space_5())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme.space_5())
                            .p(theme.space_6())
                            .bg(c.bg_surface)
                            .border_1()
                            .border_color(c.border_subtle)
                            .rounded(theme.radius_lg())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(theme.space_2())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(theme.tokens.control.avatar.xl))
                                            .h(px(theme.tokens.control.avatar.xl))
                                            .rounded(theme.radius_lg())
                                            .bg(c.accent)
                                            .text_color(c.on_accent)
                                            .text_size(theme.font_size_headline())
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .child("C"),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_title())
                                            .font_weight(FontWeight::EXTRA_BOLD)
                                            .text_color(c.text_primary)
                                            .child("Catbird Chat"),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_headline())
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c.text_primary)
                                            .child("Private messages for the people you follow"),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_body())
                                            .text_color(c.text_secondary)
                                            .child("End-to-end encrypted chat that runs on your Bluesky account. No phone number. No new contact list."),
                                    ),
                            )
                            .child(body),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .justify_center()
                            .gap(theme.space_4())
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("End-to-end encrypted")
                            .child("•")
                            .child("Backups in your own account")
                            .child("•")
                            .child("Built on the AT Protocol"),
                    )
                    .child(self.render_theme_switcher(cx)),
            )
    }
}

trait WhenSomeExt: Sized {
    fn when_some<T>(self, opt: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match opt {
            Some(v) => f(self, v),
            None => self,
        }
    }
}

impl<E> WhenSomeExt for E {}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn auth_screen_validates_identifier_and_renders_waiting_and_error_states(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            AppStores::install(cx, engine);
        });

        let (view, cx) = cx.add_window_view(AuthScreen::new);

        // Submitting an invalid email sets an inline validation error without launching OAuth.
        view.update_in(cx, |screen, window, cx| {
            screen.set_identifier_for_test("alice@example.com", window, cx);
            screen.submit_login(window, cx);
            assert!(
                screen
                    .validation_error()
                    .is_some_and(|m| m.contains("not an email"))
            );
        });
        cx.refresh().unwrap();

        // Waiting for OAuth state renders cleanly and Cancel resets it.
        cx.update(|_window, cx| {
            let auth = AppStores::global(cx).auth.clone();
            auth.update(cx, |a, cx| a.set_waiting_for_oauth(true, cx));
        });
        cx.refresh().unwrap();
        assert!(cx.read(|cx| AppStores::global(cx).auth.read(cx).waiting_for_oauth));

        view.update_in(cx, |screen, _window, cx| {
            screen.cancel_waiting(cx);
        });
        assert!(!cx.read(|cx| AppStores::global(cx).auth.read(cx).waiting_for_oauth));

        // Actionable error banner renders cleanly.
        cx.update(|_window, cx| {
            let auth = AppStores::global(cx).auth.clone();
            auth.update(cx, |a, cx| {
                a.set_error("catmos-recovery:retry:Keyring locked", cx)
            });
        });
        cx.refresh().unwrap();
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).auth.read(cx).error.clone()),
            Some("Keyring locked".to_string())
        );

        // Session restore spinner renders cleanly.
        cx.update(|_window, cx| {
            let auth = AppStores::global(cx).auth.clone();
            auth.update(cx, |a, cx| a.set_restoring(true, cx));
        });
        cx.refresh().unwrap();
    }
}
