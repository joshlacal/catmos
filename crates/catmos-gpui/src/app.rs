//! Root `CatmosApp` GPUI shell routing Auth, Welcome, and Workspace views.

use gpui::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};

use crate::state::auth::{logout_flow, try_restore_session_flow};
use crate::state::{AppRoute, AppStores, spawn_event_pump};
use crate::theme::{CatbirdTheme, ThemeScheme};
use crate::views::auth::AuthScreen;
use crate::views::welcome::WelcomeView;

/// Top-level native desktop view hosted inside the main GPUI window.
pub struct CatmosApp {
    auth_screen: Entity<AuthScreen>,
    welcome_view: Entity<WelcomeView>,
    _event_pump: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl CatmosApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_auto_restore(window, cx, true)
    }

    pub fn new_with_auto_restore(
        window: &mut Window,
        cx: &mut Context<Self>,
        auto_restore: bool,
    ) -> Self {
        CatbirdTheme::set_window_appearance(cx, window.appearance());

        let auth_screen = cx.new(|cx| AuthScreen::new(window, cx));
        let welcome_view = cx.new(|cx| WelcomeView::new(window, cx));
        let event_pump = spawn_event_pump(cx);

        let stores = AppStores::global(cx).clone();
        let ui_sub = cx.observe(&stores.ui, |_, _, cx| cx.notify());
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let enrollment_sub = cx.observe(&stores.enrollment, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let appearance_sub = window.observe_window_appearance(|window, cx| {
            CatbirdTheme::set_window_appearance(cx, window.appearance());
        });

        if auto_restore {
            try_restore_session_flow(cx);
        }

        Self {
            auth_screen,
            welcome_view,
            _event_pump: event_pump,
            _subscriptions: vec![ui_sub, auth_sub, enrollment_sub, prefs_sub, appearance_sub],
        }
    }

    pub fn resolved_route(&self, cx: &App) -> AppRoute {
        let stores = AppStores::global(cx);
        let auth = stores.auth.read(cx);
        if auth.restoring {
            return AppRoute::Restoring;
        }
        if auth.user.is_none() {
            return AppRoute::Auth;
        }
        let ui_route = stores.ui.read(cx).route;
        if ui_route == AppRoute::Welcome {
            return AppRoute::Welcome;
        }
        let enrollment = &stores.enrollment.read(cx).current;
        if enrollment.state == crate::state::ChatEnrollmentState::NeedsRestore
            || enrollment.is_blocked()
        {
            return AppRoute::Welcome;
        }
        AppRoute::Workspace
    }

    fn render_workspace_placeholder(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let stores = AppStores::global(cx).clone();
        let auth = stores.auth.read(cx);
        let handle = auth
            .user
            .as_ref()
            .map(|u| format!("@{}", u.handle))
            .unwrap_or_else(|| "Signed in".to_string());
        let convo_count = stores.conversations.read(cx).items.len();
        let min_h = theme.min_hit_target();

        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .gap(theme.space_4())
            .p(theme.space_6())
            .bg(c.bg_app)
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_4())
                    .w_full()
                    .max_w(px(460.0))
                    .p(theme.space_6())
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(c.border_subtle)
                    .rounded(theme.radius_lg())
                    .child(
                        div()
                            .text_size(theme.font_size_headline())
                            .font_weight(FontWeight::BOLD)
                            .child("Catbird Chat"),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .text_color(c.text_secondary)
                            .child(format!(
                                "Signed in as {handle} • {convo_count} encrypted conversation(s) loaded."
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .id("workspace-placeholder-welcome")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .px(theme.space_3())
                                    .rounded(theme.radius_sm())
                                    .bg(c.bg_container_high)
                                    .border_1()
                                    .border_color(c.border_subtle)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                                        let ui = AppStores::global(cx).ui.clone();
                                        ui.update(cx, |ui, cx| ui.open_welcome_step(None, cx));
                                    }))
                                    .child("Onboarding & Backup"),
                            )
                            .child(
                                div()
                                    .id("workspace-placeholder-signout")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .px(theme.space_3())
                                    .rounded(theme.radius_sm())
                                    .bg(c.accent)
                                    .text_color(c.on_accent)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                                        logout_flow(cx);
                                    }))
                                    .child("Sign out"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(theme.space_1())
                            .children(ThemeScheme::ALL.into_iter().map(|scheme| {
                                let id = format!("ws-scheme-{}", scheme.as_pref_str());
                                div()
                                    .id(gpui::SharedString::from(id))
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .rounded(theme.radius_sm())
                                    .bg(c.bg_elevated)
                                    .border_1()
                                    .border_color(c.border_subtle)
                                    .text_size(theme.font_size_caption())
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                                        let prefs = AppStores::global(cx).prefs.clone();
                                        prefs.update(cx, |p, cx| p.set_scheme(scheme, cx));
                                    }))
                                    .child(scheme.label())
                            })),
                    ),
            )
    }
}

impl Render for CatmosApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.resolved_route(cx) {
            AppRoute::Restoring | AppRoute::Auth => self.auth_screen.clone().into_any_element(),
            AppRoute::Welcome => self.welcome_view.clone().into_any_element(),
            AppRoute::Workspace => self.render_workspace_placeholder(cx).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn catmos_app_routes_auth_to_welcome_to_workspace(cx: &mut TestAppContext) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            AppStores::install(cx, engine);
        });

        let (app_view, cx) =
            cx.add_window_view(|window, cx| CatmosApp::new_with_auto_restore(window, cx, false));

        assert_eq!(
            app_view.read_with(cx, |v, cx| v.resolved_route(cx)),
            AppRoute::Auth
        );

        cx.update(|_window, cx| {
            let stores = AppStores::global(cx).clone();
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:alice0000000000000000002".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: None,
                        granted_scopes: Vec::new(),
                    },
                    cx,
                );
            });
            stores
                .ui
                .update(cx, |ui, cx| ui.set_route(AppRoute::Welcome, cx));
        });
        assert_eq!(
            app_view.read_with(cx, |v, cx| v.resolved_route(cx)),
            AppRoute::Welcome
        );
        cx.refresh().unwrap();

        cx.update(|_window, cx| {
            let ui = AppStores::global(cx).ui.clone();
            ui.update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
        });
        assert_eq!(
            app_view.read_with(cx, |v, cx| v.resolved_route(cx)),
            AppRoute::Workspace
        );
        cx.refresh().unwrap();
    }
}
