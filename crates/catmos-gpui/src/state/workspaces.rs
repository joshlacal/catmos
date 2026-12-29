//! Atmosphere Group Workspaces & encrypted `#channels` reactive GPUI store (`WorkspaceStore`).
//!
//! Manages the Column 1 Workspace Rail selection (`DirectMessages` vs `Workspace(group_did)`),
//! discovered chat-enabled workspaces, joined Atmosphere Groups without channels yet, collapsible
//! category state, two-way channel binding status & `GroupRosterReconciler` drift reports, local
//! Bluesky block cache for channel message collapsing, and `Alt+Up`/`Alt+Down` channel walking.

use std::collections::{HashMap, HashSet};

use catmos_desktop_core::{
    CHANNEL_AUTH_OUTAGE_BANNER_DEFAULT_MESSAGE, CategoryRecordDto, ChannelArchiveFlushReport,
    ChannelAuthOutageState, ChannelEraStateDto, ChannelHistoryPolicy, ChannelHistoryVisibilityDto,
    ChannelNotificationMode, ChannelRecordDto, ChannelScrollbackPage, ChannelScrollbackSource,
    ChannelVerificationProgress, Conversation, DEFAULT_WORKSPACE_HOST_ORIGIN, JoinChannelInput,
    JoinChannelOd1cInput, JoinedGroupWithoutChannels, MemberRole, WorkspaceBinding,
    WorkspaceBindingStatus, WorkspaceDiscoverySnapshot, WorkspaceDriftReport, WorkspaceHostIssue,
    WorkspaceSummary, format_channel_error_for_display,
};
use gpui::{App, Context};

use super::AppStores;
use super::conversations::refresh_conversations;
use super::messages::load_conversation_messages;
use super::ui::ToastKind;
use crate::demo::DemoMode;
use crate::runtime;

/// Active left-rail workspace scope.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WorkspaceSelection {
    /// Private 1:1 DMs and ad-hoc private MLS groups (excluding workspace `#channels`).
    #[default]
    DirectMessages,
    /// A specific chat-enabled Atmosphere Group workspace (`group_did`).
    Workspace(String),
}

impl WorkspaceSelection {
    pub fn group_did(&self) -> Option<&str> {
        match self {
            Self::DirectMessages => None,
            Self::Workspace(did) => Some(did.as_str()),
        }
    }

    pub fn is_direct_messages(&self) -> bool {
        matches!(self, Self::DirectMessages)
    }
}

/// Returns `true` when `host_origin` is a third-party / BYO Atmosphere Group host
/// rather than the default Catbird host (`groups.catbird.blue`).
pub fn is_byo_workspace_host(host_origin: &str) -> bool {
    let trimmed = host_origin.trim().trim_end_matches('/');
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(DEFAULT_WORKSPACE_HOST_ORIGIN)
}

/// Short host label for BYO badges (e.g. `groups.tidder.online`).
pub fn workspace_host_label(host_origin: &str) -> String {
    let trimmed = host_origin.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .split('/')
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

/// Computes crisp 1–2 character monogram initials for circular Workspace Rail icons.
pub fn workspace_initials(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 2 {
        let mut out = String::new();
        if let Some(c) = words[0].chars().next() {
            out.extend(c.to_uppercase());
        }
        if let Some(c) = words[1].chars().next() {
            out.extend(c.to_uppercase());
        }
        if !out.is_empty() {
            return out;
        }
    }
    let fallback: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if fallback.is_empty() {
        "W".to_string()
    } else {
        fallback
    }
}

/// Returns `true` when a channel lives in a role-gated / unlisted channel Space
/// (any `blue.catbird.chat.channels/<skey>` where `<skey> != "default"`).
pub fn is_role_gated_channel(channel: &ChannelRecordDto) -> bool {
    !channel
        .space_uri
        .ends_with("/blue.catbird.chat.channels/default")
}

/// Chat readiness state when signed in via `"Acting as @group via @member"` (`Session.member != nil`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroupSessionChatState {
    /// Normal personal session, or `@member` is authenticated on this device.
    #[default]
    Ready,
    /// Checking local session storage for `@member` after recording `session_member_did`.
    CheckingMemberSession,
    /// `@member` is not signed in on this device; encrypted chat stays closed with a sign-in prompt.
    MemberSignInRequired,
}

/// Parameters required to run a live `GroupRosterReconciler` drift check on a workspace channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelDriftCheckTarget {
    pub group_did: String,
    pub host_origin: String,
    pub host_did: String,
    pub channel_space_uri: String,
    pub conversation_id: String,
}

/// Returns `true` when `report` has actionable roster drift requiring admin/moderator reconciliation.
pub fn drift_report_has_actionable_drift(report: &WorkspaceDriftReport) -> bool {
    !report.members_to_remove.is_empty()
        || !report.role_updates.is_empty()
        || report.invite_link_rotation_needed
}

/// Resolves whether a live `GroupRosterReconciler` drift check should execute for `conversation_id`.
///
/// Returns `Some` only when `conversation_id` belongs to a known workspace `#channel`, the viewer
/// has joined the channel locally (`is_joined == true`), and the viewer holds `Admin` or
/// `Moderator` privileges in that workspace.
pub fn channel_drift_check_target(
    ws: &WorkspaceStore,
    conversation_id: &str,
    is_joined: bool,
) -> Option<ChannelDriftCheckTarget> {
    if !is_joined {
        return None;
    }
    let (workspace, channel) = ws.workspace_for_conversation(conversation_id)?;
    if !matches!(
        workspace.viewer_mls_role,
        MemberRole::Admin | MemberRole::Moderator
    ) {
        return None;
    }
    Some(ChannelDriftCheckTarget {
        group_did: workspace.group_did.clone(),
        host_origin: workspace.host_origin.clone(),
        host_did: workspace.host_did.clone(),
        channel_space_uri: channel.space_uri.clone(),
        conversation_id: channel.conversation_id.clone(),
    })
}

/// Visual tone for the non-blocking background `D-1` channel key verification indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum D1BadgeTone {
    /// Every live leaf in the channel MLS tree passed PDS `blue.catbird.chat.device` verification.
    Verified,
    /// Bounded 5-way background verification is still catching up on silent/pre-join leaves.
    Pending,
    /// One or more leaves failed verification or had inbound messages quarantined (`O12`).
    Warning,
}

/// Pure formatter for `ChannelVerificationProgress` shared across the chat header badge and
/// conversation inspector security card (`Spec §6.4 #4`, `O12`).
pub fn format_d1_verification_summary(
    progress: &ChannelVerificationProgress,
    quarantined_count: usize,
) -> (D1BadgeTone, String, String) {
    let total_quarantined = quarantined_count.max(progress.quarantined_leaf_identities.len());
    if progress.failed_leaves > 0 || total_quarantined > 0 {
        let short = if progress.failed_leaves > 0 {
            format!("Verify alert ({})", progress.failed_leaves)
        } else {
            format!("Quarantined ({total_quarantined})")
        };
        let detail = format!(
            "{}/{} leaves verified · {} failed · {} quarantined",
            progress.verified_leaves,
            progress.total_leaves,
            progress.failed_leaves,
            total_quarantined
        );
        (D1BadgeTone::Warning, short, detail)
    } else if progress.fully_verified && progress.pending_leaves == 0 {
        let detail = if progress.total_leaves == 0 {
            "All active device keys verified".to_string()
        } else {
            format!(
                "{}/{} device keys verified",
                progress.verified_leaves, progress.total_leaves
            )
        };
        (D1BadgeTone::Verified, "Keys verified".to_string(), detail)
    } else {
        let short = format!(
            "Verifying {}/{}",
            progress.verified_leaves, progress.total_leaves
        );
        let detail = format!(
            "{} device key{} verifying in background",
            progress.pending_leaves,
            if progress.pending_leaves == 1 {
                ""
            } else {
                "s"
            }
        );
        (D1BadgeTone::Pending, short, detail)
    }
}

/// Human-readable label for a [`ChannelNotificationMode`].
pub const fn channel_notification_mode_label(mode: ChannelNotificationMode) -> &'static str {
    match mode {
        ChannelNotificationMode::All => "All",
        ChannelNotificationMode::Mentions => "Mentions",
        ChannelNotificationMode::Muted => "Muted",
    }
}

/// Human-readable label for a Partridge v2 [`ChannelHistoryVisibilityDto`].
pub fn format_history_visibility_label(visibility: ChannelHistoryVisibilityDto) -> String {
    match visibility {
        ChannelHistoryVisibilityDto::Shared => "Shared (unlimited)".to_string(),
        ChannelHistoryVisibilityDto::RollingDays { rolling_days } => {
            format!("Rolling ({rolling_days}d)")
        }
        ChannelHistoryVisibilityDto::FromJoin => "From join".to_string(),
    }
}

/// Human-readable badge + tooltip description for [`ChannelScrollbackSource`].
pub const fn format_scrollback_source_summary(
    source: ChannelScrollbackSource,
) -> (&'static str, &'static str) {
    match source {
        ChannelScrollbackSource::ArchiveIndexer => (
            "Archive Indexer (1-req)",
            "Loaded in 1 request from Archive Indexer and verified locally (AEAD + I13 + Ed25519 + D-1).",
        ),
        ChannelScrollbackSource::IndexerWithShardFallback => (
            "Indexer + Shard Fallback",
            "Archive Indexer had gaps or rejected items; missing messages were recovered from per-era owner shards.",
        ),
        ChannelScrollbackSource::PerEraOwnerShards => (
            "Per-Era Owner Shards",
            "Served directly from verified per-era owner Space shards (Archive Indexer unconfigured or unavailable).",
        ),
    }
}

