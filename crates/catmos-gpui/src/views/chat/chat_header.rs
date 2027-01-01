//! Chat header (`ChatHeaderView`) and MLS Layer 3 quarantine banner
//! (`QuarantineBanner`) with admin `confirm_manual_reset` confirmation flow and
//! non-admin history sync/reindex guidance.

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::{ChannelPostPolicy, MemberRole, WorkspaceBindingStatus};
use gpui::{
    AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window,
    WindowControlArea, div, prelude::FluentBuilder as _, px,
};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::runtime;
use crate::state::conversations::refresh_conversations;
use crate::state::messages::load_conversation_messages;
use crate::state::profiles::fetch_profiles_if_missing;
use crate::state::workspaces::{
    D1BadgeTone, format_channel_auth_outage_banner, format_d1_verification_summary,
    is_role_gated_channel, reconcile_channel_drift, refresh_channel_archive_and_auth_state,
    refresh_channel_auth_outage, refresh_channel_notification_mode,
    refresh_channel_verification_progress, refresh_workspaces,
};
use crate::state::{AppStores, ToastKind};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{
    ChatImageCache, format_timestamp_ms, render_avatar_badge, with_alpha,
};
use crate::views::chat::sidebar::{dm_peer_did, resolve_conversation_title};

/// Human-readable explanation for MLS quarantine `reason_tag` codes.
pub fn quarantine_reason_copy(reason_tag: &str) -> &'static str {
    match reason_tag {
        "fork_detected" => {
            "This group diverged into incompatible encryption epochs and was paused for safety."
        }
        "peer_bad_commit" => "A participant repeatedly sent commits that could not be verified.",
        "multi_peer_bad_commits" => {
            "Multiple participants sent commits that could not be verified."
        }
        "repeated_framing_failures" => {
            "Recent encrypted frames could not be decoded. A client may be out of sync."
        }
        "needs_rejoin" => {
            "Your device's encryption epoch drifted behind the group and needs recovery."
        }
        _ => "A participant's device sent messages that could not be verified.",
    }
}

