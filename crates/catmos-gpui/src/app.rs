//! Root `CatmosApp` GPUI shell routing Auth, Welcome, and the full 3-pane Workspace,
//! plus startup global registration, action wiring, deep-link routing, and window hooks.

use std::sync::Arc;

use catmos_desktop_core::DesktopEngine;
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Subscription, Task, TitlebarOptions, Window, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, div, px, size,
};

use crate::audio::AudioPlayerController;
use crate::demo::{DemoConfig, DemoMode};
use crate::gif::GifPlayerManager;
#[cfg(not(target_os = "macos"))]
use crate::platform::APP_NAME;
use crate::platform::lifecycle::install_window_close_policy_with_hide;
use crate::platform::{
    AboutCatmos, CloseWindow, HideApp, MinimizeWindow, NewConversation, NextChannel,
    NotificationRouter, OpenCommandPalette, OpenSettings, OpenWorkspaceModal, PreviousChannel,
    QuitApp, ToggleInspector, ToggleSidebar, ToggleUnreadChats, TrayAvailability, TrayController,
    hide_all_windows_to_tray, hide_window_to_tray, install_app_identity, install_menus,
    restore_or_focus_window, should_hide_on_close, sync_lifecycle_with_preferences,
};
use crate::state::auth::try_restore_session_flow;
use crate::state::ui::{WORKSPACE_RAIL_WIDTH, WorkspaceModalTab};
use crate::state::workspaces::walk_channel_selection;
use crate::state::{ActiveModal, AppRoute, AppStores, SettingsTab, ToastKind, spawn_event_pump};
use crate::theme::CatbirdTheme;
use crate::views::auth::AuthScreen;
use crate::views::chat::ChatImageCache;
use crate::views::welcome::{WelcomeStep, WelcomeView};
use crate::views::workspace::WorkspaceView;