/// Format the non-blocking Policy B stale-allow outage banner (`Task W4-2`, Review Focus #4).
///
/// Returns `Some((headline, detail))` ONLY when `outage.active == true`. Crucially returns `None`
/// on `429 RateLimitExceeded` backoff (`active == false`), which MUST NEVER activate stale-allow.
pub fn format_channel_auth_outage_banner(
    outage: &ChannelAuthOutageState,
    now_ms: i64,
) -> Option<(String, String)> {
    if !outage.active {
        return None;
    }
    let headline = if let Some(expires_at) = outage.stale_grace_expires_at {
        let remaining_ms = expires_at.saturating_sub(now_ms);
        if remaining_ms > 0 {
            let mins = ((remaining_ms + 59_999) / 60_000).max(1);
            format!("Workspace host unreachable · {mins}m send grace")
        } else {
            "Workspace host unreachable · grace window expiring".to_string()
        }
    } else {
        "Workspace host unreachable · 15m send grace".to_string()
    };
    let detail = outage
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(CHANNEL_AUTH_OUTAGE_BANNER_DEFAULT_MESSAGE)
        .to_string();
    Some((headline, detail))
}

/// Cached Partridge v2 scrollback telemetry surfaced in the channel inspector (`Task W3-3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelScrollbackStatus {
    pub source: ChannelScrollbackSource,
    pub last_loaded_count: usize,
    pub rejected_item_count: u32,
    pub fallback_reason: Option<String>,
    pub recovered_era_links: u32,
    pub witness_recovered_count: u32,
    pub has_more: bool,
    pub next_before_seq: Option<u64>,
}

impl ChannelScrollbackStatus {
    pub fn from_page(page: &ChannelScrollbackPage) -> Self {
        Self {
            source: page.source,
            last_loaded_count: page.messages.len(),
            rejected_item_count: page.rejected_item_count,
            fallback_reason: page.fallback_reason.clone(),
            recovered_era_links: page.recovered_era_links,
            witness_recovered_count: page.witness_recovered_count,
            has_more: page.has_more,
            next_before_seq: page.next_before_seq,
        }
    }
}

/// Reactive GPUI store for Atmosphere Group Workspaces & `#channels`.
#[derive(Debug)]
pub struct WorkspaceStore {
    pub selection: WorkspaceSelection,
    pub workspaces: Vec<WorkspaceSummary>,
    pub groups_without_channels: Vec<JoinedGroupWithoutChannels>,
    pub unreachable_hosts: HashMap<String, WorkspaceHostIssue>,
    pub collapsed_categories: HashMap<(String, String), bool>,
    pub drift_reports: HashMap<String, WorkspaceDriftReport>,
    pub channel_binding_overrides: HashMap<String, WorkspaceBindingStatus>,
    pub channel_mentions: HashMap<String, u32>,
    pub local_blocked_dids: HashSet<String>,
    /// Per-channel non-blocking `D-1` background key verification progress (`Spec §6.4 #4`).
    pub channel_verification_progress: HashMap<String, ChannelVerificationProgress>,
    /// Per-channel `O12` quarantined message counts (`list_channel_d1_quarantined_entries`).
    pub channel_d1_quarantined_counts: HashMap<String, usize>,
    /// Per-channel push notification modes (`all | mentions | muted`, `Spec §6.5`).
    pub channel_notification_modes: HashMap<String, ChannelNotificationMode>,
    /// Channel conversation IDs currently advancing background `D-1` verification.
    pub verifying_d1_conversations: HashSet<String>,
    /// Channel conversation ID whose push notification mode update is currently in flight.
    pub updating_notification_mode_for: Option<String>,
    /// Per-channel Partridge v2 archive era state (`Wave 3`).
    pub channel_era_states: HashMap<String, ChannelEraStateDto>,
    /// Per-channel Partridge v2 `historyVisibility` (`shared` | `rollingDays` | `fromJoin`).
    pub channel_history_visibility: HashMap<String, ChannelHistoryVisibilityDto>,
    /// Per-channel latest 1-request Archive Indexer / shard-fallback scrollback status (`Wave 3`).
    pub channel_scrollback_status: HashMap<String, ChannelScrollbackStatus>,
    /// Channels currently fetching a Partridge v2 scrollback page.
    pub loading_scrollback_conversations: HashSet<String>,
    /// Channels currently flushing Partridge v2 archive batches / `channelKeyring`.
    pub flushing_archive_conversations: HashSet<String>,
    /// Latest Partridge v2 flush report per channel.
    pub last_archive_flush_reports: HashMap<String, ChannelArchiveFlushReport>,
    /// Channel conversation ID whose `historyVisibility` update is currently in flight.
    pub updating_history_visibility_for: Option<String>,
    /// Whether global Wave 4 `OD-1C` delegation-token enforcement is enabled on this client.
    pub od1c_enforcement_enabled: bool,
    /// Per-channel Policy B stale-allow outage banner state (`Wave 4`, non-blocking).
    pub channel_auth_outages: HashMap<String, ChannelAuthOutageState>,
    /// Channel conversation ID currently stripping legacy static `inviteSecret` or binding Space.
    pub updating_od1c_for: Option<String>,
    /// When signed in with `Session.member != nil` (`"Acting as @group via @member"`),
    /// stores `(group_did, approving_member_did)`.
    pub active_group_session: Option<(String, String)>,
    /// Readiness of encrypted chat for `active_group_session` (keeps Chat closed until `@member`
    /// is verified signed in on this device).
    pub group_session_chat_state: GroupSessionChatState,
    pub loading: bool,
    pub error: Option<String>,
    /// Reconciling conversation ID currently in flight.
    pub reconciling_conversation_id: Option<String>,
    /// Channel conversation ID currently joining.
    pub joining_channel_id: Option<String>,
    /// Channel conversation IDs with a live drift check currently in flight.
    pub checking_drift_conversations: HashSet<String>,
    /// Total live drift checks dispatched (used for telemetry & deterministic headless assertions).
    pub drift_check_count: usize,
    /// Most recent live drift check target dispatched.
    pub last_drift_check_target: Option<ChannelDriftCheckTarget>,
}

impl Default for WorkspaceStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceStore {
    pub fn new() -> Self {
        Self {
            selection: WorkspaceSelection::DirectMessages,
            workspaces: Vec::new(),
            groups_without_channels: Vec::new(),
            unreachable_hosts: HashMap::new(),
            collapsed_categories: HashMap::new(),
            drift_reports: HashMap::new(),
            channel_binding_overrides: HashMap::new(),
            channel_mentions: HashMap::new(),
            local_blocked_dids: HashSet::new(),
            channel_verification_progress: HashMap::new(),
            channel_d1_quarantined_counts: HashMap::new(),
            channel_notification_modes: HashMap::new(),
            verifying_d1_conversations: HashSet::new(),
            updating_notification_mode_for: None,
            channel_era_states: HashMap::new(),
            channel_history_visibility: HashMap::new(),
            channel_scrollback_status: HashMap::new(),
            loading_scrollback_conversations: HashSet::new(),
            flushing_archive_conversations: HashSet::new(),
            last_archive_flush_reports: HashMap::new(),
            updating_history_visibility_for: None,
            od1c_enforcement_enabled: false,
            channel_auth_outages: HashMap::new(),
            updating_od1c_for: None,
            active_group_session: None,
            group_session_chat_state: GroupSessionChatState::Ready,
            loading: false,
            error: None,
            reconciling_conversation_id: None,
            joining_channel_id: None,
            checking_drift_conversations: HashSet::new(),
            drift_check_count: 0,
            last_drift_check_target: None,
        }
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        if loading {
            self.error = None;
        }
        cx.notify();
    }

    pub fn set_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn select_direct_messages(&mut self, cx: &mut Context<Self>) {
        if self.selection != WorkspaceSelection::DirectMessages {
            self.selection = WorkspaceSelection::DirectMessages;
            cx.notify();
        }
    }

    pub fn select_workspace(&mut self, group_did: String, cx: &mut Context<Self>) {
        let next = WorkspaceSelection::Workspace(group_did);
        if self.selection != next {
            self.selection = next;
            cx.notify();
        }
    }

    pub fn set_active_group_session(
        &mut self,
        group_session: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if let Some((ref group_did, _)) = group_session {
            self.selection = WorkspaceSelection::Workspace(group_did.clone());
        } else {
            self.group_session_chat_state = GroupSessionChatState::Ready;
        }
        self.active_group_session = group_session;
        cx.notify();
    }

    pub fn set_group_session_chat_state(
        &mut self,
        state: GroupSessionChatState,
        cx: &mut Context<Self>,
    ) {
        if self.group_session_chat_state != state {
            self.group_session_chat_state = state;
            cx.notify();
        }
    }

    pub fn is_group_session_member_signin_required(&self) -> bool {
        self.active_group_session.is_some()
            && self.group_session_chat_state == GroupSessionChatState::MemberSignInRequired
    }

    pub fn apply_discovery(
        &mut self,
        snapshot: WorkspaceDiscoverySnapshot,
        cx: &mut Context<Self>,
    ) {
        self.workspaces = snapshot.workspaces;
        self.groups_without_channels = snapshot.groups_without_channels;
        self.unreachable_hosts = snapshot
            .unreachable_hosts
            .into_iter()
            .map(|issue| (issue.group_did.clone(), issue))
            .collect();
        self.loading = false;
        self.error = None;
        cx.notify();
    }

    pub fn upsert_workspace(&mut self, summary: WorkspaceSummary, cx: &mut Context<Self>) {
        let group_did = summary.group_did.clone();
        self.groups_without_channels
            .retain(|g| g.group_did != group_did);
        self.unreachable_hosts.remove(&group_did);
        if let Some(existing) = self
            .workspaces
            .iter_mut()
            .find(|w| w.group_did == group_did)
        {
            *existing = summary;
        } else {
            self.workspaces.push(summary);
        }
        cx.notify();
    }

    pub fn upsert_channel(
        &mut self,
        group_did: &str,
        channel: ChannelRecordDto,
        cx: &mut Context<Self>,
    ) {
        if let Some(ws) = self
            .workspaces
            .iter_mut()
            .find(|w| w.group_did == group_did)
        {
            if let Some(existing) = ws
                .channels
                .iter_mut()
                .find(|c| c.conversation_id == channel.conversation_id)
            {
                *existing = channel;
            } else {
                ws.channels.push(channel);
            }
            ws.channels
                .sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
            cx.notify();
        }
    }

