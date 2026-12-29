//! Conversation sidebar (`SidebarView`): search/filter, pinned section, unread
//! badges, mute indicators, avatars with Catbird-palette initials fallback,
//! `FollowsOnChat` quick-start list, New Conversation / Settings triggers, and
//! live WebSocket connection status indicator.

use std::collections::HashSet;
use std::sync::Arc;

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::{
    ChannelPostPolicy, ChannelRecordDto, Conversation, MemberRole, WorkspaceSummary,
    WsConnectionStatus,
};
use gpui::{
    App, AppContext, BoxShadow, Context, Entity, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, WindowControlArea, div, point,
    prelude::FluentBuilder as _, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};

use crate::assets::{CatmosIcon, catbird_brand_mark, catmos_icon};
use crate::audio::AudioPlayerController;
use crate::runtime;
use crate::state::auth::begin_group_member_signin_flow;
use crate::state::conversations::{extract_message_preview, refresh_conversations};
use crate::state::messages::load_conversation_messages;
use crate::state::profiles::fetch_profiles_if_missing;
use crate::state::ui::WorkspaceModalTab;
use crate::state::workspaces::{
    GroupSessionChatState, is_byo_workspace_host, is_role_gated_channel, join_workspace_channel,
    refresh_workspaces, select_channel_and_load, workspace_host_label,
};
use crate::state::{ActiveModal, AppStores, SettingsTab, ToastKind};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{
    ChatImageCache, PUBLIC_APPVIEW_URL, format_sidebar_time, render_avatar_badge,
    validate_avatar_url, with_alpha,
};
use crate::views::panels::render_keycap;

type SelectConversationCallback = Arc<dyn Fn(String, &mut Window, &mut App)>;

/// Bluesky follow who is already opted into Catbird Chat (`FollowsOnChat`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowProfile {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

impl FollowProfile {
    pub fn display_label(&self) -> String {
        self.display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("@{}", self.handle.trim_start_matches('@')))
    }
}

fn normalize_did_key(did: &str) -> String {
    let bare = did.split('#').next().unwrap_or(did).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

/// Resolves the peer DID for a 1:1 DM conversation (excluding the signed-in user).
pub fn dm_peer_did<'a>(convo: &'a Conversation, own_did: Option<&str>) -> Option<&'a str> {
    if convo.is_group {
        return None;
    }
    let own_norm = own_did.map(normalize_did_key);
    convo
        .members
        .iter()
        .find(|m| {
            let norm = normalize_did_key(m);
            own_norm.as_deref() != Some(norm.as_str())
        })
        .map(String::as_str)
        .or_else(|| convo.members.first().map(String::as_str))
}

/// Resolves the human-readable title of a conversation using [`ProfileStore`] for 1:1 DMs.
pub fn resolve_conversation_title(convo: &Conversation, cx: &App) -> String {
    let stores = AppStores::global(cx);
    let own_did = stores.auth.read(cx).current_did();
    if let Some(peer) = dm_peer_did(convo, own_did) {
        let label = stores.profiles.read(cx).display_label(peer);
        if label != peer {
            return label;
        }
    }
    let trimmed = convo.display_name.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if let Some(peer) = dm_peer_did(convo, own_did) {
        return peer.to_string();
    }
    convo.id.clone()
}

/// Conversation sidebar view hosted in the left pane of the Catmos workspace.
pub struct SidebarView {
    search_input: Entity<InputState>,
    unread_only: bool,
    search_cursor: Option<String>,
    scroll: ScrollHandle,
    media_cache: ChatImageCache,
    follows_on_chat: Vec<FollowProfile>,
    follows_loading: bool,
    follows_error: Option<String>,
    follows_loaded_for_did: Option<String>,
    starting_dm_did: Option<String>,
    context_menu_convo_id: Option<String>,
    workspace_menu_open: bool,
    on_select_conversation: Option<SelectConversationCallback>,
    _follows_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SidebarView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find chats"));
        let media_cache = ChatImageCache::global_or_init(cx);
        let stores = AppStores::global(cx).clone();