/// Keeps the single app-lifetime `DesktopEvent` pump alive across window close/reopen
/// (especially under macOS `QuitMode::Explicit`) and prevents duplicate pumps.
struct EventPumpGuard(#[allow(dead_code)] Task<()>);
impl gpui::Global for EventPumpGuard {}

/// Registers all Catmos GPUI globals, platform integrations, theme, stores, and actions.
///
/// Pass `headless = true` in headless `#[gpui::test]` suites so audio/tray use deterministic
/// in-memory backends without touching OS audio hardware or system tray daemons.
pub fn init_app_globals(cx: &mut App, engine: Arc<DesktopEngine>, headless: bool) {
    install_app_identity(cx);

    let audio = if headless {
        AudioPlayerController::new_headless()
    } else {
        AudioPlayerController::new()
    };
    cx.set_global(audio);
    cx.set_global(GifPlayerManager::new());
    cx.set_global(ChatImageCache::new());

    let tray = if headless {
        TrayController::unavailable("headless test environment")
    } else {
        TrayController::init_with_hide(
            cx,
            |cx| {
                if !restore_or_focus_window(cx) {
                    open_main_window(cx, false, None).detach();
                }
            },
            |cx| {
                if let Some(gif) = GifPlayerManager::try_global(cx) {
                    gif.pause_all_for_window_hidden();
                }
                hide_all_windows_to_tray(cx);
            },
            |cx| cx.quit(),
        )
    };
    cx.set_global(tray.availability());
    cx.set_global(tray);

    install_menus(cx);
    NotificationRouter::install(cx, |convo_id, cx| {
        let Some(stores) = AppStores::try_global(cx).cloned() else {
            return;
        };
        if stores.auth.read(cx).user.is_some() {
            stores
                .ui
                .update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
        }
        stores.conversations.update(cx, |convos, cx| {
            convos.select(Some(convo_id.clone()), cx);
        });
        NotificationRouter::dismiss_conversation(cx, &convo_id).detach();
        if !restore_or_focus_window(cx) {
            open_main_window(cx, false, None).detach();
        }
    });

    let prefs = engine.prefs().load_preferences();
    CatbirdTheme::init(cx, &prefs, WindowAppearance::Light);
    AppStores::install(cx, engine);
    sync_lifecycle_with_preferences(cx, &prefs);

    let event_pump = spawn_event_pump(cx);
    cx.set_global(EventPumpGuard(event_pump));

    install_global_actions(cx);
    if headless {
        // Override macOS `HideApp` from `install_menus` in headless test mode so
        // dispatching `HideApp` never hits `TestPlatform::hide() -> unimplemented!()`.
        cx.on_action(|_: &HideApp, _cx| {});
    }
}

/// Registers app-level GPUI action handlers so menu bar commands and global shortcuts
/// work reliably across macOS, Linux, and Windows (even when no window is focused on macOS).
pub fn install_global_actions(cx: &mut App) {
    cx.on_action(|_: &QuitApp, cx| cx.quit());
    cx.on_action(|_: &AboutCatmos, cx| {
        if let Some(stores) = AppStores::try_global(cx).cloned() {
            stores.ui.update(cx, |ui, cx| {
                ui.push_toast(
                    "Catmos — End-to-end encrypted Catbird Chat (GPUI)",
                    ToastKind::Info,
                    cx,
                );
            });
        }
    });
    // Menu actions also work before a child view has taken keyboard focus.
    cx.on_action(|_: &gpui_kit::base::input::Search, cx| {
        workspace_command(WorkspaceCommand::FindChats, cx)
    });
    cx.on_action(|_: &crate::platform::FindInChat, cx| {
        workspace_command(WorkspaceCommand::FindInChat, cx)
    });
    cx.on_action(|_: &ToggleUnreadChats, cx| workspace_command(WorkspaceCommand::ToggleUnread, cx));
    cx.on_action(|_: &OpenCommandPalette, cx| {
        toggle_workspace_modal(ActiveModal::CommandPalette, cx)
    });
    cx.on_action(|_: &NewConversation, cx| open_workspace_modal(ActiveModal::NewConversation, cx));
    cx.on_action(|_: &OpenWorkspaceModal, cx| {
        open_workspace_modal(ActiveModal::WorkspaceModal(WorkspaceModalTab::Create), cx)
    });
    cx.on_action(|_: &PreviousChannel, cx| walk_channel_selection(-1, cx));
    cx.on_action(|_: &NextChannel, cx| walk_channel_selection(1, cx));
    cx.on_action(|_: &OpenSettings, cx| {
        open_workspace_modal(ActiveModal::Settings(SettingsTab::Appearance), cx)
    });
    cx.on_action(|_: &ToggleSidebar, cx| {
        if let Some(stores) = AppStores::try_global(cx).cloned() {
            stores.ui.update(cx, |ui, cx| ui.toggle_sidebar(cx));
        }
    });
    cx.on_action(|_: &ToggleInspector, cx| {
        if let Some(stores) = AppStores::try_global(cx).cloned() {
            stores.ui.update(cx, |ui, cx| ui.toggle_inspector(cx));
        }
    });
}

enum WorkspaceCommand {
    FindChats,
    FindInChat,
    ToggleUnread,
}

impl gpui::EventEmitter<WorkspaceCommand> for crate::state::UiState {}

fn workspace_command(command: WorkspaceCommand, cx: &mut App) {
    if let Some(stores) = AppStores::try_global(cx).cloned() {
        stores.ui.update(cx, |_, cx| cx.emit(command));
    }
}

fn open_workspace_modal(modal: ActiveModal, cx: &mut App) {
    let Some(stores) = AppStores::try_global(cx).cloned() else {
        return;
    };
    if stores.auth.read(cx).user.is_none() {
        return;
    }
    stores.ui.update(cx, |ui, cx| ui.open_modal(modal, cx));
}

fn toggle_workspace_modal(modal: ActiveModal, cx: &mut App) {
    let Some(stores) = AppStores::try_global(cx).cloned() else {
        return;
    };
    if stores.auth.read(cx).user.is_none() {
        return;
    }
    stores.ui.update(cx, |ui, cx| {
        if ui.active_modal == modal {
            ui.close_modal(cx);
        } else {
            ui.open_modal(modal, cx);
        }
    });
}

/// Routes `catmos://` deep-link payloads forwarded from secondary launches or OS handlers.
pub fn handle_deep_link(deep_link: &str, cx: &mut App) {
    let Some(stores) = AppStores::try_global(cx).cloned() else {
        return;
    };
    let trimmed = deep_link.trim();
    if let Some(rest) = trimmed.strip_prefix("catmos://") {
        let rest = rest.trim_start_matches('/');
        if let Some(convo_id) = rest.strip_prefix("chat/") {
            let convo_id = convo_id.split('?').next().unwrap_or("").trim();
            if !convo_id.is_empty() && stores.auth.read(cx).user.is_some() {
                stores
                    .ui
                    .update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
                stores.conversations.update(cx, |c, cx| {
                    c.select(Some(convo_id.to_string()), cx);
                });
            }
        } else if rest.starts_with("welcome") {
            let step = rest
                .split_once("step=")
                .and_then(|(_, after)| after.split('&').next())
                .and_then(WelcomeStep::from_query);
            if stores.auth.read(cx).user.is_some() {
                stores
                    .ui
                    .update(cx, |ui, cx| ui.open_welcome_step(step, cx));
            }
        }
    }
}

fn main_window_titlebar_options() -> TitlebarOptions {
    #[cfg(target_os = "macos")]
    {
        TitlebarOptions {
            title: None,
            appears_transparent: true,
            traffic_light_position: Some(gpui::point(px(16.0), px(17.0))),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        TitlebarOptions {
            title: Some(APP_NAME.into()),
            appears_transparent: false,
            traffic_light_position: None,
        }
    }
}

/// Opens the primary Catmos window wrapped in `gpui_kit::base::Root`.
pub fn open_main_window(
    cx: &mut App,
    auto_restore: bool,
    demo: Option<DemoConfig>,
) -> Task<anyhow::Result<(gpui::AnyWindowHandle, Entity<CatmosApp>)>> {
    let (width, height) = demo
        .as_ref()
        .and_then(|_| std::env::var("CATMOS_GPUI_DEMO_SIZE").ok())
        .and_then(|value| crate::demo::parse_window_size(&value))
        .unwrap_or((1200, 800));
    let bounds = WindowBounds::centered(None, size(px(width.into()), px(height.into())), cx);
    let window_background = CatbirdTheme::try_global(cx)
        .map(CatbirdTheme::preferred_window_background)
        .unwrap_or(WindowBackgroundAppearance::Opaque);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(720.0), px(520.0))),
        window_background,
        titlebar: Some(main_window_titlebar_options()),
        ..Default::default()
    };

    gpui_kit::open_window(options, cx, move |window, cx| {
        if demo.is_some() {
            cx.set_global(DemoMode(true));
        }
        if let Some(cfg) = &demo {
            cfg.apply_to_stores(cx);
        }
        cx.new(|cx| {
            let app = CatmosApp::new_with_auto_restore(window, cx, auto_restore && demo.is_none());
            if demo.is_some() {
                app.workspace_view.update(cx, |ws, cx| {
                    ws.seed_demo_inspector_members(cx);
                    if demo
                        .as_ref()
                        .is_some_and(|cfg| cfg.screen == crate::demo::DemoScreen::Attachment)
                    {
                        ws.composer().update(cx, |view, cx| {
                            view.set_text("How about this trail on Saturday?", window, cx);
                            view.stage_image_bytes(
                                include_bytes!("../assets/demo/walks.webp").to_vec(),
                                "Weekend walk through the snow by the old park entrance.webp"
                                    .to_owned(),
                                window,
                                cx,
                            )
                            .expect("bundled demo image");
                            if std::env::var("CATMOS_GPUI_DEMO_IMAGE_FAILURE").as_deref() == Ok("1")
                            {
                                view.preview_image_failure(window, cx);
                            }
                            if std::env::var("CATMOS_GPUI_DEMO_IMAGE_REPLY").as_deref() == Ok("1") {
                                view.preview_photo_reply(window, cx);
                            }
                        });
                    } else if let Ok(mode @ ("preparing" | "sending")) =
                        std::env::var("CATMOS_GPUI_DEMO_VOICE").as_deref()
                    {
                        ws.composer().update(cx, |view, cx| {
                            view.preview_voice(mode == "sending", window, cx)
                        });
                    }
                });
            }
            app
        })
    })
}

