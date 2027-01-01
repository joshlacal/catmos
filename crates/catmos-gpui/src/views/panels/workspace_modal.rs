//! Workspace `+` modal (`WorkspaceModalView`) and Create `#channel` / Category modal
//! (`CreateChannelModalView`).
//!
//! `WorkspaceModalView` has 3 tabs matching `Spec §4.2` and `§9.4`:
//! 1. **Create Workspace**: 1-tap creation on `groups.catbird.blue` (Option 5A admission JWT)
//!    or custom BYO Atmosphere Group host (`org.atgrp.internal.createGroup` + `getGroupAuth`).
//! 2. **Enable Channels**: Lists joined Atmosphere Groups without `blue.catbird.chat.workspace/self`
//!    with 1-tap Enable for admins and an ask-admin notice for non-admin members.
//! 3. **Join Workspace**: Join an Atmosphere Group workspace by handle, DID, or invite AT-URI.

use catmos_desktop_core::{
    CategoryRecordDto, ChannelHistoryPolicy, ChannelHistoryVisibilityDto, ChannelPostPolicy,
    ChannelRecordDto, CreateChannelInput, CreateWorkspaceInput, DEFAULT_WORKSPACE_HOST_DID,
    DEFAULT_WORKSPACE_HOST_ORIGIN, DesktopMlsManager, EnableChannelsInput, JoinWorkspaceInput,
    JoinedGroupWithoutChannels, MemberRole, WorkspaceBindingStatus, WorkspaceConfigDto,
    WorkspaceSummary, format_channel_error_for_display,
};
use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px,
};
use gpui_kit::component::input::{Input, InputState};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::demo::DemoMode;
use crate::runtime;
use crate::state::AppStores;
use crate::state::conversations::refresh_conversations;
use crate::state::ui::{ToastKind, WorkspaceModalTab};
use crate::state::workspaces::{
    is_byo_workspace_host, refresh_workspaces, select_channel_and_load, workspace_host_label,
    workspace_initials,
};
use crate::theme::CatbirdTheme;
use crate::views::panels::{
    ConditionalStyleExt, modal_backdrop_color, render_icon_close_button, with_alpha,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceHostChoice {
    #[default]
    CatbirdDefault,
    CustomByo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelCreateTab {
    #[default]
    Channel,
    Category,
}

/// `+` Modal for creating a Workspace, enabling `#channels` on existing joined Atmosphere Groups,
/// or joining a Workspace by handle/DID/invite.
pub struct WorkspaceModalView {
    focus_handle: FocusHandle,
    active_tab: WorkspaceModalTab,
    host_choice: WorkspaceHostChoice,
    name_input: Entity<InputState>,
    handle_input: Entity<InputState>,
    description_input: Entity<InputState>,
    custom_host_origin_input: Entity<InputState>,
    custom_host_did_input: Entity<InputState>,
    admission_token_input: Entity<InputState>,
    join_policy: &'static str,
    history_policy: ChannelHistoryPolicy,
    join_target_input: Entity<InputState>,
    join_invite_input: Entity<InputState>,
    join_note_input: Entity<InputState>,
    busy: bool,
    enabling_group_did: Option<String>,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for WorkspaceModalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WorkspaceModalView {
    pub fn new(
        initial_tab: WorkspaceModalTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Catbird Engineering"));
        let handle_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("eng.groups.catbird.blue"));
        let description_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Encrypted workspace channels (optional)")
        });
        let custom_host_origin_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://groups.example.org"));
        let custom_host_did_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("did:web:groups.example.org"));
        let admission_token_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Auto-requested via Option 5A (optional override)")
        });
        let join_target_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Workspace handle (core.groups.catbird.blue) or did:plc:…")
        });
        let join_invite_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Invite AT-URI (optional)"));
        let join_note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Note for workspace admins (optional)")
        });

        let stores = AppStores::global(cx).clone();
        let ws_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());

        match initial_tab {
            WorkspaceModalTab::Create => name_input.update(cx, |s, cx| s.focus(window, cx)),
            WorkspaceModalTab::Join => join_target_input.update(cx, |s, cx| s.focus(window, cx)),
            WorkspaceModalTab::EnableGroups => window.focus(&focus_handle, cx),
        }

        Self {
            focus_handle,
            active_tab: initial_tab,
            host_choice: WorkspaceHostChoice::CatbirdDefault,
            name_input,
            handle_input,
            description_input,
            custom_host_origin_input,
            custom_host_did_input,
            admission_token_input,
            join_policy: "approval",
            history_policy: ChannelHistoryPolicy::Shared,
            join_target_input,
            join_invite_input,
            join_note_input,
            busy: false,
            enabling_group_did: None,
            error: None,
            _subscriptions: vec![ws_sub],
        }
    }

    pub fn active_tab(&self) -> WorkspaceModalTab {
        self.active_tab
    }

    pub fn set_tab(&mut self, tab: WorkspaceModalTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.error = None;
            cx.notify();
        }
    }

    pub fn set_host_choice(&mut self, choice: WorkspaceHostChoice, cx: &mut Context<Self>) {
        if self.host_choice != choice {
            self.host_choice = choice;
            self.error = None;
            cx.notify();
        }
    }

    fn close(&self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.close_modal(cx));
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.eq_ignore_ascii_case("escape") {
            self.close(cx);
        }
    }

    fn submit_create_workspace(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let display_name = self.name_input.read(cx).value().trim().to_string();
        let handle = self.handle_input.read(cx).value().trim().to_string();
        let description = {
            let d = self.description_input.read(cx).value().trim().to_string();
            if d.is_empty() { None } else { Some(d) }
        };
        if display_name.is_empty() {
            self.error = Some("Enter a workspace name.".to_string());
            cx.notify();
            return;
        }
        if handle.is_empty() {
            self.error =
                Some("Enter a workspace handle (e.g. team.groups.catbird.blue).".to_string());
            cx.notify();
            return;
        }

        let (host_origin, host_did, auto_admission) = match self.host_choice {
            WorkspaceHostChoice::CatbirdDefault => (
                DEFAULT_WORKSPACE_HOST_ORIGIN.to_string(),
                DEFAULT_WORKSPACE_HOST_DID.to_string(),
                true,
            ),
            WorkspaceHostChoice::CustomByo => {
                let origin = self
                    .custom_host_origin_input
                    .read(cx)
                    .value()
                    .trim()
                    .trim_end_matches('/')
                    .to_string();
                let mut did = self
                    .custom_host_did_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_string();
                if origin.is_empty() {
                    self.error = Some("Enter your custom Atmosphere Group host URL.".to_string());
                    cx.notify();
                    return;
                }
                if did.is_empty() {
                    let host_part = workspace_host_label(&origin);
                    did = format!("did:web:{host_part}");
                }
                (origin, did, false)
            }
        };

        let admission_token = {
            let t = self
                .admission_token_input
                .read(cx)
                .value()
                .trim()
                .to_string();
            if t.is_empty() { None } else { Some(t) }
        };

        if DemoMode::is_active(cx) {
            let group_did = format!("did:plc:demo-ws-{}", uuid::Uuid::new_v4().simple());
            let general_cid = uuid::Uuid::new_v4().hyphenated().to_string();
            let space_uri = format!("at:space/{group_did}/blue.catbird.chat.channels/default");
            let summary = WorkspaceSummary {
                group_did: group_did.clone(),
                handle: handle.clone(),
                display_name: display_name.clone(),
                description,
                host_origin,
                host_did,
                member_count: 1,
                viewer_roles: vec!["member".to_string(), "admin".to_string()],
                viewer_mls_role: MemberRole::Admin,
                config: WorkspaceConfigDto {
                    default_sequencer_did: DesktopMlsManager::home_ds_did(),
                    archive_indexer_did: None,
                    default_channel_space: space_uri.clone(),
                    default_channel_id: Some(general_cid.clone()),
                    default_history_visibility: Some(self.history_policy.as_wire_str().to_string()),
                    created_at: chrono::Utc::now().to_rfc3339(),
                },
                categories: vec![CategoryRecordDto {
                    rkey: "cat-general".to_string(),
                    name: "General".to_string(),
                    order: 100,
                    collapsed_by_default: false,
                    created_at: chrono::Utc::now().to_rfc3339(),
                }],
                channels: vec![ChannelRecordDto {
                    rkey: "ch-general".to_string(),
                    space_uri,
                    channel_mode: "mls".to_string(),
                    conversation_id: general_cid.clone(),
                    sequencer_did: DesktopMlsManager::home_ds_did(),
                    category_rkey: Some("cat-general".to_string()),
                    name: "general".to_string(),
                    topic: Some("General workspace chat".to_string()),
                    order: 100,
                    history_policy: self.history_policy,
                    rolling_days: None,
                    post_policy: ChannelPostPolicy::AllMembers,
                    invite_link_id: Some("demo-invite".to_string()),
                    invite_secret: None,
                    invite_mode: Some("open".to_string()),
                    archived: false,
                    created_at: chrono::Utc::now().to_rfc3339(),
                    binding_status: WorkspaceBindingStatus::Verified,
                }],
            };
            let stores = AppStores::global(cx).clone();
            stores
                .workspaces
                .update(cx, |ws, cx| ws.upsert_workspace(summary, cx));
            select_channel_and_load(group_did, general_cid, cx);
            stores.ui.update(cx, |u, cx| {
                u.close_modal(cx);
                u.push_toast(
                    format!("Created workspace {display_name}"),
                    ToastKind::Success,
                    cx,
                );
            });
            return;
        }

        let input = CreateWorkspaceInput {
            host_origin,
            host_did,
            handle,
            display_name: display_name.clone(),
            description,
            join_policy: Some(self.join_policy.to_string()),
            meta_public_read: Some(false),
            stewards: Vec::new(),
            admission_token,
            default_sequencer_did: DesktopMlsManager::home_ds_did(),
            archive_indexer_did: None,
            default_history_visibility: Some(self.history_policy),
            default_history_rolling_days: None,
        };

        self.busy = true;
        self.error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let task = runtime::spawn(cx, async move {
            engine.create_workspace(input, auto_admission).await
        });

        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Ok(summary)) => {
                        let group_did = summary.group_did.clone();
                        let default_cid = summary.config.default_channel_id.clone().or_else(|| {
                            summary.channels.first().map(|c| c.conversation_id.clone())
                        });
                        let stores = AppStores::global(cx).clone();
                        stores
                            .workspaces
                            .update(cx, |ws, cx| ws.upsert_workspace(summary, cx));
                        if let Some(cid) = default_cid {
                            select_channel_and_load(group_did, cid, cx);
                        } else {
                            stores
                                .workspaces
                                .update(cx, |ws, cx| ws.select_workspace(group_did, cx));
                        }
                        refresh_conversations(cx);
                        refresh_workspaces(cx);
                        stores.ui.update(cx, |u, cx| {
                            u.close_modal(cx);
                            u.push_toast(
                                format!("Workspace {display_name} created with #general"),
                                ToastKind::Success,
                                cx,
                            );
                        });
                    }
                    Ok(Err(err)) => {
                        this.error = Some(format_channel_error_for_display(&err));
                        cx.notify();
                    }
                    Err(join_err) => {
                        this.error = Some(format!("Workspace creation cancelled: {join_err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn enable_channels_on_group(
        &mut self,
        group: JoinedGroupWithoutChannels,
        cx: &mut Context<Self>,
    ) {
        if self.busy || !group.viewer_is_admin {
            return;
        }
        let group_name = group.display_name.clone();
        let group_did = group.group_did.clone();

        if DemoMode::is_active(cx) {
            let general_cid = uuid::Uuid::new_v4().hyphenated().to_string();
            let space_uri = format!("at:space/{group_did}/blue.catbird.chat.channels/default");
            let summary = WorkspaceSummary {
                group_did: group_did.clone(),
                handle: group.handle,
                display_name: group_name.clone(),
                description: group.description,
                host_origin: group.host_origin,
                host_did: group.host_did,
                member_count: group.member_count,
                viewer_roles: group.viewer_roles,
                viewer_mls_role: MemberRole::Admin,
                config: WorkspaceConfigDto {
                    default_sequencer_did: DesktopMlsManager::home_ds_did(),
                    archive_indexer_did: None,
                    default_channel_space: space_uri.clone(),
                    default_channel_id: Some(general_cid.clone()),
                    default_history_visibility: Some("shared".to_string()),
                    created_at: chrono::Utc::now().to_rfc3339(),
                },
                categories: vec![CategoryRecordDto {
                    rkey: "cat-general".to_string(),
                    name: "General".to_string(),
                    order: 100,
                    collapsed_by_default: false,
                    created_at: chrono::Utc::now().to_rfc3339(),
                }],
                channels: vec![ChannelRecordDto {
                    rkey: "ch-general".to_string(),
                    space_uri,
                    channel_mode: "mls".to_string(),
                    conversation_id: general_cid.clone(),
                    sequencer_did: DesktopMlsManager::home_ds_did(),
                    category_rkey: Some("cat-general".to_string()),
                    name: "general".to_string(),
                    topic: Some("General workspace chat".to_string()),
                    order: 100,
                    history_policy: ChannelHistoryPolicy::Shared,
                    rolling_days: None,
                    post_policy: ChannelPostPolicy::AllMembers,
                    invite_link_id: Some("demo-enabled".to_string()),
                    invite_secret: None,
                    invite_mode: Some("open".to_string()),
                    archived: false,
                    created_at: chrono::Utc::now().to_rfc3339(),
                    binding_status: WorkspaceBindingStatus::Verified,
                }],
            };
            let stores = AppStores::global(cx).clone();
            stores
                .workspaces
                .update(cx, |ws, cx| ws.upsert_workspace(summary, cx));
            select_channel_and_load(group_did, general_cid, cx);
            stores.ui.update(cx, |u, cx| {
                u.close_modal(cx);
                u.push_toast(
                    format!("Enabled encrypted channels on {group_name}"),
                    ToastKind::Success,
                    cx,
                );
            });
            return;
        }

        let input = EnableChannelsInput {
            group_did: group_did.clone(),
            host_origin: group.host_origin,
            host_did: group.host_did,
            default_sequencer_did: DesktopMlsManager::home_ds_did(),
            archive_indexer_did: None,
            default_history_visibility: Some(ChannelHistoryPolicy::Shared),
            default_history_rolling_days: None,
        };

        self.busy = true;
        self.enabling_group_did = Some(group_did);
        self.error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let task = runtime::spawn(
            cx,
            async move { engine.enable_channels_for_group(input).await },
        );

        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                this.enabling_group_did = None;
                match res {
                    Ok(Ok(summary)) => {
                        let gdid = summary.group_did.clone();
                        let default_cid = summary.config.default_channel_id.clone().or_else(|| {
                            summary.channels.first().map(|c| c.conversation_id.clone())
                        });
                        let stores = AppStores::global(cx).clone();
                        stores
                            .workspaces
                            .update(cx, |ws, cx| ws.upsert_workspace(summary, cx));
                        if let Some(cid) = default_cid {
                            select_channel_and_load(gdid, cid, cx);
                        } else {
                            stores
                                .workspaces
                                .update(cx, |ws, cx| ws.select_workspace(gdid, cx));
                        }
                        refresh_conversations(cx);
                        refresh_workspaces(cx);
                        stores.ui.update(cx, |u, cx| {
                            u.close_modal(cx);
                            u.push_toast(
                                format!("Enabled channels on {group_name}"),
                                ToastKind::Success,
                                cx,
                            );
                        });
                    }
                    Ok(Err(err)) => {
                        this.error = Some(format_channel_error_for_display(&err));
                        cx.notify();
                    }
                    Err(join_err) => {
                        this.error = Some(format!("Enable channels cancelled: {join_err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn submit_join_workspace(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let target = self.join_target_input.read(cx).value().trim().to_string();
        if target.is_empty() {
            self.error = Some("Enter a workspace handle or group DID.".to_string());
            cx.notify();
            return;
        }
        let invite_uri = {
            let s = self.join_invite_input.read(cx).value().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };
        let message = {
            let s = self.join_note_input.read(cx).value().trim().to_string();
            if s.is_empty() { None } else { Some(s) }
        };

        if DemoMode::is_active(cx) {
            let stores = AppStores::global(cx).clone();
            stores.ui.update(cx, |u, cx| {
                u.close_modal(cx);
                u.push_toast(
                    format!("Join request sent to {target}"),
                    ToastKind::Success,
                    cx,
                );
            });
            return;
        }

        let input = JoinWorkspaceInput {
            target: target.clone(),
            invite_uri,
            message,
        };
        self.busy = true;
        self.error = None;
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let task = runtime::spawn(cx, async move { engine.join_workspace(input).await });

        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Ok(joined)) => {
                        refresh_workspaces(cx);
                        let ui = AppStores::global(cx).ui.clone();
                        let toast_msg = if joined.status == "admitted" {
                            if joined.has_channels {
                                format!("Joined workspace {target}")
                            } else {
                                format!("Joined {target} (no channels enabled yet)")
                            }
                        } else {
                            format!("Join request sent to {target} ({})", joined.status)
                        };
                        ui.update(cx, |u, cx| {
                            u.close_modal(cx);
                            u.push_toast(toast_msg, ToastKind::Success, cx);
                        });
                    }
                    Ok(Err(err)) => {
                        this.error = Some(format_channel_error_for_display(&err));
                        cx.notify();
                    }
                    Err(join_err) => {
                        this.error = Some(format!("Join workspace cancelled: {join_err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn render_tab_button(
        &self,
        id: &'static str,
        tab: WorkspaceModalTab,
        label: &'static str,
        badge_count: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let active = self.active_tab == tab;
        let hover_bg = theme.hover_surface();

        let mut btn = div()
            .id(id)
            .debug_selector(move || id.to_string())
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .min_h(px(36.0))
            .px(theme.space_2())
            .rounded(theme.radius_sm())
            .bg(if active { c.accent_soft } else { c.bg_surface })
            .border_1()
            .border_color(if active {
                with_alpha(c.accent, 0.45)
            } else {
                theme.hairline_subtle()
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
                c.text_secondary
            })
            .cursor_pointer()
            .when(!active, move |el| el.hover(move |s| s.bg(hover_bg)))
            .on_click(cx.listener(move |this, _ev, _window, cx| {
                this.set_tab(tab, cx);
            }))
            .child(label);

        if let Some(count) = badge_count.filter(|n| *n > 0) {
            btn = btn.child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(c.accent)
                    .text_size(px(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.on_accent)
                    .child(count.to_string()),
            );
        }
        btn
    }

    fn render_create_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let is_default = self.host_choice == WorkspaceHostChoice::CatbirdDefault;
        let is_byo = self.host_choice == WorkspaceHostChoice::CustomByo;

        let mut body = div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Atmosphere Group Host"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .id("workspace-host-catbird")
                                    .debug_selector(|| "workspace-host-catbird".into())
                                    .flex_1()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .p(theme.space_2())
                                    .rounded(theme.radius_sm())
                                    .bg(if is_default {
                                        c.accent_soft
                                    } else {
                                        c.bg_surface
                                    })
                                    .border_1()
                                    .border_color(if is_default { c.accent } else { hairline })
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.set_host_choice(
                                            WorkspaceHostChoice::CatbirdDefault,
                                            cx,
                                        );
                                    }))
                                    .child(catmos_icon(
                                        CatmosIcon::ShieldCheck,
                                        15.0,
                                        if is_default {
                                            c.accent_text
                                        } else {
                                            c.text_secondary
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_caption())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child("groups.catbird.blue"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(c.text_secondary)
                                                    .child("Auto admission JWT (Option 5A)"),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("workspace-host-byo")
                                    .debug_selector(|| "workspace-host-byo".into())
                                    .flex_1()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .p(theme.space_2())
                                    .rounded(theme.radius_sm())
                                    .bg(if is_byo { c.accent_soft } else { c.bg_surface })
                                    .border_1()
                                    .border_color(if is_byo { c.accent } else { hairline })
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.set_host_choice(WorkspaceHostChoice::CustomByo, cx);
                                    }))
                                    .child(catmos_icon(
                                        CatmosIcon::Globe,
                                        15.0,
                                        if is_byo {
                                            c.accent_text
                                        } else {
                                            c.text_secondary
                                        },
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_caption())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child("Custom BYO Host"),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(c.text_secondary)
                                                    .child("Any ATProto group-host"),
                                            ),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Workspace Name"),
                    )
                    .child(Input::new(&self.name_input)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Handle"),
                    )
                    .child(Input::new(&self.handle_input)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Description"),
                    )
                    .child(Input::new(&self.description_input)),
            );

        if is_byo {
            body = body
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Custom Host Origin"),
                        )
                        .child(Input::new(&self.custom_host_origin_input)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Host DID (optional — defaults to did:web:<host>)"),
                        )
                        .child(Input::new(&self.custom_host_did_input)),
                );
        } else {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Admission Token (optional override)"),
                    )
                    .child(Input::new(&self.admission_token_input)),
            );
        }

        // Join policy & history visibility pills.
        body = body.child(
            div()
                .flex()
                .flex_row()
                .gap(theme.space_3())
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Join Policy"),
                        )
                        .child(
                            div().flex().flex_row().gap(px(6.0)).children(
                                [
                                    ("open", "Open"),
                                    ("approval", "Approval"),
                                    ("invite", "Invite"),
                                ]
                                .into_iter()
                                .map(|(val, lbl)| {
                                    let active = self.join_policy == val;
                                    div()
                                        .id(SharedString::from(format!("ws-join-policy-{val}")))
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_sm())
                                        .bg(if active { c.accent_soft } else { c.bg_surface })
                                        .border_1()
                                        .border_color(if active { c.accent } else { hairline })
                                        .text_size(theme.font_size_caption())
                                        .text_color(if active {
                                            c.accent_text
                                        } else {
                                            c.text_secondary
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.join_policy = val;
                                            cx.notify();
                                        }))
                                        .child(lbl)
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Channel History"),
                        )
                        .child(
                            div().flex().flex_row().gap(px(6.0)).children(
                                [
                                    (ChannelHistoryPolicy::Shared, "Shared"),
                                    (ChannelHistoryPolicy::FromJoin, "From join"),
                                ]
                                .into_iter()
                                .map(|(pol, lbl)| {
                                    let active = self.history_policy == pol;
                                    div()
                                        .id(SharedString::from(format!(
                                            "ws-hist-{}",
                                            pol.as_wire_str()
                                        )))
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_sm())
                                        .bg(if active { c.accent_soft } else { c.bg_surface })
                                        .border_1()
                                        .border_color(if active { c.accent } else { hairline })
                                        .text_size(theme.font_size_caption())
                                        .text_color(if active {
                                            c.accent_text
                                        } else {
                                            c.text_secondary
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.history_policy = pol;
                                            cx.notify();
                                        }))
                                        .child(lbl)
                                }),
                            ),
                        ),
                ),
        );

        body.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .pt(theme.space_2())
                .child(
                    div()
                        .id("workspace-modal-create-submit")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .min_h(theme.min_hit_target())
                        .px(theme.space_4())
                        .rounded(theme.radius_md())
                        .bg(c.accent)
                        .text_size(theme.font_size_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.on_accent)
                        .cursor_pointer()
                        .hover(move |s| s.bg(c.accent_hover))
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.submit_create_workspace(cx);
                        }))
                        .child(catmos_icon(CatmosIcon::Plus, 15.0, c.on_accent))
                        .child(if self.busy {
                            "Creating workspace…"
                        } else {
                            "Create Workspace"
                        }),
                ),
        )
    }

    fn render_enable_groups_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let groups = AppStores::global(cx)
            .workspaces
            .read(cx)
            .groups_without_channels
            .clone();

        if groups.is_empty() {
            return div()
                .id("workspace-enable-empty")
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(theme.space_2())
                .py(theme.space_6())
                .px(theme.space_4())
                .rounded(theme.radius_md())
                .bg(c.bg_surface)
                .border_1()
                .border_color(hairline)
                .child(catmos_icon(CatmosIcon::Layers, 24.0, c.text_secondary))
                .child(
                    div()
                        .text_size(theme.font_size_body())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .child("All your Atmosphere Groups already have channels"),
                )
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .text_center()
                        .child("Joined groups from Tidder, ATProtoDrive, or any group-host without Catbird channels appear here automatically."),
                )
                .into_any_element();
        }

        div()
            .id("workspace-enable-list")
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("Enable end-to-end encrypted #channels on your existing Atmosphere Groups in 1 tap."),
            )
            .children(groups.into_iter().enumerate().map(|(idx, group)| {
                let is_admin = group.viewer_is_admin;
                let is_byo = is_byo_workspace_host(&group.host_origin);
                let host_label = workspace_host_label(&group.host_origin);
                let is_enabling = self.enabling_group_did.as_deref()
                    == Some(group.group_did.as_str());
                let (bg, fg) = theme.avatar_colors(&group.group_did);
                let initials = workspace_initials(&group.display_name);
                let group_for_click = group.clone();

                let mut row = div()
                    .id(SharedString::from(format!("workspace-enable-group-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(hairline)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_3())
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(38.0))
                                    .h(px(38.0))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(bg)
                                    .text_color(fg)
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .child(initials),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .flex_1()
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
                                                    .truncate()
                                                    .child(group.display_name.clone()),
                                            )
                                            .when(is_byo, |el| {
                                                el.child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.0))
                                                        .rounded(theme.radius_xs())
                                                        .bg(with_alpha(c.accent_text, 0.16))
                                                        .text_size(px(10.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(c.accent_text)
                                                        .child(host_label),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .truncate()
                                            .child(format!(
                                                "@{} · {} members",
                                                group.handle, group.member_count
                                            )),
                                    ),
                            ),
                    );

                if is_admin {
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("workspace-enable-cta-{idx}")))
                            .debug_selector(move || format!("workspace-enable-cta-{idx}"))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .min_h(px(36.0))
                            .px(theme.space_3())
                            .rounded(theme.radius_sm())
                            .bg(c.accent)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.accent_hover))
                            .on_click(cx.listener(move |this, _ev, _window, cx| {
                                this.enable_channels_on_group(group_for_click.clone(), cx);
                            }))
                            .child(catmos_icon(CatmosIcon::Hash, 13.0, c.on_accent))
                            .child(if is_enabling {
                                "Enabling…"
                            } else {
                                "Enable Channels"
                            }),
                    );
                } else {
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("workspace-enable-ask-admin-{idx}")))
                            .debug_selector(move || format!("workspace-enable-ask-admin-{idx}"))
                            .px(theme.space_2())
                            .py(px(6.0))
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Ask an admin to enable channels"),
                    );
                }
                row
            }))
            .into_any_element()
    }

    fn render_join_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;

        div()
            .flex()
            .flex_col()
            .gap(theme.space_3())
            .child(
                div()
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child("Enter an Atmosphere Group handle (e.g. core.groups.catbird.blue) or DID. Catmos dynamically resolves the group's host via #atproto_pds."),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Workspace Handle or DID"),
                    )
                    .child(Input::new(&self.join_target_input)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Invite AT-URI (optional)"),
                    )
                    .child(Input::new(&self.join_invite_input)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_secondary)
                            .child("Message to Admins (optional)"),
                    )
                    .child(Input::new(&self.join_note_input)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .pt(theme.space_2())
                    .child(
                        div()
                            .id("workspace-modal-join-submit")
                            .debug_selector(|| "workspace-modal-join-submit".into())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .min_h(theme.min_hit_target())
                            .px(theme.space_4())
                            .rounded(theme.radius_md())
                            .bg(c.accent)
                            .text_size(theme.font_size_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .hover(move |s| s.bg(c.accent_hover))
                            .on_click(cx.listener(|this, _ev, _window, cx| {
                                this.submit_join_workspace(cx);
                            }))
                            .child(catmos_icon(CatmosIcon::ArrowRight, 15.0, c.on_accent))
                            .child(if self.busy {
                                "Joining…"
                            } else {
                                "Join Workspace"
                            }),
                    ),
            )
    }
}

