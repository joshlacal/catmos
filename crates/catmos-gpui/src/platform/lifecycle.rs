//! OS-idiomatic application lifecycle, identity, `QuitMode` policy, and window-close handling.
//!
//! ## Platform Lifecycle Contracts (GPUI 0.3)
//! - **macOS:** Always runs with [`QuitMode::Explicit`] and registers [`Application::on_reopen`].
//!   Closing the last window keeps Catmos running in the Dock; clicking the Dock icon fires
//!   `on_reopen` to open a fresh window; `Cmd+Q` quits explicitly.
//! - **Windows & Linux:** Defaults to [`QuitMode::LastWindowClosed`] because `Application::on_reopen`
//!   is macOS-only in GPUI 0.3 (never invoked on Linux or Windows). When the user opts in to
//!   *"Keep running in system tray"* (`keep_in_tray = true`) **and** a tray host is available
//!   (`TrayAvailability::Available`), switches to [`QuitMode::Explicit`] and intercepts window close
//!   via [`Window::on_window_should_close`] returning `false` to hide/minimize the window.
//! - **Bare Wayland / Tray Unavailable:** Forces [`QuitMode::LastWindowClosed`], returns `false`
//!   from [`should_hide_on_close`], and hides the tray residency setting so closing the window can
//!   never trap Catmos running headless with no way to restore it.

use catmos_desktop_core::DesktopPreferences;
use gpui::{App, Application, OperatingSystem, QuitMode, Window};

use crate::platform::tray::TrayAvailability;

/// Stable reverse-DNS application identifier used for OS notifications and desktop metadata.
pub const APP_IDENTIFIER: &str = "blue.catbird.catmos";

/// User-visible desktop application name.
pub const APP_NAME: &str = "Catmos";

/// Alias for GPUI's [`OperatingSystem`] so callers can pass either `cx.platform_info().os`
/// or explicit OS variants into lifecycle and tray policy helpers.
pub type DesktopOs = OperatingSystem;

/// Returns the compile-time desktop host operating system.
pub const fn current_os() -> DesktopOs {
    #[cfg(target_os = "macos")]
    {
        OperatingSystem::Mac
    }
    #[cfg(target_os = "windows")]
    {
        OperatingSystem::Windows
    }
    #[cfg(target_os = "linux")]
    {
        OperatingSystem::Linux
    }
    #[cfg(target_os = "freebsd")]
    {
        OperatingSystem::FreeBsd
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "linux",
        target_os = "freebsd"
    )))]
    {
        OperatingSystem::Unknown
    }
}

/// Registers the mandatory GPUI 0.3 application identity (`blue.catbird.catmos` / `Catmos`)
/// before opening windows or posting system notifications.
///
/// - On Windows, unpackaged binaries require this call so GPUI registers the AUMID before toast
///   notifications are posted (otherwise toasts are silently dropped).
/// - On macOS, `UNUserNotificationCenter` additionally requires launching from a `.app` bundle
///   with `CFBundleIdentifier = blue.catbird.catmos`.
pub fn install_app_identity(cx: &App) {
    cx.set_app_identity(APP_IDENTIFIER, APP_NAME);
}

/// Computes the OS-idiomatic [`QuitMode`] for Catmos:
/// - **macOS:** always [`QuitMode::Explicit`].
/// - **Windows / Linux / other:** [`QuitMode::Explicit`] only when `keep_in_tray && tray_available`;
///   otherwise [`QuitMode::LastWindowClosed`].
pub const fn effective_quit_mode(
    os: DesktopOs,
    keep_in_tray: bool,
    tray_available: bool,
) -> QuitMode {
    match os {
        OperatingSystem::Mac => QuitMode::Explicit,
        _ if keep_in_tray && tray_available => QuitMode::Explicit,
        _ => QuitMode::LastWindowClosed,
    }
}

/// Returns whether closing the primary window should intercept close (`on_window_should_close`
/// returning `false`) and hide/minimize to the system tray instead of closing the window.
///
/// Always `false` on macOS (Dock `on_reopen` handles reopen) and always `false` when
/// `!tray_available` so closing the window can never trap Catmos headless.
pub const fn should_hide_on_close(os: DesktopOs, keep_in_tray: bool, tray_available: bool) -> bool {
    match os {
        OperatingSystem::Mac => false,
        _ => keep_in_tray && tray_available,
    }
}

