//! GPUI `Entity<T>` application stores and the `DesktopEvent` background pump.

pub mod auth;
pub mod conversations;
pub mod enrollment;
pub mod messages;
pub mod prefs;
pub mod profiles;
pub mod quarantine;
pub mod typing;
pub mod ui;
pub mod workspaces;

use std::sync::Arc;

use catbird_mls::client::PlatformChangeEvent;
use catmos_desktop_core::{
    ChannelNotificationMode, DesktopEngine, DesktopEvent, EventStreamItem, recv_event_or_resync,
};
use gpui::{App, AppContext, Entity, Global, Task};

pub use auth::AuthStore;
pub use conversations::ConversationStore;
pub use enrollment::{ChatEnrollment, ChatEnrollmentState, EnrollmentStore};
pub use messages::MessageStore;
pub use prefs::PrefsState;
pub use profiles::ProfileStore;
pub use quarantine::QuarantineStore;
pub use typing::TypingStore;
pub use ui::{
    ActiveModal, AppRoute, SettingsTab, ToastItem, ToastKind, UiState, WORKSPACE_RAIL_WIDTH,
    WorkspaceModalTab,
};
pub use workspaces::{
    ChannelDriftCheckTarget, GroupSessionChatState, WorkspaceSelection, WorkspaceStore,
};

use crate::audio::AudioPlayerController;
use crate::gif::GifPlayerManager;
use crate::platform::{NotificationRouter, TrayController};
use crate::runtime;
use crate::views::chat::ChatImageCache;

/// Bundle of all GPUI state entities and the shared [`DesktopEngine`], stored as a GPUI [`Global`].
#[derive(Clone)]
pub struct AppStores {
    pub engine: Arc<DesktopEngine>,
    pub auth: Entity<AuthStore>,
    pub enrollment: Entity<EnrollmentStore>,
    pub conversations: Entity<ConversationStore>,
    pub messages: Entity<MessageStore>,
    pub profiles: Entity<ProfileStore>,
    pub typing: Entity<TypingStore>,
    pub quarantine: Entity<QuarantineStore>,
    pub prefs: Entity<PrefsState>,
    pub ui: Entity<UiState>,
    pub workspaces: Entity<WorkspaceStore>,
}

impl Global for AppStores {}

impl AppStores {
    /// Creates and registers all GPUI stores as an [`App`] global.
    pub fn install(cx: &mut App, engine: Arc<DesktopEngine>) -> Self {
        let stores = Self {
            auth: cx.new(|_| AuthStore::new()),
            enrollment: cx.new(|_| EnrollmentStore::new()),
            conversations: cx.new(|_| ConversationStore::new()),
            messages: cx.new(|_| MessageStore::new()),
            profiles: cx.new(|_| ProfileStore::new()),
            typing: cx.new(|_| TypingStore::new()),
            quarantine: cx.new(|_| QuarantineStore::new()),
            prefs: cx.new(|_| PrefsState::new(Arc::clone(&engine))),
            ui: cx.new(|_| UiState::new()),
            workspaces: cx.new(|_| WorkspaceStore::new()),
            engine,
        };
        cx.set_global(stores.clone());
        stores
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }
}

/// Clears all account-scoped stores and media/tray caches after sign-out or account data deletion.
pub fn reset_account_stores(cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores.auth.update(cx, |s, cx| s.reset(cx));
    stores.enrollment.update(cx, |s, cx| s.reset(cx));
    stores.conversations.update(cx, |s, cx| s.reset(cx));
    stores.messages.update(cx, |s, cx| s.reset(cx));
    stores.profiles.update(cx, |s, cx| s.reset(cx));
    stores.typing.update(cx, |s, cx| s.reset(cx));
    stores.quarantine.update(cx, |s, cx| s.reset(cx));
    stores.prefs.update(cx, |s, cx| s.set_active_did(None, cx));
    stores.ui.update(cx, |s, cx| s.reset_for_sign_out(cx));
    stores.workspaces.update(cx, |s, cx| s.reset(cx));

    if let Some(audio) = cx.try_global::<AudioPlayerController>() {
        audio.clear_on_sign_out();
    }
    if let Some(gif) = cx.try_global::<GifPlayerManager>() {
        gif.clear_on_sign_out();
    }
    if let Some(cache) = ChatImageCache::try_global(cx).cloned() {
        cache.clear_on_sign_out(cx);
    }
    if let Some(tray) = cx.try_global::<TrayController>() {
        tray.set_unread(0);
    }
}