fn normalize_did(did: &str) -> String {
    let bare = did.split('#').next().unwrap_or(did).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

/// Quarantine notice banner surfacing `fork_detected:{cid}` / `needs_rejoin`
/// state with role-aware recovery controls.
pub struct QuarantineBanner {
    conversation_id: String,
    caller_is_admin: bool,
    details_expanded: bool,
    confirm_dialog_open: bool,
    resetting: bool,
    reindexing: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl QuarantineBanner {
    pub fn new(conversation_id: impl Into<String>, cx: &mut Context<Self>) -> Self {
        let stores = AppStores::global(cx).clone();
        let q_sub = cx.observe(&stores.quarantine, |_, _, cx| cx.notify());
        let p_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());

        Self {
            conversation_id: conversation_id.into(),
            caller_is_admin: false,
            details_expanded: false,
            confirm_dialog_open: false,
            resetting: false,
            reindexing: false,
            error: None,
            _subscriptions: vec![q_sub, p_sub],
        }
    }

    pub fn set_conversation(
        &mut self,
        conversation_id: String,
        caller_is_admin: bool,
        cx: &mut Context<Self>,
    ) {
        if self.conversation_id != conversation_id {
            self.conversation_id = conversation_id;
            self.details_expanded = false;
            self.confirm_dialog_open = false;
            self.error = None;
        }
        self.caller_is_admin = caller_is_admin;
        cx.notify();
    }

    pub fn set_caller_is_admin(&mut self, is_admin: bool, cx: &mut Context<Self>) {
        if self.caller_is_admin != is_admin {
            self.caller_is_admin = is_admin;
            if !is_admin {
                self.confirm_dialog_open = false;
            }
            cx.notify();
        }
    }

    pub fn caller_is_admin(&self) -> bool {
        self.caller_is_admin
    }

    pub fn is_details_expanded(&self) -> bool {
        self.details_expanded
    }

    pub fn is_confirm_open(&self) -> bool {
        self.confirm_dialog_open
    }

    pub fn is_resetting(&self) -> bool {
        self.resetting
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.details_expanded = !self.details_expanded;
        cx.notify();
    }

    pub fn open_confirm_reset(&mut self, cx: &mut Context<Self>) {
        if !self.caller_is_admin || self.resetting {
            return;
        }
        self.error = None;
        self.confirm_dialog_open = true;
        cx.notify();
    }

    pub fn cancel_confirm_reset(&mut self, cx: &mut Context<Self>) {
        if self.resetting {
            return;
        }
        self.confirm_dialog_open = false;
        self.error = None;
        cx.notify();
    }

    pub fn confirm_reset(&mut self, cx: &mut Context<Self>) {
        if !self.caller_is_admin || self.resetting || self.conversation_id.is_empty() {
            return;
        }
        self.resetting = true;
        self.error = None;
        cx.notify();

        let stores = AppStores::global(cx).clone();
        let engine = stores.engine.clone();
        let cid = self.conversation_id.clone();
        let task = runtime::spawn(cx, async move { engine.confirm_manual_reset(cid).await });

        let cid_after = self.conversation_id.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.resetting = false;
                match outcome {
                    Ok(Ok(())) => {
                        view.confirm_dialog_open = false;
                        view.error = None;
                        let stores = AppStores::global(cx).clone();
                        stores.quarantine.update(cx, |q, cx| {
                            q.clear_quarantine(&cid_after, cx);
                        });
                        stores.ui.update(cx, |ui, cx| {
                            ui.push_toast(
                                "Conversation encryption reset requested.",
                                ToastKind::Success,
                                cx,
                            );
                        });
                        refresh_conversations(cx);
                        load_conversation_messages(cid_after, cx);
                    }
                    Ok(Err(err)) => {
                        view.error = Some(err);
                    }
                    Err(join_err) => {
                        view.error = Some(format!("Reset task cancelled: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sync_and_reindex(&mut self, cx: &mut Context<Self>) {
        if self.reindexing || self.conversation_id.is_empty() {
            return;
        }
        let stores = AppStores::global(cx).clone();
        let Some(did) = stores.auth.read(cx).current_did().map(ToOwned::to_owned) else {
            return;
        };
        self.reindexing = true;
        self.error = None;
        cx.notify();

        let engine = stores.engine.clone();
        let cid = self.conversation_id.clone();
        let task = runtime::spawn(cx, async move {
            engine.labyrinth_verify_and_reindex_history(did, cid).await
        });

        let cid_after = self.conversation_id.clone();
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.reindexing = false;
                match outcome {
                    Ok(Ok(count)) => {
                        view.error = None;
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Verified local history ({count} messages indexed)."),
                                ToastKind::Info,
                                cx,
                            );
                        });
                        refresh_conversations(cx);
                        load_conversation_messages(cid_after, cx);
                    }
                    Ok(Err(err)) => {
                        view.error = Some(err);
                    }
                    Err(join_err) => {
                        view.error = Some(format!("History sync cancelled: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for QuarantineBanner {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stores = AppStores::global(cx);
        let Some(q_state) = stores
            .quarantine
            .read(cx)
            .get(&self.conversation_id)
            .cloned()
        else {
            return div().into_any_element();
        };

        if !q_state.suspected_dids.is_empty() && stores.auth.read(cx).is_authenticated() {
            fetch_profiles_if_missing(q_state.suspected_dids.clone(), cx);
        }

        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let warn_bg = with_alpha(
            c.warning,
            if theme.resolved_scheme.is_dark() {
                0.12
            } else {
                0.09
            },
        );
        let warn_badge_bg = with_alpha(
            c.warning,
            if theme.resolved_scheme.is_dark() {
                0.22
            } else {
                0.16
            },
        );
        let paused_since = format_timestamp_ms(q_state.since_ms);
        let reason_copy = quarantine_reason_copy(&q_state.reason_tag);

        let action_control: gpui::AnyElement = if self.caller_is_admin {
            div()
                .id("quarantine-open-reset")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .min_h(px(36.0))
                .px(px(14.0))
                .rounded_full()
                .bg(c.warning)
                .text_color(c.bg_app)
                .text_size(theme.font_size_caption())
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.open_confirm_reset(cx);
                }))
                .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.bg_app))
                .child(if self.resetting {
                    "Resetting…"
                } else {
                    "Reset conversation"
                })
                .into_any_element()
        } else {
            div()
                .id("quarantine-sync-reindex")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .min_h(px(36.0))
                .px(px(14.0))
                .rounded_full()
                .bg(theme.floating_pill_bg())
                .border_1()
                .border_color(hairline)
                .text_color(c.text_primary)
                .text_size(theme.font_size_caption())
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.sync_and_reindex(cx);
                }))
                .child(catmos_icon(CatmosIcon::RefreshCw, 13.0, c.text_primary))
                .child(if self.reindexing {
                    "Syncing…"
                } else {
                    "Sync & reindex"
                })
                .into_any_element()
        };

        let mut banner = div()
            .id("quarantine-banner")
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .w_full()
            .px(theme.space_4())
            .py(px(10.0))
            .bg(warn_bg)
            .border_b_1()
            .border_color(hairline)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(theme.space_3())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .w(px(32.0))
                                    .h(px(32.0))
                                    .rounded_full()
                                    .bg(warn_badge_bg)
                                    .child(catmos_icon(CatmosIcon::ShieldAlert, 16.0, c.warning)),
                            )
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
                                            .gap(theme.space_2())
                                            .child(
                                                div()
                                                    .text_size(theme.font_size_body())
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child("Conversation paused"),
                                            )
                                            .child(
                                                div()
                                                    .id("quarantine-toggle-details")
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(3.0))
                                                    .px(px(8.0))
                                                    .py(px(2.0))
                                                    .rounded_full()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(c.accent_text)
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(hover_bg))
                                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                                        this.toggle_details(cx);
                                                    }))
                                                    .child(catmos_icon(
                                                        CatmosIcon::Info,
                                                        12.0,
                                                        c.accent_text,
                                                    ))
                                                    .child(if self.details_expanded {
                                                        "Hide details"
                                                    } else {
                                                        "Details"
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(c.text_secondary)
                                            .child(if self.caller_is_admin {
                                                reason_copy
                                            } else {
                                                "Ask a group admin to reset encryption, or re-sync your local history."
                                            }),
                                    ),
                            ),
                    )
                    .child(action_control),
            );

        if self.details_expanded {
            let profiles = AppStores::global(cx).profiles.read(cx);
            let suspected_text = if q_state.suspected_dids.is_empty() {
                "None identified (likely epoch drift or framing failure).".to_string()
            } else {
                q_state
                    .suspected_dids
                    .iter()
                    .map(|did| format!("{} ({did})", profiles.display_label(did)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };

            banner = banner.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_1())
                    .p(theme.space_3())
                    .rounded_xl()
                    .bg(theme.frosted_card_bg())
                    .border_1()
                    .border_color(hairline)
                    .text_size(theme.font_size_caption())
                    .child(
                        div()
                            .text_color(c.text_primary)
                            .child(format!("Reason: {} — {reason_copy}", q_state.reason_tag)),
                    )
                    .when(!paused_since.is_empty(), |el| {
                        el.child(
                            div()
                                .text_color(c.text_secondary)
                                .child(format!("Paused since: {paused_since}")),
                        )
                    })
                    .child(
                        div()
                            .text_color(c.text_secondary)
                            .child(format!("Suspected devices: {suspected_text}")),
                    ),
            );
        }

        if let Some(err) = self.error.clone() {
            banner = banner.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_2())
                    .px(theme.space_3())
                    .py(theme.space_2())
                    .rounded_xl()
                    .bg(c.danger_bg)
                    .text_size(theme.font_size_caption())
                    .text_color(c.danger)
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.danger))
                    .child(div().flex_1().child(err)),
            );
        }

        if self.confirm_dialog_open && self.caller_is_admin {
            banner = banner.child(
                div()
                    .id("quarantine-confirm-panel")
                    .flex()
                    .flex_col()
                    .gap(theme.space_3())
                    .p(theme.space_4())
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
                            .child(catmos_icon(CatmosIcon::AlertTriangle, 16.0, c.warning))
                            .child(
                                div()
                                    .text_size(theme.font_size_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Reset this conversation?"),
                            ),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Resetting starts a fresh encrypted epoch for all active members so messaging can resume. Previous messages stay in your local history."),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .id("quarantine-confirm-cancel")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .px(theme.space_4())
                                    .rounded_full()
                                    .bg(theme.floating_pill_bg())
                                    .border_1()
                                    .border_color(hairline)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.cancel_confirm_reset(cx);
                                    }))
                                    .child("Cancel"),
                            )
                            .child(
                                div()
                                    .id("quarantine-confirm-submit")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .min_h(min_h)
                                    .px(theme.space_4())
                                    .rounded_full()
                                    .bg(c.accent)
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.on_accent)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.confirm_reset(cx);
                                    }))
                                    .child(if self.resetting {
                                        "Resetting…"
                                    } else {
                                        "Confirm reset"
                                    }),
                            ),
                    ),
            );
        }

        banner.into_any_element()
    }
}