/// Returns whether Settings should expose the opt-in *"Keep running in system tray"* toggle.
///
/// Hidden on macOS (native Dock lifecycle) and hidden on Linux/Windows whenever no tray host is
/// available (e.g., bare Wayland without a `StatusNotifierWatcher`).
pub const fn should_show_tray_residency_setting(os: DesktopOs, tray_available: bool) -> bool {
    !matches!(os, OperatingSystem::Mac) && tray_available
}

/// Applies the effective [`QuitMode`] for `cx`'s host OS and returns it.
pub fn apply_quit_mode(
    cx: &mut App,
    keep_in_tray: bool,
    tray_availability: TrayAvailability,
) -> QuitMode {
    let mode = effective_quit_mode(
        cx.platform_info().os,
        keep_in_tray,
        tray_availability.is_available(),
    );
    cx.set_quit_mode(mode);
    mode
}

/// Synchronizes `cx`'s [`QuitMode`] with [`DesktopPreferences::keep_in_tray`] and the registered
/// [`TrayAvailability`] global (defaulting to [`TrayAvailability::Unavailable`] if unset).
pub fn sync_lifecycle_with_preferences(cx: &mut App, prefs: &DesktopPreferences) -> QuitMode {
    let availability = cx
        .try_global::<TrayAvailability>()
        .copied()
        .unwrap_or(TrayAvailability::Unavailable);
    apply_quit_mode(cx, prefs.keep_in_tray, availability)
}

/// Hides (macOS) or minimizes (Windows/Linux) `window` when intercepting close for tray residency.
///
/// Note: GPUI 0.3's `App::hide()` is a no-op on Linux and Windows (and `unimplemented!()` on
/// `TestPlatform`), while `Window::minimize_window()` minimizes on desktop platforms (and is
/// `unimplemented!()` on `TestWindow`). Under `cfg(test)`, this helper is a safe no-op so
/// headless tests do not panic.
pub fn hide_window_to_tray(window: &mut Window, cx: &mut App) {
    #[cfg(not(test))]
    {
        if cx.platform_info().is_mac() {
            cx.hide();
        } else {
            window.minimize_window();
        }
    }
    #[cfg(test)]
    {
        let _ = (window, cx);
    }
}

/// Hides or minimizes open windows in response to the tray menu's *Hide Catmos* action.
pub fn hide_all_windows_to_tray(cx: &mut App) {
    #[cfg(not(test))]
    {
        if cx.platform_info().is_mac() {
            cx.hide();
            return;
        }
        for handle in cx.windows() {
            let _ = handle.update(cx, |_, window, _| {
                window.minimize_window();
            });
        }
    }
    #[cfg(test)]
    {
        let _ = cx;
    }
}

/// Installs [`Window::on_window_should_close`] using the OS-idiomatic tray-residency policy.
///
/// When closing should hide to tray (Windows/Linux with `keep_in_tray(cx) == true` and
/// `TrayAvailability::Available`), hides/minimizes the window and returns `false`. Otherwise
/// returns `true` so the window closes normally.
pub fn install_window_close_policy(
    window: &Window,
    cx: &App,
    keep_in_tray: impl Fn(&App) -> bool + 'static,
) {
    install_window_close_policy_with_hide(window, cx, keep_in_tray, hide_window_to_tray);
}

/// Variant of [`install_window_close_policy`] accepting an injectable hide handler for deterministic
/// headless tests.
pub fn install_window_close_policy_with_hide(
    window: &Window,
    cx: &App,
    keep_in_tray: impl Fn(&App) -> bool + 'static,
    on_hide: impl Fn(&mut Window, &mut App) + 'static,
) {
    window.on_window_should_close(cx, move |window, cx| {
        let os = cx.platform_info().os;
        let tray_available = cx
            .try_global::<TrayAvailability>()
            .copied()
            .unwrap_or(TrayAvailability::Unavailable)
            .is_available();
        let keep = keep_in_tray(cx);
        if should_hide_on_close(os, keep, tray_available) {
            on_hide(window, cx);
            false
        } else {
            true
        }
    });
}