fn channel_allows_notification(message: &catmos_desktop_core::Message, cx: &App) -> bool {
    let stores = AppStores::global(cx);
    let cid = &message.conversation_id;
    let ws = stores.workspaces.read(cx);
    if !ws.channel_notification_modes.contains_key(cid) && !messages::is_channel(cid, cx) {
        return true;
    }
    let members = stores
        .conversations
        .read(cx)
        .items
        .iter()
        .find(|c| &c.id == cid)
        .map_or(0, |c| c.members.len() as u64);
    match ws.effective_notification_mode(cid, members) {
        ChannelNotificationMode::All => true,
        ChannelNotificationMode::Muted => false,
        ChannelNotificationMode::Mentions => {
            let Some(did) = workspaces::effective_mls_did(cx) else {
                return false;
            };
            let handle = stores
                .auth
                .read(cx)
                .user
                .as_ref()
                .filter(|u| u.did == did)
                .map(|u| u.handle.as_str())
                .or_else(|| {
                    stores
                        .profiles
                        .read(cx)
                        .get(&did)
                        .map(|p| p.handle.as_str())
                });
            handle
                .is_some_and(|h| crate::views::chat::mentions::mentions_handle(&message.content, h))
        }
    }
}

fn queue_incoming_notification(message: catmos_desktop_core::Message, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let cid = &message.conversation_id;
    // After a restart a channel can receive messages before its header is opened.
    // Read only the local mode in that case, off the UI thread.
    if !stores
        .workspaces
        .read(cx)
        .channel_notification_modes
        .contains_key(cid)
        && messages::is_channel(cid, cx)
        && !crate::demo::DemoMode::is_active(cx)
        && let Some(did) = workspaces::effective_mls_did(cx)
        && stores.engine.mls_manager().is_opted_in(&did)
    {
        let id = cid.clone();
        let task = runtime::spawn(cx, async move {
            stores.engine.get_channel_notification_mode(id).await
        });
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                if workspaces::effective_mls_did(cx).as_deref() != Some(did.as_str()) {
                    return;
                }
                if let Ok(Ok(mode)) = result {
                    stores.workspaces.update(cx, |ws, cx| {
                        if !ws
                            .channel_notification_modes
                            .contains_key(&message.conversation_id)
                        {
                            ws.set_channel_notification_mode(
                                message.conversation_id.clone(),
                                mode,
                                cx,
                            );
                        }
                    });
                }
                notify_incoming_message(&message, cx);
            });
        })
        .detach();
        return;
    }
    notify_incoming_message(&message, cx);
}

fn notify_incoming_message(message: &catmos_desktop_core::Message, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let convo_id = message.conversation_id.clone();

    let (title, is_selected, total_unread) = {
        let convos = stores.conversations.read(cx);
        let is_selected = convos.selected_id.as_deref() == Some(convo_id.as_str());
        let title = convos
            .items
            .iter()
            .find(|c| c.id == convo_id)
            .map(|c| c.display_name.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if !message.sender_handle.trim().is_empty() {
                    format!("@{}", message.sender_handle.trim())
                } else {
                    stores.profiles.read(cx).display_label(&message.sender_did)
                }
            });
        (title, is_selected, convos.total_unread())
    };

    if let Some(tray) = cx.try_global::<TrayController>() {
        tray.set_unread(total_unread);
    }

    // Modes affect alerts only. Keep unread totals, the tray, and stored messages intact.
    if message.collapsed_by_local_block || !channel_allows_notification(message, cx) {
        return;
    }

    let body = if message.image.is_some() && message.content.trim().is_empty() {
        "Photo".to_string()
    } else if (message.audio.is_some() || message.audio_attachment.is_some())
        && message.content.trim().is_empty()
    {
        "Voice message".to_string()
    } else {
        conversations::extract_message_preview(Some(&message.content))
    };

    let (is_muted, prefs) = {
        let prefs_state = stores.prefs.read(cx);
        (
            prefs_state.is_muted(&convo_id),
            prefs_state.preferences().clone(),
        )
    };

    if let Some(win_handle) = cx.windows().into_iter().next() {
        let notified_with_window = win_handle.update(cx, |_view, window, cx| {
            let is_focused = window.is_window_active() && is_selected;
            NotificationRouter::notify_incoming(
                cx,
                Some(window),
                &convo_id,
                &title,
                &body,
                is_muted,
                is_focused,
                &prefs,
            );
        });
        if notified_with_window.is_ok() {
            return;
        }
    }

    let window_active = cx.active_window().is_some();
    let is_focused = window_active && is_selected;
    NotificationRouter::notify_incoming(
        cx,
        None::<&gpui::Window>,
        &convo_id,
        &title,
        &body,
        is_muted,
        is_focused,
        &prefs,
    );
}

