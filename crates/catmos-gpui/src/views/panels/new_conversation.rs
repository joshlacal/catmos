//! New Conversation dialog (`NewConversationDialog`) for 1:1 DMs and Groups.
//!
//! Supports Direct vs Group creation modes, debounced Bluesky user search via
//! `DesktopEngine::search_users`, opt-in eligibility badges via `check_opt_in_status`
//! with explicit gating for non-opted-in accounts, group name/description inputs,
//! and group creation via `DesktopEngine::create_group`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use catmos_desktop_core::{OptInStatusResult, SearchResult};
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, px,
};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::input::{Input, InputState};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::runtime;
use crate::state::AppStores;
use crate::state::conversations::refresh_conversations;
use crate::state::messages::load_conversation_messages;
use crate::state::ui::{ActiveModal, ToastKind, WorkspaceModalTab};
use crate::theme::CatbirdTheme;
use crate::views::chat::ChatImageCache;
use crate::views::panels::{
    ConditionalStyleExt, is_same_account_did, modal_backdrop_color, normalize_did,
    render_avatar_badge, render_icon_close_button, with_alpha,
};

/// Message shown when the user tries to select or message an account that has not opted into Catbird Chat.
pub const OPT_IN_REQUIRED_MESSAGE: &str =
    "This account hasn't enabled Catbird Chat yet and cannot be added to an encrypted chat.";

/// Callback invoked after a conversation is opened or created.
pub type OnConversationCreated = Arc<dyn Fn(String, &mut App) + Send + Sync>;

/// Direct (1:1) vs Group conversation creation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CreationMode {
    #[default]
    Direct,
    Group,
}

impl CreationMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct message",
            Self::Group => "Group chat",
        }
    }
}