/// Top-level native desktop view hosted inside the main GPUI window.
pub struct CatmosApp {
    focus_handle: FocusHandle,
    auth_screen: Entity<AuthScreen>,
    welcome_view: Entity<WelcomeView>,
    workspace_view: Entity<WorkspaceView>,
    last_window_background: WindowBackgroundAppearance,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for CatmosApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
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
        let initial_bg = CatbirdTheme::global(cx).preferred_window_background();
        window.set_background_appearance(initial_bg);

        let focus_handle = cx.focus_handle();
        let auth_screen = cx.new(|cx| AuthScreen::new(window, cx));
        let welcome_view = cx.new(|cx| WelcomeView::new(window, cx));
        let workspace_view = cx.new(|cx| WorkspaceView::new(window, cx));

        install_window_close_policy_with_hide(
            window,
            cx,
            |cx| {
                AppStores::try_global(cx)
                    .map(|s| s.prefs.read(cx).preferences().keep_in_tray)
                    .unwrap_or(false)
            },
            |window, cx| {
                if let Some(gif) = GifPlayerManager::try_global(cx) {
                    gif.pause_all_for_window_hidden();
                }
                hide_window_to_tray(window, cx);
            },
        );

        let stores = AppStores::global(cx).clone();
        let ui_sub = cx.observe(&stores.ui, |_, _, cx| cx.notify());
        let workspace_sub = cx.subscribe_in(
            &stores.ui,
            window,
            |this, ui, command: &WorkspaceCommand, window, cx| {
                if this.resolved_route(cx) != AppRoute::Workspace
                    || ui.read(cx).active_modal != ActiveModal::None
                {
                    return;
                }
                let focus_search = match command {
                    WorkspaceCommand::FindInChat => {
                        let list = this.workspace_view.read(cx).message_list().clone();
                        list.update(cx, |view, cx| view.open_find(window, cx));
                        return;
                    }
                    WorkspaceCommand::FindChats => true,
                    WorkspaceCommand::ToggleUnread => false,
                };
                let width =
                    (f32::from(window.viewport_size().width) - WORKSPACE_RAIL_WIDTH).max(400.0);
                let selected = AppStores::global(cx)
                    .conversations
                    .read(cx)
                    .selected_id
                    .is_some();
                if ui.read(cx).chat_layout(width, selected).sidebar == 0. {
                    ui.update(cx, |ui, cx| ui.toggle_chat_sidebar(width, cx));
                }
                let sidebar = this.workspace_view.read(cx).sidebar().clone();
                sidebar.update(cx, |view, cx| {
                    if focus_search {
                        view.focus_search(window, cx)
                    } else {
                        view.toggle_unread(window, cx)
                    }
                });
            },
        );
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let enrollment_sub = cx.observe(&stores.enrollment, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let appearance_sub = window.observe_window_appearance(|window, cx| {
            CatbirdTheme::set_window_appearance(cx, window.appearance());
        });
        let activation_sub = cx.observe_window_activation(window, |_this, window, cx| {
            if let Some(gif) = GifPlayerManager::try_global(cx) {
                gif.set_window_visible(window.is_visible() && window.is_window_active());
            }
        });
        let visibility_sub = cx.observe_window_visibility(window, |_this, vis, window, cx| {
            if let Some(gif) = GifPlayerManager::try_global(cx) {
                gif.set_window_visible(vis.is_visible() && window.is_window_active());
            }
        });

        if auto_restore {
            try_restore_session_flow(cx);
        }

        Self {
            focus_handle,
            auth_screen,
            welcome_view,
            workspace_view,
            last_window_background: initial_bg,
            _subscriptions: vec![
                ui_sub,
                workspace_sub,
                auth_sub,
                enrollment_sub,
                prefs_sub,
                appearance_sub,
                activation_sub,
                visibility_sub,
            ],
        }
    }

