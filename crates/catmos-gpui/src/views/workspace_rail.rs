//! Column 1 Workspace Rail (`WorkspaceRailView`, 60px wide):
//! - Top: DMs & Private Groups icon with aggregate unread badge (excluding workspace `#channels`)
//! - Divider
//! - Scrollable vertical list of circular chat-enabled Atmosphere Group Workspace icons with
//!   active indicator pill, unread dot, mention count badge, and offline host dot
//! - Bottom: `+` button opening the Create / Enable Channels / Join Workspace modal.

use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, WindowControlArea, div,
    prelude::FluentBuilder as _, px,
};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::state::ui::{WORKSPACE_RAIL_WIDTH, WorkspaceModalTab};
use crate::state::workspaces::{
    is_byo_workspace_host, select_channel_and_load, workspace_initials,
};
use crate::state::{ActiveModal, AppStores};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::with_alpha;

pub struct WorkspaceRailView {
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceRailView {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let stores = AppStores::global(cx).clone();
        let ws_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());
        let convos_sub = cx.observe(&stores.conversations, |_, _, cx| cx.notify());
        let prefs_sub = cx.observe(&stores.prefs, |_, _, cx| cx.notify());
        let ui_sub = cx.observe(&stores.ui, |_, _, cx| cx.notify());
        let auth_sub = cx.observe(&stores.auth, |_, _, cx| cx.notify());
        Self {
            _subscriptions: vec![ws_sub, convos_sub, prefs_sub, ui_sub, auth_sub],
        }
    }

    fn format_badge(count: u32) -> String {
        if count > 99 {
            "99+".to_string()
        } else {
            count.to_string()
        }
    }
}

