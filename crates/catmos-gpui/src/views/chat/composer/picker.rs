//! Short-lived picker scoped to this composer. Search results never enter
//! chat history, suggestions, the clipboard or the persistent media cache.
use super::*;
use crate::demo::DemoMode;

struct ResultTile {
    photo: catalog::Photo,
    image: Arc<RenderImage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Notice {
    Empty,
    Invalid,
    Checking,
    NoMatch,
    Unavailable,
    Failed,
}

impl Notice {
    fn text(self, offline: bool) -> &'static str {
        match self {
            Self::Empty => "Enter a word to search.",
            Self::Invalid => "Try a shorter, single-line search.",
            Self::Checking => "Checking images…",
            Self::NoMatch if offline => "No sample found. Try “catbird”.",
            Self::NoMatch => "No matches. Try another word.",
            Self::Unavailable => "No verified still images. Retry or try another word.",
            Self::Failed => "Search failed. Check your connection and retry.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerAction {
    Search,
    Retry,
    Cancel,
    Review(usize),
}

impl PickerAction {
    fn label(self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::Retry => "Retry",
            Self::Cancel => "Cancel",
            Self::Review(_) => "Review",
        }
    }
}

pub(super) struct Picker {
    pub(super) input: Entity<InputState>,
    _subscription: Subscription,
    pending: Option<Task<()>>,
    tiles: Vec<ResultTile>,
    index: usize,
    status: Option<Notice>,
}

impl Picker {
    fn action(&self) -> PickerAction {
        if !self.tiles.is_empty() {
            PickerAction::Review(self.index)
        } else if self.pending.is_some() {
            PickerAction::Cancel
        } else if matches!(self.status, Some(Notice::Failed | Notice::Unavailable)) {
            PickerAction::Retry
        } else {
            PickerAction::Search
        }
    }

    fn reset(&mut self, window: &mut Window) {
        self.pending = None;
        for tile in self.tiles.drain(..) {
            let _ = window.drop_image(tile.image);
        }
        self.index = 0;
        self.status = None;
    }

    pub(super) fn release(self, cx: &mut App) {
        for tile in self.tiles {
            cx.drop_image(tile.image, None);
        }
    }
}

impl ComposerView {
    pub(super) fn close_picker(&mut self, window: &mut Window) {
        if let Some(mut picker) = self.picker.take() {
            picker.reset(window);
        }
    }

