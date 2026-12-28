//! Atmosphere Group Workspaces & encrypted `#channels` reactive GPUI store (`WorkspaceStore`).
//!
//! Manages the Column 1 Workspace Rail selection (`DirectMessages` vs `Workspace(group_did)`),
//! discovered chat-enabled workspaces, joined Atmosphere Groups without channels yet, collapsible
//! category state, two-way channel binding status & `GroupRosterReconciler` drift reports, local
//! Bluesky block cache for channel message collapsing, and `Alt+Up`/`Alt+Down` channel walking.

use std::collections::{HashMap, HashSet};

use catmos_desktop_core::{
    CategoryRecordDto, ChannelRecordDto, Conversation, DEFAULT_WORKSPACE_HOST_ORIGIN,
    JoinChannelInput, JoinedGroupWithoutChannels, WorkspaceBindingStatus,
    WorkspaceDiscoverySnapshot, WorkspaceDriftReport, WorkspaceHostIssue, WorkspaceSummary,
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
    /// When signed in with `Session.member != nil` (`"Acting as @group via @member"`),
    /// stores `(group_did, approving_member_did)`.
    pub active_group_session: Option<(String, String)>,
    pub loading: bool,
    pub error: Option<String>,
    /// Reconciling conversation ID currently in flight.
    pub reconciling_conversation_id: Option<String>,
    /// Channel conversation ID currently joining.
    pub joining_channel_id: Option<String>,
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
            active_group_session: None,
            loading: false,
            error: None,
            reconciling_conversation_id: None,
            joining_channel_id: None,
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
        }
        self.active_group_session = group_session;
        cx.notify();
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
        self.active_group_session = None;
        self.loading = false;
        self.error = None;
        self.reconciling_conversation_id = None;
        self.joining_channel_id = None;
        cx.notify();
    }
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
    let Some(did) = stores.auth.read(cx).current_did().map(ToOwned::to_owned) else {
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
    let task = runtime::spawn(cx, async move { engine.discover_workspaces().await });

    cx.spawn(async move |cx| match task.await {
        Ok(Ok(snapshot)) => {
            cx.update(|cx| {
                workspaces_entity.update(cx, |store, cx| store.apply_discovery(snapshot, cx));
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

/// Loads the user's locally cached Bluesky block list into `WorkspaceStore` (zero pairwise network calls).
pub fn refresh_local_blocked_dids(cx: &mut App) {
    if DemoMode::is_active(cx) {
        return;
    }
    let stores = AppStores::global(cx).clone();
    let Some(did) = stores.auth.read(cx).current_did().map(ToOwned::to_owned) else {
        return;
    };
    if !stores.engine.mls_manager().is_opted_in(&did) {
        return;
    }
    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let task = runtime::spawn(cx, async move { engine.list_local_blocked_dids().await });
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

/// Switches to `(group_did, conversation_id)` and loads its decrypted timeline if needed.
pub fn select_channel_and_load(group_did: String, conversation_id: String, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    stores.workspaces.update(cx, |ws, cx| {
        ws.select_workspace(group_did, cx);
        ws.clear_channel_mentions(&conversation_id, cx);
    });
    stores.conversations.update(cx, |convos, cx| {
        convos.select(Some(conversation_id.clone()), cx);
    });
    if !DemoMode::is_active(cx)
        && stores
            .messages
            .read(cx)
            .messages_for(&conversation_id)
            .is_empty()
    {
        load_conversation_messages(conversation_id, cx);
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
    if !DemoMode::is_active(cx) && stores.messages.read(cx).messages_for(&target_id).is_empty() {
        load_conversation_messages(target_id, cx);
    }
}

/// Joins an unjoined workspace `#channel` via its Space `{ inviteLinkId, inviteSecret }` record.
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

    let (Some(invite_link_id), Some(invite_secret)) = (
        channel.invite_link_id.clone(),
        channel.invite_secret.clone(),
    ) else {
        stores.ui.update(cx, |ui, cx| {
            ui.push_toast(
                format!("#{ch_name} does not advertise an invite link yet."),
                ToastKind::Warning,
                cx,
            );
        });
        return;
    };

    stores.workspaces.update(cx, |ws, cx| {
        ws.set_joining_channel(Some(convo_id.clone()), cx);
    });

    let input = JoinChannelInput {
        group_did: group_did.clone(),
        host_origin,
        host_did,
        channel_space_uri: channel.space_uri.clone(),
        channel_rkey: channel.rkey.clone(),
        conversation_id: convo_id.clone(),
        sequencer_did: channel.sequencer_did.clone(),
        invite_link_id,
        invite_secret,
    };

    let engine = stores.engine.clone();
    let workspaces_entity = stores.workspaces.clone();
    let ui_entity = stores.ui.clone();
    let task = runtime::spawn(cx, async move { engine.join_channel(input).await });

    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            workspaces_entity.update(cx, |ws, cx| ws.set_joining_channel(None, cx));
            match result {
                Ok(Ok(_)) => {
                    refresh_conversations(cx);
                    refresh_workspaces(cx);
                    select_channel_and_load(group_did, convo_id, cx);
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(format!("Joined #{ch_name}"), ToastKind::Success, cx);
                    });
                }
                Ok(Err(err)) => {
                    ui_entity.update(cx, |ui, cx| {
                        ui.push_toast(
                            format!("Could not join #{ch_name}: {err}"),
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
