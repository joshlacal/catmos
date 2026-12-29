//! Conversation Inspector drawer (`ConversationInspectorView`) and verified-role [`MemberList`].
//!
//! Displays conversation identity, admin-gated group metadata editing (`update_group_metadata`),
//! mute & pin switches, Copy Group ID, quarantine diagnostics + admin `reset_group` +
//! `republish_group_metadata`, real member roles from `DesktopEngine::get_group_members`,
//! admin-gated add members picker, promote/demote admin with last-admin guard, remove member,
//! block user (`create_block`), report spam (`report_spam`), and leave conversation confirmation.

use std::collections::{HashMap, HashSet};

use catmos_desktop_core::{
    ChannelHistoryVisibilityDto, ChannelNotificationMode, ChannelPostPolicy,
    ChannelScrollbackSource, Conversation, GroupMember, MemberRole, PaginatedRosterPage,
    QuarantineStateView, SearchResult, WorkspaceBinding, WorkspaceBindingStatus,
    is_snapshot_changed_error,
};
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task,
    Window, WindowControlArea, div, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::runtime;
use crate::state::AppStores;
use crate::state::conversations::refresh_conversations;
use crate::state::messages::load_conversation_messages;
use crate::state::profiles::fetch_profiles_if_missing;
use crate::state::ui::{ToastKind, WORKSPACE_RAIL_WIDTH};
use crate::state::workspaces::{
    D1BadgeTone, flush_channel_archive_and_keyring, format_channel_auth_outage_banner,
    format_d1_verification_summary, format_history_visibility_label,
    format_scrollback_source_summary, is_byo_workspace_host, load_channel_scrollback_page,
    reconcile_channel_drift, refresh_channel_archive_and_auth_state,
    refresh_channel_notification_mode, refresh_channel_verification_progress,
    register_channel_workspace_binding, restore_channel_keyring, set_od1c_enforcement,
    strip_channel_invite_secret_action, update_channel_history_visibility,
    update_channel_notification_mode, workspace_host_label,
};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{ChatImageCache, render_avatar_badge as chat_avatar};
use crate::views::panels::{
    ConditionalStyleExt, is_same_account_did, mono_font_family, normalize_did, render_avatar_badge,
    render_icon_close_button, short_did, truncate_middle, with_alpha,
};

/// Last-admin protection feedback surfaced when trying to demote the sole active admin.
pub const LAST_ADMIN_GUARD_MESSAGE: &str =
    "Cannot demote the last admin in this group. Promote another member to admin first.";

/// Non-admin permission feedback surfaced when a non-admin attempts an admin-only operation.
pub const ADMIN_REQUIRED_MESSAGE: &str = "Only group admins can perform this action.";

/// Pure helper & role-policy logic for the group [`MemberList`].
pub struct MemberList;

impl MemberList {
    /// Returns `true` when `role` represents a verified admin role.
    pub fn is_admin_role(role: &str) -> bool {
        role.trim().eq_ignore_ascii_case("admin")
    }

    /// Returns `true` when `role` represents a verified moderator role.
    pub fn is_moderator_role(role: &str) -> bool {
        matches!(
            role.trim().to_ascii_lowercase().as_str(),
            "moderator" | "mod"
        )
    }

    /// Folds multi-device DID entries (e.g., `did:plc:abc#dev1`) into one row per account DID,
    /// retaining the highest verified privilege (`"admin" > "moderator" > "member"`).
    pub fn fold_members_by_account(members: Vec<GroupMember>) -> Vec<GroupMember> {
        let mut by_did: HashMap<String, GroupMember> = HashMap::new();
        let mut order: Vec<String> = Vec::new();

        for mut member in members {
            let key = normalize_did(&member.did);
            if key.is_empty() {
                continue;
            }
            member.did = key.clone();
            if let Some(existing) = by_did.get_mut(&key) {
                if Self::is_admin_role(&member.role) {
                    existing.role = "admin".to_string();
                } else if Self::is_moderator_role(&member.role)
                    && !Self::is_admin_role(&existing.role)
                {
                    existing.role = "moderator".to_string();
                }
                if existing.handle.trim().is_empty() && !member.handle.trim().is_empty() {
                    existing.handle = member.handle;
                }
                if existing.display_name.is_none() && member.display_name.is_some() {
                    existing.display_name = member.display_name;
                }
            } else {
                order.push(key.clone());
                by_did.insert(key, member);
            }
        }

        let role_rank = |role: &str| -> u8 {
            if Self::is_admin_role(role) {
                2
            } else if Self::is_moderator_role(role) {
                1
            } else {
                0
            }
        };

        let mut folded: Vec<GroupMember> = order
            .into_iter()
            .filter_map(|k| by_did.remove(&k))
            .collect();
        folded.sort_by(|a, b| {
            role_rank(&b.role)
                .cmp(&role_rank(&a.role))
                .then_with(|| a.did.cmp(&b.did))
        });
        folded
    }

    /// Counts verified admins currently in `members`.
    pub fn active_admin_count(members: &[GroupMember]) -> usize {
        members
            .iter()
            .filter(|m| Self::is_admin_role(&m.role))
            .count()
    }

    /// Returns `true` if `caller_did` appears in `members` with a verified admin role.
    pub fn is_user_admin(members: &[GroupMember], caller_did: Option<&str>) -> bool {
        let Some(caller) = caller_did else {
            return false;
        };
        members
            .iter()
            .any(|m| is_same_account_did(&m.did, caller) && Self::is_admin_role(&m.role))
    }

    /// Returns `true` if `caller_did` appears in `members` with a verified moderator role.
    pub fn is_user_moderator(members: &[GroupMember], caller_did: Option<&str>) -> bool {
        let Some(caller) = caller_did else {
            return false;
        };
        members
            .iter()
            .any(|m| is_same_account_did(&m.did, caller) && Self::is_moderator_role(&m.role))
    }

    /// Validates whether `caller_did` may promote `target_did` to admin.
    pub fn can_promote(
        members: &[GroupMember],
        caller_did: Option<&str>,
        target_did: &str,
    ) -> Result<(), &'static str> {
        if !Self::is_user_admin(members, caller_did) {
            return Err(ADMIN_REQUIRED_MESSAGE);
        }
        let Some(target) = members
            .iter()
            .find(|m| is_same_account_did(&m.did, target_did))
        else {
            return Err("Member is not in this group.");
        };
        if Self::is_admin_role(&target.role) {
            return Err("Member is already an admin.");
        }
        Ok(())
    }

    /// Validates whether `caller_did` may demote `target_did` to regular member, enforcing the
    /// last-admin guard (including self-demote when the caller is the sole admin).
    pub fn can_demote(
        members: &[GroupMember],
        caller_did: Option<&str>,
        target_did: &str,
    ) -> Result<(), &'static str> {
        if !Self::is_user_admin(members, caller_did) {
            return Err(ADMIN_REQUIRED_MESSAGE);
        }
        let Some(target) = members
            .iter()
            .find(|m| is_same_account_did(&m.did, target_did))
        else {
            return Err("Member is not in this group.");
        };
        if !Self::is_admin_role(&target.role) {
            return Err("Member is already a regular member.");
        }
        if Self::active_admin_count(members) <= 1 {
            return Err(LAST_ADMIN_GUARD_MESSAGE);
        }
        Ok(())
    }

    /// Validates whether `caller_did` may remove `target_did` from the group.
    pub fn can_remove(
        members: &[GroupMember],
        caller_did: Option<&str>,
        target_did: &str,
    ) -> Result<(), &'static str> {
        if !Self::is_user_admin(members, caller_did) {
            return Err(ADMIN_REQUIRED_MESSAGE);
        }
        if caller_did.is_some_and(|caller| is_same_account_did(caller, target_did)) {
            return Err("Use Leave group to remove yourself from the group.");
        }
        if !members
            .iter()
            .any(|m| is_same_account_did(&m.did, target_did))
        {
            return Err("Member is not in this group.");
        }
        Ok(())
    }
}

