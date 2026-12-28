//! `Cmd/Ctrl+K` Command Palette (`CommandPaletteView` / `CommandPaletteModal`).
//!
//! Searches conversations, local encrypted messages via `DesktopEngine::search_messages`,
//! and global desktop actions (`NewConversation`, `OpenSettings`, `ToggleInspector`) with
//! full keyboard `Up` / `Down` / `Enter` / `Escape` navigation.

use std::sync::Arc;
use std::time::Duration;

use catmos_desktop_core::{Conversation, SearchHit};
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, OperatingSystem, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::runtime;
use crate::state::AppStores;
use crate::state::conversations::extract_message_preview;
use crate::state::messages::load_conversation_messages;
use crate::state::ui::{ActiveModal, SettingsTab, WorkspaceModalTab};
use crate::state::workspaces::{
    is_role_gated_channel, select_channel_and_load, workspace_host_label, workspace_initials,
};
use crate::theme::CatbirdTheme;
use crate::views::chat::{ChatImageCache, sidebar::dm_peer_did};
use crate::views::panels::{
    ConditionalStyleExt, is_same_account_did, modal_backdrop_color, normalize_did,
    render_avatar_badge, render_icon_close_button, render_keycap, short_did, with_alpha,
};

/// Callback invoked when the user activates an encrypted message [`SearchHit`].
pub type OnSelectMessage = Arc<dyn Fn(String, String, &mut App) + Send + Sync>;

/// Global commands exposed inside the Command Palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandPaletteAction {
    NewConversation,
    ManageWorkspaces,
    OpenSettings,
    ToggleInspector,
}

impl CommandPaletteAction {
    pub const ALL: [Self; 4] = [
        Self::NewConversation,
        Self::ManageWorkspaces,
        Self::OpenSettings,
        Self::ToggleInspector,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::NewConversation => "New conversation",
            Self::ManageWorkspaces => "Create or join workspace",
            Self::OpenSettings => "Open settings",
            Self::ToggleInspector => "Toggle conversation inspector",
        }
    }

    pub const fn keywords(self) -> &'static str {
        match self {
            Self::NewConversation => "new chat message group dm create start",
            Self::ManageWorkspaces => "workspace channel atmosphere group enable join create byo",
            Self::OpenSettings => {
                "settings preferences theme appearance notifications account backup"
            }
            Self::ToggleInspector => {
                "inspector info details members security encryption quarantine"
            }
        }
    }

    pub const fn shortcut(self, os: OperatingSystem) -> &'static str {
        let is_mac = matches!(os, OperatingSystem::Mac);
        match (self, is_mac) {
            (Self::NewConversation, true) => "⌘N",
            (Self::NewConversation, false) => "Ctrl+N",
            (Self::ManageWorkspaces, _) => "+",
            (Self::OpenSettings, true) => "⌘,",
            (Self::OpenSettings, false) => "Ctrl+,",
            (Self::ToggleInspector, true) => "⌘I",
            (Self::ToggleInspector, false) => "Ctrl+I",
        }
    }

    pub const fn icon(self) -> CatmosIcon {
        match self {
            Self::NewConversation => CatmosIcon::SquarePen,
            Self::ManageWorkspaces => CatmosIcon::Layers,
            Self::OpenSettings => CatmosIcon::Settings,
            Self::ToggleInspector => CatmosIcon::PanelRight,
        }
    }
}

/// Flattened selectable entry inside the Command Palette list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandPaletteItem {
    Workspace {
        group_did: String,
        display_name: String,
        handle: String,
        host_origin: String,
        channel_count: usize,
    },
    Channel {
        group_did: String,
        workspace_name: String,
        conversation_id: String,
        channel_name: String,
        topic: Option<String>,
        is_private: bool,
        is_announcement: bool,
        archived: bool,
    },
    Conversation {
        id: String,
        title: String,
        subtitle: String,
        is_group: bool,
        avatar_seed: String,
        avatar_url: Option<String>,
    },
    Message {
        hit: SearchHit,
        conversation_title: String,
        sender_name: String,
        preview: String,
    },
    Action {
        action: CommandPaletteAction,
        shortcut: &'static str,
    },
}

/// `Cmd/Ctrl+K` quick-switcher and encrypted local message search modal.
pub struct CommandPaletteView {
    focus_handle: FocusHandle,
    query_input: Entity<InputState>,
    message_hits: Vec<SearchHit>,
    loading_messages: bool,
    searched_messages: bool,
    search_error: Option<String>,
    active_index: usize,
    search_seq: u64,
    _debounce_task: Option<Task<()>>,
    on_select_message: Option<OnSelectMessage>,
    _subscriptions: Vec<Subscription>,
}

