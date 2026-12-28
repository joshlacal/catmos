//! Main 3-pane Catmos workspace shell (`WorkspaceView`):
//! collapsible & draggable translucent Sidebar, clean chat canvas stage
//! (`ChatHeaderView` + `QuarantineBanner` + `MessageListView` + `ComposerView`,
//! or `EmptyWorkspace`), toggleable & draggable right `ConversationInspectorView`,
//! `ConnectionStatus` strip, frosted `ToastHost`, and modal overlays
//! (`NewConversationDialog`, `CommandPaletteView`, `SettingsDialogView`,
//! `BackupSettingsView`).

use std::sync::Arc;

use catmos_desktop_core::WsConnectionStatus;
use gpui::{
    App, AppContext, Context, CursorStyle, Entity, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, WindowControlArea, div,
    prelude::FluentBuilder as _, px,
};

use crate::assets::{CatmosIcon, catbird_brand_mark, catmos_icon};
use crate::audio::AudioPlayerController;
use crate::demo::{DemoConfig, DemoMode};
use crate::platform::{DesktopOs, NotificationRouter, TrayController};
use crate::runtime;
use crate::state::auth::begin_group_member_signin_flow;
use crate::state::conversations::refresh_conversations;
use crate::state::messages::load_conversation_messages;
use crate::state::ui::{
    MAX_INSPECTOR_WIDTH, MAX_SIDEBAR_WIDTH, MIN_INSPECTOR_WIDTH, MIN_SIDEBAR_WIDTH,
    WORKSPACE_RAIL_WIDTH,
};
use crate::state::{
    ActiveModal, AppStores, ChatEnrollmentState, GroupSessionChatState, ToastItem, ToastKind,
};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::with_alpha;
use crate::views::chat::{ChatHeaderView, ComposerView, MessageListView, SidebarView};
use crate::views::panels::{
    BackupSettingsView, CommandPaletteView, ConversationInspectorView, CreateChannelModalView,
    NewConversationDialog, SettingsDialogView, WorkspaceModalView,
};
use crate::views::welcome::WelcomeStep;
use crate::views::workspace_rail::WorkspaceRailView;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResizePane {
    Sidebar,
    Inspector,
}

#[derive(Debug, Clone, Copy)]
struct ActivePaneResize {
    pane: ResizePane,
    start_x: f32,
    start_width: f32,
}

pub struct WorkspaceView {
    workspace_rail: Entity<WorkspaceRailView>,
    sidebar: Entity<SidebarView>,
    chat_header: Entity<ChatHeaderView>,
    message_list: Entity<MessageListView>,
    composer: Entity<ComposerView>,
    inspector: Entity<ConversationInspectorView>,
    active_modal_kind: ActiveModal,
    new_conversation_modal: Option<Entity<NewConversationDialog>>,
    command_palette_modal: Option<Entity<CommandPaletteView>>,
    settings_modal: Option<Entity<SettingsDialogView>>,
    backup_modal: Option<Entity<BackupSettingsView>>,
    workspace_modal: Option<Entity<WorkspaceModalView>>,
    create_channel_modal: Option<Entity<CreateChannelModalView>>,
    last_selected_conversation: Option<String>,
    last_unread_total: u32,
    active_resize: Option<ActivePaneResize>,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stores = AppStores::global(cx).clone();
        let workspace_rail = cx.new(|cx| WorkspaceRailView::new(window, cx));
        let chat_header = cx.new(|cx| ChatHeaderView::new(window, cx));
        let message_list = cx.new(|cx| MessageListView::new(window, cx));
        let composer = cx.new(|cx| ComposerView::new(window, cx));
        let sidebar = cx.new(|cx| {
            let composer = composer.clone();
            SidebarView::new(window, cx).on_select_conversation(move |_, window, cx| {
                let composer = composer.clone();
                // Wait until the composer has switched its draft and availability.
                window.defer(cx, move |window, cx| {
                    composer.update(cx, |view, cx| {
                        if view.is_disabled(cx) {
                            window.blur(cx);
                        } else {
                            view.focus_input(window, cx);
                        }
                    });
                });
            })
        });
        let is_demo = DemoMode::is_active(cx);
        let inspector = cx.new(|cx| {
            let mut view = ConversationInspectorView::new_with_auto_load(window, cx, !is_demo);
            if is_demo {
                view.set_members_for_test(DemoConfig::sample_group_members(), cx);
            }
            view
        });