    pub fn upsert_category(
        &mut self,
        group_did: &str,
        category: CategoryRecordDto,
        cx: &mut Context<Self>,
    ) {
        if let Some(ws) = self
            .workspaces
            .iter_mut()
            .find(|w| w.group_did == group_did)
        {
            if let Some(existing) = ws.categories.iter_mut().find(|c| c.rkey == category.rkey) {
                *existing = category;
            } else {
                ws.categories.push(category);
            }
            ws.categories
                .sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
            cx.notify();
        }
    }

    pub fn selected_workspace(&self) -> Option<&WorkspaceSummary> {
        let group_did = self.selection.group_did()?;
        self.workspaces.iter().find(|w| w.group_did == group_did)
    }

    pub fn workspace_by_did(&self, group_did: &str) -> Option<&WorkspaceSummary> {
        self.workspaces.iter().find(|w| w.group_did == group_did)
    }

    pub fn group_without_channels(&self, group_did: &str) -> Option<&JoinedGroupWithoutChannels> {
        self.groups_without_channels
            .iter()
            .find(|g| g.group_did == group_did)
    }

    pub fn workspace_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Option<(&WorkspaceSummary, &ChannelRecordDto)> {
        for ws in &self.workspaces {
            if let Some(ch) = ws
                .channels
                .iter()
                .find(|c| c.conversation_id == conversation_id)
            {
                return Some((ws, ch));
            }
        }
        None
    }

    pub fn is_channel_conversation(&self, convo: &Conversation) -> bool {
        convo.conversation_kind.as_deref() == Some("channel")
            || convo.workspace_binding.is_some()
            || self.workspace_for_conversation(&convo.id).is_some()
    }

    pub fn is_category_collapsed(
        &self,
        group_did: &str,
        category_rkey: &str,
        default_collapsed: bool,
    ) -> bool {
        self.collapsed_categories
            .get(&(group_did.to_string(), category_rkey.to_string()))
            .copied()
            .unwrap_or(default_collapsed)
    }

    pub fn toggle_category_collapsed(
        &mut self,
        group_did: &str,
        category_rkey: &str,
        default_collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        let key = (group_did.to_string(), category_rkey.to_string());
        let next = !self.is_category_collapsed(group_did, category_rkey, default_collapsed);
        self.collapsed_categories.insert(key, next);
        cx.notify();
    }

    /// Returns channel conversation IDs for `group_did` in exact visual sidebar order
    /// (categorized groups ordered by category `order`, then uncategorized channels).
    pub fn ordered_channel_ids(&self, group_did: &str) -> Vec<String> {
        let Some(ws) = self.workspace_by_did(group_did) else {
            return Vec::new();
        };
        let mut categories = ws.categories.clone();
        categories.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        let mut out = Vec::with_capacity(ws.channels.len());
        let mut seen = HashSet::new();
        for cat in &categories {
            let mut chs: Vec<&ChannelRecordDto> = ws
                .channels
                .iter()
                .filter(|c| c.category_rkey.as_deref() == Some(cat.rkey.as_str()))
                .collect();
            chs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
            for ch in chs {
                if seen.insert(ch.conversation_id.clone()) {
                    out.push(ch.conversation_id.clone());
                }
            }
        }
        let mut uncategorized: Vec<&ChannelRecordDto> = ws
            .channels
            .iter()
            .filter(|c| !seen.contains(&c.conversation_id))
            .collect();
        uncategorized.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        for ch in uncategorized {
            out.push(ch.conversation_id.clone());
        }
        out
    }

    /// Computes the next or previous channel conversation ID within the active workspace
    /// (`delta = -1` for `Alt+Up`, `+1` for `Alt+Down`), wrapping around cleanly.
    pub fn step_channel(&self, current_convo_id: Option<&str>, delta: isize) -> Option<String> {
        let group_did = self.selection.group_did()?;
        let ordered = self.ordered_channel_ids(group_did);
        if ordered.is_empty() {
            return None;
        }
        let len = ordered.len() as isize;
        let next_idx =
            match current_convo_id.and_then(|cur| ordered.iter().position(|id| id == cur)) {
                Some(idx) => ((idx as isize + delta).rem_euclid(len)) as usize,
                None => {
                    if delta >= 0 {
                        0
                    } else {
                        ordered.len() - 1
                    }
                }
            };
        ordered.get(next_idx).cloned()
    }

    /// Computes `(unread_count, mention_count)` across all unmuted channels in `group_did`.
    pub fn workspace_unread_and_mentions(
        &self,
        group_did: &str,
        conversations: &[Conversation],
        is_muted: impl Fn(&str) -> bool,
    ) -> (u32, u32) {
        let Some(ws) = self.workspace_by_did(group_did) else {
            return (0, 0);
        };
        let mut unread = 0u32;
        let mut mentions = 0u32;
        for ch in &ws.channels {
            if is_muted(&ch.conversation_id) {
                continue;
            }
            if let Some(convo) = conversations.iter().find(|c| c.id == ch.conversation_id) {
                unread = unread.saturating_add(convo.unread_count);
            }
            if let Some(&m) = self.channel_mentions.get(&ch.conversation_id) {
                mentions = mentions.saturating_add(m);
            }
        }
        (unread, mentions)
    }

    /// Computes total unread count for DMs & private groups (excluding workspace `#channels`).
    pub fn dm_unread_count(
        &self,
        conversations: &[Conversation],
        is_muted: impl Fn(&str) -> bool,
    ) -> u32 {
        conversations
            .iter()
            .filter(|c| !self.is_channel_conversation(c) && !is_muted(&c.id))
            .fold(0u32, |acc, c| acc.saturating_add(c.unread_count))
    }

    pub fn set_channel_mentions(
        &mut self,
        conversation_id: String,
        count: u32,
        cx: &mut Context<Self>,
    ) {
        if count == 0 {
            self.channel_mentions.remove(&conversation_id);
        } else {
            self.channel_mentions.insert(conversation_id, count);
        }
        cx.notify();
    }

    pub fn clear_channel_mentions(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        if self.channel_mentions.remove(conversation_id).is_some() {
            cx.notify();
        }
    }

    pub fn set_drift_report(
        &mut self,
        conversation_id: String,
        report: WorkspaceDriftReport,
        cx: &mut Context<Self>,
    ) {
        self.drift_reports.insert(conversation_id, report);
        cx.notify();
    }

    pub fn clear_drift_report(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        if self.drift_reports.remove(conversation_id).is_some() {
            cx.notify();
        }
    }

    /// Stores `report` when it has actionable drift (`members_to_remove`, `role_updates`, or
    /// `invite_link_rotation_needed`), or clears any stale report for `conversation_id` otherwise.
    pub fn apply_drift_check_report(
        &mut self,
        conversation_id: String,
        report: WorkspaceDriftReport,
        cx: &mut Context<Self>,
    ) {
        if drift_report_has_actionable_drift(&report) {
            self.set_drift_report(conversation_id, report, cx);
        } else {
            self.clear_drift_report(&conversation_id, cx);
        }
    }

    pub fn begin_drift_check(
        &mut self,
        target: ChannelDriftCheckTarget,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .checking_drift_conversations
            .insert(target.conversation_id.clone())
        {
            return false;
        }
        self.drift_check_count = self.drift_check_count.saturating_add(1);
        self.last_drift_check_target = Some(target);
        cx.notify();
        true
    }

    pub fn finish_drift_check(&mut self, conversation_id: &str) {
        self.checking_drift_conversations.remove(conversation_id);
    }

    pub fn drift_report_for(&self, conversation_id: &str) -> Option<&WorkspaceDriftReport> {
        self.drift_reports.get(conversation_id)
    }

    pub fn set_channel_binding_override(
        &mut self,
        conversation_id: String,
        status: WorkspaceBindingStatus,
        cx: &mut Context<Self>,
    ) {
        self.channel_binding_overrides
            .insert(conversation_id, status);
        cx.notify();
    }

    pub fn effective_binding_status(
        &self,
        conversation_id: &str,
    ) -> Option<WorkspaceBindingStatus> {
        if let Some(ov) = self.channel_binding_overrides.get(conversation_id) {
            return Some(ov.clone());
        }
        if let Some((ws, ch)) = self.workspace_for_conversation(conversation_id) {
            if let Some(issue) = self.unreachable_hosts.get(&ws.group_did) {
                return Some(WorkspaceBindingStatus::HostUnreachable {
                    reason: issue.message.clone(),
                });
            }
            return Some(ch.binding_status.clone());
        }
        None
    }

    pub fn set_host_unreachable(&mut self, issue: WorkspaceHostIssue, cx: &mut Context<Self>) {
        self.unreachable_hosts
            .insert(issue.group_did.clone(), issue);
        cx.notify();
    }

    pub fn clear_host_unreachable(&mut self, group_did: &str, cx: &mut Context<Self>) {
        if self.unreachable_hosts.remove(group_did).is_some() {
            cx.notify();
        }
    }

    pub fn host_issue_for(&self, group_did: &str) -> Option<&WorkspaceHostIssue> {
        self.unreachable_hosts.get(group_did)
    }

    pub fn set_local_blocked_dids(&mut self, dids: Vec<String>, cx: &mut Context<Self>) {
        self.local_blocked_dids = dids
            .into_iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        cx.notify();
    }

    pub fn is_locally_blocked(&self, did: &str) -> bool {
        self.local_blocked_dids
            .contains(&did.trim().to_ascii_lowercase())
    }

    pub fn set_reconciling(&mut self, conversation_id: Option<String>, cx: &mut Context<Self>) {
        self.reconciling_conversation_id = conversation_id;
        cx.notify();
    }

    pub fn set_joining_channel(&mut self, conversation_id: Option<String>, cx: &mut Context<Self>) {
        self.joining_channel_id = conversation_id;
        cx.notify();
    }

    /// Return the effective per-channel notification mode (`all | mentions | muted`),
    /// defaulting to `Mentions` when `member_count_hint > 50` and `All` otherwise (`Spec §6.5`).
    pub fn effective_notification_mode(
        &self,
        conversation_id: &str,
        member_count_hint: u64,
    ) -> ChannelNotificationMode {
        if let Some(&mode) = self.channel_notification_modes.get(conversation_id) {
            return mode;
        }
        let ws_members = self
            .workspace_for_conversation(conversation_id)
            .map(|(ws, _)| ws.member_count)
            .unwrap_or(0);
        let count = u32::try_from(member_count_hint.max(ws_members)).unwrap_or(u32::MAX);
        ChannelNotificationMode::default_for_channel_member_count(count)
    }