/// Says in plain words how a channel differs from the group it belongs to.
pub(crate) fn roster_drift_summary(
    members_to_remove: usize,
    role_updates: usize,
    replace_link: bool,
) -> String {
    let mut parts = Vec::new();
    match members_to_remove {
        0 => {}
        1 => parts.push("1 person here has left the group".to_string()),
        n => parts.push(format!("{n} people here have left the group")),
    }
    match role_updates {
        0 => {}
        1 => parts.push("1 role is out of date".to_string()),
        n => parts.push(format!("{n} roles are out of date")),
    }
    if replace_link {
        parts.push("the invite link needs replacing".to_string());
    }
    parts.join(" · ")
}

/// Top header bar for the active conversation plus embedded [`QuarantineBanner`].
pub struct ChatHeaderView {
    media_cache: ChatImageCache,
    quarantine_banner: Entity<QuarantineBanner>,
    loaded_role_for: Option<String>,
    caller_is_admin: bool,
    caller_is_moderator: bool,
    _role_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ChatHeaderView {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let media_cache = ChatImageCache::global_or_init(cx);
        let stores = AppStores::global(cx).clone();
        let initial_convo = stores
            .conversations
            .read(cx)
            .selected_id
            .clone()
            .unwrap_or_default();
        let quarantine_banner = cx.new(|cx| QuarantineBanner::new(initial_convo, cx));

        let convos_sub = cx.observe(&stores.conversations, |this, _, cx| {
            this.sync_selected_conversation(cx);
            cx.notify();
        });
        let profiles_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());
        let quarantine_sub = cx.observe(&stores.quarantine, |_, _, cx| cx.notify());
        let workspaces_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());
        let ui_sub = cx.observe(&stores.ui, |_, _, cx| cx.notify());
        let auth_sub = cx.observe(&stores.auth, |this, _, cx| {
            this.loaded_role_for = None;
            this.sync_selected_conversation(cx);
            cx.notify();
        });

        let mut view = Self {
            media_cache,
            quarantine_banner,
            loaded_role_for: None,
            caller_is_admin: false,
            caller_is_moderator: false,
            _role_task: None,
            _subscriptions: vec![
                convos_sub,
                profiles_sub,
                quarantine_sub,
                workspaces_sub,
                ui_sub,
                auth_sub,
            ],
        };
        view.sync_selected_conversation(cx);
        view
    }

    pub fn quarantine_banner(&self) -> &Entity<QuarantineBanner> {
        &self.quarantine_banner
    }

    pub fn set_caller_is_admin_for_test(&mut self, is_admin: bool, cx: &mut Context<Self>) {
        self.caller_is_admin = is_admin;
        self.quarantine_banner.update(cx, |banner, cx| {
            banner.set_caller_is_admin(is_admin, cx);
        });
        cx.notify();
    }

    pub fn set_caller_is_moderator_for_test(&mut self, is_mod: bool, cx: &mut Context<Self>) {
        self.caller_is_moderator = is_mod;
        cx.notify();
    }

    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.toggle_inspector(cx));
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        let ui = AppStores::global(cx).ui.clone();
        ui.update(cx, |u, cx| u.toggle_sidebar(cx));
    }

    fn sync_selected_conversation(&mut self, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        let selected = stores.conversations.read(cx).selected().cloned();
        let Some(convo) = selected else {
            self.loaded_role_for = None;
            self.caller_is_admin = false;
            self.caller_is_moderator = false;
            self._role_task = None;
            self.quarantine_banner.update(cx, |banner, cx| {
                banner.set_conversation(String::new(), false, cx);
            });
            return;
        };

        if self.loaded_role_for.as_deref() == Some(convo.id.as_str()) {
            return;
        }
        self.loaded_role_for = Some(convo.id.clone());

        // 1:1 DMs allow manual reset; group conversations fail closed until roster verifies admin.
        let ws_role = stores
            .workspaces
            .read(cx)
            .workspace_for_conversation(&convo.id)
            .map(|(ws, _)| ws.viewer_mls_role);
        let default_admin = !convo.is_group || ws_role == Some(MemberRole::Admin);
        let default_mod = ws_role == Some(MemberRole::Moderator);
        self.caller_is_admin = default_admin;
        self.caller_is_moderator = default_mod;
        self.quarantine_banner.update(cx, |banner, cx| {
            banner.set_conversation(convo.id.clone(), default_admin, cx);
        });

        if !convo.is_group || crate::demo::DemoMode::is_active(cx) {
            self._role_task = None;
            return;
        }

        if convo.conversation_kind.as_deref() == Some("channel")
            || convo.workspace_binding.is_some()
            || stores
                .workspaces
                .read(cx)
                .workspace_for_conversation(&convo.id)
                .is_some()
        {
            refresh_channel_verification_progress(convo.id.clone(), true, cx);
            refresh_channel_notification_mode(convo.id.clone(), cx);
            refresh_channel_archive_and_auth_state(convo.id.clone(), cx);
        }

        let Some(own_did) = stores.auth.read(cx).current_did().map(normalize_did) else {
            return;
        };
        let engine = stores.engine.clone();
        let convo_id = convo.id.clone();
        let task = runtime::spawn(cx, async move { engine.get_group_members(convo_id).await });
        self._role_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(Ok(members)) = task.await {
                let is_admin = members.iter().any(|m| {
                    normalize_did(&m.did) == own_did && m.role.eq_ignore_ascii_case("admin")
                });
                let is_mod = members.iter().any(|m| {
                    normalize_did(&m.did) == own_did && m.role.eq_ignore_ascii_case("moderator")
                });
                let _ = this.update(cx, |view, cx| {
                    view.caller_is_admin = is_admin;
                    view.caller_is_moderator = is_mod;
                    view.quarantine_banner.update(cx, |banner, cx| {
                        banner.set_caller_is_admin(is_admin, cx);
                    });
                    cx.notify();
                });
            }
        }));
    }
}