/// Plan-interface alias matching Task 10 `CommandPaletteModal`.
pub type CommandPaletteModal = CommandPaletteView;

impl Focusable for CommandPaletteView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CommandPaletteView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let query_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search workspaces, #channels, conversations, or messages…")
        });

        let input_sub = cx.subscribe_in(
            &query_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    this.on_query_changed(cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.activate_selected(cx);
                }
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );

        let stores = AppStores::global(cx).clone();
        let convos_sub = cx.observe(&stores.conversations, |_, _, cx| cx.notify());
        let profiles_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let workspaces_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());

        query_input.update(cx, |s, cx| s.focus(window, cx));

        Self {
            focus_handle,
            query_input,
            message_hits: Vec::new(),
            loading_messages: false,
            searched_messages: false,
            search_error: None,
            active_index: 0,
            search_seq: 0,
            _debounce_task: None,
            on_select_message: None,
            _subscriptions: vec![
                input_sub,
                convos_sub,
                profiles_sub,
                prefs_sub,
                workspaces_sub,
            ],
        }
    }

    pub fn with_on_select_message(mut self, callback: OnSelectMessage) -> Self {
        self.on_select_message = Some(callback);
        self
    }

    pub fn set_on_select_message(&mut self, callback: OnSelectMessage) {
        self.on_select_message = Some(callback);
    }

    pub fn active_index(&self) -> usize {
        self.active_index
    }

    pub fn query(&self, cx: &App) -> String {
        self.query_input.read(cx).value().trim().to_string()
    }

    /// Sets the search query deterministically in headless tests.
    pub fn set_query_for_test(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query_input
            .update(cx, |s, cx| s.set_value(query, window, cx));
        self.active_index = 0;
        cx.notify();
    }

    /// Seeds local encrypted [`SearchHit`] results deterministically in headless tests.
    pub fn set_message_hits_for_test(&mut self, hits: Vec<SearchHit>, cx: &mut Context<Self>) {
        self.search_seq = self.search_seq.wrapping_add(1);
        self.message_hits = hits;
        self.loading_messages = false;
        self.searched_messages = true;
        self.search_error = None;
        self.clamp_active_index(cx);
        cx.notify();
    }

    fn resolve_convo_title(&self, convo: &Conversation, cx: &App) -> String {
        if convo.is_group {
            let t = convo.display_name.trim();
            return if t.is_empty() {
                "Untitled group".to_string()
            } else {
                t.to_string()
            };
        }
        let stores = AppStores::global(cx);
        let my_did = stores.auth.read(cx).current_did();
        if let Some(other) = convo
            .members
            .iter()
            .find(|d| my_did.is_none_or(|me| !is_same_account_did(d, me)))
            .or_else(|| convo.members.first())
        {
            let norm = normalize_did(other);
            if stores.profiles.read(cx).get(&norm).is_some() {
                return stores.profiles.read(cx).display_label(&norm);
            }
            if !convo.display_name.trim().is_empty() && !convo.display_name.starts_with("did:") {
                return convo.display_name.clone();
            }
            return short_did(&norm);
        }
        if convo.display_name.trim().is_empty() {
            "Direct message".to_string()
        } else {
            convo.display_name.clone()
        }
    }

    /// Computes the ordered flat list of visible items (Conversations → Encrypted Messages → Actions).
    pub fn items(&self, cx: &App) -> Vec<CommandPaletteItem> {
        let query = self.query(cx);
        let lower = query.to_ascii_lowercase();
        let stores = AppStores::global(cx);
        let os = cx.platform_info().os;
        let prefs = stores.prefs.read(cx);
        let profiles = stores.profiles.read(cx);
        let convos_store = stores.conversations.read(cx);

        let mut sorted = convos_store.items.clone();
        sorted.sort_by(|a, b| {
            let a_pin = prefs.is_pinned(&a.id);
            let b_pin = prefs.is_pinned(&b.id);
            b_pin
                .cmp(&a_pin)
                .then_with(|| b.last_message_at.cmp(&a.last_message_at))
        });

        let mut out = Vec::new();
        let workspaces_store = stores.workspaces.read(cx);

        // 0. Workspaces & `#channels` quick-switcher (`Cmd/Ctrl+K`)
        let clean_channel_query = lower.trim_start_matches('#');
        let mut ws_added = 0usize;
        for ws in &workspaces_store.workspaces {
            let matches_ws = lower.is_empty()
                || ws.display_name.to_ascii_lowercase().contains(&lower)
                || ws.handle.to_ascii_lowercase().contains(&lower);
            if matches_ws && ws_added < 4 {
                out.push(CommandPaletteItem::Workspace {
                    group_did: ws.group_did.clone(),
                    display_name: ws.display_name.clone(),
                    handle: ws.handle.clone(),
                    host_origin: ws.host_origin.clone(),
                    channel_count: ws.channels.len(),
                });
                ws_added += 1;
            }
        }
        let mut ch_added = 0usize;
        for ws in &workspaces_store.workspaces {
            for ch in &ws.channels {
                let matches_ch = lower.is_empty()
                    || ch.name.to_ascii_lowercase().contains(clean_channel_query)
                    || format!("#{}", ch.name.to_ascii_lowercase()).contains(&lower)
                    || ws.display_name.to_ascii_lowercase().contains(&lower)
                    || ch
                        .topic
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&lower));
                if matches_ch && ch_added < 8 {
                    out.push(CommandPaletteItem::Channel {
                        group_did: ws.group_did.clone(),
                        workspace_name: ws.display_name.clone(),
                        conversation_id: ch.conversation_id.clone(),
                        channel_name: ch.name.clone(),
                        topic: ch.topic.clone(),
                        is_private: is_role_gated_channel(ch),
                        is_announcement: ch.post_policy
                            != catmos_desktop_core::ChannelPostPolicy::AllMembers,
                        archived: ch.archived,
                    });
                    ch_added += 1;
                }
            }
        }

        // 1. Conversations (DMs & private groups)
        let max_convos = if lower.is_empty() { 6 } else { 8 };
        let mut convos_added = 0usize;
        for convo in sorted {
            if workspaces_store.is_channel_conversation(&convo) {
                continue;
            }
            let title = self.resolve_convo_title(&convo, cx);
            let desc = convo.description.as_deref().unwrap_or("");
            let matches = lower.is_empty()
                || title.to_ascii_lowercase().contains(&lower)
                || desc.to_ascii_lowercase().contains(&lower)
                || convo.members.iter().any(|m| {
                    profiles
                        .display_label(m)
                        .to_ascii_lowercase()
                        .contains(&lower)
                });
            if !matches {
                continue;
            }
            let subtitle = if convo.is_group {
                format!("{} members", convo.members.len())
            } else {
                let preview = extract_message_preview(convo.last_message.as_deref());
                if preview.is_empty() {
                    "Direct message".to_string()
                } else {
                    preview
                }
            };
            let peer = dm_peer_did(&convo, stores.auth.read(cx).current_did());
            let avatar_seed = peer.unwrap_or(&convo.id).to_owned();
            let avatar_url = peer
                .and_then(|did| profiles.get(did))
                .and_then(|profile| profile.avatar.clone())
                .or(convo.avatar_data_url);
            out.push(CommandPaletteItem::Conversation {
                id: convo.id,
                title,
                subtitle,
                is_group: convo.is_group,
                avatar_seed,
                avatar_url,
            });
            convos_added += 1;
            if convos_added >= max_convos {
                break;
            }
        }

        // 2. Encrypted local message search hits
        if !lower.is_empty() {
            for hit in &self.message_hits {
                let convo_title = convos_store
                    .items
                    .iter()
                    .find(|c| c.id == hit.conversation_id)
                    .map(|c| self.resolve_convo_title(c, cx))
                    .unwrap_or_else(|| hit.conversation_name.clone());
                let sender_name = profiles.display_label(&hit.sender_did);
                let preview = extract_message_preview(Some(&hit.content));
                out.push(CommandPaletteItem::Message {
                    hit: hit.clone(),
                    conversation_title: convo_title,
                    sender_name,
                    preview: if preview.is_empty() {
                        hit.content.clone()
                    } else {
                        preview
                    },
                });
            }
        }

        // 3. Global actions
        for action in CommandPaletteAction::ALL {
            if lower.is_empty()
                || action.label().to_ascii_lowercase().contains(&lower)
                || action.keywords().contains(&lower)
            {
                out.push(CommandPaletteItem::Action {
                    action,
                    shortcut: action.shortcut(os),
                });
            }
        }

        out
    }

    fn clamp_active_index(&mut self, cx: &App) {
        let len = self.items(cx).len();
        if len == 0 || self.active_index >= len {
            self.active_index = 0;
        }
    }

    fn on_query_changed(&mut self, cx: &mut Context<Self>) {
        self.active_index = 0;
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;
        let query = self.query(cx);

        if query.is_empty() {
            self.message_hits.clear();
            self.loading_messages = false;
            self.searched_messages = false;
            self.search_error = None;
            self._debounce_task = None;
            cx.notify();
            return;
        }

        self.loading_messages = true;
        self.search_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let search_task = runtime::spawn(cx, async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            engine.search_messages(query).await
        });
        self._debounce_task = Some(cx.spawn(async move |this, cx| {
            let outcome = search_task.await;

            let _ = this.update(cx, |view, cx| {
                if view.search_seq != seq {
                    return;
                }
                view.loading_messages = false;
                view.searched_messages = true;
                match outcome {
                    Ok(Ok(hits)) => {
                        view.message_hits = hits;
                        view.search_error = None;
                    }
                    Ok(Err(err)) => {
                        view.message_hits.clear();
                        view.search_error = Some(err);
                    }
                    Err(e) => {
                        view.message_hits.clear();
                        view.search_error = Some(format!("Search cancelled: {e}"));
                    }
                }
                view.clamp_active_index(cx);
                cx.notify();
            });
        }));
    }

    pub fn move_selection_down(&mut self, cx: &mut Context<Self>) {
        let len = self.items(cx).len();
        if len == 0 {
            self.active_index = 0;
            return;
        }
        self.active_index = (self.active_index + 1) % len;
        cx.notify();
    }

    pub fn move_selection_up(&mut self, cx: &mut Context<Self>) {
        let len = self.items(cx).len();
        if len == 0 {
            self.active_index = 0;
            return;
        }
        self.active_index = (self.active_index + len - 1) % len;
        cx.notify();
    }

    pub fn activate_index(&mut self, index: usize, cx: &mut Context<Self>) {
        let items = self.items(cx);
        let Some(item) = items.get(index).cloned() else {
            return;
        };
        self.activate_item(item, cx);
    }

    pub fn activate_selected(&mut self, cx: &mut Context<Self>) {
        self.activate_index(self.active_index, cx);
    }

    fn activate_item(&mut self, item: CommandPaletteItem, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        stores.ui.update(cx, |ui, cx| ui.close_modal(cx));

        match item {
            CommandPaletteItem::Workspace { group_did, .. } => {
                let first_channel = stores
                    .workspaces
                    .read(cx)
                    .ordered_channel_ids(&group_did)
                    .into_iter()
                    .next();
                if let Some(cid) = first_channel {
                    select_channel_and_load(group_did, cid, cx);
                } else {
                    stores
                        .workspaces
                        .update(cx, |ws, cx| ws.select_workspace(group_did, cx));
                }
            }
            CommandPaletteItem::Channel {
                group_did,
                conversation_id,
                ..
            } => {
                stores
                    .messages
                    .update(cx, |m, cx| m.set_highlight(None, cx));
                select_channel_and_load(group_did, conversation_id, cx);
            }
            CommandPaletteItem::Conversation { id, .. } => {
                stores
                    .workspaces
                    .update(cx, |ws, cx| ws.select_direct_messages(cx));
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some(id.clone()), cx));
                stores
                    .messages
                    .update(cx, |m, cx| m.set_highlight(None, cx));
                load_conversation_messages(id, cx);
            }
            CommandPaletteItem::Message { hit, .. } => {
                let cid = hit.conversation_id.clone();
                let mid = hit.message_id.clone();
                if let Some((ws, _)) = stores
                    .workspaces
                    .read(cx)
                    .workspace_for_conversation(&cid)
                    .map(|(w, c)| (w.group_did.clone(), c.conversation_id.clone()))
                {
                    stores
                        .workspaces
                        .update(cx, |w, cx| w.select_workspace(ws, cx));
                }
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some(cid.clone()), cx));
                stores
                    .messages
                    .update(cx, |m, cx| m.set_highlight(Some(mid.clone()), cx));
                load_conversation_messages(cid.clone(), cx);
                if let Some(cb) = self.on_select_message.clone() {
                    cb(cid, mid, cx);
                }
            }
            CommandPaletteItem::Action { action, .. } => match action {
                CommandPaletteAction::NewConversation => {
                    stores
                        .ui
                        .update(cx, |ui, cx| ui.open_modal(ActiveModal::NewConversation, cx));
                }
                CommandPaletteAction::ManageWorkspaces => {
                    stores.ui.update(cx, |ui, cx| {
                        ui.open_modal(ActiveModal::WorkspaceModal(WorkspaceModalTab::Create), cx)
                    });
                }
                CommandPaletteAction::OpenSettings => {
                    stores.ui.update(cx, |ui, cx| {
                        ui.open_modal(ActiveModal::Settings(SettingsTab::Appearance), cx)
                    });
                }
                CommandPaletteAction::ToggleInspector => {
                    stores.ui.update(cx, |ui, cx| ui.toggle_inspector(cx));
                }
            },
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        AppStores::global(cx)
            .ui
            .clone()
            .update(cx, |ui, cx| ui.close_modal(cx));
    }

    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "down" => {
                cx.stop_propagation();
                self.move_selection_down(cx);
            }
            "up" => {
                cx.stop_propagation();
                self.move_selection_up(cx);
            }
            "enter" => {
                cx.stop_propagation();
                self.activate_selected(cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.close(cx);
            }
            _ => {}
        }
    }
}