    pub fn set_channel_notification_mode(
        &mut self,
        conversation_id: String,
        mode: ChannelNotificationMode,
        cx: &mut Context<Self>,
    ) {
        self.channel_notification_modes
            .insert(conversation_id, mode);
        cx.notify();
    }

    pub fn set_updating_notification_mode(
        &mut self,
        conversation_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.updating_notification_mode_for = conversation_id;
        cx.notify();
    }

    pub fn is_updating_notification_mode(&self, conversation_id: &str) -> bool {
        self.updating_notification_mode_for.as_deref() == Some(conversation_id)
    }

    pub fn set_channel_verification_progress(
        &mut self,
        conversation_id: String,
        progress: ChannelVerificationProgress,
        cx: &mut Context<Self>,
    ) {
        self.channel_verification_progress
            .insert(conversation_id, progress);
        cx.notify();
    }

    pub fn verification_progress_for(
        &self,
        conversation_id: &str,
    ) -> Option<&ChannelVerificationProgress> {
        self.channel_verification_progress.get(conversation_id)
    }

    pub fn set_channel_d1_quarantined_count(
        &mut self,
        conversation_id: String,
        count: usize,
        cx: &mut Context<Self>,
    ) {
        if count == 0 {
            self.channel_d1_quarantined_counts.remove(&conversation_id);
        } else {
            self.channel_d1_quarantined_counts
                .insert(conversation_id, count);
        }
        cx.notify();
    }

    pub fn d1_quarantined_count_for(&self, conversation_id: &str) -> usize {
        self.channel_d1_quarantined_counts
            .get(conversation_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn begin_d1_verification(
        &mut self,
        conversation_id: String,
        cx: &mut Context<Self>,
    ) -> bool {
        let inserted = self.verifying_d1_conversations.insert(conversation_id);
        if inserted {
            cx.notify();
        }
        inserted
    }

    pub fn finish_d1_verification(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        if self.verifying_d1_conversations.remove(conversation_id) {
            cx.notify();
        }
    }

    pub fn is_verifying_d1(&self, conversation_id: &str) -> bool {
        self.verifying_d1_conversations.contains(conversation_id)
    }

    pub fn set_channel_era_state(
        &mut self,
        conversation_id: String,
        state: ChannelEraStateDto,
        cx: &mut Context<Self>,
    ) {
        self.channel_history_visibility
            .insert(conversation_id.clone(), state.history_visibility);
        self.channel_era_states.insert(conversation_id, state);
        cx.notify();
    }

    pub fn era_state_for(&self, conversation_id: &str) -> Option<&ChannelEraStateDto> {
        self.channel_era_states.get(conversation_id)
    }

    pub fn set_channel_history_visibility(
        &mut self,
        conversation_id: String,
        visibility: ChannelHistoryVisibilityDto,
        cx: &mut Context<Self>,
    ) {
        self.channel_history_visibility
            .insert(conversation_id.clone(), visibility);
        if let Some(era) = self.channel_era_states.get_mut(&conversation_id) {
            era.history_visibility = visibility;
        }
        let (policy, rolling_days) = match visibility {
            ChannelHistoryVisibilityDto::Shared => (ChannelHistoryPolicy::Shared, None),
            ChannelHistoryVisibilityDto::RollingDays { rolling_days } => {
                (ChannelHistoryPolicy::Shared, Some(rolling_days))
            }
            ChannelHistoryVisibilityDto::FromJoin => (ChannelHistoryPolicy::FromJoin, None),
        };
        for ws in &mut self.workspaces {
            for ch in &mut ws.channels {
                if ch.conversation_id == conversation_id {
                    ch.history_policy = policy;
                    ch.rolling_days = rolling_days;
                }
            }
        }
        cx.notify();
    }

    pub fn effective_history_visibility(
        &self,
        conversation_id: &str,
    ) -> ChannelHistoryVisibilityDto {
        if let Some(&vis) = self.channel_history_visibility.get(conversation_id) {
            return vis;
        }
        if let Some((_, ch)) = self.workspace_for_conversation(conversation_id) {
            return ChannelHistoryVisibilityDto::from_history_policy(
                ch.history_policy,
                ch.rolling_days,
            );
        }
        ChannelHistoryVisibilityDto::Shared
    }

    pub fn set_updating_history_visibility(
        &mut self,
        conversation_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.updating_history_visibility_for = conversation_id;
        cx.notify();
    }

    pub fn set_channel_scrollback_status(
        &mut self,
        conversation_id: String,
        status: ChannelScrollbackStatus,
        cx: &mut Context<Self>,
    ) {
        self.channel_scrollback_status
            .insert(conversation_id, status);
        cx.notify();
    }

    pub fn scrollback_status_for(&self, conversation_id: &str) -> Option<&ChannelScrollbackStatus> {
        self.channel_scrollback_status.get(conversation_id)
    }

    pub fn set_scrollback_loading(
        &mut self,
        conversation_id: String,
        loading: bool,
        cx: &mut Context<Self>,
    ) {
        if loading {
            self.loading_scrollback_conversations
                .insert(conversation_id);
        } else {
            self.loading_scrollback_conversations
                .remove(&conversation_id);
        }
        cx.notify();
    }

    pub fn is_loading_scrollback(&self, conversation_id: &str) -> bool {
        self.loading_scrollback_conversations
            .contains(conversation_id)
    }

    pub fn set_archive_flushing(
        &mut self,
        conversation_id: String,
        flushing: bool,
        cx: &mut Context<Self>,
    ) {
        if flushing {
            self.flushing_archive_conversations.insert(conversation_id);
        } else {
            self.flushing_archive_conversations.remove(&conversation_id);
        }
        cx.notify();
    }

    pub fn is_flushing_archive(&self, conversation_id: &str) -> bool {
        self.flushing_archive_conversations
            .contains(conversation_id)
    }

    pub fn set_last_archive_flush_report(
        &mut self,
        conversation_id: String,
        report: ChannelArchiveFlushReport,
        cx: &mut Context<Self>,
    ) {
        self.last_archive_flush_reports
            .insert(conversation_id, report);
        cx.notify();
    }

    pub fn last_archive_flush_report_for(
        &self,
        conversation_id: &str,
    ) -> Option<&ChannelArchiveFlushReport> {
        self.last_archive_flush_reports.get(conversation_id)
    }

    pub fn set_od1c_enforcement_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.od1c_enforcement_enabled != enabled {
            self.od1c_enforcement_enabled = enabled;
            cx.notify();
        }
    }

    pub fn set_channel_auth_outage(
        &mut self,
        conversation_id: String,
        outage: ChannelAuthOutageState,
        cx: &mut Context<Self>,
    ) {
        if outage.active || outage.retry_after_seconds.is_some() {
            self.channel_auth_outages.insert(conversation_id, outage);
        } else {
            self.channel_auth_outages.remove(&conversation_id);
        }
        cx.notify();
    }

    pub fn auth_outage_for(&self, conversation_id: &str) -> Option<&ChannelAuthOutageState> {
        self.channel_auth_outages.get(conversation_id)
    }

    pub fn set_updating_od1c(&mut self, conversation_id: Option<String>, cx: &mut Context<Self>) {
        self.updating_od1c_for = conversation_id;
        cx.notify();
    }

    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.selection = WorkspaceSelection::DirectMessages;
        self.workspaces.clear();
        self.groups_without_channels.clear();
        self.unreachable_hosts.clear();
        self.collapsed_categories.clear();
        self.drift_reports.clear();
        self.channel_binding_overrides.clear();
        self.channel_mentions.clear();
        self.local_blocked_dids.clear();
        self.channel_verification_progress.clear();
        self.channel_d1_quarantined_counts.clear();
        self.channel_notification_modes.clear();
        self.verifying_d1_conversations.clear();
        self.updating_notification_mode_for = None;
        self.channel_era_states.clear();
        self.channel_history_visibility.clear();
        self.channel_scrollback_status.clear();
        self.loading_scrollback_conversations.clear();
        self.flushing_archive_conversations.clear();
        self.last_archive_flush_reports.clear();
        self.updating_history_visibility_for = None;
        self.od1c_enforcement_enabled = false;
        self.channel_auth_outages.clear();
        self.updating_od1c_for = None;
        self.active_group_session = None;
        self.group_session_chat_state = GroupSessionChatState::Ready;
        self.loading = false;
        self.error = None;
        self.reconciling_conversation_id = None;
        self.joining_channel_id = None;
        self.checking_drift_conversations.clear();
        self.drift_check_count = 0;
        self.last_drift_check_target = None;
        cx.notify();
    }
}

/// Returns the personal account DID that owns MLS operations (`approving_member_did` when acting
/// as `@group via @member`, otherwise `auth.current_did()`).
///
/// Returns `None` while a group session's `@member` is unauthenticated or still being verified so
/// zero MLS/workspace network calls run under a group OAuth session.
pub fn effective_mls_did(cx: &App) -> Option<String> {
    let stores = AppStores::global(cx);
    let ws = stores.workspaces.read(cx);
    if let Some((_, ref member_did)) = ws.active_group_session {
        if ws.group_session_chat_state != GroupSessionChatState::Ready {
            return None;
        }
        return Some(member_did.clone());
    }
    stores.auth.read(cx).current_did().map(ToOwned::to_owned)
}

