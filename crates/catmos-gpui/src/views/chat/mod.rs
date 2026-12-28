//! Core messaging views: sidebar, chat header, quarantine banner, virtualized
//! message timeline, media bubbles, and composer (Task 9).

pub mod chat_header;
pub use chat_header as header;
pub mod composer;
pub mod media_cache;
pub mod mentions;
pub mod message_bubble;
pub mod message_list;
pub mod sidebar;

pub use chat_header::{ChatHeaderView, QuarantineBanner, quarantine_reason_copy};
pub use composer::{ComposerView, StagedImage};
pub use media_cache::{
    BlueskyPostPreview, CachedChatImage, ChatImageCache, avatar_initials, format_clock_time,
    format_date_separator, format_date_separator_iso, format_duration_ms, format_sidebar_time,
    open_https_url, parse_bluesky_post_ref, render_avatar_badge, validate_avatar_url,
    validate_https_url,
};
pub use mentions::{
    ActiveMention, MentionCandidate, apply_mention_replacement, build_local_mention_candidates,
    detect_active_mention, filter_and_rank_mentions, format_mention_insertion,
};
pub use message_bubble::{
    ClusterPosition, LightboxImage, LinkEmbedData, MessageBubble, MessageBubbleView,
    ParsedMessageContent, QUICK_REACTION_EMOJIS, ReplyReference, TextSegment, bubble_corner_radii,
    cluster_vertical_padding, format_reply_payload, parse_message_envelope, tokenize_urls,
};
pub use message_list::{MessageListView, MessageRowItem};
pub use sidebar::{FollowProfile, SidebarView};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use catmos_desktop_core::{
        AudioAttachment, AuthResponse, BrowserOpener, Conversation, DesktopEngine,
        DesktopPreferences, Message, QuarantineStateView, TypingEvent, WsConnectionStatus,
    };
    use chrono::{Duration as ChronoDuration, Utc};
    use gpui::{
        AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, TestAppContext,
        Window, WindowAppearance, div,
    };

    use super::*;
    use crate::audio::AudioPlayerController;
    use crate::state::AppStores;
    use crate::theme::{AccentPalette, CatbirdTheme, ResolvedScheme, ThemeScheme};

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    struct ChatCompositeHarness {
        sidebar: Entity<SidebarView>,
        header: Entity<ChatHeaderView>,
        messages: Entity<MessageListView>,
        composer: Entity<ComposerView>,
    }

    impl ChatCompositeHarness {
        fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
            Self {
                sidebar: cx.new(|cx| SidebarView::new(window, cx)),
                header: cx.new(|cx| ChatHeaderView::new(window, cx)),
                messages: cx.new(|cx| MessageListView::new(window, cx)),
                composer: cx.new(|cx| ComposerView::new(window, cx)),
            }
        }
    }

    impl Render for ChatCompositeHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let c = CatbirdTheme::global(cx).colors;
            div()
                .flex()
                .flex_row()
                .size_full()
                .bg(c.bg_app)
                .child(self.sidebar.clone())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .child(self.header.clone())
                        .child(self.messages.clone())
                        .child(self.composer.clone()),
                )
        }
    }

    #[gpui::test]
    async fn chat_views_render_across_light_dim_and_true_black_themes(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            cx.set_global(AudioPlayerController::new_headless());
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:self00000000000000000000".to_string(),
                        handle: "self.bsky.social".to_string(),
                        display_name: Some("Self".to_string()),
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "c1".to_string(),
                        group_id: "g1".to_string(),
                        display_name: "Catbird Lounge".to_string(),
                        description: Some("Team chat".to_string()),
                        members: vec![
                            "did:plc:self00000000000000000000".to_string(),
                            "did:plc:alice0000000000000000000".to_string(),
                        ],
                        last_message: Some("Welcome!".to_string()),
                        last_message_at: Some("2026-12-23T12:00:00Z".to_string()),
                        unread_count: 1,
                        is_group: true,
                        avatar_data_url: None,
                        conversation_kind: None,
                        workspace_binding: None,
                        post_policy: None,
                    }],
                    cx,
                );
                c.select(Some("c1".to_string()), cx);
                c.set_connection_status(WsConnectionStatus::Connected, cx);
            });
            stores.messages.update(cx, |m, cx| {
                let mut reactions = HashMap::new();
                reactions.insert(
                    "🔥".to_string(),
                    vec!["did:plc:alice0000000000000000000".to_string()],
                );
                m.set_messages(
                    "c1".to_string(),
                    vec![
                        Message {
                            id: "m-sys".to_string(),
                            conversation_id: "c1".to_string(),
                            sender_did: "did:plc:alice0000000000000000000".to_string(),
                            sender_handle: String::new(),
                            content: "You joined this conversation".to_string(),
                            timestamp: "2026-12-22T11:59:00Z".to_string(),
                            sequence_number: 1,
                            status: "delivered".to_string(),
                            is_own: Some(false),
                            message_type: "system".to_string(),
                            image: None,
                            audio: None,
                            audio_attachment: None,
                            embed: None,
                            reaction: None,
                            reactions: HashMap::new(),
                            collapsed_by_local_block: false,
                        },
                        Message {
                            id: "m-1".to_string(),
                            conversation_id: "c1".to_string(),
                            sender_did: "did:plc:alice0000000000000000000".to_string(),
                            sender_handle: "alice.bsky.social".to_string(),
                            content: "Welcome! https://catbird.blue".to_string(),
                            timestamp: "2026-12-22T12:00:00Z".to_string(),
                            sequence_number: 2,
                            status: "delivered".to_string(),
                            is_own: Some(false),
                            message_type: "text".to_string(),
                            image: None,
                            audio: None,
                            audio_attachment: None,
                            embed: Some(serde_json::json!({
                                "type": "link",
                                "data": {
                                    "url": "https://catbird.blue",
                                    "title": "Catbird",
                                    "description": "Bluesky client"
                                }
                            })),
                            reaction: None,
                            reactions,
                            collapsed_by_local_block: false,
                        },
                        Message {
                            id: "m-2".to_string(),
                            conversation_id: "c1".to_string(),
                            sender_did: "did:plc:self00000000000000000000".to_string(),
                            sender_handle: "self.bsky.social".to_string(),
                            content: "First outgoing bubble in cluster".to_string(),
                            timestamp: "2026-12-23T12:01:00Z".to_string(),
                            sequence_number: 3,
                            status: "delivered".to_string(),
                            is_own: Some(true),
                            message_type: "text".to_string(),
                            image: None,
                            audio: None,
                            audio_attachment: None,
                            embed: None,
                            reaction: None,
                            reactions: HashMap::new(),
                            collapsed_by_local_block: false,
                        },
                        Message {
                            id: "m-3".to_string(),
                            conversation_id: "c1".to_string(),
                            sender_did: "did:plc:self00000000000000000000".to_string(),
                            sender_handle: "self.bsky.social".to_string(),
                            content: "Second outgoing bubble with gradient".to_string(),
                            timestamp: "2026-12-23T12:02:00Z".to_string(),
                            sequence_number: 4,
                            status: "sent".to_string(),
                            is_own: Some(true),
                            message_type: "text".to_string(),
                            image: None,
                            audio: None,
                            audio_attachment: None,
                            embed: None,
                            reaction: None,
                            reactions: HashMap::new(),
                            collapsed_by_local_block: false,
                        },
                        Message {
                            id: "m-voice".to_string(),
                            conversation_id: "c1".to_string(),
                            sender_did: "did:plc:alice0000000000000000000".to_string(),
                            sender_handle: "alice.bsky.social".to_string(),
                            content: String::new(),
                            timestamp: "2026-12-23T12:05:00Z".to_string(),
                            sequence_number: 5,
                            status: "delivered".to_string(),
                            is_own: Some(false),
                            message_type: "audio".to_string(),
                            image: None,
                            audio: Some(AudioAttachment {
                                blob_id: "v-1".to_string(),
                                key: vec![0; 32],
                                iv: vec![0; 12],
                                key_b64: String::new(),
                                iv_b64: String::new(),
                                sha256: "abc".to_string(),
                                content_type: "audio/ogg; codecs=opus".to_string(),
                                size: 2048,
                                duration_ms: 9_000,
                                waveform: vec![0.2, 0.7, 0.4, 0.9, 0.5],
                                transcript: Some("Voice transcript".to_string()),
                            }),
                            audio_attachment: None,
                            embed: None,
                            reaction: None,
                            reactions: HashMap::new(),
                            collapsed_by_local_block: false,
                        },
                    ],
                    false,
                    cx,
                );
            });
            stores.typing.update(cx, |t, cx| {
                t.record_event(
                    TypingEvent {
                        typing_id: "t-comp-1".to_string(),
                        conversation_id: "c1".to_string(),
                        actor_did: "did:plc:alice0000000000000000000".to_string(),
                        actor_device_id: "dev-1".to_string(),
                        is_typing: true,
                        expires_at: (Utc::now() + ChronoDuration::seconds(30)).to_rfc3339(),
                    },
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
        });

        let (_harness, visual_cx) = cx.add_window_view(ChatCompositeHarness::new);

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
                CatbirdTheme::set_scheme(cx, scheme);
                CatbirdTheme::set_accent(cx, accent);
                assert_eq!(CatbirdTheme::global(cx).resolved_scheme, expected);
                assert_eq!(CatbirdTheme::global(cx).accent, accent);
            });
            visual_cx.refresh().unwrap();
        }
    }
}
