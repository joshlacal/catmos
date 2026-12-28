//! Native desktop menu bar (Application / File / Edit / View / Window) and cross-platform
//! GPUI keyboard action definitions (`Cmd/Ctrl+K`, `Cmd/Ctrl+N`, `Cmd/Ctrl+,`, `Cmd/Ctrl+B`,
//! `Cmd/Ctrl+I`, `Cmd/Ctrl+Q`).

use gpui::{App, KeyBinding, Menu, MenuItem, OperatingSystem, OsAction, SystemMenuType, actions};
use gpui_kit::base::input::{Copy, Cut, Paste, Redo, Search, SelectAll, Undo};

use crate::platform::lifecycle::{APP_NAME, DesktopOs};

actions!(
    catmos,
    [
        OpenCommandPalette,
        NewConversation,
        OpenSettings,
        ToggleSidebar,
        ToggleUnreadChats,
        FindInChat,
        ToggleInspector,
        PreviousChannel,
        NextChannel,
        OpenWorkspaceModal,
        QuitApp,
        CloseWindow,
        MinimizeWindow,
        HideApp,
        AboutCatmos,
    ]
);

/// Display entry for the Settings -> Shortcuts tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutEntry {
    pub label: &'static str,
    pub shortcut: &'static str,
}

/// Builds the OS-specific global GPUI [`KeyBinding`] table (`cmd-*` on macOS, `ctrl-*` on
/// Linux/Windows).
pub fn build_key_bindings_for_os(os: DesktopOs) -> Vec<KeyBinding> {
    match os {
        OperatingSystem::Mac => vec![
            KeyBinding::new("cmd-f", Search, None),
            KeyBinding::new("cmd-alt-f", FindInChat, None),
            KeyBinding::new("cmd-shift-f", ToggleUnreadChats, None),
            KeyBinding::new("cmd-k", OpenCommandPalette, None),
            KeyBinding::new("cmd-n", NewConversation, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("cmd-b", ToggleSidebar, None),
            KeyBinding::new("cmd-i", ToggleInspector, None),
            KeyBinding::new("cmd-q", QuitApp, None),
            KeyBinding::new("cmd-w", CloseWindow, None),
            KeyBinding::new("cmd-m", MinimizeWindow, None),
            KeyBinding::new("cmd-h", HideApp, None),
        ],
        _ => vec![
            KeyBinding::new("ctrl-f", Search, None),
            KeyBinding::new("ctrl-alt-f", FindInChat, None),
            KeyBinding::new("ctrl-shift-f", ToggleUnreadChats, None),
            KeyBinding::new("ctrl-k", OpenCommandPalette, None),
            KeyBinding::new("ctrl-n", NewConversation, None),
            KeyBinding::new("ctrl-,", OpenSettings, None),
            KeyBinding::new("ctrl-b", ToggleSidebar, None),
            KeyBinding::new("ctrl-i", ToggleInspector, None),
            KeyBinding::new("ctrl-q", QuitApp, None),
            KeyBinding::new("ctrl-w", CloseWindow, None),
        ],
    }
}

/// Cross-platform channel & conversation walking shortcuts (`Alt+Up` / `Alt+Down`).
pub fn build_navigation_key_bindings() -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("alt-up", PreviousChannel, None),
        KeyBinding::new("alt-down", NextChannel, None),
    ]
}