fn quarantine_reason_copy(reason_tag: &str) -> &'static str {
    match reason_tag {
        "fork_detected" => {
            "A group encryption fork was detected. An admin can reset the session to restore messaging."
        }
        "needs_rejoin" => {
            "This device fell out of sync with the group epoch. Sync history or have an admin reset the session."
        }
        "epoch_divergence" => {
            "Devices disagreed on the latest encrypted epoch. Resetting creates a clean epoch for current members."
        }
        _ => "Messaging is temporarily paused while group encryption recovers.",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InspectorConfirm {
    Promote {
        did: String,
        name: String,
    },
    Demote {
        did: String,
        name: String,
    },
    Remove {
        did: String,
        name: String,
    },
    Block {
        did: String,
        name: String,
        affected_conversations: usize,
    },
    Leave {
        is_group: bool,
    },
    ResetGroup {
        title: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReportTarget {
    did: String,
    name: String,
}

/// Maximum automatic restarts when `getConversationRoster` returns HTTP `409 SnapshotChanged`.
pub const MAX_INSPECTOR_ROSTER_SNAPSHOT_RESTARTS: u32 = 5;

/// Default page size requested from `blue.catbird.chat.getConversationRoster` (`Spec §6.4 #1`).
pub const INSPECTOR_ROSTER_PAGE_SIZE: u32 = 50;

/// Error raised when a paginated roster page cannot be merged into the current snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaginatedRosterError {
    /// Server snapshot `rosterVersion` changed mid-pagination; caller must restart from page 1.
    SnapshotChanged,
}

/// Snapshot-committed cursor pagination state for the channel Member Drawer (`Spec §6.4 #1`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaginatedRosterState {
    pub is_paginated: bool,
    pub roster_version: Option<i64>,
    pub total_member_count: Option<u32>,
    pub total_leaf_count: Option<u32>,
    pub next_cursor: Option<String>,
    pub loading_more: bool,
    pub snapshot_restarts: u32,
    pub snapshot_restarted_notice: bool,
    pub leaf_counts_by_did: HashMap<String, u32>,
    pub dormant_leaf_counts_by_did: HashMap<String, u32>,
    pub total_dormant_leaves: u32,
}

impl PaginatedRosterState {
    pub fn reset(&mut self) {
        self.is_paginated = false;
        self.roster_version = None;
        self.total_member_count = None;
        self.total_leaf_count = None;
        self.next_cursor = None;
        self.loading_more = false;
        self.snapshot_restarts = 0;
        self.snapshot_restarted_notice = false;
        self.leaf_counts_by_did.clear();
        self.dormant_leaf_counts_by_did.clear();
        self.total_dormant_leaves = 0;
    }

    pub fn has_more(&self) -> bool {
        self.next_cursor.is_some()
    }

    pub fn dormant_count_for(&self, did: &str) -> u32 {
        let key = normalize_did(did);
        self.dormant_leaf_counts_by_did
            .get(&key)
            .copied()
            .unwrap_or(0)
    }

    pub fn leaf_count_for(&self, did: &str) -> Option<u32> {
        let key = normalize_did(did);
        self.leaf_counts_by_did.get(&key).copied()
    }

    /// Record a `409 SnapshotChanged` restart and clear stale snapshot cursor/version state.
    pub fn record_snapshot_restart(&mut self) {
        self.snapshot_restarts = self.snapshot_restarts.saturating_add(1);
        self.snapshot_restarted_notice = true;
        self.roster_version = None;
        self.next_cursor = None;
        self.loading_more = false;
        self.leaf_counts_by_did.clear();
        self.dormant_leaf_counts_by_did.clear();
        self.total_dormant_leaves = 0;
    }

    /// Merge one [`PaginatedRosterPage`] into `members`, preserving snapshot consistency (`rosterVersion`)
    /// and extracting per-DID device & 60-day dormant-leaf badges (`Spec §6.4 #1–#2`).
    pub fn apply_page(
        &mut self,
        page: PaginatedRosterPage,
        append: bool,
        members: &mut Vec<GroupMember>,
    ) -> Result<(), PaginatedRosterError> {
        if append {
            if let Some(prev_version) = self.roster_version
                && page.roster_version != prev_version
            {
                return Err(PaginatedRosterError::SnapshotChanged);
            }
        } else {
            members.clear();
            self.leaf_counts_by_did.clear();
            self.dormant_leaf_counts_by_did.clear();
            self.total_dormant_leaves = 0;
            self.roster_version = Some(page.roster_version);
        }

        let mut incoming: Vec<GroupMember> = if append {
            std::mem::take(members)
        } else {
            Vec::with_capacity(page.participants.len())
        };

        for p in &page.participants {
            let key = normalize_did(&p.user_did);
            if !key.is_empty() && p.leaf_count > 0 {
                let entry = self.leaf_counts_by_did.entry(key).or_insert(0);
                *entry = (*entry).max(p.leaf_count);
            }
            incoming.push(GroupMember {
                did: p.user_did.clone(),
                handle: String::new(),
                display_name: None,
                role: p.role.clone(),
            });
        }

        let mut seen_dormant_leaves: HashSet<(String, String)> = HashSet::new();
        for leaf in &page.leaves {
            let key = normalize_did(&leaf.user_did);
            if key.is_empty() {
                continue;
            }
            if (leaf.is_dormant || leaf.device_status.eq_ignore_ascii_case("dormant"))
                && seen_dormant_leaves.insert((key.clone(), leaf.device_id.clone()))
            {
                *self.dormant_leaf_counts_by_did.entry(key).or_insert(0) += 1;
                self.total_dormant_leaves = self.total_dormant_leaves.saturating_add(1);
            }
        }

        *members = MemberList::fold_members_by_account(incoming);
        self.is_paginated = true;
        self.roster_version = Some(page.roster_version);
        self.total_member_count = Some(page.member_count.max(members.len() as u32));
        self.total_leaf_count = Some(page.leaf_count.max(page.leaves.len() as u32));
        self.next_cursor = page.next_cursor.filter(|c| !c.trim().is_empty());
        self.loading_more = false;
        Ok(())
    }
}

/// Right-hand Conversation Inspector panel for DM and Group conversations.
pub struct ConversationInspectorView {
    auto_load: bool,
    active_conversation_id: Option<String>,
    members: Vec<GroupMember>,
    members_loading: bool,
    members_error: Option<String>,
    roster_pagination: PaginatedRosterState,
    load_members_seq: u64,
    processing_did: Option<String>,
    action_error: Option<String>,
    status_notice: Option<String>,

    // Admin-gated group metadata edit state
    editing_metadata: bool,
    edit_name_input: Entity<InputState>,
    edit_description_input: Entity<InputState>,
    saving_metadata: bool,
    metadata_error: Option<String>,

    // Admin-gated add members picker state
    add_members_open: bool,
    add_search_input: Entity<InputState>,
    add_search_results: Vec<SearchResult>,
    add_search_opt_in: HashMap<String, bool>,
    add_selected: Vec<SearchResult>,
    add_searching: bool,
    add_submitting: bool,
    add_error: Option<String>,
    add_search_seq: u64,
    _add_debounce_task: Option<Task<()>>,

    // Confirmation & report spam inline overlays
    pending_confirm: Option<InspectorConfirm>,
    confirm_busy: bool,
    report_target: Option<ReportTarget>,
    report_reason_input: Entity<InputState>,
    report_busy: bool,
    report_error: Option<String>,

    // Security details disclosure & quick UI states
    security_expanded: bool,
    copied_group_id: bool,
    expanded_member_did: Option<String>,

    _subscriptions: Vec<Subscription>,
}

impl ConversationInspectorView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_auto_load(window, cx, true)
    }

    pub fn new_with_auto_load(
        window: &mut Window,
        cx: &mut Context<Self>,
        auto_load: bool,
    ) -> Self {
        let edit_name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Group name"));
        let edit_description_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Description (optional)"));
        let add_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search Bluesky handle or name…"));
        let report_reason_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Reason (optional)"));

        let stores = AppStores::global(cx).clone();
        let initial_convo_id = stores.conversations.read(cx).selected_id.clone();

        let convo_sub = cx.observe(&stores.conversations, |this, convos, cx| {
            let next_id = convos.read(cx).selected_id.clone();
            if this.active_conversation_id != next_id {
                this.on_conversation_changed(next_id, cx);
            }
            cx.notify();
        });
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let profiles_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());
        let quarantine_sub = cx.observe(&stores.quarantine, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let ui_sub = cx.observe(&stores.ui, |_, _, cx| cx.notify());
        let workspaces_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());

        let add_input_sub = cx.subscribe_in(
            &add_search_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_add_member_search(cx);
                }
            },
        );
        let name_input_sub = cx.subscribe_in(
            &edit_name_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    if this.metadata_error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.save_metadata(cx);
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );
        let report_input_sub = cx.subscribe_in(
            &report_reason_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_report_spam(cx);
                }
            },
        );

        let mut view = Self {
            auto_load,
            active_conversation_id: initial_convo_id.clone(),
            members: Vec::new(),
            members_loading: false,
            members_error: None,
            roster_pagination: PaginatedRosterState::default(),
            load_members_seq: 0,
            processing_did: None,
            action_error: None,
            status_notice: None,
            editing_metadata: false,
            edit_name_input,
            edit_description_input,
            saving_metadata: false,
            metadata_error: None,
            add_members_open: false,
            add_search_input,
            add_search_results: Vec::new(),
            add_search_opt_in: HashMap::new(),
            add_selected: Vec::new(),
            add_searching: false,
            add_submitting: false,
            add_error: None,
            add_search_seq: 0,
            _add_debounce_task: None,
            pending_confirm: None,
            confirm_busy: false,
            report_target: None,
            report_reason_input,
            report_busy: false,
            report_error: None,
            security_expanded: true,
            copied_group_id: false,
            expanded_member_did: None,
            _subscriptions: vec![
                convo_sub,
                auth_sub,
                profiles_sub,
                quarantine_sub,
                prefs_sub,
                ui_sub,
                workspaces_sub,
                add_input_sub,
                name_input_sub,
                report_input_sub,
            ],
        };

        if auto_load && let Some(cid) = initial_convo_id {
            view.on_conversation_changed(Some(cid), cx);
        }
        view
    }

    fn on_conversation_changed(&mut self, next_id: Option<String>, cx: &mut Context<Self>) {
        self.active_conversation_id = next_id.clone();
        self.editing_metadata = false;
        self.metadata_error = None;
        self.action_error = None;
        self.status_notice = None;
        self.add_members_open = false;
        self.add_selected.clear();
        self.add_search_results.clear();
        self.add_error = None;
        self._add_debounce_task = None;
        self.pending_confirm = None;
        self.report_target = None;
        self.report_error = None;
        self.copied_group_id = false;
        self.expanded_member_did = None;

        let Some(cid) = next_id else {
            self.load_members_seq = self.load_members_seq.wrapping_add(1);
            self.members.clear();
            self.members_loading = false;
            self.members_error = None;
            self.roster_pagination.reset();
            return;
        };

        let convo = AppStores::global(cx)
            .conversations
            .read(cx)
            .items
            .iter()
            .find(|c| c.id == cid)
            .cloned();
        if let Some(convo) = convo {
            let allow_fetch = self.auto_load && !crate::demo::DemoMode::is_active(cx);
            let is_channel = AppStores::global(cx)
                .workspaces
                .read(cx)
                .is_channel_conversation(&convo);
            if allow_fetch && !convo.members.is_empty() {
                fetch_profiles_if_missing(convo.members.clone(), cx);
            }
            if allow_fetch
                && let Some(q) = AppStores::global(cx).quarantine.read(cx).get(&cid).cloned()
                && !q.suspected_dids.is_empty()
            {
                fetch_profiles_if_missing(q.suspected_dids, cx);
            }
            if allow_fetch && is_channel {
                refresh_channel_verification_progress(cid.clone(), true, cx);
                refresh_channel_notification_mode(cid.clone(), cx);
                refresh_channel_archive_and_auth_state(cid.clone(), cx);
            }
            if convo.is_group {
                if allow_fetch {
                    self.reload_members(cid, cx);
                } else {
                    self.load_members_seq = self.load_members_seq.wrapping_add(1);
                    self.members_loading = false;
                    self.members_error = None;
                    self.roster_pagination.reset();
                    if crate::demo::DemoMode::is_active(cx) && self.members.is_empty() {
                        self.members = MemberList::fold_members_by_account(
                            crate::demo::DemoConfig::sample_group_members(),
                        );
                    }
                }
            } else {
                self.load_members_seq = self.load_members_seq.wrapping_add(1);
                self.members.clear();
                self.members_loading = false;
                self.members_error = None;
                self.roster_pagination.reset();
            }
        }
    }

    /// Fetches verified member roles — using cursor-paginated `getConversationRoster` with
    /// automatic `409 SnapshotChanged` restarts on workspace `#channels`, or `get_group_members`
    /// on standard private MLS groups.
    pub fn reload_members(&mut self, conversation_id: String, cx: &mut Context<Self>) {
        let is_channel = self
            .current_conversation(cx)
            .filter(|c| c.id == conversation_id)
            .is_some_and(|c| {
                AppStores::global(cx)
                    .workspaces
                    .read(cx)
                    .is_channel_conversation(&c)
            });

        self.roster_pagination.reset();
        if is_channel {
            self.load_channel_roster_page(conversation_id, None, None, 0, cx);
            return;
        }

        self.load_members_seq = self.load_members_seq.wrapping_add(1);
        let seq = self.load_members_seq;
        self.members_loading = true;
        self.members_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let cid_for_task = conversation_id.clone();
        let task = runtime::spawn(
            cx,
            async move { engine.get_group_members(cid_for_task).await },
        );

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.load_members_seq != seq
                    || view.active_conversation_id.as_deref() != Some(conversation_id.as_str())
                {
                    return;
                }
                view.members_loading = false;
                match outcome {
                    Ok(Ok(raw)) => {
                        let folded = MemberList::fold_members_by_account(raw);
                        let dids: Vec<String> = folded.iter().map(|m| m.did.clone()).collect();
                        view.members = folded;
                        view.members_error = None;
                        if !dids.is_empty() {
                            fetch_profiles_if_missing(dids, cx);
                        }
                    }
                    Ok(Err(err)) => {
                        view.members_error = Some(err);
                    }
                    Err(join_err) => {
                        view.members_error = Some(format!("Failed to load members: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Loads one snapshot-committed page from `blue.catbird.chat.getConversationRoster`,
    /// automatically restarting from page 1 on HTTP `409 SnapshotChanged` (`Spec §6.4 #1`).
    fn load_channel_roster_page(
        &mut self,
        conversation_id: String,
        cursor: Option<String>,
        roster_version: Option<i64>,
        restart_attempt: u32,
        cx: &mut Context<Self>,
    ) {
        let append = cursor.is_some();
        self.load_members_seq = self.load_members_seq.wrapping_add(1);
        let seq = self.load_members_seq;
        if append {
            self.roster_pagination.loading_more = true;
        } else {
            self.members_loading = true;
        }
        self.members_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let cid_for_task = conversation_id.clone();
        let cursor_for_task = cursor.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .get_conversation_roster_page(
                    cid_for_task,
                    cursor_for_task,
                    Some(INSPECTOR_ROSTER_PAGE_SIZE),
                    roster_version,
                )
                .await
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.load_members_seq != seq
                    || view.active_conversation_id.as_deref() != Some(conversation_id.as_str())
                {
                    return;
                }
                view.members_loading = false;
                view.roster_pagination.loading_more = false;
                match outcome {
                    Ok(Ok(page)) => {
                        let new_dids: Vec<String> = page
                            .participants
                            .iter()
                            .map(|p| normalize_did(&p.user_did))
                            .filter(|d| !d.is_empty())
                            .collect();
                        match view
                            .roster_pagination
                            .apply_page(page, append, &mut view.members)
                        {
                            Ok(()) => {
                                view.members_error = None;
                                if !new_dids.is_empty() {
                                    fetch_profiles_if_missing(new_dids, cx);
                                }
                            }
                            Err(PaginatedRosterError::SnapshotChanged) => {
                                if restart_attempt < MAX_INSPECTOR_ROSTER_SNAPSHOT_RESTARTS {
                                    view.roster_pagination.record_snapshot_restart();
                                    view.status_notice = Some(
                                        "Channel roster updated — refreshed from page 1."
                                            .to_string(),
                                    );
                                    view.load_channel_roster_page(
                                        conversation_id,
                                        None,
                                        None,
                                        restart_attempt + 1,
                                        cx,
                                    );
                                    return;
                                }
                                view.members_error = Some(
                                    "Channel roster changed repeatedly while loading. Try again."
                                        .to_string(),
                                );
                            }
                        }
                    }
                    Ok(Err(err)) if is_snapshot_changed_error(&err) => {
                        if restart_attempt < MAX_INSPECTOR_ROSTER_SNAPSHOT_RESTARTS {
                            view.roster_pagination.record_snapshot_restart();
                            view.status_notice =
                                Some("Channel roster updated — refreshed from page 1.".to_string());
                            view.load_channel_roster_page(
                                conversation_id,
                                None,
                                None,
                                restart_attempt + 1,
                                cx,
                            );
                            return;
                        }
                        view.members_error = Some(err);
                    }
                    Ok(Err(err)) => {
                        view.members_error = Some(err);
                    }
                    Err(join_err) => {
                        view.members_error =
                            Some(format!("Failed to load channel roster: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Loads the next cursor page of channel members using the pinned `rosterVersion`.
    pub fn load_more_members(&mut self, cx: &mut Context<Self>) {
        if self.members_loading || self.roster_pagination.loading_more {
            return;
        }
        let Some(cid) = self.active_conversation_id.clone() else {
            return;
        };
        let Some(next_cursor) = self.roster_pagination.next_cursor.clone() else {
            return;
        };
        let pinned_version = self.roster_pagination.roster_version;
        self.load_channel_roster_page(cid, Some(next_cursor), pinned_version, 0, cx);
    }

    /// Applies a [`PaginatedRosterPage`] directly in headless tests, mirroring the exact
    /// pagination & `409 SnapshotChanged` restart state machine.
    pub fn apply_roster_page_for_test(
        &mut self,
        page: PaginatedRosterPage,
        append: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), PaginatedRosterError> {
        self.load_members_seq = self.load_members_seq.wrapping_add(1);
        self.members_loading = false;
        self.members_error = None;
        let res = self
            .roster_pagination
            .apply_page(page, append, &mut self.members);
        if res == Err(PaginatedRosterError::SnapshotChanged) {
            self.roster_pagination.record_snapshot_restart();
            self.members.clear();
            self.status_notice =
                Some("Channel roster updated — refreshed from page 1.".to_string());
        }
        cx.notify();
        res
    }

    /// Simulates a `409 SnapshotChanged` response from `getConversationRoster` in headless tests.
    pub fn handle_snapshot_changed_for_test(&mut self, err: &str, cx: &mut Context<Self>) -> bool {
        if is_snapshot_changed_error(err) {
            self.roster_pagination.record_snapshot_restart();
            self.members.clear();
            self.status_notice =
                Some("Channel roster updated — refreshed from page 1.".to_string());
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn roster_pagination(&self) -> &PaginatedRosterState {
        &self.roster_pagination
    }

    /// Populates verified group members directly in headless tests.
    pub fn set_members_for_test(&mut self, members: Vec<GroupMember>, cx: &mut Context<Self>) {
        self.load_members_seq = self.load_members_seq.wrapping_add(1);
        self.members = MemberList::fold_members_by_account(members);
        self.members_loading = false;
        self.members_error = None;
        self.roster_pagination.reset();
        cx.notify();
    }

    pub fn members(&self) -> &[GroupMember] {
        &self.members
    }

    pub fn members_error(&self) -> Option<&str> {
        self.members_error.as_deref()
    }

    pub fn action_error(&self) -> Option<&str> {
        self.action_error.as_deref()
    }

    pub fn status_notice(&self) -> Option<&str> {
        self.status_notice.as_deref()
    }

    pub fn is_editing_metadata(&self) -> bool {
        self.editing_metadata
    }

    /// Returns `true` when the active conversation is a group and the signed-in user holds a
    /// verified `"admin"` role in `self.members`.
    pub fn is_current_user_admin(&self, cx: &App) -> bool {
        let stores = AppStores::global(cx);
        let Some(convo) = self.current_conversation(cx) else {
            return false;
        };
        if !convo.is_group {
            return false;
        }
        MemberList::is_user_admin(&self.members, stores.auth.read(cx).current_did())
    }

    /// Whether the signed-in user is permitted to edit group title/description.
    pub fn can_edit_metadata(&self, cx: &App) -> bool {
        self.is_current_user_admin(cx)
    }

    /// Whether the signed-in user is permitted to reset the group's encryption session.
    pub fn can_reset_group(&self, cx: &App) -> bool {
        self.is_current_user_admin(cx)
    }

    /// Whether the signed-in user is permitted to add new group members.
    pub fn can_add_members(&self, cx: &App) -> bool {
        self.is_current_user_admin(cx)
    }

    /// Validates promoting `target_did` against the verified roster.
    pub fn can_promote_member(&self, target_did: &str, cx: &App) -> Result<(), &'static str> {
        let caller = AppStores::global(cx).auth.read(cx).current_did();
        MemberList::can_promote(&self.members, caller, target_did)
    }

    /// Validates demoting `target_did` against the verified roster (including the last-admin guard).
    pub fn can_demote_member(&self, target_did: &str, cx: &App) -> Result<(), &'static str> {
        let caller = AppStores::global(cx).auth.read(cx).current_did();
        MemberList::can_demote(&self.members, caller, target_did)
    }

    /// Validates removing `target_did` against the verified roster.
    pub fn can_remove_member(&self, target_did: &str, cx: &App) -> Result<(), &'static str> {
        let caller = AppStores::global(cx).auth.read(cx).current_did();
        MemberList::can_remove(&self.members, caller, target_did)
    }

    fn current_conversation(&self, cx: &App) -> Option<Conversation> {
        let stores = AppStores::global(cx);
        let selected_id = self.active_conversation_id.as_deref().or(stores
            .conversations
            .read(cx)
            .selected_id
            .as_deref())?;
        stores
            .conversations
            .read(cx)
            .items
            .iter()
            .find(|c| c.id == selected_id)
            .cloned()
    }

    fn resolved_title(&self, convo: &Conversation, cx: &App) -> String {
        let stores = AppStores::global(cx);
        if convo.is_group {
            let trimmed = convo.display_name.trim();
            return if trimmed.is_empty() {
                "Untitled group".to_string()
            } else {
                trimmed.to_string()
            };
        }
        if let Some(peer) = self.other_dm_did(convo, cx) {
            return stores.profiles.read(cx).display_label(&peer);
        }
        let trimmed = convo.display_name.trim();
        if trimmed.is_empty() {
            "Direct message".to_string()
        } else {
            trimmed.to_string()
        }
    }

    fn other_dm_did(&self, convo: &Conversation, cx: &App) -> Option<String> {
        if convo.is_group {
            return None;
        }
        let my_did = AppStores::global(cx).auth.read(cx).current_did();
        let raw = convo
            .members
            .iter()
            .find(|did| my_did.is_none_or(|me| !is_same_account_did(did, me)))
            .or_else(|| convo.members.first())?;
        let norm = normalize_did(raw);
        if norm.is_empty() { None } else { Some(norm) }
    }

    fn member_display_name(&self, member: &GroupMember, cx: &App) -> String {
        let profiles = AppStores::global(cx).profiles.read(cx);
        if let Some(profile) = profiles.get(&member.did) {
            if let Some(name) = profile
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return name.to_string();
            }
            if !profile.handle.trim().is_empty() {
                return format!("@{}", profile.handle.trim());
            }
        }
        if let Some(name) = member
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return name.to_string();
        }
        let handle = member.handle.trim();
        if !handle.is_empty() && !handle.starts_with("did:") {
            return format!("@{handle}");
        }
        short_did(&member.did)
    }

    fn member_handle_label(&self, member: &GroupMember, cx: &App) -> String {
        let profiles = AppStores::global(cx).profiles.read(cx);
        if let Some(profile) = profiles.get(&member.did) {
            let h = profile.handle.trim();
            if !h.is_empty() && !h.starts_with("did:") {
                return format!("@{h}");
            }
        }
        let h = member.handle.trim();
        if !h.is_empty() && !h.starts_with("did:") {
            return format!("@{h}");
        }
        short_did(&member.did)
    }

    pub fn begin_edit_metadata(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_edit_metadata(cx) {
            self.action_error = Some(ADMIN_REQUIRED_MESSAGE.to_string());
            cx.notify();
            return;
        }
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let title = convo.display_name.clone();
        let desc = convo.description.clone().unwrap_or_default();
        self.edit_name_input
            .update(cx, |s, cx| s.set_value(&title, window, cx));
        self.edit_description_input
            .update(cx, |s, cx| s.set_value(&desc, window, cx));
        self.metadata_error = None;
        self.action_error = None;
        self.editing_metadata = true;
        cx.notify();
    }

    pub fn cancel_edit_metadata(&mut self, cx: &mut Context<Self>) {
        if self.saving_metadata {
            return;
        }
        self.editing_metadata = false;
        self.metadata_error = None;
        cx.notify();
    }

    pub fn save_metadata(&mut self, cx: &mut Context<Self>) {
        if self.saving_metadata {
            return;
        }
        if !self.can_edit_metadata(cx) {
            self.metadata_error = Some(ADMIN_REQUIRED_MESSAGE.to_string());
            cx.notify();
            return;
        }
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let next_name = self.edit_name_input.read(cx).value().trim().to_string();
        let next_desc = self
            .edit_description_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if next_name.is_empty() {
            self.metadata_error = Some("Enter a group name.".to_string());
            cx.notify();
            return;
        }

        self.saving_metadata = true;
        self.metadata_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let convo_id = convo.id.clone();
        let desc_arg = Some(next_desc);
        let task = runtime::spawn(cx, async move {
            engine
                .update_group_metadata(convo_id, Some(next_name), desc_arg, None, None)
                .await
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.saving_metadata = false;
                match outcome {
                    Ok(Ok(())) => {
                        view.editing_metadata = false;
                        view.metadata_error = None;
                        view.status_notice = Some("Group details updated.".to_string());
                        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                            ui.push_toast("Group details updated.", ToastKind::Success, cx);
                        });
                        refresh_conversations(cx);
                    }
                    Ok(Err(err)) => {
                        view.metadata_error = Some(err);
                    }
                    Err(join_err) => {
                        view.metadata_error = Some(format!("Update failed: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_pin(&mut self, cx: &mut Context<Self>) {
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let prefs = AppStores::global(cx).prefs.clone();
        let pinned_now = prefs.update(cx, |p, cx| p.toggle_pin(&convo.id, cx));
        let msg = if pinned_now {
            "Conversation pinned."
        } else {
            "Conversation unpinned."
        };
        self.status_notice = Some(msg.to_string());
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            ui.push_toast(msg, ToastKind::Info, cx);
        });
        cx.notify();
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let prefs = AppStores::global(cx).prefs.clone();
        let muted_now = prefs.update(cx, |p, cx| p.toggle_mute(&convo.id, cx));
        let msg = if muted_now {
            "Notifications muted."
        } else {
            "Notifications unmuted."
        };
        self.status_notice = Some(msg.to_string());
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            ui.push_toast(msg, ToastKind::Info, cx);
        });
        cx.notify();
    }

    pub fn copy_group_id(&mut self, cx: &mut Context<Self>) {
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let group_id = if convo.group_id.trim().is_empty() {
            convo.id.clone()
        } else {
            convo.group_id.clone()
        };
        cx.write_to_clipboard(ClipboardItem::new_string(group_id));
        self.copied_group_id = true;
        self.status_notice = Some("Group ID copied to clipboard.".to_string());
        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
            ui.push_toast("Group ID copied.", ToastKind::Success, cx);
        });
        cx.notify();
    }

    pub fn request_promote(&mut self, target_did: &str, name: String, cx: &mut Context<Self>) {
        match self.can_promote_member(target_did, cx) {
            Ok(()) => {
                self.action_error = None;
                self.pending_confirm = Some(InspectorConfirm::Promote {
                    did: normalize_did(target_did),
                    name,
                });
            }
            Err(reason) => {
                self.action_error = Some(reason.to_string());
            }
        }
        cx.notify();
    }

    pub fn request_demote(&mut self, target_did: &str, name: String, cx: &mut Context<Self>) {
        match self.can_demote_member(target_did, cx) {
            Ok(()) => {
                self.action_error = None;
                self.pending_confirm = Some(InspectorConfirm::Demote {
                    did: normalize_did(target_did),
                    name,
                });
            }
            Err(reason) => {
                self.action_error = Some(reason.to_string());
            }
        }
        cx.notify();
    }

    pub fn request_remove(&mut self, target_did: &str, name: String, cx: &mut Context<Self>) {
        match self.can_remove_member(target_did, cx) {
            Ok(()) => {
                self.action_error = None;
                self.pending_confirm = Some(InspectorConfirm::Remove {
                    did: normalize_did(target_did),
                    name,
                });
            }
            Err(reason) => {
                self.action_error = Some(reason.to_string());
            }
        }
        cx.notify();
    }

    pub fn request_block(&mut self, target_did: &str, name: String, cx: &mut Context<Self>) {
        let target = normalize_did(target_did);
        if AppStores::global(cx)
            .auth
            .read(cx)
            .current_did()
            .is_some_and(|me| is_same_account_did(me, &target))
        {
            self.action_error = Some("You cannot block your own account.".to_string());
            cx.notify();
            return;
        }
        let affected = AppStores::global(cx)
            .conversations
            .read(cx)
            .items
            .iter()
            .filter(|c| c.members.iter().any(|m| is_same_account_did(m, &target)))
            .count();
        self.action_error = None;
        self.pending_confirm = Some(InspectorConfirm::Block {
            did: target,
            name,
            affected_conversations: affected,
        });
        cx.notify();
    }

    pub fn request_reset_group(&mut self, cx: &mut Context<Self>) {
        if !self.can_reset_group(cx) {
            self.action_error = Some(ADMIN_REQUIRED_MESSAGE.to_string());
            cx.notify();
            return;
        }
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let title = self.resolved_title(&convo, cx);
        self.action_error = None;
        self.pending_confirm = Some(InspectorConfirm::ResetGroup { title });
        cx.notify();
    }

    pub fn request_leave(&mut self, cx: &mut Context<Self>) {
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        self.action_error = None;
        self.pending_confirm = Some(InspectorConfirm::Leave {
            is_group: convo.is_group,
        });
        cx.notify();
    }

    pub fn open_report_spam(
        &mut self,
        did: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.report_reason_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.report_error = None;
        self.report_target = Some(ReportTarget {
            did: normalize_did(&did),
            name,
        });
        cx.notify();
    }

    pub fn cancel_confirm(&mut self, cx: &mut Context<Self>) {
        if self.confirm_busy {
            return;
        }
        self.pending_confirm = None;
        cx.notify();
    }

    pub fn execute_confirm(&mut self, cx: &mut Context<Self>) {
        if self.confirm_busy {
            return;
        }
        let Some(confirm) = self.pending_confirm.clone() else {
            return;
        };
        let Some(convo) = self.current_conversation(cx) else {
            self.pending_confirm = None;
            cx.notify();
            return;
        };

        let convo_id = convo.id.clone();
        let engine = AppStores::global(cx).engine.clone();
        self.confirm_busy = true;
        self.action_error = None;
        cx.notify();

        match confirm {
            InspectorConfirm::Promote { did, name } => {
                self.processing_did = Some(did.clone());
                let cid_for_task = convo_id.clone();
                let task =
                    runtime::spawn(
                        cx,
                        async move { engine.promote_member(cid_for_task, did).await },
                    );
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_busy = false;
                        view.processing_did = None;
                        match outcome {
                            Ok(Ok(())) => {
                                view.pending_confirm = None;
                                let msg = format!("{name} is now an admin.");
                                view.status_notice = Some(msg.clone());
                                AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                    ui.push_toast(msg, ToastKind::Success, cx);
                                });
                                view.reload_members(convo_id, cx);
                            }
                            Ok(Err(err)) => {
                                view.action_error = Some(err);
                            }
                            Err(e) => {
                                view.action_error = Some(format!("Promote failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            InspectorConfirm::Demote { did, name } => {
                self.processing_did = Some(did.clone());
                let cid_for_task = convo_id.clone();
                let task =
                    runtime::spawn(
                        cx,
                        async move { engine.demote_member(cid_for_task, did).await },
                    );
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_busy = false;
                        view.processing_did = None;
                        match outcome {
                            Ok(Ok(())) => {
                                view.pending_confirm = None;
                                let msg = format!("{name} is now a regular member.");
                                view.status_notice = Some(msg.clone());
                                AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                    ui.push_toast(msg, ToastKind::Success, cx);
                                });
                                view.reload_members(convo_id, cx);
                            }
                            Ok(Err(err)) => {
                                view.action_error = Some(err);
                            }
                            Err(e) => {
                                view.action_error = Some(format!("Demote failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            InspectorConfirm::Remove { did, name } => {
                self.processing_did = Some(did.clone());
                let cid_for_task = convo_id.clone();
                let task = runtime::spawn(cx, async move {
                    engine.remove_group_member(cid_for_task, did).await
                });
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_busy = false;
                        view.processing_did = None;
                        match outcome {
                            Ok(Ok(())) => {
                                view.pending_confirm = None;
                                let msg = format!("Removed {name} from the group.");
                                view.status_notice = Some(msg.clone());
                                AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                    ui.push_toast(msg, ToastKind::Info, cx);
                                });
                                view.reload_members(convo_id, cx);
                                refresh_conversations(cx);
                            }
                            Ok(Err(err)) => {
                                view.action_error = Some(err);
                            }
                            Err(e) => {
                                view.action_error = Some(format!("Remove failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            InspectorConfirm::Block { did, name, .. } => {
                self.processing_did = Some(did.clone());
                let task = runtime::spawn(cx, async move { engine.create_block(did).await });
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_busy = false;
                        view.processing_did = None;
                        match outcome {
                            Ok(Ok(_uri)) => {
                                view.pending_confirm = None;
                                let msg = format!("Blocked {name}.");
                                view.status_notice = Some(msg.clone());
                                AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                    ui.push_toast(msg, ToastKind::Info, cx);
                                });
                                refresh_conversations(cx);
                            }
                            Ok(Err(err)) => {
                                view.action_error = Some(err);
                            }
                            Err(e) => {
                                view.action_error = Some(format!("Block failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            InspectorConfirm::Leave { is_group } => {
                let cid_for_task = convo_id.clone();
                let task =
                    runtime::spawn(
                        cx,
                        async move { engine.leave_conversation(cid_for_task).await },
                    );
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_busy = false;
                        match outcome {
                            Ok(Ok(())) => {
                                view.pending_confirm = None;
                                let stores = AppStores::global(cx).clone();
                                stores
                                    .conversations
                                    .update(cx, |convos, cx| convos.select(None, cx));
                                stores.ui.update(cx, |ui, cx| {
                                    ui.inspector_open = false;
                                    ui.push_toast(
                                        if is_group {
                                            "Left group."
                                        } else {
                                            "Left conversation."
                                        },
                                        ToastKind::Info,
                                        cx,
                                    );
                                });
                                refresh_conversations(cx);
                            }
                            Ok(Err(err)) => {
                                view.action_error = Some(err);
                            }
                            Err(e) => {
                                view.action_error = Some(format!("Leave failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            InspectorConfirm::ResetGroup { .. } => {
                let cid_for_task = convo_id.clone();
                let task = runtime::spawn(cx, async move {
                    let result = engine
                        .reset_group(
                            cid_for_task.clone(),
                            Some("Manual encryption session reset".to_string()),
                        )
                        .await?;
                    if let (Some(new_group_id), Some(new_gen)) = (
                        result
                            .get("newGroupId")
                            .and_then(|v| v.as_str())
                            .map(ToOwned::to_owned),
                        result.get("newResetGeneration").and_then(|v| v.as_i64()),
                    ) {
                        let _ = engine
                            .republish_group_metadata(cid_for_task, new_group_id, new_gen)
                            .await;
                    }
                    Ok::<_, String>(result)
                });
                cx.spawn(async move |this, cx| {
                    let outcome = task.await;
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_busy = false;
                        match outcome {
                            Ok(Ok(_)) => {
                                view.pending_confirm = None;
                                view.status_notice = Some(
                                    "Encryption session reset and metadata republished."
                                        .to_string(),
                                );
                                let stores = AppStores::global(cx).clone();
                                stores
                                    .quarantine
                                    .update(cx, |q, cx| q.clear_quarantine(&convo_id, cx));
                                stores.ui.update(cx, |ui, cx| {
                                    ui.push_toast(
                                        "Encryption session reset.",
                                        ToastKind::Success,
                                        cx,
                                    );
                                });
                                refresh_conversations(cx);
                                load_conversation_messages(convo_id, cx);
                            }
                            Ok(Err(err)) => {
                                view.action_error = Some(err);
                            }
                            Err(e) => {
                                view.action_error = Some(format!("Reset failed: {e}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    pub fn submit_report_spam(&mut self, cx: &mut Context<Self>) {
        if self.report_busy {
            return;
        }
        let Some(target) = self.report_target.clone() else {
            return;
        };
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let reason = {
            let trimmed = self.report_reason_input.read(cx).value().trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        };

        self.report_busy = true;
        self.report_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let convo_id = convo.id;
        let reported_did = target.did.clone();
        let target_name = target.name.clone();
        let task = runtime::spawn(cx, async move {
            engine.report_spam(convo_id, reported_did, reason).await
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.report_busy = false;
                match outcome {
                    Ok(Ok(())) => {
                        view.report_target = None;
                        view.report_error = None;
                        let msg = format!("Reported {target_name} as spam.");
                        view.status_notice = Some(msg.clone());
                        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                            ui.push_toast(msg, ToastKind::Success, cx);
                        });
                    }
                    Ok(Err(err)) => {
                        view.report_error = Some(err);
                    }
                    Err(e) => {
                        view.report_error = Some(format!("Report failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_add_members_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add_members(cx) {
            self.action_error = Some(ADMIN_REQUIRED_MESSAGE.to_string());
            cx.notify();
            return;
        }
        self.add_members_open = !self.add_members_open;
        self.add_error = None;
        self.add_selected.clear();
        self.add_search_results.clear();
        self.add_search_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn schedule_add_member_search(&mut self, cx: &mut Context<Self>) {
        let query = self.add_search_input.read(cx).value().trim().to_string();
        self.add_search_seq = self.add_search_seq.wrapping_add(1);
        let seq = self.add_search_seq;

        if query.is_empty() {
            self.add_search_results.clear();
            self.add_searching = false;
            self._add_debounce_task = None;
            cx.notify();
            return;
        }

        self.add_searching = true;
        self.add_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let search_engine = engine.clone();
        let search_task = runtime::spawn(cx, async move {
            tokio::time::sleep(std::time::Duration::from_millis(220)).await;
            search_engine.search_users(query).await
        });
        self._add_debounce_task = Some(cx.spawn(async move |this, cx| {
            let outcome = search_task.await;

            let dids_to_check: Vec<String> = match &outcome {
                Ok(Ok(users)) => users.iter().map(|u| normalize_did(&u.did)).collect(),
                _ => Vec::new(),
            };

            let _ = this.update(cx, |view, cx| {
                if view.add_search_seq != seq {
                    return;
                }
                view.add_searching = false;
                match outcome {
                    Ok(Ok(users)) => {
                        let existing: HashSet<String> =
                            view.members.iter().map(|m| normalize_did(&m.did)).collect();
                        view.add_search_results = users
                            .into_iter()
                            .filter(|u| !existing.contains(&normalize_did(&u.did)))
                            .collect();
                    }
                    Ok(Err(err)) => {
                        view.add_error = Some(err);
                    }
                    Err(e) => {
                        view.add_error = Some(format!("Search failed: {e}"));
                    }
                }
                cx.notify();
            });

            if !dids_to_check.is_empty() {
                let opt_task = cx.update(|cx| {
                    runtime::spawn(cx, async move {
                        engine.check_opt_in_status(dids_to_check).await
                    })
                });
                if let Ok(Ok(statuses)) = opt_task.await {
                    let _ = this.update(cx, |view, cx| {
                        if view.add_search_seq != seq {
                            return;
                        }
                        for st in statuses {
                            view.add_search_opt_in
                                .insert(normalize_did(&st.did), st.opted_in);
                        }
                        cx.notify();
                    });
                }
            }
        }));
    }

    fn toggle_add_candidate(&mut self, candidate: SearchResult, cx: &mut Context<Self>) {
        let key = normalize_did(&candidate.did);
        if self.add_search_opt_in.get(&key) == Some(&false) {
            self.add_error = Some("This account hasn't enabled Catbird Chat yet.".to_string());
            cx.notify();
            return;
        }
        if let Some(pos) = self
            .add_selected
            .iter()
            .position(|u| is_same_account_did(&u.did, &candidate.did))
        {
            self.add_selected.remove(pos);
        } else {
            self.add_selected.push(candidate);
        }
        self.add_error = None;
        cx.notify();
    }

    pub fn submit_add_members(&mut self, cx: &mut Context<Self>) {
        if self.add_submitting {
            return;
        }
        if !self.can_add_members(cx) {
            self.add_error = Some(ADMIN_REQUIRED_MESSAGE.to_string());
            cx.notify();
            return;
        }
        let Some(convo) = self.current_conversation(cx) else {
            return;
        };
        let existing: HashSet<String> =
            self.members.iter().map(|m| normalize_did(&m.did)).collect();
        let new_dids: Vec<String> = self
            .add_selected
            .iter()
            .map(|u| normalize_did(&u.did))
            .filter(|d| !d.is_empty() && !existing.contains(d))
            .collect();
        if new_dids.is_empty() {
            self.add_error = Some("Select at least one person to add.".to_string());
            cx.notify();
            return;
        }

        self.add_submitting = true;
        self.add_error = None;
        cx.notify();

        let count = new_dids.len();
        let engine = AppStores::global(cx).engine.clone();
        let convo_id = convo.id.clone();
        let cid_for_task = convo_id.clone();
        let task = runtime::spawn(cx, async move {
            engine.add_group_members(cid_for_task, new_dids).await
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.add_submitting = false;
                match outcome {
                    Ok(Ok(())) => {
                        view.add_members_open = false;
                        view.add_selected.clear();
                        view.add_search_results.clear();
                        let msg =
                            format!("Added {count} member{}.", if count == 1 { "" } else { "s" });
                        view.status_notice = Some(msg.clone());
                        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                            ui.push_toast(msg, ToastKind::Success, cx);
                        });
                        view.reload_members(convo_id, cx);
                        refresh_conversations(cx);
                    }
                    Ok(Err(err)) => {
                        view.add_error = Some(err);
                    }
                    Err(e) => {
                        view.add_error = Some(format!("Add members failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_confirm_card(
        &self,
        confirm: &InspectorConfirm,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        let (title, body, action_label, is_danger, icon) = match confirm {
            InspectorConfirm::Promote { name, .. } => (
                format!("Promote {name} to admin?"),
                format!(
                    "{name} will be able to edit group details, add or remove members, and manage admin roles."
                ),
                "Promote to admin",
                false,
                CatmosIcon::Shield,
            ),
            InspectorConfirm::Demote { name, .. } => (
                format!("Demote {name} to member?"),
                format!("{name} will stay in this group without admin permissions."),
                "Demote to member",
                false,
                CatmosIcon::Shield,
            ),
            InspectorConfirm::Remove { name, .. } => (
                format!("Remove {name}?"),
                format!("{name} will be removed from this group and stop receiving new messages."),
                "Remove member",
                true,
                CatmosIcon::Trash,
            ),
            InspectorConfirm::Block {
                name,
                affected_conversations,
                ..
            } => (
                format!("Block {name}?"),
                if *affected_conversations > 0 {
                    format!(
                        "You share {affected_conversations} conversation{}. Blocking prevents future posts and messages.",
                        if *affected_conversations == 1 { "" } else { "s" }
                    )
                } else {
                    format!("You will no longer see posts or receive messages from {name}.")
                },
                "Block user",
                true,
                CatmosIcon::Ban,
            ),
            InspectorConfirm::Leave { is_group } => (
                if *is_group {
                    "Leave this group?".to_string()
                } else {
                    "Leave this conversation?".to_string()
                },
                if *is_group {
                    "You will stop receiving messages here. An admin will need to re-add you to rejoin."
                        .to_string()
                } else {
                    "You will leave this conversation and stop receiving new messages from it."
                        .to_string()
                },
                if *is_group {
                    "Leave group"
                } else {
                    "Leave conversation"
                },
                true,
                CatmosIcon::LogOut,
            ),
            InspectorConfirm::ResetGroup { title } => (
                format!("Reset encryption for {title}?"),
                "Creates a fresh encrypted epoch for current members and republishes group metadata. Local message history is preserved."
                    .to_string(),
                "Reset session",
                false,
                CatmosIcon::RefreshCw,
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .p(theme.space_3())
            .rounded_xl()
            .bg(if is_danger {
                c.danger_bg
            } else {
                theme.frosted_card_bg()
            })
            .border_1()
            .border_color(if is_danger {
                with_alpha(c.danger, 0.35)
            } else {
                hairline
            })
            .shadow(theme.floating_shadow())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .child(catmos_icon(
                        icon,
                        15.0,
                        if is_danger { c.danger } else { c.accent_text },
                    ))
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .id("inspector-confirm-cancel")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.cancel_confirm(cx);
                            }))
                            .child("Cancel"),
                    )
                    .child(
                        div()
                            .id("inspector-confirm-execute")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(if is_danger { c.danger } else { c.accent })
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.execute_confirm(cx);
                            }))
                            .child(if self.confirm_busy {
                                "Working…"
                            } else {
                                action_label
                            }),
                    ),
            )
    }

    fn render_report_card(
        &self,
        target: &ReportTarget,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .p(theme.space_3())
            .rounded_xl()
            .bg(theme.frosted_card_bg())
            .border_1()
            .border_color(hairline)
            .shadow(theme.floating_shadow())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .child(catmos_icon(CatmosIcon::Flag, 15.0, c.danger))
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .child(format!("Report {} as spam", target.name)),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_h(min_h)
                    .child(Input::new(&self.report_reason_input).h(min_h)),
            )
            .when_some(self.report_error.clone(), |el, err| {
                el.child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(c.danger)
                        .child(err),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(theme.space_2())
                    .child(
                        div()
                            .id("inspector-report-cancel")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_h(min_h)
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                if !this.report_busy {
                                    this.report_target = None;
                                    this.report_error = None;
                                    cx.notify();
                                }
                            }))
                            .child("Cancel"),
                    )
                    .child(
                        div()
                            .id("inspector-report-submit")
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_h(min_h)
                            .rounded(theme.radius_sm())
                            .bg(c.danger)
                            .text_color(c.on_accent)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.submit_report_spam(cx);
                            }))
                            .child(if self.report_busy {
                                "Submitting…"
                            } else {
                                "Submit report"
                            }),
                    ),
            )
    }

    fn render_quarantine_block(
        &self,
        quarantine: &QuarantineStateView,
        theme: &CatbirdTheme,
    ) -> impl IntoElement {
        let c = theme.colors;
        div()
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .p(theme.space_3())
            .rounded_xl()
            .bg(with_alpha(c.warning, 0.12))
            .border_1()
            .border_color(with_alpha(c.warning, 0.34))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(catmos_icon(CatmosIcon::ShieldAlert, 14.0, c.warning))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.warning)
                            .child(format!("Quarantine active ({})", quarantine.reason_tag)),
                    ),
            )
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(quarantine_reason_copy(&quarantine.reason_tag)),
            )
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(format!("Paused since (ms): {}", quarantine.since_ms)),
            )
            .when(!quarantine.suspected_dids.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.space_fine())
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child("Suspected accounts:"),
                        )
                        .children(quarantine.suspected_dids.iter().map(|did| {
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .child(short_did(did))
                        })),
                )
            })
    }

    fn render_add_members_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();

        let mut card = div()
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .p(theme.space_3())
            .rounded_xl()
            .bg(theme.frosted_card_bg())
            .border_1()
            .border_color(hairline)
            .shadow(theme.floating_shadow())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(catmos_icon(CatmosIcon::UserPlus, 14.0, c.accent_text))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("Add group members"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .w_full()
                    .min_h(min_h)
                    .px(theme.space_2())
                    .rounded(theme.radius_sm())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .child(catmos_icon(CatmosIcon::Search, 14.0, c.text_secondary))
                    .child(
                        div().flex_1().min_h(min_h).child(
                            Input::new(&self.add_search_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .h(min_h),
                        ),
                    ),
            );

        if !self.add_selected.is_empty() {
            card = card.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(theme.space_1())
                    .children(self.add_selected.iter().enumerate().map(|(idx, user)| {
                        let did = user.did.clone();
                        let label = user
                            .display_name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| format!("@{}", user.handle));
                        div()
                            .id(SharedString::from(format!("inspector-add-chip-{idx}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .px(theme.space_2())
                            .py(theme.space_1())
                            .rounded(theme.radius_pill())
                            .bg(active_glass)
                            .text_color(c.accent_text)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.add_selected
                                    .retain(|u| !is_same_account_did(&u.did, &did));
                                cx.notify();
                            }))
                            .child(label)
                            .child(catmos_icon(CatmosIcon::X, 11.0, c.accent_text))
                    })),
            );
        }

        if self.add_searching {
            card = card.child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("Searching Bluesky accounts…"),
            );
        } else if !self.add_search_results.is_empty() {
            card = card.child(
                div().flex().flex_col().gap(px(2.0)).children(
                    self.add_search_results
                        .iter()
                        .enumerate()
                        .map(|(idx, user)| {
                            let key = normalize_did(&user.did);
                            let opted = self.add_search_opt_in.get(&key).copied();
                            let selected = self
                                .add_selected
                                .iter()
                                .any(|u| is_same_account_did(&u.did, &user.did));
                            let badge = match opted {
                                Some(true) => "On Catbird Chat",
                                Some(false) => "Not on Catbird Chat",
                                None => "Checking…",
                            };
                            let name = user
                                .display_name
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| user.handle.clone());
                            let candidate = user.clone();
                            div()
                                .id(SharedString::from(format!("inspector-add-res-{idx}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .min_h(min_h)
                                .px(theme.space_2())
                                .py(theme.space_1())
                                .rounded(theme.radius_sm())
                                .cursor_pointer()
                                .when(selected, |el| el.bg(active_glass))
                                .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.toggle_add_candidate(candidate.clone(), cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.text_primary)
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .text_color(c.text_secondary)
                                                .child(format!("@{} · {badge}", user.handle)),
                                        ),
                                )
                                .when(selected, |el| {
                                    el.child(catmos_icon(
                                        CatmosIcon::Check,
                                        14.0,
                                        c.encryption_shield,
                                    ))
                                })
                        }),
                ),
            );
        }

        if let Some(err) = self.add_error.clone() {
            card = card.child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.danger)
                    .child(err),
            );
        }

        card.child(
            div()
                .flex()
                .flex_row()
                .gap(theme.space_2())
                .child(
                    div()
                        .id("inspector-add-cancel")
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_h(min_h)
                        .rounded(theme.radius_sm())
                        .bg(theme.floating_pill_bg())
                        .border_1()
                        .border_color(hairline)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.add_members_open = false;
                            this.add_error = None;
                            cx.notify();
                        }))
                        .child("Cancel"),
                )
                .child(
                    div()
                        .id("inspector-add-submit")
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .min_h(min_h)
                        .rounded(theme.radius_sm())
                        .bg(c.accent)
                        .text_color(c.on_accent)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.submit_add_members(cx);
                        }))
                        .child(if self.add_submitting {
                            "Adding…"
                        } else {
                            "Add selected"
                        }),
                ),
        )
    }

    fn render_member_rows(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();
        let is_caller_admin = self.is_current_user_admin(cx);
        let avatars = ChatImageCache::global_or_init(cx);
        let my_did = AppStores::global(cx)
            .auth
            .read(cx)
            .current_did()
            .map(ToOwned::to_owned);

        div()
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(theme.frosted_card_bg())
            .border_1()
            .border_color(hairline)
            .overflow_hidden()
            .children(self.members.iter().enumerate().map(|(idx, member)| {
                let is_admin = MemberList::is_admin_role(&member.role);
                let is_moderator = !is_admin && MemberList::is_moderator_role(&member.role);
                let is_self = my_did
                    .as_deref()
                    .is_some_and(|me| is_same_account_did(me, &member.did));
                let dormant_count = self.roster_pagination.dormant_count_for(&member.did);
                let leaf_count = self.roster_pagination.leaf_count_for(&member.did);
                let display_name = self.member_display_name(member, cx);
                let handle = self.member_handle_label(member, cx);
                let did = member.did.clone();
                let photo = AppStores::global(cx)
                    .profiles
                    .read(cx)
                    .get(&did)
                    .and_then(|profile| profile.avatar.clone());
                let portrait = avatars.avatar_for(photo.as_deref(), window, cx);
                let is_busy = self
                    .processing_did
                    .as_deref()
                    .is_some_and(|p| is_same_account_did(p, &did));
                let has_actions = !is_self || is_caller_admin;
                let is_expanded = self
                    .expanded_member_did
                    .as_deref()
                    .is_some_and(|e| is_same_account_did(e, &did));
                let toggle_did = did.clone();

                let mut action_bar = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .pt(theme.space_2());

                if is_caller_admin {
                    if is_admin {
                        let demote_check =
                            MemberList::can_demote(&self.members, my_did.as_deref(), &did);
                        let demote_did = did.clone();
                        let demote_name = display_name.clone();
                        let allowed = demote_check.is_ok();
                        let fg = if allowed {
                            c.text_primary
                        } else {
                            c.text_secondary
                        };
                        action_bar = action_bar.child(
                            div()
                                .id(SharedString::from(format!("member-demote-{idx}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(4.0))
                                .min_h(min_h)
                                .px(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.request_demote(&demote_did, demote_name.clone(), cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Shield, 12.0, fg))
                                .child("Demote"),
                        );
                    } else {
                        let promote_did = did.clone();
                        let promote_name = display_name.clone();
                        action_bar = action_bar.child(
                            div()
                                .id(SharedString::from(format!("member-promote-{idx}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(4.0))
                                .min_h(min_h)
                                .px(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(active_glass)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.accent_text)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.request_promote(&promote_did, promote_name.clone(), cx);
                                }))
                                .child(catmos_icon(CatmosIcon::UserPlus, 12.0, c.accent_text))
                                .child("Promote"),
                        );
                    }

                    if !is_self {
                        let remove_did = did.clone();
                        let remove_name = display_name.clone();
                        action_bar = action_bar.child(
                            div()
                                .id(SharedString::from(format!("member-remove-{idx}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(4.0))
                                .min_h(min_h)
                                .px(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(c.danger_bg)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.danger)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.request_remove(&remove_did, remove_name.clone(), cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Trash, 12.0, c.danger))
                                .child("Remove"),
                        );
                    }
                }

                if !is_self {
                    let block_did = did.clone();
                    let block_name = display_name.clone();
                    let report_did = did.clone();
                    let report_name = display_name.clone();
                    action_bar = action_bar
                        .child(
                            div()
                                .id(SharedString::from(format!("member-block-{idx}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(4.0))
                                .min_h(min_h)
                                .px(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.request_block(&block_did, block_name.clone(), cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Ban, 12.0, c.text_secondary))
                                .child("Block"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("member-report-{idx}")))
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(4.0))
                                .min_h(min_h)
                                .px(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, window, cx| {
                                    this.open_report_spam(
                                        report_did.clone(),
                                        report_name.clone(),
                                        window,
                                        cx,
                                    );
                                }))
                                .child(catmos_icon(CatmosIcon::Flag, 12.0, c.text_secondary))
                                .child("Report"),
                        );
                }

                div()
                    .flex()
                    .flex_col()
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .when(idx > 0, |el| el.border_t_1().border_color(hairline))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .child(chat_avatar(
                                portrait,
                                &display_name,
                                &did,
                                theme.tokens.control.avatar.sm,
                                &theme,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child(display_name),
                                            )
                                            .when(is_admin, |el| {
                                                el.child(
                                                    div()
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(3.0))
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(active_glass)
                                                        .text_color(c.accent_text)
                                                        .text_size(theme.font_size_caption())
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(catmos_icon(
                                                            CatmosIcon::Shield,
                                                            10.0,
                                                            c.accent_text,
                                                        ))
                                                        .child("Admin"),
                                                )
                                            })
                                            .when(is_moderator, |el| {
                                                el.child(
                                                    div()
                                                        .flex()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(3.0))
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(with_alpha(c.encryption_shield, 0.14))
                                                        .text_color(c.encryption_shield)
                                                        .text_size(theme.font_size_caption())
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(catmos_icon(
                                                            CatmosIcon::ShieldCheck,
                                                            10.0,
                                                            c.encryption_shield,
                                                        ))
                                                        .child("Moderator"),
                                                )
                                            })
                                            .when(is_self, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(hover_bg)
                                                        .text_color(c.text_secondary)
                                                        .text_size(theme.font_size_caption())
                                                        .child("You"),
                                                )
                                            })
                                            .when(dormant_count > 0, |el| {
                                                let badge_id =
                                                    format!("member-dormant-badge-{idx}");
                                                let badge_text = if dormant_count == 1 {
                                                    "Dormant".to_string()
                                                } else {
                                                    format!("{dormant_count} dormant")
                                                };
                                                el.child(
                                                    div()
                                                        .id(SharedString::from(badge_id.clone()))
                                                        .debug_selector(move || badge_id.clone())
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(with_alpha(c.warning, 0.16))
                                                        .text_color(c.warning)
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(badge_text),
                                                )
                                            })
                                            .when_some(leaf_count.filter(|&n| n > 1), |el, n| {
                                                el.child(
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(theme.radius_pill())
                                                        .bg(hover_bg)
                                                        .text_color(c.text_secondary)
                                                        .text_size(px(10.0))
                                                        .child(format!("{n} devices")),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(if is_busy {
                                                "Updating…".to_string()
                                            } else {
                                                handle
                                            }),
                                    ),
                            )
                            .when(has_actions, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("member-menu-{idx}")))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .min_w(min_h)
                                        .min_h(min_h)
                                        .flex_shrink_0()
                                        .rounded(theme.radius_pill())
                                        .cursor_pointer()
                                        .when(is_expanded, |btn| btn.bg(active_glass))
                                        .when(!is_expanded, |btn| {
                                            btn.hover(move |s| s.bg(hover_bg))
                                        })
                                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                                            if this.expanded_member_did.as_deref().is_some_and(
                                                |e| is_same_account_did(e, &toggle_did),
                                            ) {
                                                this.expanded_member_did = None;
                                            } else {
                                                this.expanded_member_did = Some(toggle_did.clone());
                                            }
                                            cx.notify();
                                        }))
                                        .child(catmos_icon(
                                            CatmosIcon::MoreHorizontal,
                                            16.0,
                                            if is_expanded {
                                                c.accent_text
                                            } else {
                                                c.text_secondary
                                            },
                                        )),
                                )
                            }),
                    )
                    .when(has_actions && is_expanded, |el| el.child(action_bar))
            }))
    }
}