    fn dismiss_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_picker(window);
        self.focus_input(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return self.dismiss_picker(window, cx);
        }
        if self.is_disabled(cx)
            || self.staged_image.is_some()
            || self.sending
            || self.voice_encoding
            || self.voice_recorder.is_some()
            || self.attachment_account.is_none()
        {
            return;
        }
        self.removed_photo = None;
        self.attachment_revision += 1;
        self.clear_mention_state(true);
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search Bluemoji"));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(picker) = &mut this.picker
                {
                    // Editing only invalidates the previous results. Never search as you type.
                    this.attachment_revision += 1;
                    picker.reset(window);
                    cx.notify();
                }
            });
        input.update(cx, |state, cx| state.focus(window, cx));
        self.picker = Some(Picker {
            input,
            _subscription: subscription,
            pending: None,
            tiles: vec![],
            index: 0,
            status: None,
        });
        cx.notify();
    }

    fn search_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let revision = self.attachment_revision;
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| !picker.tiles.is_empty() || picker.input.read(cx).is_composing())
            || !self.accepts_picker_result(revision, cx)
        {
            return;
        }
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.pending.is_some() {
            return;
        }
        let query = picker.input.read(cx).value().to_string();
        picker.reset(window);
        picker.input.update(cx, |s, cx| s.focus(window, cx));
        if !catalog::valid_query(&query) {
            picker.status = Some(if query.trim().is_empty() {
                Notice::Empty
            } else {
                Notice::Invalid
            });
            cx.notify();
            return;
        }
        let offline = DemoMode::is_active(cx);
        let task = runtime::spawn(cx, async move {
            let catalog::Results { photos, matched } =
                tokio::time::timeout(Duration::from_secs(15), catalog::search(&query, offline))
                    .await??;
            // Decode the bounded previews off the UI thread.
            Ok::<_, anyhow::Error>((
                matched,
                photos
                    .into_iter()
                    .filter_map(|photo| Some((decode_image_to_bgra(&photo.data).ok()?, photo)))
                    .collect::<Vec<_>>(),
            ))
        });
        picker.status = Some(Notice::Checking);
        picker.pending = Some(cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.accepts_picker_result(revision, cx) {
                    return;
                }
                let Some(picker) = &mut view.picker else {
                    return;
                };
                picker.pending = None;
                if let Ok(Ok((matched, photos))) = outcome {
                    picker.tiles = photos
                        .into_iter()
                        .filter_map(|(preview, photo)| {
                            let image = bgra_frame_to_render_image(preview)?;
                            Some(ResultTile { photo, image })
                        })
                        .collect();
                    picker.status = picker.tiles.is_empty().then_some(if matched {
                        Notice::Unavailable
                    } else {
                        Notice::NoMatch
                    });
                } else {
                    picker.status = Some(Notice::Failed);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn choose_emoji(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_picker_result(self.attachment_revision, cx) {
            return;
        }
        let Some(tile) = self.picker.as_ref().and_then(|p| p.tiles.get(index)) else {
            return;
        };
        let source = tile.photo.source.clone();
        let description = tile.photo.description.clone();
        let filename = format!("{}.png", tile.photo.name.trim_matches(':'));
        match self.stage_image_bytes(tile.photo.data.clone(), filename, window, cx) {
            Ok(()) => {
                if let Some(image) = &mut self.staged_image {
                    image.bluemoji_source = Some(source);
                }
                self.set_alt_text(&description, window, cx);
            }
            Err(err) => {
                self.error = Some(err);
                cx.notify();
            }
        }
    }

    fn picker_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let key = &event.keystroke;
        if picker.input.read(cx).is_composing() {
            return;
        }
        let mut mods = key.modifiers;
        let shortcut = if cfg!(target_os = "macos") {
            std::mem::take(&mut mods.platform)
        } else {
            std::mem::take(&mut mods.control)
        };
        if shortcut && std::mem::take(&mut mods.shift) && !mods.modified() && key.key == "e" {
            if !event.is_held {
                self.dismiss_picker(window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if key.modifiers.modified() {
            return;
        }
        let count = picker.tiles.len();
        match key.key.as_str() {
            "escape" => self.dismiss_picker(window, cx),
            "enter" if event.is_held => (),
            "enter" if count == 0 => self.search_emoji(window, cx),
            "enter" => {
                let index = picker.index;
                self.choose_emoji(index, window, cx);
            }
            "up" | "down" if count > 0 => {
                picker.index = (picker.index + if key.key == "up" { count - 1 } else { 1 }) % count;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(super) fn render_picker(
        &self,
        theme: &CatbirdTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let c = theme.colors;
        let hover = theme.hover_surface();
        let hit = theme.min_hit_target();
        let offline = DemoMode::is_active(cx);
        let disclosure = if offline {
            "Offline sample · Try “catbird”. No public search."
        } else {
            "Public search · moji.blue sees your search, never your draft."
        };
        let action = picker.action();
        let action_label = action.label();
        let revision = self.attachment_revision;
        let mut panel = div()
            .id("bluemoji-picker")
            .role(gpui::Role::Search)
            .aria_label(disclosure)
            .debug_selector(|| "bluemoji-picker".into())
            .capture_key_down(cx.listener(Self::picker_key))
            .mx_4()
            .p(theme.space_3())
            .flex()
            .flex_col()
            .gap(theme.space_2())
            .rounded_xl()
            .bg(theme.floating_pill_bg())
            .border_1()
            .border_color(theme.hairline_subtle())
            .text_size(theme.font_size_caption())
            .text_color(c.text_secondary)
            .child(div().child(disclosure))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(theme.space_2())
                    .child(div().flex_1().min_w_0().child(Input::new(&picker.input)))
                    .child(
                        div()
                            .id("bluemoji-search")
                            .debug_selector(move || format!("bluemoji-{action_label}"))
                            .role(gpui::Role::Button)
                            .aria_label(format!("{action_label} Bluemoji"))
                            .min_h(hit)
                            .px_3()
                            .flex()
                            .items_center()
                            .rounded(theme.radius_md())
                            .bg(c.accent)
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                // Bind the action visible at render time. A late completion must
                                // never turn Cancel or Review into a fresh network request.
                                if view.attachment_revision != revision
                                    || view.picker.as_ref().map(Picker::action) != Some(action)
                                {
                                    return;
                                }
                                match action {
                                    PickerAction::Review(index) => {
                                        view.choose_emoji(index, window, cx)
                                    }
                                    PickerAction::Cancel => {
                                        if let Some(picker) = &mut view.picker
                                            && picker.pending.is_some()
                                        {
                                            picker.reset(window);
                                            picker.input.update(cx, |s, cx| s.focus(window, cx));
                                            cx.notify();
                                        }
                                    }
                                    PickerAction::Search | PickerAction::Retry => {
                                        view.search_emoji(window, cx)
                                    }
                                }
                            }))
                            .child(action_label),
                    )
                    .child(
                        div()
                            .id("bluemoji-close")
                            .role(gpui::Role::Button)
                            .aria_label("Close Bluemoji")
                            .w(hit)
                            .h(hit)
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .tooltip(|w, cx| Tooltip::new("Close (Esc)").build(w, cx))
                            .on_click(
                                cx.listener(|view, _, window, cx| view.dismiss_picker(window, cx)),
                            )
                            .child(catmos_icon(CatmosIcon::X, 16., c.text_secondary)),
                    ),
            );
        if let Some(status) = picker.status {
            let status = status.text(offline);
            panel = panel.child(
                div()
                    .id("bluemoji-status")
                    .role(gpui::Role::Status)
                    .aria_label(status)
                    .child(status),
            );
        }
        if let Some(selected) = picker.tiles.get(picker.index) {
            let mut row = div().flex().gap(theme.space_2()).items_center();
            for (i, tile) in picker.tiles.iter().enumerate() {
                let label = format!(
                    "Review {} {} · {}",
                    tile.photo.name, tile.photo.description, tile.photo.source
                );
                row =
                    row.child(
                        div()
                            .id(("bluemoji-result", i))
                            .role(gpui::Role::Button)
                            .aria_label(label.clone())
                            .aria_selected(i == picker.index)
                            .aria_position_in_set(i + 1)
                            .aria_size_of_set(picker.tiles.len())
                            .flex_shrink_0()
                            .size(px(54.))
                            .p_1()
                            .rounded(theme.radius_md())
                            .border_2()
                            .border_color(if i == picker.index {
                                c.accent
                            } else {
                                theme.hairline_subtle()
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.choose_emoji(i, window, cx)
                            }))
                            .child(
                                img(Arc::clone(&tile.image))
                                    .size_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
            }
            panel = panel
                .child(row)
                .child(
                    div()
                        .flex()
                        .gap(theme.space_2())
                        .justify_between()
                        .child(
                            div()
                                .id("bluemoji-selection")
                                .role(gpui::Role::Status)
                                .aria_label(format!(
                                    "{} of {}, {}. {}. Source {}. Enter to review.",
                                    picker.index + 1,
                                    picker.tiles.len(),
                                    selected.photo.name,
                                    selected.photo.description,
                                    selected.photo.source
                                ))
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(c.text_primary)
                                .child(selected.photo.name.clone()),
                        )
                        .child(div().flex_shrink_0().child(if picker.tiles.len() > 1 {
                            "↑↓ choose · Enter to review"
                        } else {
                            "Enter to review"
                        })),
                )
                .child(
                    div()
                        .id("bluemoji-source")
                        .debug_selector(|| "bluemoji-source".into())
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(format!("Source · {}", selected.photo.source))
                        .tooltip({
                            let source = selected.photo.source.clone();
                            move |w, cx| Tooltip::new(source.clone()).build(w, cx)
                        }),
                );
        }
        Some(panel.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    #[gpui::test]
    async fn duplicate_alias_keeps_the_selected_source_in_local_review(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_tmp, stores) = super::super::tests::composer_fixture(cx);
        cx.update(|cx| cx.set_global(DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.simulate_resize(gpui::size(px(320.), px(520.)));
        let first = "did:plc:wwwwwwwwwwwwwwwwwwwwwwwa";
        let second = "did:plc:wwwwwwwwwwwwwwwwwwwwwwwb";
        let selected = include_bytes!("../../../../assets/icons/128x128.png").to_vec();
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.set_text("Caption", window, cx);
                view.toggle_picker(window, cx);
                let picker = view.picker.as_mut().unwrap();
                for (source, data) in [
                    (first, super::super::tests::sample_png()),
                    (second, selected.clone()),
                ] {
                    let image =
                        bgra_frame_to_render_image(decode_image_to_bgra(&data).unwrap()).unwrap();
                    picker.tiles.push(ResultTile {
                        photo: catalog::Photo {
                            source: source.into(),
                            name: ":bird:".into(),
                            description: "Blue bird".into(),
                            data,
                        },
                        image,
                    });
                }
            });
        });
        visual.refresh().unwrap();
        visual.simulate_keystrokes("down enter");
        for step in ["review", "undo", "return"] {
            match step {
                "undo" => {
                    visual.simulate_keystrokes("escape");
                    visual.refresh().unwrap();
                    assert!(visual.debug_bounds("composer-bluemoji-source").is_none());
                    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
                        "cmd-z"
                    } else {
                        "ctrl-z"
                    });
                }
                "return" => {
                    for cid in ["c2", "c1"] {
                        visual.update(|_, cx| {
                            stores
                                .conversations
                                .update(cx, |store, cx| store.select(Some(cid.into()), cx))
                        });
                        visual.run_until_parked();
                        if cid == "c2" {
                            visual.refresh().unwrap();
                            assert!(visual.debug_bounds("composer-bluemoji-source").is_none());
                        }
                    }
                }
                _ => {}
            }
            visual.refresh().unwrap();
            let panel = visual.debug_bounds("composer-staged-image").unwrap();
            let source = visual
                .debug_bounds("composer-bluemoji-source")
                .expect("source in review");
            assert!(source.right() <= panel.right() && source.bottom() <= panel.bottom());
            visual.update(|_, cx| {
                let view = composer.read(cx);
                let staged = view.staged_image().unwrap();
                assert_eq!(staged.bluemoji_source.as_deref(), Some(second));
                assert_eq!(staged.file_name, "bird.png");
                assert_eq!(staged.prepared.data, selected);
                assert_eq!(view.alt_text(cx), "Blue bird");
                assert_eq!(view.text(cx), "Caption");
                assert_eq!(
                    stores.prefs.read(cx).draft_for("c1").as_deref(),
                    Some("Caption")
                );
            });
        }
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                view.stage_image_bytes(selected, "bird.png".into(), window, cx)
                    .unwrap();
            })
        });
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("composer-bluemoji-source").is_none());
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    async fn picker_empty_retry_and_review_preserve_caption_at_narrow_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_tmp, _) = super::super::tests::composer_fixture(cx);
        cx.update(|cx| cx.set_global(DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.simulate_resize(gpui::size(px(320.), px(520.)));
        visual.update(|window, cx| {
            window.activate_window();
            composer.update(cx, |view, cx| {
                view.set_text("Private text", window, cx);
                view.toggle_picker(window, cx);
            });
        });
        visual.refresh().unwrap();
        visual.simulate_keystrokes("enter");
        visual.update(|_, cx| {
            let picker = composer.read(cx).picker.as_ref().unwrap();
            assert_eq!(picker.status, Some(Notice::Empty));
            assert!(picker.pending.is_none());
        });
        visual.simulate_keystrokes("b o b enter");
        visual
            .condition(&composer, |view, _| {
                view.picker
                    .as_ref()
                    .is_some_and(|p| p.status == Some(Notice::NoMatch))
            })
            .await;
        visual.simulate_keystrokes("backspace backspace backspace c a t");
        visual.update(|_, cx| {
            composer.update(cx, |view, cx| {
                let picker = view.picker.as_mut().unwrap();
                assert_eq!(picker.action(), PickerAction::Search);
                assert_eq!(picker.input.read(cx).value().as_ref(), "cat");
                assert!(picker.status.is_none());
                picker.status = Some(Notice::Failed);
                cx.notify();
            });
        });
        visual.refresh().unwrap();
        let retry = visual.debug_bounds("bluemoji-Retry").unwrap();
        visual.simulate_click(retry.center(), gpui::Modifiers::none());
        visual
            .condition(&composer, |view, _| {
                view.picker
                    .as_ref()
                    .is_some_and(|p| p.action() == PickerAction::Review(0))
            })
            .await;
        visual.refresh().unwrap();
        let source = visual.debug_bounds("bluemoji-source").unwrap();
        let panel = visual.debug_bounds("bluemoji-picker").unwrap();
        assert!(source.right() <= panel.right() && source.bottom() <= panel.bottom());
        let review = visual.debug_bounds("bluemoji-Review").unwrap();
        visual.simulate_click(review.center(), gpui::Modifiers::none());
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert!(view.picker.is_none());
            assert_eq!(view.text(cx), "Private text");
            assert_eq!(view.alt_text(cx), "Catbird mascot");
        });
    }

    #[gpui::test]
    async fn private_picker_only_searches_on_submit_and_stages_for_review(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_tmp, stores) = super::super::tests::composer_fixture(cx);
        cx.update(|cx| cx.set_global(DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.update(|w, cx| {
            w.activate_window();
            composer.update(cx, |v, cx| {
                v.set_text("Private caption", w, cx);
                v.focus_input(w, cx);
            });
        });
        visual.refresh().unwrap();
        let shortcut = if cfg!(target_os = "macos") {
            "cmd-shift-e"
        } else {
            "ctrl-shift-e"
        };
        visual.simulate_keystrokes(shortcut);
        visual.simulate_keystrokes(shortcut);
        visual.update(|window, cx| {
            assert!(composer.read(cx).picker.is_none());
            assert!(composer.read(cx).is_input_focused(window, cx));
        });
        visual.simulate_keystrokes(shortcut);
        visual.simulate_keystrokes("c a t");
        visual.update(|_, cx| {
            let picker = composer.read(cx).picker.as_ref().unwrap();
            assert_eq!(picker.input.read(cx).value().as_ref(), "cat");
            assert!(picker.pending.is_none() && picker.tiles.is_empty() && picker.status.is_none());
        });
        visual.simulate_keystrokes("enter");
        visual
            .condition(&composer, |v, _| {
                v.picker
                    .as_ref()
                    .is_some_and(|picker| !picker.tiles.is_empty())
            })
            .await;
        visual.simulate_keystrokes("down enter");
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.picker.is_none());
            assert_eq!(view.staged_image().unwrap().file_name, "catbird.png");
            assert_eq!(view.alt_text(cx), "Catbird mascot");
            assert!(
                view.alt_text_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
            );
            assert_eq!(view.text(cx), "Private caption");
        });
        visual.simulate_keystrokes("escape");
        visual.simulate_keystrokes(shortcut);
        visual.simulate_keystrokes("c a t enter escape");
        visual.run_until_parked();
        visual.update(|window, cx| {
            let view = composer.read(cx);
            assert!(view.picker.is_none() && view.staged_image().is_none());
            assert!(view.is_input_focused(window, cx));
            assert_eq!(view.text(cx), "Private caption");
        });
        visual.simulate_keystrokes(shortcut);
        visual.simulate_keystrokes("c a t");
        visual.update(|_, cx| stores.auth.update(cx, |a, cx| a.reset(cx)));
        visual.run_until_parked();
        visual.update(|_, cx| assert!(composer.read(cx).picker.is_none()));
    }
}
