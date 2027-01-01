//! End-to-end headless GPUI integration suite for Catmos desktop (Task 11).

use std::collections::HashMap;
use std::sync::Arc;

use catmos_desktop_core::{
    AuthResponse, Conversation, DecodedAudio, DesktopEngine, DesktopEvent, MemberRole, Message,
    QuarantineStateView, ReactionEvent, WorkspaceBindingStatus, WsConnectionStatus,
};
use catmos_gpui::app::{CatmosApp, init_app_globals};
use catmos_gpui::audio::AudioPlayerController;
use catmos_gpui::demo::{DemoConfig, DemoScreen};
use catmos_gpui::gif::GifPlayerManager;
use catmos_gpui::platform::{
    HideApp, NewConversation, NextChannel, OpenCommandPalette, OpenSettings, OpenWorkspaceModal,
    PreviousChannel, ToggleInspector, ToggleSidebar, TrayAvailability, TrayController,
};
use catmos_gpui::state::ui::WorkspaceModalTab;
use catmos_gpui::state::{
    ActiveModal, AppRoute, AppStores, ChatEnrollment, ChatEnrollmentState, SettingsTab,
    WorkspaceSelection, dispatch_desktop_event, reset_account_stores,
};
use catmos_gpui::theme::{AccentPalette, CatbirdTheme, ResolvedScheme, ThemeScheme};
use catmos_gpui::views::chat::{CachedChatImage, ChatImageCache};
use gpui::{Focusable, RenderImage, SystemNotificationResponse, TestAppContext, VisualTestContext};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

fn sample_user() -> AuthResponse {
    AuthResponse {
        did: "did:plc:self00000000000000000001".to_string(),
        handle: "self.bsky.social".to_string(),
        display_name: Some("Self".to_string()),
        avatar: None,
        granted_scopes: Vec::new(),
        approving_member_did: None,
    }
}

fn sample_conversations() -> Vec<Conversation> {
    vec![
        Conversation {
            id: "c1".to_string(),
            group_id: "g1".to_string(),
            display_name: "Catbird Lounge".to_string(),
            description: Some("Core E2EE team".to_string()),
            members: vec![
                "did:plc:self00000000000000000001".to_string(),
                "did:plc:alice0000000000000000002".to_string(),
            ],
            last_message: Some("Hello world".to_string()),
            last_message_at: Some("2026-12-23T12:00:00Z".to_string()),
            unread_count: 0,
            is_group: true,
            avatar_data_url: None,
            conversation_kind: None,
            workspace_binding: None,
            post_policy: None,
        },
        Conversation {
            id: "c2".to_string(),
            group_id: "g2".to_string(),
            display_name: "Bob".to_string(),
            description: None,
            members: vec![
                "did:plc:self00000000000000000001".to_string(),
                "did:plc:bob000000000000000000003".to_string(),
            ],
            last_message: Some("Ping".to_string()),
            last_message_at: Some("2026-12-23T11:55:00Z".to_string()),
            unread_count: 0,
            is_group: false,
            avatar_data_url: None,
            conversation_kind: None,
            workspace_binding: None,
            post_policy: None,
        },
    ]
}

fn sample_message(id: &str, cid: &str, sender: &str, content: &str, seq: u64) -> Message {
    Message {
        id: id.to_string(),
        conversation_id: cid.to_string(),
        sender_did: sender.to_string(),
        sender_handle: "peer.bsky.social".to_string(),
        content: content.to_string(),
        timestamp: format!("2026-12-23T12:00:{seq:02}Z"),
        sequence_number: seq,
        status: "delivered".to_string(),
        is_own: Some(sender == "did:plc:self00000000000000000001"),
        message_type: "text".to_string(),
        image: None,
        audio: None,
        audio_attachment: None,
        embed: None,
        reaction: None,
        reactions: HashMap::new(),
        collapsed_by_local_block: false,
    }
}

fn boot_headless_app(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    gpui::Entity<CatmosApp>,
    &mut VisualTestContext,
) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = DesktopEngine::new_isolated(tmp.path().to_path_buf());

    cx.update(|cx| {
        // The demo matrix opens several windows in one app. Replacing the runtime
        // here would synchronously join workers from the previous window.
        if catmos_gpui::runtime::try_handle(cx).is_none() {
            catmos_gpui::runtime::init(cx);
        }
        gpui_kit::init(cx);
        init_app_globals(cx, engine, true);
    });

    let (app_view, visual_cx) =
        cx.add_window_view(|window, cx| CatmosApp::new_with_auto_restore(window, cx, false));
    (tmp, app_view, visual_cx)
}

#[gpui::test]
async fn app_routes_auth_to_welcome_to_workspace_and_handles_notification_click(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let (_tmp, app_view, visual_cx) = boot_headless_app(cx);

    // 1. Initial route is Auth (ctl #2: no opt-in, no DB touched).
    assert_eq!(
        app_view.read_with(visual_cx, |v, cx| v.resolved_route(cx)),
        AppRoute::Auth
    );

    // 2. OAuthSignedIn routes a non-opted-in account to Welcome.
    visual_cx.update(|_window, cx| {
        dispatch_desktop_event(DesktopEvent::OAuthSignedIn(sample_user()), cx);
        let enrollment = AppStores::global(cx).enrollment.clone();
        enrollment.update(cx, |e, cx| {
            e.set(
                ChatEnrollment {
                    did: sample_user().did,
                    state: ChatEnrollmentState::Active,
                    first_device: true,
                    protected: true,
                    ..Default::default()
                },
                cx,
            );
        });
    });
    assert_eq!(
        app_view.read_with(visual_cx, |v, cx| v.resolved_route(cx)),
        AppRoute::Welcome
    );
    visual_cx.refresh().unwrap();

    // 3. Completing Welcome transitions to Workspace (3-pane shell).
    visual_cx.update(|_window, cx| {
        let stores = AppStores::global(cx).clone();
        stores.prefs.update(cx, |p, cx| {
            let _ = p.set_welcome_completed(&sample_user().did, true, cx);
        });
        stores
            .ui
            .update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
        stores.conversations.update(cx, |c, cx| {
            c.set_conversations(sample_conversations(), cx);
            c.select(Some("c1".to_string()), cx);
            c.set_connection_status(WsConnectionStatus::Connected, cx);
        });
        stores.messages.update(cx, |m, cx| {
            m.set_messages(
                "c1".to_string(),
                vec![sample_message(
                    "m1",
                    "c1",
                    "did:plc:alice0000000000000000002",
                    "Welcome to Lounge",
                    1,
                )],
                false,
                cx,
            );
            m.set_messages(
                "c2".to_string(),
                vec![sample_message(
                    "m2",
                    "c2",
                    "did:plc:bob000000000000000000003",
                    "Ping",
                    1,
                )],
                false,
                cx,
            );
        });
    });
    assert_eq!(
        app_view.read_with(visual_cx, |v, cx| v.resolved_route(cx)),
        AppRoute::Workspace
    );
    visual_cx.refresh().unwrap();

    // 4. Incoming message on non-selected conversation c2 posts a SystemNotification.
    visual_cx.update(|_window, cx| {
        dispatch_desktop_event(
            DesktopEvent::IncomingMessage(sample_message(
                "m3",
                "c2",
                "did:plc:bob000000000000000000003",
                "Secret encrypted ping",
                2,
            )),
            cx,
        );
    });
    let shown = visual_cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].tag.as_ref(), "c2");
    assert_eq!(shown[0].body.as_ref(), "Secret encrypted ping");

    // 5. Clicking the notification selects conversation c2 and activates the window.
    visual_cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "c2".into(),
        action_id: None,
    });
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone()),
        Some("c2".to_string())
    );
    visual_cx.refresh().unwrap();
}