/// Discovers chat-enabled Atmosphere Group workspaces & joined groups without channels.
///
/// Preserves the `ctl #2` default-off gate: never hits PDS/group-host before MLS opt-in or in
/// offline `--demo` mode.
pub fn refresh_workspaces(cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }

    stores
        .workspaces
        .update(cx, |store, cx| store.set_loading(true, cx));

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let conversations_entity = stores.conversations.clone();
    let task = runtime::spawn(cx, async move { engine.discover_workspaces().await });

    cx.spawn(async move |cx| match task.await {
        Ok(Ok(snapshot)) => {
            cx.update(|cx| {
                workspaces_entity.update(cx, |store, cx| store.apply_discovery(snapshot, cx));
                if let Some(selected_id) = conversations_entity.read(cx).selected_id.clone() {
                    check_selected_channel_drift(selected_id, cx);
                }
            });
        }
        Ok(Err(err)) => {
            cx.update(|cx| {
                workspaces_entity.update(cx, |store, cx| store.set_error(err, cx));
            });
        }
        Err(join_err) => {
            cx.update(|cx| {
                workspaces_entity.update(cx, |store, cx| {
                    store.set_error(format!("Workspace discovery cancelled: {join_err}"), cx)
                });
            });
        }
    })
    .detach();
}

/// Syncs the user's own `app.bsky.graph.block` records from their PDS into the local SQLCipher
/// cache (`sync_local_blocked_dids`) and loads them into `WorkspaceStore`, falling back to cached
/// `list_local_blocked_dids` when offline (zero pairwise `getRelationships` calls).
pub fn refresh_local_blocked_dids(cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let task = runtime::spawn(cx, async move {
        match engine.sync_local_blocked_dids().await {
            Ok(blocked) => Ok(blocked),
            Err(_) => engine.list_local_blocked_dids().await,
        }
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(blocked)) = task.await {
            cx.update(|cx| {
                workspaces_entity.update(cx, |store, cx| {
                    store.set_local_blocked_dids(blocked, cx);
                });
            });
        }
    })
    .detach();
}

/// Triggers a live background `GroupRosterReconciler` drift check for `conversation_id` when:
/// - `!DemoMode::is_active(cx)`
/// - the active personal MLS account is opted in (`ctl #2`)
/// - `conversation_id` is a locally joined workspace `#channel`
/// - the viewer is an `Admin` or `Moderator` of that workspace.
pub fn check_selected_channel_drift(conversation_id: String, cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    let is_joined = stores
        .conversations
        .read(cx)
        .items
        .iter()
        .any(|c| c.id == conversation_id);
    let Some(target) =
        channel_drift_check_target(stores.workspaces.read(cx), &conversation_id, is_joined)
    else {
        return;
    };

    let started = stores
        .workspaces
        .update(cx, |ws, cx| ws.begin_drift_check(target.clone(), cx));
    if !started {
        return;
    }

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let convo_id_for_finish = target.conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .check_workspace_channel_drift(
                target.group_did,
                target.host_origin,
                target.host_did,
                target.channel_space_uri,
                target.conversation_id,
            )
            .await
    });

    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| {
                ws.finish_drift_check(&convo_id_for_finish);
                if let Ok(Ok(report)) = outcome {
                    ws.apply_drift_check_report(convo_id_for_finish, report, cx);
                }
            });
        });
    })
    .detach();
}

/// Switches to `(group_did, conversation_id)`, loads its decrypted timeline if needed, and
/// triggers a background admin/mod `GroupRosterReconciler` drift check in live mode.
pub fn select_channel_and_load(group_did: String, conversation_id: String, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores.workspaces.update(cx, |ws, cx| {
        ws.select_workspace(group_did, cx);
        ws.clear_channel_mentions(&conversation_id, cx);
    });
    stores.conversations.update(cx, |convos, cx| {
        convos.select(Some(conversation_id.clone()), cx);
    });
    if !DemoMode::is_active(cx) {
        if stores
            .messages
            .read(cx)
            .messages_for(&conversation_id)
            .is_empty()
        {
            load_conversation_messages(conversation_id.clone(), cx);
        }
        check_selected_channel_drift(conversation_id.clone(), cx);
        refresh_channel_verification_progress(conversation_id.clone(), true, cx);
        refresh_channel_notification_mode(conversation_id.clone(), cx);
        refresh_channel_archive_and_auth_state(conversation_id, cx);
    }
}

/// Walks the active channel list (`Alt+Up` = `-1`, `Alt+Down` = `+1`).
/// When viewing a Workspace, walks `#channels` in visual category order; when viewing DMs &
/// Private Groups, walks non-channel conversations.
pub fn walk_channel_selection(delta: isize, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let current = stores.conversations.read(cx).selected_id.clone();

    let next_id = {
        let ws = stores.workspaces.read(cx);
        if ws.selection.group_did().is_some() {
            ws.step_channel(current.as_deref(), delta)
        } else {
            let convos = stores.conversations.read(cx);
            let dm_ids: Vec<String> = convos
                .items
                .iter()
                .filter(|c| !ws.is_channel_conversation(c))
                .map(|c| c.id.clone())
                .collect();
            if dm_ids.is_empty() {
                None
            } else {
                let len = dm_ids.len() as isize;
                let idx = match current
                    .as_deref()
                    .and_then(|cur| dm_ids.iter().position(|id| id == cur))
                {
                    Some(pos) => ((pos as isize + delta).rem_euclid(len)) as usize,
                    None => {
                        if delta >= 0 {
                            0
                        } else {
                            dm_ids.len() - 1
                        }
                    }
                };
                dm_ids.get(idx).cloned()
            }
        }
    };

    let Some(target_id) = next_id else {
        return;
    };
    stores.workspaces.update(cx, |ws, cx| {
        ws.clear_channel_mentions(&target_id, cx);
    });
    stores.conversations.update(cx, |convos, cx| {
        convos.select(Some(target_id.clone()), cx);
    });
    if !DemoMode::is_active(cx) {
        if stores.messages.read(cx).messages_for(&target_id).is_empty() {
            load_conversation_messages(target_id.clone(), cx);
        }
        check_selected_channel_drift(target_id.clone(), cx);
        let is_channel = stores
            .workspaces
            .read(cx)
            .workspace_for_conversation(&target_id)
            .is_some();
        if is_channel {
            refresh_channel_verification_progress(target_id.clone(), true, cx);
            refresh_channel_notification_mode(target_id.clone(), cx);
            refresh_channel_archive_and_auth_state(target_id, cx);
        }
    }
}

/// Non-blocking background `D-1` verification status loader & bounded backlog advancer (`Spec §6.4 #4`).
///
/// Preserves `ctl #2`: does zero work in `--demo` mode or before MLS opt-in.
pub fn refresh_channel_verification_progress(
    conversation_id: String,
    advance_backlog: bool,
    cx: &mut App,
) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    if !stores.workspaces.update(cx, |ws, cx| {
        ws.begin_d1_verification(conversation_id.clone(), cx)
    }) {
        return;
    }

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        let initial = engine
            .get_channel_verification_progress(cid_for_task.clone())
            .await?;
        let final_progress = if advance_backlog && initial.pending_leaves > 0 {
            match engine
                .advance_channel_d1_verification_backlog(cid_for_task.clone(), None)
                .await
            {
                Ok(updated) => updated,
                Err(_) => initial,
            }
        } else {
            initial
        };
        let quarantined = engine
            .list_channel_d1_quarantined_entries(cid_for_task)
            .await
            .map(|items| items.len())
            .unwrap_or(0);
        Ok::<_, String>((final_progress, quarantined))
    });

    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| {
                ws.finish_d1_verification(&conversation_id, cx);
                if let Ok(Ok((progress, quarantined))) = outcome {
                    ws.set_channel_verification_progress(conversation_id.clone(), progress, cx);
                    ws.set_channel_d1_quarantined_count(conversation_id, quarantined, cx);
                }
            });
        });
    })
    .detach();
}

/// Loads the effective per-channel push notification mode from local SQLCipher cache and refreshes
/// from `GET /xrpc/blue.catbird.chat.getConversationPushLevel` (`Spec §6.5`).
pub fn refresh_channel_notification_mode(conversation_id: String, cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        match engine
            .fetch_channel_notification_mode(cid_for_task.clone())
            .await
        {
            Ok(mode) => Ok(mode),
            Err(_) => engine.get_channel_notification_mode(cid_for_task).await,
        }
    });

    cx.spawn(async move |cx| {
        if let Ok(Ok(mode)) = task.await {
            cx.update(|cx| {
                workspaces_entity.update(cx, |ws, cx| {
                    ws.set_channel_notification_mode(conversation_id, mode, cx);
                });
            });
        }
    })
    .detach();
}