        let convos_sub = cx.observe(&stores.conversations, |this, _, cx| {
            this.queue_member_profiles(cx);
            cx.notify();
        });
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let profiles_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());
        let workspaces_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());
        let mut account = stores.auth.read(cx).current_did().map(str::to_owned);
        let auth_sub = cx.observe_in(&stores.auth, window, move |this, auth, window, cx| {
            let current = auth.read(cx).current_did();
            if current != account.as_deref() {
                account = current.map(str::to_owned);
                this.set_unread_only(false, cx);
                this.clear_filter(window, cx);
            }
            this.maybe_load_follows(cx);
            cx.notify();
        });
        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.reset_cursor();
                    let query = state.read(cx).value().to_string();
                    let conversations = AppStores::global(cx).conversations.clone();
                    conversations.update(cx, |store, cx| store.set_filter_query(query, cx));
                }
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => {
                    if !state.read(cx).is_composing() {
                        let (pinned, other) = this.visible_conversations(cx);
                        if let Some(id) = this.highlighted(&pinned, &other, window, cx) {
                            this.select_conversation(id.to_owned(), window, cx);
                        }
                    }
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            },
        );

        let mut view = Self {
            search_input,
            unread_only: false,
            search_cursor: None,
            scroll: ScrollHandle::new(),
            media_cache,
            follows_on_chat: Vec::new(),
            follows_loading: false,
            follows_error: None,
            follows_loaded_for_did: None,
            starting_dm_did: None,
            context_menu_convo_id: None,
            workspace_menu_open: false,
            on_select_conversation: None,
            _follows_task: None,
            _subscriptions: vec![
                convos_sub,
                prefs_sub,
                profiles_sub,
                workspaces_sub,
                auth_sub,
                search_sub,
            ],
        };
        view.queue_member_profiles(cx);
        view.maybe_load_follows(cx);
        view
    }

    pub fn on_select_conversation(
        mut self,
        callback: impl Fn(String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select_conversation = Some(Arc::new(callback));
        self
    }

    pub fn set_filter_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_cursor();
        self.search_input.update(cx, |state, cx| {
            state.set_value(query, window, cx);
        });
        let conversations = AppStores::global(cx).conversations.clone();
        conversations.update(cx, |store, cx| {
            store.set_filter_query(query.to_string(), cx)
        });
        cx.notify();
    }

    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_filter_query("", window, cx);
    }

    fn reset_cursor(&mut self) {
        self.search_cursor = None;
        self.scroll.set_offset(Default::default());
    }

    pub(crate) fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    pub(crate) fn toggle_unread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_unread_only(!self.unread_only, cx);
        self.search_input
            .update(cx, |input, cx| input.focus(window, cx));
    }

    fn highlighted<'a>(
        &self,
        pinned: &'a [Conversation],
        other: &'a [Conversation],
        window: &Window,
        cx: &App,
    ) -> Option<&'a str> {
        let input = self.search_input.read(cx);
        if !input.focus_handle(cx).is_focused(window)
            || (!self.unread_only
                && input.value().trim().is_empty()
                && self.search_cursor.is_none())
        {
            return None;
        }
        let mut results = pinned.iter().chain(other);
        results
            .find(|c| Some(c.id.as_str()) == self.search_cursor.as_deref())
            .or_else(|| pinned.first().or_else(|| other.first()))
            .map(|c| c.id.as_str())
    }

    fn search_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let input = self.search_input.read(cx);
        if input.is_composing() || key.modifiers.modified() {
            return;
        }
        match key.key.as_str() {
            "escape" => {
                let empty = input.value().is_empty();
                cx.stop_propagation();
                if empty {
                    self.search_cursor = None;
                    window.blur(cx);
                } else {
                    self.clear_filter(window, cx);
                }
            }
            "up" | "down" => {
                cx.stop_propagation();
                let (pinned, other) = self.visible_conversations(cx);
                let len = pinned.len() + other.len();
                if len == 0 {
                    return;
                }
                let current = self
                    .highlighted(&pinned, &other, window, cx)
                    .and_then(|id| pinned.iter().chain(&other).position(|c| c.id == id));
                let next = match current {
                    Some(i) if key.key == "up" => i.saturating_sub(1),
                    Some(i) => (i + 1).min(len - 1),
                    None => 0,
                };
                self.search_cursor = pinned.iter().chain(&other).nth(next).map(|c| c.id.clone());
                // The scroll container also includes the error banner and section headings.
                let banner = AppStores::global(cx).conversations.read(cx).error.is_some();
                let headings = if pinned.is_empty() {
                    0
                } else if next < pinned.len() {
                    1
                } else {
                    2
                };
                self.scroll
                    .scroll_to_item(next + headings + usize::from(banner));
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn set_follows_on_chat_for_test(
        &mut self,
        follows: Vec<FollowProfile>,
        cx: &mut Context<Self>,
    ) {
        self._follows_task = None;
        self.follows_loaded_for_did = AppStores::global(cx)
            .auth
            .read(cx)
            .current_did()
            .map(ToOwned::to_owned);
        self.follows_on_chat = follows;
        self.follows_loading = false;
        self.follows_error = None;
        cx.notify();
    }

    pub fn follows_loaded_for_did(&self) -> Option<&str> {
        self.follows_loaded_for_did.as_deref()
    }

    pub fn follows_on_chat(&self) -> &[FollowProfile] {
        &self.follows_on_chat
    }

    /// Returns `(pinned, unpinned)` after applying search and the selected scope.
    pub fn visible_conversations(&self, cx: &App) -> (Vec<Conversation>, Vec<Conversation>) {
        let (pinned, unpinned, _) = self.conversation_sections(cx);
        (pinned, unpinned)
    }

    fn set_unread_only(&mut self, unread_only: bool, cx: &mut Context<Self>) {
        self.reset_cursor();
        self.unread_only = unread_only;
        self.context_menu_convo_id = None;
        cx.notify();
    }

    fn conversation_sections(&self, cx: &App) -> (Vec<Conversation>, Vec<Conversation>, usize) {
        let stores = AppStores::global(cx);
        let convos = stores.conversations.read(cx);
        let prefs = stores.prefs.read(cx);
        let profiles = stores.profiles.read(cx);
        let workspaces = stores.workspaces.read(cx);
        let query = convos.filter_query.trim().to_ascii_lowercase();

        let mut unread_chats = 0;
        let mut pinned = Vec::new();
        let mut unpinned = Vec::new();

        for convo in &convos.items {
            if workspaces.is_channel_conversation(convo) {
                continue;
            }
            if !query.is_empty() {
                let title = resolve_conversation_title(convo, cx).to_ascii_lowercase();
                let preview = convo
                    .last_message
                    .as_deref()
                    .map(|s| extract_message_preview(Some(s)).to_ascii_lowercase())
                    .unwrap_or_default();
                let member_match = convo.members.iter().any(|did| {
                    let norm = normalize_did_key(did);
                    if norm.to_ascii_lowercase().contains(&query) {
                        return true;
                    }
                    if let Some(p) = profiles.get(&norm) {
                        if p.handle.to_ascii_lowercase().contains(&query) {
                            return true;
                        }
                        if p.display_name
                            .as_deref()
                            .is_some_and(|n| n.to_ascii_lowercase().contains(&query))
                        {
                            return true;
                        }
                    }
                    false
                });
                if !title.contains(&query) && !preview.contains(&query) && !member_match {
                    continue;
                }
            }

            // Count matching conversations, including muted ones. The row badge
            // still reports individual messages.
            if convo.unread_count > 0 {
                unread_chats += 1;
            } else if self.unread_only {
                continue;
            }

            if prefs.is_pinned(&convo.id) {
                pinned.push(convo.clone());
            } else {
                unpinned.push(convo.clone());
            }
        }

        (pinned, unpinned, unread_chats)
    }

    /// Quick-start follows filtered by the current query and excluding users who already
    /// have an active 1:1 DM with the current account.
    pub fn quick_start_follows(&self, cx: &App) -> Vec<FollowProfile> {
        if self.unread_only {
            return Vec::new();
        }
        let stores = AppStores::global(cx);
        let convos = stores.conversations.read(cx);
        let own_did = stores.auth.read(cx).current_did();
        let query = convos.filter_query.trim().to_ascii_lowercase();

        let existing_dm_peers: HashSet<String> = convos
            .items
            .iter()
            .filter_map(|c| dm_peer_did(c, own_did))
            .map(normalize_did_key)
            .collect();

        self.follows_on_chat
            .iter()
            .filter(|f| {
                let norm = normalize_did_key(&f.did);
                if existing_dm_peers.contains(&norm) {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                f.handle.to_ascii_lowercase().contains(&query)
                    || f.display_name
                        .as_deref()
                        .is_some_and(|n| n.to_ascii_lowercase().contains(&query))
            })
            .cloned()
            .collect()
    }

    pub fn select_conversation(
        &mut self,
        conversation_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stores = AppStores::global(cx).clone();
        let previous = stores.conversations.read(cx).selected_id.clone();
        if previous.as_deref() != Some(conversation_id.as_str())
            && let Some(audio) = cx.try_global::<AudioPlayerController>()
        {
            audio.evict_on_conversation_switch();
        }

        stores.conversations.update(cx, |store, cx| {
            store.select(Some(conversation_id.clone()), cx);
        });
        load_conversation_messages(conversation_id.clone(), cx);

        // The offline demo seeds its own quarantine state.
        if !crate::demo::DemoMode::is_active(cx) {
            let engine = stores.engine.clone();
            let quarantine_entity = stores.quarantine.clone();
            let cid_for_q = conversation_id.clone();
            let q_task = runtime::spawn(
                cx,
                async move { engine.get_quarantine_state(cid_for_q).await },
            );
            cx.spawn(async move |_, cx| {
                if let Ok(Ok(state)) = q_task.await {
                    cx.update(|cx| {
                        quarantine_entity.update(cx, |q, cx| match state {
                            Some(view) => q.set_quarantine(conversation_id.clone(), view, cx),
                            None => q.clear_quarantine(&conversation_id, cx),
                        });
                    });
                }
            })
            .detach();
        }

        if let Some(cb) = self.on_select_conversation.clone() {
            let cid = stores
                .conversations
                .read(cx)
                .selected_id
                .clone()
                .unwrap_or_default();
            if !cid.is_empty() {
                cb(cid, window, cx);
            }
        }
        cx.notify();
    }

    pub fn toggle_pin(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        let prefs = AppStores::global(cx).prefs.clone();
        prefs.update(cx, |p, cx| {
            p.toggle_pin(conversation_id, cx);
        });
        cx.notify();
    }

    pub fn toggle_mute(&mut self, conversation_id: &str, cx: &mut Context<Self>) {
        let prefs = AppStores::global(cx).prefs.clone();
        prefs.update(cx, |p, cx| {
            p.toggle_mute(conversation_id, cx);
        });
        cx.notify();
    }

    pub fn open_new_conversation(&mut self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.open_modal(ActiveModal::NewConversation, cx));
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| {
            u.open_modal(ActiveModal::Settings(SettingsTab::Appearance), cx)
        });
    }

    pub fn open_command_palette(&mut self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.open_modal(ActiveModal::CommandPalette, cx));
    }

    pub fn start_dm_with_follow(
        &mut self,
        follow: FollowProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stores = AppStores::global(cx).clone();
        let own_did = stores.auth.read(cx).current_did();
        let target_norm = normalize_did_key(&follow.did);

        // Reuse existing 1:1 DM if present.
        if let Some(existing) = stores
            .conversations
            .read(cx)
            .items
            .iter()
            .find(|c| dm_peer_did(c, own_did).is_some_and(|p| normalize_did_key(p) == target_norm))
            .map(|c| c.id.clone())
        {
            self.select_conversation(existing, window, cx);
            return;
        }

        if self.starting_dm_did.is_some() {
            return;
        }
        self.starting_dm_did = Some(follow.did.clone());
        cx.notify();

        let engine = stores.engine.clone();
        let label = follow.display_label();
        let target_did = follow.did.clone();
        let task = runtime::spawn(cx, async move {
            engine.create_group(label, vec![target_did], None).await
        });

        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |view, cx| {
                    view.starting_dm_did = None;
                    match result {
                        Ok(Ok(convo)) => {
                            let new_id = convo.id.clone();
                            let conversations = AppStores::global(cx).conversations.clone();
                            conversations.update(cx, |store, cx| {
                                let mut items = store.items.clone();
                                items.push(convo);
                                store.set_conversations(items, cx);
                            });
                            view.select_conversation(new_id, window, cx);
                            refresh_conversations(cx);
                        }
                        Ok(Err(err)) => {
                            let ui = AppStores::global(cx).ui.clone();
                            ui.update(cx, |u, cx| {
                                u.push_toast(
                                    format!("Could not start conversation: {err}"),
                                    ToastKind::Error,
                                    cx,
                                );
                            });
                        }
                        Err(join_err) => {
                            let ui = AppStores::global(cx).ui.clone();
                            ui.update(cx, |u, cx| {
                                u.push_toast(
                                    format!("Start conversation cancelled: {join_err}"),
                                    ToastKind::Error,
                                    cx,
                                );
                            });
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub fn trigger_load_follows(&mut self, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        let Some(did) = stores.auth.read(cx).current_did().map(ToOwned::to_owned) else {
            return;
        };
        self.follows_loaded_for_did = Some(did.clone());
        self.follows_loading = true;
        self.follows_error = None;
        cx.notify();

        let engine = stores.engine.clone();
        let task = runtime::spawn(cx, async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .map_err(|e| e.to_string())?;
            let encoded_actor: String =
                url::form_urlencoded::byte_serialize(did.as_bytes()).collect();
            let url = format!(
                "{PUBLIC_APPVIEW_URL}/xrpc/app.bsky.graph.getFollows?actor={encoded_actor}&limit=50"
            );
            let resp = client
                .get(&url)
                .send()
                .await
                .map_err(|e| format!("Could not load follows: {e}"))?;
            if !resp.status().is_success() {
                return Err(format!("Follows lookup failed (HTTP {})", resp.status()));
            }
            let json: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| format!("Invalid follows payload: {e}"))?;
            let mut follows: Vec<FollowProfile> = json
                .get("follows")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let did = item.get("did")?.as_str()?.trim();
                    if did.is_empty() {
                        return None;
                    }
                    let handle = item
                        .get("handle")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(did);
                    let display_name = item
                        .get("displayName")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    let avatar = item
                        .get("avatar")
                        .and_then(|v| v.as_str())
                        .and_then(validate_avatar_url);
                    Some(FollowProfile {
                        did: did.to_string(),
                        handle: handle.to_string(),
                        display_name,
                        avatar,
                    })
                })
                .collect();

            if follows.is_empty() {
                return Ok(Vec::new());
            }

            let all_dids: Vec<String> = follows.iter().map(|f| f.did.clone()).collect();
            let statuses = engine.check_opt_in_status(all_dids).await?;
            let opted_in: HashSet<String> = statuses
                .into_iter()
                .filter(|s| s.opted_in)
                .map(|s| normalize_did_key(&s.did))
                .collect();

            follows.retain(|f| opted_in.contains(&normalize_did_key(&f.did)));
            Ok::<_, String>(follows)
        });

        self._follows_task = Some(cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.follows_loading = false;
                match outcome {
                    Ok(Ok(list)) => {
                        view.follows_on_chat = list;
                        view.follows_error = None;
                    }
                    Ok(Err(err)) => {
                        view.follows_error = Some(err);
                    }
                    Err(_) => {
                        view.follows_error = None;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn maybe_load_follows(&mut self, cx: &mut Context<Self>) {
        let current_did = AppStores::global(cx)
            .auth
            .read(cx)
            .current_did()
            .map(ToOwned::to_owned);
        if current_did.is_none() {
            self.follows_loaded_for_did = None;
            self.follows_on_chat.clear();
            self.follows_error = None;
            self.follows_loading = false;
            self._follows_task = None;
            return;
        }
        if crate::demo::DemoMode::is_active(cx) {
            self.follows_loaded_for_did = current_did;
            self.follows_loading = false;
            self.follows_error = None;
            self._follows_task = None;
            self.follows_on_chat = vec![
                FollowProfile {
                    did: "did:plc:demo00000000000000000004".to_string(),
                    handle: "carol.bsky.social".to_string(),
                    display_name: Some("Carol".to_string()),
                    avatar: None,
                },
                FollowProfile {
                    did: "did:plc:demo00000000000000000005".to_string(),
                    handle: "dave.catbird.blue".to_string(),
                    display_name: Some("Dave".to_string()),
                    avatar: None,
                },
            ];
            return;
        }
        if current_did != self.follows_loaded_for_did {
            self.trigger_load_follows(cx);
        }
    }

    fn queue_member_profiles(&mut self, cx: &mut Context<Self>) {
        if crate::demo::DemoMode::is_active(cx) {
            return;
        }
        let stores = AppStores::global(cx);
        if !stores.auth.read(cx).is_authenticated() {
            return;
        }
        let dids: Vec<String> = stores
            .conversations
            .read(cx)
            .items
            .iter()
            .flat_map(|c| c.members.iter().cloned())
            .collect();
        if !dids.is_empty() {
            fetch_profiles_if_missing(dids, cx);
        }
    }

    fn render_conversation_row(
        &self,
        convo: &Conversation,
        is_selected: bool,
        is_pinned: bool,
        is_muted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let stores = AppStores::global(cx);
        let own_did = stores.auth.read(cx).current_did();
        let title = resolve_conversation_title(convo, cx);
        let peer = dm_peer_did(convo, own_did);
        let avatar_url = peer
            .and_then(|did| stores.profiles.read(cx).get(did))
            .and_then(|p| p.avatar.clone());
        let avatar_img = self.media_cache.avatar_for(
            avatar_url.as_deref().or(convo.avatar_data_url.as_deref()),
            window,
            cx,
        );

        let time_label = convo
            .last_message_at
            .as_deref()
            .map(format_sidebar_time)
            .unwrap_or_default();
        let preview = convo
            .last_message
            .as_deref()
            .map(|s| extract_message_preview(Some(s)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if convo.is_group {
                    format!("{} members", convo.members.len())
                } else {
                    "Encrypted conversation".to_string()
                }
            });

        let hover_bg = theme.hover_surface();
        let active_bg = theme.active_row_glass();
        let hairline = theme.hairline_subtle();
        let pill_bg = theme.floating_pill_bg();
        let seed = peer.unwrap_or(&convo.id);
        let convo_id_select = convo.id.clone();
        let convo_id_ctx = convo.id.clone();
        let convo_id_pin = convo.id.clone();
        let convo_id_mute = convo.id.clone();
        let convo_id_ctx_pin = convo.id.clone();
        let convo_id_ctx_mute = convo.id.clone();
        let show_ctx_actions = self.context_menu_convo_id.as_deref() == Some(convo.id.as_str());
        let unread_count = convo.unread_count;
        let unread_text = if unread_count > 99 {
            "99+".to_string()
        } else {
            unread_count.to_string()
        };

        div()
            .id(SharedString::from(format!("sidebar-convo-{}", convo.id)))
            .role(gpui::Role::Button)
            .aria_label(title.clone())
            .when(unread_count > 0, |el| {
                el.aria_description(format!("{unread_count} unread"))
            })
            .when(
                is_selected
                    && self
                        .search_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window),
                |el| el.aria_active_descendant(),
            )
            .debug_selector(|| format!("sidebar-convo-{}", convo.id))
            .flex()
            .flex_col()
            .gap(theme.space_1())
            .w_full()
            .min_h(theme.min_hit_target())
            .flex_shrink_0()
            .px(theme.space_3())
            .py(if is_pinned { px(8.0) } else { px(4.0) })
            .rounded_xl()
            .when(is_selected, |el| el.bg(active_bg))
            .when(!is_selected, |el| el.hover(move |s| s.bg(hover_bg)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _ev, window, cx| {
                this.context_menu_convo_id = None;
                this.select_conversation(convo_id_select.clone(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _ev, _w, cx| {
                    if this.context_menu_convo_id.as_deref() == Some(convo_id_ctx.as_str()) {
                        this.context_menu_convo_id = None;
                    } else {
                        this.context_menu_convo_id = Some(convo_id_ctx.clone());
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_3())
                    .w_full()
                    .child(render_avatar_badge(
                        avatar_img,
                        &title,
                        seed,
                        theme.tokens.control.avatar.md,
                        &theme,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(theme.space_2())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(theme.font_size_body())
                                            .line_height(px(19.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child(title),
                                    )
                                    .when(!time_label.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(11.0))
                                                .text_color(if unread_count > 0 && !is_muted {
                                                    c.accent_text
                                                } else {
                                                    c.text_secondary
                                                })
                                                .child(time_label),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(theme.space_2())
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(theme.font_size_caption())
                                            .line_height(px(17.0))
                                            .text_color(c.text_secondary)
                                            .child(preview),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(is_pinned, |el| {
                                                el.child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "sidebar-unpin-{}",
                                                            convo.id
                                                        )))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .w(px(20.0))
                                                        .h(px(20.0))
                                                        .rounded_full()
                                                        .cursor_pointer()
                                                        .hover(move |s| s.bg(hover_bg))
                                                        .on_click(cx.listener(
                                                            move |this, _ev, _w, cx| {
                                                                cx.stop_propagation();
                                                                this.toggle_pin(&convo_id_pin, cx);
                                                            },
                                                        ))
                                                        .child(catmos_icon(
                                                            CatmosIcon::Pin,
                                                            12.0,
                                                            c.accent_text,
                                                        )),
                                                )
                                            })
                                            .when(is_muted, |el| {
                                                el.child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "sidebar-unmute-{}",
                                                            convo.id
                                                        )))
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .w(px(20.0))
                                                        .h(px(20.0))
                                                        .rounded_full()
                                                        .cursor_pointer()
                                                        .hover(move |s| s.bg(hover_bg))
                                                        .on_click(cx.listener(
                                                            move |this, _ev, _w, cx| {
                                                                cx.stop_propagation();
                                                                this.toggle_mute(
                                                                    &convo_id_mute,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .child(catmos_icon(
                                                            CatmosIcon::BellOff,
                                                            12.0,
                                                            c.text_secondary,
                                                        )),
                                                )
                                            })
                                            .when(unread_count > 0, |el| {
                                                el.child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .min_w(px(20.0))
                                                        .h(px(20.0))
                                                        .px(px(6.0))
                                                        .rounded_full()
                                                        .bg(if is_muted {
                                                            hover_bg
                                                        } else {
                                                            c.accent
                                                        })
                                                        .text_color(if is_muted {
                                                            c.text_secondary
                                                        } else {
                                                            c.on_accent
                                                        })
                                                        .text_size(px(11.0))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(unread_text),
                                                )
                                            }),
                                    ),
                            ),
                    ),
            )
            .when(show_ctx_actions, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_2())
                        .pt(theme.space_1())
                        .pl(px(theme.tokens.control.avatar.md + theme.tokens.space.s3))
                        .child(
                            div()
                                .id(SharedString::from(format!("sidebar-ctx-pin-{}", convo.id)))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded_full()
                                .bg(pill_bg)
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.toggle_pin(&convo_id_ctx_pin, cx);
                                    this.context_menu_convo_id = None;
                                }))
                                .child(catmos_icon(CatmosIcon::Pin, 12.0, c.accent_text))
                                .child(if is_pinned { "Unpin" } else { "Pin" }),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("sidebar-ctx-mute-{}", convo.id)))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded_full()
                                .bg(pill_bg)
                                .border_1()
                                .border_color(hairline)
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    cx.stop_propagation();
                                    this.toggle_mute(&convo_id_ctx_mute, cx);
                                    this.context_menu_convo_id = None;
                                }))
                                .child(catmos_icon(
                                    if is_muted {
                                        CatmosIcon::Bell
                                    } else {
                                        CatmosIcon::BellOff
                                    },
                                    12.0,
                                    c.text_secondary,
                                ))
                                .child(if is_muted { "Unmute" } else { "Mute" }),
                        ),
                )
            })
    }

    fn render_scope(&self, unread_chats: usize, cx: &Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx);
        let c = theme.colors;
        let hover = theme.hover_surface();
        let button = |id: &'static str, label: &'static str, unread: bool| {
            let selected = self.unread_only == unread;
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap(theme.space_1())
                .h(px(28.0))
                .rounded_full()
                .cursor_pointer()
                .text_size(theme.font_size_caption())
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if selected {
                    c.text_primary
                } else {
                    c.text_secondary
                })
                .when(selected, |el| el.bg(theme.active_row_glass()))
                .when(!selected, |el| el.hover(move |s| s.bg(hover)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_unread_only(unread, cx)))
                .child(label)
                .when(unread && unread_chats > 0, |el| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .min_w(px(17.0))
                            .h(px(17.0))
                            .px(px(5.0))
                            .rounded_full()
                            .bg(c.accent)
                            .text_color(c.on_accent)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(if unread_chats > 99 {
                                "99+".to_owned()
                            } else {
                                unread_chats.to_string()
                            }),
                    )
                })
        };
        div()
            .flex()
            .flex_shrink_0()
            .mx(px(14.0))
            .mt(theme.space_1())
            .p(px(2.0))
            .rounded_full()
            .bg(theme.floating_pill_bg())
            .child(button("sidebar-all", "All chats", false))
            .child(button("sidebar-unread", "Unread", true))
    }

    fn render_connection_footer(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx);
        let c = theme.colors;
        let status = AppStores::global(cx)
            .conversations
            .read(cx)
            .connection_status
            .clone();

        let demo = crate::demo::DemoMode::is_active(cx);
        let (indicator, label): (gpui::AnyElement, String) = match status {
            _ if demo => (
                catmos_icon(CatmosIcon::WifiOff, 13.0, c.text_secondary).into_any_element(),
                "Sample chat · offline".to_string(),
            ),
            WsConnectionStatus::Connected => {
                let glow = vec![BoxShadow {
                    color: with_alpha(c.success, 0.45),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(1.0),
                    inset: false,
                }];
                (
                    div()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded_full()
                        .bg(c.success)
                        .shadow(glow)
                        .into_any_element(),
                    "Live encrypted stream".to_string(),
                )
            }
            WsConnectionStatus::Connecting => (
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded_full()
                    .bg(c.warning)
                    .into_any_element(),
                "Connecting…".to_string(),
            ),
            WsConnectionStatus::Reconnecting {
                attempt,
                retry_in_secs,
            } => (
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded_full()
                    .bg(c.warning)
                    .into_any_element(),
                format!("Reconnecting (#{attempt}, {retry_in_secs}s)…"),
            ),
            WsConnectionStatus::RateLimited { retry_in_secs } => (
                catmos_icon(CatmosIcon::AlertTriangle, 13.0, c.danger).into_any_element(),
                format!("Rate limited ({retry_in_secs}s)"),
            ),
            WsConnectionStatus::Disconnected => (
                catmos_icon(CatmosIcon::WifiOff, 13.0, c.text_secondary).into_any_element(),
                "Offline".to_string(),
            ),
        };

        div()
            .id("sidebar-connection-status")
            .when(demo, |el| {
                el.role(gpui::Role::Status).aria_label(label.clone())
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(theme.space_2())
            .w_full()
            .px(theme.space_4())
            .py(px(10.0))
            .border_t_1()
            .border_color(theme.hairline_subtle())
            .child(indicator)
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(c.text_secondary)
                    .child(label),
            )
    }

    fn channel_leading_icon(channel: &ChannelRecordDto) -> CatmosIcon {
        if channel.archived {
            CatmosIcon::Archive
        } else if is_role_gated_channel(channel) {
            CatmosIcon::Lock
        } else if channel.post_policy != ChannelPostPolicy::AllMembers {
            CatmosIcon::Megaphone
        } else {
            CatmosIcon::Hash
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_workspace_channel_row(
        &self,
        ws: &WorkspaceSummary,
        channel: &ChannelRecordDto,
        is_selected: bool,
        is_joined: bool,
        unread: u32,
        mentions: u32,
        is_muted: bool,
        notification_mode: catmos_desktop_core::ChannelNotificationMode,
        is_joining: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();
        let icon = Self::channel_leading_icon(channel);
        let group_did = ws.group_did.clone();
        let host_origin = ws.host_origin.clone();
        let host_did = ws.host_did.clone();
        let convo_id = channel.conversation_id.clone();
        let channel_for_join = channel.clone();
        let on_select = self.on_select_conversation.clone();

        let text_color = if is_selected {
            c.text_primary
        } else if channel.archived || is_muted {
            c.text_secondary
        } else if unread > 0 || mentions > 0 {
            c.text_primary
        } else {
            c.text_secondary
        };
        let icon_color = if is_selected {
            c.accent_text
        } else if channel.archived || is_muted {
            c.text_secondary
        } else if channel.post_policy != ChannelPostPolicy::AllMembers {
            c.warning
        } else {
            c.text_secondary
        };

        let channel_debug_id = format!("sidebar-channel-{}", channel.conversation_id);
        let mut row = div()
            .id(SharedString::from(channel_debug_id.clone()))
            .debug_selector(move || channel_debug_id.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .min_h(px(34.0))
            .px(px(10.0))
            .py(px(5.0))
            .rounded(theme.radius_sm())
            .when(is_selected, |el| el.bg(active_glass))
            .when(!is_selected, move |el| el.hover(move |s| s.bg(hover_bg)))
            .cursor_pointer()
            .on_click(cx.listener(move |_this, _ev, window, cx| {
                if is_joined {
                    select_channel_and_load(group_did.clone(), convo_id.clone(), cx);
                    if let Some(cb) = on_select.clone() {
                        cb(convo_id.clone(), window, cx);
                    }
                } else {
                    join_workspace_channel(
                        group_did.clone(),
                        host_origin.clone(),
                        host_did.clone(),
                        channel_for_join.clone(),
                        cx,
                    );
                }
            }))
            .child(catmos_icon(icon, 15.0, icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(theme.font_size_body())
                    .font_weight(if is_selected || (unread > 0 && !is_muted) {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(text_color)
                    .child(channel.name.clone()),
            );

        if is_muted || notification_mode == catmos_desktop_core::ChannelNotificationMode::Muted {
            row = row.child(catmos_icon(CatmosIcon::BellOff, 12.0, c.text_secondary));
        } else if notification_mode == catmos_desktop_core::ChannelNotificationMode::Mentions {
            row = row.child(
                div()
                    .px(px(4.0))
                    .py(px(1.0))
                    .rounded(theme.radius_xs())
                    .bg(theme.hover_surface())
                    .text_size(px(9.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_secondary)
                    .child("@"),
            );
        }

        if channel.archived {
            row = row.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(theme.radius_xs())
                    .bg(theme.hover_surface())
                    .text_size(px(10.0))
                    .text_color(c.text_secondary)
                    .child("Archived"),
            );
        }

        if !is_joined {
            row = row.child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded_full()
                    .bg(c.accent_soft)
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.accent_text)
                    .child(if is_joining { "Joining…" } else { "Join" }),
            );
        } else if mentions > 0 {
            row = row.child(
                div()
                    .min_w(px(18.0))
                    .h(px(18.0))
                    .px(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(c.danger)
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.on_accent)
                    .child(format!("@{mentions}")),
            );
        } else if unread > 0
            && !is_muted
            && notification_mode == catmos_desktop_core::ChannelNotificationMode::All
        {
            row = row.child(
                div()
                    .min_w(px(18.0))
                    .h(px(18.0))
                    .px(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(c.accent)
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.on_accent)
                    .child(if unread > 99 {
                        "99+".to_string()
                    } else {
                        unread.to_string()
                    }),
            );
        }

        row
    }

    fn render_workspace_sidebar(
        &self,
        group_did: &str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let top_left_padding = if cfg!(target_os = "macos") {
            px(20.0)
        } else {
            theme.space_3()
        };

        let stores = AppStores::global(cx).clone();
        let selected_convo_id = stores.conversations.read(cx).selected_id.clone();
        let joined_map: std::collections::HashMap<String, u32> = stores
            .conversations
            .read(cx)
            .items
            .iter()
            .map(|cv| (cv.id.clone(), cv.unread_count))
            .collect();
        let (
            ws_opt,
            unenabled_group,
            host_issue,
            active_group_session,
            group_session_chat_state,
            joining_id,
        ) = {
            let ws_store = stores.workspaces.read(cx);
            (
                ws_store.workspace_by_did(group_did).cloned(),
                ws_store.group_without_channels(group_did).cloned(),
                ws_store.host_issue_for(group_did).cloned(),
                ws_store.active_group_session.clone(),
                ws_store.group_session_chat_state,
                ws_store.joining_channel_id.clone(),
            )
        };
        let auth_group_handle = stores
            .auth
            .read(cx)
            .user
            .as_ref()
            .filter(|u| u.did == group_did)
            .map(|u| u.handle.clone());

        let Some(ws) = ws_opt else {
            // Group selected via "Acting as @group via @member" while `@member` is not yet signed
            // in on this device (or still verifying): keep Chat closed and prompt `@member`.
            if let Some((ref g_did, ref m_did)) = active_group_session
                && g_did == group_did
                && group_session_chat_state != GroupSessionChatState::Ready
            {
                let title = unenabled_group
                    .as_ref()
                    .map(|g| g.display_name.clone())
                    .or_else(|| auth_group_handle.clone().map(|h| format!("@{h}")))
                    .unwrap_or_else(|| "Atmosphere Group".to_string());
                let member_did_for_cta = m_did.clone();
                let checking =
                    group_session_chat_state == GroupSessionChatState::CheckingMemberSession;
                return div()
                    .id("sidebar-group-member-signin-prompt")
                    .debug_selector(|| "sidebar-group-member-signin-prompt".into())
                    .flex()
                    .flex_col()
                    .w_full()
                    .h_full()
                    .bg(theme.sidebar_glass_bg())
                    .border_r_1()
                    .border_color(hairline)
                    .text_color(c.text_primary)
                    .font_family(theme.primary_font_family())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .h(theme.chat_bar_height())
                            .pl(top_left_padding)
                            .pr(theme.space_3())
                            .border_b_1()
                            .border_color(hairline)
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p(theme.space_4())
                            .flex()
                            .flex_col()
                            .gap(theme.space_3())
                            .child(
                                div()
                                    .p(theme.space_3())
                                    .rounded(theme.radius_md())
                                    .bg(theme.floating_pill_bg())
                                    .border_1()
                                    .border_color(hairline)
                                    .flex()
                                    .flex_col()
                                    .gap(theme.space_2())
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(catmos_icon(
                                                CatmosIcon::Lock,
                                                14.0,
                                                c.accent_text,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(if checking {
                                                        "Checking member session…"
                                                    } else {
                                                        "Sign in to open encrypted chat"
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(if checking {
                                                format!(
                                                    "Verifying personal encrypted chat session for {m_did}…"
                                                )
                                            } else {
                                                format!(
                                                    "Encrypted chat uses your personal account ({m_did}), never the group account. Sign in as {m_did} on this device to view #channels."
                                                )
                                            }),
                                    )
                                    .when(!checking, |el| {
                                        el.child(
                                            div()
                                                .id("sidebar-group-member-signin-cta")
                                                .debug_selector(|| {
                                                    "sidebar-group-member-signin-cta".into()
                                                })
                                                .mt(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .min_h(px(36.0))
                                                .px(theme.space_3())
                                                .rounded(theme.radius_sm())
                                                .bg(c.accent)
                                                .text_size(theme.font_size_caption())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.on_accent)
                                                .cursor_pointer()
                                                .on_click(cx.listener(
                                                    move |_this, _ev, _w, cx| {
                                                        begin_group_member_signin_flow(
                                                            member_did_for_cta.clone(),
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .child("Sign in as member"),
                                        )
                                    }),
                            ),
                    )
                    .child(self.render_connection_footer(cx))
                    .into_any_element();
            }

            // Group selected (e.g. via "Acting as @group via @member") before channels are enabled.
            let title = unenabled_group
                .as_ref()
                .map(|g| g.display_name.clone())
                .unwrap_or_else(|| "Atmosphere Group".to_string());
            let is_admin = unenabled_group.as_ref().is_some_and(|g| g.viewer_is_admin);
            return div()
                .id("sidebar-workspace-unenabled")
                .flex()
                .flex_col()
                .w_full()
                .h_full()
                .bg(theme.sidebar_glass_bg())
                .border_r_1()
                .border_color(hairline)
                .text_color(c.text_primary)
                .font_family(theme.primary_font_family())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .h(theme.chat_bar_height())
                        .pl(top_left_padding)
                        .pr(theme.space_3())
                        .border_b_1()
                        .border_color(hairline)
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .p(theme.space_4())
                        .flex()
                        .flex_col()
                        .gap(theme.space_3())
                        .child(
                            div()
                                .p(theme.space_3())
                                .rounded(theme.radius_md())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .flex()
                                .flex_col()
                                .gap(theme.space_2())
                                .child(
                                    div()
                                        .text_size(theme.font_size_body())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Channels aren’t enabled yet"),
                                )
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.text_secondary)
                                        .child(if is_admin {
                                            "Initialize encrypted #channels on this Atmosphere Group in 1 tap."
                                        } else {
                                            "Ask a workspace admin to enable Catbird encrypted channels for this group."
                                        }),
                                )
                                .when(is_admin, |el| {
                                    el.child(
                                        div()
                                            .id("sidebar-enable-channels-cta")
                                            .mt(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .min_h(px(36.0))
                                            .px(theme.space_3())
                                            .rounded(theme.radius_sm())
                                            .bg(c.accent)
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.on_accent)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|_this, _ev, _w, cx| {
                                                let ui = AppStores::global(cx).ui.clone();
                                                ui.update(cx, |u, cx| {
                                                    u.open_modal(
                                                        ActiveModal::WorkspaceModal(
                                                            WorkspaceModalTab::EnableGroups,
                                                        ),
                                                        cx,
                                                    );
                                                });
                                            }))
                                            .child("Enable Channels"),
                                    )
                                }),
                        ),
                )
                .child(self.render_connection_footer(cx))
                .into_any_element();
        };

        let is_admin = ws.viewer_mls_role == MemberRole::Admin;
        let is_byo = is_byo_workspace_host(&ws.host_origin);
        let host_label = workspace_host_label(&ws.host_origin);
        let handle_copy = ws.handle.clone();

        let mut categories = ws.categories.clone();
        categories.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));

        let mut scroll_body = div()
            .id("sidebar-workspace-channels-scroll")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(10.0))
            .py(theme.space_2());

        if let Some((ref g_did, ref m_did)) = active_group_session
            && g_did == &ws.group_did
        {
            let short_member = if m_did.len() > 20 {
                format!("{}…", &m_did[..18])
            } else {
                m_did.clone()
            };
            scroll_body = scroll_body.child(
                div()
                    .id("sidebar-group-session-banner")
                    .px(theme.space_2())
                    .py(px(6.0))
                    .mb(px(4.0))
                    .rounded(theme.radius_sm())
                    .bg(c.accent_soft)
                    .border_1()
                    .border_color(with_alpha(c.accent, 0.35))
                    .text_size(px(11.0))
                    .text_color(c.accent_text)
                    .child(format!("Acting as @{} · MLS via {short_member}", ws.handle)),
            );
        }

        if let Some(issue) = host_issue {
            scroll_body = scroll_body.child(
                div()
                    .id("sidebar-workspace-host-unreachable")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(theme.space_2())
                    .py(px(6.0))
                    .mb(px(4.0))
                    .rounded(theme.radius_sm())
                    .bg(with_alpha(c.warning, 0.14))
                    .border_1()
                    .border_color(with_alpha(c.warning, 0.35))
                    .child(catmos_icon(CatmosIcon::WifiOff, 13.0, c.warning))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.0))
                            .text_color(c.text_primary)
                            .child(issue.message),
                    ),
            );
        }

        let mut categorized_ids: HashSet<String> = HashSet::new();
        for cat in &categories {
            let mut chs: Vec<&ChannelRecordDto> = ws
                .channels
                .iter()
                .filter(|ch| ch.category_rkey.as_deref() == Some(cat.rkey.as_str()))
                .collect();
            chs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
            for ch in &chs {
                categorized_ids.insert(ch.conversation_id.clone());
            }

            let collapsed = stores.workspaces.read(cx).is_category_collapsed(
                &ws.group_did,
                &cat.rkey,
                cat.collapsed_by_default,
            );
            let group_did_for_toggle = ws.group_did.clone();
            let cat_rkey_for_toggle = cat.rkey.clone();
            let cat_default = cat.collapsed_by_default;

            let cat_debug_id = format!("sidebar-category-header-{}", cat.rkey);
            scroll_body = scroll_body.child(
                div()
                    .id(SharedString::from(cat_debug_id.clone()))
                    .debug_selector(move || cat_debug_id.clone())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(6.0))
                    .pt(px(8.0))
                    .pb(px(3.0))
                    .rounded(theme.radius_xs())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |_this, _ev, _w, cx| {
                        let ws_entity = AppStores::global(cx).workspaces.clone();
                        ws_entity.update(cx, |store, cx| {
                            store.toggle_category_collapsed(
                                &group_did_for_toggle,
                                &cat_rkey_for_toggle,
                                cat_default,
                                cx,
                            );
                        });
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .child(catmos_icon(
                                if collapsed {
                                    CatmosIcon::ChevronRight
                                } else {
                                    CatmosIcon::ChevronDown
                                },
                                12.0,
                                c.text_secondary,
                            ))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(with_alpha(c.text_secondary, 0.9))
                                    .child(cat.name.to_uppercase()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(c.text_secondary)
                            .child(chs.len().to_string()),
                    ),
            );

            if !collapsed {
                for ch in chs {
                    let is_selected =
                        selected_convo_id.as_deref() == Some(ch.conversation_id.as_str());
                    let unread = joined_map.get(&ch.conversation_id).copied().unwrap_or(0);
                    let is_joined = joined_map.contains_key(&ch.conversation_id);
                    let notification_mode = stores
                        .workspaces
                        .read(cx)
                        .effective_notification_mode(&ch.conversation_id, ws.member_count);
                    let is_muted = stores.prefs.read(cx).is_muted(&ch.conversation_id)
                        || notification_mode == catmos_desktop_core::ChannelNotificationMode::Muted;
                    let mentions = stores
                        .workspaces
                        .read(cx)
                        .channel_mentions
                        .get(&ch.conversation_id)
                        .copied()
                        .unwrap_or(0);
                    let is_joining = joining_id.as_deref() == Some(ch.conversation_id.as_str());
                    scroll_body = scroll_body.child(self.render_workspace_channel_row(
                        &ws,
                        ch,
                        is_selected,
                        is_joined,
                        unread,
                        mentions,
                        is_muted,
                        notification_mode,
                        is_joining,
                        cx,
                    ));
                }
            }
        }

        // Uncategorized channels
        let mut uncategorized: Vec<&ChannelRecordDto> = ws
            .channels
            .iter()
            .filter(|ch| !categorized_ids.contains(&ch.conversation_id))
            .collect();
        uncategorized.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
        if !uncategorized.is_empty() {
            if !categories.is_empty() {
                scroll_body = scroll_body.child(
                    div()
                        .px(px(6.0))
                        .pt(px(8.0))
                        .pb(px(3.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(with_alpha(c.text_secondary, 0.85))
                        .child("CHANNELS"),
                );
            }
            for ch in uncategorized {
                let is_selected = selected_convo_id.as_deref() == Some(ch.conversation_id.as_str());
                let unread = joined_map.get(&ch.conversation_id).copied().unwrap_or(0);
                let is_joined = joined_map.contains_key(&ch.conversation_id);
                let notification_mode = stores
                    .workspaces
                    .read(cx)
                    .effective_notification_mode(&ch.conversation_id, ws.member_count);
                let is_muted = stores.prefs.read(cx).is_muted(&ch.conversation_id)
                    || notification_mode == catmos_desktop_core::ChannelNotificationMode::Muted;
                let mentions = stores
                    .workspaces
                    .read(cx)
                    .channel_mentions
                    .get(&ch.conversation_id)
                    .copied()
                    .unwrap_or(0);
                let is_joining = joining_id.as_deref() == Some(ch.conversation_id.as_str());
                scroll_body = scroll_body.child(self.render_workspace_channel_row(
                    &ws,
                    ch,
                    is_selected,
                    is_joined,
                    unread,
                    mentions,
                    is_muted,
                    notification_mode,
                    is_joining,
                    cx,
                ));
            }
        }

        // Workspace header + optional menu dropdown.
        let mut root = div()
            .id("sidebar-root")
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .bg(theme.sidebar_glass_bg())
            .border_r_1()
            .border_color(hairline)
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .id("sidebar-workspace-header")
                    .debug_selector(|| "sidebar-workspace-header".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .h(theme.chat_bar_height())
                    .flex_shrink_0()
                    .pl(top_left_padding)
                    .pr(px(8.0))
                    .border_b_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .id("sidebar-workspace-header-drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .flex_col()
                            .justify_center()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(5.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(14.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c.text_primary)
                                            .child(ws.display_name.clone()),
                                    )
                                    .when(is_byo, |el| {
                                        el.child(
                                            div()
                                                .id("sidebar-workspace-byo-badge")
                                                .debug_selector(|| {
                                                    "sidebar-workspace-byo-badge".into()
                                                })
                                                .flex_shrink_0()
                                                .px(px(5.0))
                                                .py(px(1.0))
                                                .rounded(theme.radius_xs())
                                                .bg(with_alpha(c.accent_text, 0.16))
                                                .text_size(px(9.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.accent_text)
                                                .child(host_label),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(11.0))
                                    .text_color(c.text_secondary)
                                    .child(format!("@{} · {} members", ws.handle, ws.member_count)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_shrink_0()
                            .when(is_admin, |el| {
                                el.child(
                                    div()
                                        .id("sidebar-workspace-new-channel")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(32.0))
                                        .h(px(32.0))
                                        .rounded_full()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(|_this, _ev, _w, cx| {
                                            let ui = AppStores::global(cx).ui.clone();
                                            ui.update(cx, |u, cx| {
                                                u.open_modal(ActiveModal::CreateChannel, cx);
                                            });
                                        }))
                                        .child(catmos_icon(CatmosIcon::Plus, 15.0, c.text_primary)),
                                )
                            })
                            .child(
                                div()
                                    .id("sidebar-workspace-menu-toggle")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(min_h)
                                    .h(min_h)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.workspace_menu_open = !this.workspace_menu_open;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(30.0))
                                            .h(px(30.0))
                                            .rounded_full()
                                            .hover(move |s| s.bg(hover_bg))
                                            .child(catmos_icon(
                                                CatmosIcon::MoreHorizontal,
                                                16.0,
                                                c.text_secondary,
                                            )),
                                    ),
                            ),
                    ),
            );

        if self.workspace_menu_open {
            root = root.child(
                div()
                    .id("sidebar-workspace-menu")
                    .mx(px(10.0))
                    .mt(px(6.0))
                    .p(px(6.0))
                    .rounded(theme.radius_md())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .when(is_admin, |el| {
                        el.child(
                            div()
                                .id("ws-menu-create-channel")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(10.0))
                                .py(px(7.0))
                                .rounded(theme.radius_sm())
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover_bg))
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    this.workspace_menu_open = false;
                                    let ui = AppStores::global(cx).ui.clone();
                                    ui.update(cx, |u, cx| {
                                        u.open_modal(ActiveModal::CreateChannel, cx);
                                    });
                                    cx.notify();
                                }))
                                .child(catmos_icon(CatmosIcon::Hash, 14.0, c.accent_text))
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .child("New Channel / Category"),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("ws-menu-roles-inspector")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.workspace_menu_open = false;
                                let ui = AppStores::global(cx).ui.clone();
                                ui.update(cx, |u, cx| {
                                    u.inspector_open = true;
                                    cx.notify();
                                });
                                cx.notify();
                            }))
                            .child(catmos_icon(CatmosIcon::Users, 14.0, c.text_secondary))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .child("Roles & Channel Details"),
                            ),
                    )
                    .child(
                        div()
                            .id("ws-menu-copy-invite")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.workspace_menu_open = false;
                                crate::platform::copy_text(cx, format!("@{handle_copy}"));
                                let ui = AppStores::global(cx).ui.clone();
                                ui.update(cx, |u, cx| {
                                    u.push_toast(
                                        format!("Copied workspace handle @{handle_copy}"),
                                        ToastKind::Info,
                                        cx,
                                    );
                                });
                                cx.notify();
                            }))
                            .child(catmos_icon(CatmosIcon::Copy, 14.0, c.text_secondary))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .child("Copy Workspace Handle"),
                            ),
                    )
                    .child(
                        div()
                            .id("ws-menu-refresh")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.workspace_menu_open = false;
                                refresh_workspaces(cx);
                                cx.notify();
                            }))
                            .child(catmos_icon(CatmosIcon::RefreshCw, 14.0, c.text_secondary))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .child("Refresh Channels"),
                            ),
                    )
                    .child(
                        div()
                            .id("ws-menu-settings")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.workspace_menu_open = false;
                                this.open_settings(cx);
                                cx.notify();
                            }))
                            .child(catmos_icon(CatmosIcon::Settings, 14.0, c.text_secondary))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .child("Settings…"),
                            ),
                    ),
            );
        }

        root.child(scroll_body)
            .child(self.render_connection_footer(cx))
            .into_any_element()
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(group_did) = AppStores::global(cx)
            .workspaces
            .read(cx)
            .selection
            .group_did()
            .map(ToOwned::to_owned)
        {
            return self.render_workspace_sidebar(&group_did, cx);
        }

        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let pill_bg = theme.floating_pill_bg();

        let stores = AppStores::global(cx).clone();
        let selected_id = stores.conversations.read(cx).selected_id.clone();
        let loading = stores.conversations.read(cx).loading;
        let error = stores.conversations.read(cx).error.clone();
        let filter_active = !stores.conversations.read(cx).filter_query.trim().is_empty();
        let (pinned, unpinned, unread_chats) = self.conversation_sections(cx);
        let quick_follows = self.quick_start_follows(cx);
        let shortcut_hint = if cfg!(target_os = "macos") {
            "⌘F"
        } else {
            "Ctrl F"
        };
        let focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let highlighted = self.highlighted(&pinned, &unpinned, window, cx);

        let mut list_content = div()
            .id("sidebar-scroll-region")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(10.0))
            .py(theme.space_2());

        if let Some(err) = error.as_ref() {
            list_content = list_content.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(c.danger_bg)
                    .text_size(theme.font_size_caption())
                    .text_color(c.danger)
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                    .child(div().flex_1().child(err.clone())),
            );
        }

        if !pinned.is_empty() {
            list_content = list_content.child(
                div()
                    .px(theme.space_2())
                    .pt(theme.space_1())
                    .pb(px(4.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(with_alpha(c.text_secondary, 0.85))
                    .child("PINNED"),
            );
            for convo in &pinned {
                let is_selected = highlighted.or(selected_id.as_deref()) == Some(convo.id.as_str());
                let is_muted = stores.prefs.read(cx).is_muted(&convo.id);
                list_content = list_content.child(self.render_conversation_row(
                    convo,
                    is_selected,
                    true,
                    is_muted,
                    window,
                    cx,
                ));
            }
        }

        if !unpinned.is_empty() {
            if !pinned.is_empty() {
                list_content = list_content.child(
                    div()
                        .px(theme.space_2())
                        .pt(theme.space_3())
                        .pb(px(4.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(with_alpha(c.text_secondary, 0.85))
                        .child("MESSAGES"),
                );
            }
            for convo in &unpinned {
                let is_selected = highlighted.or(selected_id.as_deref()) == Some(convo.id.as_str());
                let is_muted = stores.prefs.read(cx).is_muted(&convo.id);
                list_content = list_content.child(self.render_conversation_row(
                    convo,
                    is_selected,
                    false,
                    is_muted,
                    window,
                    cx,
                ));
            }
        } else if pinned.is_empty() && !loading && error.is_none() {
            let recovery_button =
                |id: &'static str, label: &'static str, shortcut: Option<&'static str>| {
                    div()
                        .id(id)
                        .debug_selector(move || id.to_string())
                        .flex()
                        .items_center()
                        .h(px(30.0))
                        .px(theme.space_3())
                        .rounded_full()
                        .bg(pill_bg)
                        .text_color(c.text_primary)
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .gap(theme.space_2())
                        .child(label)
                        .when_some(shortcut, |el, shortcut| {
                            el.child(render_keycap(shortcut, &theme))
                        })
                };
            list_content = list_content.child(
                div()
                    .px(theme.space_3())
                    .py(theme.space_6())
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .items_center()
                    .text_center()
                    .when(self.unread_only && !filter_active, |el| {
                        el.child(catmos_icon(CatmosIcon::CheckCheck, 24.0, c.text_secondary))
                    })
                    .child(if self.unread_only && filter_active {
                        "No unread chats match your search."
                    } else if self.unread_only {
                        "You’re all caught up."
                    } else if filter_active {
                        "No conversations match your search."
                    } else {
                        "No encrypted conversations yet. Start a new chat above."
                    })
                    .when(self.unread_only, |el| {
                        el.child(
                            recovery_button(
                                "sidebar-show-all",
                                "Show all chats",
                                Some(if cfg!(target_os = "macos") {
                                    "⇧⌘F"
                                } else {
                                    "Ctrl+Shift+F"
                                }),
                            )
                            .on_click(
                                cx.listener(|this, _, _, cx| this.set_unread_only(false, cx)),
                            ),
                        )
                    })
                    .when(filter_active, |el| {
                        el.child(
                            recovery_button(
                                "sidebar-clear-search",
                                "Clear search",
                                focused.then_some("Esc"),
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.clear_filter(window, cx);
                                    this.focus_search(window, cx);
                                },
                            )),
                        )
                    }),
            );
        }

        // FollowsOnChat quick-start section
        if !self.unread_only
            && (!quick_follows.is_empty() || self.follows_loading || self.follows_error.is_some())
        {
            list_content = list_content.child(
                div()
                    .px(theme.space_2())
                    .pt(theme.space_4())
                    .pb(px(4.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(with_alpha(c.text_secondary, 0.85))
                    .child("PEOPLE YOU FOLLOW"),
            );

            if let Some(err) = self.follows_error.clone() {
                list_content = list_content.child(
                    div()
                        .px(theme.space_2())
                        .py(theme.space_2())
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child(err),
                );
            } else if self.follows_loading && quick_follows.is_empty() {
                list_content = list_content.child(
                    div()
                        .px(theme.space_2())
                        .py(theme.space_2())
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child("Checking who is on Catbird Chat…"),
                );
            } else {
                for follow in quick_follows.into_iter().take(8) {
                    let avatar_img =
                        self.media_cache
                            .avatar_for(follow.avatar.as_deref(), window, cx);
                    let label = follow.display_label();
                    let handle = format!("@{}", follow.handle.trim_start_matches('@'));
                    let is_starting = self.starting_dm_did.as_deref() == Some(follow.did.as_str());
                    let follow_for_click = follow.clone();

                    list_content = list_content.child(
                        div()
                            .id(SharedString::from(format!("sidebar-follow-{}", follow.did)))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .w_full()
                            .min_h(min_h)
                            .flex_shrink_0()
                            .px(theme.space_3())
                            .py(px(4.0))
                            .rounded_xl()
                            .hover(move |s| s.bg(hover_bg))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _ev, window, cx| {
                                this.start_dm_with_follow(follow_for_click.clone(), window, cx);
                            }))
                            .child(render_avatar_badge(
                                avatar_img,
                                &label,
                                &follow.did,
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
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(theme.font_size_body())
                                            .line_height(px(19.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(11.5))
                                            .text_color(c.text_secondary)
                                            .child(handle),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .size(px(26.0))
                                    .rounded_full()
                                    .bg(hover_bg)
                                    .child(catmos_icon(
                                        if is_starting {
                                            CatmosIcon::RefreshCw
                                        } else {
                                            CatmosIcon::SquarePen
                                        },
                                        13.0,
                                        c.text_secondary,
                                    )),
                            ),
                    );
                }
            }
        }

        // Column 1 Workspace Rail (60px) sits to the left of the sidebar, so on macOS only
        // a small left inset is needed to clear the right edge of the window traffic lights.
        let show_mark = !cfg!(target_os = "macos")
            || stores
                .ui
                .read(cx)
                .chat_layout(window.viewport_size().width.into(), selected_id.is_some())
                .sidebar
                >= 248.0;
        let top_left_padding = if cfg!(target_os = "macos") {
            px(20.0)
        } else {
            theme.space_3()
        };

        div()
            .id("sidebar-root")
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .bg(theme.sidebar_glass_bg())
            .border_r_1()
            .border_color(hairline)
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            // Align with the conversation and Details toolbars.
            .child(
                div()
                    .id("sidebar-top-chrome")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .h(theme.chat_bar_height())
                    .flex_shrink_0()
                    .pl(top_left_padding)
                    .pr(px(6.0))
                    .child(
                        div()
                            .id("sidebar-titlebar-drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(7.0))
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(show_mark, |el| el.child(catbird_brand_mark(22.0, false)))
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Catmos"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("sidebar-new-convo")
                                    .group("sidebar-new-convo-grp")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(min_h)
                                    .h(min_h)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.open_new_conversation(cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(32.0))
                                            .h(px(32.0))
                                            .rounded_full()
                                            .group_hover("sidebar-new-convo-grp", move |s| {
                                                s.bg(hover_bg)
                                            })
                                            .child(catmos_icon(
                                                CatmosIcon::SquarePen,
                                                16.0,
                                                c.text_primary,
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .id("sidebar-settings")
                                    .group("sidebar-settings-grp")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(min_h)
                                    .h(min_h)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.open_settings(cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(32.0))
                                            .h(px(32.0))
                                            .rounded_full()
                                            .group_hover("sidebar-settings-grp", move |s| {
                                                s.bg(hover_bg)
                                            })
                                            .child(catmos_icon(
                                                CatmosIcon::Settings,
                                                16.0,
                                                c.text_secondary,
                                            )),
                                    ),
                            ),
                    ),
            )
            // Sleek pill search bar
            .child(
                div().px(px(14.0)).pb(px(4.0)).child(
                    div()
                        .id("sidebar-search-pill")
                        .debug_selector(|| "sidebar-search-pill".into())
                        .capture_key_down(cx.listener(Self::search_key))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .h(px(32.0))
                        .px(px(12.0))
                        .rounded_full()
                        .bg(pill_bg)
                        .border_1()
                        .border_color(if focused { c.accent } else { hairline })
                        .child(catmos_icon(CatmosIcon::Search, 14.0, c.text_secondary))
                        .child(
                            div().flex_1().min_w_0().h_full().child(
                                Input::new(&self.search_input)
                                    .aria_label("Find chats")
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .px_0()
                                    .h_full(),
                            ),
                        )
                        .when(filter_active, |el| {
                            el.child(
                                div()
                                    .id("sidebar-clear-filter")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _ev, window, cx| {
                                        this.clear_filter(window, cx);
                                    }))
                                    .child(catmos_icon(CatmosIcon::X, 12.0, c.text_secondary)),
                            )
                        })
                        .when(!filter_active, |el| {
                            el.child(
                                div()
                                    .id("sidebar-find-chats")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(theme.radius_xs())
                                    .bg(hover_bg)
                                    .border_1()
                                    .border_color(hairline)
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_secondary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, window, cx| {
                                        this.focus_search(window, cx);
                                    }))
                                    .child(shortcut_hint),
                            )
                        }),
                ),
            )
            .child(self.render_scope(unread_chats, cx))
            .child(list_content)
            // Place hints below the list so blurring search on mouse-down
            // never moves the clicked row out from under the pointer.
            .when(highlighted.is_some(), |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(18.0))
                        .py(theme.space_2())
                        .text_size(px(11.))
                        .text_color(c.text_secondary)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.space_1())
                                .child(render_keycap("↑ ↓", &theme))
                                .child("Choose chat"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(theme.space_1())
                                .child(render_keycap("Enter", &theme))
                                .child("Open"),
                        ),
                )
            })
            // Minimal translucent live connection status footer
            .child(self.render_connection_footer(cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{
        AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences, ProfileView,
    };
    use gpui::{TestAppContext, WindowAppearance};

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn sample_convo(
        id: &str,
        name: &str,
        ts: &str,
        unread: u32,
        members: Vec<&str>,
    ) -> Conversation {
        Conversation {
            id: id.to_string(),
            group_id: format!("g-{id}"),
            display_name: name.to_string(),
            description: None,
            members: members.into_iter().map(ToOwned::to_owned).collect(),
            last_message: Some(format!("Hello from {name}")),
            last_message_at: Some(ts.to_string()),
            unread_count: unread,
            is_group: false,
            avatar_data_url: None,
            conversation_kind: None,
            workspace_binding: None,
            post_policy: None,
        }
    }

    #[gpui::test]
    async fn sidebar_filters_pins_mutes_follows_and_connection_status(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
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
            stores.prefs.update(cx, |p, cx| {
                p.set_active_did(Some("did:plc:self00000000000000000000".to_string()), cx);
            });
            stores.profiles.update(cx, |p, cx| {
                p.upsert(
                    ProfileView {
                        did: "did:plc:alice0000000000000000000".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice Rivers".to_string()),
                        avatar: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![
                        sample_convo(
                            "c1",
                            "Fallback Alice",
                            "2026-12-23T10:00:00Z",
                            0,
                            vec![
                                "did:plc:self00000000000000000000",
                                "did:plc:alice0000000000000000000",
                            ],
                        ),
                        sample_convo(
                            "c2",
                            "Design Crew",
                            "2026-12-23T12:00:00Z",
                            3,
                            vec![
                                "did:plc:self00000000000000000000",
                                "did:plc:bob000000000000000000000",
                                "did:plc:carol0000000000000000000",
                            ],
                        ),
                        sample_convo(
                            "c3",
                            "Ops Alerts",
                            "2026-12-23T11:00:00Z",
                            1,
                            vec![
                                "did:plc:self00000000000000000000",
                                "did:plc:ops000000000000000000000",
                            ],
                        ),
                    ],
                    cx,
                );
                c.set_connection_status(WsConnectionStatus::Connected, cx);
            });
            stores
        });

        let (sidebar, visual_cx) = cx.add_window_view(SidebarView::new);

        visual_cx.update(|window, cx| {
            // Mounting SidebarView after authentication must trigger FollowsOnChat load immediately.
            assert_eq!(
                sidebar.read(cx).follows_loaded_for_did(),
                Some("did:plc:self00000000000000000000")
            );

            // Pin c1 and mute c2
            sidebar.update(cx, |view, cx| {
                view.toggle_pin("c1", cx);
                view.toggle_mute("c2", cx);
                view.set_follows_on_chat_for_test(
                    vec![
                        FollowProfile {
                            did: "did:plc:alice0000000000000000000".to_string(),
                            handle: "alice.bsky.social".to_string(),
                            display_name: Some("Alice Rivers".to_string()),
                            avatar: None,
                        },
                        FollowProfile {
                            did: "did:plc:dave00000000000000000000".to_string(),
                            handle: "dave.bsky.social".to_string(),
                            display_name: Some("Dave".to_string()),
                            avatar: None,
                        },
                    ],
                    cx,
                );
            });

            let (pinned, unpinned) = sidebar.read(cx).visible_conversations(cx);
            assert_eq!(pinned.len(), 1);
            assert_eq!(pinned[0].id, "c1");
            assert_eq!(unpinned.len(), 2);
            assert_eq!(unpinned[0].id, "c2");
            assert!(stores.prefs.read(cx).is_muted("c2"));

            // Existing DM peer Alice is excluded from quick-start FollowsOnChat; Dave remains.
            let quick = sidebar.read(cx).quick_start_follows(cx);
            assert_eq!(quick.len(), 1);
            assert_eq!(quick[0].handle, "dave.bsky.social");

            sidebar.update(cx, |view, cx| {
                view.toggle_pin("c3", cx);
                view.set_unread_only(true, cx);
                assert!(view.quick_start_follows(cx).is_empty());
                let (pinned, unpinned, count) = view.conversation_sections(cx);
                assert_eq!(count, 2);
                assert_eq!(pinned.len(), 1);
                assert_eq!(pinned[0].id, "c3");
                assert_eq!(unpinned.len(), 1);
                assert_eq!(unpinned[0].id, "c2"); // muted
                view.set_filter_query("crew", window, cx);
                assert_eq!(view.conversation_sections(cx).2, 1);
                view.set_unread_only(false, cx);
                assert_eq!(view.conversation_sections(cx).2, 1);
                view.toggle_pin("c3", cx);
            });

            // Search filter matches resolved profile display name ("Alice Rivers").
            sidebar.update(cx, |view, cx| view.set_filter_query("rivers", window, cx));
            let (pinned_filtered, unpinned_filtered) = sidebar.read(cx).visible_conversations(cx);
            assert_eq!(pinned_filtered.len(), 1);
            assert_eq!(pinned_filtered[0].id, "c1");
            assert!(unpinned_filtered.is_empty());

            // Connection status updates cleanly.
            stores.conversations.update(cx, |c, cx| {
                c.set_connection_status(
                    WsConnectionStatus::Reconnecting {
                        attempt: 2,
                        retry_in_secs: 4,
                    },
                    cx,
                );
            });
            assert_eq!(
                stores.conversations.read(cx).connection_status,
                WsConnectionStatus::Reconnecting {
                    attempt: 2,
                    retry_in_secs: 4,
                }
            );

            // Opening modals via sidebar triggers updates UiState.
            sidebar.update(cx, |view, cx| view.open_new_conversation(cx));
            assert_eq!(
                stores.ui.read(cx).active_modal,
                ActiveModal::NewConversation
            );
            sidebar.update(cx, |view, cx| view.open_settings(cx));
            assert_eq!(
                stores.ui.read(cx).active_modal,
                ActiveModal::Settings(SettingsTab::Appearance)
            );
            sidebar.update(cx, |view, cx| view.open_command_palette(cx));
            assert_eq!(stores.ui.read(cx).active_modal, ActiveModal::CommandPalette);
        });
    }
}