/// Routes a single [`DesktopEvent`] to the affected GPUI entity stores.
pub fn dispatch_desktop_event(event: DesktopEvent, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    match event {
        ev @ (DesktopEvent::OAuthSignedIn(_) | DesktopEvent::OAuthError(_)) => {
            auth::handle_oauth_event(ev, cx);
        }
        // Reactions reach their target through `DesktopEvent::Reaction`, and control
        // payloads (receipts, typing) are never bubbles or notifications.
        DesktopEvent::IncomingMessage(message)
            if matches!(message.message_type.as_str(), "reaction" | "control") => {}
        DesktopEvent::IncomingMessage(message) => {
            let own_did = workspaces::effective_mls_did(cx);
            let is_own = message.is_own.unwrap_or_else(|| {
                own_did
                    .as_deref()
                    .is_some_and(|did| did == message.sender_did)
            });
            stores.conversations.update(cx, |convos, cx| {
                convos.apply_incoming_message(&message, is_own, cx);
            });
            let incoming_for_notify = if !is_own { Some(message.clone()) } else { None };
            stores.messages.update(cx, |msgs, cx| {
                msgs.upsert_message(message, cx);
            });
            if let Some(msg) = incoming_for_notify {
                queue_incoming_notification(msg, cx);
            }
        }
        DesktopEvent::RefreshGroup { conversation_id } => {
            conversations::reload_conversations(cx);
            if stores.conversations.read(cx).selected_id.as_deref()
                == Some(conversation_id.as_str())
            {
                messages::load_conversation_messages(conversation_id, cx);
            }
        }
        DesktopEvent::PlatformChange(change) => match change {
            PlatformChangeEvent::ConversationsUpdated
            | PlatformChangeEvent::RequestsUpdated
            | PlatformChangeEvent::GroupMetadataUpdated { .. }
            | PlatformChangeEvent::InviteLinksUpdated { .. }
            | PlatformChangeEvent::JoinRequestsUpdated { .. } => {
                conversations::reload_conversations(cx);
                workspaces::refresh_workspaces_after_change(cx);
            }
            PlatformChangeEvent::MessagesUpdated { conversation_id } => {
                conversations::reload_conversations(cx);
                if stores.conversations.read(cx).selected_id.as_deref()
                    == Some(conversation_id.as_str())
                {
                    messages::load_conversation_messages(conversation_id, cx);
                }
            }
            PlatformChangeEvent::LabyrinthStatusChanged { .. }
            | PlatformChangeEvent::SpacesEligibilityChanged { .. } => {
                if let Some(did) = stores.auth.read(cx).current_did().map(ToOwned::to_owned) {
                    enrollment::refresh_chat_enrollment(did, cx);
                }
            }
            PlatformChangeEvent::UnrecognizedOwnDeviceDetected { .. }
            | PlatformChangeEvent::UnexpectedOwnLeafAdded { .. }
            | PlatformChangeEvent::PeerDeviceAdded { .. }
            | PlatformChangeEvent::PeerIdentityKeyChanged { .. }
            | PlatformChangeEvent::OwnDeviceAddedWithRecoveryCode { .. }
            | PlatformChangeEvent::Backgrounded
            | PlatformChangeEvent::Resumed => {}
        },
        DesktopEvent::ConnectionStatus(status) => {
            stores.conversations.update(cx, |convos, cx| {
                convos.set_connection_status(status, cx);
            });
        }
        DesktopEvent::Reaction(reaction) => {
            stores.messages.update(cx, |msgs, cx| {
                msgs.apply_reaction_event(&reaction, cx);
            });
        }
        DesktopEvent::Typing(typing_event) => {
            stores.typing.update(cx, |typing, cx| {
                typing.record_event(typing_event, cx);
            });
        }
        DesktopEvent::GroupReset(reset) => {
            stores.quarantine.update(cx, |q, cx| {
                q.clear_quarantine(&reset.conversation_id, cx);
            });
            conversations::reload_conversations(cx);
            if stores.conversations.read(cx).selected_id.as_deref()
                == Some(reset.conversation_id.as_str())
            {
                messages::load_conversation_messages(reset.conversation_id, cx);
            }
        }
        DesktopEvent::QuarantineEntered(entered) => {
            stores.quarantine.update(cx, |q, cx| {
                q.set_quarantine(entered.conversation_id, entered.state, cx);
            });
        }
        DesktopEvent::QuarantineCleared(cleared) => {
            stores.quarantine.update(cx, |q, cx| {
                q.clear_quarantine(&cleared.conversation_id, cx);
            });
        }
    }
}

