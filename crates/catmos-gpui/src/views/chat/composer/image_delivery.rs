//! Keep the original image in the bounded room draft until delivery succeeds.
//! A transport error can follow acceptance, so never enqueue a retry here.
use super::*;
use catmos_desktop_core::Message;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Delivery {
    Ready,
    Sending(u64),
    Review,
}

pub(super) struct ImageRequest {
    pub room: String,
    pub caption: String,
    pub description: Option<String>,
    pub prepared: PreparedImage,
}

struct Attempt {
    room: String,
    account: u64,
    id: u64,
    caption: String,
}

impl ComposerView {
    pub(super) fn uploading_image(&self) -> bool {
        self.staged_image
            .as_ref()
            .is_some_and(|photo| matches!(photo.delivery, Delivery::Sending(_)))
    }

    pub(super) fn image_needs_review(&self) -> bool {
        self.staged_image
            .as_ref()
            .is_some_and(|photo| photo.delivery == Delivery::Review)
    }

    pub(super) fn acknowledge_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_disabled(cx) {
            return;
        }
        if let Some(photo) = &mut self.staged_image
            && photo.delivery == Delivery::Review
        {
            photo.delivery = Delivery::Ready;
            self.focus_input(window, cx);
            cx.notify();
        }
    }

    pub(super) fn submit_image<F>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        send: impl FnOnce(ImageRequest) -> F,
    ) where
        F: Future<Output = Result<Message, String>> + Send + 'static,
    {
        if self.sending
            || self.is_disabled(cx)
            || self.picker.is_some()
            || self.image_needs_review()
            || self.photo_reply_conflict(cx)
        {
            return;
        }
        let Some(room) = self.active_conversation_id.clone() else {
            return;
        };
        let Some(image) = self.staged_image.as_mut() else {
            return;
        };
        self.attachment_revision += 1;
        image.delivery = Delivery::Sending(self.attachment_revision);
        // The engine consumes its bytes. Keep only the already budgeted draft
        // plus this one transient upload, never a second recovery collection.
        let prepared = image.prepared.clone();
        let attempt = Attempt {
            account: self.account_revision,
            id: self.attachment_revision,
            caption: self.text(cx),
            room,
        };
        let alt = self.alt_text(cx).trim().to_string();
        let request = ImageRequest {
            room: attempt.room.clone(),
            caption: attempt.caption.trim().to_string(),
            description: (!alt.is_empty()).then_some(alt),
            prepared,
        };
        // Return focus before disabling the description. A late completion
        // must never steal focus from a different chat or the search field.
        if self
            .alt_text_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.focus_input(window, cx);
        }
        self.error = None;
        self.sending = true;
        self.clear_mention_state(true);
        self.stop_typing_immediately(cx);
        cx.notify();
        let task = runtime::spawn(cx, send(request));
        cx.spawn_in(window, async move |this, cx| {
            // Both a rejected upload and a stopped task leave delivery uncertain.
            let delivered = task.await.ok().and_then(Result::ok);
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |view, cx| {
                    view.complete_image(attempt, delivered, window, cx);
                });
            });
        })
        .detach();
    }

    fn complete_image(
        &mut self,
        attempt: Attempt,
        delivered: Option<Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.accepts_send_result(attempt.account, cx) {
            return;
        }
        self.sending = false;
        cx.notify();
        let room = &attempt.room;
        let active = self.active_conversation_id.as_ref() == Some(room);
        let photo = if active {
            self.staged_image.as_mut()
        } else {
            self.photo_drafts.get_mut(room).map(|d| &mut d.image)
        };
        // Leaving a room or replacing a draft revokes the attempt's ownership.
        let Some(photo) = photo.filter(|p| p.delivery == Delivery::Sending(attempt.id)) else {
            return;
        };
        let Some(message) = delivered.filter(|m| m.conversation_id == *room) else {
            photo.delivery = Delivery::Review;
            return;
        };

        let stores = AppStores::global(cx).clone();
        if active {
            self.clear_staged_image(window, cx);
            if self.text(cx) == attempt.caption {
                self.input_state
                    .update(cx, |s, cx| s.set_value("", window, cx));
            }
        } else {
            self.photo_drafts.remove(room);
        }
        stores.prefs.update(cx, |prefs, cx| {
            if prefs.draft_for(room).as_ref() == Some(&attempt.caption) {
                prefs.save_draft(room, None, cx);
            }
        });
        stores.messages.update(cx, |messages, cx| {
            // A reply picked during the upload belongs to the next draft.
            messages.upsert_message(message.clone(), cx);
        });
        stores.conversations.update(cx, |rooms, cx| {
            rooms.apply_incoming_message(&message, true, cx)
        });
    }

    // Image captions are plain text. The engine has no image-reply field.
    // Never hide a reply inside the caption or consume one on image success.
    pub(super) fn photo_reply_conflict(&self, cx: &App) -> bool {
        self.staged_image.is_some()
            && !self.uploading_image()
            && self.active_conversation_id.as_deref().is_some_and(|room| {
                AppStores::global(cx)
                    .messages
                    .read(cx)
                    .reply_target(room)
                    .is_some()
            })
    }

    pub(super) fn remove_conflicting_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_disabled(cx) && self.photo_reply_conflict(cx) {
            self.clear_reply_target(cx);
            self.focus_input(window, cx);
        }
    }

    pub(super) fn photo_reply_choice(
        &self,
        theme: &CatbirdTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = "Send a photo or a reply. Your caption stays either way.";
        let c = theme.colors;
        let hover = theme.hover_surface();
        let keys = if cfg!(target_os = "macos") {
            "⇧Esc"
        } else {
            "Shift+Esc"
        };
        let actions = [
            (
                "remove-photo",
                "Remove photo",
                "Esc",
                "Escape",
                Self::remove_attachment as fn(&mut Self, &mut Window, &mut Context<Self>),
            ),
            (
                "remove-reply",
                "Remove reply",
                keys,
                "Shift+Escape",
                Self::remove_conflicting_reply,
            ),
        ];
        div()
            .flex()
            .flex_col()
            .gap(theme.space_1())
            .text_size(theme.font_size_caption())
            .text_color(c.text_primary)
            .child(
                div()
                    .id("photo-reply-choice")
                    .debug_selector(|| "photo-reply-choice".into())
                    .role(gpui::Role::Status)
                    .aria_label(text)
                    .child(text),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(theme.space_2())
                    .children(actions.map(|(id, label, shortcut, keys, remove)| {
                        div()
                            .id(id)
                            .debug_selector(move || id.to_owned())
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .aria_keyshortcuts(keys)
                            .flex()
                            .flex_grow(1.)
                            .gap(theme.space_1())
                            .items_center()
                            .justify_center()
                            .min_h(theme.min_hit_target())
                            .px(theme.space_1())
                            .rounded_xl()
                            .bg(c.bg_container_high)
                            .hover(move |s| s.bg(hover))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !this.is_disabled(cx) && this.photo_reply_conflict(cx) {
                                    remove(this, window, cx);
                                }
                            }))
                            .child(div().font_weight(FontWeight::MEDIUM).child(label))
                            .child(div().text_color(c.text_secondary).child(shortcut))
                    })),
            )
            .into_any_element()
    }

    pub(crate) fn preview_photo_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::demo::DemoMode::is_active(cx)
            && let Some(room) = self.active_conversation_id.clone()
        {
            self.set_alt_text("A snowy trail lined with bare trees", window, cx);
            let messages = AppStores::global(cx).messages.clone();
            messages.update(cx, |m, cx| {
                if let Some(message) = m
                    .messages_for(&room)
                    .iter()
                    .find(|m| m.is_own != Some(true))
                    .cloned()
                {
                    m.set_reply_target(room, message, cx);
                }
            });
        }
    }

    pub(super) fn image_review_notice(
        &self,
        theme: &CatbirdTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme.colors;
        let hover = theme.hover_surface();
        let shortcut = if cfg!(target_os = "macos") {
            "⇧⌘R"
        } else {
            "Ctrl+Shift+R"
        };
        let text = "Delivery unconfirmed. Check this chat before resending.";
        div()
            .id("composer-photo-review")
            .debug_selector(|| "composer-photo-review".into())
            .role(gpui::Role::Status)
            .aria_label(text)
            .mx_4()
            .px(theme.space_3())
            .py(theme.space_1())
            .rounded_xl()
            .bg(c.danger_bg)
            .flex()
            .items_center()
            .gap(theme.space_2())
            .text_size(theme.font_size_caption())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c.text_primary)
                    .child(text),
            )
            .child(
                div()
                    .id("composer-photo-checked")
                    .debug_selector(|| "composer-photo-checked".into())
                    .role(gpui::Role::Button)
                    .aria_label("I checked the chat. Enable sending")
                    .aria_keyshortcuts(if cfg!(target_os = "macos") {
                        "Meta+Shift+R"
                    } else {
                        "Control+Shift+R"
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .min_h(theme.min_hit_target())
                    .px(theme.space_2())
                    .rounded_full()
                    .bg(c.bg_container_high)
                    .text_color(c.text_primary)
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .on_click(cx.listener(|this, _, window, cx| this.acknowledge_image(window, cx)))
                    .child(format!("I checked  {shortcut}")),
            )
            .into_any_element()
    }

    pub(crate) fn preview_image_failure(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if crate::demo::DemoMode::is_active(cx) {
            self.set_alt_text("A snowy trail lined with bare trees", window, cx);
            self.submit_image(window, cx, |_| async {
                Err("Simulated interruption".into())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{composer_fixture, sample_png};
    use super::*;
    use gpui::TestAppContext;
    use tokio::sync::oneshot;

    const CAPTION: &str = "  Hello 👋  ";
    const ALT: &str = "  Snow 🏔  ";

    fn message(id: &str) -> Message {
        Message {
            id: id.into(),
            conversation_id: "c1".into(),
            sender_did: "did:plc:alice0000000000000000000".into(),
            sender_handle: "alice.bsky.social".into(),
            content: "Photo".into(),
            timestamp: "2026-12-23T12:00:00Z".into(),
            sequence_number: 1,
            status: "delivered".into(),
            is_own: Some(true),
            message_type: "image".into(),
            image: None,
            audio: None,
            audio_attachment: None,
            embed: None,
            reaction: None,
            reactions: Default::default(),
            collapsed_by_local_block: false,
        }
    }

    // Keep the upload suspended until the test has switched rooms or tried
    // another send. Demo mode prevents any actual typing or message traffic.
    fn pending(
        view: &mut ComposerView,
        window: &mut Window,
        cx: &mut Context<ComposerView>,
    ) -> oneshot::Sender<Result<Message, String>> {
        window.activate_window();
        let stores = AppStores::global(cx).clone();
        view.clear_reply_target(cx);
        view.set_text(CAPTION, window, cx);
        view.stage_image_bytes(sample_png(), "walk.png".into(), window, cx)
            .unwrap();
        view.set_alt_text(ALT, window, cx);
        let (tx, rx) = oneshot::channel();
        view.submit_image(window, cx, |request| {
            assert_eq!(request.room, "c1");
            assert_eq!(request.caption, CAPTION.trim());
            assert_eq!(request.description.as_deref(), Some(ALT.trim()));
            assert_eq!(request.prepared.data, sample_png());
            async move { rx.await.unwrap() }
        });
        assert!(view.uploading_image());
        // A new reply may be selected while a photo is already in flight.
        stores.messages.update(cx, |state, cx| {
            state.set_reply_target("c1".into(), message("reply"), cx)
        });
        tx
    }

    fn assert_blocked(
        view: &mut ComposerView,
        window: &mut Window,
        cx: &mut Context<ComposerView>,
    ) {
        let mut duplicate = false;
        view.submit_image(window, cx, |_| {
            duplicate = true;
            async { Err("duplicate".into()) }
        });
        assert!(!duplicate);
    }

    #[gpui::test]
    async fn choose_photo_or_reply_before_sending_without_losing_caption_or_undo(
        cx: &mut TestAppContext,
    ) {
        let (_tmp, stores) = composer_fixture(cx);
        cx.update(|cx| cx.set_global(crate::demo::DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.simulate_resize(gpui::size(px(320.), px(520.)));
        for (click, caption) in [(false, CAPTION), (true, "")] {
            visual.update(|window, cx| {
                window.activate_window();
                stores.messages.update(cx, |m, cx| {
                    m.set_reply_target("c1".into(), message("reply"), cx)
                });
                composer.update(cx, |view, cx| {
                    view.set_text(caption, window, cx);
                    view.stage_image_bytes(sample_png(), "snow.png".into(), window, cx)
                        .unwrap();
                    view.set_alt_text(ALT, window, cx);
                    view.focus_input(window, cx);
                    assert_blocked(view, window, cx);
                });
            });
            visual.refresh().unwrap();
            visual.simulate_keystrokes("enter");
            let remove = visual.debug_bounds("remove-photo").unwrap();
            assert!(remove.left() >= px(0.) && remove.right() <= px(320.));
            if click {
                visual.simulate_click(remove.center(), gpui::Modifiers::none());
            } else {
                visual.simulate_keystrokes("escape");
            }
            visual.update(|window, cx| {
                let view = composer.read(cx);
                assert_eq!(view.text(cx), caption);
                assert!(view.staged_image.is_none() && view.is_input_focused(window, cx));
                assert!(stores.messages.read(cx).reply_target("c1").is_some());
            });
            visual.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-z"
            } else {
                "ctrl-z"
            });
            visual.refresh().unwrap();
            let reply = visual.debug_bounds("remove-reply").unwrap();
            assert!(reply.left() >= px(0.) && reply.right() <= px(320.));
            if click {
                visual.simulate_click(reply.center(), gpui::Modifiers::none());
            } else {
                visual.simulate_keystrokes("shift-escape");
            }
            visual.update(|window, cx| {
                let view = composer.read(cx);
                assert_eq!(view.text(cx), caption);
                assert_eq!(view.alt_text(cx), ALT);
                assert_eq!(view.staged_image().unwrap().prepared.data, sample_png());
                assert!(!view.sending && view.is_input_focused(window, cx));
                assert!(stores.messages.read(cx).reply_target("c1").is_none());
                assert!(stores.messages.read(cx).messages_for("c1").is_empty());
            });
        }
    }

    #[gpui::test]
    async fn interrupted_upload_retains_the_draft_until_checked_and_explicitly_sent(
        cx: &mut TestAppContext,
    ) {
        let (_tmp, stores) = composer_fixture(cx);
        cx.update(|cx| cx.set_global(crate::demo::DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.simulate_resize(gpui::size(px(320.), px(520.)));
        let tx = visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                let tx = pending(view, window, cx);
                assert_blocked(view, window, cx);
                view.remove_attachment(window, cx);
                assert!(view.uploading_image());
                assert!(view.is_input_focused(window, cx));
                tx
            })
        });
        visual.refresh().unwrap();
        tx.send(Err("sensitive server failure".into())).unwrap();
        visual.condition(&composer, |view, _| !view.sending).await;
        visual.refresh().unwrap();
        assert!(
            visual
                .debug_bounds("composer-photo-checked")
                .unwrap()
                .right()
                <= px(320.)
        );
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert!(view.error.is_none() && view.image_needs_review());
                assert_blocked(view, window, cx);
                view.focus_input(window, cx);
            })
        });
        visual.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-shift-r"
        } else {
            "ctrl-shift-r"
        });
        visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                assert!(!view.image_needs_review() && !view.sending);
                assert!(view.is_input_focused(window, cx));
                assert_eq!(view.text(cx), CAPTION);
                assert_eq!(view.alt_text(cx), ALT);
                assert_eq!(view.staged_image().unwrap().prepared.data, sample_png());
                assert_eq!(
                    stores.messages.read(cx).reply_target("c1").unwrap().id,
                    "reply"
                );
                assert_blocked(view, window, cx);
                view.remove_conflicting_reply(window, cx);
                assert!(!view.sending && !view.photo_reply_conflict(cx));
                view.submit_image(window, cx, |_| async { Ok(message("delivered")) });
                stores.messages.update(cx, |state, cx| {
                    state.set_reply_target("c1".into(), message("new"), cx)
                });
            })
        });
        visual.condition(&composer, |view, _| !view.sending).await;
        visual.update(|_, cx| {
            let view = composer.read(cx);
            assert!(
                view.staged_image().is_none()
                    && view.alt_text(cx).is_empty()
                    && view.text(cx).is_empty()
            );
            assert_eq!(
                stores.messages.read(cx).reply_target("c1").unwrap().id,
                "new"
            );
            assert_eq!(stores.messages.read(cx).messages_for("c1").len(), 1);
        });
    }

    #[gpui::test]
    async fn parked_upload_finishes_only_in_its_original_room(cx: &mut TestAppContext) {
        let (_tmp, stores) = composer_fixture(cx);
        cx.update(|cx| cx.set_global(crate::demo::DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        for success in [false, true] {
            let tx = visual.update(|window, cx| {
                let tx = composer.update(cx, |view, cx| pending(view, window, cx));
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some("c2".into()), cx));
                tx
            });
            visual.run_until_parked();
            visual.update(|window, cx| {
                composer.update(cx, |view, cx| {
                    view.set_text("other", window, cx);
                    view.stage_image_bytes(sample_png(), "other.png".into(), window, cx)
                        .unwrap();
                    view.set_alt_text("other alt", window, cx);
                });
                if success {
                    stores.messages.update(cx, |m, cx| {
                        m.set_reply_target("c1".into(), message("new"), cx)
                    });
                    stores
                        .prefs
                        .update(cx, |p, cx| p.save_draft("c1", Some("new draft"), cx));
                }
            });
            tx.send(if success {
                Ok(message("delivered"))
            } else {
                Err("interrupted".into())
            })
            .unwrap();
            visual.condition(&composer, |view, _| !view.sending).await;
            visual.update(|_, cx| {
                let view = composer.read(cx);
                assert!(!view.image_needs_review() && view.error.is_none());
                assert_eq!(view.text(cx), "other");
                assert_eq!(view.alt_text(cx), "other alt");
                assert_eq!(view.staged_image().unwrap().file_name, "other.png");
                stores
                    .conversations
                    .update(cx, |c, cx| c.select(Some("c1".into()), cx));
            });
            visual.run_until_parked();
            visual.update(|_, cx| {
                let view = composer.read(cx);
                assert_eq!(view.image_needs_review(), !success);
                assert_eq!(view.staged_image().is_none(), success);
                assert_eq!(view.text(cx), if success { "new draft" } else { CAPTION });
                assert_eq!(view.alt_text(cx), if success { "" } else { ALT });
                assert_eq!(
                    stores.messages.read(cx).reply_target("c1").unwrap().id,
                    if success { "new" } else { "reply" }
                );
            });
        }
    }

    #[gpui::test]
    async fn a_previous_session_cannot_finish_the_next_upload(cx: &mut TestAppContext) {
        let (_tmp, stores) = composer_fixture(cx);
        cx.update(|cx| cx.set_global(crate::demo::DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        let (user, old_session) = visual.update(|_, cx| {
            let user = stores.auth.read(cx).user.clone().unwrap();
            let session = composer.read(cx).account_revision;
            stores.auth.update(cx, |a, cx| a.reset(cx));
            (user, session)
        });
        visual.run_until_parked();
        visual.update(|_, cx| stores.auth.update(cx, |a, cx| a.set_user(user, cx)));
        visual.run_until_parked();
        let tx = visual.update(|window, cx| {
            composer.update(cx, |view, cx| {
                let tx = pending(view, window, cx);
                // Even matching room, text and attempt id cannot override a session change.
                let previous = Attempt {
                    room: "c1".into(),
                    account: old_session,
                    id: view.attachment_revision,
                    caption: CAPTION.into(),
                };
                view.complete_image(previous, Some(message("old")), window, cx);
                assert!(view.sending && view.uploading_image());
                assert_eq!(view.text(cx), CAPTION);
                assert_eq!(view.alt_text(cx), ALT);
                assert!(stores.messages.read(cx).messages_for("c1").is_empty());
                tx
            })
        });
        tx.send(Ok(message("new"))).unwrap();
        visual.condition(&composer, |view, _| !view.sending).await;
        visual.update(|_, cx| {
            assert!(stores.prefs.read(cx).draft_for("c1").is_none());
            assert_eq!(stores.messages.read(cx).messages_for("c1")[0].id, "new");
        });
    }
}
