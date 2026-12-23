//! Opt-in deterministic fixture mode for Task 12 visual QA screenshots.
//!
//! Strictly inactive unless `--demo` or `CATMOS_GPUI_DEMO=1` is explicitly
//! provided, so normal launches obey `ctl #2` and never touch user data or
//! seed synthetic state.

use std::collections::HashMap;
use std::sync::Arc;

use catbird_mls::client::{LabyrinthBackupStatus, RegisteredDeviceInfo};
use catmos_desktop_core::{
    AudioAttachment, AuthResponse, Conversation, GroupMember, Message, ProfileView,
    QuarantineStateView, TypingEvent, WsConnectionStatus,
};
use chrono::{Duration, Local, NaiveTime, TimeZone, Utc};
use gpui::App;

use crate::state::{
    ActiveModal, AppRoute, AppStores, ChatEnrollment, ChatEnrollmentState, SettingsTab,
};
use crate::theme::{AccentPalette, ThemeScheme};
use crate::views::welcome::WelcomeStep;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoScreen {
    Auth,
    Welcome,
    Workspace,
    Inspector,
    CommandPalette,
    Settings(SettingsTab),
    Backup,
}

impl DemoScreen {
    pub fn from_env_str(raw: &str, tab: Option<&str>) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auth" | "login" => Self::Auth,
            "welcome" | "onboarding" => Self::Welcome,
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
                did: "did:plc:demo00000000000000000001".to_string(),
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
            mailbox_space_uri: "at://did:plc:demo00000000000000000001/space/mailbox".to_string(),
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

