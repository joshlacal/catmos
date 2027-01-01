//! Opt-in deterministic fixture mode for Task 12 visual QA screenshots.
//!
//! Strictly inactive unless `--demo` or `CATMOS_GPUI_DEMO=1` is explicitly
//! provided, so normal launches obey `ctl #2` and never touch user data or
//! seed synthetic state.

use std::collections::HashMap;
use std::sync::Arc;

use catbird_mls::client::{
    LabyrinthBackupStatus, RegisteredDeviceInfo, personal_mailbox_space_uri,
};
use catmos_desktop_core::{
    AudioAttachment, AuthResponse, CategoryRecordDto, ChannelHistoryPolicy, ChannelPostPolicy,
    ChannelRecordDto, Conversation, GroupMember, ImageAttachment, JoinedGroupWithoutChannels,
    MemberRole, Message, ProfileView, QuarantineStateView, TypingEvent, WorkspaceBinding,
    WorkspaceBindingStatus, WorkspaceConfigDto, WorkspaceDiscoverySnapshot, WorkspaceDriftReport,
    WorkspaceSummary, WsConnectionStatus,
};
use chrono::{Duration, Local, NaiveTime, TimeZone, Utc};
use gpui::App;

use crate::state::ui::WorkspaceModalTab;
use crate::state::{
    ActiveModal, AppRoute, AppStores, ChatEnrollment, ChatEnrollmentState, SettingsTab,
};
use crate::theme::{AccentPalette, ThemeScheme};
use crate::views::chat::media_cache::{
    CachedChatImage, ChatImageCache, bgra_frame_to_render_image,
};
use crate::views::welcome::WelcomeStep;

const DEMO_ACCOUNT_DID: &str = "did:plc:demo00000000000000000001";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoScreen {
    Auth,
    Welcome,
    Workspace,
    Workspaces,
    WorkspaceModal,
    Attachment,
    Inspector,
    CommandPalette,
    Settings(SettingsTab),
    Backup,
}

