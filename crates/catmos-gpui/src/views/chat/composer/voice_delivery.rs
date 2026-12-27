//! Encoding is still cancellable. Once the engine owns the bytes, leaving
//! the chat dismisses the indicator but cannot recall an outgoing message.
use super::*;
use crate::audio::PreparedVoiceNote;
use catmos_desktop_core::Message;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VoiceDelivery {
    Preparing(u64),
    Sending(u64),
}

impl ComposerView {
    pub(super) fn reset_voice(&mut self, cx: &mut Context<Self>) {
        self._voice_poll_task = None;
        if let Some(recorder) = self.voice_recorder.take() {
            recorder.cancel();
        }
        self.voice_delivery = None;
        self.voice_rms_bars.clear();
        self.voice_elapsed_ms = 0;
        cx.notify();
    }

    pub fn cancel_voice_recording(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.voice_delivery, Some(VoiceDelivery::Sending(_))) {
            self.reset_voice(cx);
        }
    }

    pub(super) fn dismiss_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_voice_recording(cx);
        self.focus_input(window, cx);
    }

    pub fn stop_and_send_voice_recording(&mut self, cx: &mut Context<Self>) {
        if self.is_disabled(cx) || crate::demo::DemoMode::is_active(cx) {
            self.cancel_voice_recording(cx);
            return;
        }
        let Some(recorder) = self.voice_recorder.take() else {
            return;
        };
        self._voice_poll_task = None;
        let engine = AppStores::global(cx).engine.clone();
        self.prepare_voice(
            async move { recorder.stop_and_prepare().await.map_err(|e| e.to_string()) },
            move |room, note| async move {
                engine
                    .send_voice(
                        room,
                        note.opus_data,
                        note.duration_ms,
                        note.waveform,
                        Some(note.content_type),
                        None,
                    )
                    .await
            },
            cx,
        )
        .detach();
    }

    fn prepare_voice<F>(
        &mut self,
        prepare: impl Future<Output = Result<PreparedVoiceNote, String>> + Send + 'static,
        send: impl FnOnce(String, PreparedVoiceNote) -> F + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()>
    where
        F: Future<Output = Result<Message, String>> + Send + 'static,
    {
        let Some(room) = self.active_conversation_id.clone() else {
            return Task::ready(());
        };
        let account = self.account_revision;
        self.attachment_revision += 1;
        let id = self.attachment_revision;
        self.voice_delivery = Some(VoiceDelivery::Preparing(id));
        self.voice_rms_bars.clear();
        self.error = None;
        cx.notify();

        // Let local cleanup finish even on cancellation. Only the original
        // live composer may hand the result to the engine, even after A→B→A.
        let encoded = runtime::spawn(cx, prepare);
        cx.spawn(async move |this, cx| {
            let result = encoded.await.ok().and_then(Result::ok);
            let Ok(Some(delivery)) = this.update(cx, |view, cx| {
                if view.voice_delivery != Some(VoiceDelivery::Preparing(id)) {
                    return None;
                }
                if !view.accepts_send_result(account, cx)
                    || view.is_disabled(cx)
                    || view.active_conversation_id.as_ref() != Some(&room)
                    || AppStores::global(cx)
                        .conversations
                        .read(cx)
                        .selected()
                        .is_none()
                {
                    view.reset_voice(cx);
                    return None;
                }
                let Some(note) = result else {
                    view.reset_voice(cx);
                    view.error =
                        Some("Couldn’t prepare the voice message. Record it again.".into());
                    return None;
                };
                view.voice_delivery = Some(VoiceDelivery::Sending(id));
                cx.notify();
                Some(runtime::spawn(cx, send(room.clone(), note)))
            }) else {
                return;
            };
            let delivered = delivery.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |view, cx| {
                if !view.accepts_send_result(account, cx) {
                    return;
                }
                let active = view.voice_delivery == Some(VoiceDelivery::Sending(id));
                if active {
                    view.reset_voice(cx);
                }
                let stores = AppStores::global(cx).clone();
                if !stores
                    .conversations
                    .read(cx)
                    .items
                    .iter()
                    .any(|c| c.id == room)
                {
                    return;
                }
                if let Some(msg) = delivered.filter(|m| m.conversation_id == room) {
                    stores
                        .conversations
                        .update(cx, |c, cx| c.apply_incoming_message(&msg, true, cx));
                    stores
                        .messages
                        .update(cx, |m, cx| m.upsert_message(msg, cx));
                } else if active
                    && !view.is_disabled(cx)
                    && view.active_conversation_id.as_ref() == Some(&room)
                {
                    view.error = Some(
                        "Voice delivery unconfirmed. Check this chat before recording again."
                            .into(),
                    );
                }
            });
        })
    }

    pub(super) fn voice_progress(
        &self,
        delivery: VoiceDelivery,
        theme: &CatbirdTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = theme.colors;
        let can_cancel = matches!(delivery, VoiceDelivery::Preparing(_));
        let text = if can_cancel {
            "Preparing voice message…"
        } else {
            "Sending voice message…"
        };
        let hover = theme.hover_surface();
        div()
            .id("composer-voice-progress")
            .track_focus(&self.voice_focus)
            .mx_4()
            .mb_4()
            .mt_2()
            .px(theme.space_3())
            .py(theme.space_1())
            .rounded_2xl()
            .bg(c.bg_container_high)
            .flex()
            .items_center()
            .gap(theme.space_2())
            .min_h(theme.min_hit_target())
            .text_size(theme.font_size_caption())
            .text_color(c.text_primary)
            .child(catmos_icon(CatmosIcon::Mic, 17., c.accent))
            .child(
                div()
                    .id("voice-status")
                    .role(gpui::Role::Status)
                    .aria_label(text)
                    .min_w_0()
                    .flex_1()
                    .child(text),
            )
            .when(can_cancel, |bar| {
                bar.child(
                    div()
                        .id("composer-voice-cancel")
                        .debug_selector(|| "composer-voice-cancel".into())
                        .role(gpui::Role::Button)
                        .aria_label("Cancel voice message")
                        .aria_keyshortcuts("Escape")
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .min_h(theme.min_hit_target())
                        .px(theme.space_2())
                        .rounded_full()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .font_weight(FontWeight::MEDIUM)
                        .on_click(cx.listener(|this, _, window, cx| this.dismiss_voice(window, cx)))
                        .child("Cancel  Esc"),
                )
            })
            .into_any_element()
    }

    pub(crate) fn preview_voice(
        &mut self,
        sending: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::demo::DemoMode::is_active(cx) {
            self.set_text("See you at the trailhead!", window, cx);
            self.voice_delivery = Some(if sending {
                VoiceDelivery::Sending(0)
            } else {
                VoiceDelivery::Preparing(0)
            });
            self.voice_focus.focus(window, cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::composer_fixture;
    use super::*;
    use gpui::TestAppContext;
    use tokio::sync::oneshot;

    fn fake_note() -> PreparedVoiceNote {
        PreparedVoiceNote {
            opus_data: vec![1, 2],
            duration_ms: 500,
            waveform: vec![0.4],
            content_type: "audio/ogg; codecs=opus".into(),
        }
    }

    #[gpui::test]
    async fn delayed_encoding_cannot_send_after_cancel_or_context_change(cx: &mut TestAppContext) {
        let (_tmp, stores) = composer_fixture(cx);
        cx.update(|cx| cx.set_global(crate::demo::DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        visual.simulate_resize(gpui::size(px(320.), px(520.)));
        for action in ["escape", "click", "switch", "pause", "reset"] {
            let (tx, rx) = oneshot::channel();
            let (sent, called) = oneshot::channel();
            let task = visual.update(|window, cx| {
                window.activate_window();
                composer.update(cx, |view, cx| {
                    view.set_text("still drafting", window, cx);
                    let pending = view.prepare_voice(
                        async move {
                            rx.await.unwrap();
                            Ok(fake_note())
                        },
                        move |_, _| {
                            sent.send(()).unwrap();
                            async { Err("unexpected dispatch".into()) }
                        },
                        cx,
                    );
                    view.focus_input(window, cx);
                    pending
                })
            });
            visual.refresh().unwrap();
            let cancel = visual.debug_bounds("composer-voice-cancel").unwrap();
            assert!(cancel.right() <= px(320.));
            match action {
                "escape" | "click" => {
                    if action == "escape" {
                        visual.simulate_keystrokes("escape");
                    } else {
                        visual.simulate_click(cancel.center(), gpui::Modifiers::none());
                    }
                    visual.update(|window, cx| {
                        assert!(composer.read(cx).is_input_focused(window, cx));
                        assert_eq!(composer.read(cx).text(cx), "still drafting");
                    });
                }
                "switch" => {
                    for room in ["c2", "c1"] {
                        visual.update(|_, cx| {
                            stores
                                .conversations
                                .update(cx, |s, cx| s.select(Some(room.into()), cx))
                        });
                        visual.run_until_parked();
                    }
                }
                "pause" => {
                    visual.update(|_, cx| {
                        stores.quarantine.update(cx, |s, cx| {
                            s.set_quarantine(
                                "c1".into(),
                                catmos_desktop_core::QuarantineStateView {
                                    reason_tag: "fork_detected".into(),
                                    since_ms: 1_734_950_000_000,
                                    suspected_dids: vec![],
                                },
                                cx,
                            )
                        })
                    });
                    visual.run_until_parked();
                    visual.update(|_, cx| {
                        stores
                            .quarantine
                            .update(cx, |s, cx| s.clear_quarantine("c1", cx))
                    });
                }
                _ => {
                    visual.update(|_, cx| stores.auth.update(cx, |s, cx| s.reset(cx)));
                }
            }
            visual.run_until_parked();
            visual.update(|_, cx| assert!(composer.read(cx).voice_delivery.is_none()));
            tx.send(()).unwrap();
            task.await;
            assert!(called.await.is_err(), "unexpected dispatch after {action}");
        }
    }

    #[gpui::test]
    async fn handoff_removes_cancel_and_late_failure_leaves_the_new_attempt_alone(
        cx: &mut TestAppContext,
    ) {
        let (_tmp, stores) = composer_fixture(cx);
        cx.update(|cx| cx.set_global(crate::demo::DemoMode(true)));
        let (composer, visual) = cx.add_window_view(ComposerView::new);
        let (finish, held) = oneshot::channel();
        let old = visual.update(|_, cx| {
            composer.update(cx, |view, cx| {
                view.prepare_voice(
                    async { Ok(fake_note()) },
                    |room, note| {
                        assert_eq!(room, "c1");
                        assert_eq!(note.opus_data, [1, 2]);
                        async move {
                            held.await.unwrap();
                            Err("late private error".into())
                        }
                    },
                    cx,
                )
            })
        });
        visual
            .condition(&composer, |v, _| {
                matches!(v.voice_delivery, Some(VoiceDelivery::Sending(_)))
            })
            .await;
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("composer-voice-cancel").is_none());
        visual.update(|_, cx| {
            composer.update(cx, |view, cx| {
                view.cancel_voice_recording(cx);
                view.stop_and_send_voice_recording(cx);
                assert!(matches!(
                    view.voice_delivery,
                    Some(VoiceDelivery::Sending(_))
                ));
            });
            stores
                .conversations
                .update(cx, |s, cx| s.select(Some("c2".into()), cx));
        });
        visual.run_until_parked();
        let (tx, rx) = oneshot::channel();
        let current = visual.update(|_, cx| {
            composer.update(cx, |view, cx| {
                assert!(view.voice_delivery.is_none());
                view.prepare_voice(
                    async move {
                        rx.await.unwrap();
                        Err("local codec error".into())
                    },
                    |_, _| async { panic!("failed preparation cannot send") },
                    cx,
                )
            })
        });
        finish.send(()).unwrap();
        old.await;
        visual.update(|_, cx| {
            assert!(matches!(
                composer.read(cx).voice_delivery,
                Some(VoiceDelivery::Preparing(_))
            ));
            assert!(composer.read(cx).error.is_none());
        });
        tx.send(()).unwrap();
        current.await;
        visual.update(|_, cx| {
            assert!(composer.read(cx).voice_delivery.is_none());
            assert!(
                composer
                    .read(cx)
                    .error
                    .as_ref()
                    .unwrap()
                    .contains("prepare")
            );
        });
    }
}