    pub fn workspace_view(&self) -> &Entity<WorkspaceView> {
        &self.workspace_view
    }

    pub fn auth_screen(&self) -> &Entity<AuthScreen> {
        &self.auth_screen
    }

    pub fn welcome_view(&self) -> &Entity<WelcomeView> {
        &self.welcome_view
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

    fn handle_close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keep_in_tray = AppStores::try_global(cx)
            .map(|s| s.prefs.read(cx).preferences().keep_in_tray)
            .unwrap_or(false);
        let tray_available = cx
            .try_global::<TrayAvailability>()
            .copied()
            .unwrap_or(TrayAvailability::Unavailable)
            .is_available();
        if should_hide_on_close(cx.platform_info().os, keep_in_tray, tray_available) {
            if let Some(gif) = GifPlayerManager::try_global(cx) {
                gif.pause_all_for_window_hidden();
            }
            hide_window_to_tray(window, cx);
        } else {
            window.remove_window();
        }
    }
}

impl Render for CatmosApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let desired_bg = CatbirdTheme::global(cx).preferred_window_background();
        if desired_bg != self.last_window_background {
            self.last_window_background = desired_bg;
            window.set_background_appearance(desired_bg);
        }

        let route = self.resolved_route(cx);
        let content = match route {
            AppRoute::Restoring | AppRoute::Auth => self.auth_screen.clone().into_any_element(),
            AppRoute::Welcome => self.welcome_view.clone().into_any_element(),
            AppRoute::Workspace => self.workspace_view.clone().into_any_element(),
        };

        div()
            .id("catmos-app-root")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .on_action(cx.listener(|_this, _: &OpenCommandPalette, _w, cx| {
                toggle_workspace_modal(ActiveModal::CommandPalette, cx);
            }))
            .on_action(cx.listener(|_this, _: &NewConversation, _w, cx| {
                open_workspace_modal(ActiveModal::NewConversation, cx);
            }))
            .on_action(cx.listener(|_this, _: &OpenWorkspaceModal, _w, cx| {
                open_workspace_modal(ActiveModal::WorkspaceModal(WorkspaceModalTab::Create), cx);
            }))
            .on_action(cx.listener(|_this, _: &PreviousChannel, _w, cx| {
                walk_channel_selection(-1, cx);
            }))
            .on_action(cx.listener(|_this, _: &NextChannel, _w, cx| {
                walk_channel_selection(1, cx);
            }))
            .on_action(cx.listener(|_this, _: &OpenSettings, _w, cx| {
                open_workspace_modal(ActiveModal::Settings(SettingsTab::Appearance), cx);
            }))
            .on_action(cx.listener(|_this, _: &ToggleSidebar, window, cx| {
                let stores = AppStores::global(cx);
                let selected = stores.conversations.read(cx).selected_id.is_some();
                let ui = stores.ui.clone();
                ui.update(cx, |u, cx| {
                    if selected {
                        u.toggle_chat_sidebar(window.viewport_size().width.into(), cx);
                    } else {
                        u.toggle_sidebar(cx);
                    }
                });
            }))
            .on_action(cx.listener(|_this, _: &ToggleInspector, _w, cx| {
                let ui = AppStores::global(cx).ui.clone();
                ui.update(cx, |u, cx| u.toggle_inspector(cx));
            }))
            .on_action(cx.listener(|_this, _: &QuitApp, _w, cx| cx.quit()))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                this.handle_close_window(window, cx);
            }))
            .on_action(cx.listener(|_this, _: &MinimizeWindow, window, _cx| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_this, _: &AboutCatmos, _w, cx| {
                let ui = AppStores::global(cx).ui.clone();
                ui.update(cx, |u, cx| {
                    u.push_toast(
                        "Catmos — End-to-end encrypted Catbird Chat (GPUI)",
                        ToastKind::Info,
                        cx,
                    );
                });
            }))
            .child(div().flex_1().min_h_0().w_full().child(content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine};
    use gpui::TestAppContext;
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn catmos_app_routes_auth_to_welcome_to_workspace(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            init_app_globals(cx, engine, true);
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
                        approving_member_did: None,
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