#[gpui::test]
async fn workspace_actions_command_palette_inspector_settings_backup_and_themes(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let (_tmp, app_view, visual_cx) = boot_headless_app(cx);

    visual_cx.update(|window, cx| {
        let stores = AppStores::global(cx).clone();
        stores
            .auth
            .update(cx, |a, cx| a.set_user(sample_user(), cx));
        stores.prefs.update(cx, |p, cx| {
            p.set_active_did(Some(sample_user().did), cx);
            let _ = p.set_welcome_completed(&sample_user().did, true, cx);
        });
        stores
            .ui
            .update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
        stores.conversations.update(cx, |c, cx| {
            c.set_conversations(sample_conversations(), cx);
            c.select(Some("c1".to_string()), cx);
        });
        stores.messages.update(cx, |m, cx| {
            m.set_messages(
                "c1".to_string(),
                vec![sample_message(
                    "m1",
                    "c1",
                    "did:plc:alice0000000000000000002",
                    "First",
                    1,
                )],
                false,
                cx,
            );
            m.set_messages(
                "c2".to_string(),
                vec![sample_message(
                    "m-target",
                    "c2",
                    "did:plc:bob000000000000000000003",
                    "Jump target",
                    2,
                )],
                false,
                cx,
            );
        });
        stores.quarantine.update(cx, |q, cx| {
            q.set_quarantine(
                "c1".to_string(),
                QuarantineStateView {
                    reason_tag: "fork_detected".to_string(),
                    since_ms: 1_734_950_000_000,
                    suspected_dids: vec![],
                },
                cx,
            );
        });
        // Focus root CatmosApp so dispatched actions route cleanly through it.
        let fh = app_view.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    });
    visual_cx.refresh().unwrap();

    // Open CommandPalette via action (Cmd/Ctrl+K) and jump to message in c2.
    visual_cx.dispatch_action(OpenCommandPalette);
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
        ActiveModal::CommandPalette
    );
    visual_cx.refresh().unwrap();

    let workspace = app_view.read_with(visual_cx, |app, _| app.workspace_view().clone());
    workspace.update_in(visual_cx, |ws, _window, cx| {
        ws.jump_to_message("c2".to_string(), "m-target".to_string(), cx);
    });
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone()),
        Some("c2".to_string())
    );
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx)
            .messages
            .read(cx)
            .highlight_message_id
            .clone()),
        Some("m-target".to_string())
    );
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
        ActiveModal::None
    );

    // Toggle Sidebar & Inspector via actions.
    visual_cx.dispatch_action(ToggleSidebar);
    assert!(!visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).sidebar_open));
    visual_cx.dispatch_action(ToggleSidebar);
    assert!(visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).sidebar_open));

    visual_cx.dispatch_action(ToggleInspector);
    assert!(visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).inspector_open));
    visual_cx.refresh().unwrap();

    // Open NewConversation modal via action.
    visual_cx.dispatch_action(NewConversation);
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
        ActiveModal::NewConversation
    );
    visual_cx.refresh().unwrap();

    // Open Settings via action; TrayAvailability::Unavailable hides tray residency toggle.
    visual_cx.update(|_window, cx| {
        cx.set_global(TrayAvailability::Unavailable);
    });
    visual_cx.dispatch_action(OpenSettings);
    assert_eq!(
        visual_cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
        ActiveModal::Settings(SettingsTab::Appearance)
    );
    visual_cx.refresh().unwrap();
    let shows_tray = workspace.read_with(visual_cx, |ws, cx| {
        ws.settings_modal()
            .expect("settings modal mounted")
            .read(cx)
            .shows_tray_residency_toggle(cx)
    });
    assert!(!shows_tray);

    // Open BackupSettings modal and render cleanly.
    visual_cx.update(|_window, cx| {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.open_modal(ActiveModal::BackupSettings, cx));
    });
    visual_cx.refresh().unwrap();

    // Dispatching HideApp in headless mode must be a safe no-op (never panic `TestPlatform::hide`).
    visual_cx.dispatch_action(HideApp);

    // Cycle Light, Dim, and True Black themes cleanly.
    for (scheme, expected, accent) in [
        (
            ThemeScheme::Light,
            ResolvedScheme::Light,
            AccentPalette::Catbird,
        ),
        (ThemeScheme::Dim, ResolvedScheme::Dim, AccentPalette::Aurora),
        (
            ThemeScheme::TrueBlack,
            ResolvedScheme::TrueBlack,
            AccentPalette::Twilight,
        ),
    ] {
        visual_cx.update(|_window, cx| {
            let prefs = AppStores::global(cx).prefs.clone();
            prefs.update(cx, |p, cx| {
                p.set_scheme(scheme, cx);
                p.set_accent(accent, cx);
            });
            assert_eq!(CatbirdTheme::global(cx).resolved_scheme, expected);
            assert_eq!(CatbirdTheme::global(cx).accent, accent);
        });
        visual_cx.refresh().unwrap();
    }
}

#[gpui::test]
async fn workspace_conversation_switch_reaction_reply_and_sign_out_clears_all_caches(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let (_tmp, app_view, visual_cx) = boot_headless_app(cx);

    visual_cx.update(|_window, cx| {
        let stores = AppStores::global(cx).clone();
        stores
            .auth
            .update(cx, |a, cx| a.set_user(sample_user(), cx));
        stores
            .ui
            .update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
        stores.conversations.update(cx, |c, cx| {
            c.set_conversations(sample_conversations(), cx);
            c.select(Some("c1".to_string()), cx);
        });
        let m1 = sample_message(
            "m1",
            "c1",
            "did:plc:alice0000000000000000002",
            "Check this out",
            1,
        );
        stores.messages.update(cx, |m, cx| {
            m.set_messages("c1".to_string(), vec![m1.clone()], false, cx);
            m.set_reply_target("c1".to_string(), m1, cx);
        });

        // Reaction Add / Remove folds into MessageStore.
        dispatch_desktop_event(
            DesktopEvent::Reaction(ReactionEvent {
                conversation_id: "c1".to_string(),
                message_id: "m1".to_string(),
                sender_did: sample_user().did,
                emoji: "👍".to_string(),
                action: "add".to_string(),
            }),
            cx,
        );
        assert_eq!(
            stores.messages.read(cx).messages_for("c1")[0]
                .reactions
                .get("👍")
                .map(Vec::len),
            Some(1)
        );

        // Seed AudioPlayerController, GifPlayerManager, ChatImageCache, and TrayController.
        let audio = cx.global::<AudioPlayerController>().clone();
        audio
            .load_and_play(
                "voice-1".to_string(),
                DecodedAudio {
                    samples: Arc::new(vec![0.0f32; 4800]),
                    sample_rate: 48_000,
                    channels: 1,
                    duration_ms: 100,
                },
            )
            .expect("load voice clip");
        assert!(audio.is_cached("voice-1"));

        let gif = GifPlayerManager::global(cx).clone();
        assert!(gif.insert_cached_mp4(
            "https://media.tenor.com/demo.mp4".to_string(),
            bytes::Bytes::from_static(&[1, 2, 3, 4]),
        ));
        assert_eq!(gif.cache_bytes(), 4);

        let img_cache = ChatImageCache::global_or_init(cx);
        let render_img = Arc::new(RenderImage::new(SmallVec::from_elem(
            Frame::new(RgbaImage::new(4, 4)),
            1,
        )));
        img_cache.insert_image(
            "blob-1".to_string(),
            CachedChatImage {
                render_image: render_img,
                raw_bytes: vec![0u8; 64],
                content_type: "image/png".to_string(),
                width: 4,
                height: 4,
                byte_size: 64,
            },
        );
        assert!(img_cache.image_cache_bytes() > 0);
        cx.global::<TrayController>().set_unread(3);
    });
    visual_cx.refresh().unwrap();

    // Switching conversation evicts AudioPlayerController cache.
    visual_cx.update(|_window, cx| {
        let convos = AppStores::global(cx).conversations.clone();
        convos.update(cx, |c, cx| c.select(Some("c2".to_string()), cx));
    });
    visual_cx.refresh().unwrap();
    assert!(!visual_cx.read(|cx| cx.global::<AudioPlayerController>().is_cached("voice-1")));

    // Re-seed voice clip then sign out: all media caches & stores must clear.
    visual_cx.update(|_window, cx| {
        let audio = cx.global::<AudioPlayerController>().clone();
        audio
            .load_and_play(
                "voice-2".to_string(),
                DecodedAudio {
                    samples: Arc::new(vec![0.0f32; 4800]),
                    sample_rate: 48_000,
                    channels: 1,
                    duration_ms: 100,
                },
            )
            .expect("load voice-2");
        reset_account_stores(cx);
    });

    visual_cx.read(|cx| {
        assert!(!cx.global::<AudioPlayerController>().is_cached("voice-2"));
        assert_eq!(GifPlayerManager::global(cx).cache_bytes(), 0);
        assert_eq!(
            ChatImageCache::try_global(cx).unwrap().image_cache_bytes(),
            0
        );
        assert_eq!(AppStores::global(cx).ui.read(cx).route, AppRoute::Auth);
        assert!(
            AppStores::global(cx)
                .conversations
                .read(cx)
                .items
                .is_empty()
        );
    });
    assert_eq!(
        app_view.read_with(visual_cx, |v, cx| v.resolved_route(cx)),
        AppRoute::Auth
    );
    visual_cx.refresh().unwrap();
}

