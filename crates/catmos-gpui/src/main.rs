//! Native GPUI desktop entrypoint for Catmos (Catbird Chat).

use std::sync::Arc;

use catmos_desktop_core::{DesktopEngine, SystemBrowserOpener, resolve_data_dir};
use catmos_gpui::app::CatmosApp;
use catmos_gpui::runtime;
use catmos_gpui::single_instance::{DEFAULT_SOCKET_NAME, InstanceRole, SingleInstanceGuard};
use catmos_gpui::state::AppStores;
use catmos_gpui::theme::CatbirdTheme;
use gpui::{AppContext, TitlebarOptions, WindowAppearance, WindowBounds, WindowOptions, px, size};

const APP_IDENTIFIER: &str = "blue.catbird.catmos";
const APP_NAME: &str = "Catmos";

fn main() {
    let deep_link_arg = std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("catmos://"));

    let tokio_runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("catmos-tokio")
        .build()
        .expect("failed to build Catmos Tokio runtime");
    let tokio_handle = tokio_runtime.handle().clone();

    // Acquire the single-instance lock BEFORE touching SQLite or opening windows.
    let single_instance = tokio_runtime.block_on(SingleInstanceGuard::acquire_tokio(
        &tokio_handle,
        DEFAULT_SOCKET_NAME,
        deep_link_arg,
    ));

    let (_instance_guard, mut activations) = match single_instance {
        Ok(InstanceRole::Primary { guard, activations }) => (Some(guard), Some(activations)),
        Ok(InstanceRole::SecondaryNotified) => {
            // Primary instance was notified to focus; exit cleanly.
            return;
        }
        Err(err) => {
            tracing::warn!("single-instance lock failed ({err}); continuing without IPC guard");
            (None, None)
        }
    };

    // ctl #2: Create only the empty data directory on startup — never open any SQLite DB
    // or upload KeyPackages until explicit per-DID opt-in.
    let data_dir = resolve_data_dir();
    std::fs::create_dir_all(&data_dir).unwrap_or_else(|e| {
        panic!(
            "Failed to create data directory {}: {}",
            data_dir.display(),
            e
        )
    });
    let engine = {
        let _guard = tokio_runtime.enter();
        DesktopEngine::new(data_dir, Arc::new(SystemBrowserOpener))
    };

    gpui_platform::application().run(move |cx| {
        // Mandatory GPUI 0.3 startup call before opening windows or posting notifications.
        cx.set_app_identity(APP_IDENTIFIER, APP_NAME);

        runtime::init_with_handle(cx, tokio_handle.clone());
        gpui_kit::init(cx);

        let prefs = engine.prefs().load_preferences();
        CatbirdTheme::init(cx, &prefs, WindowAppearance::Light);
        AppStores::install(cx, Arc::clone(&engine));

        let bounds = WindowBounds::centered(None, size(px(1200.0), px(800.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(720.0), px(520.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(APP_NAME.into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let open_task = gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| CatmosApp::new(window, cx))
        });

        let activation_rx = activations.take();
        let handle_for_ipc = tokio_handle.clone();
        cx.spawn(async move |cx| {
            let Ok((window_handle, _view)) = open_task.await else {
                return;
            };
            cx.update(|cx| cx.activate(true));

            if let Some(mut rx) = activation_rx {
                loop {
                    let (next_rx, msg) = {
                        let mut moved = rx;
                        let jh = handle_for_ipc.spawn(async move {
                            let msg = moved.recv().await;
                            (moved, msg)
                        });
                        match jh.await {
                            Ok(pair) => pair,
                            Err(_) => break,
                        }
                    };
                    rx = next_rx;
                    let Some(_activation) = msg else {
                        break;
                    };
                    cx.update(|cx| {
                        let _ = window_handle.update(cx, |_view, window, cx| {
                            window.activate_window();
                            cx.activate(true);
                        });
                    });
                }
            }
        })
        .detach();
    });
}