impl Render for CommandPaletteView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();
        let query = self.query(cx);
        let items = self.items(cx);
        let prefs = AppStores::global(cx).prefs.clone();
        let avatars = ChatImageCache::global_or_init(cx);
        let active_idx = if items.is_empty() {
            0
        } else {
            self.active_index.min(items.len() - 1)
        };

        let mut results_list = div()
            .id("command-palette-results")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p(theme.space_2())
            .gap(px(2.0));

        if self.loading_messages && !query.is_empty() {
            results_list = results_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.accent_text))
                    .child("Searching encrypted local messages…"),
            );
        }

        if let Some(err) = self.search_error.clone() {
            results_list = results_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded_xl()
                    .bg(c.danger_bg)
                    .border_1()
                    .border_color(with_alpha(c.danger, 0.28))
                    .text_size(theme.font_size_caption())
                    .text_color(c.danger)
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                    .child(err),
            );
        }

        if items.is_empty() {
            results_list = results_list.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_2())
                    .py(theme.space_6())
                    .px(theme.space_5())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(40.0))
                            .h(px(40.0))
                            .rounded(theme.radius_pill())
                            .bg(theme.floating_pill_bg())
                            .child(catmos_icon(CatmosIcon::Search, 18.0, c.text_secondary)),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_body())
                            .text_color(c.text_secondary)
                            .text_center()
                            .child(format!(
                                "No conversations, messages, or actions match \"{query}\"."
                            )),
                    ),
            );
        } else {
            let mut last_section: Option<&'static str> = None;
            for (idx, item) in items.iter().enumerate() {
                let section = match item {
                    CommandPaletteItem::Workspace { .. } => "Workspaces",
                    CommandPaletteItem::Channel { .. } => "Channels",
                    CommandPaletteItem::Conversation { .. } => {
                        if query.is_empty() {
                            "Recent conversations"
                        } else {
                            "Conversations"
                        }
                    }
                    CommandPaletteItem::Message { .. } => "Encrypted messages",
                    CommandPaletteItem::Action { .. } => "Actions",
                };
                if last_section != Some(section) {
                    last_section = Some(section);
                    results_list = results_list.child(
                        div()
                            .px(theme.space_3())
                            .pt(theme.space_2())
                            .pb(theme.space_1())
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child(section),
                    );
                }

                let is_active = idx == active_idx;
                let row = match item {
                    CommandPaletteItem::Workspace {
                        group_did,
                        display_name,
                        handle,
                        host_origin,
                        channel_count,
                    } => {
                        let (bg, fg) = theme.avatar_colors(group_did);
                        let host_lbl = workspace_host_label(host_origin);
                        div()
                            .id(SharedString::from(format!("palette-row-{idx}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_3())
                            .min_h(min_h)
                            .px(theme.space_3())
                            .py(theme.space_2())
                            .rounded_xl()
                            .cursor_pointer()
                            .when(is_active, |el| el.bg(active_glass))
                            .when(!is_active, |el| el.hover(move |s| s.bg(hover_bg)))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.activate_index(idx, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(30.0))
                                    .h(px(30.0))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(bg)
                                    .text_color(fg)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::BOLD)
                                    .child(workspace_initials(display_name)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(theme.font_size_body())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child(display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(format!(
                                                "@{handle} · {channel_count} channels · {host_lbl}"
                                            )),
                                    ),
                            )
                            .when(is_active, |el| {
                                el.child(catmos_icon(CatmosIcon::ArrowRight, 14.0, c.accent_text))
                            })
                    }
                    CommandPaletteItem::Channel {
                        workspace_name,
                        channel_name,
                        topic,
                        is_private,
                        is_announcement,
                        archived,
                        ..
                    } => {
                        let ch_icon = if *archived {
                            CatmosIcon::Archive
                        } else if *is_private {
                            CatmosIcon::Lock
                        } else if *is_announcement {
                            CatmosIcon::Megaphone
                        } else {
                            CatmosIcon::Hash
                        };
                        let sub = match topic.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                            Some(t) => format!("{workspace_name} · {t}"),
                            None => workspace_name.clone(),
                        };
                        div()
                            .id(SharedString::from(format!("palette-row-{idx}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_3())
                            .min_h(min_h)
                            .px(theme.space_3())
                            .py(theme.space_2())
                            .rounded_xl()
                            .cursor_pointer()
                            .when(is_active, |el| el.bg(active_glass))
                            .when(!is_active, |el| el.hover(move |s| s.bg(hover_bg)))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.activate_index(idx, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(30.0))
                                    .h(px(30.0))
                                    .rounded(theme.radius_sm())
                                    .flex_shrink_0()
                                    .bg(if is_active {
                                        c.accent
                                    } else {
                                        theme.floating_pill_bg()
                                    })
                                    .child(catmos_icon(
                                        ch_icon,
                                        14.0,
                                        if is_active {
                                            c.on_accent
                                        } else {
                                            c.accent_text
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(theme.font_size_body())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child(format!("#{channel_name}")),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(sub),
                                    ),
                            )
                            .when(is_active, |el| {
                                el.child(catmos_icon(CatmosIcon::ArrowRight, 14.0, c.accent_text))
                            })
                    }
                    CommandPaletteItem::Conversation {
                        id,
                        title,
                        subtitle,
                        is_group,
                        avatar_seed,
                        avatar_url,
                    } => {
                        let is_pinned = prefs.read(cx).is_pinned(id);
                        let is_muted = prefs.read(cx).is_muted(id);
                        let photo = avatars.avatar_for(avatar_url.as_deref(), window, cx);
                        div()
                            .id(SharedString::from(format!("palette-row-{idx}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_3())
                            .min_h(min_h)
                            .px(theme.space_3())
                            .py(theme.space_2())
                            .rounded_xl()
                            .cursor_pointer()
                            .when(is_active, |el| el.bg(active_glass))
                            .when(!is_active, |el| el.hover(move |s| s.bg(hover_bg)))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.activate_index(idx, cx);
                            }))
                            .child(render_avatar_badge(
                                photo,
                                title,
                                avatar_seed,
                                theme.tokens.control.avatar.sm,
                                *is_group,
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
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child(title.clone()),
                                            )
                                            .when(is_pinned, |el| {
                                                el.child(catmos_icon(
                                                    CatmosIcon::Pin,
                                                    12.0,
                                                    c.accent_text,
                                                ))
                                            })
                                            .when(is_muted, |el| {
                                                el.child(catmos_icon(
                                                    CatmosIcon::BellOff,
                                                    12.0,
                                                    c.text_secondary,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(subtitle.clone()),
                                    ),
                            )
                            .when(is_active, |el| {
                                el.child(catmos_icon(CatmosIcon::ArrowRight, 14.0, c.accent_text))
                            })
                    }
                    CommandPaletteItem::Message {
                        conversation_title,
                        sender_name,
                        preview,
                        ..
                    } => div()
                        .id(SharedString::from(format!("palette-row-{idx}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_3())
                        .min_h(min_h)
                        .px(theme.space_3())
                        .py(theme.space_2())
                        .rounded_xl()
                        .cursor_pointer()
                        .when(is_active, |el| el.bg(active_glass))
                        .when(!is_active, |el| el.hover(move |s| s.bg(hover_bg)))
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.activate_index(idx, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(30.0))
                                .h(px(30.0))
                                .flex_shrink_0()
                                .rounded(theme.radius_sm())
                                .bg(if is_active {
                                    c.accent
                                } else {
                                    theme.floating_pill_bg()
                                })
                                .child(catmos_icon(
                                    CatmosIcon::Lock,
                                    14.0,
                                    if is_active {
                                        c.on_accent
                                    } else {
                                        c.encryption_shield
                                    },
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(theme.space_fine())
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.accent_text)
                                        .child(format!("{conversation_title} · {sender_name}")),
                                )
                                .child(
                                    div()
                                        .text_size(theme.font_size_body())
                                        .text_color(c.text_primary)
                                        .child(preview.clone()),
                                ),
                        ),
                    CommandPaletteItem::Action { action, shortcut } => div()
                        .id(SharedString::from(format!("palette-row-{idx}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_3())
                        .min_h(min_h)
                        .px(theme.space_3())
                        .py(theme.space_2())
                        .rounded_xl()
                        .cursor_pointer()
                        .when(is_active, |el| el.bg(active_glass))
                        .when(!is_active, |el| el.hover(move |s| s.bg(hover_bg)))
                        .on_click(cx.listener(move |this, _ev, _window, cx| {
                            this.activate_index(idx, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(theme.space_3())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .flex_shrink_0()
                                        .rounded(theme.radius_sm())
                                        .bg(if is_active {
                                            c.accent
                                        } else {
                                            theme.floating_pill_bg()
                                        })
                                        .border_1()
                                        .border_color(if is_active { c.accent } else { hairline })
                                        .child(catmos_icon(
                                            action.icon(),
                                            15.0,
                                            if is_active {
                                                c.on_accent
                                            } else {
                                                c.accent_text
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(theme.font_size_body())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c.text_primary)
                                        .child(action.label()),
                                ),
                        )
                        .child(render_keycap(*shortcut, &theme)),
                };

                results_list = results_list.child(row);
            }
        }

        div()
            .id("command-palette-backdrop")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .items_start()
            .justify_center()
            .size_full()
            .pt(px(theme.tokens.space.s16))
            .px(theme.space_5())
            .bg(modal_backdrop_color(&theme))
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .id("command-palette-card")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(600.0))
                    .max_h(px(548.0))
                    .rounded_2xl()
                    .overflow_hidden()
                    .bg(theme.modal_surface_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.modal_shadow())
                    .text_color(c.text_primary)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_3())
                            .px(theme.space_4())
                            .py(theme.space_2())
                            .border_b_1()
                            .border_color(hairline)
                            .child(catmos_icon(CatmosIcon::Search, 18.0, c.text_secondary))
                            .child(
                                div().flex_1().min_h(min_h).child(
                                    Input::new(&self.query_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .h(min_h),
                                ),
                            )
                            .when(!query.is_empty(), |el| {
                                el.child(
                                    div()
                                        .id("command-palette-clear")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .px(theme.space_2())
                                        .py(px(4.0))
                                        .rounded(theme.radius_pill())
                                        .bg(theme.floating_pill_bg())
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.text_secondary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(|this, _ev, window, cx| {
                                            this.query_input
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            this.on_query_changed(cx);
                                        }))
                                        .child("Clear"),
                                )
                            })
                            .child(
                                render_icon_close_button("command-palette-close", &theme).on_click(
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.close(cx);
                                    }),
                                ),
                            ),
                    )
                    .child(results_list)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_3())
                            .px(theme.space_4())
                            .py(theme.space_2())
                            .bg(theme.glass_header_bg())
                            .border_t_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_3())
                                    .child(catmos_icon(CatmosIcon::Command, 13.0, c.text_secondary))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .px(px(5.0))
                                                    .py(px(3.0))
                                                    .rounded(theme.radius_xs())
                                                    .bg(theme.floating_pill_bg())
                                                    .border_1()
                                                    .border_color(hairline)
                                                    .child(catmos_icon(
                                                        CatmosIcon::ArrowUp,
                                                        11.0,
                                                        c.text_secondary,
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .px(px(5.0))
                                                    .py(px(3.0))
                                                    .rounded(theme.radius_xs())
                                                    .bg(theme.floating_pill_bg())
                                                    .border_1()
                                                    .border_color(hairline)
                                                    .child(catmos_icon(
                                                        CatmosIcon::ArrowDown,
                                                        11.0,
                                                        c.text_secondary,
                                                    )),
                                            )
                                            .child("Navigate"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(render_keycap("Enter", &theme))
                                            .child("Select"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(render_keycap("Esc", &theme))
                                            .child("Close"),
                                    ),
                            )
                            .when(self.searched_messages && !query.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(theme.space_2())
                                        .py(px(2.0))
                                        .rounded(theme.radius_pill())
                                        .bg(active_glass)
                                        .text_color(c.accent_text)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!(
                                            "{} message hit{}",
                                            self.message_hits.len(),
                                            if self.message_hits.len() == 1 {
                                                ""
                                            } else {
                                                "s"
                                            }
                                        )),
                                )
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{Keystroke, TestAppContext, WindowAppearance};
    use std::sync::Mutex;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn command_palette_searches_conversations_messages_actions_and_handles_keyboard_navigation(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.keep(), Arc::new(NoopBrowser));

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
                    vec![
                        Conversation {
                            id: "convo-1".to_string(),
                            group_id: "g1".to_string(),
                            display_name: "Design Critique".to_string(),
                            description: Some("UI polish".to_string()),
                            members: vec!["did:plc:alice0000000000000000001".to_string()],
                            last_message: Some("Ship the palette".to_string()),
                            last_message_at: Some("2026-12-23T12:00:00Z".to_string()),
                            unread_count: 0,
                            is_group: true,
                            avatar_data_url: None,
                            conversation_kind: None,
                            workspace_binding: None,
                            post_policy: None,
                        },
                        Conversation {
                            id: "convo-2".to_string(),
                            group_id: "g2".to_string(),
                            display_name: "Security Ops".to_string(),
                            description: None,
                            members: vec!["did:plc:alice0000000000000000001".to_string()],
                            last_message: None,
                            last_message_at: Some("2026-12-23T11:00:00Z".to_string()),
                            unread_count: 0,
                            is_group: true,
                            avatar_data_url: None,
                            conversation_kind: None,
                            workspace_binding: None,
                            post_policy: None,
                        },
                    ],
                    cx,
                );
            });
            stores
                .ui
                .update(cx, |ui, cx| ui.open_modal(ActiveModal::CommandPalette, cx));
        });

        let selected_hit = Arc::new(Mutex::new(None::<(String, String)>));
        let selected_hit_cb = Arc::clone(&selected_hit);

        let (view, cx) = cx.add_window_view(|window, cx| {
            CommandPaletteView::new(window, cx).with_on_select_message(Arc::new(
                move |convo_id, msg_id, _cx| {
                    *selected_hit_cb.lock().unwrap() = Some((convo_id, msg_id));
                },
            ))
        });

        // Empty query lists 2 conversations + 4 global actions = 6 items; test Up/Down wrapping.
        view.update_in(cx, |palette, window, cx| {
            assert_eq!(palette.items(cx).len(), 6);
            assert_eq!(palette.active_index(), 0);

            palette.handle_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("down").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
            assert_eq!(palette.active_index(), 1);

            palette.handle_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("up").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
            assert_eq!(palette.active_index(), 0);

            // Wrap backward from 0 -> 5 (last item = ToggleInspector).
            palette.handle_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("up").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
            assert_eq!(palette.active_index(), 5);

            // Pressing Enter on ToggleInspector toggles inspector and closes modal.
            palette.handle_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("enter").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        });
        assert!(cx.read(|cx| AppStores::global(cx).ui.read(cx).inspector_open));
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
            ActiveModal::None
        );

        // Search encrypted messages & jump to SearchHit via Enter.
        view.update_in(cx, |palette, window, cx| {
            palette.set_query_for_test("labyrinth", window, cx);
            palette.set_message_hits_for_test(
                vec![SearchHit {
                    message_id: "msg-42".to_string(),
                    conversation_id: "convo-2".to_string(),
                    conversation_name: "Security Ops".to_string(),
                    sender_did: "did:plc:bob000000000000000000002".to_string(),
                    content: "Labyrinth backup verified!".to_string(),
                    timestamp: "2026-12-23T12:05:00Z".to_string(),
                }],
                cx,
            );
            let items = palette.items(cx);
            assert_eq!(items.len(), 1);
            assert!(matches!(items[0], CommandPaletteItem::Message { .. }));

            palette.activate_selected(cx);
        });
        cx.refresh().unwrap();

        assert_eq!(
            *selected_hit.lock().unwrap(),
            Some(("convo-2".to_string(), "msg-42".to_string()))
        );
        assert_eq!(
            cx.read(|cx| AppStores::global(cx)
                .conversations
                .read(cx)
                .selected_id
                .clone()),
            Some("convo-2".to_string())
        );
        assert_eq!(
            cx.read(|cx| AppStores::global(cx)
                .messages
                .read(cx)
                .highlight_message_id
                .clone()),
            Some("msg-42".to_string())
        );

        // Global actions filter & activate cleanly (NewConversation & OpenSettings).
        view.update_in(cx, |palette, window, cx| {
            palette.set_message_hits_for_test(Vec::new(), cx);
            palette.set_query_for_test("settings", window, cx);
            let items = palette.items(cx);
            assert_eq!(items.len(), 1);
            assert!(matches!(
                items[0],
                CommandPaletteItem::Action {
                    action: CommandPaletteAction::OpenSettings,
                    ..
                }
            ));
            palette.activate_selected(cx);
        });
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
            ActiveModal::Settings(SettingsTab::Appearance)
        );

        // Escape closes modal cleanly.
        cx.update(|_window, cx| {
            AppStores::global(cx)
                .ui
                .clone()
                .update(cx, |ui, cx| ui.open_modal(ActiveModal::CommandPalette, cx));
        });
        view.update_in(cx, |palette, window, cx| {
            palette.handle_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke::parse("escape").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        });
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
            ActiveModal::None
        );
    }
}
