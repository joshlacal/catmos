//! Main 3-pane Catmos workspace shell (`WorkspaceView`):
//! collapsible Sidebar (280–340 px), primary Chat Pane (`ChatHeaderView` +
//! `QuarantineBanner` + `MessageListView` + `ComposerView`, or `EmptyWorkspace`),
//! toggleable right `ConversationInspectorView` (320 px), `ConnectionStatus`
//! strip, `ToastHost`, and modal overlays (`NewConversationDialog`,
//! `CommandPaletteView`, `SettingsDialogView`, `BackupSettingsView`).

use std::sync::Arc;

use catmos_desktop_core::WsConnectionStatus;
use gpui::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};

use crate::audio::AudioPlayerController;
use crate::demo::{DemoConfig, DemoMode};
use crate::platform::{DesktopOs, NotificationRouter, TrayController};
use crate::runtime;
use crate::state::conversations::refresh_conversations;
use crate::state::messages::load_conversation_messages;
use crate::state::{ActiveModal, AppStores, ChatEnrollmentState, ToastItem, ToastKind};
use crate::theme::CatbirdTheme;
use crate::views::chat::{ChatHeaderView, ComposerView, MessageListView, SidebarView};
use crate::views::panels::{
    BackupSettingsView, CommandPaletteView, ConversationInspectorView, NewConversationDialog,
    SettingsDialogView,
};
use crate::views::welcome::WelcomeStep;

const SIDEBAR_WIDTH_PX: f32 = 300.0;
const SIDEBAR_MIN_WIDTH_PX: f32 = 280.0;
const SIDEBAR_MAX_WIDTH_PX: f32 = 340.0;

pub struct WorkspaceView {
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
    last_selected_conversation: Option<String>,
    last_unread_total: u32,
    last_highlighted_message_id: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stores = AppStores::global(cx).clone();
        let sidebar = cx.new(|cx| SidebarView::new(window, cx));
        let chat_header = cx.new(|cx| ChatHeaderView::new(window, cx));
        let message_list = cx.new(|cx| MessageListView::new(window, cx));
        let composer = cx.new(|cx| ComposerView::new(window, cx));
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
        let initial_highlight = stores.messages.read(cx).highlight_message_id.clone();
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

        let messages_sub = cx.observe(&stores.messages, |this, msgs_entity, cx| {
            let next_highlight = msgs_entity.read(cx).highlight_message_id.clone();
            if this.last_highlighted_message_id != next_highlight {
                this.last_highlighted_message_id = next_highlight.clone();
                if let Some(msg_id) = next_highlight {
                    this.message_list.update(cx, |list, cx| {
                        let _ = list.scroll_to_message(&msg_id, cx);
                    });
                }
            }
            cx.notify();
        });

        Self {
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
            last_selected_conversation: initial_selected,
            last_unread_total: initial_unread,
            last_highlighted_message_id: initial_highlight,
            _subscriptions: vec![
                ui_sub,
                enrollment_sub,
                auth_sub,
                prefs_sub,
                convos_sub,
                messages_sub,
            ],
        }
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