        let initial_selected = stores.conversations.read(cx).selected_id.clone();
        let initial_unread = stores.conversations.read(cx).total_unread();
        if let Some(tray) = cx.try_global::<TrayController>() {
            tray.set_unread(initial_unread);
        }

        let ui_sub = cx.observe(&stores.ui, |_, _, cx| cx.notify());
        let enrollment_sub = cx.observe(&stores.enrollment, |_, _, cx| cx.notify());
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());

        let convos_sub = cx.observe(&stores.conversations, |this, convos_entity, cx| {
            let (next_selected, next_unread) = {
                let c = convos_entity.read(cx);
                (c.selected_id.clone(), c.total_unread())
            };
            if this.last_selected_conversation != next_selected {
                this.last_selected_conversation = next_selected.clone();
                if let Some(audio) = cx.try_global::<AudioPlayerController>() {
                    audio.evict_on_conversation_switch();
                }
                if let Some(cid) = &next_selected {
                    NotificationRouter::dismiss_conversation(cx, cid).detach();
                }
            }
            if this.last_unread_total != next_unread {
                this.last_unread_total = next_unread;
                if let Some(tray) = cx.try_global::<TrayController>() {
                    tray.set_unread(next_unread);
                }
            }
            cx.notify();
        });

        let messages_sub = cx.observe(&stores.messages, |_, _, cx| cx.notify());
        let workspaces_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());

        Self {
            workspace_rail,
            sidebar,
            chat_header,
            message_list,
            composer,
            inspector,
            active_modal_kind: ActiveModal::None,
            new_conversation_modal: None,
            command_palette_modal: None,
            settings_modal: None,
            backup_modal: None,
            workspace_modal: None,
            create_channel_modal: None,
            last_selected_conversation: initial_selected,
            last_unread_total: initial_unread,
            active_resize: None,
            _subscriptions: vec![
                ui_sub,
                enrollment_sub,
                auth_sub,
                prefs_sub,
                convos_sub,
                messages_sub,
                workspaces_sub,
            ],
        }
    }

    pub fn workspace_rail(&self) -> &Entity<WorkspaceRailView> {
        &self.workspace_rail
    }

    pub fn sidebar(&self) -> &Entity<SidebarView> {
        &self.sidebar
    }

    pub fn chat_header(&self) -> &Entity<ChatHeaderView> {
        &self.chat_header
    }

    pub fn message_list(&self) -> &Entity<MessageListView> {
        &self.message_list
    }

    pub fn composer(&self) -> &Entity<ComposerView> {
        &self.composer
    }

    pub fn inspector(&self) -> &Entity<ConversationInspectorView> {
        &self.inspector
    }

    pub fn settings_modal(&self) -> Option<&Entity<SettingsDialogView>> {
        self.settings_modal.as_ref()
    }

    pub fn command_palette_modal(&self) -> Option<&Entity<CommandPaletteView>> {
        self.command_palette_modal.as_ref()
    }

    pub fn backup_modal(&self) -> Option<&Entity<BackupSettingsView>> {
        self.backup_modal.as_ref()
    }

    pub fn new_conversation_modal(&self) -> Option<&Entity<NewConversationDialog>> {
        self.new_conversation_modal.as_ref()
    }

    pub fn workspace_modal(&self) -> Option<&Entity<WorkspaceModalView>> {
        self.workspace_modal.as_ref()
    }

    pub fn create_channel_modal(&self) -> Option<&Entity<CreateChannelModalView>> {
        self.create_channel_modal.as_ref()
    }

    /// Seeds deterministic group members into the inspector for `--demo` QA mode.
    pub fn seed_demo_inspector_members(&mut self, cx: &mut Context<Self>) {
        self.inspector.update(cx, |inspector, cx| {
            inspector.set_members_for_test(DemoConfig::sample_group_members(), cx);
        });
    }

    /// Navigates directly to `(conversation_id, message_id)`, closes any open modal,
    /// highlights the message, and scrolls the virtualized timeline to it.
    pub fn jump_to_message(
        &mut self,
        conversation_id: String,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        select_and_highlight_message(conversation_id, message_id.clone(), cx);
        self.message_list.update(cx, |list, cx| {
            let _ = list.scroll_to_message(&message_id, cx);
        });
        cx.notify();
    }

    fn begin_pane_resize(
        &mut self,
        pane: ResizePane,
        ev: &MouseDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let ui = AppStores::global(cx).ui.clone();
        if ev.click_count >= 2 {
            self.active_resize = None;
            ui.update(cx, |u, cx| u.reset_pane_widths(cx));
            cx.notify();
            return;
        }
        // Measure the divider the user actually grabbed, even if the
        // window is currently too small for their saved pane widths.
        let selected = AppStores::global(cx)
            .conversations
            .read(cx)
            .selected_id
            .is_some();
        let layout = ui.read(cx).chat_layout(
            (f32::from(window.viewport_size().width) - WORKSPACE_RAIL_WIDTH).max(400.0),
            selected,
        );
        let start_width = match pane {
            ResizePane::Sidebar => layout.sidebar,
            ResizePane::Inspector => layout.inspector,
        };
        self.active_resize = Some(ActivePaneResize {
            pane,
            start_x: f32::from(ev.position.x),
            start_width,
        });
        cx.notify();
    }

    fn update_pane_resize(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.active_resize else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.active_resize = None;
            cx.notify();
            return;
        }
        let delta = f32::from(ev.position.x) - drag.start_x;
        let ui = AppStores::global(cx).ui.clone();
        match drag.pane {
            ResizePane::Sidebar => {
                ui.update(cx, |u, cx| {
                    u.set_sidebar_width(drag.start_width + delta, cx)
                });
            }
            ResizePane::Inspector => {
                ui.update(cx, |u, cx| {
                    u.set_inspector_width(drag.start_width - delta, cx);
                });
            }
        }
    }

    fn finish_pane_resize(&mut self, _ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.active_resize.take().is_some() {
            cx.notify();
        }
    }

    fn render_resize_handle(
        &self,
        id: &'static str,
        pane: ResizePane,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let accent = theme.colors.accent;
        let is_dragging = self.active_resize.is_some_and(|d| d.pane == pane);
        let group_name = SharedString::from(format!("{id}-grp"));
        let hover_line = with_alpha(accent, 0.55);

        // Zero-width flow anchor with an overlaid 6px centered grab target so the adjacent
        // pane's 1px `hairline_subtle()` renders seamlessly with zero extra gutter.
        div().relative().w(px(0.0)).h_full().flex_shrink_0().child(
            div()
                .id(id)
                .group(group_name.clone())
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(-3.0))
                .w(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev, window, cx| {
                        this.begin_pane_resize(pane, ev, window, cx);
                    }),
                )
                .child(
                    div()
                        .w(px(2.0))
                        .h_full()
                        .when(is_dragging, |el| el.bg(accent))
                        .when(!is_dragging, move |el| {
                            el.group_hover(group_name, move |s| s.bg(hover_line))
                        }),
                ),
        )
    }

    fn sync_active_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let desired = AppStores::global(cx).ui.read(cx).active_modal;
        if desired == self.active_modal_kind {
            return;
        }

        // Switching between tabs inside an already-open SettingsDialog keeps the same instance.
        if let (ActiveModal::Settings(_), ActiveModal::Settings(new_tab)) =
            (self.active_modal_kind, desired)
            && let Some(settings) = &self.settings_modal
        {
            settings.update(cx, |dialog, cx| dialog.set_tab(new_tab, cx));
            self.active_modal_kind = desired;
            return;
        }
        if let (ActiveModal::WorkspaceModal(_), ActiveModal::WorkspaceModal(new_tab)) =
            (self.active_modal_kind, desired)
            && let Some(ws_modal) = &self.workspace_modal
        {
            ws_modal.update(cx, |dialog, cx| dialog.set_tab(new_tab, cx));
            self.active_modal_kind = desired;
            return;
        }

        self.new_conversation_modal = None;
        self.command_palette_modal = None;
        self.settings_modal = None;
        self.backup_modal = None;
        self.workspace_modal = None;
        self.create_channel_modal = None;
        self.active_modal_kind = desired;

        match desired {
            ActiveModal::None => {}
            ActiveModal::NewConversation => {
                let on_created = Arc::new(|conversation_id: String, cx: &mut App| {
                    let stores = AppStores::global(cx).clone();
                    stores.conversations.update(cx, |c, cx| {
                        c.select(Some(conversation_id.clone()), cx);
                    });
                    stores.ui.update(cx, |u, cx| u.close_modal(cx));
                    refresh_conversations(cx);
                    load_conversation_messages(conversation_id, cx);
                });
                let modal =
                    cx.new(|cx| NewConversationDialog::new(window, cx).with_on_created(on_created));
                self.new_conversation_modal = Some(modal);
            }
            ActiveModal::CommandPalette => {
                let on_select = Arc::new(|convo_id: String, msg_id: String, cx: &mut App| {
                    select_and_highlight_message(convo_id, msg_id, cx);
                });
                let modal = cx.new(|cx| {
                    CommandPaletteView::new(window, cx).with_on_select_message(on_select)
                });
                self.command_palette_modal = Some(modal);
            }
            ActiveModal::Settings(tab) => {
                let modal = cx.new(|cx| {
                    let mut dialog = SettingsDialogView::new(window, cx);
                    dialog.set_tab(tab, cx);
                    dialog
                });
                self.settings_modal = Some(modal);
            }
            ActiveModal::BackupSettings => {
                let is_demo = DemoMode::is_active(cx);
                let modal = cx.new(|cx| {
                    let mut view = BackupSettingsView::new_with_auto_load(window, cx, !is_demo);
                    if is_demo {
                        let (current_id, devices) = DemoConfig::sample_registered_devices();
                        view.set_state_for_test(
                            Some(DemoConfig::sample_backup_status()),
                            current_id,
                            devices,
                            cx,
                        );
                    }
                    view
                });
                self.backup_modal = Some(modal);
            }
            ActiveModal::WorkspaceModal(tab) => {
                let modal = cx.new(|cx| WorkspaceModalView::new(tab, window, cx));
                self.workspace_modal = Some(modal);
            }
            ActiveModal::CreateChannel => {
                let modal = cx.new(|cx| CreateChannelModalView::new(window, cx));
                self.create_channel_modal = Some(modal);
            }
        }
    }

    fn retry_realtime_connection(&mut self, cx: &mut Context<Self>) {
        let engine = AppStores::global(cx).engine.clone();
        runtime::spawn(cx, async move {
            let _ = engine.subscribe_all_events().await;
        })
        .detach();
        refresh_conversations(cx);
    }

    fn render_connection_strip(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let stores = AppStores::global(cx);
        stores.auth.read(cx).user.as_ref()?;
        let status = stores.conversations.read(cx).connection_status.clone();
        let (label, is_warning) = match status {
            WsConnectionStatus::Connected | WsConnectionStatus::Connecting => return None,
            WsConnectionStatus::Disconnected => ("Realtime stream disconnected".to_string(), false),
            WsConnectionStatus::Reconnecting {
                attempt,
                retry_in_secs,
            } => (
                format!("Reconnecting (attempt {attempt}, retrying in {retry_in_secs}s)…"),
                true,
            ),
            WsConnectionStatus::RateLimited { retry_in_secs } => (
                format!("Rate limited by delivery service — retrying in {retry_in_secs}s…"),
                true,
            ),
        };

        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        Some(
            div()
                .id("workspace-connection-strip")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(theme.space_3())
                .w_full()
                .px(theme.space_4())
                .py(theme.space_1())
                .bg(if is_warning {
                    with_alpha(c.warning, 0.14)
                } else {
                    c.danger_bg
                })
                .border_b_1()
                .border_color(if is_warning {
                    with_alpha(c.warning, 0.35)
                } else {
                    with_alpha(c.danger, 0.35)
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_2())
                        .child(catmos_icon(
                            if is_warning {
                                CatmosIcon::AlertTriangle
                            } else {
                                CatmosIcon::WifiOff
                            },
                            15.0,
                            if is_warning { c.warning } else { c.danger },
                        ))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_warning { c.text_primary } else { c.danger })
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .id("workspace-connection-retry")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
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
                            this.retry_realtime_connection(cx);
                        }))
                        .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.text_primary))
                        .child("Retry"),
                )
                .into_any_element(),
        )
    }

    fn render_empty_workspace(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let stores = AppStores::global(cx);
        let sidebar_open = stores.ui.read(cx).sidebar_open;
        let enrollment = stores.enrollment.read(cx).current.clone();
        let (active_group_session, group_session_chat_state) = {
            let ws = stores.workspaces.read(cx);
            (ws.active_group_session.clone(), ws.group_session_chat_state)
        };
        let group_handle = stores
            .auth
            .read(cx)
            .user
            .as_ref()
            .map(|u| u.handle.clone())
            .unwrap_or_else(|| "group".to_string());

        if let Some((_, member_did)) = active_group_session
            && group_session_chat_state != GroupSessionChatState::Ready
        {
            let checking = group_session_chat_state == GroupSessionChatState::CheckingMemberSession;
            let member_for_cta = member_did.clone();
            let top_drag_strip = cfg!(target_os = "macos").then(|| {
                div()
                    .id("empty-workspace-mac-drag")
                    .window_control_area(WindowControlArea::Drag)
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(theme.chat_bar_height())
            });
            let mut prompt = div()
                .id("group-session-member-signin-prompt")
                .debug_selector(|| "group-session-member-signin-prompt".into())
                .flex()
                .flex_col()
                .items_center()
                .gap(theme.space_4())
                .w_full()
                .max_w(px(460.0))
                .p(theme.space_6())
                .child(catbird_brand_mark(56.0, true).shadow(theme.brand_glow_shadow()))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .px(theme.space_3())
                        .py(px(5.0))
                        .rounded(theme.radius_pill())
                        .bg(theme.floating_pill_bg())
                        .border_1()
                        .border_color(hairline)
                        .child(catmos_icon(CatmosIcon::Lock, 13.0, c.accent_text))
                        .child(
                            div()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_secondary)
                                .child(if checking {
                                    "Checking personal account…"
                                } else {
                                    "Encrypted chat is paused"
                                }),
                        ),
                )
                .child(
                    div()
                        .text_size(theme.font_size_headline())
                        .font_weight(FontWeight::BOLD)
                        .text_color(c.text_primary)
                        .text_center()
                        .child(if checking {
                            "Verifying member session".to_string()
                        } else {
                            format!("Sign in as {member_did}")
                        }),
                )
                .child(
                    div()
                        .text_size(theme.font_size_body())
                        .text_color(c.text_secondary)
                        .text_center()
                        .child(if checking {
                            format!(
                                "Acting as @{group_handle} via {member_did}. Checking whether {member_did} is signed in on this device…"
                            )
                        } else {
                            format!(
                                "You’re acting as @{group_handle} via {member_did}. Group accounts never enroll in encrypted chat — sign in as {member_did} on this device to open workspace #channels."
                            )
                        }),
                );

            if !checking {
                prompt = prompt.child(
                    div()
                        .id("group-session-member-signin-cta")
                        .debug_selector(|| "group-session-member-signin-cta".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(7.0))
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
                        .on_click(cx.listener(move |_this, _ev, _window, cx| {
                            begin_group_member_signin_flow(member_for_cta.clone(), cx);
                        }))
                        .child(catmos_icon(CatmosIcon::Key, 15.0, c.on_accent))
                        .child(format!("Sign in as {member_did}")),
                );
            }

            return div()
                .id("empty-workspace")
                .relative()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .flex_1()
                .size_full()
                .bg(theme.chat_canvas_bg())
                .when_some(top_drag_strip, |el, strip| el.child(strip))
                .child(prompt)
                .into_any_element();
        }

        let show_protect = enrollment.is_usable() && !enrollment.protected;
        let shortcut_label = if cx.platform_info().os == DesktopOs::Mac {
            "⌘K"
        } else {
            "Ctrl+K"
        };

        let mut inner = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.space_4())
            .w_full()
            .max_w(px(420.0))
            .p(theme.space_6())
            .child(catbird_brand_mark(56.0, true).shadow(theme.brand_glow_shadow()))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(theme.space_3())
                    .py(px(5.0))
                    .rounded(theme.radius_pill())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .child(catmos_icon(
                        CatmosIcon::ShieldCheck,
                        13.0,
                        c.encryption_shield,
                    ))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c.text_secondary)
                            .child("End-to-end encrypted"),
                    ),
            )
            .child(
                div()
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.text_primary)
                    .text_center()
                    .child("Select a conversation"),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .text_center()
                    .child("Pick a chat from the sidebar, or start a new encrypted thread."),
            );

        if enrollment.state == ChatEnrollmentState::Enrolling {
            inner = inner.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded(theme.radius_pill())
                    .bg(c.accent_soft)
                    .text_color(c.accent_text)
                    .text_size(theme.font_size_caption())
                    .child(catmos_icon(CatmosIcon::Lock, 13.0, c.accent_text))
                    .child("Setting up encryption…"),
            );
        } else if show_protect {
            inner = inner.child(
                div()
                    .id("empty-workspace-protect-cta")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .w_full()
                    .min_h(min_h)
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded(theme.radius_md())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| {
                            u.open_welcome_step(Some(WelcomeStep::Protect), cx);
                        });
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_2())
                            .child(catmos_icon(CatmosIcon::Key, 15.0, c.accent_text))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_primary)
                                    .child("Protect your encrypted history with a recovery code"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.accent_text)
                            .child("Back up")
                            .child(catmos_icon(CatmosIcon::ArrowRight, 13.0, c.accent_text)),
                    ),
            );
        }

        let mut actions = div()
            .flex()
            .flex_row()
            .gap(theme.space_2())
            .w_full()
            .child(
                div()
                    .id("empty-workspace-new-convo")
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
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
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| u.open_modal(ActiveModal::NewConversation, cx));
                    }))
                    .child(catmos_icon(CatmosIcon::SquarePen, 15.0, c.on_accent))
                    .child("New chat"),
            )
            .child(
                div()
                    .id("empty-workspace-command-palette")
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
                    .min_h(min_h)
                    .px(theme.space_4())
                    .rounded(theme.radius_md())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .text_color(c.text_primary)
                    .text_size(theme.font_size_body())
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| u.open_modal(ActiveModal::CommandPalette, cx));
                    }))
                    .child(catmos_icon(CatmosIcon::Search, 15.0, c.text_secondary))
                    .child(format!("Search ({shortcut_label})")),
            );

        if !sidebar_open {
            actions = actions.child(
                div()
                    .id("empty-workspace-show-sidebar")
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .min_h(min_h)
                    .px(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .text_color(c.text_primary)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| u.toggle_sidebar(cx));
                    }))
                    .child(catmos_icon(CatmosIcon::PanelLeft, 15.0, c.text_primary))
                    .child("Sidebar"),
            );
        }

        inner = inner.child(actions);

        let top_drag_strip = cfg!(target_os = "macos").then(|| {
            div()
                .id("empty-workspace-mac-drag")
                .window_control_area(WindowControlArea::Drag)
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(theme.chat_bar_height())
        });

        div()
            .id("empty-workspace")
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_1()
            .size_full()
            .bg(theme.chat_canvas_bg())
            .when_some(top_drag_strip, |el, strip| el.child(strip))
            .child(inner)
            .into_any_element()
    }

    fn render_toasts(
        &self,
        toasts: &[ToastItem],
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if toasts.is_empty() {
            return None;
        }
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();

        Some(
            div()
                .id("workspace-toast-host")
                .absolute()
                .bottom(theme.space_4())
                .right(theme.space_4())
                .flex()
                .flex_col()
                .gap(theme.space_2())
                .max_w(px(380.0))
                .children(toasts.iter().map(|toast| {
                    let (icon, accent_color) = match toast.kind {
                        ToastKind::Info => (CatmosIcon::Info, c.accent),
                        ToastKind::Success => (CatmosIcon::Check, c.success),
                        ToastKind::Warning => (CatmosIcon::AlertTriangle, c.warning),
                        ToastKind::Error => (CatmosIcon::AlertTriangle, c.danger),
                    };
                    let toast_id = toast.id;
                    let dismiss_grp =
                        SharedString::from(format!("workspace-toast-dismiss-grp-{toast_id}"));
                    div()
                        .id(SharedString::from(format!("workspace-toast-{toast_id}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_2())
                        .pl(theme.space_3())
                        .pr(px(4.0))
                        .py(px(4.0))
                        .rounded_xl()
                        .bg(theme.floating_pill_bg())
                        .border_1()
                        .border_color(hairline)
                        .shadow(theme.floating_shadow())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded_full()
                                .flex_shrink_0()
                                .bg(with_alpha(accent_color, 0.16))
                                .child(catmos_icon(icon, 13.0, accent_color)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c.text_primary)
                                .child(toast.message.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "workspace-toast-dismiss-{toast_id}"
                                )))
                                .group(dismiss_grp.clone())
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_w(min_h)
                                .min_h(min_h)
                                .cursor_pointer()
                                .on_click(cx.listener(move |_this, _ev, _window, cx| {
                                    let ui = AppStores::global(cx).ui.clone();
                                    ui.update(cx, |u, cx| u.dismiss_toast(toast_id, cx));
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .rounded_full()
                                        .group_hover(dismiss_grp, move |s| s.bg(hover_bg))
                                        .child(catmos_icon(CatmosIcon::X, 13.0, c.text_secondary)),
                                ),
                        )
                }))
                .into_any_element(),
        )
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_active_modal(window, cx);

        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let stores = AppStores::global(cx);
        let has_selected_convo = stores.conversations.read(cx).selected_id.is_some();
        let ui = stores.ui.read(cx);
        let layout = ui.chat_layout(
            (f32::from(window.viewport_size().width) - WORKSPACE_RAIL_WIDTH).max(400.0),
            has_selected_convo,
        );
        let toasts = ui.toasts.clone();

        let center_pane: gpui::AnyElement = if has_selected_convo {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(theme.chat_canvas_bg())
                .child(self.chat_header.clone())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(self.message_list.clone()),
                )
                .child(self.composer.clone())
                .into_any_element()
        } else {
            self.render_empty_workspace(cx)
        };

        let mut main_row = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(self.workspace_rail.clone());

        if layout.sidebar > 0.0 {
            main_row = main_row
                .child(
                    div()
                        .w(px(layout.sidebar))
                        .min_w(px(MIN_SIDEBAR_WIDTH))
                        .max_w(px(MAX_SIDEBAR_WIDTH))
                        .flex_shrink_0()
                        .h_full()
                        .child(self.sidebar.clone()),
                )
                .child(self.render_resize_handle(
                    "workspace-sidebar-resize-handle",
                    ResizePane::Sidebar,
                    cx,
                ));
        }

        main_row = main_row.child(center_pane);

        if layout.inspector > 0.0 {
            main_row = main_row
                .child(self.render_resize_handle(
                    "workspace-inspector-resize-handle",
                    ResizePane::Inspector,
                    cx,
                ))
                .child(
                    div()
                        .w(px(layout.inspector))
                        .min_w(px(MIN_INSPECTOR_WIDTH))
                        .max_w(px(MAX_INSPECTOR_WIDTH))
                        .flex_shrink_0()
                        .h_full()
                        .child(self.inspector.clone()),
                );
        }

        // No opaque `.bg(...)` on the outer shell so `sidebar_glass_bg()` vibrancy
        // shines directly through the blurred macOS / Windows Mica window backdrop.
        let mut root = div()
            .id("catmos-workspace-shell")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .when(self.active_resize.is_some(), |el| {
                el.cursor(CursorStyle::ResizeLeftRight)
            })
            .on_mouse_move(cx.listener(|this, ev, _window, cx| {
                this.update_pane_resize(ev, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev, _window, cx| {
                    this.finish_pane_resize(ev, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev, _window, cx| {
                    this.finish_pane_resize(ev, cx);
                }),
            );

        if let Some(strip) = self.render_connection_strip(cx) {
            root = root.child(strip);
        }

        root = root.child(main_row);

        if let Some(toast_host) = self.render_toasts(&toasts, cx) {
            root = root.child(toast_host);
        }

        let active_modal_el: Option<gpui::AnyElement> =
            if let Some(modal) = &self.new_conversation_modal {
                Some(modal.clone().into_any_element())
            } else if let Some(modal) = &self.command_palette_modal {
                Some(modal.clone().into_any_element())
            } else if let Some(modal) = &self.settings_modal {
                Some(modal.clone().into_any_element())
            } else if let Some(modal) = &self.workspace_modal {
                Some(modal.clone().into_any_element())
            } else if let Some(modal) = &self.create_channel_modal {
                Some(modal.clone().into_any_element())
            } else {
                self.backup_modal
                    .as_ref()
                    .map(|modal| modal.clone().into_any_element())
            };

        if let Some(modal) = active_modal_el {
            root = root.child(div().absolute().inset_0().child(modal));
        }

        root
    }
}

/// Shared navigation helper used by `CommandPaletteView` and `WorkspaceView::jump_to_message`.
pub fn select_and_highlight_message(conversation_id: String, message_id: String, cx: &mut App) {
    let stores = AppStores::global(cx).clone();
    let needs_load = stores
        .messages
        .read(cx)
        .messages_for(&conversation_id)
        .is_empty();

    let target_ws_did = stores
        .workspaces
        .read(cx)
        .workspace_for_conversation(&conversation_id)
        .map(|(ws, _)| ws.group_did.clone());
    stores.workspaces.update(cx, |ws, cx| match target_ws_did {
        Some(group_did) => ws.select_workspace(group_did, cx),
        None => ws.select_direct_messages(cx),
    });
    stores.conversations.update(cx, |convos, cx| {
        convos.select(Some(conversation_id.clone()), cx);
    });
    stores.messages.update(cx, |msgs, cx| {
        msgs.set_highlight(Some(message_id), cx);
    });
    stores.ui.update(cx, |ui, cx| {
        ui.close_modal(cx);
    });
    if needs_load {
        load_conversation_messages(conversation_id, cx);
    }
}