impl Render for WorkspaceModalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let pending_groups_count = AppStores::global(cx)
            .workspaces
            .read(cx)
            .groups_without_channels
            .len();

        let content: gpui::AnyElement = match self.active_tab {
            WorkspaceModalTab::Create => self.render_create_tab(cx).into_any_element(),
            WorkspaceModalTab::EnableGroups => self.render_enable_groups_tab(cx).into_any_element(),
            WorkspaceModalTab::Join => self.render_join_tab(cx).into_any_element(),
        };

        div()
            .id("workspace-modal-backdrop")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .bg(modal_backdrop_color(&theme))
            .p(theme.space_4())
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.close(cx);
            }))
            .child(
                div()
                    .id("workspace-modal-card")
                    .debug_selector(|| "workspace-modal-card".into())
                    .flex()
                    .flex_col()
                    .gap(theme.space_4())
                    .w_full()
                    .max_w(px(560.0))
                    .max_h(px(680.0))
                    .p(theme.space_5())
                    .rounded(theme.radius_lg())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .on_click(|_ev, _w, cx| cx.stop_propagation())
                    // Header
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
                                    .gap(theme.space_2())
                                    .child(catmos_icon(CatmosIcon::Layers, 18.0, c.accent_text))
                                    .child(
                                        div()
                                            .text_size(theme.font_size_headline())
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(c.text_primary)
                                            .child("Workspaces"),
                                    ),
                            )
                            .child(
                                render_icon_close_button("workspace-modal-close", &theme)
                                    .on_click(cx.listener(|this, _ev, _w, cx| this.close(cx))),
                            ),
                    )
                    // 3-tab selector
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(6.0))
                            .child(self.render_tab_button(
                                "workspace-tab-create",
                                WorkspaceModalTab::Create,
                                "Create Workspace",
                                None,
                                cx,
                            ))
                            .child(self.render_tab_button(
                                "workspace-tab-enable",
                                WorkspaceModalTab::EnableGroups,
                                "Enable Channels",
                                Some(pending_groups_count),
                                cx,
                            ))
                            .child(self.render_tab_button(
                                "workspace-tab-join",
                                WorkspaceModalTab::Join,
                                "Join Workspace",
                                None,
                                cx,
                            )),
                    )
                    // Error strip
                    .when_some(self.error.clone(), |el, err| {
                        el.child(
                            div()
                                .id("workspace-modal-error")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(theme.space_2())
                                .px(theme.space_3())
                                .py(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(c.danger_bg)
                                .border_1()
                                .border_color(with_alpha(c.danger, 0.35))
                                .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.danger)
                                        .child(err),
                                ),
                        )
                    })
                    // Active tab content
                    .child(
                        div()
                            .id("workspace-modal-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(content),
                    ),
            )
    }
}

