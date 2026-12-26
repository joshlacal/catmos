//! Search only the open chat's in-memory rows. No archive lookup or persisted query.
use super::*;
use crate::views::chat::message_bubble::parse_link_embed;
use gpui::{FocusHandle, Focusable, KeyDownEvent, ListOffset};
use gpui_kit::base::input::InputEvent;
use gpui_kit::component::{
    input::{Input, InputState},
    tooltip::Tooltip,
};

pub(super) struct FindSession {
    input: Entity<InputState>,
    _subscription: Subscription,
    previous_focus: Option<FocusHandle>,
    original_row: Option<String>,
    original_offset: ListOffset,
    following_tail: bool,
    // Keep the selected message stable as rows are prepended or edited.
    matches: Vec<(usize, String)>,
    index: usize,
}

fn matches_text(message: &Message, query: &str) -> bool {
    let contains = |text: &str| text.to_lowercase().contains(query);
    contains(&parse_message_envelope(&message.content).text)
        || message
            .image
            .as_ref()
            .and_then(|image| image.alt_text.as_deref())
            .is_some_and(contains)
        || message
            .embed
            .as_ref()
            .and_then(parse_link_embed)
            .is_some_and(|link| {
                contains(&link.url)
                    || link.title.as_deref().is_some_and(contains)
                    || link.description.as_deref().is_some_and(contains)
            })
        || message
            .audio
            .as_ref()
            .or(message.audio_attachment.as_ref())
            .and_then(|audio| audio.transcript.as_deref())
            .is_some_and(contains)
}

