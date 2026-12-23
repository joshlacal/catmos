//! Cross-platform system tray (`tray-icon 0.29.0` with pure D-Bus `ksni` on Linux +
//! `muda 0.22.3` Show/Hide/Quit menu) with graceful [`TrayAvailability::Unavailable`] fallback
//! on bare Wayland compositors without a `StatusNotifierWatcher`.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, Global, QuitMode, Task};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
#[cfg(target_os = "linux")]
use tray_icon::TrayIconStatus;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::platform::lifecycle::{
    DesktopOs, effective_quit_mode, hide_all_windows_to_tray, should_hide_on_close,
    should_show_tray_residency_setting,
};

/// Stable tray icon identifier.
pub const TRAY_ICON_ID: &str = "blue.catbird.catmos.tray";

/// Stable macOS `NSStatusItem` autosave name.
pub const TRAY_AUTOSAVE_NAME: &str = "blue.catbird.catmos.tray";

/// Fixed Windows shell tray GUID (`blue.catbird.catmos.tray`) so taskbar pin state survives updates.
#[cfg(not(target_os = "macos"))]
const TRAY_WINDOWS_GUID: u128 = 0x5c3c_b81d_93f4_4a7d_9c62_4a3e_c2a7_0901;

/// Menu item ID for restoring/focusing the Catmos window.
pub const TRAY_MENU_SHOW_ID: &str = "catmos.tray.show";

/// Menu item ID for hiding/minimizing Catmos to the tray.
pub const TRAY_MENU_HIDE_ID: &str = "catmos.tray.hide";

/// Menu item ID for explicitly quitting Catmos.
pub const TRAY_MENU_QUIT_ID: &str = "catmos.tray.quit";

/// Tray icon dimensions in pixels (square 32x32 RGBA).
const TRAY_ICON_DIM: u32 = 32;

/// Whether a native OS system tray host was initialized successfully.
///
/// Registered as a GPUI [`Global`] (`cx.set_global(tray.availability())`) so Settings and
/// window-close handlers can read `cx.try_global::<TrayAvailability>()` without coupling directly
/// to [`TrayController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAvailability {
    Available,
    Unavailable,
}

impl Global for TrayAvailability {}

impl TrayAvailability {
    pub fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }
}

/// Discrete user action dispatched from the native system tray icon or its `muda` context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Hide,
    Quit,
}

/// Maps a `muda::MenuEvent` item ID string to a [`TrayAction`].
pub fn action_for_menu_id(id: &str) -> Option<TrayAction> {
    match id {
        TRAY_MENU_SHOW_ID => Some(TrayAction::Show),
        TRAY_MENU_HIDE_ID => Some(TrayAction::Hide),
        TRAY_MENU_QUIT_ID => Some(TrayAction::Quit),
        _ => None,
    }
}

/// Maps a [`TrayIconEvent`] to a [`TrayAction`].
///
/// Left-click release (and left double-click on Windows) restore/focus the window. Right-click is
/// handled natively by the OS tray context menu.
pub fn action_for_tray_event(event: &TrayIconEvent) -> Option<TrayAction> {
    match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => Some(TrayAction::Show),
        _ => None,
    }
}

/// Formats the unread count for the tray title badge (`None` when 0, `"99+"` above 99).
pub fn format_unread_badge(count: u32) -> Option<String> {
    match count {
        0 => None,
        1..=99 => Some(count.to_string()),
        _ => Some("99+".to_string()),
    }
}

/// Formats the tray hover tooltip for the given unread message count.
pub fn format_tray_tooltip(count: u32) -> String {
    match count {
        0 => "Catmos".to_string(),
        1 => "Catmos — 1 unread message".to_string(),
        n => format!("Catmos — {n} unread messages"),
    }
}