        self.new_conversation_modal = None;
        self.command_palette_modal = None;
        self.settings_modal = None;
        self.backup_modal = None;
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
                    c.bg_container_high
                } else {
                    c.danger_bg
                })
                .border_b_1()
                .border_color(if is_warning { c.warning } else { c.danger })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_2())
                        .child(
                            div()
                                .w(theme.space_2())
                                .h(theme.space_2())
                                .rounded(theme.radius_pill())
                                .bg(if is_warning { c.warning } else { c.danger }),
                        )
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
                        .items_center()
                        .justify_center()
                        .min_h(min_h)
                        .px(theme.space_3())
                        .rounded(theme.radius_sm())
                        .bg(c.bg_elevated)
                        .border_1()
                        .border_color(c.border_subtle)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.text_primary)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _ev, _window, cx| {
                            this.retry_realtime_connection(cx);
                        }))
                        .child("Retry"),
                )
                .into_any_element(),
        )
    }

    fn render_empty_workspace(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let stores = AppStores::global(cx);
        let sidebar_open = stores.ui.read(cx).sidebar_open;
        let enrollment = stores.enrollment.read(cx).current.clone();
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(theme.tokens.control.avatar.xl))
                    .h(px(theme.tokens.control.avatar.xl))
                    .rounded(theme.radius_lg())
                    .bg(c.accent)
                    .text_color(c.on_accent)
                    .text_size(theme.font_size_headline())
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .child("C"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_3())
                    .py(theme.space_1())
                    .rounded(theme.radius_pill())
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(c.border_subtle)
                    .child(
                        div()
                            .w(theme.space_2())
                            .h(theme.space_2())
                            .rounded(theme.radius_pill())
                            .bg(c.encryption_shield),
                    )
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
                    .child("Select a conversation"),
            )
            .child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(c.text_secondary)
                    .child("Pick a chat from the sidebar, or say hi to someone new."),
            );

        if enrollment.state == ChatEnrollmentState::Enrolling {
            inner = inner.child(
                div()
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded(theme.radius_sm())
                    .bg(c.accent_soft)
                    .text_color(c.accent_text)
                    .text_size(theme.font_size_caption())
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
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(c.border_subtle)
                    .cursor_pointer()
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| {
                            u.open_welcome_step(Some(WelcomeStep::Protect), cx);
                        });
                    }))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_primary)
                            .child("Protect your encrypted history with a recovery code"),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.accent_text)
                            .child("Back up →"),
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
                    .items_center()
                    .justify_center()
                    .min_h(min_h)
                    .px(theme.space_4())
                    .rounded(theme.radius_sm())
                    .bg(c.accent)
                    .text_color(c.on_accent)
                    .text_size(theme.font_size_body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| u.open_modal(ActiveModal::NewConversation, cx));
                    }))
                    .child("New conversation"),
            )
            .child(
                div()
                    .id("empty-workspace-command-palette")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_h(min_h)
                    .px(theme.space_4())
                    .rounded(theme.radius_sm())
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(c.border_subtle)
                    .text_color(c.text_primary)
                    .text_size(theme.font_size_body())
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| u.open_modal(ActiveModal::CommandPalette, cx));
                    }))
                    .child(format!("Search ({shortcut_label})")),
            );

        if !sidebar_open {
            actions = actions.child(
                div()
                    .id("empty-workspace-show-sidebar")
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_h(min_h)
                    .px(theme.space_3())
                    .rounded(theme.radius_sm())
                    .bg(c.bg_container_high)
                    .border_1()
                    .border_color(c.border_subtle)
                    .text_color(c.text_primary)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| u.toggle_sidebar(cx));
                    }))
                    .child("Sidebar"),
            );
        }

        inner = inner.child(actions);

        div()
            .id("empty-workspace")
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .flex_1()
            .size_full()
            .bg(c.bg_app)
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
                    let accent_color = match toast.kind {
                        ToastKind::Info => c.accent,
                        ToastKind::Success => c.success,
                        ToastKind::Warning => c.warning,
                        ToastKind::Error => c.danger,
                    };
                    let toast_id = toast.id;
                    div()
                        .id(SharedString::from(format!("workspace-toast-{toast_id}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_3())
                        .px(theme.space_3())
                        .py(theme.space_2())
                        .rounded(theme.radius_md())
                        .bg(c.bg_elevated)
                        .border_1()
                        .border_color(accent_color)
                        .child(
                            div()
                                .flex_1()
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_primary)
                                .child(toast.message.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "workspace-toast-dismiss-{toast_id}"
                                )))
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_w(min_h)
                                .min_h(min_h)
                                .rounded(theme.radius_sm())
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.text_secondary)
                                .cursor_pointer()
                                .on_click(cx.listener(move |_this, _ev, _window, cx| {
                                    let ui = AppStores::global(cx).ui.clone();
                                    ui.update(cx, |u, cx| u.dismiss_toast(toast_id, cx));
                                }))
                                .child("×"),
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
        let (sidebar_open, inspector_open, toasts) = {
            let ui = stores.ui.read(cx);
            (ui.sidebar_open, ui.inspector_open, ui.toasts.clone())
        };
        let has_selected_convo = stores.conversations.read(cx).selected_id.is_some();

        let center_pane: gpui::AnyElement = if has_selected_convo {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(c.bg_app)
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

        let mut main_row = div().flex().flex_row().flex_1().min_h_0().w_full();

        if sidebar_open {
            main_row = main_row.child(
                div()
                    .w(px(SIDEBAR_WIDTH_PX))
                    .min_w(px(SIDEBAR_MIN_WIDTH_PX))
                    .max_w(px(SIDEBAR_MAX_WIDTH_PX))
                    .flex_shrink_0()
                    .h_full()
                    .child(self.sidebar.clone()),
            );
        }

        main_row = main_row.child(center_pane);

        if inspector_open && has_selected_convo {
            main_row = main_row.child(self.inspector.clone());
        }

        let mut root = div()
            .id("catmos-workspace-shell")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(c.bg_app)
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family());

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