/// Builds the native application menu hierarchy (Application, File, Edit, View, Window).
pub fn build_app_menus(os: DesktopOs) -> Vec<Menu> {
    let mut app_items = vec![
        MenuItem::action("About Catmos", AboutCatmos),
        MenuItem::separator(),
        MenuItem::action("Settings…", OpenSettings),
        MenuItem::separator(),
    ];

    if os == OperatingSystem::Mac {
        app_items.push(MenuItem::os_submenu("Services", SystemMenuType::Services));
        app_items.push(MenuItem::separator());
        app_items.push(MenuItem::action("Hide Catmos", HideApp));
        app_items.push(MenuItem::separator());
    }

    app_items.push(MenuItem::action("Quit Catmos", QuitApp));

    let app_menu = Menu::new(APP_NAME).items(app_items);

    let file_menu = Menu::new("File").items([
        MenuItem::action("New Conversation", NewConversation),
        MenuItem::action("Command Palette…", OpenCommandPalette),
        MenuItem::separator(),
        MenuItem::action("Close Window", CloseWindow),
    ]);

    let edit_menu = Menu::new("Edit").items([
        MenuItem::os_action("Undo", Undo, OsAction::Undo),
        MenuItem::os_action("Redo", Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action("Cut", Cut, OsAction::Cut),
        MenuItem::os_action("Copy", Copy, OsAction::Copy),
        MenuItem::os_action("Paste", Paste, OsAction::Paste),
        MenuItem::separator(),
        MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
    ]);

    let view_menu = Menu::new("View").items([
        MenuItem::action("Find Chats", Search),
        MenuItem::action("Find in Chat", FindInChat),
        MenuItem::action("Toggle Unread Chats", ToggleUnreadChats),
        MenuItem::separator(),
        MenuItem::action("Toggle Sidebar", ToggleSidebar),
        MenuItem::action("Toggle Inspector", ToggleInspector),
        MenuItem::separator(),
        MenuItem::action("Previous Channel", PreviousChannel),
        MenuItem::action("Next Channel", NextChannel),
        MenuItem::separator(),
        MenuItem::action("Command Palette…", OpenCommandPalette),
    ]);

    let window_menu = Menu::new("Window").items([
        MenuItem::action("Minimize", MinimizeWindow),
        MenuItem::action("Close Window", CloseWindow),
    ]);

    vec![app_menu, file_menu, edit_menu, view_menu, window_menu]
}

/// Returns human-readable keyboard shortcut entries for the given desktop OS.
pub fn shortcut_cheatsheet(os: DesktopOs) -> Vec<ShortcutEntry> {
    if os == OperatingSystem::Mac {
        vec![
            ShortcutEntry {
                label: "Find Chats",
                shortcut: "⌘F",
            },
            ShortcutEntry {
                label: "Find in Chat",
                shortcut: "⌥⌘F",
            },
            ShortcutEntry {
                label: "Toggle Unread Chats",
                shortcut: "⇧⌘F",
            },
            ShortcutEntry {
                label: "Bluemoji in Message Field",
                shortcut: "⇧⌘E",
            },
            ShortcutEntry {
                label: "Command Palette",
                shortcut: "⌘K",
            },
            ShortcutEntry {
                label: "Previous Channel",
                shortcut: "⌥↑",
            },
            ShortcutEntry {
                label: "Next Channel",
                shortcut: "⌥↓",
            },
            ShortcutEntry {
                label: "New Conversation",
                shortcut: "⌘N",
            },
            ShortcutEntry {
                label: "Settings",
                shortcut: "⌘,",
            },
            ShortcutEntry {
                label: "Toggle Sidebar",
                shortcut: "⌘B",
            },
            ShortcutEntry {
                label: "Toggle Inspector",
                shortcut: "⌘I",
            },
            ShortcutEntry {
                label: "Close Window",
                shortcut: "⌘W",
            },
            ShortcutEntry {
                label: "Quit Catmos",
                shortcut: "⌘Q",
            },
        ]
    } else {
        vec![
            ShortcutEntry {
                label: "Find Chats",
                shortcut: "Ctrl+F",
            },
            ShortcutEntry {
                label: "Find in Chat",
                shortcut: "Ctrl+Alt+F",
            },
            ShortcutEntry {
                label: "Toggle Unread Chats",
                shortcut: "Ctrl+Shift+F",
            },
            ShortcutEntry {
                label: "Bluemoji in Message Field",
                shortcut: "Ctrl+Shift+E",
            },
            ShortcutEntry {
                label: "Command Palette",
                shortcut: "Ctrl+K",
            },
            ShortcutEntry {
                label: "Previous Channel",
                shortcut: "Alt+Up",
            },
            ShortcutEntry {
                label: "Next Channel",
                shortcut: "Alt+Down",
            },
            ShortcutEntry {
                label: "New Conversation",
                shortcut: "Ctrl+N",
            },
            ShortcutEntry {
                label: "Settings",
                shortcut: "Ctrl+,",
            },
            ShortcutEntry {
                label: "Toggle Sidebar",
                shortcut: "Ctrl+B",
            },
            ShortcutEntry {
                label: "Toggle Inspector",
                shortcut: "Ctrl+I",
            },
            ShortcutEntry {
                label: "Close Window",
                shortcut: "Ctrl+W",
            },
            ShortcutEntry {
                label: "Quit Catmos",
                shortcut: "Ctrl+Q",
            },
        ]
    }
}

/// Installs native menus, OS-appropriate keyboard bindings, and default global Quit/Hide handlers.
pub fn install_menus(cx: &mut App) {
    let os = cx.platform_info().os;
    cx.bind_keys(build_key_bindings_for_os(os));
    cx.bind_keys(build_navigation_key_bindings());
    cx.set_menus(build_app_menus(os));

    cx.on_action(|_: &QuitApp, cx| {
        cx.quit();
    });

    #[cfg(not(test))]
    if os == OperatingSystem::Mac {
        cx.on_action(|_: &HideApp, cx| {
            cx.hide();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{OperatingSystem, OwnedMenuItem, TestAppContext};
    use std::cell::Cell;
    use std::rc::Rc;

    #[gpui::test]
    async fn menus_install_native_bar_and_dispatch_actions(cx: &mut TestAppContext) {
        let palette_hits = Rc::new(Cell::new(0usize));
        let new_convo_hits = Rc::new(Cell::new(0usize));
        let settings_hits = Rc::new(Cell::new(0usize));
        let sidebar_hits = Rc::new(Cell::new(0usize));
        let inspector_hits = Rc::new(Cell::new(0usize));

        cx.update(|cx| {
            install_menus(cx);

            let p = Rc::clone(&palette_hits);
            cx.on_action(move |_: &OpenCommandPalette, _cx| p.set(p.get() + 1));
            let n = Rc::clone(&new_convo_hits);
            cx.on_action(move |_: &NewConversation, _cx| n.set(n.get() + 1));
            let s = Rc::clone(&settings_hits);
            cx.on_action(move |_: &OpenSettings, _cx| s.set(s.get() + 1));
            let sb = Rc::clone(&sidebar_hits);
            cx.on_action(move |_: &ToggleSidebar, _cx| sb.set(sb.get() + 1));
            let ins = Rc::clone(&inspector_hits);
            cx.on_action(move |_: &ToggleInspector, _cx| ins.set(ins.get() + 1));
        });

        let menus = cx
            .update(|cx| cx.get_menus())
            .expect("menus must be installed");
        let names: Vec<String> = menus.iter().map(|m| m.name.to_string()).collect();
        assert_eq!(names, vec!["Catmos", "File", "Edit", "View", "Window"]);

        let edit_menu = &menus[2];
        let edit_labels: Vec<&str> = edit_menu
            .items
            .iter()
            .filter_map(|item| match item {
                OwnedMenuItem::Action { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert!(edit_labels.contains(&"Undo"));
        assert!(edit_labels.contains(&"Copy"));
        assert!(edit_labels.contains(&"Paste"));
        assert!(edit_labels.contains(&"Select All"));

        cx.update(|cx| {
            cx.dispatch_action(&OpenCommandPalette);
            cx.dispatch_action(&NewConversation);
            cx.dispatch_action(&OpenSettings);
            cx.dispatch_action(&ToggleSidebar);
            cx.dispatch_action(&ToggleInspector);
        });

        assert_eq!(palette_hits.get(), 1);
        assert_eq!(new_convo_hits.get(), 1);
        assert_eq!(settings_hits.get(), 1);
        assert_eq!(sidebar_hits.get(), 1);
        assert_eq!(inspector_hits.get(), 1);
    }

    #[test]
    fn keybindings_use_cmd_on_macos_and_ctrl_on_linux_and_windows() {
        let mac_bindings = build_key_bindings_for_os(OperatingSystem::Mac);
        assert!(mac_bindings.len() >= 6);
        for binding in &mac_bindings {
            let ks = &binding.keystrokes()[0];
            assert!(
                ks.modifiers().platform && !ks.modifiers().control,
                "macOS binding must use cmd modifier: {:?}",
                ks
            );
        }

        for os in [OperatingSystem::Linux, OperatingSystem::Windows] {
            let bindings = build_key_bindings_for_os(os);
            assert!(bindings.len() >= 6);
            for binding in &bindings {
                let ks = &binding.keystrokes()[0];
                assert!(
                    ks.modifiers().control && !ks.modifiers().platform,
                    "{os:?} binding must use ctrl modifier: {:?}",
                    ks
                );
            }
        }

        let mac_sheet = shortcut_cheatsheet(OperatingSystem::Mac);
        let linux_sheet = shortcut_cheatsheet(OperatingSystem::Linux);
        for shortcut in ["⌘F", "⌥⌘F", "⇧⌘F", "⇧⌘E", "⌘K"] {
            assert!(mac_sheet.iter().any(|e| e.shortcut == shortcut));
        }
        for shortcut in ["Ctrl+F", "Ctrl+Alt+F", "Ctrl+Shift+F", "Ctrl+Shift+E"] {
            assert!(linux_sheet.iter().any(|e| e.shortcut == shortcut));
        }
        assert!(linux_sheet.iter().any(|e| e.shortcut == "Ctrl+K"));

        // macOS app menu includes Services submenu; Linux/Windows omit it.
        let mac_menus = build_app_menus(OperatingSystem::Mac);
        assert!(
            mac_menus[0]
                .items
                .iter()
                .any(|item| matches!(item, MenuItem::SystemMenu(_)))
        );
        let linux_menus = build_app_menus(OperatingSystem::Linux);
        assert!(
            !linux_menus[0]
                .items
                .iter()
                .any(|item| matches!(item, MenuItem::SystemMenu(_)))
        );
    }
}
