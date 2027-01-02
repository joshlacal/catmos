//! Application navigation route, pane toggles, split-pane widths, active modal,
//! and toast queue (`UiState`).

use gpui::Context;

use crate::views::welcome::WelcomeStep;

pub const WORKSPACE_RAIL_WIDTH: f32 = 60.0;

pub const DEFAULT_SIDEBAR_WIDTH: f32 = 292.0;
pub const MIN_SIDEBAR_WIDTH: f32 = 240.0;
pub const MAX_SIDEBAR_WIDTH: f32 = 420.0;

pub const DEFAULT_INSPECTOR_WIDTH: f32 = 320.0;
pub const MIN_INSPECTOR_WIDTH: f32 = 260.0;
pub const MAX_INSPECTOR_WIDTH: f32 = 460.0;

/// Actual pane widths for this frame. A temporary squeeze should not
/// overwrite the widths the user chose with the splitters.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChatLayout {
    pub sidebar: f32,
    pub conversation: f32,
    pub inspector: f32,
}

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
pub enum WorkspaceModalTab {
    #[default]
    Create,
    EnableGroups,
    Join,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveModal {
    #[default]
    None,
    NewConversation,
    CommandPalette,
    Settings(SettingsTab),
    BackupSettings,
    WorkspaceModal(WorkspaceModalTab),
    CreateChannel,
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

/// Reactive GPUI store for top-level navigation, drawers, resizable pane widths,
/// modals, and toasts.
#[derive(Debug)]
pub struct UiState {
    pub route: AppRoute,
    pub welcome_step_override: Option<WelcomeStep>,
    pub sidebar_open: bool,
    pub inspector_open: bool,
    pub sidebar_width: f32,
    pub inspector_width: f32,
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
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            inspector_width: DEFAULT_INSPECTOR_WIDTH,
            active_modal: ActiveModal::None,
            toasts: Vec::new(),
            next_toast_id: 1,
        }
    }

    pub(crate) fn chat_layout(&self, viewport: f32, selected: bool) -> ChatLayout {
        const MIN_CHAT: f32 = 400.0;
        let available = (viewport - MIN_CHAT).max(0.0);
        let inspector = if self.inspector_open && selected {
            self.inspector_width.min(available)
        } else {
            0.0
        };
        let sidebar = if self.sidebar_open && available - inspector >= MIN_SIDEBAR_WIDTH {
            self.sidebar_width.min(available - inspector)
        } else {
            0.0
        };
        ChatLayout {
            sidebar,
            conversation: viewport - sidebar - inspector,
            inspector,
        }
    }

    /// Clamps a sidebar width (in logical pixels) to `[MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH]`.
    pub fn clamp_sidebar_width(width: f32) -> f32 {
        if !width.is_finite() {
            return DEFAULT_SIDEBAR_WIDTH;
        }
        width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH)
    }

    /// Clamps an inspector width (in logical pixels) to `[MIN_INSPECTOR_WIDTH, MAX_INSPECTOR_WIDTH]`.
    pub fn clamp_inspector_width(width: f32) -> f32 {
        if !width.is_finite() {
            return DEFAULT_INSPECTOR_WIDTH;
        }
        width.clamp(MIN_INSPECTOR_WIDTH, MAX_INSPECTOR_WIDTH)
    }

    pub fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let clamped = Self::clamp_sidebar_width(width);
        if (self.sidebar_width - clamped).abs() > f32::EPSILON {
            self.sidebar_width = clamped;
            cx.notify();
        }
    }

    pub fn set_inspector_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let clamped = Self::clamp_inspector_width(width);
        if (self.inspector_width - clamped).abs() > f32::EPSILON {
            self.inspector_width = clamped;
            cx.notify();
        }
    }

    pub fn reset_pane_widths(&mut self, cx: &mut Context<Self>) {
        if (self.sidebar_width - DEFAULT_SIDEBAR_WIDTH).abs() > f32::EPSILON
            || (self.inspector_width - DEFAULT_INSPECTOR_WIDTH).abs() > f32::EPSILON
        {
            self.sidebar_width = DEFAULT_SIDEBAR_WIDTH;
            self.inspector_width = DEFAULT_INSPECTOR_WIDTH;
            cx.notify();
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

    /// Bringing back an automatically hidden sidebar takes priority over
    /// Details if this window can only fit one side panel.
    pub(crate) fn toggle_chat_sidebar(&mut self, viewport: f32, cx: &mut Context<Self>) {
        self.sidebar_open = self.chat_layout(viewport, true).sidebar == 0.0;
        if self.sidebar_open && self.chat_layout(viewport, true).sidebar == 0.0 {
            self.inspector_open = false;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_details_protect_the_conversation_and_restore_the_saved_widths() {
        let ui = UiState {
            sidebar_open: true,
            inspector_open: true,
            ..UiState::default()
        };
        let narrow = ui.chat_layout(720.0, true);
        assert_eq!(
            (narrow.sidebar, narrow.conversation, narrow.inspector),
            (0.0, 400.0, 320.0)
        );
        let wide = ui.chat_layout(1200.0, true);
        assert_eq!(
            (wide.sidebar, wide.conversation, wide.inspector),
            (292.0, 588.0, 320.0)
        );
        let empty = ui.chat_layout(720.0, false);
        assert_eq!((empty.sidebar, empty.inspector), (292.0, 0.0));
        for w in (720..=1400).step_by(10) {
            let layout = ui.chat_layout(w as f32, true);
            assert!(layout.conversation >= 400.0);
            assert!(layout.sidebar == 0.0 || layout.sidebar >= MIN_SIDEBAR_WIDTH);
        }
    }

    #[test]
    fn ui_state_pane_widths_default_and_clamp_safely() {
        let state = UiState::new();
        assert_eq!(state.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(state.sidebar_width, 292.0);
        assert_eq!(state.inspector_width, DEFAULT_INSPECTOR_WIDTH);
        assert_eq!(state.inspector_width, 320.0);

        assert_eq!(UiState::clamp_sidebar_width(100.0), MIN_SIDEBAR_WIDTH);
        assert_eq!(UiState::clamp_sidebar_width(999.0), MAX_SIDEBAR_WIDTH);
        assert_eq!(UiState::clamp_sidebar_width(310.0), 310.0);
        assert_eq!(
            UiState::clamp_sidebar_width(f32::NAN),
            DEFAULT_SIDEBAR_WIDTH
        );

        assert_eq!(UiState::clamp_inspector_width(100.0), MIN_INSPECTOR_WIDTH);
        assert_eq!(UiState::clamp_inspector_width(999.0), MAX_INSPECTOR_WIDTH);
        assert_eq!(UiState::clamp_inspector_width(350.0), 350.0);
        assert_eq!(
            UiState::clamp_inspector_width(f32::INFINITY),
            DEFAULT_INSPECTOR_WIDTH
        );
    }
}
