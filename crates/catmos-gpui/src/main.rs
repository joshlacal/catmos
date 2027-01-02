//! Native GPUI desktop entrypoint for Catmos (Catbird Chat).

use std::sync::Arc;

use catmos_desktop_core::{DesktopEngine, SystemBrowserOpener, resolve_data_dir};
use catmos_gpui::app::{handle_deep_link, init_app_globals, open_main_window};
use catmos_gpui::assets::CatmosAssets;
use catmos_gpui::demo::{DemoConfig, DemoTempDirGuard};
use catmos_gpui::platform::{install_reopen_handler, restore_or_focus_window};
use catmos_gpui::runtime;
use catmos_gpui::single_instance::{DEFAULT_SOCKET_NAME, InstanceRole, SingleInstanceGuard};

fn main() {
    let demo_config = DemoConfig::from_env_and_args();
    let deep_link_arg = std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("catmos://"));

    let tokio_runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("catmos-tokio")
        .build()
        .expect("failed to build Catmos Tokio runtime");
    let tokio_handle = tokio_runtime.handle().clone();

    // Acquire the single-instance lock BEFORE touching SQLite or opening windows
    // (skipped in isolated `--demo` visual QA mode so it never collides with a live install).
    let (_instance_guard, mut activations) = if demo_config.is_none() {
        match tokio_runtime.block_on(SingleInstanceGuard::acquire_tokio(
            &tokio_handle,
            DEFAULT_SOCKET_NAME,
            deep_link_arg.clone(),
        )) {
            Ok(InstanceRole::Primary { guard, activations }) => (Some(guard), Some(activations)),
            Ok(InstanceRole::SecondaryNotified) => {
                // Primary instance was notified to focus; exit cleanly.
                return;
            }
            Err(err) => {
                tracing::warn!("single-instance lock failed ({err}); continuing without IPC guard");
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    // ctl #2: Create only the empty data directory on startup — never open any SQLite DB
    // or upload KeyPackages until explicit per-DID opt-in.
    let (data_dir, demo_temp_guard) = if demo_config.is_some() {
        let tmp = Arc::new(tempfile::tempdir().expect("failed to create demo temp directory"));
        (tmp.path().to_path_buf(), Some(tmp))
    } else {
        let dir = resolve_data_dir();
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("Failed to create data directory {}: {}", dir.display(), e));
        (dir, None)
    };

    let engine = {
        let _guard = tokio_runtime.enter();
        if demo_config.is_some() {
            DesktopEngine::new_isolated(data_dir)
        } else {
            DesktopEngine::new(data_dir, Arc::new(SystemBrowserOpener))
        }
    };

    let app = gpui_platform::application().with_assets(CatmosAssets);
    install_reopen_handler(&app, |cx| {
        if !restore_or_focus_window(cx) {
            open_main_window(cx, false, None).detach();
        }
    });

    app.run(move |cx| {
        catmos_gpui::platform::install_app_identity(cx);
        runtime::init_with_handle(cx, tokio_handle.clone());
        gpui_kit::init(cx);

        if let Some(tmp) = demo_temp_guard {
            cx.set_global(DemoTempDirGuard(tmp));
        }

        let is_demo = demo_config.is_some();
        init_app_globals(cx, Arc::clone(&engine), is_demo);

        let open_task = open_main_window(cx, !is_demo, demo_config.clone());
        let initial_deep_link = deep_link_arg.clone();

        let activation_rx = activations.take();
        let handle_for_ipc = tokio_handle.clone();
        cx.spawn(async move |cx| {
            let Ok((_window_handle, _view)) = open_task.await else {
                return;
            };
            cx.update(|cx| {
                cx.activate(true);
                if let Some(link) = initial_deep_link {
                    handle_deep_link(&link, cx);
                }
            });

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
                    let Some(activation) = msg else {
                        break;
                    };
                    cx.update(|cx| {
                        if !restore_or_focus_window(cx) {
                            open_main_window(cx, false, None).detach();
                        }
                        if let Some(link) = activation.deep_link {
                            handle_deep_link(&link, cx);
                        }
                    });
                }
            }
        })
        .detach();
    });
}