/// Renders a crisp 32x32 RGBA Catmos tray icon bitmap with an optional red unread badge dot in
/// the top-right corner.
pub fn render_tray_icon_rgba(unread_count: u32) -> (Vec<u8>, u32, u32) {
    let w = TRAY_ICON_DIM;
    let h = TRAY_ICON_DIM;
    let mut rgba = vec![0u8; (w * h * 4) as usize];

    // Catbird brand primary blue (#2563EB) rounded speech/shield glyph with crisp white interior.
    let cx = 15.5_f32;
    let cy = 16.0_f32;
    let outer_r = 12.5_f32;
    let inner_r = 6.5_f32;

    // Unread notification dot centered at top-right (24.5, 7.5), radius 5.5 px.
    let dot_cx = 24.5_f32;
    let dot_cy = 7.5_f32;
    let dot_r = 5.5_f32;
    let dot_ring_r = 7.0_f32;

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - cx;
            let dy = fy - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            let mut px = [0u8, 0u8, 0u8, 0u8];
            if dist <= outer_r {
                // Brand blue ring with white core for visibility on light & dark panels.
                if dist <= inner_r {
                    px = [255, 255, 255, 255];
                } else {
                    px = [37, 99, 235, 255];
                }
            }

            if unread_count > 0 {
                let ddx = fx - dot_cx;
                let ddy = fy - dot_cy;
                let ddist = (ddx * ddx + ddy * ddy).sqrt();
                if ddist <= dot_r {
                    // Semantic danger red (#EF4444) unread badge dot.
                    px = [239, 68, 68, 255];
                } else if ddist <= dot_ring_r && px[3] > 0 {
                    // Clean white halo separating the badge dot from the main icon.
                    px = [255, 255, 255, 255];
                }
            }

            let idx = ((y * w + x) * 4) as usize;
            rgba[idx..idx + 4].copy_from_slice(&px);
        }
    }

    (rgba, w, h)
}

fn build_icon(unread_count: u32) -> Result<Icon, String> {
    let (rgba, w, h) = render_tray_icon_rgba(unread_count);
    Icon::from_rgba(rgba, w, h).map_err(|e| format!("build tray icon RGBA: {e}"))
}

fn build_tray_menu() -> Result<Menu, String> {
    let menu = Menu::new();
    let show_item = MenuItem::with_id(TRAY_MENU_SHOW_ID, "Show Catmos", true, None);
    let hide_item = MenuItem::with_id(TRAY_MENU_HIDE_ID, "Hide Catmos", true, None);
    let separator = PredefinedMenuItem::separator();
    let quit_item = MenuItem::with_id(TRAY_MENU_QUIT_ID, "Quit Catmos", true, None);

    menu.append(&show_item)
        .map_err(|e| format!("append Show tray item: {e}"))?;
    menu.append(&hide_item)
        .map_err(|e| format!("append Hide tray item: {e}"))?;
    menu.append(&separator)
        .map_err(|e| format!("append tray separator: {e}"))?;
    menu.append(&quit_item)
        .map_err(|e| format!("append Quit tray item: {e}"))?;
    Ok(menu)
}

fn build_native_tray_icon() -> Result<Option<(TrayIcon, Menu)>, String> {
    let icon = build_icon(0)?;

    // On macOS, `muda::Menu::new()` panics if called off the main thread, whereas
    // `TrayIconBuilder::build()` returns `Err(Error::NotMainThread)`. Build the tray icon first on
    // macOS so off-main-thread callers fail cleanly without panicking, then attach the menu.
    // Use full-color `with_icon` across all 3 OSes so the Catbird brand blue ring + white core
    // renders identically (AppKit template mode paints solely from alpha and would flatten the
    // filled white core into a solid disc).
    #[cfg(target_os = "macos")]
    {
        let tray = TrayIconBuilder::new()
            .with_id(TRAY_ICON_ID)
            .with_tooltip(format_tray_tooltip(0))
            .with_icon(icon)
            .with_autosave_name(TRAY_AUTOSAVE_NAME)
            .with_menu_on_left_click(true)
            .build()
            .map_err(|e| format!("build macOS tray icon: {e}"))?;
        let menu = build_tray_menu()?;
        tray.set_menu(Some(Box::new(menu.clone())));
        Ok(Some((tray, menu)))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let menu = build_tray_menu()?;
        let tray = TrayIconBuilder::new()
            .with_id(TRAY_ICON_ID)
            .with_tooltip(format_tray_tooltip(0))
            .with_icon(icon)
            .with_menu(Box::new(menu.clone()))
            .with_guid(TRAY_WINDOWS_GUID)
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| format!("build system tray icon: {e}"))?;
        Ok(Some((tray, menu)))
    }
}

