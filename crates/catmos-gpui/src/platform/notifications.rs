//! Native OS system notifications (`gpui::SystemNotification`), mute/preview filtering,
//! click-response routing, and `Window::request_attention`.
//!
//! ## Per-OS Caveats (GPUI 0.3)
//! - **Startup identity:** `cx.set_app_identity("blue.catbird.catmos", "Catmos")` MUST be called
//!   before posting notifications (Windows drops unpackaged toasts otherwise, and GPUI's
//!   `TestPlatform` silently ignores notifications without an identity).
//! - **macOS (`UNUserNotificationCenter`):** Requires running from a `.app` bundle carrying
//!   `CFBundleIdentifier` in `Info.plist`; unpackaged CLI binaries silently drop notifications.
//! - **Windows (`ToastNotificationManager`):** Tags are hashed to 16 hex chars, replacement and
//!   dismissal work, and XML sets `<audio silent="true"/>`.
//! - **Linux (`notify-rust 4` XDG D-Bus):** `dismiss_system_notification` is a no-op and tag
//!   replacement is not implemented in GPUI 0.3. `Window::request_attention()` sets `WM_HINTS`
//!   urgency on X11 and is a no-op on Linux Wayland in GPUI 0.3.

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::DesktopPreferences;
use gpui::{App, SharedString, SystemNotification, SystemNotificationResponse, Task, Window};

use crate::platform::lifecycle::{APP_NAME, restore_or_focus_window};
use crate::state::{AppRoute, AppStores};

const DEFAULT_DID_BUCKET: &str = "_default";

/// Replacement body used when `DesktopPreferences::notification_previews` is `false` or when the
/// incoming message preview is empty.
pub const HIDDEN_PREVIEW_BODY: &str = "New encrypted message";

/// Action button identifier recognized alongside body clicks (`action_id == None`).
pub const DEFAULT_OPEN_ACTION_ID: &str = "open";

fn normalize_bucket(did: Option<&str>) -> String {
    match did.map(str::trim).filter(|s| !s.is_empty()) {
        Some(did) => normalize_account_did(did).unwrap_or_else(|_| did.to_string()),
        None => DEFAULT_DID_BUCKET.to_string(),
    }
}

/// Returns whether `convo_id` is listed in `prefs.muted_by_did` for `active_did`.
///
/// When `active_did` is `Some`, checks that normalized DID bucket (matching
/// [`crate::state::PrefsState::is_muted`]). When `active_did` is `None`, checks `_default` and any
/// stored bucket so standalone preference checks work even without an installed `AppStores`.
pub fn is_conversation_muted(
    prefs: &DesktopPreferences,
    active_did: Option<&str>,
    convo_id: &str,
) -> bool {
    if let Some(did) = active_did.map(str::trim).filter(|s| !s.is_empty()) {
        let bucket = normalize_bucket(Some(did));
        return prefs
            .muted_by_did
            .get(&bucket)
            .is_some_and(|ids| ids.iter().any(|id| id == convo_id));
    }

    prefs
        .muted_by_did
        .get(DEFAULT_DID_BUCKET)
        .is_some_and(|ids| ids.iter().any(|id| id == convo_id))
        || prefs
            .muted_by_did
            .values()
            .any(|ids| ids.iter().any(|id| id == convo_id))
}

/// Accepts `&Window`, `&mut Window`, `Option<&Window>`, or `Option<&mut Window>` so callers from
/// both window-scoped callbacks and background `App` contexts can invoke
/// [`NotificationRouter::notify_incoming`] without boilerplate.
pub trait OptionalWindow<'a> {
    fn into_window(self) -> Option<&'a Window>;
}

impl<'a> OptionalWindow<'a> for &'a Window {
    fn into_window(self) -> Option<&'a Window> {
        Some(self)
    }
}

impl<'a> OptionalWindow<'a> for &'a mut Window {
    fn into_window(self) -> Option<&'a Window> {
        Some(&*self)
    }
}

impl<'a> OptionalWindow<'a> for Option<&'a Window> {
    fn into_window(self) -> Option<&'a Window> {
        self
    }
}

impl<'a> OptionalWindow<'a> for Option<&'a mut Window> {
    fn into_window(self) -> Option<&'a Window> {
        self.map(|w| &*w)
    }
}