// GPUI only records element geometry in debug builds.
#[cfg(debug_assertions)]
fn show_demo(cx: &mut VisualTestContext, screen: DemoScreen, width: f32) {
    cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.)));
    cx.update(|_, cx| {
        DemoConfig {
            screen,
            scheme: ThemeScheme::Dim,
            accent: AccentPalette::Catbird,
            welcome_step: None,
        }
        .apply_to_stores(cx);
    });
    cx.refresh().unwrap();
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn unread_sidebar_filters_search_and_recovers_after_the_last_chat(cx: &mut TestAppContext) {
    use gpui::Modifiers;

    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspace, 960.);
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let sidebar = workspace.read_with(cx, |ws, _| ws.sidebar().clone());
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let bounds = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.refresh().unwrap();
    };

    click(cx, "sidebar-unread");
    assert!(cx.debug_bounds("sidebar-convo-demo-lounge").is_none());
    assert!(cx.debug_bounds("sidebar-convo-demo-ops").is_some());
    assert!(cx.debug_bounds("msg-bubble-demo-m1").is_some());
    cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.set_filter_query("Lounge", window, cx));
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-convo-demo-lounge").is_none());
    assert!(cx.debug_bounds("sidebar-convo-demo-ops").is_none());
    click(cx, "sidebar-show-all");
    assert!(cx.debug_bounds("sidebar-convo-demo-lounge").is_some());
    assert!(cx.debug_bounds("sidebar-convo-demo-ops").is_none());
    click(cx, "sidebar-unread");
    click(cx, "sidebar-clear-search");
    click(cx, "sidebar-convo-demo-alice");
    assert!(cx.debug_bounds("sidebar-convo-demo-alice").is_none());
    assert!(cx.debug_bounds("msg-bubble-demo-alice-text-1").is_some());
    click(cx, "sidebar-convo-demo-ops");
    assert!(cx.debug_bounds("sidebar-convo-demo-ops").is_none());
    click(cx, "sidebar-show-all");
    assert!(cx.debug_bounds("sidebar-convo-demo-lounge").is_some());
    assert!(cx.debug_bounds("sidebar-convo-demo-alice").is_some());
    cx.update(|_, cx| {
        let conversations = AppStores::global(cx).conversations.read(cx);
        assert_eq!(conversations.total_unread(), 0);
        assert_eq!(conversations.selected_id.as_deref(), Some("demo-ops"));
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn group_labels_render_above_the_first_bubble_and_stay_out_of_dms(cx: &mut TestAppContext) {
    use gpui::{Modifiers, px, size};

    cx.executor().allow_parking();
    let (_tmp, _app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspace, 1200.);
    let name = cx
        .debug_bounds("msg-sender-demo-m1")
        .expect("Alice above link");
    let first = cx.debug_bounds("msg-bubble-demo-m1").expect("link");
    let second = cx.debug_bounds("msg-bubble-demo-m1b").expect("follow-up");
    assert!(name.bottom() <= first.top());
    assert!(name.left() >= first.left() && name.left() < first.right());
    assert!(cx.debug_bounds("msg-sender-demo-m1b").is_none());
    assert_eq!(first.left(), second.left());
    assert_eq!(second.top() - first.bottom(), px(4.));
    assert!(cx.debug_bounds("msg-bubble-demo-m2").is_some());
    assert!(cx.debug_bounds("msg-sender-demo-m2").is_none());
    let bob = cx
        .debug_bounds("msg-sender-demo-m3")
        .expect("Bob above voice");
    assert!(bob.bottom() <= cx.debug_bounds("msg-bubble-demo-m3").unwrap().top());

    cx.simulate_resize(size(px(720.), px(620.)));
    cx.refresh().unwrap();
    let compact = cx
        .debug_bounds("msg-bubble-demo-m3")
        .expect("narrow voice note");
    assert!(compact.right() < px(720.));
    cx.simulate_mouse_move(compact.center(), None, Modifiers::none());
    cx.refresh().unwrap();
    let more = cx
        .debug_bounds("msg-action-more-demo-m3")
        .expect("compact controls");
    cx.simulate_click(more.center(), Modifiers::none());
    cx.refresh().unwrap();
    let bar = cx
        .debug_bounds("msg-actions-demo-m3")
        .expect("expanded controls");
    assert!(bar.top() >= cx.debug_bounds("msg-bubble-demo-m3").unwrap().bottom());

    let alice = cx.debug_bounds("sidebar-convo-demo-alice").unwrap();
    cx.simulate_click(alice.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("msg-bubble-demo-alice-text-1").is_some());
    assert!(cx.debug_bounds("msg-sender-demo-alice-text-1").is_none());
    assert!(cx.debug_bounds("msg-sender-demo-alice-text-2").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn narrow_details_keep_links_reply_attribution_and_failure_status_visible(
    cx: &mut TestAppContext,
) {
    use catmos_gpui::views::chat::format_reply_payload;
    use gpui::px;

    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Inspector, 720.);
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let composer = workspace.read_with(cx, |ws, _| ws.composer().clone());
    let initial = cx.debug_bounds("composer-input").unwrap();
    cx.update(|window, cx| {
        let stores = AppStores::global(cx).clone();
        let room = "demo-lounge";
        let mut link = stores.messages.read(cx).messages_for(room)[4].clone();
        link.content = format!("https://catbird.blue/{}", "long-segment-".repeat(18));
        link.embed = None;
        let mut reply = stores.messages.read(cx).messages_for(room)[6].clone();
        reply.content = format_reply_payload("Revisiting this on my laptop.", &link);
        reply.status = "failed".into();
        let mut author = stores
            .profiles
            .read(cx)
            .get(&link.sender_did)
            .unwrap()
            .clone();
        author.display_name = Some("A very long display name ".repeat(8));
        stores.profiles.update(cx, |p, cx| p.upsert(author, cx));
        stores.messages.update(cx, |m, cx| {
            m.set_messages(room.into(), vec![link, reply], false, cx)
        });
        composer.update(cx, |composer, cx| {
            composer.set_text("Line one\nLine two\nLine three", window, cx)
        });
    });
    cx.refresh().unwrap();

    let link = cx.debug_bounds("msg-link-demo-m1-0").expect("long link");
    let stamp = cx.debug_bounds("msg-stamp-demo-m1").unwrap();
    let name = cx.debug_bounds("msg-sender-demo-m1").unwrap();
    // With the 60px Column 1 Workspace Rail, the 400px chat stage spans [60px, 460px]
    // beside the 260px minimum-width Inspector at 720px viewport width.
    assert!(
        name.right() <= px(460.) && name.size.height <= px(18.),
        "{name:?}"
    );
    assert!(
        link.right() <= stamp.left() && stamp.right() <= px(460.),
        "{link:?} {stamp:?}"
    );

    let author = cx.debug_bounds("msg-reply-author-demo-m2").unwrap();
    let reply = cx.debug_bounds("msg-bubble-demo-m2").unwrap();
    let status = cx.debug_bounds("msg-failed-demo-m2").unwrap();
    let text = cx.debug_bounds("msg-text-demo-m2").unwrap();
    assert!(author.bottom() <= reply.top() && author.right() <= px(460.));
    assert!(text.right() <= status.left() && status.right() <= reply.right());
    let input = cx.debug_bounds("composer-input").unwrap();
    assert!(input.top() > reply.bottom());
    assert!(
        input.size.height > initial.size.height,
        "{initial:?} {input:?}"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn smallest_chat_keeps_voice_controls_clickable_during_playback(cx: &mut TestAppContext) {
    use gpui::{Modifiers, px};
    cx.executor().allow_parking();
    let (_tmp, _app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Inspector, 720.);
    let audio = cx.read(|cx| cx.global::<AudioPlayerController>().clone());
    audio
        .load_and_play(
            "demo-voice-blob".into(),
            DecodedAudio {
                samples: Arc::new(vec![0.0; 48_000]),
                sample_rate: 48_000,
                channels: 1,
                duration_ms: 1000,
            },
        )
        .unwrap();
    audio.seek_ratio(0.5);
    cx.refresh().unwrap();
    let player = cx.debug_bounds("msg-voice-demo-voice-blob").unwrap();
    let button = cx.debug_bounds("msg-voice-play-demo-voice-blob").unwrap();
    assert!(player.right() < px(400.));
    assert!(button.size.height >= px(44.) && button.size.width >= px(44.));
    assert!(audio.snapshot().is_playing);
    cx.simulate_click(button.center(), Modifiers::none());
    assert!(!audio.snapshot().is_playing);
    cx.simulate_click(button.center(), Modifiers::none());
    assert!(audio.snapshot().is_playing);
}

#[gpui::test]
async fn demo_mode_populates_deterministic_fixtures_for_all_screens_and_themes(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    for (screen, scheme) in [
        (DemoScreen::Auth, ThemeScheme::Light),
        (DemoScreen::Welcome, ThemeScheme::Dim),
        (DemoScreen::Workspace, ThemeScheme::Light),
        (DemoScreen::Workspaces, ThemeScheme::Dim),
        (DemoScreen::WorkspaceModal, ThemeScheme::Dim),
        (DemoScreen::Inspector, ThemeScheme::Dim),
        (DemoScreen::CommandPalette, ThemeScheme::TrueBlack),
        (
            DemoScreen::Settings(SettingsTab::Appearance),
            ThemeScheme::Dim,
        ),
        (DemoScreen::Backup, ThemeScheme::TrueBlack),
    ] {
        let (_tmp, app_view, visual_cx) = boot_headless_app(cx);
        let cfg = DemoConfig {
            screen,
            scheme,
            accent: AccentPalette::Catbird,
            welcome_step: None,
        };
        visual_cx.update(|_window, cx| {
            cfg.apply_to_stores(cx);
        });
        visual_cx.refresh().unwrap();

        let ws = app_view.read_with(visual_cx, |app, _| app.workspace_view().clone());
        match screen {
            DemoScreen::Inspector => {
                ws.read_with(visual_cx, |ws, cx| {
                    let inspector = ws.inspector().read(cx);
                    assert_eq!(inspector.members().len(), 3);
                    assert!(
                        inspector.members_error().is_none(),
                        "demo inspector must not show an unauthenticated members error"
                    );
                    assert!(
                        inspector.action_error().is_none(),
                        "demo inspector must not show an action error"
                    );
                });
            }
            DemoScreen::Backup => {
                ws.read_with(visual_cx, |ws, cx| {
                    let backup = ws
                        .backup_modal()
                        .expect("demo backup modal must be mounted")
                        .read(cx);
                    assert!(
                        backup.status().is_some_and(|s| s.archive_established),
                        "demo backup modal must display seeded archive_established status"
                    );
                    assert_eq!(backup.devices().len(), 2);
                    assert!(
                        backup.error_banner().is_none(),
                        "demo backup modal must not show an unauthenticated error banner"
                    );
                });
            }
            _ => {}
        }
    }
}

#[gpui::test]
async fn closed_window_notification_click_reopens_main_window_and_selects_conversation(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let tmp = tempfile::tempdir().expect("tempdir");
    let engine = DesktopEngine::new_isolated(tmp.path().to_path_buf());

    cx.update(|cx| {
        catmos_gpui::runtime::init(cx);
        gpui_kit::init(cx);
        init_app_globals(cx, engine, true);

        let stores = AppStores::global(cx).clone();
        stores
            .auth
            .update(cx, |a, cx| a.set_user(sample_user(), cx));
        stores.prefs.update(cx, |p, cx| {
            p.set_active_did(Some(sample_user().did), cx);
            let _ = p.set_welcome_completed(&sample_user().did, true, cx);
        });
        stores.conversations.update(cx, |c, cx| {
            c.set_conversations(sample_conversations(), cx);
            c.select(Some("c1".to_string()), cx);
        });
    });

    // No window is open (macOS Dock closed-window state under QuitMode::Explicit).
    assert_eq!(cx.update(|cx| cx.windows().len()), 0);

    // Incoming message while closed still posts an OS SystemNotification and updates unread count.
    cx.update(|cx| {
        dispatch_desktop_event(
            DesktopEvent::IncomingMessage(sample_message(
                "m-bg",
                "c2",
                "did:plc:bob000000000000000000003",
                "Message while Dock-idle",
                9,
            )),
            cx,
        );
    });
    assert_eq!(cx.shown_system_notifications().len(), 1);
    assert_eq!(
        cx.update(|cx| AppStores::global(cx).conversations.read(cx).total_unread()),
        1
    );

    // Clicking the notification selects c2, switches to Workspace, and reopens the main window.
    cx.simulate_system_notification_response(SystemNotificationResponse {
        tag: "c2".into(),
        action_id: None,
    });
    cx.run_until_parked();

    assert_eq!(
        cx.update(|cx| AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone()),
        Some("c2".to_string())
    );
    assert_eq!(
        cx.update(|cx| AppStores::global(cx).ui.read(cx).route),
        AppRoute::Workspace
    );
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
}

#[gpui::test]
async fn workspace_split_pane_widths_clamp_and_render_with_vibrancy(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, _app_view, visual_cx) = boot_headless_app(cx);

    visual_cx.update(|_window, cx| {
        let cfg = DemoConfig {
            screen: DemoScreen::Inspector,
            scheme: ThemeScheme::Dim,
            accent: AccentPalette::Catbird,
            welcome_step: None,
        };
        cfg.apply_to_stores(cx);
        CatbirdTheme::set_vibrancy_enabled(cx, true);
        assert!(CatbirdTheme::global(cx).vibrancy_enabled);

        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| {
            u.set_sidebar_width(120.0, cx);
            u.set_inspector_width(900.0, cx);
        });
        assert_eq!(
            ui.read(cx).sidebar_width,
            catmos_gpui::state::ui::MIN_SIDEBAR_WIDTH
        );
        assert_eq!(
            ui.read(cx).inspector_width,
            catmos_gpui::state::ui::MAX_INSPECTOR_WIDTH
        );

        ui.update(cx, |u, cx| {
            u.set_sidebar_width(340.0, cx);
            u.set_inspector_width(360.0, cx);
        });
        assert_eq!(ui.read(cx).sidebar_width, 340.0);
        assert_eq!(ui.read(cx).inspector_width, 360.0);
    });
    visual_cx.refresh().unwrap();

    // Verify reset_pane_widths restores defaults and empty workspace renders with vibrancy.
    visual_cx.update(|_window, cx| {
        let stores = AppStores::global(cx).clone();
        stores.ui.update(cx, |u, cx| u.reset_pane_widths(cx));
        assert_eq!(
            stores.ui.read(cx).sidebar_width,
            catmos_gpui::state::ui::DEFAULT_SIDEBAR_WIDTH
        );
        assert_eq!(
            stores.ui.read(cx).inspector_width,
            catmos_gpui::state::ui::DEFAULT_INSPECTOR_WIDTH
        );
        stores.conversations.update(cx, |c, cx| c.select(None, cx));
    });
    visual_cx.refresh().unwrap();
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn sidebar_keys_find_open_and_reset_on_account_change(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Inspector, 720.);
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let composer = workspace.read_with(cx, |ws, _| ws.composer().clone());
    let (find, toggle) = if cfg!(target_os = "macos") {
        ("cmd-f", "cmd-shift-f")
    } else {
        ("ctrl-f", "ctrl-shift-f")
    };

    assert!(cx.debug_bounds("sidebar-search-pill").is_none());
    cx.simulate_keystrokes(find);
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-search-pill").is_some());
    cx.simulate_input("Lounge");
    cx.simulate_keystrokes(toggle);
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-show-all").is_some());
    assert!(cx.debug_bounds("sidebar-clear-search").is_some());
    cx.simulate_keystrokes("escape down");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-convo-demo-ops").is_some());
    cx.update(|_, cx| {
        let conversations = AppStores::global(cx).conversations.read(cx);
        assert_eq!(conversations.selected_id.as_deref(), Some("demo-lounge"));
        assert_eq!(conversations.total_unread(), 7);
    });
    cx.simulate_keystrokes("up enter");
    cx.refresh().unwrap();
    cx.update(|window, cx| {
        let conversations = AppStores::global(cx).conversations.read(cx);
        assert_eq!(conversations.selected_id.as_deref(), Some("demo-alice"));
        assert_eq!(conversations.total_unread(), 5);
        assert!(composer.read(cx).is_input_focused(window, cx));
    });

    cx.simulate_keystrokes(find);
    cx.simulate_input("Lounge");
    cx.update(|_, cx| {
        let auth = AppStores::global(cx).auth.clone();
        auth.update(cx, |a, cx| a.set_waiting_for_oauth(false, cx));
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-clear-search").is_some());
    cx.update(|_, cx| {
        let auth = AppStores::global(cx).auth.clone();
        auth.update(cx, |a, cx| a.set_user(sample_user(), cx));
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-convo-demo-lounge").is_some());
    assert!(cx.debug_bounds("sidebar-convo-demo-ops").is_some());
    cx.update(|_, cx| {
        assert!(
            AppStores::global(cx)
                .conversations
                .read(cx)
                .filter_query
                .is_empty()
        )
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn opening_a_paused_chat_at_minimum_width_keeps_the_notice_in_the_chat(
    cx: &mut TestAppContext,
) {
    cx.executor().allow_parking();
    let (_tmp, _app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Inspector, 720.);
    cx.simulate_resize(gpui::size(gpui::px(720.), gpui::px(520.)));
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-shift-f"
    } else {
        "ctrl-shift-f"
    });
    cx.refresh().unwrap();
    cx.simulate_keystrokes("down enter");
    cx.refresh().unwrap();
    let notice = cx.debug_bounds("composer-quarantined-notice").unwrap();
    let text = cx.debug_bounds("composer-quarantined-text").unwrap();
    assert!(notice.left() > cx.debug_bounds("sidebar-search-pill").unwrap().right());
    assert!(text.left() >= notice.left() && text.right() <= notice.right());
    // The search box must give up focus even though this chat has no editor.
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| {
        let conversations = AppStores::global(cx).conversations.read(cx);
        assert_eq!(conversations.selected_id.as_deref(), Some("demo-ops"));
        assert_eq!(conversations.total_unread(), 2);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn chat_find_navigates_loaded_messages_and_restores_draft(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Inspector, 720.);
    cx.simulate_resize(gpui::size(gpui::px(720.), gpui::px(520.)));
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let composer = workspace.read_with(cx, |ws, _| ws.composer().clone());
    let list = workspace.read_with(cx, |ws, _| ws.message_list().clone());
    let find = if cfg!(target_os = "macos") {
        "cmd-alt-f"
    } else {
        "ctrl-alt-f"
    };
    cx.update(|window, cx| composer.update(cx, |v, cx| v.focus_input(window, cx)));
    cx.simulate_input("draft");
    cx.simulate_keystrokes(find);
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-search-pill").is_none());
    assert!(cx.debug_bounds("chat-find-bar").unwrap().right() <= gpui::px(460.));
    cx.simulate_input(" VoIcE ");
    cx.refresh().unwrap();
    // Open on the most recent hit, the audio transcript.
    assert!(cx.debug_bounds("chat-find-3-of-3").is_some());
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-1-of-3").is_some());
    assert!(cx.debug_bounds("msg-bubble-demo-lounge-text-1").is_some());
    cx.simulate_keystrokes("shift-enter");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-3-of-3").is_some());
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-1-of-3").is_some());
    let point = cx.debug_bounds("chat-find-next").unwrap().center();
    cx.simulate_click(point, gpui::Modifiers::none());
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-2-of-3").is_some());
    cx.update(|_, cx| {
        let messages = AppStores::global(cx).messages.clone();
        let mut older = messages.read(cx).messages_for("demo-lounge")[0].clone();
        older.sequence_number = 0;
        older.id = "earlier".into();
        messages.update(cx, |m, cx| {
            m.prepend_older_messages("demo-lounge", vec![older], true, cx)
        });
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-3-of-4").is_some());
    cx.simulate_keystrokes("escape");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-bar").is_none());
    cx.update(|window, cx| {
        assert!(composer.read(cx).is_input_focused(window, cx));
        assert_eq!(composer.read(cx).text(cx), "draft");
        assert!(list.read(cx).is_following_tail());
        assert!(!list.read(cx).is_loading_older());
        assert!(
            AppStores::global(cx)
                .messages
                .read(cx)
                .highlight_message_id
                .is_none()
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn chat_find_recovers_from_no_hits_and_drops_query_on_switch(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, _app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspace, 1200.);
    let open = |cx: &mut VisualTestContext| {
        let point = cx.debug_bounds("chat-find").unwrap().center();
        cx.simulate_click(point, gpui::Modifiers::none());
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("chat-find-bar").is_some());
    };
    open(cx);
    cx.simulate_input("senderDid");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-no-results").is_some());
    open(cx);
    cx.simulate_input("Native Bluesky");
    cx.refresh().unwrap();
    // The phrase appears in a local link preview, not the message body.
    assert!(cx.debug_bounds("chat-find-1-of-1").is_some());
    cx.update(|_, cx| {
        let conversations = AppStores::global(cx).conversations.clone();
        conversations.update(cx, |c, cx| c.select(Some("demo-alice".into()), cx));
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-bar").is_none());
    open(cx);
    assert!(cx.debug_bounds("chat-find-no-results").is_none());
    cx.simulate_input("GPUI");
    cx.update(|_, cx| {
        let auth = AppStores::global(cx).auth.clone();
        auth.update(cx, |a, cx| a.set_user(sample_user(), cx));
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-bar").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn chat_find_returns_to_same_row_after_older_messages_arrive(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspace, 960.);
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let list = workspace.read_with(cx, |ws, _| ws.message_list().clone());
    let mut first = cx.update(|_, cx| {
        let messages = AppStores::global(cx).messages.clone();
        let template = messages.read(cx).messages_for("demo-lounge")[0].clone();
        let thread = (1..=60)
            .map(|seq| {
                let mut row = template.clone();
                row.id = format!("row-{seq}");
                row.content = format!("Conversation message number {seq}");
                row.sequence_number = seq;
                row
            })
            .collect();
        messages.update(cx, |m, cx| {
            m.set_messages("demo-lounge".to_owned(), thread, true, cx)
        });
        template
    });
    cx.refresh().unwrap();
    cx.update(|_, cx| {
        list.update(cx, |view, cx| assert!(view.scroll_to_message("row-12", cx)));
    });
    cx.refresh().unwrap();
    let start = list.read_with(cx, |view, _| view.logical_scroll_top());
    let point = cx.debug_bounds("chat-find").unwrap().center();
    cx.simulate_click(point, gpui::Modifiers::none());
    cx.simulate_input("number 30");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("msg-bubble-row-30").is_some());
    assert!(
        list.read_with(cx, |view, _| view.logical_scroll_top().item_ix
            > start.item_ix)
    );
    cx.update(|_, cx| {
        let messages = AppStores::global(cx).messages.clone();
        first.sequence_number = 0;
        messages.update(cx, |m, cx| {
            m.prepend_older_messages("demo-lounge", vec![first], true, cx)
        });
    });
    cx.refresh().unwrap();
    cx.simulate_keystrokes("escape");
    cx.refresh().unwrap();
    list.read_with(cx, |view, _| {
        let restored = view.logical_scroll_top();
        assert_eq!(restored.item_ix, start.item_ix + 1);
        assert_eq!(restored.offset_in_item, start.offset_in_item);
        assert!(!view.is_following_tail());
    });

    // Close with the button to remain at the result and read on.
    cx.simulate_click(point, gpui::Modifiers::none());
    cx.simulate_input("number 30");
    cx.refresh().unwrap();
    cx.simulate_input("no hits");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-no-results").is_some());
    let close = cx.debug_bounds("chat-find-close").unwrap().center();
    cx.simulate_click(close, gpui::Modifiers::none());
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-bar").is_none());
    assert!(cx.debug_bounds("msg-bubble-row-30").is_some());
    assert!(!list.read_with(cx, |view, _| view.is_near_bottom()));
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn image_description_from_sidebar_to_narrow_chat_find(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Inspector, 720.);
    cx.simulate_resize(gpui::size(gpui::px(720.), gpui::px(520.)));
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let composer = workspace.read_with(cx, |ws, _| ws.composer().clone());
    let (chats, find, inspector) = if cfg!(target_os = "macos") {
        ("cmd-f", "cmd-alt-f", "cmd-i")
    } else {
        ("ctrl-f", "ctrl-alt-f", "ctrl-i")
    };
    cx.simulate_keystrokes(chats);
    cx.simulate_input("Walks");
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.update(|window, cx| {
        assert!(composer.read(cx).is_input_focused(window, cx));
        assert_eq!(
            AppStores::global(cx)
                .conversations
                .read(cx)
                .selected_id
                .as_deref(),
            Some("demo-walks")
        );
    });
    cx.simulate_keystrokes(inspector);
    cx.simulate_keystrokes(find);
    cx.simulate_input("lamppost");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-1-of-1").is_some());
    let caption = cx
        .debug_bounds("image-description-demo-walks-text-1")
        .unwrap();
    let image = cx.debug_bounds("photo-demo-walks-text-1").unwrap();
    let bar = cx.debug_bounds("chat-find-bar").unwrap();
    assert!(caption.top() >= bar.bottom() && caption.bottom() <= image.top());
    assert!(caption.left() >= bar.left() && caption.right() <= bar.right());
    assert!(bar.right() <= gpui::px(460.));
    cx.simulate_keystrokes("escape");
    cx.refresh().unwrap();
    cx.update(|window, cx| assert!(composer.read(cx).is_input_focused(window, cx)));
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn image_description_survives_missing_image_and_ignores_blank_text(cx: &mut TestAppContext) {
    use catmos_gpui::views::chat::ChatImageCache;

    cx.executor().allow_parking();
    let (_tmp, _app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspace, 960.);
    let replace = |cx: &mut VisualTestContext, alt: &str| {
        cx.update(|_, cx| {
            let stores = AppStores::global(cx).clone();
            let mut row = stores.messages.read(cx).messages_for("demo-walks")[0].clone();
            let image = row.image.as_mut().unwrap();
            image.blob_id = "unavailable".into();
            image.alt_text = Some(alt.to_owned());
            ChatImageCache::global_or_init(cx)
                .mark_image_failed(image.blob_id.clone(), "Unavailable".into());
            stores
                .messages
                .update(cx, |m, cx| m.upsert_message(row, cx));
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("demo-walks".into()), cx));
        });
        cx.refresh().unwrap();
    };
    replace(cx, "Snowy park");
    assert!(
        cx.debug_bounds("image-description-demo-walks-text-1")
            .is_some()
    );
    assert!(cx.debug_bounds("photo-demo-walks-text-1").is_none());
    let find = if cfg!(target_os = "macos") {
        "cmd-alt-f"
    } else {
        "ctrl-alt-f"
    };
    cx.simulate_keystrokes(find);
    cx.simulate_input("snowy park");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("chat-find-1-of-1").is_some());
    replace(cx, "  \n ");
    assert!(
        cx.debug_bounds("image-description-demo-walks-text-1")
            .is_none()
    );
    assert!(cx.debug_bounds("chat-find-no-results").is_some());
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn offline_enter_preserves_draft_reply_and_photo(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspace, 720.);
    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());
    let composer = workspace.read_with(cx, |ws, _| ws.composer().clone());
    let room = "demo-lounge";
    cx.update(|window, cx| {
        let messages = AppStores::global(cx).messages.clone();
        let target = messages.read(cx).messages_for(room)[0].clone();
        messages.update(cx, |m, cx| m.set_reply_target(room.into(), target, cx));
        composer.update(cx, |view, cx| view.focus_input(window, cx));
    });
    cx.simulate_input("Meet at 5?");
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("composer-offline").is_some());
    cx.update(|window, cx| {
        composer.update(cx, |view, cx| view.send_current(window, cx));
        let stores = AppStores::global(cx);
        assert_eq!(composer.read(cx).text(cx), "Meet at 5?");
        assert_eq!(
            stores.prefs.read(cx).draft_for(room).as_deref(),
            Some("Meet at 5?")
        );
        assert!(stores.messages.read(cx).reply_target(room).is_some());
        composer.update(cx, |view, cx| {
            view.stage_image_bytes(
                include_bytes!("../assets/demo/walks.webp").to_vec(),
                "walks.webp".into(),
                window,
                cx,
            )
            .unwrap();
            view.set_alt_text("Snowy park", window, cx);
            view.focus_input(window, cx);
        });
    });
    cx.simulate_keystrokes("enter");
    cx.refresh().unwrap();
    cx.update(|window, cx| {
        let view = composer.read(cx);
        assert!(view.is_input_focused(window, cx));
        assert!(view.staged_image().is_some());
        assert_eq!(view.alt_text(cx), "Snowy park");
        assert_eq!(view.text(cx), "Meet at 5?");
        assert!(view.error().is_none());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn workspaces_3column_rail_categories_channels_and_keyboard_navigation(
    cx: &mut TestAppContext,
) {
    use gpui::Modifiers;

    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspaces, 1280.);

    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());

    // 1. Column 1 Workspace Rail renders DMs icon + 2 workspaces + bottom `+` button.
    assert!(cx.debug_bounds("workspace-rail").is_some());
    assert!(cx.debug_bounds("workspace-rail-dms").is_some());
    assert!(cx.debug_bounds("workspace-rail-item-0").is_some());
    assert!(cx.debug_bounds("workspace-rail-item-1").is_some());
    assert!(cx.debug_bounds("workspace-rail-add").is_some());

    // DM unread excludes workspace #channels; workspace badges compute unread + mentions.
    cx.read(|cx| {
        let stores = AppStores::global(cx);
        let ws = stores.workspaces.read(cx);
        let convos = stores.conversations.read(cx);
        let prefs = stores.prefs.read(cx);
        assert_eq!(
            ws.dm_unread_count(&convos.items, |id| prefs.is_muted(id)),
            2
        );
        // #general is selected (marks its 3 unreads read), leaving #announcements (1 unread) + 1 mention.
        assert_eq!(
            ws.workspace_unread_and_mentions(
                "did:plc:catbirdcoreworkspaceaa",
                &convos.items,
                |id| prefs.is_muted(id)
            ),
            (1, 1)
        );
        assert_eq!(
            ws.workspace_unread_and_mentions(
                "did:plc:tiddercommunityspaceaa",
                &convos.items,
                |id| prefs.is_muted(id)
            ),
            (2, 0)
        );
    });

    // 2. Column 2 displays workspace header, collapsible categories, and channel indicators.
    assert!(cx.debug_bounds("sidebar-workspace-header").is_some());
    assert!(cx.debug_bounds("sidebar-category-header-cat-eng").is_some());
    assert!(cx.debug_bounds("sidebar-channel-ws-core-general").is_some());
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-announcements")
            .is_some()
    );
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-mls-protocol")
            .is_some()
    );
    assert!(cx.debug_bounds("sidebar-channel-ws-core-mods").is_some());
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-q3-launch")
            .is_some()
    );
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-ci-alerts")
            .is_some()
    );
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-design-unjoined")
            .is_some()
    );

    // Clicking the Engineering category header collapses its channels; clicking again expands.
    let eng_cat = cx.debug_bounds("sidebar-category-header-cat-eng").unwrap();
    cx.simulate_click(eng_cat.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-mls-protocol")
            .is_none()
    );
    let eng_cat = cx.debug_bounds("sidebar-category-header-cat-eng").unwrap();
    cx.simulate_click(eng_cat.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(
        cx.debug_bounds("sidebar-channel-ws-core-mls-protocol")
            .is_some()
    );

    // 3. Alt+Down / Alt+Up (`NextChannel` / `PreviousChannel`) walk channels in visual order.
    cx.update(|window, cx| {
        let fh = app.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    });
    assert_eq!(
        cx.read(|cx| AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone()),
        Some("ws-core-general".to_string())
    );
    cx.dispatch_action(NextChannel);
    cx.refresh().unwrap();
    assert_eq!(
        cx.read(|cx| AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone()),
        Some("ws-core-announcements".to_string())
    );
    cx.dispatch_action(PreviousChannel);
    cx.refresh().unwrap();
    assert_eq!(
        cx.read(|cx| AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .clone()),
        Some("ws-core-general".to_string())
    );

    // 4. Archived channel disables composer cleanly.
    let archived_row = cx
        .debug_bounds("sidebar-channel-ws-core-q3-launch")
        .unwrap();
    cx.simulate_click(archived_row.center(), Modifiers::none());
    cx.refresh().unwrap();
    let composer_disabled =
        workspace.read_with(cx, |ws, cx| ws.composer().read(cx).is_disabled(cx));
    assert!(composer_disabled, "archived channel must gate composer");
    assert!(cx.debug_bounds("chat-header-archived-badge").is_some());

    // 5. Clicking BYO workspace in Column 1 switches sidebar & displays BYO host badge.
    let byo_ws_btn = cx.debug_bounds("workspace-rail-item-1").unwrap();
    cx.simulate_click(byo_ws_btn.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-workspace-byo-badge").is_some());
    assert!(cx.debug_bounds("sidebar-channel-ws-tidder-lobby").is_some());

    // 6. Clicking DMs icon in Column 1 returns to private DMs & groups (excluding #channels).
    let dm_btn = cx.debug_bounds("workspace-rail-dms").unwrap();
    cx.simulate_click(dm_btn.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("sidebar-convo-demo-lounge").is_some());
    assert!(cx.debug_bounds("sidebar-channel-ws-core-general").is_none());

    // 7. Cmd/Ctrl+K command palette searches & switches workspaces and #channels.
    cx.update(|window, cx| {
        let fh = app.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    });
    cx.dispatch_action(OpenCommandPalette);
    cx.refresh().unwrap();
    assert_eq!(
        cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
        ActiveModal::CommandPalette
    );
    let palette = workspace.read_with(cx, |ws, _| {
        ws.command_palette_modal()
            .expect("command palette mounted")
            .clone()
    });
    cx.update(|window, cx| {
        palette.update(cx, |p, cx| p.set_query_for_test("mls-protocol", window, cx));
    });
    cx.refresh().unwrap();
    cx.update(|_window, cx| {
        palette.update(cx, |p, cx| p.activate_selected(cx));
    });
    cx.refresh().unwrap();
    cx.read(|cx| {
        let stores = AppStores::global(cx);
        assert_eq!(
            stores.workspaces.read(cx).selection,
            WorkspaceSelection::Workspace("did:plc:catbirdcoreworkspaceaa".to_string())
        );
        assert_eq!(
            stores.conversations.read(cx).selected_id.as_deref(),
            Some("ws-core-mls-protocol")
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn workspaces_modal_banners_drift_block_collapse_and_group_session_guard(
    cx: &mut TestAppContext,
) {
    use gpui::Modifiers;

    cx.executor().allow_parking();
    let (_tmp, app, cx) = boot_headless_app(cx);
    show_demo(cx, DemoScreen::Workspaces, 1280.);

    let workspace = app.read_with(cx, |app, _| app.workspace_view().clone());

    // 1. Admin/mod sees GroupRosterReconciler drift action banner on #general; regular member does not.
    assert!(cx.debug_bounds("workspace-banner-roster-drift").is_some());
    assert!(cx.debug_bounds("workspace-banner-reconcile-btn").is_some());

    // Downgrade viewer role to Member => drift action banner hides.
    cx.update(|_, cx| {
        let ws = AppStores::global(cx).workspaces.clone();
        ws.update(cx, |store, cx| {
            if let Some(first) = store.workspaces.first_mut() {
                first.viewer_mls_role = MemberRole::Member;
            }
            cx.notify();
        });
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("workspace-banner-roster-drift").is_none());

    // Restore admin role and verify non-blocking HostUnreachable & ChannelUnlinked banners.
    cx.update(|_, cx| {
        let ws = AppStores::global(cx).workspaces.clone();
        ws.update(cx, |store, cx| {
            if let Some(first) = store.workspaces.first_mut() {
                first.viewer_mls_role = MemberRole::Admin;
            }
            store.set_channel_binding_override(
                "ws-core-general".to_string(),
                WorkspaceBindingStatus::HostUnreachable {
                    reason: "host timeout".to_string(),
                },
                cx,
            );
        });
    });
    cx.refresh().unwrap();
    assert!(
        cx.debug_bounds("workspace-banner-host-unreachable")
            .is_some()
    );

    cx.update(|_, cx| {
        let ws = AppStores::global(cx).workspaces.clone();
        ws.update(cx, |store, cx| {
            store.set_channel_binding_override(
                "ws-core-general".to_string(),
                WorkspaceBindingStatus::ChannelUnlinked,
                cx,
            );
        });
    });
    cx.refresh().unwrap();
    assert!(
        cx.debug_bounds("workspace-banner-channel-unlinked")
            .is_some()
    );

    // Clear override so transcript renders cleanly with local Bluesky block collapse.
    cx.update(|_, cx| {
        let ws = AppStores::global(cx).workspaces.clone();
        ws.update(cx, |store, cx| {
            store.set_channel_binding_override(
                "ws-core-general".to_string(),
                WorkspaceBindingStatus::Verified,
                cx,
            );
        });
    });
    cx.refresh().unwrap();

    // 2. Local Bluesky block collapsing with "Show hidden message" reveal & "Hide message" toggle.
    assert!(
        cx.debug_bounds("blocked-message-collapsed-ws-core-general-text-3")
            .is_some()
    );
    let reveal_btn = cx
        .debug_bounds("blocked-message-reveal-ws-core-general-text-3")
        .expect("Show hidden message button");
    cx.simulate_click(reveal_btn.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(
        cx.debug_bounds("blocked-message-revealed-ws-core-general-text-3")
            .is_some()
    );
    assert!(workspace.read_with(cx, |ws, cx| {
        ws.message_list()
            .read(cx)
            .is_blocked_message_revealed("ws-core-general-text-3")
    }));

    let hide_btn = cx
        .debug_bounds("blocked-message-hide-ws-core-general-text-3")
        .expect("Hide message button");
    cx.simulate_click(hide_btn.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(
        cx.debug_bounds("blocked-message-collapsed-ws-core-general-text-3")
            .is_some()
    );

    // 3. `+` Modal opens & switches across Create / Enable Channels on Your Groups / Join tabs.
    cx.update(|window, cx| {
        let fh = app.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    });
    cx.dispatch_action(OpenWorkspaceModal);
    cx.refresh().unwrap();
    assert_eq!(
        cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
        ActiveModal::WorkspaceModal(WorkspaceModalTab::Create)
    );
    assert!(cx.debug_bounds("workspace-modal-card").is_some());
    assert!(cx.debug_bounds("workspace-host-catbird").is_some());
    assert!(cx.debug_bounds("workspace-host-byo").is_some());

    let enable_tab = cx.debug_bounds("workspace-tab-enable").unwrap();
    cx.simulate_click(enable_tab.center(), Modifiers::none());
    cx.refresh().unwrap();
    // Admin group has 1-tap Enable CTA; non-admin group shows ask-admin notice (no enable btn).
    assert!(cx.debug_bounds("workspace-enable-cta-0").is_some());
    assert!(cx.debug_bounds("workspace-enable-cta-1").is_none());
    assert!(cx.debug_bounds("workspace-enable-ask-admin-1").is_some());

    let join_tab = cx.debug_bounds("workspace-tab-join").unwrap();
    cx.simulate_click(join_tab.center(), Modifiers::none());
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("workspace-modal-join-submit").is_some());

    // 4. Group-session (`Session.member != nil`) routes active_group_session cleanly.
    cx.update(|_, cx| {
        let stores = AppStores::global(cx).clone();
        stores.workspaces.update(cx, |ws, cx| {
            ws.set_active_group_session(
                Some((
                    "did:plc:catbirdcoreworkspaceaa".to_string(),
                    "did:plc:demo00000000000000000001".to_string(),
                )),
                cx,
            );
        });
        assert_eq!(
            stores
                .workspaces
                .read(cx)
                .active_group_session
                .as_ref()
                .map(|(g, m)| (g.as_str(), m.as_str())),
            Some((
                "did:plc:catbirdcoreworkspaceaa",
                "did:plc:demo00000000000000000001"
            ))
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn live_mode_drift_check_triggers_only_for_opted_in_admin_or_mod_on_joined_channel(
    cx: &mut TestAppContext,
) {
    use catmos_desktop_core::{
        ChannelHistoryPolicy, ChannelPostPolicy, ChannelRecordDto, WorkspaceConfigDto,
        WorkspaceDriftReport, WorkspaceSummary,
    };
    use catmos_gpui::state::workspaces::{select_channel_and_load, walk_channel_selection};

    cx.executor().allow_parking();
    let (_tmp, _app, cx) = boot_headless_app(cx);

    let personal_did = "did:plc:self00000000000000000001".to_string();
    let group_did = "did:plc:livews000000000000000001".to_string();
    let space_uri =
        format!("at://{group_did}/com.atproto.space.space/blue.catbird.chat.channels/default");

    let created_at = "2026-12-28T12:00:00Z".to_string();
    let mk_channel = |id: &str, name: &str, order: i64| ChannelRecordDto {
        rkey: id.to_string(),
        space_uri: space_uri.clone(),
        channel_mode: "mls".to_string(),
        conversation_id: id.to_string(),
        sequencer_did: "did:web:chat.catbird.blue".to_string(),
        name: name.to_string(),
        topic: None,
        category_rkey: None,
        order,
        post_policy: ChannelPostPolicy::AllMembers,
        history_policy: ChannelHistoryPolicy::FromJoin,
        rolling_days: None,
        archived: false,
        invite_link_id: None,
        invite_secret: None,
        invite_mode: None,
        created_at: created_at.clone(),
        binding_status: WorkspaceBindingStatus::Verified,
    };

    let ws = WorkspaceSummary {
        group_did: group_did.clone(),
        handle: "live.groups.catbird.blue".to_string(),
        display_name: "Live Core".to_string(),
        description: None,
        host_origin: "https://groups.catbird.blue".to_string(),
        host_did: "did:web:groups.catbird.blue".to_string(),
        member_count: 8,
        config: WorkspaceConfigDto {
            default_sequencer_did: "did:web:chat.catbird.blue".to_string(),
            archive_indexer_did: None,
            default_channel_space: space_uri.clone(),
            default_channel_id: Some("ws-live-ch1".to_string()),
            default_history_visibility: Some("fromJoin".to_string()),
            created_at: created_at.clone(),
        },
        categories: Vec::new(),
        channels: vec![
            mk_channel("ws-live-ch1", "general", 0),
            mk_channel("ws-live-ch2", "ops", 1),
            mk_channel("ws-live-unjoined", "unjoined", 2),
        ],
        viewer_roles: vec!["admin".to_string()],
        viewer_mls_role: MemberRole::Admin,
    };

    let mk_convo = |id: &str, name: &str| Conversation {
        id: id.to_string(),
        group_id: format!("grp-{id}"),
        display_name: name.to_string(),
        description: None,
        members: vec![personal_did.clone()],
        last_message: None,
        last_message_at: None,
        unread_count: 0,
        is_group: true,
        avatar_data_url: None,
        conversation_kind: Some("channel".to_string()),
        workspace_binding: None,
        post_policy: Some(ChannelPostPolicy::AllMembers),
    };

    // Stay strictly in live mode (DemoMode OFF) and route to Workspace.
    cx.update(|_, cx| {
        let stores = AppStores::global(cx).clone();
        stores
            .auth
            .update(cx, |a, cx| a.set_user(sample_user(), cx));
        stores
            .ui
            .update(cx, |ui, cx| ui.set_route(AppRoute::Workspace, cx));
        stores.conversations.update(cx, |convos, cx| {
            convos.set_conversations(
                vec![
                    mk_convo("ws-live-ch1", "general"),
                    mk_convo("ws-live-ch2", "ops"),
                ],
                cx,
            );
        });
        stores.workspaces.update(cx, |store, cx| {
            store.upsert_workspace(ws.clone(), cx);
        });
    });
    cx.refresh().unwrap();

    // 1. Before MLS opt-in (`ctl #2`): selecting a channel triggers 0 drift checks.
    cx.update(|_, cx| {
        select_channel_and_load(group_did.clone(), "ws-live-ch1".to_string(), cx);
    });
    cx.read(|cx| {
        assert_eq!(
            AppStores::global(cx).workspaces.read(cx).drift_check_count,
            0
        );
    });

    // 2. Opt in to MLS; as regular Member, selecting a joined channel still triggers 0 drift checks.
    cx.update(|_, cx| {
        let stores = AppStores::global(cx).clone();
        stores
            .engine
            .mls_manager()
            .set_opted_in(&personal_did, true)
            .expect("opt in");
        stores.workspaces.update(cx, |store, cx| {
            store.workspaces[0].viewer_mls_role = MemberRole::Member;
            cx.notify();
        });
        select_channel_and_load(group_did.clone(), "ws-live-ch1".to_string(), cx);
    });
    cx.read(|cx| {
        assert_eq!(
            AppStores::global(cx).workspaces.read(cx).drift_check_count,
            0
        );
    });

    // 3. As Admin on an UNJOINED channel: still 0 drift checks.
    cx.update(|_, cx| {
        let stores = AppStores::global(cx).clone();
        stores.workspaces.update(cx, |store, cx| {
            store.workspaces[0].viewer_mls_role = MemberRole::Admin;
            cx.notify();
        });
        select_channel_and_load(group_did.clone(), "ws-live-unjoined".to_string(), cx);
    });
    cx.read(|cx| {
        assert_eq!(
            AppStores::global(cx).workspaces.read(cx).drift_check_count,
            0
        );
    });

    // 4. As Admin on a JOINED channel via `select_channel_and_load`: triggers live drift check!
    cx.update(|_, cx| {
        select_channel_and_load(group_did.clone(), "ws-live-ch1".to_string(), cx);
    });
    cx.read(|cx| {
        let ws = AppStores::global(cx).workspaces.read(cx);
        assert_eq!(ws.drift_check_count, 1);
        assert_eq!(
            ws.last_drift_check_target
                .as_ref()
                .map(|t| t.conversation_id.as_str()),
            Some("ws-live-ch1")
        );
    });

    // 5. As Moderator walking to the next joined channel (`Alt+Down`): triggers live drift check!
    cx.update(|_, cx| {
        let stores = AppStores::global(cx).clone();
        stores.workspaces.update(cx, |store, cx| {
            store.workspaces[0].viewer_mls_role = MemberRole::Moderator;
            cx.notify();
        });
        walk_channel_selection(1, cx);
    });
    cx.read(|cx| {
        let ws = AppStores::global(cx).workspaces.read(cx);
        assert_eq!(ws.drift_check_count, 2);
        assert_eq!(
            ws.last_drift_check_target
                .as_ref()
                .map(|t| t.conversation_id.as_str()),
            Some("ws-live-ch2")
        );
    });

    // 6. Applying a live drift report renders the admin/mod drift banner; a clean report clears it.
    cx.update(|_, cx| {
        let ws_entity = AppStores::global(cx).workspaces.clone();
        ws_entity.update(cx, |store, cx| {
            store.apply_drift_check_report(
                "ws-live-ch2".to_string(),
                WorkspaceDriftReport {
                    group_did: group_did.clone(),
                    conversation_id: "ws-live-ch2".to_string(),
                    channel_space_uri: space_uri.clone(),
                    channel_rkey: "ws-live-ch2".to_string(),
                    binding_status: WorkspaceBindingStatus::Verified,
                    members_to_remove: vec!["did:plc:ejected000000000000001".to_string()],
                    role_updates: Vec::new(),
                    invite_link_rotation_needed: true,
                    affected_unjoined_channels: Vec::new(),
                },
                cx,
            );
        });
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("workspace-banner-roster-drift").is_some());

    cx.update(|_, cx| {
        let ws_entity = AppStores::global(cx).workspaces.clone();
        ws_entity.update(cx, |store, cx| {
            store.apply_drift_check_report(
                "ws-live-ch2".to_string(),
                WorkspaceDriftReport {
                    group_did: group_did.clone(),
                    conversation_id: "ws-live-ch2".to_string(),
                    channel_space_uri: space_uri.clone(),
                    channel_rkey: "ws-live-ch2".to_string(),
                    binding_status: WorkspaceBindingStatus::Verified,
                    members_to_remove: Vec::new(),
                    role_updates: Vec::new(),
                    invite_link_rotation_needed: false,
                    affected_unjoined_channels: Vec::new(),
                },
                cx,
            );
        });
    });
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("workspace-banner-roster-drift").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
async fn group_session_with_unauthenticated_member_keeps_chat_closed_and_prompts_member_signin(
    cx: &mut TestAppContext,
) {
    use catmos_desktop_core::MlsSessionRouting;
    use catmos_gpui::state::GroupSessionChatState;
    use catmos_gpui::state::auth::handle_authenticated_user;

    cx.executor().allow_parking();
    let (tmp, _app, cx) = boot_headless_app(cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(700.)));

    let group_did = "did:plc:atgrpgroup00000000000009".to_string();
    let member_did = "did:plc:approvingmem000000000009".to_string();
    let group_user = AuthResponse {
        did: group_did.clone(),
        handle: "catbird-core.groups.catbird.blue".to_string(),
        display_name: Some("Catbird Core".to_string()),
        avatar: None,
        granted_scopes: Vec::new(),
        approving_member_did: Some(member_did.clone()),
    };

    cx.update(|_, cx| {
        handle_authenticated_user(group_user, cx);
    });

    // Wait for `prepare_group_member_session` (which awaits `set_session_member_did` first)
    // to finish on the Tokio background runtime and publish the GPUI store update.
    for _ in 0..40 {
        cx.run_until_parked();
        let ready = cx.read(|cx| {
            AppStores::global(cx)
                .workspaces
                .read(cx)
                .group_session_chat_state
                == GroupSessionChatState::MemberSignInRequired
        });
        if ready {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    cx.refresh().unwrap();

    // 1. `set_session_member_did` completed, Chat stayed closed (`Idle`), and `@group` stayed selected.
    cx.read(|cx| {
        let stores = AppStores::global(cx);
        let ws = stores.workspaces.read(cx);
        assert_eq!(
            ws.group_session_chat_state,
            GroupSessionChatState::MemberSignInRequired
        );
        assert_eq!(
            ws.selection,
            WorkspaceSelection::Workspace(group_did.clone())
        );
        assert_eq!(
            ws.active_group_session,
            Some((group_did.clone(), member_did.clone()))
        );
        assert_eq!(
            stores.enrollment.read(cx).current.state,
            ChatEnrollmentState::Idle,
            "ensure_chat_enrolled must NEVER run under a group OAuth session"
        );
        assert_eq!(
            stores
                .engine
                .mls_manager()
                .session_mls_routing(&group_did)
                .expect("session routing recorded"),
            MlsSessionRouting::RouteToApprovingMember {
                group_did: group_did.clone(),
                member_did: member_did.clone(),
            }
        );
        assert!(
            stores
                .ui
                .read(cx)
                .toasts
                .iter()
                .any(|t| t.message.contains(&member_did)),
            "sign-in toast must name @member"
        );
    });

    // 2. Workspace Rail surfaces `@group`, Sidebar & main workspace render `@member` sign-in prompts.
    assert!(
        cx.debug_bounds("workspace-rail-active-group-session")
            .is_some()
    );
    assert!(
        cx.debug_bounds("sidebar-group-member-signin-prompt")
            .is_some()
    );
    assert!(cx.debug_bounds("sidebar-group-member-signin-cta").is_some());
    assert!(
        cx.debug_bounds("group-session-member-signin-prompt")
            .is_some()
    );
    assert!(cx.debug_bounds("group-session-member-signin-cta").is_some());

    // 3. Zero MLS DB files were created for `@group`.
    let mls_dir = tmp.path().join("mls");
    assert!(
        !mls_dir.exists()
            || std::fs::read_dir(&mls_dir)
                .map(|mut it| it.next().is_none())
                .unwrap_or(true),
        "zero MLS DB files may be created for @group when @member is unauthenticated"
    );
}

/// A sync reports its own changes, so syncing again in response to them never ends. On a real
/// account that loop ran 16 times a second until the PDS refused every request.
#[gpui::test]
async fn change_events_do_not_start_another_sync(cx: &mut TestAppContext) {
    use catmos_desktop_core::catbird_mls::client::PlatformChangeEvent;

    cx.executor().allow_parking();
    let (_tmp, _app_view, visual_cx) = boot_headless_app(cx);
    let engine = visual_cx.update(|_window, cx| AppStores::global(cx).engine.clone());
    let before = engine.conversation_syncs();

    visual_cx.update(|_window, cx| {
        let conversation_id = "01900000-0000-7000-8000-0000000000aa".to_string();
        for event in [
            DesktopEvent::PlatformChange(PlatformChangeEvent::ConversationsUpdated),
            DesktopEvent::PlatformChange(PlatformChangeEvent::RequestsUpdated),
            DesktopEvent::PlatformChange(PlatformChangeEvent::MessagesUpdated {
                conversation_id: conversation_id.clone(),
            }),
            DesktopEvent::RefreshGroup { conversation_id },
        ] {
            dispatch_desktop_event(event, cx);
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(500));
    visual_cx.run_until_parked();
    assert_eq!(engine.conversation_syncs() - before, 0);
}