fn spawn_tray_event_bridge<FShow, FHide, FQuit>(
    cx: &mut App,
    shutdown: Arc<AtomicBool>,
    mut on_show: FShow,
    mut on_hide: FHide,
    mut on_quit: FQuit,
) -> Task<()>
where
    FShow: FnMut(&mut App) + 'static,
    FHide: FnMut(&mut App) + 'static,
    FQuit: FnMut(&mut App) + 'static,
{
    let (tx, mut rx) = mpsc::unbounded::<TrayAction>();

    // Poll `tray-icon` and `muda` crossbeam receivers on a dedicated lightweight thread so we
    // never block GPUI's foreground thread or Tokio I/O workers. Exits promptly when `shutdown`
    // flips or when the GPUI receiver drops.
    let _ = std::thread::Builder::new()
        .name("catmos-tray-events".into())
        .spawn(move || {
            let tray_rx = TrayIconEvent::receiver();
            let menu_rx = MenuEvent::receiver();
            while !shutdown.load(Ordering::Acquire) {
                let mut dispatched = false;
                while let Ok(event) = tray_rx.try_recv() {
                    dispatched = true;
                    if let Some(action) = action_for_tray_event(&event)
                        && tx.unbounded_send(action).is_err()
                    {
                        return;
                    }
                }
                while let Ok(event) = menu_rx.try_recv() {
                    dispatched = true;
                    if let Some(action) = action_for_menu_id(event.id.as_ref())
                        && tx.unbounded_send(action).is_err()
                    {
                        return;
                    }
                }
                if !dispatched {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });

    cx.spawn(async move |cx| {
        while let Some(action) = rx.next().await {
            cx.update(|cx| match action {
                TrayAction::Show => on_show(cx),
                TrayAction::Hide => on_hide(cx),
                TrayAction::Quit => on_quit(cx),
            });
        }
    })
}

/// Owns the native system tray icon, `muda` context menu, unread badge state, and background
/// event bridge into GPUI.
pub struct TrayController {
    availability: TrayAvailability,
    icon: Option<TrayIcon>,
    _menu: Option<Menu>,
    unread_count: Cell<u32>,
    last_error: Option<String>,
    shutdown: Arc<AtomicBool>,
    _event_task: Option<Task<()>>,
}

impl Drop for TrayController {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
    }
}

impl Global for TrayController {}

impl TrayController {
    /// Initializes the native system tray with Show, Hide, and Quit menu items and registers
    /// [`TrayAvailability`] on `cx`.
    ///
    /// If `TrayIconBuilder::build()` fails (e.g., Linux Wayland without a `StatusNotifierWatcher`),
    /// degrades gracefully to [`TrayAvailability::Unavailable`] rather than failing startup.
    pub fn init<FShow, FQuit>(cx: &mut App, on_show: FShow, on_quit: FQuit) -> Self
    where
        FShow: FnMut(&mut App) + 'static,
        FQuit: FnMut(&mut App) + 'static,
    {
        Self::init_with_hide(cx, on_show, hide_all_windows_to_tray, on_quit)
    }

    /// Initializes the native system tray with custom Show, Hide, and Quit callbacks.
    pub fn init_with_hide<FShow, FHide, FQuit>(
        cx: &mut App,
        on_show: FShow,
        on_hide: FHide,
        on_quit: FQuit,
    ) -> Self
    where
        FShow: FnMut(&mut App) + 'static,
        FHide: FnMut(&mut App) + 'static,
        FQuit: FnMut(&mut App) + 'static,
    {
        Self::init_with_builder(cx, build_native_tray_icon, on_show, on_hide, on_quit)
    }

    /// Initializes the tray using an injectable fallible icon builder (used by headless tests to
    /// exercise bare-Wayland `TrayIconBuilder::build()` failure deterministically without touching
    /// OS status bar APIs).
    pub fn init_with_builder<FBuild, FShow, FHide, FQuit>(
        cx: &mut App,
        builder: FBuild,
        on_show: FShow,
        on_hide: FHide,
        on_quit: FQuit,
    ) -> Self
    where
        FBuild: FnOnce() -> Result<Option<(TrayIcon, Menu)>, String>,
        FShow: FnMut(&mut App) + 'static,
        FHide: FnMut(&mut App) + 'static,
        FQuit: FnMut(&mut App) + 'static,
    {
        let shutdown = Arc::new(AtomicBool::new(false));
        let controller = match builder() {
            Ok(Some((icon, menu))) => {
                let task =
                    spawn_tray_event_bridge(cx, Arc::clone(&shutdown), on_show, on_hide, on_quit);
                Self {
                    availability: TrayAvailability::Available,
                    icon: Some(icon),
                    _menu: Some(menu),
                    unread_count: Cell::new(0),
                    last_error: None,
                    shutdown,
                    _event_task: Some(task),
                }
            }
            Ok(None) => Self {
                availability: TrayAvailability::Unavailable,
                icon: None,
                _menu: None,
                unread_count: Cell::new(0),
                last_error: None,
                shutdown,
                _event_task: None,
            },
            Err(err) => {
                tracing::warn!(
                    "System tray unavailable ({err}); degrading to TrayAvailability::Unavailable"
                );
                Self {
                    availability: TrayAvailability::Unavailable,
                    icon: None,
                    _menu: None,
                    unread_count: Cell::new(0),
                    last_error: Some(err),
                    shutdown,
                    _event_task: None,
                }
            }
        };

        cx.set_global(controller.availability);
        controller
    }

    /// Constructs a degraded no-tray controller with [`TrayAvailability::Unavailable`].
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            availability: TrayAvailability::Unavailable,
            icon: None,
            _menu: None,
            unread_count: Cell::new(0),
            last_error: Some(reason.into()),
            shutdown: Arc::new(AtomicBool::new(true)),
            _event_task: None,
        }
    }

    pub fn availability(&self) -> TrayAvailability {
        self.availability
    }

    pub fn is_available(&self) -> bool {
        self.availability.is_available()
    }

    pub fn unread_count(&self) -> u32 {
        self.unread_count.get()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Updates the unread badge dot, tooltip, title, and (on Linux) SNI status.
    ///
    /// Safe no-op on the native icon when [`TrayAvailability::Unavailable`].
    pub fn set_unread(&self, count: u32) {
        let prev = self.unread_count.replace(count);
        let Some(icon) = self.icon.as_ref() else {
            return;
        };

        if (prev == 0) != (count == 0)
            && let Ok(new_icon) = build_icon(count)
            && let Err(err) = icon.set_icon(Some(new_icon))
        {
            tracing::warn!("failed to update tray icon badge: {err}");
        }

        if let Err(err) = icon.set_tooltip(Some(format_tray_tooltip(count))) {
            tracing::warn!("failed to update tray tooltip: {err}");
        }
        icon.set_title(format_unread_badge(count));

        #[cfg(target_os = "linux")]
        {
            let status = if count > 0 {
                TrayIconStatus::NeedsAttention
            } else {
                TrayIconStatus::Active
            };
            if let Err(err) = icon.set_status(status) {
                tracing::warn!("failed to update Linux SNI tray status: {err}");
            }
        }
    }

    /// OS-idiomatic [`QuitMode`] policy (see [`effective_quit_mode`]).
    pub const fn effective_quit_mode(
        os: DesktopOs,
        keep_in_tray: bool,
        tray_available: bool,
    ) -> QuitMode {
        effective_quit_mode(os, keep_in_tray, tray_available)
    }

    /// Whether closing the window should hide to tray rather than close
    /// (see [`should_hide_on_close`]).
    pub const fn should_hide_on_close(
        os: DesktopOs,
        keep_in_tray: bool,
        tray_available: bool,
    ) -> bool {
        should_hide_on_close(os, keep_in_tray, tray_available)
    }

    /// Whether Settings should show the opt-in *"Keep running in system tray"* toggle.
    pub const fn should_show_residency_setting(os: DesktopOs, tray_available: bool) -> bool {
        should_show_tray_residency_setting(os, tray_available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{OperatingSystem, TestAppContext};
    use tray_icon::{MouseButton, MouseButtonState, Rect, TrayIconId, dpi::PhysicalPosition};

    #[test]
    fn tray_unavailable_forces_quit_on_close_and_hides_residency_setting() {
        // Review Focus #5: On Linux/Windows with tray_available=false and keep_in_tray=true:
        // must force QuitMode::LastWindowClosed, hide=false, and hide residency setting.
        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            assert_eq!(
                TrayController::effective_quit_mode(os, true, false),
                QuitMode::LastWindowClosed
            );
            assert!(!TrayController::should_hide_on_close(os, true, false));
            assert!(!TrayController::should_show_residency_setting(os, false));

            // With tray available and opt-in disabled: still quits on last window closed.
            assert_eq!(
                TrayController::effective_quit_mode(os, false, true),
                QuitMode::LastWindowClosed
            );
            assert!(!TrayController::should_hide_on_close(os, false, true));
            assert!(TrayController::should_show_residency_setting(os, true));

            // With tray available and opt-in enabled: Explicit + hide on close.
            assert_eq!(
                TrayController::effective_quit_mode(os, true, true),
                QuitMode::Explicit
            );
            assert!(TrayController::should_hide_on_close(os, true, true));
        }

        // macOS always uses QuitMode::Explicit (reopen via Dock on_reopen) regardless of tray.
        for (keep, avail) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(
                TrayController::effective_quit_mode(OperatingSystem::Mac, keep, avail),
                QuitMode::Explicit
            );
            assert!(!TrayController::should_hide_on_close(
                OperatingSystem::Mac,
                keep,
                avail
            ));
            assert!(!TrayController::should_show_residency_setting(
                OperatingSystem::Mac,
                avail
            ));
        }
    }

    #[gpui::test]
    async fn tray_controller_falls_back_gracefully_on_wayland_builder_failure(
        cx: &mut TestAppContext,
    ) {
        let controller = cx.update(|cx| {
            TrayController::init_with_builder(
                cx,
                || {
                    Err(
                        "StatusNotifierWatcher D-Bus service unavailable on bare Wayland"
                            .to_string(),
                    )
                },
                |_cx| {},
                |_cx| {},
                |_cx| {},
            )
        });

        assert_eq!(controller.availability(), TrayAvailability::Unavailable);
        assert!(!controller.availability().is_available());
        assert!(!controller.is_available());
        assert!(
            controller
                .last_error()
                .is_some_and(|e| e.contains("StatusNotifierWatcher"))
        );

        cx.update(|cx| {
            assert_eq!(
                cx.try_global::<TrayAvailability>(),
                Some(&TrayAvailability::Unavailable)
            );
        });

        // Updating unread count while unavailable must remain panic-free.
        controller.set_unread(5);
        assert_eq!(controller.unread_count(), 5);

        // Enforcing lifecycle policy on Linux/Windows when tray is unavailable forces quit on close.
        assert_eq!(
            TrayController::effective_quit_mode(
                OperatingSystem::Linux,
                true,
                controller.availability().is_available()
            ),
            QuitMode::LastWindowClosed
        );
    }

    #[test]
    fn tray_icon_bitmap_badge_tooltip_and_event_routing() {
        let (rgba_zero, w0, h0) = render_tray_icon_rgba(0);
        let (rgba_unread, w1, h1) = render_tray_icon_rgba(4);
        assert_eq!((w0, h0), (32, 32));
        assert_eq!((w1, h1), (32, 32));
        assert_eq!(rgba_zero.len(), (w0 * h0 * 4) as usize);
        assert_eq!(rgba_unread.len(), (w1 * h1 * 4) as usize);
        assert_ne!(rgba_zero, rgba_unread);
        tray_icon::Icon::from_rgba(rgba_zero, w0, h0).expect("valid idle tray icon");
        tray_icon::Icon::from_rgba(rgba_unread, w1, h1).expect("valid unread tray icon");

        assert_eq!(format_unread_badge(0), None);
        assert_eq!(format_unread_badge(1), Some("1".to_string()));
        assert_eq!(format_unread_badge(99), Some("99".to_string()));
        assert_eq!(format_unread_badge(100), Some("99+".to_string()));

        assert_eq!(format_tray_tooltip(0), "Catmos");
        assert_eq!(format_tray_tooltip(1), "Catmos — 1 unread message");
        assert_eq!(format_tray_tooltip(12), "Catmos — 12 unread messages");

        assert_eq!(
            action_for_menu_id(TRAY_MENU_SHOW_ID),
            Some(TrayAction::Show)
        );
        assert_eq!(
            action_for_menu_id(TRAY_MENU_HIDE_ID),
            Some(TrayAction::Hide)
        );
        assert_eq!(
            action_for_menu_id(TRAY_MENU_QUIT_ID),
            Some(TrayAction::Quit)
        );
        assert_eq!(action_for_menu_id("unknown"), None);

        let left_up = TrayIconEvent::Click {
            id: TrayIconId::new(TRAY_ICON_ID),
            position: PhysicalPosition::default(),
            rect: Rect::default(),
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            activation_token: None,
        };
        assert_eq!(action_for_tray_event(&left_up), Some(TrayAction::Show));

        let right_up = TrayIconEvent::Click {
            id: TrayIconId::new(TRAY_ICON_ID),
            position: PhysicalPosition::default(),
            rect: Rect::default(),
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            activation_token: None,
        };
        assert_eq!(action_for_tray_event(&right_up), None);

        let double_click = TrayIconEvent::DoubleClick {
            id: TrayIconId::new(TRAY_ICON_ID),
            position: PhysicalPosition::default(),
            rect: Rect::default(),
            button: MouseButton::Left,
        };
        assert_eq!(action_for_tray_event(&double_click), Some(TrayAction::Show));
    }
}