impl Render for ConversationInspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();
        let mono_font = mono_font_family(cx);
        let inspector_width = AppStores::global(cx)
            .ui
            .read(cx)
            .chat_layout(
                (f32::from(window.viewport_size().width) - WORKSPACE_RAIL_WIDTH).max(400.0),
                true,
            )
            .inspector;

        let Some(convo) = self.current_conversation(cx) else {
            return div()
                .id("inspector-empty")
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme.space_2())
                .w(px(inspector_width))
                .h_full()
                .bg(theme.sidebar_glass_bg())
                .border_l_1()
                .border_color(hairline)
                .p(theme.space_4())
                .text_color(c.text_secondary)
                .font_family(theme.primary_font_family())
                .child(catmos_icon(CatmosIcon::Info, 20.0, c.text_secondary))
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_center()
                        .child("Select a conversation to view details."),
                )
                .into_any_element();
        };

        let title = self.resolved_title(&convo, cx);
        let is_admin = self.is_current_user_admin(cx);
        let stores = AppStores::global(cx).clone();
        let is_pinned = stores.prefs.read(cx).is_pinned(&convo.id);
        let is_muted = stores.prefs.read(cx).is_muted(&convo.id);
        let quarantine = stores.quarantine.read(cx).get(&convo.id).cloned();
        let group_id_display = if convo.group_id.trim().is_empty() {
            convo.id.clone()
        } else {
            convo.group_id.clone()
        };
        let member_count = if let Some(total) = self.roster_pagination.total_member_count {
            total as usize
        } else if convo.is_group && !self.members.is_empty() {
            self.members.len()
        } else {
            convo.members.len()
        };
        let is_channel_convo = stores.workspaces.read(cx).is_channel_conversation(&convo);
        let d1_progress = stores
            .workspaces
            .read(cx)
            .verification_progress_for(&convo.id)
            .cloned();
        let d1_quarantined = stores
            .workspaces
            .read(cx)
            .d1_quarantined_count_for(&convo.id);
        let d1_verifying = stores.workspaces.read(cx).is_verifying_d1(&convo.id);
        let channel_notify_mode = stores
            .workspaces
            .read(cx)
            .effective_notification_mode(&convo.id, member_count as u64);
        let channel_notify_updating = stores
            .workspaces
            .read(cx)
            .is_updating_notification_mode(&convo.id);
        let dm_peer = self.other_dm_did(&convo, cx);
        let dm_handle = dm_peer.as_deref().and_then(|peer| {
            stores.profiles.read(cx).get(peer).and_then(|p| {
                let h = p.handle.trim();
                if !h.is_empty() && !h.starts_with("did:") {
                    Some(format!("@{h}"))
                } else {
                    None
                }
            })
        });

        let mut scroll_body = div()
            .id("inspector-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p(theme.space_4())
            .gap(theme.space_4());

        if let Some(notice) = self.status_notice.clone() {
            scroll_body = scroll_body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(with_alpha(c.encryption_shield, 0.14))
                    .text_color(c.encryption_shield)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::MEDIUM)
                    .child(catmos_icon(CatmosIcon::Check, 14.0, c.encryption_shield))
                    .child(notice),
            );
        }

        if let Some(err) = self.action_error.clone() {
            scroll_body = scroll_body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(c.danger_bg)
                    .border_1()
                    .border_color(with_alpha(c.danger, 0.28))
                    .text_color(c.danger)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                    .child(err),
            );
        }

        if let Some(confirm) = self.pending_confirm.clone() {
            scroll_body = scroll_body.child(self.render_confirm_card(&confirm, cx));
        }

        if let Some(target) = self.report_target.clone() {
            scroll_body = scroll_body.child(self.render_report_card(&target, cx));
        }

        // Apple Messages-inspired Hero Profile Block + Quick-Action Icon Row
        let avatar_ring_radius = if convo.is_group {
            px(theme.tokens.radius.lg + 3.0)
        } else {
            theme.radius_pill()
        };
        let subtitle = if convo.is_group {
            format!(
                "{member_count} member{}",
                if member_count == 1 { "" } else { "s" }
            )
        } else {
            dm_handle.unwrap_or_else(|| "Direct message".to_string())
        };

        let mut quick_actions = div()
            .flex()
            .flex_row()
            .w_full()
            .gap(theme.space_2())
            .pt(theme.space_1())
            // Pin / Unpin tile
            .child(
                div()
                    .id("inspector-pin-toggle")
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .min_h(px(58.0))
                    .py(theme.space_2())
                    .px(px(4.0))
                    .rounded_xl()
                    .border_1()
                    .border_color(if is_pinned {
                        with_alpha(c.accent, 0.28)
                    } else {
                        hairline
                    })
                    .cursor_pointer()
                    .when(is_pinned, |el| el.bg(active_glass))
                    .when(!is_pinned, |el| {
                        el.bg(theme.frosted_card_bg())
                            .hover(move |s| s.bg(hover_bg))
                    })
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.toggle_pin(cx);
                    }))
                    .child(catmos_icon(
                        CatmosIcon::Pin,
                        17.0,
                        if is_pinned {
                            c.accent_text
                        } else {
                            c.text_primary
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_pinned {
                                c.accent_text
                            } else {
                                c.text_secondary
                            })
                            .child(if is_pinned { "Pinned" } else { "Pin" }),
                    ),
            )
            // Mute / Unmute tile
            .child(
                div()
                    .id("inspector-mute-toggle")
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .min_h(px(58.0))
                    .py(theme.space_2())
                    .px(px(4.0))
                    .rounded_xl()
                    .border_1()
                    .border_color(if is_muted {
                        with_alpha(c.accent, 0.28)
                    } else {
                        hairline
                    })
                    .cursor_pointer()
                    .when(is_muted, |el| el.bg(active_glass))
                    .when(!is_muted, |el| {
                        el.bg(theme.frosted_card_bg())
                            .hover(move |s| s.bg(hover_bg))
                    })
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.toggle_mute(cx);
                    }))
                    .child(catmos_icon(
                        if is_muted {
                            CatmosIcon::BellOff
                        } else {
                            CatmosIcon::Bell
                        },
                        17.0,
                        if is_muted {
                            c.accent_text
                        } else {
                            c.text_primary
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_muted {
                                c.accent_text
                            } else {
                                c.text_secondary
                            })
                            .child(if is_muted { "Muted" } else { "Mute" }),
                    ),
            );

        if convo.is_group && is_admin {
            quick_actions = quick_actions
                .child(
                    div()
                        .id("inspector-edit-metadata-btn")
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .min_h(px(58.0))
                        .py(theme.space_2())
                        .px(px(4.0))
                        .rounded_xl()
                        .border_1()
                        .border_color(if self.editing_metadata {
                            with_alpha(c.accent, 0.28)
                        } else {
                            hairline
                        })
                        .cursor_pointer()
                        .when(self.editing_metadata, |el| el.bg(active_glass))
                        .when(!self.editing_metadata, |el| {
                            el.bg(theme.frosted_card_bg())
                                .hover(move |s| s.bg(hover_bg))
                        })
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            if this.editing_metadata {
                                this.cancel_edit_metadata(cx);
                            } else {
                                this.begin_edit_metadata(window, cx);
                            }
                        }))
                        .child(catmos_icon(
                            CatmosIcon::Edit,
                            17.0,
                            if self.editing_metadata {
                                c.accent_text
                            } else {
                                c.text_primary
                            },
                        ))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.editing_metadata {
                                    c.accent_text
                                } else {
                                    c.text_secondary
                                })
                                .child("Edit"),
                        ),
                )
                .child(
                    div()
                        .id("inspector-add-members-toggle")
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .min_h(px(58.0))
                        .py(theme.space_2())
                        .px(px(4.0))
                        .rounded_xl()
                        .border_1()
                        .border_color(if self.add_members_open {
                            with_alpha(c.accent, 0.28)
                        } else {
                            hairline
                        })
                        .cursor_pointer()
                        .when(self.add_members_open, |el| el.bg(active_glass))
                        .when(!self.add_members_open, |el| {
                            el.bg(theme.frosted_card_bg())
                                .hover(move |s| s.bg(hover_bg))
                        })
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.toggle_add_members_picker(window, cx);
                        }))
                        .child(catmos_icon(
                            CatmosIcon::UserPlus,
                            17.0,
                            if self.add_members_open {
                                c.accent_text
                            } else {
                                c.text_primary
                            },
                        ))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if self.add_members_open {
                                    c.accent_text
                                } else {
                                    c.text_secondary
                                })
                                .child("Add"),
                        ),
                );
        } else if !convo.is_group
            && let Some(peer_did) = dm_peer.clone()
        {
            let report_did = peer_did.clone();
            let report_name = title.clone();
            let block_did = peer_did;
            let block_name = title.clone();
            quick_actions = quick_actions
                .child(
                    div()
                        .id("inspector-dm-report")
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .min_h(px(58.0))
                        .py(theme.space_2())
                        .px(px(4.0))
                        .rounded_xl()
                        .bg(theme.frosted_card_bg())
                        .border_1()
                        .border_color(hairline)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |this, _ev, window, cx| {
                            this.open_report_spam(
                                report_did.clone(),
                                report_name.clone(),
                                window,
                                cx,
                            );
                        }))
                        .child(catmos_icon(CatmosIcon::Flag, 17.0, c.text_primary))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_secondary)
                                .child("Report"),
                        ),
                )
                .child(
                    div()
                        .id("inspector-dm-block")
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .min_h(px(58.0))
                        .py(theme.space_2())
                        .px(px(4.0))
                        .rounded_xl()
                        .bg(theme.frosted_card_bg())
                        .border_1()
                        .border_color(hairline)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.danger_bg))
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.request_block(&block_did, block_name.clone(), cx);
                        }))
                        .child(catmos_icon(CatmosIcon::Ban, 17.0, c.danger))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.danger)
                                .child("Block"),
                        ),
                );
        }

        let photo = dm_peer
            .as_deref()
            .and_then(|peer| stores.profiles.read(cx).get(peer))
            .and_then(|profile| profile.avatar.clone());
        let hero_image = ChatImageCache::global_or_init(cx).avatar_for(
            photo.as_deref().or(convo.avatar_data_url.as_deref()),
            window,
            cx,
        );
        let hero_block = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.space_2())
            .pt(theme.space_2())
            .child(
                div()
                    .p(px(3.0))
                    .rounded(avatar_ring_radius)
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .child(render_avatar_badge(
                        hero_image,
                        &title,
                        dm_peer.as_deref().unwrap_or(&convo.id),
                        64.0,
                        convo.is_group,
                        &theme,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.0))
                    .w_full()
                    .child(
                        div()
                            .text_size(theme.font_size_title())
                            .font_weight(FontWeight::BOLD)
                            .text_color(c.text_primary)
                            .text_center()
                            .child(title.clone()),
                    )
                    .when_some(
                        convo.description.clone().filter(|d| !d.trim().is_empty()),
                        |el, desc| {
                            el.child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .text_center()
                                    .child(desc),
                            )
                        },
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .text_center()
                            .child(subtitle),
                    ),
            )
            .child(quick_actions);

        scroll_body = scroll_body.child(hero_block);

        // Admin inline metadata editor card when open
        if convo.is_group && self.editing_metadata {
            scroll_body = scroll_body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(theme.frosted_card_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(catmos_icon(CatmosIcon::Edit, 14.0, c.accent_text))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Edit group details"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Group name"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_h(min_h)
                            .child(Input::new(&self.edit_name_input).h(min_h)),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Description"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_h(min_h)
                            .child(Input::new(&self.edit_description_input).h(min_h)),
                    )
                    .when_some(self.metadata_error.clone(), |el, err| {
                        el.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.danger)
                                .child(err),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(theme.space_2())
                            .pt(theme.space_1())
                            .child(
                                div()
                                    .id("inspector-edit-cancel")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .rounded(theme.radius_sm())
                                    .bg(theme.floating_pill_bg())
                                    .border_1()
                                    .border_color(hairline)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::MEDIUM)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.cancel_edit_metadata(cx);
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("inspector-edit-save")
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .rounded(theme.radius_sm())
                                    .bg(c.accent)
                                    .text_color(c.on_accent)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _window, cx| {
                                        this.save_metadata(cx);
                                    }))
                                    .child(if self.saving_metadata {
                                        "Saving…"
                                    } else {
                                        "Save"
                                    }),
                            ),
                    ),
            );
        }

        // Soft borderless grouped E2EE & Security card
        let mut security_card = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(theme.frosted_card_bg())
            .border_1()
            .border_color(hairline)
            .overflow_hidden()
            .child(
                div()
                    .id("inspector-security-toggle")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_2())
                    .min_h(min_h)
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(|this, _ev, _window, cx| {
                        this.security_expanded = !this.security_expanded;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(28.0))
                                    .h(px(28.0))
                                    .rounded(theme.radius_sm())
                                    .bg(with_alpha(c.encryption_shield, 0.14))
                                    .child(catmos_icon(
                                        CatmosIcon::ShieldCheck,
                                        15.0,
                                        c.encryption_shield,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child("Encryption & security"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c.encryption_shield)
                                            .child("MLS end-to-end encrypted"),
                                    ),
                            ),
                    )
                    .child(catmos_icon(
                        if self.security_expanded {
                            CatmosIcon::ChevronDown
                        } else {
                            CatmosIcon::ChevronRight
                        },
                        14.0,
                        c.text_secondary,
                    )),
            );

        if let Some(q) = quarantine.as_ref() {
            security_card = security_card.child(
                div()
                    .px(theme.space_3())
                    .pb(theme.space_3())
                    .child(self.render_quarantine_block(q, &theme)),
            );
        }

        if self.security_expanded {
            let copy_icon = if self.copied_group_id {
                CatmosIcon::Check
            } else {
                CatmosIcon::Copy
            };
            let copy_color = if self.copied_group_id {
                c.encryption_shield
            } else {
                c.text_secondary
            };

            if is_channel_convo && let Some(ref progress) = d1_progress {
                let (tone, short_label, detail_label) =
                    format_d1_verification_summary(progress, d1_quarantined);
                let (icon, accent_fg) = match tone {
                    D1BadgeTone::Verified => (CatmosIcon::ShieldCheck, c.encryption_shield),
                    D1BadgeTone::Pending => (CatmosIcon::RefreshCw, c.accent_text),
                    D1BadgeTone::Warning => (CatmosIcon::ShieldAlert, c.warning),
                };
                let cid_for_d1 = convo.id.clone();
                let has_pending = progress.pending_leaves > 0;
                security_card = security_card.child(
                    div()
                        .id("inspector-d1-verification-status")
                        .debug_selector(|| "inspector-d1-verification-status".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_2())
                        .px(theme.space_3())
                        .py(theme.space_2())
                        .border_t_1()
                        .border_color(hairline)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(accent_fg)
                                        .child(catmos_icon(icon, 12.0, accent_fg))
                                        .child(short_label),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(c.text_secondary)
                                        .child(detail_label),
                                ),
                        )
                        .when(has_pending, |el| {
                            el.child(
                                div()
                                    .id("inspector-d1-advance-btn")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.floating_pill_bg())
                                    .border_1()
                                    .border_color(hairline)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_ev, _w, cx| {
                                        refresh_channel_verification_progress(
                                            cid_for_d1.clone(),
                                            true,
                                            cx,
                                        );
                                    })
                                    .child(if d1_verifying {
                                        "Verifying…"
                                    } else {
                                        "Verify"
                                    }),
                            )
                        }),
                );
            }

            security_card = security_card
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_2())
                        .px(theme.space_3())
                        .py(theme.space_2())
                        .border_t_1()
                        .border_color(hairline)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(c.text_secondary)
                                        .child("Group ID"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font)
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.text_primary)
                                        .child(truncate_middle(&group_id_display, 10, 8)),
                                ),
                        )
                        .child(
                            div()
                                .id("inspector-copy-group-id")
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_w(min_h)
                                .min_h(min_h)
                                .rounded(theme.radius_sm())
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _window, cx| {
                                    this.copy_group_id(cx);
                                }))
                                .child(catmos_icon(copy_icon, 15.0, copy_color)),
                        ),
                )
                .when(convo.is_group, |el| {
                    el.child(
                        div()
                            .id("inspector-reset-group")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .w_full()
                            .min_h(min_h)
                            .px(theme.space_3())
                            .border_t_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_admin {
                                c.text_primary
                            } else {
                                c.text_secondary
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.request_reset_group(cx);
                            }))
                            .child(catmos_icon(
                                CatmosIcon::RefreshCw,
                                13.0,
                                if is_admin {
                                    c.accent_text
                                } else {
                                    c.text_secondary
                                },
                            ))
                            .child(if is_admin {
                                "Reset encryption session"
                            } else {
                                "Reset session (Admin only)"
                            }),
                    )
                });
        }
        scroll_body = scroll_body.child(security_card);

        // Workspace Channel binding, policies, and GroupRosterReconciler drift card
        let ws_channel_info = {
            let ws_store = stores.workspaces.read(cx);
            let channel_match = ws_store
                .workspace_for_conversation(&convo.id)
                .map(|(ws, ch)| {
                    let can_manage = matches!(
                        ws.viewer_mls_role,
                        MemberRole::Admin | MemberRole::Moderator
                    );
                    (
                        ws.display_name.clone(),
                        ws.handle.clone(),
                        ws.group_did.clone(),
                        ws.host_origin.clone(),
                        ws.host_did.clone(),
                        can_manage,
                        ch.clone(),
                    )
                });
            let binding_status = ws_store.effective_binding_status(&convo.id);
            let drift = ws_store.drift_report_for(&convo.id).cloned();
            let reconciling =
                ws_store.reconciling_conversation_id.as_deref() == Some(convo.id.as_str());
            let era_state = ws_store.era_state_for(&convo.id).cloned();
            let history_visibility = ws_store.effective_history_visibility(&convo.id);
            let history_updating =
                ws_store.updating_history_visibility_for.as_deref() == Some(convo.id.as_str());
            let scrollback_status = ws_store.scrollback_status_for(&convo.id).cloned();
            let scrollback_loading = ws_store.is_loading_scrollback(&convo.id);
            let archive_flushing = ws_store.is_flushing_archive(&convo.id);
            let last_flush_report = ws_store.last_archive_flush_report_for(&convo.id).cloned();
            let od1c_enabled = ws_store.od1c_enforcement_enabled;
            let od1c_updating = ws_store.updating_od1c_for.as_deref() == Some(convo.id.as_str());
            let auth_outage = ws_store.auth_outage_for(&convo.id).cloned();
            (
                channel_match,
                binding_status,
                drift,
                reconciling,
                era_state,
                history_visibility,
                history_updating,
                scrollback_status,
                scrollback_loading,
                archive_flushing,
                last_flush_report,
                od1c_enabled,
                od1c_updating,
                auth_outage,
            )
        };
        if ws_channel_info.0.is_some() || convo.workspace_binding.is_some() {
            let (
                channel_match,
                binding_status,
                drift,
                reconciling,
                era_state,
                history_visibility,
                history_updating,
                scrollback_status,
                scrollback_loading,
                archive_flushing,
                last_flush_report,
                od1c_enabled,
                od1c_updating,
                auth_outage,
            ) = ws_channel_info;
            let (ws_name, ws_handle, group_did, host_origin, host_did, can_manage_ws, channel_dto) =
                if let Some((name, handle, gdid, origin, hdid, manage, ch)) = channel_match {
                    (name, Some(handle), gdid, origin, hdid, manage, Some(ch))
                } else {
                    let b = convo.workspace_binding.as_ref().expect("checked");
                    (
                        short_did(&b.group_did),
                        None,
                        b.group_did.clone(),
                        String::new(),
                        String::new(),
                        false,
                        None,
                    )
                };
            let is_byo = !host_origin.is_empty() && is_byo_workspace_host(&host_origin);
            let post_policy = channel_dto
                .as_ref()
                .map(|ch| ch.post_policy)
                .or(convo.post_policy)
                .or_else(|| convo.workspace_binding.as_ref().map(|b| b.post_policy))
                .unwrap_or(ChannelPostPolicy::AllMembers);
            let post_policy_label = match post_policy {
                ChannelPostPolicy::AllMembers => "All members can post",
                ChannelPostPolicy::ModeratorsAndAdmins => "Moderators & admins only",
                ChannelPostPolicy::AdminsOnly => "Admins only",
            };
            let history_label = Some(format_history_visibility_label(history_visibility));
            let (status_label, status_color) = match binding_status {
                Some(WorkspaceBindingStatus::Verified) => {
                    ("Verified two-way binding", c.encryption_shield)
                }
                Some(WorkspaceBindingStatus::HostUnreachable { .. }) => {
                    ("Workspace host unreachable", c.warning)
                }
                Some(WorkspaceBindingStatus::ChannelUnlinked) => ("Channel unlinked", c.warning),
                Some(WorkspaceBindingStatus::UnverifiedWorkspaceBinding { .. }) | None => {
                    ("Binding pending verification", c.text_secondary)
                }
            };
            let can_reconcile = can_manage_ws
                || is_admin
                || MemberList::is_user_moderator(&self.members, stores.auth.read(cx).current_did());

            let mut ws_card = div()
                .id("inspector-workspace-channel-card")
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(theme.space_2())
                .p(theme.space_3())
                .rounded_xl()
                .bg(theme.frosted_card_bg())
                .border_1()
                .border_color(hairline)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_2())
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(catmos_icon(CatmosIcon::Layers, 14.0, c.accent_text))
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .child("Workspace channel"),
                                ),
                        )
                        .when(is_byo, |el| {
                            el.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(3.0))
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(theme.radius_pill())
                                    .bg(with_alpha(c.accent, 0.14))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.accent_text)
                                    .child(catmos_icon(CatmosIcon::Globe, 10.0, c.accent_text))
                                    .child("BYO host"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_primary)
                                .child(ws_name),
                        )
                        .when_some(ws_handle, |el, handle| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(c.text_secondary)
                                    .child(format!(
                                        "@{} · {}",
                                        handle,
                                        workspace_host_label(&host_origin)
                                    )),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(status_color)
                                .child(catmos_icon(CatmosIcon::ShieldCheck, 12.0, status_color))
                                .child(status_label),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(c.text_secondary)
                                .child(format!("Posting: {post_policy_label}")),
                        )
                        .when_some(history_label, |el, h| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(c.text_secondary)
                                    .child(format!("History: {h}")),
                            )
                        }),
                );

            if let Some(report) = drift
                && (!report.members_to_remove.is_empty()
                    || !report.role_updates.is_empty()
                    || report.invite_link_rotation_needed)
            {
                let cid_for_reconcile = convo.id.clone();
                let gdid_for_reconcile = group_did.clone();
                let origin_for_reconcile = host_origin.clone();
                let hdid_for_reconcile = host_did.clone();
                let space_uri_for_reconcile = channel_dto
                    .as_ref()
                    .map(|ch| ch.space_uri.clone())
                    .or_else(|| {
                        convo
                            .workspace_binding
                            .as_ref()
                            .map(|b| b.channel_space_uri.clone())
                    })
                    .unwrap_or_default();
                let rkey_for_reconcile = channel_dto
                    .as_ref()
                    .map(|ch| ch.rkey.clone())
                    .or_else(|| {
                        convo
                            .workspace_binding
                            .as_ref()
                            .map(|b| b.channel_rkey.clone())
                    })
                    .unwrap_or_default();
                ws_card = ws_card.child(
                    div()
                        .id("inspector-roster-drift-card")
                        .flex()
                        .flex_col()
                        .gap(theme.space_2())
                        .p(theme.space_2())
                        .rounded(theme.radius_sm())
                        .bg(with_alpha(c.warning, 0.12))
                        .border_1()
                        .border_color(with_alpha(c.warning, 0.34))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.warning)
                                .child(catmos_icon(CatmosIcon::AlertTriangle, 12.0, c.warning))
                                .child(format!(
                                    "Roster drift: {} to remove, {} role updates",
                                    report.members_to_remove.len(),
                                    report.role_updates.len()
                                )),
                        )
                        .when(can_reconcile, |el| {
                            el.child(
                                div()
                                    .id("inspector-reconcile-drift-btn")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(5.0))
                                    .min_h(min_h)
                                    .px(theme.space_2())
                                    .rounded(theme.radius_sm())
                                    .bg(c.accent)
                                    .text_color(c.on_accent)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                                        if !reconciling && !origin_for_reconcile.is_empty() {
                                            reconcile_channel_drift(
                                                gdid_for_reconcile.clone(),
                                                origin_for_reconcile.clone(),
                                                hdid_for_reconcile.clone(),
                                                space_uri_for_reconcile.clone(),
                                                rkey_for_reconcile.clone(),
                                                cid_for_reconcile.clone(),
                                                cx,
                                            );
                                        }
                                    }))
                                    .child(catmos_icon(CatmosIcon::RefreshCw, 12.0, c.on_accent))
                                    .child(if reconciling {
                                        "Reconciling…"
                                    } else {
                                        "Reconcile & rotate link"
                                    }),
                            )
                        }),
                );
            }

            scroll_body = scroll_body.child(ws_card);

            // Wave 3: Partridge v2 Archive Scrollback Source, Era State & History Visibility Settings
            let cid_hist_shared = convo.id.clone();
            let cid_hist_rolling = convo.id.clone();
            let cid_hist_join = convo.id.clone();
            let cid_load_archive = convo.id.clone();
            let cid_flush_archive = convo.id.clone();
            let cid_restore_keyring = convo.id.clone();
            let hist_options = [
                (
                    "inspector-history-shared",
                    "Shared",
                    ChannelHistoryVisibilityDto::Shared,
                    cid_hist_shared,
                ),
                (
                    "inspector-history-rolling-30d",
                    "30d Rolling",
                    ChannelHistoryVisibilityDto::RollingDays { rolling_days: 30 },
                    cid_hist_rolling,
                ),
                (
                    "inspector-history-from-join",
                    "From join",
                    ChannelHistoryVisibilityDto::FromJoin,
                    cid_hist_join,
                ),
            ];
            let mut archive_card = div()
                .id("inspector-channel-archive-card")
                .debug_selector(|| "inspector-channel-archive-card".into())
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(theme.space_2())
                .p(theme.space_3())
                .rounded_xl()
                .bg(theme.frosted_card_bg())
                .border_1()
                .border_color(hairline)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(catmos_icon(CatmosIcon::Archive, 14.0, c.accent_text))
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .child("Channel archive & history"),
                                ),
                        )
                        .when(history_updating, |el| {
                            el.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(c.text_secondary)
                                    .child("Saving…"),
                            )
                        }),
                )
                .child(
                    div()
                        .id("inspector-history-visibility-picker")
                        .debug_selector(|| "inspector-history-visibility-picker".into())
                        .flex()
                        .flex_row()
                        .gap(px(6.0))
                        .children(hist_options.into_iter().map(|(id, label, vis, cid)| {
                            let active = matches!(
                                (history_visibility, vis),
                                (
                                    ChannelHistoryVisibilityDto::Shared,
                                    ChannelHistoryVisibilityDto::Shared
                                ) | (
                                    ChannelHistoryVisibilityDto::RollingDays { .. },
                                    ChannelHistoryVisibilityDto::RollingDays { .. }
                                ) | (
                                    ChannelHistoryVisibilityDto::FromJoin,
                                    ChannelHistoryVisibilityDto::FromJoin
                                )
                            );
                            div()
                                .id(id)
                                .debug_selector(move || id.to_string())
                                .flex_1()
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_h(px(32.0))
                                .px(px(6.0))
                                .rounded(theme.radius_sm())
                                .border_1()
                                .border_color(if active {
                                    with_alpha(c.accent, 0.45)
                                } else {
                                    hairline
                                })
                                .bg(if active {
                                    active_glass
                                } else {
                                    theme.floating_pill_bg()
                                })
                                .text_size(px(11.0))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if active {
                                    c.accent_text
                                } else {
                                    c.text_primary
                                })
                                .cursor_pointer()
                                .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                                .on_click(move |_ev, _w, cx| {
                                    update_channel_history_visibility(cid.clone(), vis, cx);
                                })
                                .child(label)
                        })),
                );

            if let Some(ref era) = era_state {
                archive_card = archive_card.child(
                    div()
                        .id("inspector-channel-era-state")
                        .debug_selector(|| "inspector-channel-era-state".into())
                        .text_size(px(11.0))
                        .text_color(if era.era_archive_unavailable {
                            c.warning
                        } else {
                            c.text_secondary
                        })
                        .child(format!(
                            "Partridge v2 · Era {} (epoch {}, {} known era{}{})",
                            era.era_id,
                            era.opening_epoch,
                            era.known_era_count,
                            if era.known_era_count == 1 { "" } else { "s" },
                            if era.era_archive_unavailable {
                                " · unavailable"
                            } else {
                                ""
                            }
                        )),
                );
            }

            if let Some(ref sb) = scrollback_status {
                let (source_label, source_tip) = format_scrollback_source_summary(sb.source);
                let (badge_fg, badge_bg) = match sb.source {
                    ChannelScrollbackSource::ArchiveIndexer => {
                        (c.encryption_shield, with_alpha(c.encryption_shield, 0.14))
                    }
                    ChannelScrollbackSource::IndexerWithShardFallback => {
                        (c.warning, with_alpha(c.warning, 0.15))
                    }
                    ChannelScrollbackSource::PerEraOwnerShards => {
                        (c.accent_text, with_alpha(c.accent, 0.14))
                    }
                };
                archive_card = archive_card.child(
                    div()
                        .id("inspector-scrollback-source-badge")
                        .debug_selector(|| "inspector-scrollback-source-badge".into())
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .p(theme.space_2())
                        .rounded(theme.radius_sm())
                        .bg(badge_bg)
                        .tooltip(move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(source_tip).build(window, cx)
                        })
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(badge_fg)
                                .child(format!("Scrollback source: {source_label}")),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(c.text_secondary)
                                .child(format!(
                                    "{} verified · {} rejected · {} witness-recovered",
                                    sb.last_loaded_count,
                                    sb.rejected_item_count,
                                    sb.witness_recovered_count
                                )),
                        )
                        .when_some(sb.fallback_reason.clone(), |el, reason| {
                            el.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(c.warning)
                                    .child(format!("Fallback: {reason}")),
                            )
                        }),
                );
            }

            if let Some(ref report) = last_flush_report {
                archive_card = archive_card.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(c.text_secondary)
                        .child(format!(
                            "Last flush: era {} · {} items · {} shard / {} indexer batches",
                            report.era_id,
                            report.items_archived,
                            report.batches_written_to_shard,
                            report.batches_pushed_to_indexer
                        )),
                );
            }

            archive_card = archive_card.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("inspector-load-scrollback-btn")
                            .debug_selector(|| "inspector-load-scrollback-btn".into())
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_ev, _w, cx| {
                                let before = AppStores::global(cx)
                                    .messages
                                    .read(cx)
                                    .messages_for(&cid_load_archive)
                                    .first()
                                    .map(|m| m.sequence_number)
                                    .filter(|seq| *seq > 0);
                                load_channel_scrollback_page(cid_load_archive.clone(), before, cx);
                            })
                            .child(if scrollback_loading {
                                "Loading…"
                            } else {
                                "Load Archive"
                            }),
                    )
                    .child(
                        div()
                            .id("inspector-flush-archive-btn")
                            .debug_selector(|| "inspector-flush-archive-btn".into())
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_ev, _w, cx| {
                                flush_channel_archive_and_keyring(
                                    cid_flush_archive.clone(),
                                    true,
                                    cx,
                                );
                            })
                            .child(if archive_flushing {
                                "Flushing…"
                            } else {
                                "Flush Archive"
                            }),
                    )
                    .child(
                        div()
                            .id("inspector-restore-keyring-btn")
                            .debug_selector(|| "inspector-restore-keyring-btn".into())
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_ev, _w, cx| {
                                restore_channel_keyring(cid_restore_keyring.clone(), cx);
                            })
                            .child("Restore Keyring"),
                    ),
            );
            scroll_body = scroll_body.child(archive_card);

            // Wave 4: OD-1C Delegation-Token Enforcement, Binding Registration & Stale-Allow Status
            let now_ms = chrono::Utc::now().timestamp_millis();
            let outage_summary = auth_outage
                .as_ref()
                .and_then(|o| format_channel_auth_outage_banner(o, now_ms));
            let has_legacy_secret = channel_dto
                .as_ref()
                .is_some_and(|ch| ch.invite_secret.is_some());
            let binding_for_action = convo.workspace_binding.clone().or_else(|| {
                channel_dto.as_ref().map(|ch| WorkspaceBinding {
                    group_did: group_did.clone(),
                    channel_space_uri: ch.space_uri.clone(),
                    channel_rkey: ch.rkey.clone(),
                    channel_mode: ch.channel_mode.clone(),
                    history_policy: ch.history_policy,
                    post_policy: ch.post_policy,
                    predecessor_conversation_id: None,
                })
            });
            let cid_bind = convo.id.clone();
            let cid_strip = convo.id.clone();
            let strip_args = channel_dto.as_ref().map(|ch| {
                (
                    group_did.clone(),
                    host_origin.clone(),
                    host_did.clone(),
                    ch.space_uri.clone(),
                    ch.rkey.clone(),
                )
            });

            let mut od1c_card = div()
                .id("inspector-od1c-card")
                .debug_selector(|| "inspector-od1c-card".into())
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(theme.space_2())
                .p(theme.space_3())
                .rounded_xl()
                .bg(theme.frosted_card_bg())
                .border_1()
                .border_color(hairline)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(catmos_icon(
                                    CatmosIcon::ShieldCheck,
                                    14.0,
                                    if od1c_enabled {
                                        c.encryption_shield
                                    } else {
                                        c.text_secondary
                                    },
                                ))
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .child("OD-1C Delegation Auth"),
                                ),
                        )
                        .child(
                            div()
                                .id("inspector-od1c-toggle")
                                .debug_selector(|| "inspector-od1c-toggle".into())
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(theme.radius_pill())
                                .bg(if od1c_enabled {
                                    with_alpha(c.encryption_shield, 0.16)
                                } else {
                                    theme.floating_pill_bg()
                                })
                                .border_1()
                                .border_color(if od1c_enabled {
                                    with_alpha(c.encryption_shield, 0.4)
                                } else {
                                    hairline
                                })
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if od1c_enabled {
                                    c.encryption_shield
                                } else {
                                    c.text_secondary
                                })
                                .cursor_pointer()
                                .on_click(move |_ev, _w, cx| {
                                    set_od1c_enforcement(!od1c_enabled, cx);
                                })
                                .child(if od1c_enabled { "Enabled" } else { "Off (OD-1A)" }),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(c.text_secondary)
                        .child(if od1c_enabled {
                            "Single-use ATProto Space delegation tokens enforce channel membership; static inviteSecret is stripped."
                        } else {
                            "Enable OD-1C to require server-verified Space delegation tokens and strip static inviteSecret."
                        }),
                );

            if let Some((headline, detail)) = outage_summary {
                od1c_card = od1c_card.child(
                    div()
                        .id("inspector-od1c-outage-notice")
                        .debug_selector(|| "inspector-od1c-outage-notice".into())
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .p(theme.space_2())
                        .rounded(theme.radius_sm())
                        .bg(with_alpha(c.warning, 0.14))
                        .border_1()
                        .border_color(with_alpha(c.warning, 0.35))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.warning)
                                .child(headline),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(c.text_secondary)
                                .child(detail),
                        ),
                );
            }

            if can_reconcile && (binding_for_action.is_some() || has_legacy_secret) {
                od1c_card = od1c_card.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.0))
                        .when_some(binding_for_action, |el, binding| {
                            el.child(
                                div()
                                    .id("inspector-od1c-set-binding")
                                    .debug_selector(|| "inspector-od1c-set-binding".into())
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(theme.radius_sm())
                                    .bg(theme.floating_pill_bg())
                                    .border_1()
                                    .border_color(hairline)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_ev, _w, cx| {
                                        if !od1c_updating {
                                            register_channel_workspace_binding(
                                                cid_bind.clone(),
                                                binding.clone(),
                                                cx,
                                            );
                                        }
                                    })
                                    .child(if od1c_updating {
                                        "Updating…"
                                    } else {
                                        "Register Binding"
                                    }),
                            )
                        })
                        .when(has_legacy_secret, |el| {
                            el.when_some(strip_args, |el, (gd, ho, hd, sp, rk)| {
                                el.child(
                                    div()
                                        .id("inspector-od1c-strip-secret")
                                        .debug_selector(|| "inspector-od1c-strip-secret".into())
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(theme.radius_sm())
                                        .bg(with_alpha(c.warning, 0.16))
                                        .border_1()
                                        .border_color(with_alpha(c.warning, 0.35))
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.warning)
                                        .cursor_pointer()
                                        .on_click(move |_ev, _w, cx| {
                                            if !od1c_updating && !ho.is_empty() {
                                                strip_channel_invite_secret_action(
                                                    gd.clone(),
                                                    ho.clone(),
                                                    hd.clone(),
                                                    sp.clone(),
                                                    rk.clone(),
                                                    cid_strip.clone(),
                                                    cx,
                                                );
                                            }
                                        })
                                        .child("Strip inviteSecret"),
                                )
                            })
                        }),
                );
            }
            scroll_body = scroll_body.child(od1c_card);
        }

        // Per-channel notification mode picker (`all | mentions | muted`, default `mentions` >50 members)
        if is_channel_convo {
            let notify_hint = if member_count > 50 {
                "Default for >50 members: Mentions (no server mention hints)."
            } else {
                match channel_notify_mode {
                    ChannelNotificationMode::All => "Notify on all messages in this channel.",
                    ChannelNotificationMode::Mentions => {
                        "Suppress background wakes; highlight @mentions in-app."
                    }
                    ChannelNotificationMode::Muted => "Mute all notifications for this channel.",
                }
            };
            let cid_all = convo.id.clone();
            let cid_mentions = convo.id.clone();
            let cid_muted = convo.id.clone();
            let options = [
                (
                    "inspector-channel-notify-all",
                    "All",
                    ChannelNotificationMode::All,
                    cid_all,
                ),
                (
                    "inspector-channel-notify-mentions",
                    "Mentions",
                    ChannelNotificationMode::Mentions,
                    cid_mentions,
                ),
                (
                    "inspector-channel-notify-muted",
                    "Muted",
                    ChannelNotificationMode::Muted,
                    cid_muted,
                ),
            ];

            scroll_body =
                scroll_body.child(
                    div()
                        .id("inspector-channel-notify-picker")
                        .debug_selector(|| "inspector-channel-notify-picker".into())
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(theme.space_2())
                        .p(theme.space_3())
                        .rounded_xl()
                        .bg(theme.frosted_card_bg())
                        .border_1()
                        .border_color(hairline)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(catmos_icon(
                                            if channel_notify_mode == ChannelNotificationMode::Muted
                                            {
                                                CatmosIcon::BellOff
                                            } else {
                                                CatmosIcon::Bell
                                            },
                                            14.0,
                                            c.accent_text,
                                        ))
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.text_primary)
                                                .child("Channel notifications"),
                                        ),
                                )
                                .when(channel_notify_updating, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(c.text_secondary)
                                            .child("Saving…"),
                                    )
                                }),
                        )
                        .child(div().flex().flex_row().gap(px(6.0)).children(
                            options.into_iter().map(|(id, label, mode, cid)| {
                                let active = channel_notify_mode == mode;
                                div()
                                    .id(id)
                                    .debug_selector(move || id.to_string())
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(px(34.0))
                                    .px(theme.space_2())
                                    .rounded(theme.radius_sm())
                                    .border_1()
                                    .border_color(if active {
                                        with_alpha(c.accent, 0.45)
                                    } else {
                                        hairline
                                    })
                                    .bg(if active {
                                        active_glass
                                    } else {
                                        theme.floating_pill_bg()
                                    })
                                    .text_size(theme.font_size_caption())
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if active {
                                        c.accent_text
                                    } else {
                                        c.text_primary
                                    })
                                    .cursor_pointer()
                                    .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                                    .on_click(move |_ev, _w, cx| {
                                        update_channel_notification_mode(cid.clone(), mode, cx);
                                    })
                                    .child(label)
                            }),
                        ))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(c.text_secondary)
                                .child(notify_hint),
                        ),
                );
        }

        // Members section (Groups)
        if convo.is_group {
            let dormant_total = self.roster_pagination.total_dormant_leaves;
            let mut members_section = div().flex().flex_col().gap(theme.space_2()).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(2.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(catmos_icon(CatmosIcon::Users, 14.0, c.text_secondary))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_secondary)
                                    .child(
                                        if self.roster_pagination.is_paginated
                                            && self.members.len() < member_count
                                        {
                                            format!(
                                                "Members ({} of {member_count})",
                                                self.members.len()
                                            )
                                        } else {
                                            format!("Members ({member_count})")
                                        },
                                    ),
                            ),
                    )
                    .when(dormant_total > 0, |el| {
                        el.child(
                            div()
                                .id("inspector-dormant-summary-chip")
                                .debug_selector(|| "inspector-dormant-summary-chip".into())
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(theme.radius_pill())
                                .bg(with_alpha(c.warning, 0.14))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.warning)
                                .child(format!("{dormant_total} dormant")),
                        )
                    }),
            );

            if self.roster_pagination.snapshot_restarted_notice {
                members_section = members_section.child(
                    div()
                        .id("inspector-roster-snapshot-restarted")
                        .debug_selector(|| "inspector-roster-snapshot-restarted".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .px(theme.space_3())
                        .py(px(6.0))
                        .rounded(theme.radius_sm())
                        .bg(with_alpha(c.accent, 0.12))
                        .text_size(px(11.0))
                        .text_color(c.accent_text)
                        .child(catmos_icon(CatmosIcon::RefreshCw, 12.0, c.accent_text))
                        .child("Roster changed while paging — refreshed from page 1"),
                );
            }

            if self.add_members_open {
                members_section = members_section.child(self.render_add_members_picker(cx));
            }

            if self.members_loading && self.members.is_empty() {
                members_section = members_section.child(
                    div()
                        .p(theme.space_3())
                        .rounded_xl()
                        .bg(theme.frosted_card_bg())
                        .border_1()
                        .border_color(hairline)
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child("Loading members…"),
                );
            } else if let Some(err) = self.members_error.clone() {
                let retry_cid = convo.id.clone();
                members_section = members_section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(theme.space_2())
                        .p(theme.space_3())
                        .rounded_xl()
                        .bg(c.danger_bg)
                        .border_1()
                        .border_color(with_alpha(c.danger, 0.28))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.danger)
                                .child(err),
                        )
                        .child(
                            div()
                                .id("inspector-members-retry")
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .rounded(theme.radius_sm())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.reload_members(retry_cid.clone(), cx);
                                }))
                                .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.text_primary))
                                .child("Retry"),
                        ),
                );
            } else {
                members_section = members_section.child(self.render_member_rows(window, cx));
                if self.roster_pagination.has_more() {
                    let loading_more = self.roster_pagination.loading_more;
                    let load_more_label = if loading_more {
                        "Loading more members…".to_string()
                    } else {
                        format!(
                            "Load more members ({} of {member_count})",
                            self.members.len()
                        )
                    };
                    members_section = members_section.child(
                        div()
                            .id("inspector-members-load-more")
                            .debug_selector(|| "inspector-members-load-more".into())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .w_full()
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.accent_text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.load_more_members(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::ChevronDown, 13.0, c.accent_text))
                            .child(load_more_label),
                    );
                }
            }

            scroll_body = scroll_body.child(members_section);
        }

        // Leave conversation button
        scroll_body = scroll_body.child(
            div()
                .id("inspector-leave-convo")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .w_full()
                .min_h(min_h)
                .px(theme.space_3())
                .rounded_xl()
                .bg(c.danger_bg)
                .border_1()
                .border_color(with_alpha(c.danger, 0.28))
                .text_size(theme.font_size_body())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c.danger)
                .cursor_pointer()
                .on_click(cx.listener(|this, _ev, _window, cx| {
                    this.request_leave(cx);
                }))
                .child(catmos_icon(CatmosIcon::LogOut, 15.0, c.danger))
                .child(if convo.is_group {
                    "Leave group"
                } else {
                    "Leave conversation"
                }),
        );

        div()
            .id("conversation-inspector")
            .flex()
            .flex_col()
            .w(px(inspector_width))
            .h_full()
            .bg(theme.sidebar_glass_bg())
            .border_l_1()
            .border_color(hairline)
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(theme.chat_bar_height())
                    .flex_shrink_0()
                    .px(theme.space_4())
                    .bg(theme.glass_header_bg())
                    .border_b_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .window_control_area(WindowControlArea::Drag)
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("Details"),
                    )
                    .child(
                        render_icon_close_button("inspector-close-btn", &theme).on_click(
                            cx.listener(|_this, _ev, _window, cx| {
                                AppStores::global(cx)
                                    .ui
                                    .clone()
                                    .update(cx, |ui, cx| ui.toggle_inspector(cx));
                            }),
                        ),
                    ),
            )
            .child(scroll_body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn seed_inspector_stores(cx: &mut TestAppContext) -> Arc<DesktopEngine> {
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.keep(), Arc::new(NoopBrowser));
        let engine_clone = Arc::clone(&engine);
        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |auth, cx| {
                auth.set_user(
                    AuthResponse {
                        did: "did:plc:alice0000000000000000001".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: None,
                        granted_scopes: Vec::new(),
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |convos, cx| {
                convos.set_conversations(
                    vec![Conversation {
                        id: "convo-group-1".to_string(),
                        group_id: "aabbccddeeff0011".to_string(),
                        display_name: "Core Team".to_string(),
                        description: Some("Encrypted planning".to_string()),
                        members: vec![
                            "did:plc:alice0000000000000000001".to_string(),
                            "did:plc:bob000000000000000000002".to_string(),
                        ],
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
                convos.select(Some("convo-group-1".to_string()), cx);
            });
        });
        engine_clone
    }

    #[gpui::test]
    async fn inspector_gates_admin_controls_from_verified_roster(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let _engine = seed_inspector_stores(cx);
        let (view, cx) = cx.add_window_view(|window, cx| {
            ConversationInspectorView::new_with_auto_load(window, cx, false)
        });

        let alice = "did:plc:alice0000000000000000001";
        let bob = "did:plc:bob000000000000000000002";

        // Seed roster with Alice as non-admin "member" and Bob as "admin".
        view.update_in(cx, |inspector, window, cx| {
            inspector.set_members_for_test(
                vec![
                    GroupMember {
                        did: format!("{alice}#dev1"),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        role: "member".to_string(),
                    },
                    GroupMember {
                        did: bob.to_string(),
                        handle: "bob.bsky.social".to_string(),
                        display_name: Some("Bob".to_string()),
                        role: "admin".to_string(),
                    },
                ],
                cx,
            );

            assert!(!inspector.is_current_user_admin(cx));
            assert!(!inspector.can_edit_metadata(cx));
            assert!(!inspector.can_reset_group(cx));
            assert!(!inspector.can_add_members(cx));
            assert!(inspector.can_promote_member(bob, cx).is_err());
            assert!(inspector.can_demote_member(bob, cx).is_err());
            assert!(inspector.can_remove_member(bob, cx).is_err());

            // Non-admin attempts fail closed with explicit feedback.
            inspector.begin_edit_metadata(window, cx);
            assert!(!inspector.is_editing_metadata());
            assert_eq!(inspector.action_error(), Some(ADMIN_REQUIRED_MESSAGE));

            inspector.request_reset_group(cx);
            assert!(inspector.pending_confirm.is_none());
            assert_eq!(inspector.action_error(), Some(ADMIN_REQUIRED_MESSAGE));
        });
        cx.refresh().unwrap();

        // Switch Alice to sole verified admin => admin controls unlock and last-admin demote is guarded.
        view.update_in(cx, |inspector, window, cx| {
            inspector.set_members_for_test(
                vec![
                    GroupMember {
                        did: alice.to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        role: "admin".to_string(),
                    },
                    GroupMember {
                        did: bob.to_string(),
                        handle: "bob.bsky.social".to_string(),
                        display_name: Some("Bob".to_string()),
                        role: "member".to_string(),
                    },
                ],
                cx,
            );

            assert!(inspector.is_current_user_admin(cx));
            assert!(inspector.can_edit_metadata(cx));
            assert!(inspector.can_reset_group(cx));
            assert!(inspector.can_add_members(cx));
            assert!(inspector.can_promote_member(bob, cx).is_ok());
            assert!(inspector.can_remove_member(bob, cx).is_ok());

            // Sole admin self-demote MUST be blocked by last-admin guard.
            assert_eq!(
                inspector.can_demote_member(alice, cx),
                Err(LAST_ADMIN_GUARD_MESSAGE)
            );
            inspector.request_demote(alice, "Alice".to_string(), cx);
            assert!(inspector.pending_confirm.is_none());
            assert_eq!(inspector.action_error(), Some(LAST_ADMIN_GUARD_MESSAGE));

            // Admin can enter metadata editing and request group reset confirmation.
            inspector.begin_edit_metadata(window, cx);
            assert!(inspector.is_editing_metadata());
            inspector.cancel_edit_metadata(cx);
            assert!(!inspector.is_editing_metadata());

            inspector.request_reset_group(cx);
            assert!(matches!(
                inspector.pending_confirm,
                Some(InspectorConfirm::ResetGroup { .. })
            ));
            inspector.cancel_confirm(cx);

            // Pin, mute, and copy Group ID work cleanly.
            inspector.toggle_pin(cx);
            assert!(
                AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .is_pinned("convo-group-1")
            );
            inspector.toggle_mute(cx);
            assert!(
                AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .is_muted("convo-group-1")
            );
            inspector.copy_group_id(cx);
            assert!(
                inspector
                    .status_notice()
                    .is_some_and(|n| n.contains("Group ID copied"))
            );
        });
        cx.refresh().unwrap();

        // With two active admins, demoting one is allowed and quarantine diagnostics render cleanly.
        cx.update(|_window, cx| {
            AppStores::global(cx)
                .quarantine
                .clone()
                .update(cx, |q, cx| {
                    q.set_quarantine(
                        "convo-group-1".to_string(),
                        QuarantineStateView {
                            reason_tag: "fork_detected".to_string(),
                            since_ms: 1_766_500_000_000,
                            suspected_dids: vec![bob.to_string()],
                        },
                        cx,
                    );
                });
        });

        view.update_in(cx, |inspector, _window, cx| {
            inspector.set_members_for_test(
                vec![
                    GroupMember {
                        did: alice.to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        role: "admin".to_string(),
                    },
                    GroupMember {
                        did: bob.to_string(),
                        handle: "bob.bsky.social".to_string(),
                        display_name: Some("Bob".to_string()),
                        role: "admin".to_string(),
                    },
                ],
                cx,
            );
            assert!(inspector.can_demote_member(bob, cx).is_ok());
            assert!(inspector.can_demote_member(alice, cx).is_ok());
            inspector.request_demote(bob, "Bob".to_string(), cx);
            assert!(matches!(
                inspector.pending_confirm,
                Some(InspectorConfirm::Demote { .. })
            ));
        });
        cx.refresh().unwrap();
    }

    #[gpui::test]
    async fn inspector_folds_multi_device_members_and_supports_dm_moderation(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let folded = MemberList::fold_members_by_account(vec![
            GroupMember {
                did: "did:plc:alice0000000000000000001#dev-a".to_string(),
                handle: String::new(),
                display_name: None,
                role: "member".to_string(),
            },
            GroupMember {
                did: "did:plc:alice0000000000000000001#dev-b".to_string(),
                handle: "alice.bsky.social".to_string(),
                display_name: Some("Alice".to_string()),
                role: "admin".to_string(),
            },
        ]);
        assert_eq!(folded.len(), 1);
        assert_eq!(folded[0].did, "did:plc:alice0000000000000000001");
        assert!(MemberList::is_admin_role(&folded[0].role));
        assert_eq!(folded[0].handle, "alice.bsky.social");

        let _engine = seed_inspector_stores(cx);
        let bob = "did:plc:bob000000000000000000002";
        cx.update(|cx| {
            AppStores::global(cx)
                .conversations
                .clone()
                .update(cx, |convos, cx| {
                    convos.set_conversations(
                        vec![Conversation {
                            id: "convo-dm-1".to_string(),
                            group_id: "dm-group-1".to_string(),
                            display_name: "Bob".to_string(),
                            description: None,
                            members: vec![
                                "did:plc:alice0000000000000000001".to_string(),
                                bob.to_string(),
                            ],
                            last_message: None,
                            last_message_at: None,
                            unread_count: 0,
                            is_group: false,
                            avatar_data_url: None,
                            conversation_kind: None,
                            workspace_binding: None,
                            post_policy: None,
                        }],
                        cx,
                    );
                    convos.select(Some("convo-dm-1".to_string()), cx);
                });
        });

        let (view, cx) = cx.add_window_view(|window, cx| {
            ConversationInspectorView::new_with_auto_load(window, cx, false)
        });
        view.update_in(cx, |inspector, window, cx| {
            assert!(!inspector.is_current_user_admin(cx));
            assert!(!inspector.can_edit_metadata(cx));
            inspector.request_block(bob, "Bob".to_string(), cx);
            assert!(matches!(
                inspector.pending_confirm,
                Some(InspectorConfirm::Block {
                    affected_conversations: 1,
                    ..
                })
            ));
            inspector.cancel_confirm(cx);

            inspector.open_report_spam(bob.to_string(), "Bob".to_string(), window, cx);
            assert!(inspector.report_target.is_some());

            inspector.request_leave(cx);
            assert!(matches!(
                inspector.pending_confirm,
                Some(InspectorConfirm::Leave { is_group: false })
            ));
        });
        cx.refresh().unwrap();
    }

    #[gpui::test]
    async fn inspector_paginated_member_drawer_snapshot_restart_dormant_d1_and_push_mode(
        cx: &mut TestAppContext,
    ) {
        use catmos_desktop_core::{
            ChannelRosterLeaf, ChannelRosterParticipant, ChannelVerificationProgress,
        };

        cx.executor().allow_parking();
        let _engine = seed_inspector_stores(cx);

        let alice = "did:plc:alice0000000000000000001";
        let bob = "did:plc:bob000000000000000000002";
        let carol = "did:plc:carol0000000000000000003";

        // Seed a channel conversation (>50 members so default push mode is Mentions).
        cx.update(|cx| {
            let stores = AppStores::global(cx).clone();
            stores.conversations.update(cx, |convos, cx| {
                convos.set_conversations(
                    vec![Conversation {
                        id: "convo-channel-w2".to_string(),
                        group_id: "channel-grp-w2".to_string(),
                        display_name: "#engineering".to_string(),
                        description: Some("Large scaling channel".to_string()),
                        members: vec![alice.to_string(), bob.to_string()],
                        last_message: None,
                        last_message_at: None,
                        unread_count: 0,
                        is_group: true,
                        avatar_data_url: None,
                        conversation_kind: Some("channel".to_string()),
                        workspace_binding: None,
                        post_policy: None,
                    }],
                    cx,
                );
                convos.select(Some("convo-channel-w2".to_string()), cx);
            });
            stores.workspaces.update(cx, |ws, cx| {
                ws.set_channel_verification_progress(
                    "convo-channel-w2".to_string(),
                    ChannelVerificationProgress {
                        conversation_id: "convo-channel-w2".to_string(),
                        total_leaves: 64,
                        verified_leaves: 12,
                        pending_leaves: 52,
                        failed_leaves: 0,
                        fully_verified: false,
                        quarantined_leaf_identities: vec![],
                    },
                    cx,
                );
            });
        });

        let (view, visual_cx) = cx.add_window_view(|window, cx| {
            ConversationInspectorView::new_with_auto_load(window, cx, false)
        });

        // 1. Page 1 of getConversationRoster: 2 participants + 1 dormant leaf + cursor="p2".
        let page1 = PaginatedRosterPage {
            conversation_id: "convo-channel-w2".to_string(),
            roster_version: 10,
            roster_hash: vec![0xaa; 32],
            member_count: 64,
            leaf_count: 80,
            participants: vec![
                ChannelRosterParticipant {
                    user_did: alice.to_string(),
                    role: "admin".to_string(),
                    status: "active".to_string(),
                    leaf_count: 1,
                    invitation_transition_id: None,
                    invited_by_did: None,
                    invited_by_device_id: None,
                },
                ChannelRosterParticipant {
                    user_did: bob.to_string(),
                    role: "moderator".to_string(),
                    status: "active".to_string(),
                    leaf_count: 2,
                    invitation_transition_id: None,
                    invited_by_did: None,
                    invited_by_device_id: None,
                },
            ],
            leaves: vec![
                ChannelRosterLeaf {
                    user_did: alice.to_string(),
                    device_id: "dev-alice-1".to_string(),
                    leaf_origin: "member".to_string(),
                    key_id: "kid-a".to_string(),
                    device_status: "active".to_string(),
                    is_dormant: false,
                },
                ChannelRosterLeaf {
                    user_did: bob.to_string(),
                    device_id: "dev-bob-old".to_string(),
                    leaf_origin: "member".to_string(),
                    key_id: "kid-b-old".to_string(),
                    device_status: "dormant".to_string(),
                    is_dormant: true,
                },
            ],
            next_cursor: Some("p2".to_string()),
        };

        view.update_in(visual_cx, |inspector, _window, cx| {
            inspector
                .apply_roster_page_for_test(page1, false, cx)
                .expect("apply page 1");
            assert_eq!(inspector.members().len(), 2);
            assert!(inspector.roster_pagination().has_more());
            assert_eq!(inspector.roster_pagination().roster_version, Some(10));
            assert_eq!(inspector.roster_pagination().total_member_count, Some(64));
            assert_eq!(inspector.roster_pagination().dormant_count_for(bob), 1);
            assert_eq!(inspector.roster_pagination().total_dormant_leaves, 1);

            // >50 members => effective notification mode defaults to Mentions.
            assert_eq!(
                AppStores::global(cx)
                    .workspaces
                    .read(cx)
                    .effective_notification_mode("convo-channel-w2", 64),
                ChannelNotificationMode::Mentions
            );
        });
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("inspector-d1-verification-status")
                .is_some(),
            "D-1 verification row must render in security card"
        );
        assert!(
            visual_cx
                .debug_bounds("inspector-channel-notify-picker")
                .is_some(),
            "per-channel notification mode picker must render"
        );
        assert!(
            visual_cx
                .debug_bounds("inspector-members-load-more")
                .is_some(),
            "Load more button must render while next_cursor is present"
        );
        assert!(
            visual_cx
                .debug_bounds("inspector-dormant-summary-chip")
                .is_some(),
            "dormant summary chip must render when dormant leaves exist"
        );

        // 2. Append Page 2 on same rosterVersion=10 -> accumulates Carol and clears next_cursor.
        let page2 = PaginatedRosterPage {
            conversation_id: "convo-channel-w2".to_string(),
            roster_version: 10,
            roster_hash: vec![0xaa; 32],
            member_count: 64,
            leaf_count: 80,
            participants: vec![ChannelRosterParticipant {
                user_did: carol.to_string(),
                role: "member".to_string(),
                status: "active".to_string(),
                leaf_count: 1,
                invitation_transition_id: None,
                invited_by_did: None,
                invited_by_device_id: None,
            }],
            leaves: vec![],
            next_cursor: None,
        };
        view.update_in(visual_cx, |inspector, _window, cx| {
            inspector
                .apply_roster_page_for_test(page2, true, cx)
                .expect("apply page 2");
            assert_eq!(inspector.members().len(), 3);
            assert!(!inspector.roster_pagination().has_more());
        });
        visual_cx.refresh().unwrap();

        // 3. HTTP 409 SnapshotChanged restarts pagination cleanly from page 1!
        view.update_in(visual_cx, |inspector, _window, cx| {
            assert!(inspector.handle_snapshot_changed_for_test(
                "catbird-error:retry:Invalid state: SnapshotChanged",
                cx
            ));
            assert_eq!(inspector.roster_pagination().snapshot_restarts, 1);
            assert!(inspector.roster_pagination().snapshot_restarted_notice);
            assert!(inspector.roster_pagination().roster_version.is_none());
            assert!(inspector.members().is_empty());

            // Switching channel notification mode updates WorkspaceStore cleanly.
            update_channel_notification_mode(
                "convo-channel-w2".to_string(),
                ChannelNotificationMode::Muted,
                cx,
            );
            assert_eq!(
                AppStores::global(cx)
                    .workspaces
                    .read(cx)
                    .effective_notification_mode("convo-channel-w2", 64),
                ChannelNotificationMode::Muted
            );
            assert!(
                AppStores::global(cx)
                    .prefs
                    .read(cx)
                    .is_muted("convo-channel-w2")
            );
        });
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("inspector-roster-snapshot-restarted")
                .is_some(),
            "SnapshotChanged restart banner must render"
        );
    }

    #[gpui::test]
    async fn inspector_renders_wave3_archive_visibility_scrollback_source_and_wave4_od1c_controls(
        cx: &mut TestAppContext,
    ) {
        use crate::state::workspaces::ChannelScrollbackStatus;
        use catmos_desktop_core::{
            ChannelAuthOutageState, ChannelEraStateDto, ChannelHistoryPolicy, WorkspaceBinding,
        };

        cx.executor().allow_parking();
        let _engine = seed_inspector_stores(cx);
        let alice = "did:plc:alice0000000000000000001";

        cx.update(|cx| {
            let stores = AppStores::global(cx).clone();
            stores.conversations.update(cx, |convos, cx| {
                convos.set_conversations(
                    vec![Conversation {
                        id: "convo-channel-w34".to_string(),
                        group_id: "channel-grp-w34".to_string(),
                        display_name: "#archive-ops".to_string(),
                        description: Some("Wave 3+4 inspector channel".to_string()),
                        members: vec![alice.to_string()],
                        last_message: None,
                        last_message_at: None,
                        unread_count: 0,
                        is_group: true,
                        avatar_data_url: None,
                        conversation_kind: Some("channel".to_string()),
                        workspace_binding: Some(WorkspaceBinding {
                            group_did: "did:plc:grp000000000000000000001".to_string(),
                            channel_space_uri: "at:space/did:plc:grp000000000000000000001/blue.catbird.chat.channels/default".to_string(),
                            channel_rkey: "3lcharchive01".to_string(),
                            channel_mode: "mls".to_string(),
                            history_policy: ChannelHistoryPolicy::Shared,
                            post_policy: ChannelPostPolicy::AllMembers,
                            predecessor_conversation_id: None,
                        }),
                        post_policy: Some(ChannelPostPolicy::AllMembers),
                    }],
                    cx,
                );
                convos.select(Some("convo-channel-w34".to_string()), cx);
            });
            stores.workspaces.update(cx, |ws, cx| {
                ws.set_od1c_enforcement_enabled(true, cx);
                ws.set_channel_era_state(
                    "convo-channel-w34".to_string(),
                    ChannelEraStateDto {
                        conversation_id: "convo-channel-w34".to_string(),
                        generation: 1,
                        era_id: 2,
                        opening_epoch: 18,
                        history_visibility: ChannelHistoryVisibilityDto::RollingDays {
                            rolling_days: 30,
                        },
                        known_era_count: 3,
                        known_mode_a_epoch_count: 0,
                        era_archive_unavailable: false,
                    },
                    cx,
                );
                ws.set_channel_scrollback_status(
                    "convo-channel-w34".to_string(),
                    ChannelScrollbackStatus {
                        source: ChannelScrollbackSource::ArchiveIndexer,
                        last_loaded_count: 25,
                        rejected_item_count: 0,
                        fallback_reason: None,
                        recovered_era_links: 2,
                        witness_recovered_count: 1,
                        has_more: true,
                        next_before_seq: Some(100),
                    },
                    cx,
                );
                ws.set_channel_auth_outage(
                    "convo-channel-w34".to_string(),
                    ChannelAuthOutageState {
                        active: true,
                        group_did: Some("did:plc:grp000000000000000000001".to_string()),
                        channel_space_uri: Some(
                            "at:space/did:plc:grp000000000000000000001/blue.catbird.chat.channels/default"
                                .to_string(),
                        ),
                        stale_grace_expires_at: Some(chrono::Utc::now().timestamp_millis() + 600_000),
                        retry_after_seconds: None,
                        message: None,
                    },
                    cx,
                );
            });
        });

        let (_view, visual_cx) = cx.add_window_view(|window, cx| {
            ConversationInspectorView::new_with_auto_load(window, cx, false)
        });
        visual_cx.refresh().unwrap();

        assert!(
            visual_cx
                .debug_bounds("inspector-channel-archive-card")
                .is_some(),
            "Wave 3 channel archive card must render in inspector"
        );
        assert!(
            visual_cx
                .debug_bounds("inspector-history-visibility-picker")
                .is_some(),
            "Wave 3 historyVisibility picker must render"
        );
        assert!(
            visual_cx
                .debug_bounds("inspector-scrollback-source-badge")
                .is_some(),
            "Wave 3 scrollback source indicator must render"
        );
        assert!(
            visual_cx.debug_bounds("inspector-od1c-card").is_some(),
            "Wave 4 OD-1C auth card must render"
        );
        assert!(
            visual_cx.debug_bounds("inspector-od1c-toggle").is_some(),
            "Wave 4 OD-1C toggle must render"
        );

        // Verify transparent shard fallback source state renders cleanly too.
        visual_cx.update(|_window, cx| {
            AppStores::global(cx)
                .workspaces
                .clone()
                .update(cx, |ws, cx| {
                    ws.set_channel_scrollback_status(
                        "convo-channel-w34".to_string(),
                        ChannelScrollbackStatus {
                            source: ChannelScrollbackSource::IndexerWithShardFallback,
                            last_loaded_count: 14,
                            rejected_item_count: 1,
                            fallback_reason: Some("seq gap at 88".to_string()),
                            recovered_era_links: 1,
                            witness_recovered_count: 2,
                            has_more: false,
                            next_before_seq: None,
                        },
                        cx,
                    );
                });
        });
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("inspector-scrollback-source-badge")
                .is_some(),
            "scrollback source badge must remain rendered after shard fallback"
        );
    }
}