/// Updates this device's per-channel notification mode (`all | mentions | muted`) via
/// `POST /xrpc/blue.catbird.chat.setConversationPushLevel` and updates `WorkspaceStore` + local mute state.
pub fn update_channel_notification_mode(
    conversation_id: String,
    mode: ChannelNotificationMode,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    let prev_mode = stores
        .workspaces
        .read(cx)
        .channel_notification_modes
        .get(&conversation_id)
        .copied();

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_channel_notification_mode(conversation_id.clone(), mode, cx);
    });
    let should_mute = mode == ChannelNotificationMode::Muted;
    stores.prefs.update(cx, |prefs, cx| {
        if prefs.is_muted(&conversation_id) != should_mute {
            let _ = prefs.toggle_mute(&conversation_id, cx);
        }
    });

    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |ui, cx| {
            ui.push_toast(
                format!(
                    "Channel notifications set to {}.",
                    channel_notification_mode_label(mode)
                ),
                ToastKind::Info,
                cx,
            );
        });
        return;
    }

    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_updating_notification_mode(Some(conversation_id.clone()), cx);
    });

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .set_channel_notification_mode(cid_for_task, mode)
            .await
    });

    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| {
                ws.set_updating_notification_mode(None, cx);
                match outcome {
                    Ok(Ok(confirmed)) => {
                        ws.set_channel_notification_mode(conversation_id.clone(), confirmed, cx);
                        ui_entity.update(cx, |ui, cx| {
                            ui.push_toast(
                                format!(
                                    "Channel notifications: {}.",
                                    channel_notification_mode_label(confirmed)
                                ),
                                ToastKind::Success,
                                cx,
                            );
                        });
                    }
                    Ok(Err(err)) => {
                        if let Some(prev) = prev_mode {
                            ws.set_channel_notification_mode(conversation_id.clone(), prev, cx);
                        } else {
                            ws.channel_notification_modes.remove(&conversation_id);
                            cx.notify();
                        }
                        ui_entity.update(cx, |ui, cx| {
                            ui.push_toast(
                                format!("Failed to update channel notifications: {err}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                    Err(join_err) => {
                        ui_entity.update(cx, |ui, cx| {
                            ui.push_toast(
                                format!("Notification update cancelled: {join_err}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                }
            });
        });
    })
    .detach();
}

/// Loads Wave 3 Partridge v2 era/visibility state and Wave 4 OD-1C enforcement + Policy B
/// stale-allow outage state for `conversation_id` (`ctl #2`: zero traffic before opt-in or in demo).
pub fn refresh_channel_archive_and_auth_state(conversation_id: String, cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let cid = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        let era = engine.get_channel_era_state(cid.clone()).await.ok();
        let vis = engine
            .get_channel_history_visibility(cid.clone())
            .await
            .ok();
        let outage = engine.get_channel_auth_outage_state(cid).await.ok();
        let od1c = engine.is_od1c_enforcement_enabled().await.ok();
        (era, vis, outage, od1c)
    });

    cx.spawn(async move |cx| {
        if let Ok((era, vis, outage, od1c)) = task.await {
            cx.update(|cx| {
                workspaces_entity.update(cx, |ws, cx| {
                    if let Some(enabled) = od1c {
                        ws.set_od1c_enforcement_enabled(enabled, cx);
                    }
                    if let Some(era_state) = era {
                        ws.set_channel_era_state(conversation_id.clone(), era_state, cx);
                    } else if let Some(visibility) = vis {
                        ws.set_channel_history_visibility(conversation_id.clone(), visibility, cx);
                    }
                    if let Some(outage_state) = outage {
                        ws.set_channel_auth_outage(conversation_id, outage_state, cx);
                    }
                });
            });
        }
    })
    .detach();
}

/// Refreshes Policy B stale-allow outage state for `conversation_id` (called after channel sends
/// and on banner retry so the non-blocking outage banner appears/clears promptly).
pub fn refresh_channel_auth_outage(conversation_id: String, cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let cid = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine.get_channel_auth_outage_state(cid).await
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(outage)) = task.await {
            cx.update(|cx| {
                workspaces_entity.update(cx, |ws, cx| {
                    ws.set_channel_auth_outage(conversation_id, outage, cx);
                });
            });
        }
    })
    .detach();
}

/// Fetches 1 page of verified Partridge v2 channel scrollback (`ArchiveIndexer` 1-request path
/// with transparent `PerEraOwnerShards` fallback) and prepends the messages into `MessageStore`.
pub fn load_channel_scrollback_page(
    conversation_id: String,
    before_seq: Option<u64>,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    if DemoMode::is_active(cx) {
        stores.workspaces.update(cx, |ws, cx| {
            ws.set_channel_scrollback_status(
                conversation_id.clone(),
                ChannelScrollbackStatus {
                    source: ChannelScrollbackSource::ArchiveIndexer,
                    last_loaded_count: 0,
                    rejected_item_count: 0,
                    fallback_reason: None,
                    recovered_era_links: 0,
                    witness_recovered_count: 0,
                    has_more: false,
                    next_before_seq: None,
                },
                cx,
            );
        });
        return;
    }
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    if stores
        .workspaces
        .read(cx)
        .is_loading_scrollback(&conversation_id)
    {
        return;
    }

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_scrollback_loading(conversation_id.clone(), true, cx);
    });

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let messages_entity = stores.messages.clone();
    let ui_entity = stores.ui.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .fetch_channel_scrollback_page(cid_for_task, before_seq, None, None, Some(50))
            .await
    });

    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| {
                ws.set_scrollback_loading(conversation_id.clone(), false, cx);
            });
            match outcome {
                Ok(Ok((older_msgs, page))) => {
                    let status = ChannelScrollbackStatus::from_page(&page);
                    let has_more = page.has_more;
                    let loaded = older_msgs.len();
                    let (source_label, _) = format_scrollback_source_summary(page.source);
                    workspaces_entity.update(cx, |ws, cx| {
                        ws.set_channel_scrollback_status(conversation_id.clone(), status, cx);
                    });
                    messages_entity.update(cx, |store, cx| {
                        store.prepend_older_messages(&conversation_id, older_msgs, has_more, cx);
                    });
                    if loaded > 0 {
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Loaded {loaded} archived messages via {source_label}."),
                                ToastKind::Info,
                                cx,
                            );
                        });
                    }
                }
                Ok(Err(err)) => {
                    let msg = format_channel_error_for_display(&err);
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(
                            format!("Channel scrollback failed: {msg}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
                Err(join_err) => {
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(
                            format!("Channel scrollback cancelled: {join_err}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
            }
        });
    })
    .detach();
}

/// Updates a channel's Partridge v2 `historyVisibility` (`shared` | `rollingDays` | `fromJoin`)
/// both locally and in its `blue.catbird.chat.channel` Space record when known.
pub fn update_channel_history_visibility(
    conversation_id: String,
    visibility: ChannelHistoryVisibilityDto,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    let prev = stores
        .workspaces
        .read(cx)
        .effective_history_visibility(&conversation_id);
    let space_update = stores
        .workspaces
        .read(cx)
        .workspace_for_conversation(&conversation_id)
        .map(|(ws, ch)| {
            (
                ws.group_did.clone(),
                ws.host_origin.clone(),
                ws.host_did.clone(),
                ch.space_uri.clone(),
                ch.rkey.clone(),
            )
        });

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_channel_history_visibility(conversation_id.clone(), visibility, cx);
    });

    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |u, cx| {
            u.push_toast(
                format!(
                    "Channel history visibility set to {}.",
                    format_history_visibility_label(visibility)
                ),
                ToastKind::Info,
                cx,
            );
        });
        return;
    }

    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_updating_history_visibility(Some(conversation_id.clone()), cx);
    });
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .set_channel_history_visibility(cid_for_task, visibility, space_update)
            .await
    });

    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| {
                ws.set_updating_history_visibility(None, cx);
                match outcome {
                    Ok(Ok(era_state)) => {
                        let confirmed = era_state.history_visibility;
                        ws.set_channel_era_state(conversation_id.clone(), era_state, cx);
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!(
                                    "History visibility updated: {}.",
                                    format_history_visibility_label(confirmed)
                                ),
                                ToastKind::Success,
                                cx,
                            );
                        });
                    }
                    Ok(Err(err)) => {
                        ws.set_channel_history_visibility(conversation_id.clone(), prev, cx);
                        let msg = format_channel_error_for_display(&err);
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Failed to update history visibility: {msg}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                    Err(join_err) => {
                        ws.set_channel_history_visibility(conversation_id.clone(), prev, cx);
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!("History visibility update cancelled: {join_err}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                }
            });
        });
    })
    .detach();
}

/// Flushes Partridge v2 channel archive batches to per-era owner shards + Archive Indexer,
/// followed by flushing `blue.catbird.partridge.channelKeyring` to `OwnerMailbox`.
pub fn flush_channel_archive_and_keyring(
    conversation_id: String,
    force_keyring: bool,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |u, cx| {
            u.push_toast(
                "Partridge v2 channel archive & keyring flushed (demo).",
                ToastKind::Success,
                cx,
            );
        });
        return;
    }
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    if stores
        .workspaces
        .read(cx)
        .is_flushing_archive(&conversation_id)
    {
        return;
    }

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_archive_flushing(conversation_id.clone(), true, cx);
    });
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        let report = engine
            .flush_channel_archive_v2(cid_for_task.clone())
            .await?;
        let keyring_flushed = engine
            .flush_channel_keyring_to_mailbox(cid_for_task, force_keyring)
            .await
            .unwrap_or(0);
        Ok::<_, String>((report, keyring_flushed))
    });

    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| {
                ws.set_archive_flushing(conversation_id.clone(), false, cx);
                match outcome {
                    Ok(Ok((report, keyring_flushed))) => {
                        let summary = format!(
                            "Flushed era {} ({} items, {} shard / {} indexer batches, {} keyring entries).",
                            report.era_id,
                            report.items_archived,
                            report.batches_written_to_shard,
                            report.batches_pushed_to_indexer,
                            report.keyring_entries_flushed.max(keyring_flushed),
                        );
                        ws.set_last_archive_flush_report(conversation_id.clone(), report, cx);
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(summary, ToastKind::Success, cx);
                        });
                    }
                    Ok(Err(err)) => {
                        let msg = format_channel_error_for_display(&err);
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Channel archive flush failed: {msg}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                    Err(join_err) => {
                        ui_entity.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Channel archive flush cancelled: {join_err}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                }
            });
        });
    })
    .detach();
}

/// Restores sharded `blue.catbird.partridge.channelKeyring` records for `conversation_id` from
/// `OwnerMailbox` and refreshes era state.
pub fn restore_channel_keyring(conversation_id: String, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |u, cx| {
            u.push_toast("Channel keyring restored (demo).", ToastKind::Info, cx);
        });
        return;
    }
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    let engine = stores.engine.clone();
    let ui_entity = stores.ui.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .restore_channel_keyring_from_mailbox(cid_for_task)
            .await
    });
    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| match outcome {
            Ok(Ok(count)) => {
                refresh_channel_archive_and_auth_state(conversation_id, cx);
                ui_entity.update(cx, |u, cx| {
                    u.push_toast(
                        format!("Restored {count} channel keyring entries from mailbox."),
                        ToastKind::Success,
                        cx,
                    );
                });
            }
            Ok(Err(err)) => {
                let msg = format_channel_error_for_display(&err);
                ui_entity.update(cx, |u, cx| {
                    u.push_toast(
                        format!("Channel keyring restore failed: {msg}"),
                        ToastKind::Error,
                        cx,
                    );
                });
            }
            Err(_) => {}
        });
    })
    .detach();
}