/// Installs [`Application::on_reopen`] for macOS Dock reopen.
///
/// Note: In GPUI 0.3, `on_reopen` fires only on macOS (`applicationShouldHandleReopen:`) and is
/// stored without being invoked on Linux or Windows.
pub fn install_reopen_handler<F>(app: &Application, on_reopen: F)
where
    F: FnMut(&mut App) + 'static,
{
    app.on_reopen(on_reopen);
}

/// Activates and focuses the first open window if one exists, returning `true` if a window was
/// focused or `false` if no windows are open (so the caller can open a fresh window).
pub fn restore_or_focus_window(cx: &mut App) -> bool {
    let Some(first_window) = cx.windows().into_iter().next() else {
        return false;
    };
    first_window
        .update(cx, |_, window, cx| {
            window.activate_window();
            cx.activate(true);
        })
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, Context, Empty, IntoElement, Render, TestAppContext, Window};

    struct DummyView;
    impl Render for DummyView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    #[gpui::test]
    async fn lifecycle_installs_app_identity_and_applies_quit_mode(cx: &mut TestAppContext) {
        cx.update(|cx| {
            install_app_identity(cx);
        });
        assert_eq!(
            cx.app_identity(),
            Some((APP_IDENTIFIER.into(), APP_NAME.into()))
        );

        // No windows yet => restore_or_focus_window returns false.
        assert!(!cx.update(restore_or_focus_window));

        let handle = cx.add_window(|_window, _cx| DummyView);
        let focused = cx.update(restore_or_focus_window);
        assert!(focused);
        assert_eq!(cx.update(|cx| cx.active_window()), Some(handle.into()));

        // Syncing preferences when tray is unavailable enforces OS-appropriate QuitMode.
        let prefs = DesktopPreferences {
            keep_in_tray: true,
            ..Default::default()
        };
        let mode = cx.update(|cx| {
            cx.set_global(TrayAvailability::Unavailable);
            sync_lifecycle_with_preferences(cx, &prefs)
        });
        let expected = effective_quit_mode(cx.update(|cx| cx.platform_info().os), true, false);
        assert_eq!(mode, expected);

        // Installing close policy must succeed without panicking in headless tests.
        let any_window: gpui::AnyWindowHandle = handle.into();
        cx.update_window(any_window, |_, window, cx| {
            install_window_close_policy(window, cx, |_| true);
        })
        .expect("install close policy");
    }

    #[test]
    fn lifecycle_policy_matrix_matches_os_contracts() {
        assert_eq!(
            effective_quit_mode(OperatingSystem::Mac, false, false),
            QuitMode::Explicit
        );
        assert_eq!(
            effective_quit_mode(OperatingSystem::Mac, true, true),
            QuitMode::Explicit
        );
        assert!(!should_hide_on_close(OperatingSystem::Mac, true, true));
        assert!(!should_show_tray_residency_setting(
            OperatingSystem::Mac,
            true
        ));

        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            assert_eq!(
                effective_quit_mode(os, false, false),
                QuitMode::LastWindowClosed
            );
            assert_eq!(
                effective_quit_mode(os, true, false),
                QuitMode::LastWindowClosed
            );
            assert_eq!(
                effective_quit_mode(os, false, true),
                QuitMode::LastWindowClosed
            );
            assert_eq!(effective_quit_mode(os, true, true), QuitMode::Explicit);

            assert!(!should_hide_on_close(os, false, false));
            assert!(!should_hide_on_close(os, true, false));
            assert!(!should_hide_on_close(os, false, true));
            assert!(should_hide_on_close(os, true, true));

            assert!(!should_show_tray_residency_setting(os, false));
            assert!(should_show_tray_residency_setting(os, true));
        }

        // Compile-time host OS matches one of the known desktop OS variants.
        assert_ne!(current_os(), OperatingSystem::Ios);
        assert_ne!(current_os(), OperatingSystem::Android);
    }
}