/// Spawns the app-lifetime foreground task that drains `DesktopEngine::subscribe_events()`
/// into GPUI entity stores, resyncing conversations and the active timeline on channel lag.
pub fn spawn_event_pump(cx: &mut App) -> Task<()> {
    let mut rx = AppStores::global(cx).engine.subscribe_events();
    let tokio_handle = runtime::handle(cx).clone();

    cx.spawn(async move |cx| {
        loop {
            let (next_rx, item) = {
                let mut rx_moved = rx;
                let jh = tokio_handle.spawn(async move {
                    let item = recv_event_or_resync(&mut rx_moved).await;
                    (rx_moved, item)
                });
                match jh.await {
                    Ok(pair) => pair,
                    Err(_) => break,
                }
            };
            rx = next_rx;

            match item {
                Some(EventStreamItem::Event(event)) => {
                    cx.update(|cx| dispatch_desktop_event(event, cx));
                }
                Some(EventStreamItem::ResyncRequired { lagged_count }) => {
                    tracing::warn!("DesktopEvent pump lagged by {lagged_count} events; resyncing");
                    cx.update(|cx| {
                        conversations::reload_conversations(cx);
                        if let Some(cid) = AppStores::global(cx)
                            .conversations
                            .read(cx)
                            .selected_id
                            .clone()
                        {
                            messages::load_conversation_messages(cid, cx);
                        }
                    });
                }
                None => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{
        BrowserOpener, Conversation, DesktopPreferences, Message, QuarantineClearedEvent,
        QuarantineEnteredEvent, QuarantineStateView, ReactionEvent, TypingEvent,
        WsConnectionStatus,
    };
    use chrono::{Duration, Utc};
    use gpui::{TestAppContext, WindowAppearance};
    use std::collections::HashMap;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn channel_mode_filters_alerts_without_dropping_messages(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| crate::platform::install_app_identity(cx));
        let tmp = tempfile::tempdir().unwrap();
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));
        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            crate::theme::CatbirdTheme::init(
                cx,
                &DesktopPreferences::default(),
                WindowAppearance::Light,
            );
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |auth, cx| {
                auth.set_user(
                    catmos_desktop_core::AuthResponse {
                        did: "did:plc:alice".to_owned(),
                        handle: "alice.test".to_owned(),
                        display_name: None,
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                )
            });
            stores
        });
        let mut message = Message {
            id: "m1".to_string(),
            conversation_id: "c1".to_string(),
            sender_did: "did:plc:bob".to_string(),
            sender_handle: "bob.bsky.social".to_string(),
            content: "Hello GPUI".to_string(),
            timestamp: "2026-12-23T12:00:00Z".to_string(),
            sequence_number: 1,
            status: "sent".to_string(),
            is_own: Some(false),
            message_type: "text".to_string(),
            image: None,
            audio: None,
            audio_attachment: None,
            embed: None,
            reaction: None,
            reactions: HashMap::new(),
            collapsed_by_local_block: false,
        };
        for (id, mode, text, expected) in [
            (
                "1",
                ChannelNotificationMode::Mentions,
                "Ordinary message",
                0,
            ),
            (
                "2",
                ChannelNotificationMode::Mentions,
                "@alice.test.evil",
                0,
            ),
            ("3", ChannelNotificationMode::Mentions, "Hi @ALICE.test!", 1),
            ("4", ChannelNotificationMode::Muted, "Hi @alice.test!", 1),
            ("5", ChannelNotificationMode::All, "Ordinary message", 2),
        ] {
            message.id = id.into();
            message.content = text.into();
            cx.update(|cx| {
                stores.workspaces.update(cx, |ws, cx| {
                    ws.set_channel_notification_mode("c1".into(), mode, cx)
                });
                dispatch_desktop_event(DesktopEvent::IncomingMessage(message.clone()), cx);
            });
            assert_eq!(cx.shown_system_notifications().len(), expected, "{text}");
        }
        assert_eq!(
            stores
                .messages
                .read_with(cx, |m, _| m.messages_for("c1").len()),
            5
        );
    }

    #[gpui::test]
    async fn dispatch_desktop_event_updates_conversations_messages_reactions_typing_and_quarantine(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            crate::theme::CatbirdTheme::init(
                cx,
                &DesktopPreferences::default(),
                WindowAppearance::Light,
            );
            let stores = AppStores::install(cx, engine);
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "c1".to_string(),
                        group_id: "g1".to_string(),
                        display_name: "General".to_string(),
                        description: None,
                        members: vec!["did:plc:alice".to_string(), "did:plc:bob".to_string()],
                        last_message: None,
                        last_message_at: None,
                        unread_count: 0,
                        is_group: true,
                        avatar_data_url: None,
                        conversation_kind: None,
                        workspace_binding: None,
                        post_policy: None,
                    }],
                    cx,
                );
            });

            dispatch_desktop_event(
                DesktopEvent::ConnectionStatus(WsConnectionStatus::Connected),
                cx,
            );
            assert_eq!(
                stores.conversations.read(cx).connection_status,
                WsConnectionStatus::Connected
            );

            dispatch_desktop_event(
                DesktopEvent::IncomingMessage(Message {
                    id: "m1".to_string(),
                    conversation_id: "c1".to_string(),
                    sender_did: "did:plc:bob".to_string(),
                    sender_handle: "bob.bsky.social".to_string(),
                    content: "Hello GPUI".to_string(),
                    timestamp: "2026-12-23T12:00:00Z".to_string(),
                    sequence_number: 1,
                    status: "sent".to_string(),
                    is_own: Some(false),
                    message_type: "text".to_string(),
                    image: None,
                    audio: None,
                    audio_attachment: None,
                    embed: None,
                    reaction: None,
                    reactions: HashMap::new(),
                    collapsed_by_local_block: false,
                }),
                cx,
            );
            assert_eq!(stores.messages.read(cx).messages_for("c1").len(), 1);
            assert_eq!(stores.conversations.read(cx).items[0].unread_count, 1);

            dispatch_desktop_event(
                DesktopEvent::Reaction(ReactionEvent {
                    conversation_id: "c1".to_string(),
                    message_id: "m1".to_string(),
                    sender_did: "did:plc:alice".to_string(),
                    emoji: "🔥".to_string(),
                    action: "add".to_string(),
                }),
                cx,
            );
            assert_eq!(
                stores.messages.read(cx).messages_for("c1")[0]
                    .reactions
                    .get("🔥")
                    .map(Vec::len),
                Some(1)
            );

            dispatch_desktop_event(
                DesktopEvent::Reaction(ReactionEvent {
                    conversation_id: "c1".to_string(),
                    message_id: "m1".to_string(),
                    sender_did: "did:plc:alice".to_string(),
                    emoji: "🔥".to_string(),
                    action: "remove".to_string(),
                }),
                cx,
            );
            assert!(
                stores.messages.read(cx).messages_for("c1")[0]
                    .reactions
                    .is_empty()
            );

            let future_expiry = (Utc::now() + Duration::seconds(8)).to_rfc3339();
            dispatch_desktop_event(
                DesktopEvent::Typing(TypingEvent {
                    typing_id: "t1".to_string(),
                    conversation_id: "c1".to_string(),
                    actor_did: "did:plc:bob".to_string(),
                    actor_device_id: "dev-bob".to_string(),
                    is_typing: true,
                    expires_at: future_expiry,
                }),
                cx,
            );
            assert_eq!(
                stores.typing.read(cx).active_typers("c1"),
                vec!["did:plc:bob".to_string()]
            );

            dispatch_desktop_event(
                DesktopEvent::QuarantineEntered(QuarantineEnteredEvent {
                    conversation_id: "c1".to_string(),
                    state: QuarantineStateView {
                        reason_tag: "fork_detected".to_string(),
                        since_ms: 1_700_000_000_000,
                        suspected_dids: vec!["did:plc:bob".to_string()],
                    },
                }),
                cx,
            );
            assert!(stores.quarantine.read(cx).get("c1").is_some());

            dispatch_desktop_event(
                DesktopEvent::QuarantineCleared(QuarantineClearedEvent {
                    conversation_id: "c1".to_string(),
                }),
                cx,
            );
            assert!(stores.quarantine.read(cx).get("c1").is_none());
        });
    }
}