/// Routes native OS notifications and user-attention requests for incoming messages.
pub struct NotificationRouter;

impl NotificationRouter {
    /// Installs the `App::on_system_notification_response` callback, focusing the window and
    /// invoking `on_open_convo(conversation_id, cx)` when the notification body (`action_id == None`)
    /// or `"open"` action button is activated.
    pub fn install<F>(cx: &App, mut on_open_convo: F)
    where
        F: FnMut(String, &mut App) + 'static,
    {
        cx.on_system_notification_response(
            move |response: SystemNotificationResponse, cx: &mut App| {
                let is_open_response = response.action_id.is_none()
                    || response.action_id.as_deref() == Some(DEFAULT_OPEN_ACTION_ID);
                if !is_open_response || response.tag.is_empty() {
                    return;
                }

                let convo_id = response.tag.to_string();
                let _ = restore_or_focus_window(cx);
                on_open_convo(convo_id, cx);
            },
        );
    }

    /// Convenience installer wiring notification clicks directly to [`AppStores`]: focuses the
    /// window, switches to [`AppRoute::Workspace`] when signed in, selects the tagged conversation
    /// in `ConversationStore`, and dismisses delivered notifications for that conversation.
    pub fn install_with_stores(cx: &App) {
        Self::install(cx, |convo_id, cx| {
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
            Self::dismiss_conversation(cx, &convo_id).detach();
        });
    }

    /// Evaluates whether an incoming message should trigger a system notification and attention
    /// request given preferences, mute state, and focus state.
    pub fn should_notify(
        convo_id: &str,
        is_muted: bool,
        is_focused: bool,
        prefs: &DesktopPreferences,
        active_did: Option<&str>,
    ) -> bool {
        if convo_id.trim().is_empty() || !prefs.notifications_enabled || is_focused {
            return false;
        }
        if is_muted || is_conversation_muted(prefs, active_did, convo_id) {
            return false;
        }
        true
    }