/// Toggles global Wave 4 `OD-1C` delegation-token enforcement on this client.
pub fn set_od1c_enforcement(enabled: bool, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let prev = stores.workspaces.read(cx).od1c_enforcement_enabled;
    stores.workspaces.update(cx, |ws, cx| {
        ws.set_od1c_enforcement_enabled(enabled, cx);
    });
    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |u, cx| {
            u.push_toast(
                if enabled {
                    "OD-1C delegation-token enforcement enabled (demo)."
                } else {
                    "OD-1C delegation-token enforcement disabled (demo)."
                },
                ToastKind::Info,
                cx,
            );
        });
        return;
    }
    let Some(did) = effective_mls_did(cx) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let task = runtime::spawn(cx, async move {
        engine.set_od1c_enforcement_enabled(enabled).await
    });
    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| match outcome {
            Ok(Ok(())) => {
                ui_entity.update(cx, |u, cx| {
                    u.push_toast(
                        if enabled {
                            "OD-1C delegation-token enforcement enabled."
                        } else {
                            "OD-1C delegation-token enforcement disabled."
                        },
                        ToastKind::Success,
                        cx,
                    );
                });
            }
            Ok(Err(err)) => {
                workspaces_entity.update(cx, |ws, cx| ws.set_od1c_enforcement_enabled(prev, cx));
                let msg = format_channel_error_for_display(&err);
                ui_entity.update(cx, |u, cx| {
                    u.push_toast(
                        format!("Could not update OD-1C setting: {msg}"),
                        ToastKind::Error,
                        cx,
                    );
                });
            }
            Err(_) => {
                workspaces_entity.update(cx, |ws, cx| ws.set_od1c_enforcement_enabled(prev, cx));
            }
        });
    })
    .detach();
}

/// Admin action: register `(groupDid, channelSpaceUri)` on `mls-ds` via `setWorkspaceBinding`.
pub fn register_channel_workspace_binding(
    conversation_id: String,
    binding: WorkspaceBinding,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |u, cx| {
            u.push_toast(
                "Workspace binding registered (demo).",
                ToastKind::Success,
                cx,
            );
        });
        return;
    }
    stores.workspaces.update(cx, |ws, cx| {
        ws.set_updating_od1c(Some(conversation_id.clone()), cx);
    });
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let cid_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine.set_workspace_binding(cid_for_task, binding).await
    });
    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| ws.set_updating_od1c(None, cx));
            match outcome {
                Ok(Ok(res)) => {
                    refresh_channel_archive_and_auth_state(conversation_id, cx);
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(
                            format!(
                                "Registered OD-1C workspace binding (state v{}, seq {}).",
                                res.state_version, res.seq
                            ),
                            ToastKind::Success,
                            cx,
                        );
                    });
                }
                Ok(Err(err)) => {
                    let msg = format_channel_error_for_display(&err);
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(
                            format!("Workspace binding failed: {msg}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
                Err(_) => {}
            }
        });
    })
    .detach();
}

/// Admin action: strip static `inviteSecret` from a channel's Space record (`Task W4-2`).
pub fn strip_channel_invite_secret_action(
    group_did: String,
    host_origin: String,
    host_did: String,
    channel_space_uri: String,
    channel_rkey: String,
    conversation_id: String,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    if DemoMode::is_active(cx) {
        stores.ui.update(cx, |u, cx| {
            u.push_toast(
                "Static inviteSecret stripped for OD-1C (demo).",
                ToastKind::Success,
                cx,
            );
        });
        return;
    }
    stores.workspaces.update(cx, |ws, cx| {
        ws.set_updating_od1c(Some(conversation_id.clone()), cx);
    });
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let gdid_for_update = group_did.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .strip_channel_invite_secret(
                group_did,
                host_origin,
                host_did,
                channel_space_uri,
                channel_rkey,
            )
            .await
    });
    cx.spawn(async move |cx| {
        let outcome = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| ws.set_updating_od1c(None, cx));
            match outcome {
                Ok(Ok(updated)) => {
                    workspaces_entity.update(cx, |ws, cx| {
                        ws.upsert_channel(&gdid_for_update, updated, cx);
                    });
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(
                            "Stripped static inviteSecret; channel now uses OD-1C delegation tokens.",
                            ToastKind::Success,
                            cx,
                        );
                    });
                }
                Ok(Err(err)) => {
                    let msg = format_channel_error_for_display(&err);
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(
                            format!("Failed to strip inviteSecret: {msg}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
                Err(_) => {}
            }
        });
    })
    .detach();
}

/// Joins an unjoined workspace `#channel` via OD-1C delegation token (linkless open join or
/// `approvalRequired` knock when OD-1C is active or `inviteSecret` has been stripped) or via its
/// legacy OD-1A Space `{ inviteLinkId, inviteSecret }` record.
pub fn join_workspace_channel(
    group_did: String,
    host_origin: String,
    host_did: String,
    channel: ChannelRecordDto,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    let convo_id = channel.conversation_id.clone();
    let ch_name = channel.name.clone();

    if DemoMode::is_active(cx) {
        stores.workspaces.update(cx, |ws, cx| {
            let mut updated = channel.clone();
            updated.binding_status = WorkspaceBindingStatus::Verified;
            ws.upsert_channel(&group_did, updated, cx);
        });
        select_channel_and_load(group_did, convo_id, cx);
        stores.ui.update(cx, |ui, cx| {
            ui.push_toast(format!("Joined #{ch_name}"), ToastKind::Success, cx);
        });
        return;
    }

    let od1c_enabled = stores.workspaces.read(cx).od1c_enforcement_enabled;
    let use_od1c_linkless =
        od1c_enabled || channel.invite_link_id.is_none() || channel.invite_secret.is_none();
    let approval_required = channel.invite_mode.as_deref() == Some("approvalRequired")
        || is_role_gated_channel(&channel);

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_joining_channel(Some(convo_id.clone()), cx);
    });

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let task = if use_od1c_linkless {
        let input = JoinChannelOd1cInput {
            group_did: group_did.clone(),
            host_origin,
            host_did,
            channel_space_uri: channel.space_uri.clone(),
            channel_rkey: channel.rkey.clone(),
            conversation_id: convo_id.clone(),
            sequencer_did: channel.sequencer_did.clone(),
            approval_required,
        };
        runtime::spawn(cx, async move {
            engine.join_channel_with_delegation(input).await
        })
    } else {
        let input = JoinChannelInput {
            group_did: group_did.clone(),
            host_origin,
            host_did,
            channel_space_uri: channel.space_uri.clone(),
            channel_rkey: channel.rkey.clone(),
            conversation_id: convo_id.clone(),
            sequencer_did: channel.sequencer_did.clone(),
            invite_link_id: channel.invite_link_id.clone().unwrap_or_default(),
            invite_secret: channel.invite_secret.clone().unwrap_or_default(),
        };
        runtime::spawn(cx, async move { engine.join_channel(input).await })
    };

    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| ws.set_joining_channel(None, cx));
            match result {
                Ok(Ok(redeem)) => {
                    refresh_conversations(cx);
                    refresh_workspaces(cx);
                    select_channel_and_load(group_did, convo_id, cx);
                    let toast_msg = if matches!(
                        redeem.outcome,
                        catmos_desktop_core::catbird_mls::client::RedeemInviteLinkOutcomeDto::JoinRequested
                    ) {
                        format!("Join request sent for #{ch_name} (awaiting approval)")
                    } else {
                        format!("Joined #{ch_name}")
                    };
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(toast_msg, ToastKind::Success, cx);
                    });
                }
                Ok(Err(err)) => {
                    let msg = format_channel_error_for_display(&err);
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(
                            format!("Could not join #{ch_name}: {msg}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
                Err(join_err) => {
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(
                            format!("Join channel cancelled: {join_err}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
            }
        });
    })
    .detach();
}