impl Render for ChatHeaderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let active_glass = theme.active_row_glass();
        let stores = AppStores::global(cx);
        let selected = stores.conversations.read(cx).selected().cloned();
        let ui = stores.ui.read(cx);
        let layout = ui.chat_layout(window.viewport_size().width.into(), selected.is_some());
        let sidebar_open = layout.sidebar > 0.0;
        let inspector_open = layout.inspector > 0.0;
        let compact_header = layout.conversation < 500.0;
        let left_padding = if !sidebar_open && cfg!(target_os = "macos") {
            px(84.0)
        } else {
            theme.space_4()
        };

        let Some(convo) = selected else {
            return div()
                .id("chat-header-empty")
                .flex()
                .flex_row()
                .items_center()
                .gap(theme.space_2())
                .w_full()
                .h(theme.chat_bar_height())
                .flex_shrink_0()
                .pl(left_padding)
                .pr(theme.space_4())
                .bg(theme.glass_header_bg())
                .border_b_1()
                .border_color(hairline)
                .when(!sidebar_open, |el| {
                    el.child(
                        div()
                            .id("chat-header-sidebar-toggle")
                            .group("chat-header-sidebar-toggle-empty-grp")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(min_h)
                            .h(min_h)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.toggle_sidebar(cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded_full()
                                    .group_hover("chat-header-sidebar-toggle-empty-grp", move |s| {
                                        s.bg(hover_bg)
                                    })
                                    .child(catmos_icon(
                                        CatmosIcon::PanelLeft,
                                        17.0,
                                        c.text_secondary,
                                    )),
                            ),
                    )
                })
                .child(
                    div()
                        .id("chat-header-empty-drag")
                        .window_control_area(WindowControlArea::Drag)
                        .flex_1()
                        .flex()
                        .items_center()
                        .h_full()
                        .text_size(theme.font_size_body())
                        .text_color(c.text_secondary)
                        .child("Select a conversation to begin"),
                )
                .into_any_element();
        };

        let own_did = stores.auth.read(cx).current_did();
        let ws_channel_ctx = {
            let ws_store = stores.workspaces.read(cx);
            let matched = ws_store
                .workspace_for_conversation(&convo.id)
                .map(|(ws, ch)| (ws.clone(), ch.clone()));
            let binding_status = ws_store.effective_binding_status(&convo.id);
            let drift_report = ws_store.drift_report_for(&convo.id).cloned();
            let reconciling =
                ws_store.reconciling_conversation_id.as_deref() == Some(convo.id.as_str());
            let d1_progress = ws_store.verification_progress_for(&convo.id).cloned();
            let d1_quarantined = ws_store.d1_quarantined_count_for(&convo.id);
            let auth_outage = ws_store.auth_outage_for(&convo.id).cloned();
            (
                matched,
                binding_status,
                drift_report,
                reconciling,
                d1_progress,
                d1_quarantined,
                auth_outage,
            )
        };
        let (
            ws_channel_pair,
            binding_status,
            drift_report,
            is_reconciling,
            d1_progress,
            d1_quarantined,
            auth_outage,
        ) = ws_channel_ctx;
        let post_policy = ws_channel_pair
            .as_ref()
            .map(|(_, ch)| ch.post_policy)
            .or(convo.post_policy);
        let channel_archived = ws_channel_pair.as_ref().is_some_and(|(_, ch)| ch.archived);
        let is_channel = ws_channel_pair.is_some()
            || convo.conversation_kind.as_deref() == Some("channel")
            || convo.workspace_binding.is_some();

        let title = if let Some((_, ref ch)) = ws_channel_pair {
            format!("#{}", ch.name)
        } else {
            resolve_conversation_title(&convo, cx)
        };
        let peer = dm_peer_did(&convo, own_did);
        let peer_profile = peer.and_then(|did| stores.profiles.read(cx).get(did).cloned());
        let has_quarantine = stores.quarantine.read(cx).get(&convo.id).is_some();
        let avatar_img = self.media_cache.avatar_for(
            peer_profile
                .as_ref()
                .and_then(|p| p.avatar.as_deref())
                .or(convo.avatar_data_url.as_deref()),
            window,
            cx,
        );

        let subtitle = if let Some((ref ws, ref ch)) = ws_channel_pair {
            match ch.topic.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                Some(topic) => format!("{} · {topic}", ws.display_name),
                None => format!("{} · {} members", ws.display_name, convo.members.len()),
            }
        } else if convo.is_group {
            let count = convo.members.len();
            if count == 1 {
                "1 member".to_string()
            } else {
                format!("{count} members")
            }
        } else if let Some(handle) = peer_profile
            .as_ref()
            .map(|p| p.handle.trim())
            .filter(|h| !h.is_empty())
        {
            format!("@{}", handle.trim_start_matches('@'))
        } else {
            "Direct message".to_string()
        };

        let shield_bg = with_alpha(
            c.encryption_shield,
            if theme.resolved_scheme.is_dark() {
                0.15
            } else {
                0.10
            },
        );
        let seed = peer.unwrap_or(&convo.id);

        // Non-blocking workspace status banners (HostUnreachable / ChannelUnlinked / Unverified / Drift).
        let status_banner: Option<gpui::AnyElement> = match binding_status {
            Some(WorkspaceBindingStatus::HostUnreachable { reason }) => Some(
                div()
                    .id("workspace-banner-host-unreachable")
                    .debug_selector(|| "workspace-banner-host-unreachable".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .w_full()
                    .px(theme.space_4())
                    .py(px(7.0))
                    .bg(with_alpha(c.warning, 0.14))
                    .border_b_1()
                    .border_color(with_alpha(c.warning, 0.35))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(catmos_icon(CatmosIcon::WifiOff, 14.0, c.warning))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_primary)
                                    .child("Workspace host unreachable"),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .truncate()
                                    .child(reason),
                            ),
                    )
                    .child(
                        div()
                            .id("workspace-banner-retry-host")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .on_click(|_ev, _w, cx| refresh_workspaces(cx))
                            .child("Retry"),
                    )
                    .into_any_element(),
            ),
            Some(WorkspaceBindingStatus::ChannelUnlinked) => Some(
                div()
                    .id("workspace-banner-channel-unlinked")
                    .debug_selector(|| "workspace-banner-channel-unlinked".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .px(theme.space_4())
                    .py(px(7.0))
                    .bg(with_alpha(c.warning, 0.14))
                    .border_b_1()
                    .border_color(with_alpha(c.warning, 0.35))
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 14.0, c.warning))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .child("Channel unlinked"),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .child("Removed from the workspace directory; existing encrypted chat stays readable."),
                    )
                    .into_any_element(),
            ),
            Some(WorkspaceBindingStatus::UnverifiedWorkspaceBinding { reason }) => Some(
                div()
                    .id("workspace-banner-unverified-binding")
                    .debug_selector(|| "workspace-banner-unverified-binding".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .w_full()
                    .px(theme.space_4())
                    .py(px(7.0))
                    .bg(c.danger_bg)
                    .border_b_1()
                    .border_color(with_alpha(c.danger, 0.35))
                    .child(catmos_icon(CatmosIcon::ShieldAlert, 14.0, c.danger))
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.danger)
                            .child("Unverified workspace binding"),
                    )
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.text_secondary)
                            .truncate()
                            .child(reason),
                    )
                    .into_any_element(),
            ),
            _ => None,
        };

        // Non-blocking Policy B stale-allow outage banner (`Task W4-2`, Review Focus #4).
        // Never activates on 429 Retry-After (`active == false`); messages keep sending during grace.
        let now_ms = chrono::Utc::now().timestamp_millis();
        let outage_banner: Option<gpui::AnyElement> = auth_outage
            .as_ref()
            .and_then(|outage| format_channel_auth_outage_banner(outage, now_ms))
            .map(|(headline, detail)| {
                let cid_retry = convo.id.clone();
                div()
                    .id("workspace-banner-auth-outage")
                    .debug_selector(|| "workspace-banner-auth-outage".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .w_full()
                    .px(theme.space_4())
                    .py(px(7.0))
                    .bg(with_alpha(c.warning, 0.14))
                    .border_b_1()
                    .border_color(with_alpha(c.warning, 0.38))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(catmos_icon(CatmosIcon::WifiOff, 14.0, c.warning))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.text_primary)
                                            .child(headline),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(c.text_secondary)
                                            .truncate()
                                            .child(detail),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("workspace-banner-auth-outage-retry")
                            .flex_shrink_0()
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(theme.radius_sm())
                            .bg(theme.floating_pill_bg())
                            .border_1()
                            .border_color(hairline)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .on_click(move |_ev, _w, cx| {
                                refresh_channel_auth_outage(cid_retry.clone(), cx);
                                refresh_workspaces(cx);
                            })
                            .child("Check host"),
                    )
                    .into_any_element()
            });

        let caller_can_reconcile = match ws_channel_pair.as_ref() {
            Some((ws, _)) => matches!(
                ws.viewer_mls_role,
                MemberRole::Admin | MemberRole::Moderator
            ),
            None => self.caller_is_admin || self.caller_is_moderator,
        };
        let drift_banner: Option<gpui::AnyElement> = if caller_can_reconcile
            && let Some(report) = drift_report
            && (!report.members_to_remove.is_empty()
                || !report.role_updates.is_empty()
                || report.invite_link_rotation_needed)
        {
            let summary = roster_drift_summary(
                report.members_to_remove.len(),
                report.role_updates.len(),
                report.invite_link_rotation_needed,
            );
            let replaces_link = report.invite_link_rotation_needed;
            let ws_info = ws_channel_pair.as_ref().map(|(ws, ch)| {
                (
                    ws.group_did.clone(),
                    ws.host_origin.clone(),
                    ws.host_did.clone(),
                    ch.space_uri.clone(),
                    ch.rkey.clone(),
                    ch.conversation_id.clone(),
                )
            });
            Some(
                div()
                    .id("workspace-banner-roster-drift")
                    .debug_selector(|| "workspace-banner-roster-drift".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(theme.space_3())
                    .w_full()
                    .px(theme.space_4())
                    .py(px(7.0))
                    .bg(with_alpha(c.accent, 0.12))
                    .border_b_1()
                    .border_color(with_alpha(c.accent, 0.35))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .child(catmos_icon(CatmosIcon::ShieldAlert, 14.0, c.accent_text))
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text_primary)
                                    .truncate()
                                    .child(summary),
                            ),
                    )
                    .when_some(ws_info, |el, (gd, ho, hd, su, rk, cid)| {
                        el.child(
                            div()
                                .id("workspace-banner-reconcile-btn")
                                .debug_selector(|| "workspace-banner-reconcile-btn".into())
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(theme.radius_sm())
                                .bg(c.accent)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.on_accent)
                                .cursor_pointer()
                                .hover(move |s| s.bg(c.accent_hover))
                                .on_click(move |_ev, _w, cx| {
                                    reconcile_channel_drift(
                                        gd.clone(),
                                        ho.clone(),
                                        hd.clone(),
                                        su.clone(),
                                        rk.clone(),
                                        cid.clone(),
                                        cx,
                                    );
                                })
                                .child(if is_reconciling {
                                    "Updating…"
                                } else if replaces_link {
                                    "Update and replace link"
                                } else {
                                    "Update channel"
                                }),
                        )
                    })
                    .into_any_element(),
            )
        } else {
            None
        };

        let post_policy_badge: Option<(&'static str, CatmosIcon)> = match post_policy {
            Some(ChannelPostPolicy::AdminsOnly) => Some(("Admins only", CatmosIcon::Megaphone)),
            Some(ChannelPostPolicy::ModeratorsAndAdmins) => {
                Some(("Mods & admins", CatmosIcon::Megaphone))
            }
            _ => None,
        };

        let channel_leading_icon = ws_channel_pair.as_ref().map(|(_, ch)| {
            if ch.archived {
                CatmosIcon::Archive
            } else if is_role_gated_channel(ch) {
                CatmosIcon::Lock
            } else if ch.post_policy != ChannelPostPolicy::AllMembers {
                CatmosIcon::Megaphone
            } else {
                CatmosIcon::Hash
            }
        });

        div()
            .id(SharedString::from(format!("chat-header-{}", convo.id)))
            .flex()
            .flex_col()
            .w_full()
            .flex_shrink_0()
            .font_family(theme.primary_font_family())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(if compact_header {
                        px(4.0)
                    } else {
                        theme.space_3()
                    })
                    .w_full()
                    .h(theme.chat_bar_height())
                    .pl(left_padding)
                    .pr(if compact_header {
                        px(6.0)
                    } else {
                        theme.space_3()
                    })
                    .bg(theme.glass_header_bg())
                    .border_b_1()
                    .border_color(hairline)
                    .when(!sidebar_open, |el| {
                        el.child(
                            div()
                                .id("chat-header-sidebar-toggle")
                                .group("chat-header-sidebar-toggle-grp")
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .w(min_h)
                                .h(min_h)
                                .cursor_pointer()
                                .on_click(cx.listener(|_, _ev, window, cx| {
                                    let ui = AppStores::global(cx).ui.clone();
                                    ui.update(cx, |u, cx| {
                                        u.toggle_chat_sidebar(
                                            window.viewport_size().width.into(),
                                            cx,
                                        )
                                    });
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .rounded_full()
                                        .group_hover("chat-header-sidebar-toggle-grp", move |s| {
                                            s.bg(hover_bg)
                                        })
                                        .child(catmos_icon(
                                            CatmosIcon::PanelLeft,
                                            17.0,
                                            c.text_secondary,
                                        )),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(if compact_header { px(6.0) } else { px(10.0) })
                            .min_w_0()
                            .when(!compact_header || sidebar_open, |el| {
                                if let Some(ch_icon) = channel_leading_icon {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(if compact_header { px(30.0) } else { px(36.0) })
                                            .h(if compact_header { px(30.0) } else { px(36.0) })
                                            .rounded(theme.radius_md())
                                            .flex_shrink_0()
                                            .bg(c.accent_soft)
                                            .child(catmos_icon(ch_icon, 17.0, c.accent_text)),
                                    )
                                } else {
                                    el.child(render_avatar_badge(
                                        avatar_img,
                                        &title,
                                        seed,
                                        if compact_header { 30.0 } else { 36.0 },
                                        &theme,
                                    ))
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(16.0))
                                                    .line_height(px(20.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(c.text_primary)
                                                    .child(title),
                                            )
                                            .when_some(
                                                post_policy_badge,
                                                |el, (badge_lbl, icon)| {
                                                    el.child(
                                                        div()
                                                            .id("chat-header-post-policy-badge")
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap(px(4.0))
                                                            .px(px(7.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .bg(with_alpha(c.warning, 0.16))
                                                            .text_size(px(10.5))
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(c.warning)
                                                            .child(catmos_icon(
                                                                icon, 11.0, c.warning,
                                                            ))
                                                            .child(badge_lbl),
                                                    )
                                                },
                                            )
                                            .when(channel_archived && is_channel, |el| {
                                                el.child(
                                                    div()
                                                        .id("chat-header-archived-badge")
                                                        .debug_selector(|| {
                                                            "chat-header-archived-badge".into()
                                                        })
                                                        .flex_shrink_0()
                                                        .px(px(7.0))
                                                        .py(px(2.0))
                                                        .rounded_full()
                                                        .bg(theme.hover_surface())
                                                        .text_size(px(10.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(c.text_secondary)
                                                        .child("Archived"),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(12.0))
                                            .line_height(px(16.0))
                                            .text_color(c.text_secondary)
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    // Window drag spacer in the open header region
                    .child(
                        div()
                            .id("chat-header-drag-spacer")
                            .window_control_area(WindowControlArea::Drag)
                            .flex_1()
                            .min_w(if compact_header { px(4.0) } else { px(16.0) })
                            .h_full(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(if compact_header {
                                px(0.)
                            } else {
                                theme.space_2()
                            })
                            .flex_shrink_0()
                            .when(!crate::demo::DemoMode::is_active(cx), |el| {
                                if is_channel && let Some(ref progress) = d1_progress {
                                    let (tone, short_label, detail_tip) =
                                        format_d1_verification_summary(progress, d1_quarantined);
                                    let (badge_icon, badge_fg, badge_bg) = match tone {
                                        D1BadgeTone::Verified => (
                                            CatmosIcon::ShieldCheck,
                                            c.encryption_shield,
                                            shield_bg,
                                        ),
                                        D1BadgeTone::Pending => (
                                            CatmosIcon::RefreshCw,
                                            c.accent_text,
                                            with_alpha(c.accent, 0.14),
                                        ),
                                        D1BadgeTone::Warning => (
                                            CatmosIcon::ShieldAlert,
                                            c.warning,
                                            with_alpha(c.warning, 0.16),
                                        ),
                                    };
                                    el.child(
                                        div()
                                            .id("chat-header-d1-verification-badge")
                                            .debug_selector(|| {
                                                "chat-header-d1-verification-badge".into()
                                            })
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .px(if compact_header { px(6.) } else { px(10.) })
                                            .py(px(4.0))
                                            .rounded_full()
                                            .bg(badge_bg)
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(badge_fg)
                                            .cursor_pointer()
                                            .tooltip(move |window, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    detail_tip.clone(),
                                                )
                                                .build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.toggle_inspector(cx);
                                            }))
                                            .child(catmos_icon(badge_icon, 13.0, badge_fg))
                                            .when(!compact_header, |el| el.child(short_label)),
                                    )
                                } else {
                                    el.child(
                                        div()
                                            .id("chat-header-e2ee-badge")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(5.0))
                                            .px(if compact_header { px(6.) } else { px(10.) })
                                            .py(px(4.0))
                                            .rounded_full()
                                            .bg(shield_bg)
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c.encryption_shield)
                                            .child(catmos_icon(
                                                CatmosIcon::ShieldCheck,
                                                13.0,
                                                c.encryption_shield,
                                            ))
                                            .when(!compact_header, |el| el.child("Encrypted")),
                                    )
                                }
                            })
                            .child(
                                div()
                                    .id("chat-find")
                                    .role(gpui::Role::Button)
                                    .aria_label("Find in loaded messages")
                                    .aria_keyshortcuts(if cfg!(target_os = "macos") {
                                        "Meta+Alt+F"
                                    } else {
                                        "Control+Alt+F"
                                    })
                                    .debug_selector(|| "chat-find".into())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(min_h)
                                    .h(min_h)
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            "Find in loaded messages",
                                        )
                                        .action(&crate::platform::FindInChat, None)
                                        .build(window, cx)
                                    })
                                    .on_click(|_, _, cx| {
                                        cx.dispatch_action(&crate::platform::FindInChat)
                                    })
                                    .child(catmos_icon(CatmosIcon::Search, 17.0, c.text_secondary)),
                            )
                            .child(
                                div()
                                    .id("chat-header-inspector-toggle")
                                    .group("chat-header-inspector-toggle-grp")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(min_h)
                                    .h(min_h)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _ev, _w, cx| {
                                        this.toggle_inspector(cx);
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(34.0))
                                            .h(px(34.0))
                                            .rounded_full()
                                            .when(inspector_open, |el| el.bg(active_glass))
                                            .when(!inspector_open, |el| {
                                                el.group_hover(
                                                    "chat-header-inspector-toggle-grp",
                                                    move |s| s.bg(hover_bg),
                                                )
                                            })
                                            .child(catmos_icon(
                                                CatmosIcon::PanelRight,
                                                17.0,
                                                if inspector_open {
                                                    c.accent_text
                                                } else {
                                                    c.text_secondary
                                                },
                                            )),
                                    ),
                            ),
                    ),
            )
            .when_some(status_banner, |el, banner| el.child(banner))
            .when_some(outage_banner, |el, banner| el.child(banner))
            .when_some(drift_banner, |el, banner| el.child(banner))
            .when(has_quarantine, |el| {
                el.child(self.quarantine_banner.clone())
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_drift_summary_uses_plain_words() {
        assert_eq!(
            roster_drift_summary(1, 0, true),
            "1 person here has left the group · the invite link needs replacing"
        );
        assert_eq!(
            roster_drift_summary(2, 3, false),
            "2 people here have left the group · 3 roles are out of date"
        );
    }

    use catmos_desktop_core::{
        BrowserOpener, Conversation, DesktopEngine, DesktopPreferences, QuarantineStateView,
    };
    use gpui::{TestAppContext, WindowAppearance};
    use std::sync::Arc;

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[gpui::test]
    async fn quarantine_banner_gates_reset_confirm_flow_by_admin_role(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "c-group".to_string(),
                        group_id: "g1".to_string(),
                        display_name: "Core Team".to_string(),
                        description: None,
                        members: vec![
                            "did:plc:alice0000000000000000000".to_string(),
                            "did:plc:bob000000000000000000000".to_string(),
                            "did:plc:carol0000000000000000000".to_string(),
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
                c.select(Some("c-group".to_string()), cx);
            });
            stores.quarantine.update(cx, |q, cx| {
                q.set_quarantine(
                    "c-group".to_string(),
                    QuarantineStateView {
                        reason_tag: "fork_detected".to_string(),
                        since_ms: 1_734_950_000_000,
                        suspected_dids: vec!["did:plc:bob000000000000000000000".to_string()],
                    },
                    cx,
                );
            });
            stores
        });

        let (header, visual_cx) = cx.add_window_view(ChatHeaderView::new);

        visual_cx.update(|_window, cx| {
            let banner = header.read(cx).quarantine_banner().clone();

            // Non-admin cannot open reset confirmation dialog.
            assert!(!banner.read(cx).caller_is_admin());
            banner.update(cx, |b, cx| b.open_confirm_reset(cx));
            assert!(!banner.read(cx).is_confirm_open());

            // Technical details expand/collapse cleanly.
            banner.update(cx, |b, cx| b.toggle_details(cx));
            assert!(banner.read(cx).is_details_expanded());

            // Admin can open and cancel the reset confirmation flow.
            header.update(cx, |h, cx| h.set_caller_is_admin_for_test(true, cx));
            assert!(banner.read(cx).caller_is_admin());
            banner.update(cx, |b, cx| b.open_confirm_reset(cx));
            assert!(banner.read(cx).is_confirm_open());

            banner.update(cx, |b, cx| b.cancel_confirm_reset(cx));
            assert!(!banner.read(cx).is_confirm_open());

            // Inspector & Sidebar toggles update UiState.
            assert!(!stores.ui.read(cx).inspector_open);
            header.update(cx, |h, cx| h.toggle_inspector(cx));
            assert!(stores.ui.read(cx).inspector_open);

            assert!(stores.ui.read(cx).sidebar_open);
            header.update(cx, |h, cx| h.toggle_sidebar(cx));
            assert!(!stores.ui.read(cx).sidebar_open);
        });
        visual_cx.refresh().unwrap();
    }

    #[gpui::test]
    async fn chat_header_renders_non_blocking_d1_verification_badge_states(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "ch-d1".to_string(),
                        group_id: "g-d1".to_string(),
                        display_name: "#engineering".to_string(),
                        description: None,
                        members: vec!["did:plc:alice0000000000000000000".to_string()],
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
                c.select(Some("ch-d1".to_string()), cx);
            });
            stores
        });

        let (_header, visual_cx) = cx.add_window_view(ChatHeaderView::new);

        for progress in [
            catmos_desktop_core::ChannelVerificationProgress {
                conversation_id: "ch-d1".to_string(),
                total_leaves: 12,
                verified_leaves: 4,
                pending_leaves: 8,
                failed_leaves: 0,
                fully_verified: false,
                quarantined_leaf_identities: vec![],
            },
            catmos_desktop_core::ChannelVerificationProgress {
                conversation_id: "ch-d1".to_string(),
                total_leaves: 12,
                verified_leaves: 12,
                pending_leaves: 0,
                failed_leaves: 0,
                fully_verified: true,
                quarantined_leaf_identities: vec![],
            },
            catmos_desktop_core::ChannelVerificationProgress {
                conversation_id: "ch-d1".to_string(),
                total_leaves: 12,
                verified_leaves: 10,
                pending_leaves: 1,
                failed_leaves: 1,
                fully_verified: false,
                quarantined_leaf_identities: vec!["did:plc:bad#dev1".to_string()],
            },
        ] {
            visual_cx.update(|_window, cx| {
                stores.workspaces.update(cx, |ws, cx| {
                    ws.set_channel_verification_progress("ch-d1".to_string(), progress, cx);
                });
            });
            visual_cx.refresh().unwrap();
            assert!(
                visual_cx
                    .debug_bounds("chat-header-d1-verification-badge")
                    .is_some(),
                "D-1 verification badge must render in channel header"
            );
        }
    }

    #[gpui::test]
    async fn chat_header_renders_non_blocking_policy_b_outage_banner_only_when_active(
        cx: &mut TestAppContext,
    ) {
        use catmos_desktop_core::ChannelAuthOutageState;

        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            let stores = AppStores::install(cx, engine);
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "ch-outage".to_string(),
                        group_id: "g-outage".to_string(),
                        display_name: "#ops".to_string(),
                        description: None,
                        members: vec!["did:plc:alice0000000000000000000".to_string()],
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
                c.select(Some("ch-outage".to_string()), cx);
            });
            stores
        });

        let (_header, visual_cx) = cx.add_window_view(ChatHeaderView::new);
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("workspace-banner-auth-outage")
                .is_none(),
            "outage banner must stay hidden when no outage is active"
        );

        // Policy B Review Focus #4 invariant: 429 RateLimitExceeded sets retry_after_seconds
        // with active == false and MUST NEVER display the stale-allow outage banner.
        visual_cx.update(|_window, cx| {
            stores.workspaces.update(cx, |ws, cx| {
                ws.set_channel_auth_outage(
                    "ch-outage".to_string(),
                    ChannelAuthOutageState {
                        active: false,
                        group_did: Some("did:plc:grp000000000000000000001".to_string()),
                        channel_space_uri: None,
                        stale_grace_expires_at: None,
                        retry_after_seconds: Some(45),
                        message: Some("rate limited".to_string()),
                    },
                    cx,
                );
            });
        });
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("workspace-banner-auth-outage")
                .is_none(),
            "429 Retry-After (active=false) must NOT render Policy B stale-allow banner"
        );

        // Active Policy B stale-allow grace renders the non-blocking banner.
        visual_cx.update(|_window, cx| {
            stores.workspaces.update(cx, |ws, cx| {
                ws.set_channel_auth_outage(
                    "ch-outage".to_string(),
                    ChannelAuthOutageState {
                        active: true,
                        group_did: Some("did:plc:grp000000000000000000001".to_string()),
                        channel_space_uri: Some(
                            "at:space/did:plc:grp000000000000000000001/blue.catbird.chat.channels/default"
                                .to_string(),
                        ),
                        stale_grace_expires_at: Some(
                            chrono::Utc::now().timestamp_millis() + 720_000,
                        ),
                        retry_after_seconds: None,
                        message: None,
                    },
                    cx,
                );
            });
        });
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("workspace-banner-auth-outage")
                .is_some(),
            "active Policy B stale-allow outage must render non-blocking banner in ChatHeaderView"
        );

        // Clearing outage hides the banner cleanly.
        visual_cx.update(|_window, cx| {
            stores.workspaces.update(cx, |ws, cx| {
                ws.set_channel_auth_outage(
                    "ch-outage".to_string(),
                    ChannelAuthOutageState::default(),
                    cx,
                );
            });
        });
        visual_cx.refresh().unwrap();
        assert!(
            visual_cx
                .debug_bounds("workspace-banner-auth-outage")
                .is_none(),
            "clearing outage must hide the Policy B stale-allow banner"
        );
    }
}