impl Render for WorkspaceRailView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let rail_bg = if theme.resolved_scheme.is_dark() {
            with_alpha(c.bg_app, 0.92)
        } else {
            with_alpha(c.bg_surface, 0.92)
        };

        let stores = AppStores::global(cx).clone();
        let (
            selection,
            workspaces,
            active_group_session,
            active_group_label,
            unreachable_ids,
            dm_unread,
            ws_badges,
        ) = {
            let ws_store = stores.workspaces.read(cx);
            let convos = stores.conversations.read(cx);
            let prefs = stores.prefs.read(cx);
            let auth = stores.auth.read(cx);
            let is_muted = |cid: &str| prefs.is_muted(cid);
            let dm_unread = ws_store.dm_unread_count(&convos.items, is_muted);
            let badges: Vec<(String, u32, u32)> = ws_store
                .workspaces
                .iter()
                .map(|w| {
                    let (u, m) = ws_store.workspace_unread_and_mentions(
                        &w.group_did,
                        &convos.items,
                        is_muted,
                    );
                    (w.group_did.clone(), u, m)
                })
                .collect();
            let unreachable: std::collections::HashSet<String> =
                ws_store.unreachable_hosts.keys().cloned().collect();
            let active_group_label = ws_store.active_group_session.as_ref().map(|(g_did, _)| {
                ws_store
                    .group_without_channels(g_did)
                    .map(|g| g.display_name.clone())
                    .or_else(|| {
                        auth.user.as_ref().filter(|u| &u.did == g_did).map(|u| {
                            u.display_name
                                .clone()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| u.handle.clone())
                        })
                    })
                    .unwrap_or_else(|| "Group".to_string())
            });
            (
                ws_store.selection.clone(),
                ws_store.workspaces.clone(),
                ws_store.active_group_session.clone(),
                active_group_label,
                unreachable,
                dm_unread,
                badges,
            )
        };

        let is_dms_active = selection.is_direct_messages();

        // Top macOS drag strip so the traffic lights sit cleanly above rail items.
        let top_spacer = div()
            .id("workspace-rail-top-drag")
            .w_full()
            .h(if cfg!(target_os = "macos") {
                theme.chat_bar_height()
            } else {
                theme.space_3()
            })
            .flex_shrink_0()
            .when(cfg!(target_os = "macos"), |el| {
                el.window_control_area(WindowControlArea::Drag)
            });

        // Column 1 top button: DMs & Private Groups with aggregate unread badge.
        let dm_tile_bg = if is_dms_active {
            c.accent
        } else {
            theme.floating_pill_bg()
        };
        let dm_icon_color = if is_dms_active {
            c.on_accent
        } else {
            c.text_primary
        };

        let mut dm_btn = div()
            .id("workspace-rail-dms")
            .debug_selector(|| "workspace-rail-dms".into())
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(WORKSPACE_RAIL_WIDTH))
            .h(px(46.0))
            .flex_shrink_0()
            .cursor_pointer()
            .on_click(cx.listener(|_this, _ev, _window, cx| {
                let stores = AppStores::global(cx).clone();
                stores.workspaces.update(cx, |ws, cx| {
                    ws.select_direct_messages(cx);
                });
                // If the currently selected conversation is a workspace channel, switch to the
                // top DM / private group (or clear selection) so the transcript stays consistent.
                let switch_to = {
                    let ws = stores.workspaces.read(cx);
                    let convos = stores.conversations.read(cx);
                    let current_is_channel = convos
                        .selected()
                        .is_some_and(|convo| ws.is_channel_conversation(convo));
                    if current_is_channel {
                        Some(
                            convos
                                .items
                                .iter()
                                .find(|c| !ws.is_channel_conversation(c))
                                .map(|c| c.id.clone()),
                        )
                    } else {
                        None
                    }
                };
                if let Some(target) = switch_to {
                    stores.conversations.update(cx, |convos, cx| {
                        convos.select(target, cx);
                    });
                }
            }))
            // Left active pill or unread dot.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .w(px(3.5))
                    .rounded_r(px(3.0))
                    .bg(if is_dms_active {
                        c.accent
                    } else if dm_unread > 0 {
                        c.text_primary
                    } else {
                        with_alpha(c.text_primary, 0.0)
                    })
                    .h(if is_dms_active {
                        px(24.0)
                    } else if dm_unread > 0 {
                        px(8.0)
                    } else {
                        px(0.0)
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(40.0))
                    .h(px(40.0))
                    .rounded(if is_dms_active { px(14.0) } else { px(20.0) })
                    .bg(dm_tile_bg)
                    .border_1()
                    .border_color(if is_dms_active {
                        with_alpha(c.accent, 0.8)
                    } else {
                        hairline
                    })
                    .hover(move |s| {
                        if is_dms_active {
                            s.bg(c.accent_hover)
                        } else {
                            s.bg(hover_bg)
                        }
                    })
                    .child(catmos_icon(CatmosIcon::MessageCircle, 19.0, dm_icon_color)),
            );

        if dm_unread > 0 {
            dm_btn = dm_btn.child(
                div()
                    .id("workspace-rail-dms-unread-badge")
                    .absolute()
                    .right(px(6.0))
                    .bottom(px(1.0))
                    .min_w(px(18.0))
                    .h(px(18.0))
                    .px(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.0))
                    .bg(c.danger)
                    .border_2()
                    .border_color(rail_bg)
                    .text_size(px(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(c.on_accent)
                    .child(Self::format_badge(dm_unread)),
            );
        }

        // Divider between DMs & chat-enabled Workspaces.
        let divider = div()
            .w(px(28.0))
            .h(px(1.0))
            .my(px(6.0))
            .bg(hairline)
            .flex_shrink_0();

        // Scrollable Workspace icons list.
        let mut ws_list = div()
            .id("workspace-rail-list")
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll();

        // Spec §4.2: Acting as `@group via @member` always surfaces `@group` in the Workspace
        // Rail even before channels are initialized or while `@member` sign-in is pending.
        if let Some((ref session_group_did, _)) = active_group_session
            && !workspaces.iter().any(|w| &w.group_did == session_group_did)
        {
            let group_did = session_group_did.clone();
            let is_active = selection.group_did() == Some(group_did.as_str());
            let (avatar_bg, avatar_fg) = theme.avatar_colors(&group_did);
            let initials = workspace_initials(active_group_label.as_deref().unwrap_or("Group"));
            ws_list = ws_list.child(
                div()
                    .id("workspace-rail-active-group-session")
                    .debug_selector(|| "workspace-rail-active-group-session".into())
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(WORKSPACE_RAIL_WIDTH))
                    .h(px(46.0))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .on_click(cx.listener(move |_this, _ev, _window, cx| {
                        let stores = AppStores::global(cx).clone();
                        stores.workspaces.update(cx, |ws_store, cx| {
                            ws_store.select_workspace(group_did.clone(), cx);
                        });
                    }))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .w(px(3.5))
                            .rounded_r(px(3.0))
                            .bg(if is_active {
                                c.accent
                            } else {
                                with_alpha(c.text_primary, 0.0)
                            })
                            .h(if is_active { px(24.0) } else { px(0.0) }),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(40.0))
                            .h(px(40.0))
                            .rounded(if is_active { px(14.0) } else { px(20.0) })
                            .bg(if is_active { c.accent } else { avatar_bg })
                            .border_1()
                            .border_color(if is_active {
                                with_alpha(c.accent, 0.9)
                            } else {
                                hairline
                            })
                            .text_size(px(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(if is_active { c.on_accent } else { avatar_fg })
                            .child(initials),
                    ),
            );
        }

        for (idx, ws) in workspaces.iter().enumerate() {
            let group_did = ws.group_did.clone();
            let is_active = selection.group_did() == Some(group_did.as_str());
            let (unread, mentions) = ws_badges
                .iter()
                .find(|(did, _, _)| did == &group_did)
                .map(|(_, u, m)| (*u, *m))
                .unwrap_or((0, 0));
            let is_unreachable = unreachable_ids.contains(&group_did);
            let is_byo = is_byo_workspace_host(&ws.host_origin);
            let (avatar_bg, avatar_fg) = theme.avatar_colors(&group_did);
            let initials = workspace_initials(&ws.display_name);
            let default_channel_id = ws
                .config
                .default_channel_id
                .clone()
                .or_else(|| ws.channels.first().map(|ch| ch.conversation_id.clone()));

            let mut item = div()
                .id(SharedString::from(format!("workspace-rail-item-{idx}")))
                .debug_selector(move || format!("workspace-rail-item-{idx}"))
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w(px(WORKSPACE_RAIL_WIDTH))
                .h(px(46.0))
                .flex_shrink_0()
                .cursor_pointer()
                .on_click(cx.listener(move |_this, _ev, _window, cx| {
                    let stores = AppStores::global(cx).clone();
                    let target_channel = default_channel_id.clone().or_else(|| {
                        stores
                            .workspaces
                            .read(cx)
                            .ordered_channel_ids(&group_did)
                            .into_iter()
                            .next()
                    });
                    if let Some(cid) = target_channel {
                        select_channel_and_load(group_did.clone(), cid, cx);
                    } else {
                        stores.workspaces.update(cx, |ws_store, cx| {
                            ws_store.select_workspace(group_did.clone(), cx);
                        });
                    }
                }))
                // Active pill / unread dot on the far-left edge.
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .w(px(3.5))
                        .rounded_r(px(3.0))
                        .bg(if is_active {
                            c.accent
                        } else if unread > 0 || mentions > 0 {
                            c.text_primary
                        } else {
                            with_alpha(c.text_primary, 0.0)
                        })
                        .h(if is_active {
                            px(24.0)
                        } else if unread > 0 || mentions > 0 {
                            px(8.0)
                        } else {
                            px(0.0)
                        }),
                )
                // Circular / active-squircle workspace icon.
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(40.0))
                        .h(px(40.0))
                        .rounded(if is_active { px(14.0) } else { px(20.0) })
                        .bg(if is_active { c.accent } else { avatar_bg })
                        .border_1()
                        .border_color(if is_active {
                            with_alpha(c.accent, 0.9)
                        } else if is_byo {
                            with_alpha(c.accent_text, 0.45)
                        } else {
                            hairline
                        })
                        .text_size(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if is_active { c.on_accent } else { avatar_fg })
                        .child(initials),
                );

            if is_unreachable {
                item = item.child(
                    div()
                        .id(SharedString::from(format!("workspace-rail-offline-{idx}")))
                        .absolute()
                        .right(px(7.0))
                        .top(px(2.0))
                        .w(px(10.0))
                        .h(px(10.0))
                        .rounded_full()
                        .bg(c.warning)
                        .border_2()
                        .border_color(rail_bg),
                );
            }

            if mentions > 0 {
                item = item.child(
                    div()
                        .id(SharedString::from(format!("workspace-rail-mentions-{idx}")))
                        .absolute()
                        .right(px(6.0))
                        .bottom(px(1.0))
                        .min_w(px(18.0))
                        .h(px(18.0))
                        .px(px(5.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.0))
                        .bg(c.danger)
                        .border_2()
                        .border_color(rail_bg)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(c.on_accent)
                        .child(Self::format_badge(mentions)),
                );
            } else if unread > 0 && !is_active {
                item = item.child(
                    div()
                        .id(SharedString::from(format!("workspace-rail-unread-{idx}")))
                        .absolute()
                        .right(px(8.0))
                        .bottom(px(3.0))
                        .w(px(9.0))
                        .h(px(9.0))
                        .rounded_full()
                        .bg(c.accent)
                        .border_2()
                        .border_color(rail_bg),
                );
            }

            ws_list = ws_list.child(item);
        }

        // Bottom `+` button: opens Create / Enable Channels / Join Workspace modal.
        let add_btn = div()
            .id("workspace-rail-add")
            .debug_selector(|| "workspace-rail-add".into())
            .flex()
            .items_center()
            .justify_center()
            .w(px(WORKSPACE_RAIL_WIDTH))
            .py(px(10.0))
            .flex_shrink_0()
            .border_t_1()
            .border_color(hairline)
            .child(
                div()
                    .id("workspace-rail-add-button")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(40.0))
                    .h(px(40.0))
                    .rounded_full()
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(hairline)
                    .cursor_pointer()
                    .hover(move |s| s.bg(c.accent_soft).border_color(c.accent))
                    .on_click(cx.listener(|_this, _ev, _window, cx| {
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| {
                            u.open_modal(
                                ActiveModal::WorkspaceModal(WorkspaceModalTab::Create),
                                cx,
                            );
                        });
                    }))
                    .child(catmos_icon(CatmosIcon::Plus, 18.0, c.accent_text)),
            );

        div()
            .id("workspace-rail")
            .debug_selector(|| "workspace-rail".into())
            .flex()
            .flex_col()
            .items_center()
            .w(px(WORKSPACE_RAIL_WIDTH))
            .min_w(px(WORKSPACE_RAIL_WIDTH))
            .max_w(px(WORKSPACE_RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(rail_bg)
            .border_r_1()
            .border_color(hairline)
            .child(top_spacer)
            .child(dm_btn)
            .child(divider)
            .child(ws_list)
            .child(add_btn)
    }
}