        let own_did = "did:plc:demo00000000000000000001".to_string();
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
                        avatar: None,
                    },
                    ProfileView {
                        did: bob_did.clone(),
                        handle: "bob.bsky.social".to_string(),
                        display_name: Some("Bob".to_string()),
                        avatar: None,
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
            enrollment.set(
                ChatEnrollment {
                    did: own_did.clone(),
                    state,
                    message: None,
                    missing_scopes: Vec::new(),
                    first_device: state != ChatEnrollmentState::NeedsRestore,
                    protected: self.welcome_step != Some(WelcomeStep::Protect),
                    status: (state != ChatEnrollmentState::NeedsRestore)
                        .then(Self::sample_backup_status),
                },
                cx,
            );
        });

        stores.conversations.update(cx, |convos, cx| {
            convos.set_conversations(
                vec![
                    Conversation {
                        id: "demo-lounge".to_string(),
                        group_id: "group-demo-lounge-0010".to_string(),
                        display_name: "Catbird Lounge".to_string(),
                        description: Some("Post-quantum 0x0010 MLS engineering room".to_string()),
                        members: vec![own_did.clone(), alice_did.clone(), bob_did.clone()],
                        last_message: Some("Voice note (0:14)".to_string()),
                        last_message_at: Some("2026-12-23T15:10:00Z".to_string()),
                        unread_count: 0,
                        is_group: true,
                        avatar_data_url: None,
                    },
                    Conversation {
                        id: "demo-alice".to_string(),
                        group_id: "group-demo-alice".to_string(),
                        display_name: "Alice".to_string(),
                        description: None,
                        members: vec![own_did.clone(), alice_did.clone()],
                        last_message: Some("Did the GPUI build land yet?".to_string()),
                        last_message_at: Some("2026-12-23T15:04:00Z".to_string()),
                        unread_count: 2,
                        is_group: false,
                        avatar_data_url: None,
                    },
                    Conversation {
                        id: "demo-ops".to_string(),
                        group_id: "group-demo-ops".to_string(),
                        display_name: "Release Ops".to_string(),
                        description: Some("3-OS packaging & interop".to_string()),
                        members: vec![own_did.clone(), bob_did.clone()],
                        last_message: Some(
                            "macOS Metal + Linux wgpu + Windows DX11 green".to_string(),
                        ),
                        last_message_at: Some("2026-12-23T14:40:00Z".to_string()),
                        unread_count: 5,
                        is_group: true,
                        avatar_data_url: None,
                    },
                ],
                cx,
            );
            convos.select(Some("demo-lounge".to_string()), cx);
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

        // Anchor demo timestamps against today's local date so the timeline reliably
        // showcases both "Yesterday" and "Today" date separator pills regardless of time of day.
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
        let ts_yesterday_sys = iso_at(yesterday_local, 17, 40);
        let ts_yesterday_bob = iso_at(yesterday_local, 17, 44);
        let ts_today_alice_1 = iso_at(today_local, 10, 12);
        let ts_today_alice_2 = iso_at(today_local, 10, 13);
        let ts_today_own = iso_at(today_local, 10, 15);
        let ts_today_voice = iso_at(today_local, 10, 18);

        stores.messages.update(cx, |msgs, cx| {
            msgs.set_messages(
                "demo-lounge".to_string(),
                vec![
                    Message {
                        id: "demo-m0".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: alice_did.clone(),
                        sender_handle: String::new(),
                        content: "Encrypted with OpenMLS 0x0010 post-quantum cipher suite"
                            .to_string(),
                        timestamp: ts_yesterday_sys,
                        sequence_number: 1,
                        status: "delivered".to_string(),
                        is_own: Some(false),
                        message_type: "system".to_string(),
                        image: None,
                        audio: None,
                        audio_attachment: None,
                        embed: None,
                        reactions: HashMap::new(),
                    },
                    Message {
                        id: "demo-m0b".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: bob_did.clone(),
                        sender_handle: "bob.bsky.social".to_string(),
                        content: "Ready for the Apple Messages vibrancy & SVG icon pass tomorrow?"
                            .to_string(),
                        timestamp: ts_yesterday_bob,
                        sequence_number: 2,
                        status: "delivered".to_string(),
                        is_own: Some(false),
                        message_type: "text".to_string(),
                        image: None,
                        audio: None,
                        audio_attachment: None,
                        embed: None,
                        reactions: HashMap::new(),
                    },
                    Message {
                        id: "demo-m1".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: alice_did.clone(),
                        sender_handle: "alice.bsky.social".to_string(),
                        content: "Native GPUI 0.3 shell at 120 FPS with Catbird tokens! https://catbird.blue".to_string(),
                        timestamp: ts_today_alice_1,
                        sequence_number: 3,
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
                        reactions,
                    },
                    Message {
                        id: "demo-m1b".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: alice_did.clone(),
                        sender_handle: "alice.bsky.social".to_string(),
                        content: "Look how crisp the frosted sidebar and clustered bubbles feel now.".to_string(),
                        timestamp: ts_today_alice_2,
                        sequence_number: 4,
                        status: "delivered".to_string(),
                        is_own: Some(false),
                        message_type: "text".to_string(),
                        image: None,
                        audio: None,
                        audio_attachment: None,
                        embed: None,
                        reactions: HashMap::new(),
                    },
                    Message {
                        id: "demo-m2".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: own_did.clone(),
                        sender_handle: "josh.catbird.blue".to_string(),
                        content: "Zero WebView, zero FFmpeg — full Metal vibrancy, 48 kHz Opus voice notes, and streaming H.264 MP4 GIFs.".to_string(),
                        timestamp: ts_today_own,
                        sequence_number: 5,
                        status: "delivered".to_string(),
                        is_own: Some(true),
                        message_type: "text".to_string(),
                        image: None,
                        audio: None,
                        audio_attachment: None,
                        embed: None,
                        reactions: HashMap::new(),
                    },
                    Message {
                        id: "demo-m3".to_string(),
                        conversation_id: "demo-lounge".to_string(),
                        sender_did: bob_did.clone(),
                        sender_handle: "bob.bsky.social".to_string(),
                        content: String::new(),
                        timestamp: ts_today_voice,
                        sequence_number: 6,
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
                        reactions: HashMap::new(),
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
            DemoScreen::Workspace => {
                ui.set_route(AppRoute::Workspace, cx);
                ui.sidebar_open = true;
                ui.inspector_open = false;
                ui.close_modal(cx);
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