    /// Posts an OS [`SystemNotification`] tagged with `convo_id` and calls
    /// [`Window::request_attention`] when a window is provided and unfocused.
    ///
    /// Returns `true` if a notification was posted and `false` if suppressed by
    /// `prefs.notifications_enabled == false`, `is_muted`, `prefs.muted_by_did`, or `is_focused`.
    #[allow(clippy::too_many_arguments)]
    pub fn notify_incoming<'a>(
        cx: &App,
        window: impl OptionalWindow<'a>,
        convo_id: &str,
        title: &str,
        body: &str,
        is_muted: bool,
        is_focused: bool,
        prefs: &DesktopPreferences,
    ) -> bool {
        let active_did = AppStores::try_global(cx)
            .and_then(|stores| stores.prefs.read(cx).active_did().map(ToOwned::to_owned));
        Self::notify_incoming_for_did(
            cx,
            window,
            active_did.as_deref(),
            convo_id,
            title,
            body,
            is_muted,
            is_focused,
            prefs,
        )
    }

    /// Account-explicit variant of [`Self::notify_incoming`] for callers passing the active DID
    /// directly without reading [`AppStores`].
    #[allow(clippy::too_many_arguments)]
    pub fn notify_incoming_for_did<'a>(
        cx: &App,
        window: impl OptionalWindow<'a>,
        active_did: Option<&str>,
        convo_id: &str,
        title: &str,
        body: &str,
        is_muted: bool,
        is_focused: bool,
        prefs: &DesktopPreferences,
    ) -> bool {
        if !Self::should_notify(convo_id, is_muted, is_focused, prefs, active_did) {
            return false;
        }

        let resolved_title = match title.trim() {
            "" => APP_NAME,
            non_empty => non_empty,
        };
        let resolved_body = if prefs.notification_previews {
            match body.trim() {
                "" => HIDDEN_PREVIEW_BODY,
                non_empty => non_empty,
            }
        } else {
            HIDDEN_PREVIEW_BODY
        };

        cx.show_system_notification(SystemNotification {
            tag: SharedString::from(convo_id.to_string()),
            title: SharedString::from(resolved_title.to_string()),
            body: SharedString::from(resolved_body.to_string()),
            actions: Vec::new(),
        });

        // Request OS user attention when the window exists and is not currently active.
        // Note: on Linux Wayland, GPUI 0.3 `Window::request_attention()` is a no-op; on X11 it
        // sets `WM_HINTS` urgency, on Windows it calls `FlashWindowEx`, and on macOS it triggers
        // `NSRequestUserAttentionType::InformationalRequest`.
        if let Some(window) = window.into_window()
            && !window.is_window_active()
        {
            window.request_attention();
        }

        true
    }

    /// Dismisses any delivered notification tagged with `convo_id`.
    ///
    /// Note: On Linux (`notify-rust` in GPUI 0.3), `dismiss_system_notification` is a best-effort
    /// no-op.
    pub fn dismiss_conversation(cx: &App, convo_id: &str) -> Task<()> {
        cx.dismiss_system_notification(convo_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::lifecycle::install_app_identity;
    use crate::state::{AppRoute, AppStores};
    use catmos_desktop_core::{AuthResponse, BrowserOpener, Conversation, DesktopEngine};
    use gpui::{
        AppContext, Context, Empty, IntoElement, Render, SystemNotificationResponse,
        TestAppContext, Window, WindowAppearance,
    };
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    struct DummyView;
    impl Render for DummyView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            Empty
        }
    }

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn notification_router_respects_mute_preview_and_routes_click_to_conversation(
        cx: &mut TestAppContext,
    ) {
        let opened: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let opened_cb = Rc::clone(&opened);

        cx.update(|cx| {
            install_app_identity(cx);
            NotificationRouter::install(cx, move |convo_id, _cx| {
                opened_cb.borrow_mut().push(convo_id);
            });
        });

        let window_handle = cx.add_window(|_window, _cx| DummyView);
        let any_window: gpui::AnyWindowHandle = window_handle.into();

        // 1. Muted conversation (explicit flag) posts 0 notifications.
        let mut prefs = DesktopPreferences::default();
        let posted = cx
            .update_window(any_window, |_, window, cx| {
                NotificationRouter::notify_incoming(
                    cx,
                    window,
                    "convo-muted",
                    "Alice",
                    "Secret message",
                    true,
                    false,
                    &prefs,
                )
            })
            .unwrap();
        assert!(!posted);
        assert!(cx.shown_system_notifications().is_empty());

        // 2. Muted conversation via prefs.muted_by_did posts 0 notifications.
        prefs
            .muted_by_did
            .insert("_default".to_string(), vec!["convo-pref-muted".to_string()]);
        let posted = cx
            .update_window(any_window, |_, window, cx| {
                NotificationRouter::notify_incoming(
                    cx,
                    window,
                    "convo-pref-muted",
                    "Alice",
                    "Secret message",
                    false,
                    false,
                    &prefs,
                )
            })
            .unwrap();
        assert!(!posted);
        assert!(cx.shown_system_notifications().is_empty());

        // 3. Notifications disabled globally posts 0 notifications.
        prefs.notifications_enabled = false;
        let posted = cx
            .update_window(any_window, |_, window, cx| {
                NotificationRouter::notify_incoming(
                    cx, window, "convo-1", "Alice", "Hello", false, false, &prefs,
                )
            })
            .unwrap();
        assert!(!posted);
        assert!(cx.shown_system_notifications().is_empty());

        // 4. Focused conversation posts 0 notifications.
        prefs.notifications_enabled = true;
        let posted = cx
            .update_window(any_window, |_, window, cx| {
                NotificationRouter::notify_incoming(
                    cx, window, "convo-1", "Alice", "Hello", false, true, &prefs,
                )
            })
            .unwrap();
        assert!(!posted);
        assert!(cx.shown_system_notifications().is_empty());

        // 5. Previews disabled replaces body with HIDDEN_PREVIEW_BODY ("New encrypted message").
        prefs.notification_previews = false;
        let posted = cx
            .update_window(any_window, |_, window, cx| {
                NotificationRouter::notify_incoming(
                    cx,
                    window,
                    "convo-private",
                    "Alice",
                    "Top secret payload",
                    false,
                    false,
                    &prefs,
                )
            })
            .unwrap();
        assert!(posted);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].tag.as_ref(), "convo-private");
        assert_eq!(shown[0].title.as_ref(), "Alice");
        assert_eq!(shown[0].body.as_ref(), HIDDEN_PREVIEW_BODY);

        // 6. Previews enabled shows full message body and replaces same tag in delivered list.
        prefs.notification_previews = true;
        let posted = cx
            .update_window(any_window, |_, window, cx| {
                NotificationRouter::notify_incoming(
                    cx,
                    window,
                    "convo-private",
                    "Alice",
                    "Meet at 5pm",
                    false,
                    false,
                    &prefs,
                )
            })
            .unwrap();
        assert!(posted);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[1].body.as_ref(), "Meet at 5pm");
        assert_eq!(cx.delivered_system_notifications().len(), 1);

        // 6b. Background delivery with no open window (`None::<&Window>`) also works cleanly.
        let posted_bg = cx.update(|cx| {
            NotificationRouter::notify_incoming(
                cx,
                None::<&Window>,
                "convo-bg",
                "",
                "",
                false,
                false,
                &prefs,
            )
        });
        assert!(posted_bg);
        let shown = cx.shown_system_notifications();
        assert_eq!(shown[2].title.as_ref(), APP_NAME);
        assert_eq!(shown[2].body.as_ref(), HIDDEN_PREVIEW_BODY);

        // 7. Simulating notification body click focuses window and invokes on_open_convo(tag).
        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag: "convo-private".into(),
            action_id: None,
        });
        assert_eq!(opened.borrow().as_slice(), &["convo-private".to_string()]);
        assert_eq!(cx.update(|cx| cx.active_window()), Some(any_window));

        // 8. Unknown action_id does not route to open; "open" action_id does.
        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag: "convo-private".into(),
            action_id: Some("ignore_me".into()),
        });
        assert_eq!(opened.borrow().len(), 1);

        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag: "convo-other".into(),
            action_id: Some(DEFAULT_OPEN_ACTION_ID.into()),
        });
        assert_eq!(
            opened.borrow().as_slice(),
            &["convo-private".to_string(), "convo-other".to_string()]
        );

        // 9. Dismissing a conversation notification records dismissal in GPUI test platform.
        cx.update(|cx| {
            NotificationRouter::dismiss_conversation(cx, "convo-private").detach();
        });
        assert_eq!(
            cx.dismissed_system_notifications(),
            vec![gpui::SharedString::from("convo-private")]
        );
    }

    #[gpui::test]
    async fn notification_router_install_with_stores_selects_conversation_and_focuses_window(
        cx: &mut TestAppContext,
    ) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            install_app_identity(cx);
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            crate::theme::CatbirdTheme::init(
                cx,
                &DesktopPreferences::default(),
                WindowAppearance::Light,
            );
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:alice0000000000000000009".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: None,
                        granted_scopes: Vec::new(),
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![
                        Conversation {
                            id: "c1".to_string(),
                            group_id: "g1".to_string(),
                            display_name: "First".to_string(),
                            description: None,
                            members: vec![],
                            last_message: None,
                            last_message_at: None,
                            unread_count: 0,
                            is_group: false,
                            avatar_data_url: None,
                            conversation_kind: None,
                            workspace_binding: None,
                            post_policy: None,
                        },
                        Conversation {
                            id: "c2".to_string(),
                            group_id: "g2".to_string(),
                            display_name: "Second".to_string(),
                            description: None,
                            members: vec![],
                            last_message: None,
                            last_message_at: None,
                            unread_count: 2,
                            is_group: false,
                            avatar_data_url: None,
                            conversation_kind: None,
                            workspace_binding: None,
                            post_policy: None,
                        },
                    ],
                    cx,
                );
                c.select(Some("c1".to_string()), cx);
            });
            NotificationRouter::install_with_stores(cx);
            stores
        });

        let window_handle = cx.add_window(|_window, _cx| DummyView);

        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag: "c2".into(),
            action_id: None,
        });

        cx.update(|cx| {
            assert_eq!(
                stores.conversations.read(cx).selected_id.as_deref(),
                Some("c2")
            );
            assert_eq!(stores.ui.read(cx).route, AppRoute::Workspace);
        });
        assert_eq!(
            cx.update(|cx| cx.active_window()),
            Some(window_handle.into())
        );
    }
}