/// Modal for creating a new `#channel` (public, announcement/postPolicy-gated, or role-gated
/// unlisted Space) or a new sidebar `blue.catbird.chat.category` in the selected workspace.
pub struct CreateChannelModalView {
    focus_handle: FocusHandle,
    tab: ChannelCreateTab,
    name_input: Entity<InputState>,
    topic_input: Entity<InputState>,
    rolling_days_input: Entity<InputState>,
    selected_category_rkey: Option<String>,
    post_policy: ChannelPostPolicy,
    history_visibility: ChannelHistoryVisibilityDto,
    role_gated: bool,
    allow_moderators_read: bool,
    category_name_input: Entity<InputState>,
    category_collapsed_default: bool,
    busy: bool,
    error: Option<String>,
}

impl Focusable for CreateChannelModalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CreateChannelModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("engineering"));
        let topic_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("What is this channel for? (optional)")
        });
        let rolling_days_input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("30");
            state.set_value("30", window, cx);
            state
        });
        let category_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Engineering"));
        let default_cat = AppStores::global(cx)
            .workspaces
            .read(cx)
            .selected_workspace()
            .and_then(|ws| ws.categories.first().map(|c| c.rkey.clone()));
        name_input.update(cx, |s, cx| s.focus(window, cx));

        Self {
            focus_handle,
            tab: ChannelCreateTab::Channel,
            name_input,
            topic_input,
            rolling_days_input,
            selected_category_rkey: default_cat,
            post_policy: ChannelPostPolicy::AllMembers,
            history_visibility: ChannelHistoryVisibilityDto::Shared,
            role_gated: false,
            allow_moderators_read: true,
            category_name_input,
            category_collapsed_default: false,
            busy: false,
            error: None,
        }
    }

    pub fn history_visibility(&self) -> ChannelHistoryVisibilityDto {
        self.history_visibility
    }

    pub fn set_history_visibility(
        &mut self,
        visibility: ChannelHistoryVisibilityDto,
        cx: &mut Context<Self>,
    ) {
        self.history_visibility = visibility;
        self.error = None;
        cx.notify();
    }

    pub fn resolve_history_params(
        &self,
        cx: &App,
    ) -> Result<(ChannelHistoryPolicy, Option<u32>), String> {
        match self.history_visibility {
            ChannelHistoryVisibilityDto::Shared => Ok((ChannelHistoryPolicy::Shared, None)),
            ChannelHistoryVisibilityDto::FromJoin => Ok((ChannelHistoryPolicy::FromJoin, None)),
            ChannelHistoryVisibilityDto::RollingDays { rolling_days } => {
                let raw = self.rolling_days_input.read(cx).value().trim().to_string();
                let parsed = if raw.is_empty() {
                    rolling_days
                } else {
                    raw.parse::<u32>().map_err(|_| {
                        "Rolling history days must be a positive whole number (e.g. 30)."
                            .to_string()
                    })?
                };
                if parsed == 0 {
                    return Err("Rolling history days must be at least 1 day.".to_string());
                }
                Ok((ChannelHistoryPolicy::Shared, Some(parsed)))
            }
        }
    }

    fn close(&self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.close_modal(cx));
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.eq_ignore_ascii_case("escape") {
            self.close(cx);
        }
    }

    fn submit_channel(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(ws) = AppStores::global(cx)
            .workspaces
            .read(cx)
            .selected_workspace()
            .cloned()
        else {
            self.error = Some("Select a workspace first.".to_string());
            cx.notify();
            return;
        };

        let raw_name = self.name_input.read(cx).value().trim().to_string();
        let clean_name = raw_name.trim_start_matches('#').trim().to_string();
        if clean_name.is_empty() {
            self.error = Some("Enter a channel name.".to_string());
            cx.notify();
            return;
        }
        let topic = {
            let t = self.topic_input.read(cx).value().trim().to_string();
            if t.is_empty() { None } else { Some(t) }
        };
        let order = (ws.channels.len() as i64 + 1) * 100;
        let allowed_roles = if self.role_gated {
            let mut r = vec!["admin".to_string()];
            if self.allow_moderators_read {
                r.push("moderator".to_string());
            }
            r
        } else {
            Vec::new()
        };

        let (history_policy, rolling_days) = match self.resolve_history_params(cx) {
            Ok(pair) => pair,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let od1c_active = AppStores::global(cx)
            .workspaces
            .read(cx)
            .od1c_enforcement_enabled;

        if DemoMode::is_active(cx) {
            let cid = uuid::Uuid::new_v4().hyphenated().to_string();
            let skey = if self.role_gated {
                format!("tier-{}", &cid[..6])
            } else {
                "default".to_string()
            };
            let dto = ChannelRecordDto {
                rkey: format!("ch-{}", &cid[..8]),
                space_uri: format!(
                    "at:space/{}/blue.catbird.chat.channels/{skey}",
                    ws.group_did
                ),
                channel_mode: "mls".to_string(),
                conversation_id: cid.clone(),
                sequencer_did: ws.config.default_sequencer_did.clone(),
                category_rkey: self.selected_category_rkey.clone(),
                name: clean_name.clone(),
                topic,
                order,
                history_policy,
                rolling_days,
                post_policy: self.post_policy,
                invite_link_id: (!od1c_active).then(|| "demo-ch".to_string()),
                invite_secret: None,
                invite_mode: Some(if self.role_gated {
                    "approvalRequired".to_string()
                } else {
                    "open".to_string()
                }),
                archived: false,
                created_at: chrono::Utc::now().to_rfc3339(),
                binding_status: WorkspaceBindingStatus::Verified,
            };
            let stores = AppStores::global(cx).clone();
            stores
                .workspaces
                .update(cx, |w, cx| w.upsert_channel(&ws.group_did, dto, cx));
            select_channel_and_load(ws.group_did, cid, cx);
            stores.ui.update(cx, |u, cx| {
                u.close_modal(cx);
                u.push_toast(format!("Created #{clean_name}"), ToastKind::Success, cx);
            });
            return;
        }

        let input = CreateChannelInput {
            group_did: ws.group_did.clone(),
            host_origin: ws.host_origin.clone(),
            host_did: ws.host_did.clone(),
            channel_space_uri: None,
            category_rkey: self.selected_category_rkey.clone(),
            name: clean_name.clone(),
            topic,
            order,
            history_policy,
            rolling_days,
            post_policy: self.post_policy,
            unlisted: self.role_gated,
            allowed_roles,
            approval_required: None,
            sequencer_did: ws.config.default_sequencer_did.clone(),
        };

        self.busy = true;
        self.error = None;
        cx.notify();

        let group_did = ws.group_did;
        let engine = AppStores::global(cx).engine.clone();
        let task = runtime::spawn(cx, async move { engine.create_channel(input).await });

        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Ok(ch)) => {
                        let cid = ch.conversation_id.clone();
                        let stores = AppStores::global(cx).clone();
                        stores
                            .workspaces
                            .update(cx, |w, cx| w.upsert_channel(&group_did, ch, cx));
                        select_channel_and_load(group_did, cid, cx);
                        refresh_conversations(cx);
                        refresh_workspaces(cx);
                        stores.ui.update(cx, |u, cx| {
                            u.close_modal(cx);
                            u.push_toast(format!("Created #{clean_name}"), ToastKind::Success, cx);
                        });
                    }
                    Ok(Err(err)) => {
                        this.error = Some(format_channel_error_for_display(&err));
                        cx.notify();
                    }
                    Err(join_err) => {
                        this.error = Some(format!("Create channel cancelled: {join_err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn submit_category(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(ws) = AppStores::global(cx)
            .workspaces
            .read(cx)
            .selected_workspace()
            .cloned()
        else {
            self.error = Some("Select a workspace first.".to_string());
            cx.notify();
            return;
        };
        let name = self.category_name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.error = Some("Enter a category name.".to_string());
            cx.notify();
            return;
        }
        let order = (ws.categories.len() as i64 + 1) * 100;
        let collapsed = self.category_collapsed_default;

        if DemoMode::is_active(cx) {
            let dto = CategoryRecordDto {
                rkey: format!("cat-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                name: name.clone(),
                order,
                collapsed_by_default: collapsed,
                created_at: chrono::Utc::now().to_rfc3339(),
            };
            let stores = AppStores::global(cx).clone();
            stores
                .workspaces
                .update(cx, |w, cx| w.upsert_category(&ws.group_did, dto, cx));
            stores.ui.update(cx, |u, cx| {
                u.close_modal(cx);
                u.push_toast(format!("Created category {name}"), ToastKind::Success, cx);
            });
            return;
        }

        self.busy = true;
        self.error = None;
        cx.notify();

        let group_did = ws.group_did.clone();
        let engine = AppStores::global(cx).engine.clone();
        let name_for_task = name.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .create_category(
                    ws.group_did,
                    ws.host_origin,
                    ws.host_did,
                    name_for_task,
                    order,
                    collapsed,
                )
                .await
        });

        cx.spawn(async move |this, cx| {
            let res = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Ok(cat)) => {
                        let stores = AppStores::global(cx).clone();
                        stores
                            .workspaces
                            .update(cx, |w, cx| w.upsert_category(&group_did, cat, cx));
                        stores.ui.update(cx, |u, cx| {
                            u.close_modal(cx);
                            u.push_toast(
                                format!("Created category {name}"),
                                ToastKind::Success,
                                cx,
                            );
                        });
                    }
                    Ok(Err(err)) => {
                        this.error = Some(format_channel_error_for_display(&err));
                        cx.notify();
                    }
                    Err(join_err) => {
                        this.error = Some(format!("Create category cancelled: {join_err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
}

impl Render for CreateChannelModalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let categories = AppStores::global(cx)
            .workspaces
            .read(cx)
            .selected_workspace()
            .map(|w| w.categories.clone())
            .unwrap_or_default();

        let form: gpui::AnyElement = match self.tab {
            ChannelCreateTab::Channel => div()
                .flex()
                .flex_col()
                .gap(theme.space_3())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Channel Name"),
                        )
                        .child(Input::new(&self.name_input)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Topic"),
                        )
                        .child(Input::new(&self.topic_input)),
                )
                .when(!categories.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_secondary)
                                    .child("Category"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(6.0))
                                    .children(categories.iter().map(|cat| {
                                        let rkey = cat.rkey.clone();
                                        let active = self.selected_category_rkey.as_deref()
                                            == Some(rkey.as_str());
                                        div()
                                            .id(SharedString::from(format!("ch-cat-{rkey}")))
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(theme.radius_sm())
                                            .bg(if active { c.accent_soft } else { c.bg_surface })
                                            .border_1()
                                            .border_color(if active { c.accent } else { hairline })
                                            .text_size(theme.font_size_caption())
                                            .text_color(if active {
                                                c.accent_text
                                            } else {
                                                c.text_secondary
                                            })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                                this.selected_category_rkey = Some(rkey.clone());
                                                cx.notify();
                                            }))
                                            .child(cat.name.clone())
                                    })),
                            ),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Who Can Post (postPolicy)"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(6.0))
                                .children([
                                    (ChannelPostPolicy::AllMembers, "All members"),
                                    (ChannelPostPolicy::ModeratorsAndAdmins, "Mods & admins"),
                                    (ChannelPostPolicy::AdminsOnly, "Admins only"),
                                ].into_iter().map(|(pol, lbl)| {
                                    let active = self.post_policy == pol;
                                    div()
                                        .id(SharedString::from(format!("ch-post-{}", pol.as_wire_str())))
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_sm())
                                        .bg(if active { c.accent_soft } else { c.bg_surface })
                                        .border_1()
                                        .border_color(if active { c.accent } else { hairline })
                                        .text_size(theme.font_size_caption())
                                        .text_color(if active {
                                            c.accent_text
                                        } else {
                                            c.text_secondary
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.post_policy = pol;
                                            cx.notify();
                                        }))
                                        .child(lbl)
                                })),
                        ),
                )
                .child(
                    div()
                        .id("create-channel-history-visibility")
                        .debug_selector(|| "create-channel-history-visibility".into())
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("History Visibility (historyVisibility)"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(6.0))
                                .children([
                                    (
                                        "ch-hist-shared",
                                        ChannelHistoryVisibilityDto::Shared,
                                        "Shared",
                                    ),
                                    (
                                        "ch-hist-rolling",
                                        ChannelHistoryVisibilityDto::RollingDays {
                                            rolling_days: 30,
                                        },
                                        "Rolling days",
                                    ),
                                    (
                                        "ch-hist-from-join",
                                        ChannelHistoryVisibilityDto::FromJoin,
                                        "From join",
                                    ),
                                ]
                                .into_iter()
                                .map(|(id, vis, lbl)| {
                                    let active = matches!(
                                        (self.history_visibility, vis),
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
                                        .px(px(10.0))
                                        .py(px(6.0))
                                        .rounded(theme.radius_sm())
                                        .bg(if active { c.accent_soft } else { c.bg_surface })
                                        .border_1()
                                        .border_color(if active { c.accent } else { hairline })
                                        .text_size(theme.font_size_caption())
                                        .text_color(if active {
                                            c.accent_text
                                        } else {
                                            c.text_secondary
                                        })
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.set_history_visibility(vis, cx);
                                        }))
                                        .child(lbl)
                                })),
                        )
                        .when(
                            matches!(
                                self.history_visibility,
                                ChannelHistoryVisibilityDto::RollingDays { .. }
                            ),
                            |el| {
                                el.child(
                                    div()
                                        .id("create-channel-rolling-days-row")
                                        .debug_selector(|| {
                                            "create-channel-rolling-days-row".into()
                                        })
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(theme.space_2())
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(c.text_secondary)
                                                .child("Rolling window (days):"),
                                        )
                                        .child(
                                            div()
                                                .w(px(96.0))
                                                .child(Input::new(&self.rolling_days_input)),
                                        ),
                                )
                            },
                        )
                        .when(
                            AppStores::global(cx)
                                .workspaces
                                .read(cx)
                                .od1c_enforcement_enabled,
                            |el| {
                                el.child(
                                    div()
                                        .id("create-channel-od1c-note")
                                        .debug_selector(|| "create-channel-od1c-note".into())
                                        .text_size(px(11.0))
                                        .text_color(c.accent_text)
                                        .child(
                                            "OD-1C active: static inviteSecret is stripped automatically; members join via ATProto Space delegation tokens.",
                                        ),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .id("ch-role-gated-toggle")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .p(theme.space_2())
                        .rounded(theme.radius_sm())
                        .bg(c.bg_surface)
                        .border_1()
                        .border_color(if self.role_gated { c.accent } else { hairline })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.role_gated = !this.role_gated;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .child(catmos_icon(
                                    CatmosIcon::Lock,
                                    15.0,
                                    if self.role_gated {
                                        c.accent_text
                                    } else {
                                        c.text_secondary
                                    },
                                ))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(c.text_primary)
                                                .child("Private role-gated channel"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(c.text_secondary)
                                                .child("Creates an unlisted Space restricted to admins & moderators"),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if self.role_gated {
                                    c.accent_text
                                } else {
                                    c.text_secondary
                                })
                                .child(if self.role_gated { "Private" } else { "Default" }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .pt(theme.space_2())
                        .child(
                            div()
                                .id("create-channel-submit")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .min_h(theme.min_hit_target())
                                .px(theme.space_4())
                                .rounded(theme.radius_md())
                                .bg(c.accent)
                                .text_size(theme.font_size_body())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.on_accent)
                                .cursor_pointer()
                                .hover(move |s| s.bg(c.accent_hover))
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    this.submit_channel(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Hash, 15.0, c.on_accent))
                                .child(if self.busy {
                                    "Creating…"
                                } else {
                                    "Create Channel"
                                }),
                        ),
                )
                .into_any_element(),
            ChannelCreateTab::Category => div()
                .flex()
                .flex_col()
                .gap(theme.space_3())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .child("Category Name"),
                        )
                        .child(Input::new(&self.category_name_input)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .pt(theme.space_2())
                        .child(
                            div()
                                .id("create-category-submit")
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .min_h(theme.min_hit_target())
                                .px(theme.space_4())
                                .rounded(theme.radius_md())
                                .bg(c.accent)
                                .text_size(theme.font_size_body())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.on_accent)
                                .cursor_pointer()
                                .hover(move |s| s.bg(c.accent_hover))
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    this.submit_category(cx);
                                }))
                                .child(catmos_icon(CatmosIcon::Plus, 15.0, c.on_accent))
                                .child(if self.busy {
                                    "Creating…"
                                } else {
                                    "Create Category"
                                }),
                        ),
                )
                .into_any_element(),
        };

        div()
            .id("create-channel-modal-backdrop")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .flex()
            .items_center()
            .justify_center()
            .size_full()
            .bg(modal_backdrop_color(&theme))
            .p(theme.space_4())
            .on_click(cx.listener(|this, _ev, _w, cx| this.close(cx)))
            .child(
                div()
                    .id("create-channel-modal-card")
                    .flex()
                    .flex_col()
                    .gap(theme.space_4())
                    .w_full()
                    .max_w(px(480.0))
                    .p(theme.space_5())
                    .rounded(theme.radius_lg())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .on_click(|_ev, _w, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(theme.font_size_headline())
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(c.text_primary)
                                    .child(match self.tab {
                                        ChannelCreateTab::Channel => "New Channel",
                                        ChannelCreateTab::Category => "New Category",
                                    }),
                            )
                            .child(
                                render_icon_close_button("create-channel-modal-close", &theme)
                                    .on_click(cx.listener(|this, _ev, _w, cx| this.close(cx))),
                            ),
                    )
                    .child(
                        div().flex().flex_row().gap(px(6.0)).children(
                            [
                                (ChannelCreateTab::Channel, "Channel"),
                                (ChannelCreateTab::Category, "Category"),
                            ]
                            .into_iter()
                            .map(|(t, lbl)| {
                                let active = self.tab == t;
                                div()
                                    .id(SharedString::from(format!("create-ch-tab-{lbl}")))
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(px(34.0))
                                    .rounded(theme.radius_sm())
                                    .bg(if active { c.accent_soft } else { c.bg_surface })
                                    .border_1()
                                    .border_color(if active { c.accent } else { hairline })
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if active {
                                        c.accent_text
                                    } else {
                                        c.text_secondary
                                    })
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        this.tab = t;
                                        this.error = None;
                                        cx.notify();
                                    }))
                                    .child(lbl)
                            }),
                        ),
                    )
                    .when_some(self.error.clone(), |el, err| {
                        el.child(
                            div()
                                .px(theme.space_3())
                                .py(theme.space_2())
                                .rounded(theme.radius_sm())
                                .bg(c.danger_bg)
                                .text_size(theme.font_size_caption())
                                .text_color(c.danger)
                                .child(err),
                        )
                    })
                    .child(form),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{BrowserOpener, DesktopEngine, DesktopPreferences};
    use gpui::{TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn create_channel_modal_history_visibility_modes_and_validation(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.workspaces.update(cx, |ws, cx| {
                ws.set_od1c_enforcement_enabled(true, cx);
            });
        });

        let (modal, visual_cx) = cx.add_window_view(CreateChannelModalView::new);
        visual_cx.refresh().unwrap();

        assert!(
            visual_cx
                .debug_bounds("create-channel-history-visibility")
                .is_some(),
            "historyVisibility selector must render in CreateChannelModalView"
        );

        modal.update_in(visual_cx, |view, window, cx| {
            assert_eq!(
                view.history_visibility(),
                ChannelHistoryVisibilityDto::Shared
            );
            assert_eq!(
                view.resolve_history_params(cx).expect("shared"),
                (ChannelHistoryPolicy::Shared, None)
            );

            // Switch to FromJoin
            view.set_history_visibility(ChannelHistoryVisibilityDto::FromJoin, cx);
            assert_eq!(
                view.resolve_history_params(cx).expect("fromJoin"),
                (ChannelHistoryPolicy::FromJoin, None)
            );

            // Switch to RollingDays (default 30) and custom 14d
            view.set_history_visibility(
                ChannelHistoryVisibilityDto::RollingDays { rolling_days: 30 },
                cx,
            );
            assert_eq!(
                view.resolve_history_params(cx).expect("rolling 30d"),
                (ChannelHistoryPolicy::Shared, Some(30))
            );
            view.rolling_days_input
                .update(cx, |input, cx| input.set_value("14", window, cx));
            assert_eq!(
                view.resolve_history_params(cx).expect("rolling 14d"),
                (ChannelHistoryPolicy::Shared, Some(14))
            );

            // Reject 0 and non-numeric rolling days
            view.rolling_days_input
                .update(cx, |input, cx| input.set_value("0", window, cx));
            assert!(view.resolve_history_params(cx).is_err());

            view.rolling_days_input
                .update(cx, |input, cx| input.set_value("abc", window, cx));
            assert!(view.resolve_history_params(cx).is_err());
        });
        visual_cx.refresh().unwrap();
    }
}