impl MessageListView {
    pub(crate) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_conversation_id.is_none() || self.active_lightbox.is_some() {
            return;
        }
        let find = self.find.get_or_insert_with(|| {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Find in loaded messages"));
            let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                match event {
                    InputEvent::Change => this.refresh_find(true, cx),
                    InputEvent::Focus | InputEvent::Blur => (),
                    _ => return,
                }
                cx.notify();
            });
            let original_offset = self.list_state.logical_scroll_top();
            FindSession {
                input,
                _subscription: subscription,
                previous_focus: window.focused(cx),
                original_row: self
                    .rows
                    .get(original_offset.item_ix)
                    .map(MessageRowItem::row_key),
                original_offset,
                following_tail: self.list_state.is_following_tail(),
                matches: Vec::new(),
                index: 0,
            }
        });
        find.input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn close_find(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.take() else { return };
        if !restore {
            // Programmatic jumps don't emit a wheel event. Offer Jump to Latest
            // when staying in older history, even if the finder opened at the end.
            self.is_near_bottom = self.list_state.is_following_tail();
        } else if find.following_tail {
            self.jump_to_bottom(cx);
        } else {
            let mut offset = find.original_offset;
            if let Some(key) = find.original_row {
                offset.item_ix = self
                    .rows
                    .iter()
                    .position(|row| row.row_key() == key)
                    .unwrap_or_else(|| offset.item_ix.min(self.rows.len()));
            }
            self.list_state.pause_following_tail();
            self.list_state.scroll_to(offset);
            self.is_near_bottom = false;
        }
        if let Some(handle) = find.previous_focus {
            window.focus(&handle, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    pub(super) fn refresh_find(&mut self, reset: bool, cx: &App) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().trim().to_lowercase();
        if query.is_empty() {
            find.matches.clear();
            find.index = 0;
            return;
        }
        let matches: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| match row {
                MessageRowItem::Message { message, .. } if matches_text(message, &query) => {
                    Some((i, message.id.clone()))
                }
                _ => None,
            })
            .collect();
        let retained = if reset {
            None
        } else {
            matches
                .iter()
                .position(|(_, id)| Some(id.as_str()) == find.current_id())
        };
        find.matches = matches;
        // Start close to where the reader opened Find. Keep chronological
        // numbering and let Enter wrap from the newest result to the oldest.
        find.index = retained.unwrap_or_else(|| {
            if find.following_tail {
                find.matches.len().saturating_sub(1)
            } else {
                find.matches
                    .iter()
                    .position(|(i, _)| *i >= find.original_offset.item_ix)
                    .unwrap_or(0)
            }
        });
        if retained.is_none() {
            find.reveal(&self.list_state);
        }
    }

    fn step_find(&mut self, previous: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let count = find.matches.len();
        if count > 0 {
            find.index = (find.index + if previous { count - 1 } else { 1 }) % count;
            find.reveal(&self.list_state);
            cx.notify();
        }
        find.input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn find_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let key = &event.keystroke;
        let mut modifiers = key.modifiers;
        modifiers.shift = false;
        if modifiers.modified() || find.input.read(cx).is_composing() {
            return;
        }
        match key.key.as_str() {
            "escape" => self.close_find(!key.modifiers.shift, window, cx),
            "enter" => self.step_find(key.modifiers.shift, window, cx),
            "up" => self.step_find(true, window, cx),
            "down" => self.step_find(false, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl FindSession {
    pub(super) fn current_id(&self) -> Option<&str> {
        self.matches.get(self.index).map(|(_, id)| id.as_str())
    }

    fn reveal(&self, list: &ListState) {
        if let Some(&(item_ix, _)) = self.matches.get(self.index) {
            // An explicit row offset also works when intervening rows are unmeasured.
            list.pause_following_tail();
            list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
        }
    }

    pub(super) fn render_bar(
        &self,
        window: &Window,
        cx: &mut Context<MessageListView>,
    ) -> impl IntoElement + use<> {
        let theme = CatbirdTheme::global(cx);
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hover = theme.hover_surface();
        let count = self.matches.len();
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let searching = !self.input.read(cx).value().trim().is_empty();
        let status = if count == 0 {
            "No matches".to_owned()
        } else {
            format!("{} of {}", self.index + 1, count)
        };
        let button = |id: &'static str, icon, title: &'static str| {
            div()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(title)
                .debug_selector(move || id.into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(min_h)
                .h(min_h)
                .rounded_full()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .tooltip(move |window, cx| Tooltip::new(title).build(window, cx))
                .child(catmos_icon(icon, 16., c.text_secondary))
        };
        let index = self.index;
        div()
            .id("chat-find-bar")
            .role(gpui::Role::Search)
            .aria_label("Find in loaded messages")
            .debug_selector(|| "chat-find-bar".into())
            .capture_key_down(cx.listener(MessageListView::find_key))
            .flex()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .px(theme.space_3())
            .py(theme.space_1())
            .border_b_1()
            .border_color(theme.hairline_subtle())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(theme.space_2())
                    .h(px(32.))
                    .px(theme.space_3())
                    .rounded_full()
                    .bg(theme.floating_pill_bg())
                    .border_1()
                    .border_color(if focused {
                        c.accent
                    } else {
                        theme.hairline_subtle()
                    })
                    .child(catmos_icon(CatmosIcon::Search, 14., c.text_secondary))
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            Input::new(&self.input)
                                .aria_label("Find in loaded messages")
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .px_0()
                                .h_full(),
                        ),
                    )
                    .when(searching, |el| {
                        el.child(
                            div()
                                .id("chat-find-position")
                                .role(gpui::Role::Status)
                                .aria_label(status.clone())
                                .debug_selector(move || {
                                    if count == 0 {
                                        "chat-find-no-results".into()
                                    } else {
                                        format!("chat-find-{}-of-{count}", index + 1)
                                    }
                                })
                                .flex_shrink_0()
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_secondary)
                                .child(status),
                        )
                    }),
            )
            .when(count > 1, |el| {
                el.child(
                    button(
                        "chat-find-prev",
                        CatmosIcon::ArrowUp,
                        "Previous message (Shift+Enter)",
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.step_find(true, window, cx))),
                )
                .child(
                    button(
                        "chat-find-next",
                        CatmosIcon::ArrowDown,
                        "Next message (Enter)",
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.step_find(false, window, cx))),
                )
            })
            .child(
                button(
                    "chat-find-close",
                    CatmosIcon::X,
                    "Stay here (Shift+Esc) · Return to previous position (Esc)",
                )
                .on_click(cx.listener(|this, _, window, cx| this.close_find(false, window, cx))),
            )
    }
}