/// Modal dialog for starting a 1:1 encrypted DM or creating a new MLS group.
pub struct NewConversationDialog {
    focus_handle: FocusHandle,
    mode: CreationMode,
    group_name_input: Entity<InputState>,
    group_description_input: Entity<InputState>,
    search_input: Entity<InputState>,
    search_results: Vec<SearchResult>,
    opt_in_status: HashMap<String, bool>,
    selected_members: Vec<SearchResult>,
    searching: bool,
    searched: bool,
    creating: bool,
    name_error: Option<String>,
    members_error: Option<String>,
    submit_error: Option<String>,
    search_seq: u64,
    _debounce_task: Option<Task<()>>,
    on_created: Option<OnConversationCreated>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for NewConversationDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl NewConversationDialog {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let group_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Design review"));
        let group_description_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Topic or purpose for this group (optional)")
        });
        let search_input = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search by Bluesky name or handle…"));

        let search_sub = cx.subscribe_in(
            &search_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_search(cx);
                }
            },
        );
        let name_sub = cx.subscribe_in(
            &group_name_input,
            window,
            |this, _state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) && this.name_error.take().is_some() {
                    cx.notify();
                }
            },
        );

        let stores = AppStores::global(cx).clone();
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let convo_sub = cx.observe(&stores.conversations, |_, _, cx| cx.notify());

        search_input.update(cx, |s, cx| s.focus(window, cx));

        Self {
            focus_handle,
            mode: CreationMode::Direct,
            group_name_input,
            group_description_input,
            search_input,
            search_results: Vec::new(),
            opt_in_status: HashMap::new(),
            selected_members: Vec::new(),
            searching: false,
            searched: false,
            creating: false,
            name_error: None,
            members_error: None,
            submit_error: None,
            search_seq: 0,
            _debounce_task: None,
            on_created: None,
            _subscriptions: vec![search_sub, name_sub, auth_sub, convo_sub],
        }
    }

    pub fn with_on_created(mut self, callback: OnConversationCreated) -> Self {
        self.on_created = Some(callback);
        self
    }

    /// Pure opt-in eligibility gate: blocks explicitly non-opted-in accounts (`Some(false)`).
    pub fn check_candidate_eligibility(opted_in: Option<bool>) -> Result<(), &'static str> {
        match opted_in {
            Some(false) => Err(OPT_IN_REQUIRED_MESSAGE),
            Some(true) | None => Ok(()),
        }
    }

    pub fn mode(&self) -> CreationMode {
        self.mode
    }

    pub fn set_mode(&mut self, next: CreationMode, cx: &mut Context<Self>) {
        self.mode = next;
        self.name_error = None;
        self.members_error = None;
        self.submit_error = None;
        if next == CreationMode::Direct && self.selected_members.len() > 1 {
            self.selected_members.truncate(1);
        }
        cx.notify();
    }

    pub fn selected_members(&self) -> &[SearchResult] {
        &self.selected_members
    }

    pub fn opt_in_for(&self, did: &str) -> Option<bool> {
        self.opt_in_status.get(&normalize_did(did)).copied()
    }

    pub fn name_error(&self) -> Option<&str> {
        self.name_error.as_deref()
    }

    pub fn members_error(&self) -> Option<&str> {
        self.members_error.as_deref()
    }

    pub fn submit_error(&self) -> Option<&str> {
        self.submit_error.as_deref()
    }

    /// Test helper for seeding search results and opt-in statuses deterministically.
    pub fn set_search_results_for_test(
        &mut self,
        results: Vec<SearchResult>,
        statuses: Vec<OptInStatusResult>,
        cx: &mut Context<Self>,
    ) {
        let my_did = AppStores::global(cx)
            .auth
            .read(cx)
            .current_did()
            .map(normalize_did);
        self.search_results = results
            .into_iter()
            .filter(|u| my_did.as_deref() != Some(normalize_did(&u.did).as_str()))
            .collect();
        for st in statuses {
            self.opt_in_status
                .insert(normalize_did(&st.did), st.opted_in);
        }
        self.searching = false;
        self.searched = true;
        cx.notify();
    }

    pub fn set_group_fields_for_test(
        &mut self,
        name: &str,
        description: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.group_name_input
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.group_description_input
            .update(cx, |s, cx| s.set_value(description, window, cx));
        if !name.trim().is_empty() {
            self.name_error = None;
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        AppStores::global(cx)
            .ui
            .clone()
            .update(cx, |ui, cx| ui.close_modal(cx));
    }

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value().trim().to_string();
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;

        if query.is_empty() {
            self.search_results.clear();
            self.searching = false;
            self.searched = false;
            self.submit_error = None;
            self._debounce_task = None;
            cx.notify();
            return;
        }

        self.searching = true;
        self.submit_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let search_engine = engine.clone();
        let search_task = runtime::spawn(cx, async move {
            tokio::time::sleep(Duration::from_millis(220)).await;
            search_engine.search_users(query).await
        });
        self._debounce_task = Some(cx.spawn(async move |this, cx| {
            let outcome = search_task.await;

            let mut to_check = Vec::new();
            let _ = this.update(cx, |view, cx| {
                if view.search_seq != seq {
                    return;
                }
                view.searching = false;
                view.searched = true;
                let my_did = AppStores::global(cx)
                    .auth
                    .read(cx)
                    .current_did()
                    .map(normalize_did);
                match outcome {
                    Ok(Ok(users)) => {
                        let filtered: Vec<SearchResult> = users
                            .into_iter()
                            .filter(|u| {
                                let norm = normalize_did(&u.did);
                                !norm.is_empty() && my_did.as_deref() != Some(norm.as_str())
                            })
                            .collect();
                        for u in &filtered {
                            let key = normalize_did(&u.did);
                            if !view.opt_in_status.contains_key(&key) {
                                to_check.push(key);
                            }
                        }
                        view.search_results = filtered;
                    }
                    Ok(Err(err)) => {
                        view.search_results.clear();
                        view.submit_error = Some(err);
                    }
                    Err(e) => {
                        view.search_results.clear();
                        view.submit_error = Some(format!("Search failed: {e}"));
                    }
                }
                cx.notify();
            });

            if !to_check.is_empty() {
                let opt_task = cx.update(|cx| {
                    runtime::spawn(
                        cx,
                        async move { engine.check_opt_in_status(to_check).await },
                    )
                });
                if let Ok(Ok(statuses)) = opt_task.await {
                    let _ = this.update(cx, |view, cx| {
                        if view.search_seq != seq {
                            return;
                        }
                        for st in statuses {
                            view.opt_in_status
                                .insert(normalize_did(&st.did), st.opted_in);
                        }
                        cx.notify();
                    });
                }
            }
        }));
    }

    pub fn toggle_member(&mut self, user: SearchResult, cx: &mut Context<Self>) -> bool {
        if let Some(pos) = self
            .selected_members
            .iter()
            .position(|u| is_same_account_did(&u.did, &user.did))
        {
            self.selected_members.remove(pos);
            self.members_error = None;
            cx.notify();
            return true;
        }

        let opted_in = self.opt_in_for(&user.did);
        if let Err(reason) = Self::check_candidate_eligibility(opted_in) {
            self.members_error = Some(reason.to_string());
            cx.notify();
            return false;
        }

        if self.mode == CreationMode::Direct {
            self.selected_members = vec![user];
        } else {
            self.selected_members.push(user);
        }
        self.members_error = None;
        self.submit_error = None;
        cx.notify();
        true
    }

    fn find_existing_direct(&self, recipient_did: &str, cx: &App) -> Option<String> {
        let stores = AppStores::global(cx);
        let my_did = stores.auth.read(cx).current_did();
        stores
            .conversations
            .read(cx)
            .items
            .iter()
            .find(|c| {
                !c.is_group
                    && c.members
                        .iter()
                        .any(|m| is_same_account_did(m, recipient_did))
                    && c.members.iter().all(|m| {
                        is_same_account_did(m, recipient_did)
                            || my_did.is_some_and(|me| is_same_account_did(m, me))
                    })
            })
            .map(|c| c.id.clone())
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.creating {
            return;
        }
        self.name_error = None;
        self.members_error = None;
        self.submit_error = None;

        let group_name = self.group_name_input.read(cx).value().trim().to_string();
        let group_desc = self
            .group_description_input
            .read(cx)
            .value()
            .trim()
            .to_string();

        if self.mode == CreationMode::Group && group_name.is_empty() {
            self.name_error = Some("Enter a group name.".to_string());
            cx.notify();
            return;
        }

        if self.selected_members.is_empty() {
            self.members_error = Some(
                if self.mode == CreationMode::Direct {
                    "Select a Bluesky account to start a direct message."
                } else {
                    "Select at least one member for this group."
                }
                .to_string(),
            );
            cx.notify();
            return;
        }

        for member in &self.selected_members {
            if let Err(reason) = Self::check_candidate_eligibility(self.opt_in_for(&member.did)) {
                self.members_error = Some(reason.to_string());
                cx.notify();
                return;
            }
        }

        if self.mode == CreationMode::Direct {
            let recipient = self.selected_members[0].clone();
            let recipient_did = normalize_did(&recipient.did);
            if let Some(existing_id) = self.find_existing_direct(&recipient_did, cx) {
                let stores = AppStores::global(cx).clone();
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some(existing_id.clone()), cx));
                stores.ui.update(cx, |ui, cx| ui.close_modal(cx));
                load_conversation_messages(existing_id.clone(), cx);
                if let Some(cb) = self.on_created.clone() {
                    cb(existing_id, cx);
                }
                return;
            }

            let title = recipient
                .display_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| recipient.handle.clone());
            self.create_conversation(title, vec![recipient_did], None, false, cx);
        } else {
            let member_dids: Vec<String> = self
                .selected_members
                .iter()
                .map(|m| normalize_did(&m.did))
                .filter(|d| !d.is_empty())
                .collect();
            let desc = if group_desc.is_empty() {
                None
            } else {
                Some(group_desc)
            };
            self.create_conversation(group_name, member_dids, desc, true, cx);
        }
    }

    fn create_conversation(
        &mut self,
        title: String,
        member_dids: Vec<String>,
        description: Option<String>,
        is_group: bool,
        cx: &mut Context<Self>,
    ) {
        self.creating = true;
        self.submit_error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let on_created = self.on_created.clone();
        let title_for_toast = title.clone();
        let task = runtime::spawn(cx, async move {
            engine.create_group(title, member_dids, description).await
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.creating = false;
                match outcome {
                    Ok(Ok(created)) => {
                        let created_id = created.id.clone();
                        let stores = AppStores::global(cx).clone();
                        stores.conversations.update(cx, |convos, cx| {
                            let mut next = convos.items.clone();
                            next.insert(0, created);
                            convos.set_conversations(next, cx);
                            convos.select(Some(created_id.clone()), cx);
                        });
                        stores.ui.update(cx, |ui, cx| {
                            ui.close_modal(cx);
                            ui.push_toast(
                                if is_group {
                                    format!("Created group \"{title_for_toast}\".")
                                } else {
                                    format!("Started chat with {title_for_toast}.")
                                },
                                ToastKind::Success,
                                cx,
                            );
                        });
                        refresh_conversations(cx);
                        load_conversation_messages(created_id.clone(), cx);
                        if let Some(cb) = on_created {
                            cb(created_id, cx);
                        }
                    }
                    Ok(Err(err)) => {
                        view.submit_error = Some(err);
                    }
                    Err(e) => {
                        view.submit_error = Some(format!("Create conversation failed: {e}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "escape" {
            cx.stop_propagation();
            self.close(cx);
        }
    }
}

impl Render for NewConversationDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();

        let mut form_body = div()
            .id("new-convo-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .p(theme.space_5())
            .gap(theme.space_4());

        // Direct vs Group frosted segmented control
        form_body =
            form_body.child(
                div()
                    .flex()
                    .flex_row()
                    .w_full()
                    .p(theme.space_1())
                    .gap(theme.space_1())
                    .rounded_xl()
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .children([CreationMode::Direct, CreationMode::Group].into_iter().map(
                        |mode| {
                            let active = self.mode == mode;
                            let id = match mode {
                                CreationMode::Direct => "new-convo-mode-direct",
                                CreationMode::Group => "new-convo-mode-group",
                            };
                            let icon = match mode {
                                CreationMode::Direct => CatmosIcon::User,
                                CreationMode::Group => CatmosIcon::Users,
                            };
                            let fg = if active {
                                c.on_accent
                            } else {
                                c.text_secondary
                            };
                            div()
                                .id(id)
                                .flex_1()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .min_h(min_h)
                                .rounded(theme.radius_sm())
                                .text_color(fg)
                                .text_size(theme.font_size_body())
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .cursor_pointer()
                                .when(active, |el| el.bg(c.accent).shadow(theme.floating_shadow()))
                                .when(!active, |el| el.hover(move |s| s.bg(hover_bg)))
                                .on_click(cx.listener(move |this, _ev, _window, cx| {
                                    this.set_mode(mode, cx);
                                }))
                                .child(catmos_icon(icon, 15.0, fg))
                                .child(mode.label())
                        },
                    )),
            );

        // Group metadata inputs inside a soft grouped frosted card
        if self.mode == CreationMode::Group {
            form_body = form_body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_3())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme.space_1())
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Group name"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_h(min_h)
                                    .child(Input::new(&self.group_name_input).h(min_h)),
                            )
                            .when_some(self.name_error.clone(), |el, err| {
                                el.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.danger)
                                        .child(catmos_icon(
                                            CatmosIcon::AlertTriangle,
                                            13.0,
                                            c.danger,
                                        ))
                                        .child(err),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme.space_1())
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Description (optional)"),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_h(min_h)
                                    .child(Input::new(&self.group_description_input).h(min_h)),
                            ),
                    ),
            );
        }

        // Selected recipient chips
        if !self.selected_members.is_empty() {
            form_body = form_body.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(theme.space_2())
                    .children(self.selected_members.iter().enumerate().map(|(idx, user)| {
                        let did = user.did.clone();
                        let label = user
                            .display_name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| format!("@{}", user.handle));
                        div()
                            .id(SharedString::from(format!("new-convo-selected-{idx}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .min_h(min_h)
                            .px(theme.space_3())
                            .rounded(theme.radius_pill())
                            .bg(active_glass)
                            .text_color(c.accent_text)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.selected_members
                                    .retain(|u| !is_same_account_did(&u.did, &did));
                                cx.notify();
                            }))
                            .child(label)
                            .child(catmos_icon(CatmosIcon::X, 12.0, c.accent_text))
                    })),
            );
        }

        // Bluesky user search input + results with opt-in eligibility badges
        let mut search_section = div()
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_secondary)
                    .child(if self.mode == CreationMode::Direct {
                        "Recipient"
                    } else {
                        "Members"
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .w_full()
                    .min_h(min_h)
                    .px(theme.space_3())
                    .rounded_xl()
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .child(catmos_icon(CatmosIcon::Search, 16.0, c.text_secondary))
                    .child(
                        div().flex_1().min_h(min_h).child(
                            Input::new(&self.search_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .h(min_h),
                        ),
                    ),
            );

        if self.searching {
            search_section = search_section.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_2())
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.accent_text))
                    .child("Searching Bluesky accounts…"),
            );
        } else if !self.search_results.is_empty() {
            let avatars = ChatImageCache::global_or_init(cx);
            search_section = search_section.child(
                div()
                    .flex()
                    .flex_col()
                    .p(theme.space_1())
                    .gap(px(2.0))
                    .rounded_xl()
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .children(self.search_results.iter().enumerate().map(|(idx, user)| {
                        let selected = self
                            .selected_members
                            .iter()
                            .any(|u| is_same_account_did(&u.did, &user.did));
                        let opted_in = self.opt_in_for(&user.did);
                        let ineligible = opted_in == Some(false);
                        let name = user
                            .display_name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| user.handle.clone());
                        let candidate = user.clone();

                        let badge_pill: gpui::AnyElement = if selected {
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .px(theme.space_2())
                                .py(px(3.0))
                                .rounded(theme.radius_pill())
                                .bg(with_alpha(c.encryption_shield, 0.16))
                                .text_color(c.encryption_shield)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(catmos_icon(CatmosIcon::Check, 13.0, c.encryption_shield))
                                .child("Selected")
                                .into_any_element()
                        } else {
                            match opted_in {
                                Some(true) => div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .px(theme.space_2())
                                    .py(px(3.0))
                                    .rounded(theme.radius_pill())
                                    .bg(with_alpha(c.encryption_shield, 0.14))
                                    .text_color(c.encryption_shield)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(catmos_icon(
                                        CatmosIcon::ShieldCheck,
                                        13.0,
                                        c.encryption_shield,
                                    ))
                                    .child("On Catbird Chat")
                                    .into_any_element(),
                                Some(false) => div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .px(theme.space_2())
                                    .py(px(3.0))
                                    .rounded(theme.radius_pill())
                                    .bg(hover_bg)
                                    .text_color(c.text_secondary)
                                    .text_size(theme.font_size_caption())
                                    .child(catmos_icon(CatmosIcon::Info, 12.0, c.text_secondary))
                                    .child("Not on Catbird Chat yet")
                                    .into_any_element(),
                                None => div()
                                    .px(theme.space_2())
                                    .py(px(3.0))
                                    .rounded(theme.radius_pill())
                                    .bg(hover_bg)
                                    .text_color(c.text_secondary)
                                    .text_size(theme.font_size_caption())
                                    .child("Checking…")
                                    .into_any_element(),
                            }
                        };

                        div()
                            .id(SharedString::from(format!("new-convo-result-{idx}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_2())
                            .min_h(min_h)
                            .px(theme.space_3())
                            .py(theme.space_2())
                            .rounded(theme.radius_sm())
                            .cursor_pointer()
                            .when(selected, |el| el.bg(active_glass))
                            .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.toggle_member(candidate.clone(), cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_2())
                                    .child(render_avatar_badge(
                                        avatars.avatar_for(user.avatar.as_deref(), window, cx),
                                        &name,
                                        &user.did,
                                        theme.tokens.control.avatar.sm,
                                        false,
                                        &theme,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if ineligible {
                                                        c.text_secondary
                                                    } else {
                                                        c.text_primary
                                                    })
                                                    .child(name),
                                            )
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_caption())
                                                    .text_color(c.text_secondary)
                                                    .child(format!("@{}", user.handle)),
                                            ),
                                    ),
                            )
                            .child(badge_pill)
                    })),
            );
        } else if self.searched {
            search_section = search_section.child(
                div()
                    .px(theme.space_2())
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("No matching Bluesky accounts found."),
            );
        }

        if let Some(err) = self.members_error.clone() {
            search_section = search_section.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(theme.font_size_caption())
                    .text_color(c.danger)
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 13.0, c.danger))
                    .child(err),
            );
        }

        form_body = form_body.child(search_section);

        if let Some(err) = self.submit_error.clone() {
            form_body = form_body.child(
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

        div()
            .id("new-conversation-backdrop")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .p(theme.space_6())
            .bg(modal_backdrop_color(&theme))
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .id("new-conversation-card")
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(520.0))
                    .max_h(px(640.0))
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
                            .justify_between()
                            .px(theme.space_5())
                            .py(theme.space_3())
                            .bg(theme.glass_header_bg())
                            .border_b_1()
                            .border_color(hairline)
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_2())
                                    .child(catmos_icon(CatmosIcon::SquarePen, 18.0, c.accent_text))
                                    .child(
                                        div()
                                            .text_size(theme.font_size_title())
                                            .font_weight(FontWeight::BOLD)
                                            .child("New conversation"),
                                    ),
                            )
                            .child(
                                render_icon_close_button("new-convo-close", &theme).on_click(
                                    cx.listener(|this, _ev, _window, cx| {
                                        this.close(cx);
                                    }),
                                ),
                            ),
                    )
                    .child(form_body)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_2())
                            .px(theme.space_5())
                            .py(theme.space_3())
                            .bg(theme.glass_header_bg())
                            .border_t_1()
                            .border_color(hairline)
                            .child(
                                div()
                                    .id("new-convo-open-workspaces")
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_h(min_h)
                                    .px(theme.space_2())
                                    .rounded(theme.radius_sm())
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.accent_text)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                                        AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                            ui.open_modal(
                                                ActiveModal::WorkspaceModal(
                                                    WorkspaceModalTab::Create,
                                                ),
                                                cx,
                                            );
                                        });
                                    }))
                                    .child(catmos_icon(CatmosIcon::Layers, 14.0, c.accent_text))
                                    .child("Workspaces & #channels…"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(theme.space_2())
                                    .child(
                                        div()
                                            .id("new-convo-cancel")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .min_h(min_h)
                                            .px(theme.space_4())
                                            .rounded(theme.radius_md())
                                            .bg(theme.floating_pill_bg())
                                            .border_1()
                                            .border_color(hairline)
                                            .text_size(theme.font_size_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.close(cx);
                                            }))
                                            .child("Cancel"),
                                    )
                                    .child(
                                        div()
                                            .id("new-convo-submit")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(6.0))
                                            .min_h(min_h)
                                            .px(theme.space_4())
                                            .rounded(theme.radius_md())
                                            .bg(theme.bubble_outgoing_gradient())
                                            .shadow(theme.floating_shadow())
                                            .text_color(c.on_accent)
                                            .text_size(theme.font_size_body())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(c.accent_hover))
                                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                                this.submit(cx);
                                            }))
                                            .child(catmos_icon(
                                                if self.creating {
                                                    CatmosIcon::RefreshCw
                                                } else if self.mode == CreationMode::Direct {
                                                    CatmosIcon::Send
                                                } else {
                                                    CatmosIcon::Users
                                                },
                                                15.0,
                                                c.on_accent,
                                            ))
                                            .child(if self.creating {
                                                "Creating…"
                                            } else if self.mode == CreationMode::Direct {
                                                "Start chat"
                                            } else {
                                                "Create group"
                                            }),
                                    ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{AuthResponse, BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{TestAppContext, WindowAppearance};

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn new_conversation_dialog_gates_opt_in_status_and_validates_group_mode(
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
            stores.ui.update(cx, |ui, cx| {
                ui.open_modal(crate::state::ActiveModal::NewConversation, cx);
            });
        });

        let (view, cx) = cx.add_window_view(NewConversationDialog::new);

        let opted_in_bob = SearchResult {
            did: "did:plc:bob000000000000000000002".to_string(),
            handle: "bob.bsky.social".to_string(),
            display_name: Some("Bob".to_string()),
            avatar: None,
        };
        let opted_out_carol = SearchResult {
            did: "did:plc:carol0000000000000000003".to_string(),
            handle: "carol.bsky.social".to_string(),
            display_name: Some("Carol".to_string()),
            avatar: None,
        };
        let opted_in_dave = SearchResult {
            did: "did:plc:dave00000000000000000004".to_string(),
            handle: "dave.bsky.social".to_string(),
            display_name: Some("Dave".to_string()),
            avatar: None,
        };

        view.update_in(cx, |dialog, window, cx| {
            dialog.set_search_results_for_test(
                vec![
                    opted_in_bob.clone(),
                    opted_out_carol.clone(),
                    opted_in_dave.clone(),
                ],
                vec![
                    OptInStatusResult {
                        did: opted_in_bob.did.clone(),
                        opted_in: true,
                    },
                    OptInStatusResult {
                        did: opted_out_carol.did.clone(),
                        opted_in: false,
                    },
                    OptInStatusResult {
                        did: opted_in_dave.did.clone(),
                        opted_in: true,
                    },
                ],
                cx,
            );

            assert_eq!(dialog.opt_in_for(&opted_in_bob.did), Some(true));
            assert_eq!(dialog.opt_in_for(&opted_out_carol.did), Some(false));

            // Attempting to pick an explicitly opted-out account is rejected cleanly.
            assert!(!dialog.toggle_member(opted_out_carol.clone(), cx));
            assert!(dialog.selected_members().is_empty());
            assert_eq!(dialog.members_error(), Some(OPT_IN_REQUIRED_MESSAGE));

            // Picking an opted-in account succeeds in Direct mode (single select).
            assert!(dialog.toggle_member(opted_in_bob.clone(), cx));
            assert_eq!(dialog.selected_members().len(), 1);
            assert!(dialog.toggle_member(opted_in_dave.clone(), cx));
            assert_eq!(dialog.selected_members().len(), 1);
            assert_eq!(dialog.selected_members()[0].did, opted_in_dave.did);

            // Switch to Group mode: empty name rejected; multi-select works.
            dialog.set_mode(CreationMode::Group, cx);
            assert!(dialog.toggle_member(opted_in_bob.clone(), cx));
            assert_eq!(dialog.selected_members().len(), 2);

            dialog.submit(cx);
            assert_eq!(dialog.name_error(), Some("Enter a group name."));

            dialog.set_group_fields_for_test("Design Team", "Weekly sync", window, cx);
        });
        // InputEvent::Change fires on refresh and clears the inline group name validation error.
        cx.refresh().unwrap();
        assert_eq!(
            view.read_with(cx, |dialog, _| dialog.name_error().map(ToOwned::to_owned)),
            None
        );

        // Direct mode selects an existing 1:1 conversation without calling create_group.
        cx.update(|_window, cx| {
            AppStores::global(cx)
                .conversations
                .clone()
                .update(cx, |convos, cx| {
                    convos.set_conversations(
                        vec![catmos_desktop_core::Conversation {
                            id: "existing-dm-bob".to_string(),
                            group_id: "g-dm-bob".to_string(),
                            display_name: "Bob".to_string(),
                            description: None,
                            members: vec![
                                "did:plc:alice0000000000000000001".to_string(),
                                opted_in_bob.did.clone(),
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
                });
        });

        view.update_in(cx, |dialog, _window, cx| {
            dialog.set_mode(CreationMode::Direct, cx);
            assert!(dialog.toggle_member(opted_in_bob.clone(), cx));
            dialog.submit(cx);
        });
        cx.refresh().unwrap();
        assert_eq!(
            cx.read(|cx| AppStores::global(cx)
                .conversations
                .read(cx)
                .selected_id
                .clone()),
            Some("existing-dm-bob".to_string())
        );
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
            crate::state::ActiveModal::None
        );

        // Escape keydown closes modal cleanly.
        cx.update(|_window, cx| {
            AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                ui.open_modal(crate::state::ActiveModal::NewConversation, cx);
            });
        });
        view.update_in(cx, |dialog, window, cx| {
            dialog.handle_key_down(
                &KeyDownEvent {
                    keystroke: gpui::Keystroke::parse("escape").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        });
        assert_eq!(
            cx.read(|cx| AppStores::global(cx).ui.read(cx).active_modal),
            crate::state::ActiveModal::None
        );
    }
}