impl DemoScreen {
    pub fn from_env_str(raw: &str, tab: Option<&str>) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auth" | "login" => Self::Auth,
            "attachment" => Self::Attachment,
            "welcome" | "onboarding" => Self::Welcome,
            "workspaces" | "channels" => Self::Workspaces,
            "workspace_modal" | "workspace-modal" => Self::WorkspaceModal,
            "inspector" | "members" => Self::Inspector,
            "command_palette" | "command-palette" | "palette" => Self::CommandPalette,
            "settings" => {
                let resolved_tab = match tab.unwrap_or("").trim().to_ascii_lowercase().as_str() {
                    "notifications" | "tray" => SettingsTab::Notifications,
                    "account" => SettingsTab::Account,
                    "shortcuts" => SettingsTab::Shortcuts,
                    _ => SettingsTab::Appearance,
                };
                Self::Settings(resolved_tab)
            }
            "backup" | "backup_settings" | "backup-settings" => Self::Backup,
            _ => Self::Workspace,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoConfig {
    pub screen: DemoScreen,
    pub scheme: ThemeScheme,
    pub accent: AccentPalette,
    pub welcome_step: Option<WelcomeStep>,
}

/// Seed local photos through the normal avatar cache. These opaque keys
/// never leave the offline demo or reach the remote fetcher.
fn demo_photo(cache: &ChatImageCache, name: &str, bytes: &[u8]) -> Option<String> {
    let key = format!("demo://avatars/{name}");
    let frame = catmos_desktop_core::media::decode_image_to_bgra(bytes).ok()?;
    let size = frame.bgra.len();
    cache.insert_avatar(key.clone(), bgra_frame_to_render_image(frame)?, size);
    Some(key)
}

// Reuse the bundled winter photo as a real attachment in Weekend Walks.
// A cache miss would start a blob fetch, so only attach after seeding succeeds.
fn demo_walk_photo(cache: &ChatImageCache, bytes: &[u8]) -> Option<ImageAttachment> {
    let frame = catmos_desktop_core::media::decode_image_to_bgra(bytes).ok()?;
    let blob_id = "demo://images/walks".to_string();
    let content_type = "image/webp".to_string();
    let (width, height) = (frame.width, frame.height);
    let byte_size = frame.bgra.len();
    cache.insert_image(
        blob_id.clone(),
        CachedChatImage {
            render_image: bgra_frame_to_render_image(frame)?,
            raw_bytes: bytes.to_vec(),
            content_type: content_type.clone(),
            width,
            height,
            byte_size,
        },
    );
    Some(ImageAttachment {
        blob_id,
        key_b64: String::new(),
        iv_b64: String::new(),
        sha256: String::new(),
        content_type,
        size: bytes.len(),
        width,
        height,
        alt_text: Some("A person in a dark coat walks down a snowy path. Bare trees arch over the trail and a lamppost stands beside a low fence.".to_owned()),
        blurhash: None,
    })
}

fn demo_text(
    room: &str,
    sender: &str,
    content: &str,
    timestamp: String,
    sequence_number: u64,
) -> Message {
    Message {
        id: format!("{room}-text-{sequence_number}"),
        conversation_id: room.to_owned(),
        sender_did: sender.to_owned(),
        sender_handle: String::new(),
        content: content.to_owned(),
        timestamp,
        sequence_number,
        status: "delivered".to_owned(),
        is_own: Some(false),
        message_type: "text".to_owned(),
        image: None,
        audio: None,
        audio_attachment: None,
        embed: None,
        reaction: None,
        reactions: HashMap::new(),
        collapsed_by_local_block: false,
    }
}

/// Optional logical window size for reproducible offline layout checks.
pub(crate) fn parse_window_size(value: &str) -> Option<(u16, u16)> {
    let (width, height) = value.trim().split_once('x')?;
    let width = width.parse().ok()?;
    let height = height.parse().ok()?;
    (width >= 720 && height >= 520).then_some((width, height))
}

impl DemoConfig {
    /// Parses `--demo` / `CATMOS_GPUI_DEMO=1` from CLI args and environment.
    /// Returns `None` on every normal launch.
    pub fn from_env_and_args() -> Option<Self> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let has_flag = args.iter().any(|a| a == "--demo");
        let has_env = std::env::var("CATMOS_GPUI_DEMO").ok().is_some_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        });
        if !has_flag && !has_env {
            return None;
        }

        let screen_raw = std::env::var("CATMOS_GPUI_DEMO_SCREEN").unwrap_or_default();
        let tab_raw = std::env::var("CATMOS_GPUI_DEMO_TAB").ok();
        let theme_raw = std::env::var("CATMOS_GPUI_DEMO_THEME").unwrap_or_else(|_| "dim".into());
        let accent_raw =
            std::env::var("CATMOS_GPUI_DEMO_ACCENT").unwrap_or_else(|_| "catbird".into());
        let welcome_step = std::env::var("CATMOS_GPUI_DEMO_STEP")
            .ok()
            .and_then(|s| WelcomeStep::from_query(&s));

        Some(Self {
            screen: DemoScreen::from_env_str(&screen_raw, tab_raw.as_deref()),
            scheme: ThemeScheme::from_pref_str(&theme_raw),
            accent: AccentPalette::from_pref_str(&accent_raw),
            welcome_step,
        })
    }

    /// Deterministic verified group members for Inspector QA screenshots.
    pub fn sample_group_members() -> Vec<GroupMember> {
        vec![
            GroupMember {
                did: DEMO_ACCOUNT_DID.to_owned(),
                handle: "josh.catbird.blue".to_string(),
                display_name: Some("Josh".to_string()),
                role: "admin".to_string(),
            },
            GroupMember {
                did: "did:plc:demo00000000000000000002".to_string(),
                handle: "alice.bsky.social".to_string(),
                display_name: Some("Alice".to_string()),
                role: "admin".to_string(),
            },
            GroupMember {
                did: "did:plc:demo00000000000000000003".to_string(),
                handle: "bob.bsky.social".to_string(),
                display_name: Some("Bob".to_string()),
                role: "member".to_string(),
            },
        ]
    }

    /// Deterministic encrypted backup status for Backup Settings QA screenshots.
    pub fn sample_backup_status() -> LabyrinthBackupStatus {
        LabyrinthBackupStatus {
            backup_enabled: true,
            archive_established: true,
            mailbox_space_uri: personal_mailbox_space_uri(DEMO_ACCOUNT_DID),
            has_recovery_code: true,
            has_passkey_prf: false,
            recovery_needs_attention: false,
            recovery_generation: 2,
            epoch_seq: 14,
            active_device_ids: vec!["demo-macbook-pro".to_string(), "demo-iphone-16".to_string()],
            recovery_method_stale: false,
            rotation_exclusions: Vec::new(),
            pending_directory_epoch: None,
            directory_publication_stalled: false,
            directory_publication_retry_count: 0,
            directory_publication_error: None,
        }
    }

    /// Deterministic registered devices `(current_device_id, devices)` for Backup Settings QA.
    pub fn sample_registered_devices() -> (Option<String>, Vec<RegisteredDeviceInfo>) {
        (
            Some("demo-macbook-pro".to_string()),
            vec![
                RegisteredDeviceInfo {
                    device_id: "demo-macbook-pro".to_string(),
                    device_name: Some("MacBook Pro (This Device)".to_string()),
                    signature_public_key: vec![1, 2, 3, 4],
                    key_id: "key-demo-macbook-pro".to_string(),
                    auth_generation: 2,
                    status: "active".to_string(),
                    created_at: "2026-12-01T10:00:00Z".to_string(),
                    last_active_at: Some("2026-12-23T15:10:00Z".to_string()),
                    dormant_at: None,
                    labyrinth_device_key_hex: Some("a1b2c3d4e5f60718".to_string()),
                    is_current_device: true,
                    unrecognized: false,
                    predates_this_device: false,
                    admitted_this_device: false,
                },
                RegisteredDeviceInfo {
                    device_id: "demo-iphone-16".to_string(),
                    device_name: Some("iPhone 16 Pro".to_string()),
                    signature_public_key: vec![5, 6, 7, 8],
                    key_id: "key-demo-iphone-16".to_string(),
                    auth_generation: 2,
                    status: "active".to_string(),
                    created_at: "2026-12-02T14:30:00Z".to_string(),
                    last_active_at: Some("2026-12-23T14:55:00Z".to_string()),
                    dormant_at: None,
                    labyrinth_device_key_hex: Some("9988776655443322".to_string()),
                    is_current_device: false,
                    unrecognized: false,
                    predates_this_device: false,
                    admitted_this_device: true,
                },
            ],
        )
    }

    /// Populates `AppStores` with deterministic offline visual QA fixtures.
    pub fn apply_to_stores(&self, cx: &mut App) {
        cx.set_global(DemoMode(true));
        let stores = AppStores::global(cx).clone();

        stores.prefs.update(cx, |prefs, cx| {
            prefs.set_scheme(self.scheme, cx);
            prefs.set_accent(self.accent, cx);
        });

        if self.screen == DemoScreen::Auth {
            stores.auth.update(cx, |a, cx| a.reset(cx));
            stores
                .ui
                .update(cx, |ui, cx| ui.set_route(AppRoute::Auth, cx));
            return;
        }

        let own_did = DEMO_ACCOUNT_DID.to_owned();
        let alice_did = "did:plc:demo00000000000000000002".to_string();
        let bob_did = "did:plc:demo00000000000000000003".to_string();

        stores.auth.update(cx, |auth, cx| {
            auth.set_user(
                AuthResponse {
                    did: own_did.clone(),
                    handle: "josh.catbird.blue".to_string(),
                    display_name: Some("Josh".to_string()),
                    avatar: None,
                    granted_scopes: Vec::new(),
                    approving_member_did: None,
                },
                cx,
            );
        });
        stores.prefs.update(cx, |prefs, cx| {
            prefs.set_active_did(Some(own_did.clone()), cx);
            let _ = prefs.set_welcome_completed(&own_did, self.screen != DemoScreen::Welcome, cx);
            if !prefs.is_pinned("demo-lounge") {
                prefs.toggle_pin("demo-lounge", cx);
            }
            if !prefs.is_muted("demo-ops") {
                prefs.toggle_mute("demo-ops", cx);
            }
        });

        let cache = ChatImageCache::global_or_init(cx);
        stores.profiles.update(cx, |profiles, cx| {
            profiles.upsert_many(
                vec![
                    ProfileView {
                        did: own_did.clone(),
                        handle: "josh.catbird.blue".to_string(),
                        display_name: Some("Josh".to_string()),
                        avatar: None,
                    },
                    ProfileView {
                        did: alice_did.clone(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: demo_photo(
                            &cache,
                            "alice",
                            include_bytes!("../assets/demo/alice.webp"),
                        ),
                    },
                    ProfileView {
                        did: bob_did.clone(),
                        handle: "bob.bsky.social".to_string(),
                        display_name: Some("Bob".to_string()),
                        avatar: demo_photo(
                            &cache,
                            "bob",
                            include_bytes!("../assets/demo/bob.webp"),
                        ),
                    },
                ],
                cx,
            );
        });

        stores.enrollment.update(cx, |enrollment, cx| {
            let state = match self.welcome_step {
                Some(WelcomeStep::Restore) => ChatEnrollmentState::NeedsRestore,
                _ => ChatEnrollmentState::Active,
            };
            // Shows the notice a linked device gets before its backup is unlocked.
            let history_locked = std::env::var_os("CATMOS_GPUI_DEMO_HISTORY_LOCKED").is_some();
            let mut backup_status = Self::sample_backup_status();
            backup_status.archive_established = !history_locked;
            enrollment.set(
                ChatEnrollment {
                    did: own_did.clone(),
                    state,
                    message: None,
                    missing_scopes: Vec::new(),
                    first_device: state != ChatEnrollmentState::NeedsRestore && !history_locked,
                    protected: self.welcome_step != Some(WelcomeStep::Protect),
                    status: (state != ChatEnrollmentState::NeedsRestore).then_some(backup_status),
                },
                cx,
            );
        });

        // Anchor demo timestamps against today's local date so the timeline reliably
        // showcases both "Yesterday" and "Today" date separators regardless of time of day.
        let today_local = Local::now().date_naive();
        let yesterday_local = today_local - Duration::days(1);
        let iso_at = |date: chrono::NaiveDate, h: u32, m: u32| -> String {
            let naive = date.and_time(NaiveTime::from_hms_opt(h, m, 0).expect("valid demo time"));
            Local
                .from_local_datetime(&naive)
                .earliest()
                .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
                .unwrap_or_else(|| format!("{date}T{h:02}:{m:02}:00Z"))
        };
        let alice_preview = "Did the GPUI build land yet?";
        let ops_preview = "macOS Metal + Linux wgpu + Windows DX11 green";
        let mut rooms = vec![
            Conversation {
                id: "demo-lounge".to_string(),
                group_id: "group-demo-lounge-0010".to_string(),
                display_name: "Catbird Lounge".to_string(),
                description: Some("Post-quantum 0x0010 MLS engineering room".to_string()),
                members: vec![own_did.clone(), alice_did.clone(), bob_did.clone()],
                last_message: Some("Voice note (0:14)".to_string()),
                last_message_at: Some(iso_at(today_local, 10, 18)),
                unread_count: 0,
                is_group: true,
                avatar_data_url: demo_photo(
                    &cache,
                    "lounge",
                    include_bytes!("../assets/brand/bird-256.webp"),
                ),
                conversation_kind: None,
                workspace_binding: None,
                post_policy: None,
            },
            Conversation {
                id: "demo-alice".to_string(),
                group_id: "group-demo-alice".to_string(),
                display_name: "Alice".to_string(),
                description: None,
                members: vec![own_did.clone(), alice_did.clone()],
                last_message: Some(alice_preview.to_owned()),
                last_message_at: Some(iso_at(today_local, 10, 13)),
                unread_count: 2,
                is_group: false,
                avatar_data_url: None,
                conversation_kind: None,
                workspace_binding: None,
                post_policy: None,
            },
            Conversation {
                id: "demo-ops".to_string(),
                group_id: "group-demo-ops".to_string(),
                display_name: "Release Ops".to_string(),
                description: Some("3-OS packaging & interop".to_string()),
                members: vec![own_did.clone(), bob_did.clone()],
                last_message: Some(ops_preview.to_owned()),
                last_message_at: Some(iso_at(today_local, 9, 40)),
                unread_count: 5,
                is_group: true,
                avatar_data_url: None,
                conversation_kind: None,
                workspace_binding: None,
                post_policy: None,
            },
        ];
        // Exercise a filled sidebar with both real image decodes and initial fallbacks.
        for (slug, title, preview, days, bytes) in [
            (
                "film",
                "Film Club",
                "Next screening: Inland Empire?",
                2,
                include_bytes!("../assets/demo/film.webp").as_slice(),
            ),
            (
                "ben",
                "Ben Ortiz",
                "Pushed the color tweak.",
                3,
                include_bytes!("../assets/demo/ben.webp").as_slice(),
            ),
            (
                "walks",
                "Weekend Walks",
                "Trail looks great after the snow.",
                4,
                include_bytes!("../assets/demo/walks.webp").as_slice(),
            ),
            (
                "maya",
                "Maya Bell",
                "Can you send the raw shots?",
                5,
                include_bytes!("../assets/demo/maya.webp").as_slice(),
            ),
            (
                "studio",
                "Studio",
                "Layout v3 is ready for review.",
                6,
                include_bytes!("../assets/demo/studio.webp").as_slice(),
            ),
        ] {
            let is_group = !matches!(slug, "ben" | "maya");
            let peer = format!("did:example:{slug}");
            let photo = demo_photo(&cache, slug, bytes);
            if !is_group {
                stores.profiles.update(cx, |profiles, cx| {
                    profiles.upsert(
                        ProfileView {
                            did: peer.clone(),
                            handle: format!("{slug}.example"),
                            display_name: Some(title.to_owned()),
                            avatar: photo.clone(),
                        },
                        cx,
                    )
                });
            }
            let id = format!("demo-{slug}");
            let date = today_local - Duration::days(days);
            let timestamp = iso_at(date, 16, 20);
            let sender = if is_group { alice_did.clone() } else { peer };
            let mut members = vec![own_did.clone(), sender.clone()];
            let mut history = Vec::new();
            if is_group {
                members.push(bob_did.clone());
            }
            if slug == "walks"
                && let Some(image) = demo_walk_photo(&cache, bytes)
            {
                let mut photo = demo_text(&id, &sender, "", iso_at(date, 16, 19), 1);
                photo.image = Some(image);
                photo.message_type = "image".into();
                history.push(photo);
            }
            if slug == "film" {
                // A short reply followed by a second bubble from the same sender.
                let question = demo_text(
                    &id,
                    &bob_did,
                    "Are we doing a double feature?",
                    iso_at(date, 16, 15),
                    1,
                );
                let reply = crate::views::chat::format_reply_payload(
                    "I can make the late show.",
                    &question,
                );
                history.push(question);
                history.push(demo_text(&id, &sender, &reply, iso_at(date, 16, 19), 2));
            }
            rooms.push(Conversation {
                id: id.clone(),
                group_id: format!("group-{id}"),
                display_name: title.to_owned(),
                description: None,
                members,
                last_message: Some(preview.to_owned()),
                last_message_at: Some(timestamp.clone()),
                unread_count: 0,
                is_group,
                avatar_data_url: if is_group { photo } else { None },
                conversation_kind: None,
                workspace_binding: None,
                post_policy: None,
            });
            history.push(demo_text(
                &id,
                &sender,
                preview,
                timestamp,
                history.len() as u64 + 1,
            ));
            stores.messages.update(cx, |messages, cx| {
                messages.set_messages(id, history, false, cx)
            });
        }
        // Seed deterministic Atmosphere Group Workspaces & #channels for 3-column desktop QA.
        let ws_core_did = "did:plc:catbirdcoreworkspaceaa".to_string();
        let ws_tidder_did = "did:plc:tiddercommunityspaceaa".to_string();
        let blocked_did = "did:plc:blockedaccountdemoxxxx".to_string();
        let show_ws_unreads = matches!(
            self.screen,
            DemoScreen::Workspaces | DemoScreen::WorkspaceModal
        );

        let mk_binding =
            |ws_did: &str,
             ch_rkey: &str,
             space_uri: &str,
             history_policy: ChannelHistoryPolicy,
             post_policy: ChannelPostPolicy| WorkspaceBinding {
                group_did: ws_did.to_string(),
                channel_space_uri: space_uri.to_string(),
                channel_rkey: ch_rkey.to_string(),
                channel_mode: "mls".to_string(),
                history_policy,
                post_policy,
                predecessor_conversation_id: None,
                history_rolling_days: None,
            };

        let ch_general_id = "ws-core-general".to_string();
        let ch_announcements_id = "ws-core-announcements".to_string();
        let ch_protocol_id = "ws-core-mls-protocol".to_string();
        let ch_ci_id = "ws-core-ci-alerts".to_string();
        let ch_mods_id = "ws-core-mods".to_string();
        let ch_archived_id = "ws-core-q3-launch".to_string();
        let ch_tidder_lobby_id = "ws-tidder-lobby".to_string();

        let ws_core_default_space =
            format!("at:space/{ws_core_did}/blue.catbird.chat.channels/default");
        let ws_core_mods_space = format!("at:space/{ws_core_did}/blue.catbird.chat.channels/mods");
        let ws_tidder_default_space =
            format!("at:space/{ws_tidder_did}/blue.catbird.chat.channels/default");

        rooms.extend([
            Conversation {
                id: ch_general_id.clone(),
                group_id: "mls-ws-core-general".to_string(),
                display_name: "general".to_string(),
                description: Some("Team-wide updates and Architecture RFCs".to_string()),
                members: vec![own_did.clone(), alice_did.clone(), bob_did.clone()],
                last_message: Some("@josh Workspace 3-column rail looks super sharp!".to_string()),
                last_message_at: Some(iso_at(today_local, 10, 24)),
                unread_count: if show_ws_unreads { 3 } else { 0 },
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_core_did,
                    "3lchgeneral01",
                    &ws_core_default_space,
                    ChannelHistoryPolicy::Shared,
                    ChannelPostPolicy::AllMembers,
                )),
                post_policy: Some(ChannelPostPolicy::AllMembers),
            },
            Conversation {
                id: ch_announcements_id.clone(),
                group_id: "mls-ws-core-announcements".to_string(),
                display_name: "announcements".to_string(),
                description: Some("Release trains & ship notes (Admins only)".to_string()),
                members: vec![own_did.clone(), alice_did.clone(), bob_did.clone()],
                last_message: Some("Wave 1B desktop Workspaces shipped!".to_string()),
                last_message_at: Some(iso_at(today_local, 9, 50)),
                unread_count: if show_ws_unreads { 1 } else { 0 },
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_core_did,
                    "3lchannounce1",
                    &ws_core_default_space,
                    ChannelHistoryPolicy::Shared,
                    ChannelPostPolicy::AdminsOnly,
                )),
                post_policy: Some(ChannelPostPolicy::AdminsOnly),
            },
            Conversation {
                id: ch_protocol_id.clone(),
                group_id: "mls-ws-core-protocol".to_string(),
                display_name: "mls-protocol".to_string(),
                description: Some("OpenMLS 0x0010 & Partridge archive internals".to_string()),
                members: vec![own_did.clone(), alice_did.clone()],
                last_message: Some(
                    "Two-way binding verification passed all invariants.".to_string(),
                ),
                last_message_at: Some(iso_at(today_local, 9, 30)),
                unread_count: 0,
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_core_did,
                    "3lchprotocol1",
                    &ws_core_default_space,
                    ChannelHistoryPolicy::Shared,
                    ChannelPostPolicy::AllMembers,
                )),
                post_policy: Some(ChannelPostPolicy::AllMembers),
            },
            Conversation {
                id: ch_ci_id.clone(),
                group_id: "mls-ws-core-ci".to_string(),
                display_name: "ci-alerts".to_string(),
                description: Some("Automated build & test notifications".to_string()),
                members: vec![own_did.clone(), bob_did.clone()],
                last_message: Some("cargo clippy + test green on macOS arm64".to_string()),
                last_message_at: Some(iso_at(today_local, 8, 15)),
                unread_count: 0,
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_core_did,
                    "3lchcialerts1",
                    &ws_core_default_space,
                    ChannelHistoryPolicy::FromJoin,
                    ChannelPostPolicy::AllMembers,
                )),
                post_policy: Some(ChannelPostPolicy::AllMembers),
            },
            Conversation {
                id: ch_mods_id.clone(),
                group_id: "mls-ws-core-mods".to_string(),
                display_name: "mods".to_string(),
                description: Some("Role-gated moderation & roster triage".to_string()),
                members: vec![own_did.clone(), alice_did.clone()],
                last_message: Some("Reviewed pending join requests.".to_string()),
                last_message_at: Some(iso_at(yesterday_local, 19, 10)),
                unread_count: 0,
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_core_did,
                    "3lchmodsroom1",
                    &ws_core_mods_space,
                    ChannelHistoryPolicy::FromJoin,
                    ChannelPostPolicy::ModeratorsAndAdmins,
                )),
                post_policy: Some(ChannelPostPolicy::ModeratorsAndAdmins),
            },
            Conversation {
                id: ch_archived_id.clone(),
                group_id: "mls-ws-core-q3".to_string(),
                display_name: "q3-launch".to_string(),
                description: Some("Archived launch coordination channel".to_string()),
                members: vec![own_did.clone(), alice_did.clone(), bob_did.clone()],
                last_message: Some("Wrapped up Q3 milestones.".to_string()),
                last_message_at: Some(iso_at(yesterday_local, 14, 0)),
                unread_count: 0,
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_core_did,
                    "3lchq3launch1",
                    &ws_core_default_space,
                    ChannelHistoryPolicy::Shared,
                    ChannelPostPolicy::AllMembers,
                )),
                post_policy: Some(ChannelPostPolicy::AllMembers),
            },
            Conversation {
                id: ch_tidder_lobby_id.clone(),
                group_id: "mls-ws-tidder-lobby".to_string(),
                display_name: "lobby".to_string(),
                description: Some("Tidder BYO Atmosphere Group community chat".to_string()),
                members: vec![own_did.clone(), alice_did.clone(), bob_did.clone()],
                last_message: Some("Welcome to the BYO-hosted workspace!".to_string()),
                last_message_at: Some(iso_at(today_local, 10, 5)),
                unread_count: if show_ws_unreads { 2 } else { 0 },
                is_group: true,
                avatar_data_url: None,
                conversation_kind: Some("channel".to_string()),
                workspace_binding: Some(mk_binding(
                    &ws_tidder_did,
                    "3lchtidder001",
                    &ws_tidder_default_space,
                    ChannelHistoryPolicy::Shared,
                    ChannelPostPolicy::AllMembers,
                )),
                post_policy: Some(ChannelPostPolicy::AllMembers),
            },
        ]);

        stores.prefs.update(cx, |prefs, cx| {
            if !prefs.is_muted(&ch_ci_id) {
                prefs.toggle_mute(&ch_ci_id, cx);
            }
        });

        let demo_created_at = "2026-12-28T00:00:00.000Z".to_string();
        let workspace_snapshot = WorkspaceDiscoverySnapshot {
            workspaces: vec![
                WorkspaceSummary {
                    group_did: ws_core_did.clone(),
                    host_origin: "https://groups.catbird.blue".to_string(),
                    host_did: "did:web:groups.catbird.blue".to_string(),
                    handle: "core.groups.catbird.blue".to_string(),
                    display_name: "Catbird Core".to_string(),
                    description: Some("Catbird protocol & cross-platform engineering".to_string()),
                    member_count: 18,
                    viewer_roles: vec!["admin".to_string()],
                    viewer_mls_role: MemberRole::Admin,
                    config: WorkspaceConfigDto {
                        default_sequencer_did: "did:web:chat.catbird.blue".to_string(),
                        archive_indexer_did: None,
                        default_channel_space: ws_core_default_space.clone(),
                        default_channel_id: Some(ch_general_id.clone()),
                        default_history_visibility: Some("shared".to_string()),
                        created_at: demo_created_at.clone(),
                    },
                    categories: vec![
                        CategoryRecordDto {
                            rkey: "cat-general".to_string(),
                            name: "General".to_string(),
                            order: 100,
                            collapsed_by_default: false,
                            created_at: demo_created_at.clone(),
                        },
                        CategoryRecordDto {
                            rkey: "cat-eng".to_string(),
                            name: "Engineering".to_string(),
                            order: 200,
                            collapsed_by_default: false,
                            created_at: demo_created_at.clone(),
                        },
                        CategoryRecordDto {
                            rkey: "cat-staff".to_string(),
                            name: "Staff".to_string(),
                            order: 300,
                            collapsed_by_default: false,
                            created_at: demo_created_at.clone(),
                        },
                    ],
                    channels: vec![
                        ChannelRecordDto {
                            rkey: "3lchgeneral01".to_string(),
                            space_uri: ws_core_default_space.clone(),
                            channel_mode: "mls".to_string(),
                            conversation_id: ch_general_id.clone(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "general".to_string(),
                            topic: Some("Team-wide updates and Architecture RFCs".to_string()),
                            category_rkey: Some("cat-general".to_string()),
                            order: 100,
                            history_policy: ChannelHistoryPolicy::Shared,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::AllMembers,
                            invite_link_id: None,
                            invite_secret: None,
                            invite_mode: None,
                            archived: false,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                        ChannelRecordDto {
                            rkey: "3lchannounce1".to_string(),
                            space_uri: ws_core_default_space.clone(),
                            channel_mode: "mls".to_string(),
                            conversation_id: ch_announcements_id.clone(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "announcements".to_string(),
                            topic: Some("Release trains & ship notes".to_string()),
                            category_rkey: Some("cat-general".to_string()),
                            order: 200,
                            history_policy: ChannelHistoryPolicy::Shared,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::AdminsOnly,
                            invite_link_id: None,
                            invite_secret: None,
                            invite_mode: None,
                            archived: false,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                        ChannelRecordDto {
                            rkey: "3lchprotocol1".to_string(),
                            space_uri: ws_core_default_space.clone(),
                            channel_mode: "mls".to_string(),
                            conversation_id: ch_protocol_id.clone(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "mls-protocol".to_string(),
                            topic: Some("OpenMLS 0x0010 & Partridge archive internals".to_string()),
                            category_rkey: Some("cat-eng".to_string()),
                            order: 100,
                            history_policy: ChannelHistoryPolicy::Shared,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::AllMembers,
                            invite_link_id: None,
                            invite_secret: None,
                            invite_mode: None,
                            archived: false,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                        ChannelRecordDto {
                            rkey: "3lchdesign001".to_string(),
                            space_uri: ws_core_default_space.clone(),
                            channel_mode: "mls".to_string(),
                            conversation_id: "ws-core-design-unjoined".to_string(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "design-systems".to_string(),
                            topic: Some("Liquid Glass, tokens & GPUI parity".to_string()),
                            category_rkey: Some("cat-eng".to_string()),
                            order: 200,
                            history_policy: ChannelHistoryPolicy::Shared,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::AllMembers,
                            invite_link_id: Some("demo-invite-design".to_string()),
                            invite_secret: Some("demo-secret-design".to_string()),
                            invite_mode: Some("open".to_string()),
                            archived: false,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                        ChannelRecordDto {
                            rkey: "3lchcialerts1".to_string(),
                            space_uri: ws_core_default_space.clone(),
                            channel_mode: "mls".to_string(),
                            conversation_id: ch_ci_id.clone(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "ci-alerts".to_string(),
                            topic: Some("Automated build & test notifications".to_string()),
                            category_rkey: Some("cat-eng".to_string()),
                            order: 300,
                            history_policy: ChannelHistoryPolicy::FromJoin,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::AllMembers,
                            invite_link_id: None,
                            invite_secret: None,
                            invite_mode: None,
                            archived: false,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                        ChannelRecordDto {
                            rkey: "3lchmodsroom1".to_string(),
                            space_uri: ws_core_mods_space,
                            channel_mode: "mls".to_string(),
                            conversation_id: ch_mods_id.clone(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "mods".to_string(),
                            topic: Some("Role-gated moderation & roster triage".to_string()),
                            category_rkey: Some("cat-staff".to_string()),
                            order: 100,
                            history_policy: ChannelHistoryPolicy::FromJoin,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::ModeratorsAndAdmins,
                            invite_link_id: None,
                            invite_secret: None,
                            invite_mode: None,
                            archived: false,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                        ChannelRecordDto {
                            rkey: "3lchq3launch1".to_string(),
                            space_uri: ws_core_default_space.clone(),
                            channel_mode: "mls".to_string(),
                            conversation_id: ch_archived_id.clone(),
                            sequencer_did: "did:web:chat.catbird.blue".to_string(),
                            name: "q3-launch".to_string(),
                            topic: Some("Archived launch coordination channel".to_string()),
                            category_rkey: Some("cat-staff".to_string()),
                            order: 200,
                            history_policy: ChannelHistoryPolicy::Shared,
                            rolling_days: None,
                            post_policy: ChannelPostPolicy::AllMembers,
                            invite_link_id: None,
                            invite_secret: None,
                            invite_mode: None,
                            archived: true,
                            created_at: demo_created_at.clone(),
                            binding_status: WorkspaceBindingStatus::Verified,
                        },
                    ],
                },
                WorkspaceSummary {
                    group_did: ws_tidder_did.clone(),
                    host_origin: "https://groups.tidder.online".to_string(),
                    host_did: "did:web:groups.tidder.online".to_string(),
                    handle: "tidder.groups.tidder.online".to_string(),
                    display_name: "Tidder Community".to_string(),
                    description: Some("BYO Atmosphere Group host".to_string()),
                    member_count: 42,
                    viewer_roles: vec!["moderator".to_string()],
                    viewer_mls_role: MemberRole::Moderator,
                    config: WorkspaceConfigDto {
                        default_sequencer_did: "did:web:chat.catbird.blue".to_string(),
                        archive_indexer_did: None,
                        default_channel_space: ws_tidder_default_space.clone(),
                        default_channel_id: Some(ch_tidder_lobby_id.clone()),
                        default_history_visibility: Some("shared".to_string()),
                        created_at: demo_created_at.clone(),
                    },
                    categories: vec![CategoryRecordDto {
                        rkey: "cat-community".to_string(),
                        name: "Community".to_string(),
                        order: 100,
                        collapsed_by_default: false,
                        created_at: demo_created_at.clone(),
                    }],
                    channels: vec![ChannelRecordDto {
                        rkey: "3lchtidder001".to_string(),
                        space_uri: ws_tidder_default_space,
                        channel_mode: "mls".to_string(),
                        conversation_id: ch_tidder_lobby_id.clone(),
                        sequencer_did: "did:web:chat.catbird.blue".to_string(),
                        name: "lobby".to_string(),
                        topic: Some("BYO host discussion".to_string()),
                        category_rkey: Some("cat-community".to_string()),
                        order: 100,
                        history_policy: ChannelHistoryPolicy::Shared,
                        rolling_days: None,
                        post_policy: ChannelPostPolicy::AllMembers,
                        invite_link_id: None,
                        invite_secret: None,
                        invite_mode: None,
                        archived: false,
                        created_at: demo_created_at,
                        binding_status: WorkspaceBindingStatus::Verified,
                    }],
                },
            ],
            groups_without_channels: vec![
                JoinedGroupWithoutChannels {
                    group_did: "did:plc:designguildgroupaaaaaa".to_string(),
                    host_origin: "https://groups.catbird.blue".to_string(),
                    host_did: "did:web:groups.catbird.blue".to_string(),
                    handle: "design.groups.catbird.blue".to_string(),
                    display_name: "Design Guild".to_string(),
                    description: Some("Brand tokens, icons & typography".to_string()),
                    member_count: 9,
                    viewer_roles: vec!["admin".to_string()],
                    viewer_is_admin: true,
                },
                JoinedGroupWithoutChannels {
                    group_did: "did:plc:bookclubgroupaaaaaaaaa".to_string(),
                    host_origin: "https://groups.catbird.blue".to_string(),
                    host_did: "did:web:groups.catbird.blue".to_string(),
                    handle: "books.groups.catbird.blue".to_string(),
                    display_name: "Sci-Fi Book Club".to_string(),
                    description: Some("Monthly reading group".to_string()),
                    member_count: 16,
                    viewer_roles: vec!["member".to_string()],
                    viewer_is_admin: false,
                },
            ],
            unreachable_hosts: Vec::new(),
        };

        stores.workspaces.update(cx, |ws, cx| {
            ws.apply_discovery(workspace_snapshot, cx);
            ws.set_local_blocked_dids(vec![blocked_did.clone()], cx);
            if show_ws_unreads {
                ws.set_channel_mentions(ch_general_id.clone(), 1, cx);
            }
            ws.set_drift_report(
                ch_general_id.clone(),
                WorkspaceDriftReport {
                    group_did: ws_core_did.clone(),
                    conversation_id: ch_general_id.clone(),
                    channel_space_uri: ws_core_default_space,
                    channel_rkey: "3lchgeneral01".to_string(),
                    binding_status: WorkspaceBindingStatus::Verified,
                    members_to_remove: vec!["did:plc:departedmemberaaaaaaaa".to_string()],
                    role_updates: Vec::new(),
                    invite_link_rotation_needed: true,
                    affected_unjoined_channels: Vec::new(),
                },
                cx,
            );
            if matches!(
                self.screen,
                DemoScreen::Workspaces | DemoScreen::WorkspaceModal
            ) {
                ws.select_workspace(ws_core_did.clone(), cx);
            } else {
                ws.select_direct_messages(cx);
            }
        });

        let initial_convo = if matches!(
            self.screen,
            DemoScreen::Workspaces | DemoScreen::WorkspaceModal
        ) {
            ch_general_id.clone()
        } else {
            "demo-lounge".to_string()
        };

        stores.conversations.update(cx, |convos, cx| {
            convos.set_conversations(rooms, cx);
            convos.select(Some(initial_convo), cx);
            convos.set_connection_status(WsConnectionStatus::Connected, cx);
        });

        let mut reactions = HashMap::new();
        reactions.insert("🔥".to_string(), vec![own_did.clone(), alice_did.clone()]);
        reactions.insert("👍".to_string(), vec![bob_did.clone()]);

        let waveform: Vec<f32> = (0..64)
            .map(|i| {
                let t = i as f32 / 64.0;
                ((t * std::f32::consts::TAU * 3.0).sin().abs() * 0.75 + 0.18).clamp(0.1, 1.0)
            })
            .collect();

        let ts_yesterday_sys = iso_at(yesterday_local, 17, 40);
        let ts_yesterday_bob = iso_at(yesterday_local, 17, 44);
        let ts_today_alice_1 = iso_at(today_local, 10, 12);
        let ts_today_alice_2 = iso_at(today_local, 10, 13);
        let ts_today_own = iso_at(today_local, 10, 15);
        let ts_today_voice = iso_at(today_local, 10, 18);

        stores.messages.update(cx, |msgs, cx| {
            let mut blocked_msg = demo_text(
                &ch_general_id,
                &blocked_did,
                "This channel message is from a locally blocked Bluesky account.",
                iso_at(today_local, 10, 21),
                3,
            );
            blocked_msg.collapsed_by_local_block = true;
            let mut own_ws_msg = demo_text(
                &ch_general_id,
                &own_did,
                "Shipped the 3-column Workspace Rail, collapsible #channels, and member list checks.",
                iso_at(today_local, 10, 22),
                4,
            );
            own_ws_msg.is_own = Some(true);
            msgs.set_messages(
                ch_general_id.clone(),
                vec![
                    demo_text(
                        &ch_general_id,
                        &alice_did,
                        "Morning team! #general is now synced with our Atmosphere Group Space.",
                        iso_at(today_local, 10, 15),
                        1,
                    ),
                    demo_text(
                        &ch_general_id,
                        &bob_did,
                        "Love that DMs stay in the top rail icon and #channels stay grouped under Catbird Core.",
                        iso_at(today_local, 10, 18),
                        2,
                    ),
                    blocked_msg,
                    own_ws_msg,
                    demo_text(
                        &ch_general_id,
                        &alice_did,
                        "@josh Workspace 3-column rail looks super sharp!",
                        iso_at(today_local, 10, 24),
                        5,
                    ),
                ],
                false,
                cx,
            );
            msgs.set_messages(
                ch_announcements_id.clone(),
                vec![demo_text(
                    &ch_announcements_id,
                    &alice_did,
                    "Wave 1B desktop Workspaces shipped! Only admins can post in #announcements.",
                    iso_at(today_local, 9, 50),
                    1,
                )],
                false,
                cx,
            );
            msgs.set_messages(
                ch_protocol_id.clone(),
                vec![demo_text(
                    &ch_protocol_id,
                    &alice_did,
                    "Two-way binding verification passed all invariants.",
                    iso_at(today_local, 9, 30),
                    1,
                )],
                false,
                cx,
            );
            msgs.set_messages(
                ch_tidder_lobby_id.clone(),
                vec![demo_text(
                    &ch_tidder_lobby_id,
                    &bob_did,
                    "Welcome to the BYO-hosted workspace!",
                    iso_at(today_local, 10, 5),
                    1,
                )],
                false,
                cx,
            );
            msgs.set_messages(
                "demo-alice".into(),
                vec![
                    demo_text("demo-alice", &alice_did, "I’ve got the laptop open.", iso_at(today_local, 10, 12), 1),
                    demo_text("demo-alice", &alice_did, alice_preview, ts_today_alice_2.clone(), 2),
                ],
                false, cx,
            );
            msgs.set_messages(
                "demo-ops".into(),
                vec![demo_text("demo-ops", &bob_did, ops_preview, iso_at(today_local, 9, 40), 1)],
                false, cx,
            );
            msgs.set_messages(
                "demo-lounge".to_string(),
                vec![
                    demo_text("demo-lounge", &bob_did, "Nice. How about voice notes?", iso_at(yesterday_local, 17, 36), 1),
                    demo_text("demo-lounge", &alice_did, "I’ll send one from the laptop in the morning.", iso_at(yesterday_local, 17, 38), 2),
                    Message {
                        id: "demo-m0".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: alice_did.clone(),
                        sender_handle: String::new(),
                        content: "End-to-end encryption enabled"
                            .to_string(),
                        timestamp: ts_yesterday_sys,
                        sequence_number: 3,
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
                        id: "demo-m0b".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: bob_did.clone(),
                        sender_handle: "bob.bsky.social".to_string(),
                        content: "Ready for the Apple Messages vibrancy & SVG icon pass tomorrow?"
                            .to_string(),
                        timestamp: ts_yesterday_bob,
                        sequence_number: 4,
                        status: "delivered".to_string(),
                        is_own: Some(false),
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
                        id: "demo-m1".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: alice_did.clone(),
                        sender_handle: "alice.bsky.social".to_string(),
                        content: "Native GPUI 0.3 shell at 120 FPS with Catbird tokens! https://catbird.blue".to_string(),
                        timestamp: ts_today_alice_1,
                        sequence_number: 5,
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
                                "title": "Catbird — Native Bluesky & Encrypted Chat",
                                "description": "End-to-end encrypted group messaging built on AT Protocol and MLS."
                            }
                        })),
                        reaction: None,
                        reactions,
                        collapsed_by_local_block: false,
                    },
                    Message {
                        id: "demo-m1b".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: alice_did.clone(),
                        sender_handle: "alice.bsky.social".to_string(),
                        content: "Look how crisp the frosted sidebar and clustered bubbles feel now.".to_string(),
                        timestamp: ts_today_alice_2,
                        sequence_number: 6,
                        status: "delivered".to_string(),
                        is_own: Some(false),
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
                        id: "demo-m2".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: own_did.clone(),
                        sender_handle: "josh.catbird.blue".to_string(),
                        content: "Zero WebView, zero FFmpeg — full Metal vibrancy, 48 kHz Opus voice notes, and streaming H.264 MP4 GIFs.".to_string(),
                        timestamp: ts_today_own,
                        sequence_number: 7,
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
                        id: "demo-m3".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: bob_did.clone(),
                        sender_handle: "bob.bsky.social".to_string(),
                        content: String::new(),
                        timestamp: ts_today_voice,
                        sequence_number: 8,
                        status: "delivered".to_string(),
                        is_own: Some(false),
                        message_type: "audio".to_string(),
                        image: None,
                        audio: Some(AudioAttachment {
                            blob_id: "demo-voice-blob".to_string(),
                            key: vec![0u8; 32],
                            iv: vec![0u8; 12],
                            key_b64: String::new(),
                            iv_b64: String::new(),
                            sha256: "demo".to_string(),
                            content_type: "audio/ogg; codecs=opus".to_string(),
                            size: 18_432,
                            duration_ms: 14_200,
                            waveform,
                            transcript: Some(
                                "Testing 48 kHz Ogg/Opus voice playback.".to_string(),
                            ),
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

        let future = (Utc::now() + Duration::seconds(120)).to_rfc3339();
        stores.typing.update(cx, |typing, cx| {
            typing.record_event(
                TypingEvent {
                    typing_id: "demo-typing-1".to_string(),
                    conversation_id: "demo-lounge".to_string(),
                    actor_did: alice_did.clone(),
                    actor_device_id: "dev-alice".to_string(),
                    is_typing: true,
                    expires_at: future,
                },
                cx,
            );
        });

        stores.quarantine.update(cx, |q, cx| {
            q.set_quarantine(
                "demo-ops".to_string(),
                QuarantineStateView {
                    reason_tag: "fork_detected".to_string(),
                    since_ms: 1_734_950_000_000,
                    suspected_dids: vec![bob_did],
                },
                cx,
            );
        });

        stores.ui.update(cx, |ui, cx| match self.screen {
            DemoScreen::Auth => ui.set_route(AppRoute::Auth, cx),
            DemoScreen::Welcome => ui.open_welcome_step(self.welcome_step, cx),
            DemoScreen::Workspace | DemoScreen::Workspaces | DemoScreen::Attachment => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.sidebar_open = true;
                ui.inspector_open = false;
                ui.close_modal(cx);
            }
            DemoScreen::WorkspaceModal => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.sidebar_open = true;
                ui.inspector_open = false;
                ui.open_modal(
                    ActiveModal::WorkspaceModal(WorkspaceModalTab::EnableGroups),
                    cx,
                );
            }
            DemoScreen::Inspector => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.sidebar_open = true;
                ui.inspector_open = true;
                ui.close_modal(cx);
            }
            DemoScreen::CommandPalette => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.open_modal(ActiveModal::CommandPalette, cx);
            }
            DemoScreen::Settings(tab) => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.open_modal(ActiveModal::Settings(tab), cx);
            }
            DemoScreen::Backup => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.open_modal(ActiveModal::BackupSettings, cx);
            }
        });
    }
}

/// Global marker indicating Catmos is running in offline `--demo` visual QA mode.
/// Views check [`DemoMode::is_active`] to skip unauthenticated engine auto-loads and
/// seed deterministic offline fixtures instead.
#[derive(Debug, Clone, Copy, Default)]
pub struct DemoMode(pub bool);
impl gpui::Global for DemoMode {}

impl DemoMode {
    pub fn is_active(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|m| m.0)
            || cx.try_global::<DemoTempDirGuard>().is_some()
    }
}

/// Keeps the temporary demo directory alive for the lifetime of a `--demo` run.
pub struct DemoTempDirGuard(pub Arc<tempfile::TempDir>);
impl gpui::Global for DemoTempDirGuard {}

#[cfg(test)]
mod tests {
    use super::{DemoConfig, parse_window_size};

    #[test]
    fn sample_backup_is_in_the_demo_accounts_personal_space() {
        let owner = &DemoConfig::sample_group_members()[0].did;
        assert_eq!(
            DemoConfig::sample_backup_status().mailbox_space_uri,
            format!("at:space/{owner}/blue.catbird.partridge.mailbox/self")
        );
    }

    #[test]
    fn demo_sizes_respect_the_window_minimum() {
        assert_eq!(parse_window_size("720x520"), Some((720, 520)));
        assert_eq!(parse_window_size(" 1200x800 "), Some((1200, 800)));
        for invalid in ["600x520", "720x430", "1024", "800x600x2", "-1x600"] {
            assert_eq!(parse_window_size(invalid), None);
        }
    }
}
