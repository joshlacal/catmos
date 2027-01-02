//! Native desktop platform integrations for Catmos GPUI:
//! - [`lifecycle`]: app identity, OS-idiomatic `QuitMode`, window-close tray policy, and reopen/focus helpers
//! - [`notifications`]: GPUI 0.3 `SystemNotification` routing, mute/preview filtering, and `Window::request_attention`
//! - [`tray`]: `tray-icon 0.29.0` (`ksni` on Linux, zero GTK) + `muda 0.22.3` menu + unread badge + Wayland fallback
//! - [`clipboard`]: cross-OS text & PNG image copy/paste (GPUI clipboard + Linux `arboard 3.7.0`)
//! - [`menus`]: native application/File/Edit/View/Window menu bar and cross-platform keyboard action bindings

pub mod clipboard;
pub mod lifecycle;
pub mod menus;
pub mod notifications;
pub mod tray;

pub use clipboard::{
    ClipboardImagePayload, copy_image_bytes, copy_text, decode_png_to_rgba, read_external_paths,
    read_image, read_image_as_png, read_image_async, read_text,
};
pub use lifecycle::{
    APP_IDENTIFIER, APP_NAME, DesktopOs, apply_quit_mode, current_os, effective_quit_mode,
    hide_all_windows_to_tray, hide_window_to_tray, install_app_identity, install_reopen_handler,
    install_window_close_policy, restore_or_focus_window, should_hide_on_close,
    should_show_tray_residency_setting, sync_lifecycle_with_preferences,
};
pub use menus::{
    AboutCatmos, CloseWindow, FindInChat, HideApp, MinimizeWindow, NewConversation, NextChannel,
    OpenCommandPalette, OpenSettings, OpenWorkspaceModal, PreviousChannel, QuitApp, ShortcutEntry,
    ToggleInspector, ToggleSidebar, ToggleUnreadChats, build_app_menus, build_key_bindings_for_os,
    build_navigation_key_bindings, install_menus, shortcut_cheatsheet,
};
pub use notifications::{
    DEFAULT_OPEN_ACTION_ID, HIDDEN_PREVIEW_BODY, NotificationRouter, OptionalWindow,
    is_conversation_muted,
};
pub use tray::{
    TRAY_AUTOSAVE_NAME, TRAY_ICON_ID, TRAY_MENU_HIDE_ID, TRAY_MENU_QUIT_ID, TRAY_MENU_SHOW_ID,
    TrayAction, TrayAvailability, TrayController, action_for_menu_id, action_for_tray_event,
    format_tray_tooltip, format_unread_badge, render_tray_icon_rgba,
};