/// Runs `GroupRosterReconciler` reconciliation on a workspace channel (admin/mod action banner).
pub fn reconcile_channel_drift(
    group_did: String,
    host_origin: String,
    host_did: String,
    channel_space_uri: String,
    channel_rkey: String,
    conversation_id: String,
    cx: &mut App,
) {
    let stores = AppStores::global(cx).clone();
    if DemoMode::is_active(cx) {
        stores.workspaces.update(cx, |ws, cx| {
            ws.clear_drift_report(&conversation_id, cx);
        });
        stores.ui.update(cx, |ui, cx| {
            ui.push_toast(
                "Channel reconciled — drifted members removed and invite link rotated.",
                ToastKind::Success,
                cx,
            );
        });
        return;
    }

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_reconciling(Some(conversation_id.clone()), cx);
    });

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let convo_for_task = conversation_id.clone();
    let task = runtime::spawn(cx, async move {
        engine
            .reconcile_workspace_channel(
                group_did,
                host_origin,
                host_did,
                channel_space_uri,
                channel_rkey,
                convo_for_task,
            )
            .await
    });

    cx.spawn(async move |cx| {
        let res = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| ws.set_reconciling(None, cx));
            match res {
                Ok(Ok(outcome)) => {
                    workspaces_entity.update(cx, |ws, cx| {
                        ws.clear_drift_report(&conversation_id, cx);
                    });
                    refresh_workspaces(cx);
                    let removed = outcome.removed_dids.len();
                    let roles = outcome.updated_roles.len();
                    let rotated = if outcome.rotated_invite_link_id.is_some() {
                        ", link rotated"
                    } else {
                        ""
                    };
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(
                            format!(
                                "Reconciled channel ({removed} removed, {roles} roles updated{rotated})."
                            ),
                            ToastKind::Success,
                            cx,
                        );
                    });
                }
                Ok(Err(err)) => {
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(
                            format!("Reconciliation failed: {err}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
                Err(join_err) => {
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(
                            format!("Reconciliation cancelled: {join_err}"),
                            ToastKind::Error,
                            cx,
                        );
                    });
                }
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{
        ChannelHistoryPolicy, ChannelPostPolicy, WorkspaceConfigDto, WorkspaceRoleUpdate,
    };

    fn sample_workspace(role: MemberRole) -> WorkspaceSummary {
        let space_uri =
            "at://did:plc:workspacegroup00000000001/com.atproto.space.space/blue.catbird.chat.channels/default"
                .to_string();
        let created_at = "2026-12-28T12:00:00Z".to_string();
        WorkspaceSummary {
            group_did: "did:plc:workspacegroup00000000001".to_string(),
            handle: "core.groups.catbird.blue".to_string(),
            display_name: "Core".to_string(),
            description: None,
            host_origin: "https://groups.catbird.blue".to_string(),
            host_did: "did:web:groups.catbird.blue".to_string(),
            member_count: 12,
            config: WorkspaceConfigDto {
                default_sequencer_did: "did:web:chat.catbird.blue".to_string(),
                archive_indexer_did: None,
                default_channel_space: space_uri.clone(),
                default_channel_id: Some("ch-general".to_string()),
                default_history_visibility: Some("fromJoin".to_string()),
                created_at: created_at.clone(),
            },
            categories: Vec::new(),
            channels: vec![ChannelRecordDto {
                rkey: "ch-general".to_string(),
                space_uri,
                channel_mode: "mls".to_string(),
                conversation_id: "ch-general".to_string(),
                sequencer_did: "did:web:chat.catbird.blue".to_string(),
                name: "general".to_string(),
                topic: None,
                category_rkey: None,
                order: 0,
                post_policy: ChannelPostPolicy::AllMembers,
                history_policy: ChannelHistoryPolicy::FromJoin,
                rolling_days: None,
                archived: false,
                invite_link_id: None,
                invite_secret: None,
                invite_mode: None,
                created_at,
                binding_status: WorkspaceBindingStatus::Verified,
            }],
            viewer_roles: vec!["admin".to_string()],
            viewer_mls_role: role,
        }
    }

    #[test]
    fn channel_drift_check_target_enforces_role_and_membership_gates() {
        let mut store = WorkspaceStore::new();
        store.workspaces = vec![sample_workspace(MemberRole::Admin)];

        let admin_joined = channel_drift_check_target(&store, "ch-general", true)
            .expect("admin on joined workspace channel triggers drift check");
        assert_eq!(admin_joined.group_did, "did:plc:workspacegroup00000000001");
        assert_eq!(admin_joined.conversation_id, "ch-general");
        assert_eq!(admin_joined.host_origin, "https://groups.catbird.blue");
        assert_eq!(admin_joined.host_did, "did:web:groups.catbird.blue");

        assert!(
            channel_drift_check_target(&store, "ch-general", false).is_none(),
            "unjoined channel must not trigger drift check"
        );
        assert!(
            channel_drift_check_target(&store, "dm-convo-1", true).is_none(),
            "DM conversation must not trigger drift check"
        );

        store.workspaces[0].viewer_mls_role = MemberRole::Moderator;
        assert!(
            channel_drift_check_target(&store, "ch-general", true).is_some(),
            "moderator on joined workspace channel triggers drift check"
        );

        store.workspaces[0].viewer_mls_role = MemberRole::Member;
        assert!(
            channel_drift_check_target(&store, "ch-general", true).is_none(),
            "regular member must not trigger drift check"
        );
    }

    #[test]
    fn drift_report_actionable_predicate_detects_removals_roles_and_rotation() {
        let clean = WorkspaceDriftReport {
            group_did: "did:plc:g".to_string(),
            conversation_id: "c1".to_string(),
            channel_space_uri: "at://did:plc:g/s".to_string(),
            channel_rkey: "c1".to_string(),
            binding_status: WorkspaceBindingStatus::Verified,
            members_to_remove: Vec::new(),
            role_updates: Vec::new(),
            invite_link_rotation_needed: false,
            affected_unjoined_channels: Vec::new(),
        };
        assert!(!drift_report_has_actionable_drift(&clean));

        let mut with_remove = clean.clone();
        with_remove
            .members_to_remove
            .push("did:plc:ejected".to_string());
        assert!(drift_report_has_actionable_drift(&with_remove));

        let mut with_role = clean.clone();
        with_role.role_updates.push(WorkspaceRoleUpdate {
            user_did: "did:plc:bob".to_string(),
            current_mls_role: MemberRole::Member,
            desired_mls_role: MemberRole::Moderator,
        });
        assert!(drift_report_has_actionable_drift(&with_role));

        let mut with_rotate = clean;
        with_rotate.invite_link_rotation_needed = true;
        assert!(drift_report_has_actionable_drift(&with_rotate));
    }

    #[test]
    fn channel_notification_mode_defaults_to_mentions_over_50_members_and_respects_override() {
        let mut store = WorkspaceStore::new();
        let mut small_ws = sample_workspace(MemberRole::Member);
        small_ws.member_count = 50;
        store.workspaces = vec![small_ws];

        // 50 members => default All
        assert_eq!(
            store.effective_notification_mode("ch-general", 50),
            ChannelNotificationMode::All
        );
        // >50 members hint => default Mentions
        assert_eq!(
            store.effective_notification_mode("ch-general", 51),
            ChannelNotificationMode::Mentions
        );
        // Workspace >50 members => default Mentions even with smaller local member hint
        store.workspaces[0].member_count = 120;
        assert_eq!(
            store.effective_notification_mode("ch-general", 2),
            ChannelNotificationMode::Mentions
        );
        // Explicit per-channel override takes precedence over size default
        store
            .channel_notification_modes
            .insert("ch-general".to_string(), ChannelNotificationMode::Muted);
        assert_eq!(
            store.effective_notification_mode("ch-general", 120),
            ChannelNotificationMode::Muted
        );
    }

    #[test]
    fn d1_verification_summary_formats_pending_verified_and_warning_states() {
        let pending = ChannelVerificationProgress {
            conversation_id: "ch-1".to_string(),
            total_leaves: 10,
            verified_leaves: 3,
            pending_leaves: 7,
            failed_leaves: 0,
            fully_verified: false,
            quarantined_leaf_identities: Vec::new(),
        };
        let (tone, short, detail) = format_d1_verification_summary(&pending, 0);
        assert_eq!(tone, D1BadgeTone::Pending);
        assert_eq!(short, "Verifying 3/10");
        assert!(detail.contains("7 device keys verifying in background"));

        let verified = ChannelVerificationProgress {
            conversation_id: "ch-1".to_string(),
            total_leaves: 10,
            verified_leaves: 10,
            pending_leaves: 0,
            failed_leaves: 0,
            fully_verified: true,
            quarantined_leaf_identities: Vec::new(),
        };
        let (tone, short, detail) = format_d1_verification_summary(&verified, 0);
        assert_eq!(tone, D1BadgeTone::Verified);
        assert_eq!(short, "Keys verified");
        assert!(detail.contains("10/10 device keys verified"));

        let failed = ChannelVerificationProgress {
            conversation_id: "ch-1".to_string(),
            total_leaves: 10,
            verified_leaves: 8,
            pending_leaves: 1,
            failed_leaves: 1,
            fully_verified: false,
            quarantined_leaf_identities: vec!["did:plc:rogue#dev1".to_string()],
        };
        let (tone, short, detail) = format_d1_verification_summary(&failed, 2);
        assert_eq!(tone, D1BadgeTone::Warning);
        assert_eq!(short, "Verify alert (1)");
        assert!(detail.contains("1 failed"));
        assert!(detail.contains("2 quarantined"));
    }

    #[test]
    fn wave3_and_wave4_formatters_cover_history_visibility_scrollback_sources_and_policy_b_outage()
    {
        assert_eq!(
            format_history_visibility_label(ChannelHistoryVisibilityDto::Shared),
            "Shared (unlimited)"
        );
        assert_eq!(
            format_history_visibility_label(ChannelHistoryVisibilityDto::RollingDays {
                rolling_days: 30
            }),
            "Rolling (30d)"
        );
        assert_eq!(
            format_history_visibility_label(ChannelHistoryVisibilityDto::FromJoin),
            "From join"
        );

        let (lbl_idx, _) =
            format_scrollback_source_summary(ChannelScrollbackSource::ArchiveIndexer);
        assert_eq!(lbl_idx, "Archive Indexer (1-req)");
        let (lbl_fb, _) =
            format_scrollback_source_summary(ChannelScrollbackSource::IndexerWithShardFallback);
        assert_eq!(lbl_fb, "Indexer + Shard Fallback");
        let (lbl_sh, _) =
            format_scrollback_source_summary(ChannelScrollbackSource::PerEraOwnerShards);
        assert_eq!(lbl_sh, "Per-Era Owner Shards");

        let page = ChannelScrollbackPage {
            conversation_id: "ch-1".to_string(),
            generation: 1,
            messages: Vec::new(),
            source: ChannelScrollbackSource::IndexerWithShardFallback,
            next_before_seq: Some(42),
            next_after_seq: None,
            has_more: true,
            rejected_item_count: 1,
            fallback_reason: Some("indexer 503".to_string()),
            recovered_era_links: 2,
            witness_recovered_count: 1,
        };
        let status = ChannelScrollbackStatus::from_page(&page);
        assert_eq!(
            status.source,
            ChannelScrollbackSource::IndexerWithShardFallback
        );
        assert_eq!(status.rejected_item_count, 1);
        assert_eq!(status.fallback_reason.as_deref(), Some("indexer 503"));
        assert_eq!(status.next_before_seq, Some(42));

        // 429 Retry-After (active == false) MUST NEVER surface a stale-allow banner.
        let rate_limited = ChannelAuthOutageState {
            active: false,
            group_did: Some("did:plc:grp1".to_string()),
            channel_space_uri: None,
            stale_grace_expires_at: None,
            retry_after_seconds: Some(30),
            message: Some("too many requests".to_string()),
        };
        assert!(format_channel_auth_outage_banner(&rate_limited, 1_000_000).is_none());

        // Active stale-allow grace displays remaining minutes clearly.
        let active_outage = ChannelAuthOutageState {
            active: true,
            group_did: Some("did:plc:grp1".to_string()),
            channel_space_uri: Some(
                "at:space/did:plc:grp1/blue.catbird.chat.channels/default".to_string(),
            ),
            stale_grace_expires_at: Some(1_000_000 + 480_000),
            retry_after_seconds: None,
            message: None,
        };
        let (headline, detail) =
            format_channel_auth_outage_banner(&active_outage, 1_000_000).expect("active banner");
        assert!(headline.contains("8m"));
        assert!(detail.contains("grace window"));

        // Expired grace window switches headline cleanly.
        let (expired_headline, _) =
            format_channel_auth_outage_banner(&active_outage, 2_000_000).expect("expired banner");
        assert!(expired_headline.contains("grace window expiring"));
    }
}
