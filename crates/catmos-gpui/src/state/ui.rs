//! Application navigation route, pane toggles, active modal, and toast queue (`UiState`).

use gpui::Context;

use crate::views::welcome::WelcomeStep;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppRoute {
    #[default]
    Restoring,
    Auth,
    Welcome,
    Workspace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Appearance,
    Notifications,
    Account,
    Shortcuts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveModal {
    #[default]
    None,
    NewConversation,
    CommandPalette,
    Settings(SettingsTab),
    BackupSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub id: u64,
    pub message: String,
    pub kind: ToastKind,
}

/// Reactive GPUI store for top-level navigation, drawers, modals, and toasts.
#[derive(Debug)]
pub struct UiState {
    pub route: AppRoute,
    pub welcome_step_override: Option<WelcomeStep>,
    pub sidebar_open: bool,
    pub inspector_open: bool,
    pub active_modal: ActiveModal,
    pub toasts: Vec<ToastItem>,
    next_toast_id: u64,
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

impl UiState {
    pub fn new() -> Self {
        Self {
            route: AppRoute::Restoring,
            welcome_step_override: None,
            sidebar_open: true,
            inspector_open: false,
            active_modal: ActiveModal::None,
            toasts: Vec::new(),
            next_toast_id: 1,
        }
    }

    pub fn set_route(&mut self, route: AppRoute, cx: &mut Context<Self>) {
        if self.route != route {
            self.route = route;
            if route != AppRoute::Workspace {
                self.active_modal = ActiveModal::None;
            }
            cx.notify();
        }
    }

    pub fn open_welcome_step(&mut self, step: Option<WelcomeStep>, cx: &mut Context<Self>) {
        self.welcome_step_override = step;
        self.route = AppRoute::Welcome;
        self.active_modal = ActiveModal::None;
        cx.notify();
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = !self.inspector_open;
        cx.notify();
    }

    pub fn open_modal(&mut self, modal: ActiveModal, cx: &mut Context<Self>) {
        if self.active_modal != modal {
            self.active_modal = modal;
            cx.notify();
        }
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        if self.active_modal != ActiveModal::None {
            self.active_modal = ActiveModal::None;
            cx.notify();
        }
    }

    pub fn push_toast(
        &mut self,
        message: impl Into<String>,
        kind: ToastKind,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        self.toasts.push(ToastItem {
            id,
            message: message.into(),
            kind,
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
        cx.notify();
        id
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }

    pub fn reset_for_sign_out(&mut self, cx: &mut Context<Self>) {
        self.route = AppRoute::Auth;
        self.welcome_step_override = None;
        self.inspector_open = false;
        self.active_modal = ActiveModal::None;
        cx.notify();
    }
}
