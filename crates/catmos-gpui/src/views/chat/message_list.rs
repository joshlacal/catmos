//! Virtualized reverse-chronological message timeline (`MessageListView`):
//! infinite scroll-up pagination (`before` cursor), unread divider, jump-to-bottom
//! pill, search-hit highlight & `scroll_to_message`, live typing indicator strip,
//! streaming 3B `GifEmbedView` viewport pool management, encrypted image decoding +
//! Lightbox modal (`Save As` + `Copy Image`), and seekable `VoicePlayer` dispatch.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::media::decode_image_to_bgra;
use catmos_desktop_core::media_gif::parse_gif_embed;
use catmos_desktop_core::media_voice::decode_voice_audio;
use catmos_desktop_core::{AudioAttachment, ImageAttachment, Message, ReactionEvent};
use chrono::DateTime;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FollowMode, FontWeight, InteractiveElement,
    IntoElement, ListAlignment, ListScrollEvent, ListState, ObjectFit, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, div,
    img, list, prelude::FluentBuilder as _, px,
};

use crate::assets::{CatmosIcon, catmos_icon};
use crate::audio::{AudioPlayerController, PlaybackSnapshot};
use crate::gif::{GifEmbedView, GifPlayerManager};
use crate::platform::clipboard;
use crate::runtime;
use crate::state::messages::DEFAULT_MESSAGE_PAGE_SIZE;
use crate::state::profiles::fetch_profiles_if_missing;
use crate::state::{ActiveModal, AppStores, ToastKind};
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{
    CachedChatImage, ChatImageCache, bgra_frame_to_render_image, format_date_separator_iso,
    local_calendar_date, transcode_to_png, with_alpha,
};
use crate::views::chat::message_bubble::{
    ClusterPosition, LightboxImage, MessageBubbleActions, MessageBubbleRenderProps,
    extract_bluesky_post_ref_str, folded_reaction_pills, parse_message_envelope,
    render_message_bubble_row,
};

mod find;

const CLUSTER_GAP_SECS: i64 = 300;
const PAGINATION_TRIGGER_INDEX: usize = 2;
const HIGHLIGHT_CLEAR_DURATION: Duration = Duration::from_secs(3);
const TYPING_ANIM_TICK: Duration = Duration::from_millis(320);
const TYPING_PRUNE_EVERY_TICKS: u8 = 3;

fn normalize_did(did: &str) -> String {
    let bare = did.split('#').next().unwrap_or(did).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

/// Virtual row item rendered by `MessageListView`'s `gpui::ListState`.
#[derive(Debug, Clone)]
pub enum MessageRowItem {
    LoadOlderButton {
        loading: bool,
    },
    DateSeparator {
        date_key: String,
        label: String,
    },
    UnreadDivider,
    Message {
        message: Box<Message>,
        cluster: ClusterPosition,
    },
}

impl MessageRowItem {
    fn row_key(&self) -> String {
        match self {
            Self::LoadOlderButton { .. } => "__load_older__".to_string(),
            Self::DateSeparator { date_key, .. } => format!("__date__:{date_key}"),
            Self::UnreadDivider => "__unread_divider__".to_string(),
            Self::Message { message, .. } => format!("msg:{}", message.id),
        }
    }

    fn layout_fingerprint_changed(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::LoadOlderButton { loading: a }, Self::LoadOlderButton { loading: b }) => a != b,
            (
                Self::DateSeparator {
                    date_key: ka,
                    label: la,
                },
                Self::DateSeparator {
                    date_key: kb,
                    label: lb,
                },
            ) => ka != kb || la != lb,
            (Self::UnreadDivider, Self::UnreadDivider) => false,
            (
                Self::Message {
                    message: a,
                    cluster: ca,
                },
                Self::Message {
                    message: b,
                    cluster: cb,
                },
            ) => {
                ca != cb
                    || a.content != b.content
                    || a.is_own != b.is_own
                    || a.sender_did != b.sender_did
                    || a.message_type != b.message_type
                    || a.status != b.status
                    || a.timestamp != b.timestamp
                    || a.reactions != b.reactions
                    || a.image.as_ref().map(|image| &image.alt_text)
                        != b.image.as_ref().map(|image| &image.alt_text)
                    || a.audio
                        .as_ref()
                        .or(a.audio_attachment.as_ref())
                        .map(|voice| &voice.transcript)
                        != b.audio
                            .as_ref()
                            .or(b.audio_attachment.as_ref())
                            .map(|voice| &voice.transcript)
                    || a.embed != b.embed
            }
            _ => true,
        }
    }
}

/// Computes `(old_range, new_count)` minimal contiguous diff between two row slices
/// for `ListState::splice`, preserving GPUI's scroll anchor across prepends/appends.
fn compute_row_splice_diff(
    old_rows: &[MessageRowItem],
    new_rows: &[MessageRowItem],
) -> Option<(std::ops::Range<usize>, usize)> {
    let old_keys: Vec<String> = old_rows.iter().map(MessageRowItem::row_key).collect();
    let new_keys: Vec<String> = new_rows.iter().map(MessageRowItem::row_key).collect();

    if old_keys == new_keys {
        return None;
    }

    let min_len = old_keys.len().min(new_keys.len());
    let mut prefix = 0usize;
    while prefix < min_len && old_keys[prefix] == new_keys[prefix] {
        prefix += 1;
    }

    let max_suffix = min_len - prefix;
    let mut suffix = 0usize;
    while suffix < max_suffix
        && old_keys[old_keys.len() - 1 - suffix] == new_keys[new_keys.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let old_end = old_keys.len() - suffix;
    let new_mid_len = new_keys.len() - prefix - suffix;
    Some((prefix..old_end, new_mid_len))
}

fn within_cluster_window(prev: &Message, next: &Message) -> bool {
    if prev.message_type == "system"
        || prev.message_type == "event"
        || next.message_type == "system"
        || next.message_type == "event"
    {
        return false;
    }
    if normalize_did(&prev.sender_did) != normalize_did(&next.sender_did) {
        return false;
    }
    // Never cluster across calendar-day date separators.
    if local_calendar_date(&prev.timestamp) != local_calendar_date(&next.timestamp) {
        return false;
    }
    let (Ok(t1), Ok(t2)) = (
        DateTime::parse_from_rfc3339(&prev.timestamp),
        DateTime::parse_from_rfc3339(&next.timestamp),
    ) else {
        return true;
    };
    (t2 - t1).num_seconds().abs() <= CLUSTER_GAP_SECS
}

/// Computes cluster positions (`Single`, `First`, `Middle`, `Last`) for chronological messages.
pub fn compute_cluster_positions(messages: &[Message]) -> Vec<ClusterPosition> {
    cluster_positions_with_divider(messages, None)
}

fn cluster_positions_with_divider(
    messages: &[Message],
    divider: Option<&str>,
) -> Vec<ClusterPosition> {
    let mut same_prev = false;
    (0..messages.len())
        .map(|i| {
            let same_next = messages.get(i + 1).is_some_and(|next| {
                Some(next.id.as_str()) != divider && within_cluster_window(&messages[i], next)
            });
            let position = match (same_prev, same_next) {
                (false, false) => ClusterPosition::Single,
                (false, true) => ClusterPosition::First,
                (true, true) => ClusterPosition::Middle,
                (true, false) => ClusterPosition::Last,
            };
            same_prev = same_next;
            position
        })
        .collect()
}

/// Virtualized reverse-chronological message timeline view.
pub struct MessageListView {
    list_state: ListState,
    find: Option<find::FindSession>,
    rows: Vec<MessageRowItem>,
    active_conversation_id: Option<String>,
    unread_divider_before_id: HashMap<String, String>,
    revealed_message: Option<String>,
    /// Channel messages from locally blocked Bluesky accounts explicitly revealed by the user.
    revealed_blocked_messages: HashSet<String>,
    reply_origin: Option<(String, bool)>,
    is_near_bottom: bool,
    new_messages_while_scrolled: u32,
    loading_older: bool,
    open_reaction_picker_msg_id: Option<String>,
    open_context_menu_msg_id: Option<String>,
    active_lightbox: Option<LightboxImage>,
    lightbox_status: Option<String>,
    media_cache: ChatImageCache,
    gif_views: HashMap<String, Entity<GifEmbedView>>,
    voice_loading_blobs: HashSet<String>,
    voice_errors: HashMap<String, String>,
    typing_anim_phase: u8,
    typing_tick_count: u8,
    _highlight_clear_task: Option<Task<()>>,
    _typing_prune_task: Option<Task<()>>,
    _audio_progress_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MessageListView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let media_cache = ChatImageCache::global_or_init(cx);
        let _gif_mgr = GifPlayerManager::global_or_init(cx);
        let stores = AppStores::global(cx).clone();

        let list_state = ListState::new(0, ListAlignment::Bottom, px(400.0));
        list_state.set_follow_mode(FollowMode::Tail);

        let weak_scroll = cx.weak_entity();
        list_state.set_scroll_handler(move |event: &ListScrollEvent, window, cx| {
            let _ = weak_scroll.update(cx, |this, cx| {
                this.handle_scroll_event(event, window, cx);
            });
        });

        let convos_sub = cx.observe_in(&stores.conversations, window, |this, _, window, cx| {
            this.sync_conversation_and_rows(window, cx);
        });
        let msgs_sub = cx.observe_in(&stores.messages, window, |this, _, window, cx| {
            this.sync_conversation_and_rows(window, cx);
            this.maybe_follow_store_highlight(cx);
        });
        let typing_sub = cx.observe(&stores.typing, |this, _, cx| {
            this.ensure_typing_prune_task(cx);
            cx.notify();
        });
        let profiles_sub = cx.observe(&stores.profiles, |_, _, cx| cx.notify());
        let workspaces_sub = cx.observe(&stores.workspaces, |_, _, cx| cx.notify());
        let mut account = stores.auth.read(cx).current_did().map(str::to_owned);
        let auth_sub = cx.observe(&stores.auth, move |this, auth, cx| {
            let current = auth.read(cx).current_did();
            if current != account.as_deref() {
                account = current.map(str::to_owned);
                this.find = None;
                this.reply_origin = None;
                this.revealed_blocked_messages.clear();
            }
            cx.notify();
        });
        let release_in_sub = cx.on_release_in(window, |this, window, _cx| {
            this.gif_views.clear();
            if let Some(lb) = this.active_lightbox.take() {
                let _ = window.drop_image(lb.render_image);
            }
        });

        let audio_progress_task = cx
            .try_global::<AudioPlayerController>()
            .cloned()
            .map(|controller| controller.spawn_progress_notifier(cx));

        let mut view = Self {
            list_state,
            find: None,
            rows: Vec::new(),
            active_conversation_id: None,
            unread_divider_before_id: HashMap::new(),
            revealed_message: None,
            revealed_blocked_messages: HashSet::new(),
            reply_origin: None,
            is_near_bottom: true,
            new_messages_while_scrolled: 0,
            loading_older: false,
            open_reaction_picker_msg_id: None,
            open_context_menu_msg_id: None,
            active_lightbox: None,
            lightbox_status: None,
            media_cache,
            gif_views: HashMap::new(),
            voice_loading_blobs: HashSet::new(),
            voice_errors: HashMap::new(),
            typing_anim_phase: 0,
            typing_tick_count: 0,
            _highlight_clear_task: None,
            _typing_prune_task: None,
            _audio_progress_task: audio_progress_task,
            _subscriptions: vec![
                convos_sub,
                msgs_sub,
                typing_sub,
                profiles_sub,
                workspaces_sub,
                auth_sub,
                release_in_sub,
            ],
        };
        view.sync_conversation_and_rows(window, cx);
        view.ensure_typing_prune_task(cx);
        view
    }

    pub fn rows(&self) -> &[MessageRowItem] {
        &self.rows
    }

    pub fn is_following_tail(&self) -> bool {
        self.list_state.is_following_tail()
    }

    pub fn logical_scroll_top(&self) -> gpui::ListOffset {
        self.list_state.logical_scroll_top()
    }

    pub fn is_near_bottom(&self) -> bool {
        self.is_near_bottom
    }

    pub fn is_loading_older(&self) -> bool {
        self.loading_older
    }

    pub fn active_lightbox(&self) -> Option<&LightboxImage> {
        self.active_lightbox.as_ref()
    }

    pub fn open_reaction_picker_for(&self) -> Option<&str> {
        self.open_reaction_picker_msg_id.as_deref()
    }

    pub fn gif_view_count(&self) -> usize {
        self.gif_views.len()
    }

    pub fn is_blocked_message_revealed(&self, message_id: &str) -> bool {
        self.revealed_blocked_messages.contains(message_id)
    }

    pub fn toggle_blocked_message_reveal(&mut self, message_id: String, cx: &mut Context<Self>) {
        if !self.revealed_blocked_messages.remove(&message_id) {
            self.revealed_blocked_messages.insert(message_id);
        }
        cx.notify();
    }

    /// Sets a synthetic unread divider before `message_id` (also useful in tests).
    pub fn set_unread_divider_before(
        &mut self,
        conversation_id: String,
        message_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unread_divider_before_id
            .insert(conversation_id, message_id);
        self.sync_conversation_and_rows(window, cx);
    }

    /// Formats the active typing indicator strip text for the currently selected conversation.
    pub fn typing_indicator_text(&self, cx: &App) -> Option<String> {
        let convo_id = self.active_conversation_id.as_deref()?;
        let stores = AppStores::global(cx);
        let own_norm = stores.auth.read(cx).current_did().map(normalize_did);
        let profiles = stores.profiles.read(cx);

        let typers: Vec<String> = stores
            .typing
            .read(cx)
            .active_typers(convo_id)
            .into_iter()
            .filter(|did| own_norm.as_deref() != Some(normalize_did(did).as_str()))
            .map(|did| profiles.display_label(&did))
            .collect();

        match typers.len() {
            0 => None,
            1 => Some(format!("{} is typing…", typers[0])),
            2 => Some(format!("{} and {} are typing…", typers[0], typers[1])),
            n => Some(format!("{n} people are typing…")),
        }
    }

    /// Highlights `message_id` and scrolls the virtualized list to reveal it.
    pub fn scroll_to_message(&mut self, message_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(row_idx) = self.rows.iter().position(|row| {
            matches!(row, MessageRowItem::Message { message, .. } if message.id == message_id)
        }) else {
            return false;
        };

        // Only a successful jump supersedes the current search or return point.
        self.find = None;
        self.reply_origin = None;
        self.is_near_bottom = false;
        self.list_state.pause_following_tail();
        self.list_state.scroll_to_reveal_item(row_idx);
        let target = message_id.to_string();
        self.revealed_message = Some(target.clone());
        let messages = AppStores::global(cx).messages.clone();
        messages.update(cx, |m, cx| m.set_highlight(Some(target.clone()), cx));

        self._highlight_clear_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor()
                .timer(HIGHLIGHT_CLEAR_DURATION)
                .await;
            cx.update(|cx| {
                let messages = AppStores::global(cx).messages.clone();
                if messages.read(cx).highlight_message_id.as_deref() == Some(target.as_str()) {
                    messages.update(cx, |m, cx| m.set_highlight(None, cx));
                }
            });
        }));
        cx.notify();
        true
    }

    fn follow_quote(&mut self, origin: &str, target: &str, cx: &mut Context<Self>) {
        let following = self.list_state.is_following_tail();
        if self.scroll_to_message(target, cx) {
            self.reply_origin = Some((origin.to_owned(), following));
        } else {
            AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                ui.push_toast(
                    "Original message isn’t loaded in this chat.",
                    ToastKind::Info,
                    cx,
                );
            });
        }
    }

    fn back_to_reply(&mut self, cx: &mut Context<Self>) {
        let Some((origin, following)) = self.reply_origin.take() else {
            return;
        };
        if !self.scroll_to_message(&origin, cx) {
            AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                ui.push_toast("Reply is no longer available.", ToastKind::Info, cx);
            });
            cx.notify();
        } else if following && self.new_messages_while_scrolled == 0 {
            self.jump_to_bottom(cx);
        }
    }

    pub fn jump_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.reply_origin = None;
        self.is_near_bottom = true;
        self.new_messages_while_scrolled = 0;
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        cx.notify();
    }

    /// Requests the next older page using the oldest cached message's `sequence_number` cursor.
    pub fn load_older_messages(&mut self, cx: &mut Context<Self>) {
        let Some(convo_id) = self.active_conversation_id.clone() else {
            return;
        };
        let stores = AppStores::global(cx).clone();
        let msgs_store = stores.messages.read(cx);
        if self.loading_older || !msgs_store.has_more(&convo_id) || msgs_store.is_loading(&convo_id)
        {
            return;
        }
        let before_seq_num = msgs_store
            .messages_for(&convo_id)
            .first()
            .filter(|m| m.sequence_number > 0)
            .map(|m| m.sequence_number);
        let is_channel = stores
            .conversations
            .read(cx)
            .items
            .iter()
            .find(|c| c.id == convo_id)
            .is_some_and(|c| stores.workspaces.read(cx).is_channel_conversation(c));
        let Some(before_cursor) = before_seq_num.map(|seq| seq.to_string()) else {
            if is_channel {
                crate::state::workspaces::load_channel_scrollback_page(convo_id, None, cx);
            }
            return;
        };

        self.loading_older = true;
        cx.notify();

        let engine = stores.engine.clone();
        let messages_entity = stores.messages.clone();
        let cid_req = convo_id.clone();
        let task = runtime::spawn(cx, async move {
            let local_older = engine
                .get_messages(cid_req.clone(), Some(before_cursor), Some(false))
                .await?;
            if is_channel && local_older.is_empty() {
                match engine
                    .fetch_channel_scrollback_page(cid_req, before_seq_num, None, None, Some(50))
                    .await
                {
                    Ok((archived_msgs, page)) => {
                        return Ok::<_, String>((archived_msgs, Some(page)));
                    }
                    Err(_) => return Ok::<_, String>((local_older, None)),
                }
            }
            Ok::<_, String>((local_older, None))
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.loading_older = false;
                match outcome {
                    Ok(Ok((older, scrollback_page))) => {
                        let has_more = scrollback_page
                            .as_ref()
                            .map(|p| p.has_more)
                            .unwrap_or_else(|| older.len() >= DEFAULT_MESSAGE_PAGE_SIZE);
                        if let Some(page) = scrollback_page {
                            let status =
                                crate::state::workspaces::ChannelScrollbackStatus::from_page(&page);
                            AppStores::global(cx)
                                .workspaces
                                .clone()
                                .update(cx, |ws, cx| {
                                    ws.set_channel_scrollback_status(convo_id.clone(), status, cx);
                                });
                        }
                        messages_entity.update(cx, |store, cx| {
                            store.prepend_older_messages(&convo_id, older, has_more, cx);
                        });
                    }
                    Ok(Err(err)) => {
                        let friendly = catmos_desktop_core::format_channel_error_for_display(&err);
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| {
                            u.push_toast(
                                format!("Could not load older messages: {friendly}"),
                                ToastKind::Error,
                                cx,
                            );
                        });
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_reaction(&mut self, message_id: &str, emoji: &str, cx: &mut Context<Self>) {
        let Some(convo_id) = self.active_conversation_id.clone() else {
            return;
        };
        let stores = AppStores::global(cx).clone();
        let Some(own_did) = stores.auth.read(cx).current_did().map(normalize_did) else {
            return;
        };

        let already_reacted = stores
            .messages
            .read(cx)
            .messages_for(&convo_id)
            .iter()
            .find(|m| m.id == message_id)
            .is_some_and(|msg| {
                folded_reaction_pills(msg, Some(&own_did))
                    .iter()
                    .any(|p| p.emoji == emoji && p.own_reacted)
            });

        let action = if already_reacted { "remove" } else { "add" };
        let optimistic = ReactionEvent {
            conversation_id: convo_id.clone(),
            message_id: message_id.to_string(),
            sender_did: own_did.clone(),
            emoji: emoji.to_string(),
            action: action.to_string(),
        };
        stores
            .messages
            .update(cx, |m, cx| m.apply_reaction_event(&optimistic, cx));

        if self.open_reaction_picker_msg_id.as_deref() == Some(message_id) {
            self.open_reaction_picker_msg_id = None;
        }
        cx.notify();

        let engine = stores.engine.clone();
        let messages_entity = stores.messages.clone();
        let ui_entity = stores.ui.clone();
        let msg_id_owned = message_id.to_string();
        let emoji_owned = emoji.to_string();
        let action_owned = action.to_string();
        let revert_action = if already_reacted { "add" } else { "remove" }.to_string();

        let task = runtime::spawn(cx, async move {
            engine
                .send_reaction(
                    convo_id.clone(),
                    msg_id_owned.clone(),
                    emoji_owned.clone(),
                    action_owned,
                )
                .await
                .map_err(|err| (convo_id, msg_id_owned, emoji_owned, err))
        });

        cx.spawn(async move |_this, cx| {
            if let Ok(Err((cid, mid, em, err))) = task.await {
                cx.update(|cx| {
                    messages_entity.update(cx, |m, cx| {
                        m.apply_reaction_event(
                            &ReactionEvent {
                                conversation_id: cid,
                                message_id: mid,
                                sender_did: own_did,
                                emoji: em,
                                action: revert_action,
                            },
                            cx,
                        );
                    });
                    ui_entity.update(cx, |u, cx| {
                        u.push_toast(format!("Reaction failed: {err}"), ToastKind::Error, cx);
                    });
                });
            }
        })
        .detach();
    }

    pub fn trigger_voice_play_or_pause(&mut self, audio: AudioAttachment, cx: &mut Context<Self>) {
        let Some(controller) = cx.try_global::<AudioPlayerController>().cloned() else {
            self.voice_errors.insert(
                audio.blob_id,
                "Audio playback controller is unavailable.".to_string(),
            );
            cx.notify();
            return;
        };

        let snapshot = controller.snapshot();
        if snapshot.active_blob_id.as_deref() == Some(audio.blob_id.as_str()) {
            controller.toggle_pause();
            cx.notify();
            return;
        }

        if controller.is_cached(&audio.blob_id) {
            match controller.play_cached(&audio.blob_id) {
                Ok(true) => {
                    self.voice_errors.remove(&audio.blob_id);
                    cx.notify();
                    return;
                }
                Ok(false) => {}
                Err(err) => {
                    self.voice_errors.insert(audio.blob_id, err.to_string());
                    cx.notify();
                    return;
                }
            }
        }

        if !self.voice_loading_blobs.insert(audio.blob_id.clone()) {
            return;
        }
        self.voice_errors.remove(&audio.blob_id);
        cx.notify();

        let engine = AppStores::global(cx).engine.clone();
        let blob_id = audio.blob_id.clone();
        let content_type = audio.content_type.clone();
        let key = if audio.key.is_empty() {
            None
        } else {
            Some(audio.key.clone())
        };
        let iv = if audio.iv.is_empty() {
            None
        } else {
            Some(audio.iv.clone())
        };
        let key_b64 = if audio.key_b64.is_empty() {
            None
        } else {
            Some(audio.key_b64.clone())
        };
        let iv_b64 = if audio.iv_b64.is_empty() {
            None
        } else {
            Some(audio.iv_b64.clone())
        };
        let sha256 = audio.sha256.clone();
        let declared_size = Some(audio.size);

        let blob_id_task = blob_id.clone();
        let task = runtime::spawn(cx, async move {
            let plaintext = engine
                .fetch_and_decrypt_blob(
                    blob_id_task,
                    key,
                    iv,
                    key_b64,
                    iv_b64,
                    sha256,
                    declared_size,
                )
                .await?;
            tokio::task::spawn_blocking(move || {
                decode_voice_audio(&plaintext, Some(&content_type)).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("Audio decode join error: {e}"))?
        });

        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                view.voice_loading_blobs.remove(&blob_id);
                match outcome {
                    Ok(Ok(decoded)) => {
                        if let Err(err) = controller.load_and_play(blob_id.clone(), decoded) {
                            view.voice_errors.insert(blob_id, err.to_string());
                        } else {
                            view.voice_errors.remove(&blob_id);
                        }
                    }
                    Ok(Err(err)) => {
                        view.voice_errors.insert(blob_id, err);
                    }
                    Err(join_err) => {
                        view.voice_errors
                            .insert(blob_id, format!("Voice load cancelled: {join_err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn seek_voice(&mut self, blob_id: &str, ratio: f32, cx: &mut Context<Self>) {
        if let Some(controller) = cx.try_global::<AudioPlayerController>() {
            controller.seek_ratio_for(blob_id, ratio.clamp(0.0, 1.0));
            cx.notify();
        }
    }

    pub fn open_lightbox(&mut self, image: LightboxImage, cx: &mut Context<Self>) {
        self.active_lightbox = Some(image);
        self.lightbox_status = None;
        cx.notify();
    }

    pub fn close_lightbox(&mut self, cx: &mut Context<Self>) {
        self.active_lightbox = None;
        self.lightbox_status = None;
        cx.notify();
    }

    pub fn copy_lightbox_image(&mut self, cx: &mut Context<Self>) {
        let Some(lb) = self.active_lightbox.as_ref() else {
            return;
        };
        let status = match transcode_to_png(&lb.raw_bytes)
            .and_then(|png| clipboard::copy_image_bytes(cx, png))
        {
            Ok(()) => "Copied image to clipboard.".to_string(),
            Err(err) => format!("Could not copy image: {err}"),
        };
        self.lightbox_status = Some(status);
        cx.notify();
    }

    pub fn save_lightbox_image_as(&mut self, cx: &mut Context<Self>) {
        let Some(lb) = self.active_lightbox.as_ref() else {
            return;
        };
        let ext = match lb.content_type.as_str() {
            "image/png" => "png",
            "image/jpeg" | "image/jpg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => "png",
        };
        let suggested = format!(
            "catmos-image-{}.{ext}",
            &lb.blob_id[..lb.blob_id.len().min(8)]
        );
        let raw_bytes = lb.raw_bytes.clone();
        let dir = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."));

        let rx = cx.prompt_for_new_path(&dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let status = match rx.await {
                Ok(Ok(Some(path))) => match std::fs::write(&path, &raw_bytes) {
                    Ok(()) => format!("Saved image to {}.", path.display()),
                    Err(err) => format!("Could not save image: {err}"),
                },
                Ok(Ok(None)) => "Save cancelled.".to_string(),
                Ok(Err(err)) => format!("Could not open save dialog: {err}"),
                Err(_) => "Save dialog closed.".to_string(),
            };
            let _ = this.update(cx, |view, cx| {
                view.lightbox_status = Some(status);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn report_message(&mut self, sender_did: String, cx: &mut Context<Self>) {
        let Some(convo_id) = self.active_conversation_id.clone() else {
            return;
        };
        self.open_context_menu_msg_id = None;
        let stores = AppStores::global(cx).clone();
        let engine = stores.engine.clone();
        let ui = stores.ui.clone();
        let task = runtime::spawn(cx, async move {
            engine
                .report_spam(convo_id, sender_did, Some("user_reported".to_string()))
                .await
        });
        cx.spawn(async move |_this, cx| {
            let outcome = task.await;
            cx.update(|cx| {
                ui.update(cx, |u, cx| match outcome {
                    Ok(Ok(())) => {
                        u.push_toast("Report submitted.", ToastKind::Success, cx);
                    }
                    Ok(Err(err)) => {
                        u.push_toast(format!("Report failed: {err}"), ToastKind::Error, cx);
                    }
                    Err(_) => {}
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn handle_scroll_event(
        &mut self,
        event: &ListScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let total = self.rows.len();
        let near_bottom = total == 0
            || event.is_following_tail
            || event.visible_range.end >= total.saturating_sub(1);
        if self.is_near_bottom != near_bottom {
            self.is_near_bottom = near_bottom;
            if near_bottom {
                self.new_messages_while_scrolled = 0;
            }
            cx.notify();
        }

        // Update GIF viewport visibility for VRAM & active decoder cap (<= 6).
        let visible_ids: HashSet<String> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(idx, _)| event.visible_range.contains(idx))
            .filter_map(|(_, row)| match row {
                MessageRowItem::Message { message, .. } => Some(message.id.clone()),
                _ => None,
            })
            .collect();

        for (msg_id, gif_entity) in &self.gif_views {
            let in_vp = visible_ids.contains(msg_id);
            gif_entity.update(cx, |gif, cx| {
                gif.set_in_viewport(in_vp, window, cx);
            });
        }

        // Infinite scroll-up pagination when scrolled near the top of the list.
        if self.find.is_none()
            && event.is_scrolled
            && event.visible_range.start <= PAGINATION_TRIGGER_INDEX
        {
            self.load_older_messages(cx);
        }
    }

    fn sync_conversation_and_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stores = AppStores::global(cx).clone();
        let selected_id = stores.conversations.read(cx).selected_id.clone();
        let conversation_switched = selected_id != self.active_conversation_id;

        if conversation_switched {
            self.find = None;
            self.reply_origin = None;
            self.active_conversation_id = selected_id.clone();
            self.is_near_bottom = true;
            self.new_messages_while_scrolled = 0;
            self.loading_older = false;
            self.open_reaction_picker_msg_id = None;
            self.open_context_menu_msg_id = None;
            self.active_lightbox = None;
            self.lightbox_status = None;
            self.gif_views.clear();
            self.list_state.set_follow_mode(FollowMode::Tail);

            if let Some(cid) = selected_id.as_deref()
                && !self.unread_divider_before_id.contains_key(cid)
            {
                let unread = stores
                    .conversations
                    .read(cx)
                    .items
                    .iter()
                    .find(|c| c.id == cid)
                    .map(|c| c.unread_count as usize)
                    .unwrap_or(0);
                let msgs = stores.messages.read(cx).messages_for(cid);
                if unread > 0 && !msgs.is_empty() {
                    let first_unread_idx = msgs.len().saturating_sub(unread);
                    if let Some(first_unread) = msgs.get(first_unread_idx) {
                        self.unread_divider_before_id
                            .insert(cid.to_string(), first_unread.id.clone());
                    }
                }
            }
        }

        let Some(cid) = self.active_conversation_id.clone() else {
            if !self.rows.is_empty() || conversation_switched {
                self.rows.clear();
                self.list_state.reset(0);
            }
            cx.notify();
            return;
        };

        let msgs_store = stores.messages.read(cx);
        let msgs: Vec<Message> = msgs_store.messages_for(&cid).to_vec();
        let has_more = msgs_store.has_more(&cid);
        let divider_target = self.unread_divider_before_id.get(&cid).map(String::as_str);
        let clusters = cluster_positions_with_divider(&msgs, divider_target);
        let mut next_rows = Vec::with_capacity(msgs.len() + 4);
        if has_more {
            next_rows.push(MessageRowItem::LoadOlderButton {
                loading: self.loading_older,
            });
        }
        let mut last_date_key: Option<String> = None;
        for (message, cluster) in msgs.iter().cloned().zip(clusters) {
            if let Some((date_key, label)) = format_date_separator_iso(&message.timestamp)
                && last_date_key.as_deref() != Some(date_key.as_str())
            {
                last_date_key = Some(date_key.clone());
                next_rows.push(MessageRowItem::DateSeparator { date_key, label });
            }
            if divider_target == Some(message.id.as_str()) {
                next_rows.push(MessageRowItem::UnreadDivider);
            }
            next_rows.push(MessageRowItem::Message {
                message: Box::new(message),
                cluster,
            });
        }

        // Retain GIF views only for messages still present in the timeline.
        let present_ids: HashSet<String> = msgs.iter().map(|m| m.id.clone()).collect();
        self.gif_views.retain(|id, _| present_ids.contains(id));

        // Lazily create GifEmbedView entities for GIF embeds and hydrate profiles/media.
        let mut profile_dids = Vec::new();
        for msg in &msgs {
            if !msg.sender_did.is_empty() {
                profile_dids.push(msg.sender_did.clone());
            }
            if let Some(embed) = msg.embed.as_ref()
                && let Some(gif_info) = parse_gif_embed(embed)
                && !self.gif_views.contains_key(&msg.id)
            {
                let entity = cx.new(|cx| GifEmbedView::new(gif_info, window, cx));
                self.gif_views.insert(msg.id.clone(), entity);
            }
            if let Some(img_att) = msg.image.as_ref() {
                self.ensure_image_loaded(img_att.clone(), window, cx);
            }
            let parsed = parse_message_envelope(&msg.content);
            if let Some(bsky_ref) = extract_bluesky_post_ref_str(msg, &parsed.text) {
                self.ensure_bsky_post_loaded(bsky_ref, cx);
            }
        }
        if !profile_dids.is_empty() && stores.auth.read(cx).is_authenticated() {
            fetch_profiles_if_missing(profile_dids, cx);
        }

        // A page of older history can grow the list while inspecting a quote.
        // Count only arrivals after the previous tail, even in a mixed update.
        if !self.is_near_bottom
            && let Some(last_id) = self.rows.iter().rev().find_map(|row| match row {
                MessageRowItem::Message { message, .. } => Some(&message.id),
                _ => None,
            })
            && let Some(arrivals) = msgs.iter().rev().position(|msg| &msg.id == last_id)
        {
            self.new_messages_while_scrolled = self
                .new_messages_while_scrolled
                .saturating_add(arrivals as u32);
        }

        // Preserve scroll anchor & follow state within the same conversation:
        // only call `ListState::reset` on conversation switch or empty <-> non-empty transitions.
        let prev_empty = self.rows.is_empty();
        let next_empty = next_rows.is_empty();
        let rows_changed = if conversation_switched || prev_empty != next_empty {
            self.rows = next_rows;
            self.list_state.reset(self.rows.len());
            true
        } else if let Some((old_range, new_count)) = compute_row_splice_diff(&self.rows, &next_rows)
        {
            // A prepend can turn the old first bubble into a continuation.
            // Its key survives the splice, but the sender row no longer does.
            let first_retained = old_range.start + new_count;
            let remeasure = self
                .rows
                .get(old_range.end)
                .zip(next_rows.get(first_retained))
                .is_some_and(|(old, new)| old.layout_fingerprint_changed(new));
            self.rows = next_rows;
            self.list_state.splice(old_range, new_count);
            if remeasure {
                self.list_state
                    .remeasure_items(first_retained..first_retained + 1);
            }
            true
        } else {
            let changed_indices: Vec<usize> = self
                .rows
                .iter()
                .zip(next_rows.iter())
                .enumerate()
                .filter_map(|(i, (old, new))| old.layout_fingerprint_changed(new).then_some(i))
                .collect();
            self.rows = next_rows;
            for &idx in &changed_indices {
                self.list_state.remeasure_items(idx..idx + 1);
            }
            !changed_indices.is_empty()
        };
        if rows_changed {
            self.refresh_find(false, cx);
        }
        if conversation_switched {
            self.ensure_typing_prune_task(cx);
        }
        cx.notify();
    }

    fn maybe_follow_store_highlight(&mut self, cx: &mut Context<Self>) {
        let target = AppStores::global(cx)
            .messages
            .read(cx)
            .highlight_message_id
            .clone();
        // The list publishes highlights too. Replaying its own jump would discard
        // the return point, and unrelated store notifications would steal scroll.
        // Retry externally requested jumps when their rows finish loading.
        match target {
            None => self.revealed_message = None,
            Some(id) if self.revealed_message.as_ref() != Some(&id) => {
                self.scroll_to_message(&id, cx);
            }
            _ => {}
        }
    }

    fn ensure_typing_prune_task(&mut self, cx: &mut Context<Self>) {
        if self.typing_indicator_text(cx).is_none() {
            self._typing_prune_task = None;
            self.typing_anim_phase = 0;
            self.typing_tick_count = 0;
            return;
        }
        if self._typing_prune_task.is_some() {
            return;
        }
        self._typing_prune_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TYPING_ANIM_TICK).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        view.typing_anim_phase = view.typing_anim_phase.wrapping_add(1);
                        view.typing_tick_count = view.typing_tick_count.wrapping_add(1);
                        if view.typing_tick_count % TYPING_PRUNE_EVERY_TICKS == 0 {
                            let typing = AppStores::global(cx).typing.clone();
                            typing.update(cx, |t, cx| {
                                t.prune_expired(cx);
                            });
                        }
                        let active = view.typing_indicator_text(cx).is_some();
                        if !active {
                            view._typing_prune_task = None;
                            view.typing_anim_phase = 0;
                            view.typing_tick_count = 0;
                        }
                        cx.notify();
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn ensure_image_loaded(
        &self,
        attachment: ImageAttachment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.media_cache.claim_image_fetch(&attachment.blob_id) {
            return;
        }
        // Seeded photos are strictly local, including after cache eviction.
        if crate::demo::DemoMode::is_active(cx) {
            self.media_cache
                .mark_image_failed(attachment.blob_id, "Demo photo unavailable".to_owned());
            return;
        }
        let engine = AppStores::global(cx).engine.clone();
        let cache = self.media_cache.clone();
        let blob_id = attachment.blob_id.clone();
        let content_type = attachment.content_type.clone();
        let key_b64 = attachment.key_b64.clone();
        let iv_b64 = attachment.iv_b64.clone();
        let sha256 = attachment.sha256.clone();
        let declared_size = Some(attachment.size as u64);

        let blob_id_task = blob_id.clone();
        let task = runtime::spawn(cx, async move {
            let raw_bytes = engine
                .fetch_and_decrypt_blob(
                    blob_id_task,
                    None,
                    None,
                    Some(key_b64),
                    Some(iv_b64),
                    sha256,
                    declared_size,
                )
                .await?;
            let bytes_for_decode = raw_bytes.clone();
            let frame = tokio::task::spawn_blocking(move || {
                decode_image_to_bgra(&bytes_for_decode).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("Image decode join error: {e}"))??;
            let byte_size = frame.bgra.len();
            let width = frame.width;
            let height = frame.height;
            let render_image = bgra_frame_to_render_image(frame)
                .ok_or_else(|| "Invalid decoded image dimensions".to_string())?;
            Ok::<CachedChatImage, String>(CachedChatImage {
                render_image,
                raw_bytes,
                content_type,
                width,
                height,
                byte_size,
            })
        });

        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = cx.update(|window, cx| {
                match outcome {
                    Ok(Ok(cached)) => {
                        let evicted = cache.insert_image(blob_id, cached);
                        for prev in evicted {
                            let _ = window.drop_image(prev);
                        }
                    }
                    Ok(Err(err)) => {
                        cache.mark_image_failed(blob_id, err);
                    }
                    Err(join_err) => {
                        cache.mark_image_failed(blob_id, format!("Decode cancelled: {join_err}"));
                    }
                }
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        })
        .detach();
    }

    fn ensure_bsky_post_loaded(&self, raw_ref: String, cx: &mut Context<Self>) {
        if !self.media_cache.claim_bsky_post_fetch(&raw_ref) {
            return;
        }
        let cache = self.media_cache.clone();
        let key = raw_ref.clone();
        let task = runtime::spawn(cx, async move { cache.fetch_bluesky_post(&key).await });
        let cache_store = self.media_cache.clone();
        cx.spawn(async move |this, cx| {
            match task.await {
                Ok(Ok(post)) => cache_store.insert_bsky_post(raw_ref, post),
                _ => cache_store.mark_bsky_post_failed(raw_ref),
            }
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else {
            return div().into_any_element();
        };
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let pill_bg = theme.floating_pill_bg();

        match row {
            MessageRowItem::LoadOlderButton { loading } => div()
                .id("message-list-load-older-row")
                .flex()
                .flex_row()
                .justify_center()
                .w_full()
                .py(theme.space_3())
                .child(
                    div()
                        .id("message-list-load-older-btn")
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .min_h(min_h)
                        .px(theme.space_4())
                        .rounded_full()
                        .bg(pill_bg)
                        .border_1()
                        .border_color(hairline)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.accent_text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.load_older_messages(cx);
                        }))
                        .when(loading, |el| {
                            el.child(catmos_icon(CatmosIcon::RefreshCw, 12.0, c.accent_text))
                        })
                        .child(if loading {
                            "Loading older messages…"
                        } else {
                            "Load older messages"
                        }),
                )
                .into_any_element(),

            MessageRowItem::DateSeparator { date_key, label } => div()
                .id(gpui::SharedString::from(format!(
                    "msg-date-{date_key}-{ix}"
                )))
                .flex()
                .flex_row()
                .items_center()
                .w_full()
                .gap(px(14.0))
                .px(theme.space_4())
                .pt(px(10.0))
                .pb(px(4.0))
                .child(div().flex_1().h(px(1.0)).bg(c.border_prominent))
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.text_secondary)
                        .child(label),
                )
                .child(div().flex_1().h(px(1.0)).bg(c.border_prominent))
                .into_any_element(),

            MessageRowItem::UnreadDivider => div()
                .id("message-list-unread-divider")
                .flex()
                .flex_row()
                .items_center()
                .gap(theme.space_3())
                .w_full()
                .px(theme.space_4())
                .py(px(8.0))
                .child(div().flex_1().h(px(1.0)).bg(with_alpha(c.accent, 0.32)))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(3.0))
                        .rounded_full()
                        .bg(theme.active_row_glass())
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c.accent_text)
                        .child("New messages"),
                )
                .child(div().flex_1().h(px(1.0)).bg(with_alpha(c.accent, 0.32)))
                .into_any_element(),

            MessageRowItem::Message { message, cluster } => {
                let message = *message;
                let stores = AppStores::global(cx);
                let is_group = stores
                    .conversations
                    .read(cx)
                    .selected()
                    .is_some_and(|convo| convo.is_group);
                let highlighted = match &self.find {
                    Some(find) => find.current_id(),
                    None => stores.messages.read(cx).highlight_message_id.as_deref(),
                } == Some(message.id.as_str());

                let compact_actions = stores
                    .ui
                    .read(cx)
                    .chat_layout(window.viewport_size().width.into(), true)
                    .conversation
                    < super::message_bubble::COMPACT_ACTIONS_BELOW;
                let is_own =
                    message.is_own.unwrap_or_else(|| {
                        stores.auth.read(cx).current_did().is_some_and(|did| {
                            normalize_did(did) == normalize_did(&message.sender_did)
                        })
                    });

                // Local Bluesky block collapsing for workspace `#channel` messages (`Spec §6.1`):
                // zero pairwise `getRelationships` calls; renders a compact placeholder with
                // `"Show hidden message"` reveal toggle.
                let is_channel_convo = stores
                    .conversations
                    .read(cx)
                    .selected()
                    .is_some_and(|convo| stores.workspaces.read(cx).is_channel_conversation(convo));
                let is_locally_blocked = !is_own
                    && !matches!(message.message_type.as_str(), "event" | "system")
                    && (message.collapsed_by_local_block
                        || (is_channel_convo
                            && stores
                                .workspaces
                                .read(cx)
                                .is_locally_blocked(&message.sender_did)));
                let is_revealed = self.revealed_blocked_messages.contains(&message.id);
                if is_locally_blocked && !is_revealed {
                    let msg_id_for_reveal = message.id.clone();
                    let hover_bg = theme.hover_surface();
                    let hairline = theme.hairline_subtle();
                    let collapsed_id = format!("blocked-message-collapsed-{}", message.id);
                    let reveal_id = format!("blocked-message-reveal-{}", message.id);
                    return div()
                        .id(SharedString::from(collapsed_id.clone()))
                        .debug_selector(move || collapsed_id.clone())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_3())
                        .w_full()
                        .px(theme.space_4())
                        .py(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(theme.space_3())
                                .px(theme.space_3())
                                .py(px(8.0))
                                .rounded(theme.radius_md())
                                .bg(theme.floating_pill_bg())
                                .border_1()
                                .border_color(hairline)
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(catmos_icon(
                                            CatmosIcon::EyeOff,
                                            14.0,
                                            c.text_secondary,
                                        ))
                                        .child(
                                            div()
                                                .text_size(theme.font_size_caption())
                                                .text_color(c.text_secondary)
                                                .child("Message from a blocked account"),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(reveal_id.clone()))
                                        .debug_selector(move || reveal_id.clone())
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(5.0))
                                        .px(px(10.0))
                                        .py(px(4.0))
                                        .rounded(theme.radius_sm())
                                        .bg(theme.hover_surface())
                                        .border_1()
                                        .border_color(hairline)
                                        .text_size(theme.font_size_caption())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(c.text_primary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.toggle_blocked_message_reveal(
                                                msg_id_for_reveal.clone(),
                                                cx,
                                            );
                                        }))
                                        .child(catmos_icon(CatmosIcon::Eye, 12.0, c.text_primary))
                                        .child("Show hidden message"),
                                ),
                        )
                        .into_any_element();
                }
                let (_, show_avatar) =
                    super::message_bubble::sender_identity(is_own, is_group, cluster);
                let sender_avatar = if show_avatar
                    && !matches!(message.message_type.as_str(), "event" | "system")
                {
                    let url = stores
                        .profiles
                        .read(cx)
                        .get(&normalize_did(&message.sender_did))
                        .and_then(|profile| profile.avatar.clone());
                    self.media_cache.avatar_for(url.as_deref(), window, cx)
                } else {
                    None
                };

                let (cached_image, image_error) = match message.image.as_ref() {
                    Some(att) => (
                        self.media_cache.get_image(&att.blob_id),
                        self.media_cache.image_error(&att.blob_id),
                    ),
                    None => (None, None),
                };

                let gif_view = self.gif_views.get(&message.id).cloned();

                let parsed = parse_message_envelope(&message.content);
                let (bsky_post, bsky_failed) =
                    match extract_bluesky_post_ref_str(&message, &parsed.text) {
                        Some(ref key) => (
                            self.media_cache.get_bsky_post(key),
                            self.media_cache.is_bsky_post_failed(key),
                        ),
                        None => (None, false),
                    };

                let voice_snapshot = cx
                    .try_global::<AudioPlayerController>()
                    .map(|a| a.snapshot())
                    .unwrap_or_else(|| PlaybackSnapshot::idle(None));
                let voice_blob = message
                    .audio
                    .as_ref()
                    .or(message.audio_attachment.as_ref())
                    .map(|a| a.blob_id.as_str());
                let voice_loading =
                    voice_blob.is_some_and(|id| self.voice_loading_blobs.contains(id));
                let voice_error = voice_blob.and_then(|id| self.voice_errors.get(id).cloned());

                let weak = cx.weak_entity();
                let actions = MessageBubbleActions {
                    on_reply: Arc::new(|msg, _w, cx| {
                        let cid = msg.conversation_id.clone();
                        let messages = AppStores::global(cx).messages.clone();
                        messages.update(cx, |m, cx| m.set_reply_target(cid, msg, cx));
                    }),
                    on_toggle_reaction_picker: Arc::new({
                        let weak = weak.clone();
                        move |msg_id, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                if this.open_reaction_picker_msg_id.as_deref()
                                    == Some(msg_id.as_str())
                                {
                                    this.open_reaction_picker_msg_id = None;
                                } else {
                                    this.open_reaction_picker_msg_id = Some(msg_id);
                                }
                                cx.notify();
                            });
                        }
                    }),
                    on_toggle_reaction: Arc::new({
                        let weak = weak.clone();
                        move |msg_id, emoji, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.toggle_reaction(&msg_id, &emoji, cx);
                            });
                        }
                    }),
                    on_copy: Arc::new(|text, _w, cx| {
                        clipboard::copy_text(cx, text);
                        let ui = AppStores::global(cx).ui.clone();
                        ui.update(cx, |u, cx| {
                            u.push_toast("Message copied.", ToastKind::Info, cx);
                        });
                    }),
                    on_report: Arc::new({
                        let weak = weak.clone();
                        move |sender_did, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.report_message(sender_did, cx);
                            });
                        }
                    }),
                    on_jump_to_message: Arc::new({
                        let origin = message.id.clone();
                        let weak = weak.clone();
                        move |msg_id, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.follow_quote(&origin, &msg_id, cx);
                            });
                        }
                    }),
                    on_open_lightbox: Arc::new({
                        let weak = weak.clone();
                        move |lb, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.open_lightbox(lb, cx);
                            });
                        }
                    }),
                    on_retry_image: Arc::new({
                        let weak = weak.clone();
                        move |att, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.media_cache.clear_image_error(&att.blob_id);
                                this.ensure_image_loaded(att, window, cx);
                                cx.notify();
                            });
                        }
                    }),
                    on_voice_toggle: Arc::new({
                        let weak = weak.clone();
                        move |att, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.trigger_voice_play_or_pause(att, cx);
                            });
                        }
                    }),
                    on_voice_seek: Arc::new({
                        let weak = weak.clone();
                        move |blob_id, ratio, _w, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.seek_voice(&blob_id, ratio, cx);
                            });
                        }
                    }),
                    on_toggle_context_menu: Arc::new(move |msg_id, _w, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.open_context_menu_msg_id.as_deref() == Some(msg_id.as_str()) {
                                this.open_context_menu_msg_id = None;
                            } else {
                                this.open_context_menu_msg_id = Some(msg_id);
                            }
                            cx.notify();
                        });
                    }),
                };

                let bubble_el = render_message_bubble_row(
                    MessageBubbleRenderProps {
                        message: &message,
                        cluster,
                        is_group,
                        highlighted,
                        reaction_picker_open: self.open_reaction_picker_msg_id.as_deref()
                            == Some(message.id.as_str()),
                        context_menu_open: self.open_context_menu_msg_id.as_deref()
                            == Some(message.id.as_str()),
                        compact_actions,
                        sender_avatar,
                        cached_image,
                        image_error,
                        gif_view,
                        bsky_post,
                        bsky_failed,
                        voice_snapshot,
                        voice_loading,
                        voice_error,
                        actions: &actions,
                    },
                    cx,
                );
                if is_locally_blocked && is_revealed {
                    let msg_id_for_hide = message.id.clone();
                    let hover_bg = theme.hover_surface();
                    let revealed_id = format!("blocked-message-revealed-{}", message.id);
                    let hide_id = format!("blocked-message-hide-{}", message.id);
                    return div()
                        .id(SharedString::from(revealed_id.clone()))
                        .debug_selector(move || revealed_id.clone())
                        .flex()
                        .flex_col()
                        .w_full()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px(theme.space_4())
                                .pt(px(4.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(11.0))
                                        .text_color(c.text_secondary)
                                        .child(catmos_icon(CatmosIcon::Eye, 12.0, c.text_secondary))
                                        .child("Blocked account (revealed)"),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(hide_id.clone()))
                                        .debug_selector(move || hide_id.clone())
                                        .px(px(8.0))
                                        .py(px(2.0))
                                        .rounded(theme.radius_xs())
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(c.text_secondary)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                                            this.toggle_blocked_message_reveal(
                                                msg_id_for_hide.clone(),
                                                cx,
                                            );
                                        }))
                                        .child("Hide message"),
                                ),
                        )
                        .child(bubble_el)
                        .into_any_element();
                }
                bubble_el
            }
        }
    }

    fn render_lightbox_overlay(&self, lb: &LightboxImage, cx: &mut Context<Self>) -> AnyElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let pill_bg = theme.floating_pill_bg();

        div()
            .id("message-lightbox-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme.space_4())
            .p(theme.space_6())
            .bg(with_alpha(c.bg_app, 0.84))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.space_3())
                    .max_w(px(760.0))
                    .max_h(px(640.0))
                    .p(theme.space_4())
                    .rounded_2xl()
                    .bg(theme.frosted_card_bg())
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.modal_shadow())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text_secondary)
                                    .child(format!("{} × {}", lb.width, lb.height)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(theme.space_2())
                                    .child(
                                        div()
                                            .id("lightbox-copy-image")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(6.0))
                                            .h(px(36.0))
                                            .px(px(12.0))
                                            .rounded_full()
                                            .bg(pill_bg)
                                            .border_1()
                                            .border_color(hairline)
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c.text_primary)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.copy_lightbox_image(cx);
                                            }))
                                            .child(catmos_icon(
                                                CatmosIcon::Copy,
                                                14.0,
                                                c.text_primary,
                                            ))
                                            .child("Copy"),
                                    )
                                    .child(
                                        div()
                                            .id("lightbox-save-as")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(6.0))
                                            .h(px(36.0))
                                            .px(px(14.0))
                                            .rounded_full()
                                            .bg(c.accent)
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(c.on_accent)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.save_lightbox_image_as(cx);
                                            }))
                                            .child(catmos_icon(
                                                CatmosIcon::Download,
                                                14.0,
                                                c.on_accent,
                                            ))
                                            .child("Save"),
                                    )
                                    .child(
                                        div()
                                            .id("lightbox-close")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(36.0))
                                            .h(px(36.0))
                                            .rounded_full()
                                            .bg(pill_bg)
                                            .border_1()
                                            .border_color(hairline)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                this.close_lightbox(cx);
                                            }))
                                            .child(catmos_icon(
                                                CatmosIcon::X,
                                                15.0,
                                                c.text_secondary,
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .rounded_xl()
                            .bg(c.bg_surface)
                            .child(
                                img(Arc::clone(&lb.render_image))
                                    .max_w(px(700.0))
                                    .max_h(px(460.0))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .when_some(
                        lb.alt_text
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned),
                        |el, alt| {
                            el.child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .text_color(c.text_secondary)
                                    .child(alt),
                            )
                        },
                    )
                    .when_some(self.lightbox_status.clone(), |el, status| {
                        el.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(c.accent_text)
                                .child(status),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl Render for MessageListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = CatbirdTheme::global(cx).clone();
        let c = theme.colors;
        let min_h = theme.min_hit_target();
        let hairline = theme.hairline_subtle();
        let hover_bg = theme.hover_surface();
        let pill_bg = theme.floating_pill_bg();

        let stores = AppStores::global(cx);
        let active_cid = self.active_conversation_id.clone();
        let loading = active_cid
            .as_deref()
            .is_some_and(|cid| stores.messages.read(cx).is_loading(cid));
        let error = active_cid.as_deref().and_then(|cid| {
            stores
                .messages
                .read(cx)
                .error_by_conversation
                .get(cid)
                .cloned()
        });
        let history_locked = active_cid.is_some()
            && AppStores::global(cx)
                .enrollment
                .read(cx)
                .current
                .history_locked();
        let typing_text = self.typing_indicator_text(cx);
        let anim_phase = self.typing_anim_phase as usize;

        let body: AnyElement = if active_cid.is_none() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(theme.space_6())
                .text_size(theme.font_size_body())
                .text_color(c.text_secondary)
                .child("Choose a conversation from the sidebar or start a new encrypted chat.")
                .into_any_element()
        } else if self.rows.is_empty() && loading {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(theme.space_6())
                .text_size(theme.font_size_body())
                .text_color(c.text_secondary)
                .child("Decrypting messages…")
                .into_any_element()
        } else if self.rows.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p(theme.space_6())
                .text_size(theme.font_size_body())
                .text_color(c.text_secondary)
                .child(if history_locked {
                    "New messages will appear here."
                } else {
                    "No messages yet. Say hello — everything here is end-to-end encrypted."
                })
                .into_any_element()
        } else {
            list(
                self.list_state.clone(),
                cx.processor(|this, ix, window, cx| this.render_row(ix, window, cx)),
            )
            .flex_1()
            .w_full()
            .h_full()
            .into_any_element()
        };

        let unread_while_scrolled = self.new_messages_while_scrolled;

        div()
            .id("message-list-root")
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .h_full()
            .bg(theme.chat_canvas_bg())
            .text_color(c.text_primary)
            .font_family(theme.primary_font_family())
            .when_some(self.find.as_ref(), |el, find| {
                el.child(find.render_bar(window, cx))
            })
            .when(self.find.is_none() && self.reply_origin.is_some(), |el| {
                let button = |id: &'static str, label: &'static str, icon| {
                    div()
                        .id(id)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(theme.space_2())
                        .min_h(min_h)
                        .px(theme.space_3())
                        .rounded_full()
                        .text_color(c.accent_text)
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg))
                        .child(catmos_icon(icon, 15., c.accent_text))
                        .child(label)
                };
                el.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_between()
                        .px(theme.space_2())
                        .bg(c.bg_container_high)
                        .border_b_1()
                        .border_color(hairline)
                        .child(
                            button("reply-back", "Back to reply", CatmosIcon::Reply)
                                .on_click(cx.listener(|this, _, _, cx| this.back_to_reply(cx))),
                        )
                        .child(
                            button("reply-latest", "Latest", CatmosIcon::ArrowDown)
                                .when(unread_while_scrolled > 0, |button| {
                                    button.child(format!("({unread_while_scrolled})"))
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.jump_to_bottom(cx))),
                        ),
                )
            })
            .when_some(error, |el, err| {
                el.child(
                    div()
                        .mx(theme.space_4())
                        .mt(theme.space_2())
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
                )
            })
            .when(history_locked, |el| {
                el.child(
                    div()
                        .debug_selector(|| "history-locked-notice".to_string())
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_between()
                        .gap(theme.space_3())
                        .px(theme.space_4())
                        .bg(c.bg_container_high)
                        .border_b_1()
                        .border_color(hairline)
                        .text_size(theme.font_size_caption())
                        .text_color(c.text_secondary)
                        .child(
                            div()
                                .flex_1()
                                .child("Earlier messages are locked on this computer."),
                        )
                        .child(
                            div()
                                .id("history-unlock")
                                .role(gpui::Role::Button)
                                .aria_label("Unlock earlier messages")
                                .flex()
                                .items_center()
                                .min_h(min_h)
                                .px(theme.space_3())
                                .rounded_full()
                                .text_color(c.accent_text)
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |style| style.bg(hover_bg))
                                .child("Unlock")
                                .on_click(|_, _, cx| {
                                    AppStores::global(cx).ui.clone().update(cx, |ui, cx| {
                                        ui.open_modal(ActiveModal::BackupSettings, cx)
                                    });
                                }),
                        ),
                )
            })
            .child(body)
            // Keep the typing indicator on the canvas, just above the composer.
            .when_some(typing_text, |el, text| {
                let display_typing = text.trim_end_matches('…').to_string();
                let active_dot = anim_phase % 3;
                el.child(
                    div()
                        .id("message-list-typing-strip")
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .px(theme.space_4())
                        .py(px(4.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(6.0))
                                .py(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(3.5))
                                        .h(px(10.0))
                                        .children((0..3usize).map(|idx| {
                                            let dist = (idx + 3 - active_dot) % 3;
                                            let (alpha, size) = match dist {
                                                0 => (0.95, 6.0),
                                                1 => (0.55, 5.5),
                                                _ => (0.28, 5.0),
                                            };
                                            div()
                                                .w(px(size))
                                                .h(px(size))
                                                .rounded_full()
                                                .bg(with_alpha(c.accent, alpha))
                                        })),
                                )
                                .child(
                                    div()
                                        .text_size(theme.font_size_caption())
                                        .text_color(c.text_secondary)
                                        .child(display_typing),
                                ),
                        ),
                )
            })
            // Jump-to-latest floating glass pill with ArrowDown SVG icon
            .when(
                self.find.is_none()
                    && self.reply_origin.is_none()
                    && !self.is_near_bottom
                    && !self.rows.is_empty(),
                |el| {
                    el.child(
                        div()
                            .id("message-list-jump-bottom")
                            .role(gpui::Role::Button)
                            .aria_label("Jump to latest messages")
                            .absolute()
                            .bottom(theme.space_4())
                            .right(theme.space_4())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .min_w(min_h)
                            .min_h(min_h)
                            .px(if unread_while_scrolled > 0 {
                                px(12.0)
                            } else {
                                px(0.0)
                            })
                            .rounded_full()
                            .bg(pill_bg)
                            .border_1()
                            .border_color(hairline)
                            .shadow(theme.floating_shadow())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.jump_to_bottom(cx);
                            }))
                            .when(unread_while_scrolled > 0, |d| {
                                d.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(c.accent)
                                        .text_color(c.on_accent)
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{unread_while_scrolled}")),
                                )
                            })
                            .child(catmos_icon(
                                CatmosIcon::ArrowDown,
                                16.0,
                                if unread_while_scrolled > 0 {
                                    c.accent_text
                                } else {
                                    c.text_primary
                                },
                            )),
                    )
                },
            )
            // Lightbox modal overlay
            .when_some(self.active_lightbox.clone(), |el, lb| {
                el.child(self.render_lightbox_overlay(&lb, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::{
        AuthResponse, BrowserOpener, Conversation, DecodedAudio, DesktopEngine, DesktopPreferences,
        ProfileView, TypingEvent,
    };
    use chrono::{Duration as ChronoDuration, Utc};
    use gpui::{TestAppContext, WindowAppearance};

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn make_message(id: &str, seq: u64, sender: &str, content: &str) -> Message {
        Message {
            id: id.to_string(),
            conversation_id: "c1".to_string(),
            sender_did: sender.to_string(),
            sender_handle: "peer.bsky.social".to_string(),
            content: content.to_string(),
            timestamp: format!("2026-12-23T12:{:02}:00Z", seq % 60),
            sequence_number: seq,
            status: "delivered".to_string(),
            is_own: Some(false),
            message_type: "text".to_string(),
            image: None,
            audio: None,
            audio_attachment: None,
            embed: None,
            reaction: None,
            reactions: HashMap::new(),
            collapsed_by_local_block: false,
        }
    }

    #[test]
    fn unread_boundary_reintroduces_the_same_sender() {
        use ClusterPosition::*;
        let messages = ["a", "b", "c", "d"]
            .into_iter()
            .enumerate()
            .map(|(i, id)| make_message(id, i as u64, "did:plc:alice", "Hello"))
            .collect::<Vec<_>>();
        assert_eq!(
            compute_cluster_positions(&messages),
            [First, Middle, Middle, Last]
        );
        assert_eq!(
            cluster_positions_with_divider(&messages, Some("c")),
            [First, Last, First, Last]
        );
        assert_eq!(
            cluster_positions_with_divider(&messages, Some("d")),
            [First, Middle, Last, Single]
        );
    }

    #[test]
    fn compute_row_splice_diff_handles_prepend_append_and_unchanged_rows() {
        let row_msg = |id: &str, seq: u64| MessageRowItem::Message {
            message: Box::new(make_message(id, seq, "did:plc:a", id)),
            cluster: ClusterPosition::Single,
        };
        let old = vec![
            MessageRowItem::LoadOlderButton { loading: false },
            row_msg("m10", 10),
            row_msg("m11", 11),
        ];

        // Unchanged keys -> None (no splice / no reset)
        assert_eq!(compute_row_splice_diff(&old, &old), None);

        // Prepend older page while has_more stays true -> splice(1..1, 2)
        let prepended_keep = vec![
            MessageRowItem::LoadOlderButton { loading: false },
            row_msg("m8", 8),
            row_msg("m9", 9),
            row_msg("m10", 10),
            row_msg("m11", 11),
        ];
        assert_eq!(
            compute_row_splice_diff(&old, &prepended_keep),
            Some((1..1, 2))
        );

        // Prepend final page dropping LoadOlderButton -> splice(0..1, 2)
        let prepended_final = vec![
            row_msg("m8", 8),
            row_msg("m9", 9),
            row_msg("m10", 10),
            row_msg("m11", 11),
        ];
        assert_eq!(
            compute_row_splice_diff(&old, &prepended_final),
            Some((0..1, 2))
        );

        // Append new message at tail -> splice(3..3, 1)
        let appended = vec![
            MessageRowItem::LoadOlderButton { loading: false },
            row_msg("m10", 10),
            row_msg("m11", 11),
            row_msg("m12", 12),
        ];
        assert_eq!(compute_row_splice_diff(&old, &appended), Some((3..3, 1)));
    }

    #[gpui::test]
    async fn message_list_renders_pagination_unread_divider_highlight_typing_reactions_and_voice_seek(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            cx.set_global(AudioPlayerController::new_headless());

            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:self00000000000000000000".to_string(),
                        handle: "self.bsky.social".to_string(),
                        display_name: Some("Self".to_string()),
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.profiles.update(cx, |p, cx| {
                p.upsert(
                    ProfileView {
                        did: "did:plc:alice0000000000000000000".to_string(),
                        handle: "alice.bsky.social".to_string(),
                        display_name: Some("Alice".to_string()),
                        avatar: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "c1".to_string(),
                        group_id: "g1".to_string(),
                        display_name: "Alice".to_string(),
                        description: None,
                        members: vec![
                            "did:plc:self00000000000000000000".to_string(),
                            "did:plc:alice0000000000000000000".to_string(),
                        ],
                        last_message: None,
                        last_message_at: None,
                        unread_count: 1,
                        is_group: false,
                        avatar_data_url: None,
                        conversation_kind: None,
                        workspace_binding: None,
                        post_policy: None,
                    }],
                    cx,
                );
                c.select(Some("c1".to_string()), cx);
            });

            let mut msg1 = make_message("m1", 10, "did:plc:alice0000000000000000000", "First");
            msg1.reactions.insert(
                "👍".to_string(),
                vec!["did:plc:alice0000000000000000000".to_string()],
            );
            let mut msg2 = make_message("m2", 11, "did:plc:alice0000000000000000000", "");
            msg2.message_type = "voice".to_string();
            msg2.audio = Some(AudioAttachment {
                blob_id: "voice-blob-1".to_string(),
                key: vec![1; 32],
                iv: vec![2; 12],
                key_b64: String::new(),
                iv_b64: String::new(),
                sha256: "abc".to_string(),
                content_type: "audio/ogg; codecs=opus".to_string(),
                size: 1024,
                duration_ms: 4000,
                waveform: vec![0.2, 0.8, 0.5, 0.9],
                transcript: Some("Hello voice".to_string()),
            });

            stores.messages.update(cx, |m, cx| {
                m.set_messages("c1".to_string(), vec![msg1, msg2], true, cx);
            });

            // Load a decoded voice clip into headless AudioPlayerController for seek test.
            let decoded = DecodedAudio {
                samples: Arc::new(vec![0.0f32; 48_000 * 4]),
                sample_rate: 48_000,
                channels: 1,
                duration_ms: 4000,
            };
            cx.global::<AudioPlayerController>()
                .load_and_play("voice-blob-1".to_string(), decoded)
                .expect("load voice clip");

            stores
        });

        let (list_view, visual_cx) = cx.add_window_view(MessageListView::new);

        visual_cx.update(|window, cx| {
            // Set unread divider before m2 -> rows = [LoadOlder, DateSeparator, m1, UnreadDivider, m2]
            list_view.update(cx, |v, cx| {
                v.set_unread_divider_before("c1".to_string(), "m2".to_string(), window, cx);
            });
            assert_eq!(list_view.read(cx).rows().len(), 5);
            assert!(matches!(
                list_view.read(cx).rows()[0],
                MessageRowItem::LoadOlderButton { .. }
            ));
            assert!(matches!(
                list_view.read(cx).rows()[1],
                MessageRowItem::DateSeparator { .. }
            ));
            assert!(matches!(
                list_view.read(cx).rows()[3],
                MessageRowItem::UnreadDivider
            ));

            // Scroll-to-message highlights target row.
            let found = list_view.update(cx, |v, cx| v.scroll_to_message("m1", cx));
            assert!(found);
            assert_eq!(
                stores.messages.read(cx).highlight_message_id.as_deref(),
                Some("m1")
            );

            // Live typing indicator strip resolves profile display name.
            stores.typing.update(cx, |t, cx| {
                t.record_event(
                    TypingEvent {
                        typing_id: "t-1".to_string(),
                        conversation_id: "c1".to_string(),
                        actor_did: "did:plc:alice0000000000000000000".to_string(),
                        actor_device_id: "dev-1".to_string(),
                        is_typing: true,
                        expires_at: (Utc::now() + ChronoDuration::seconds(8)).to_rfc3339(),
                    },
                    cx,
                );
            });
            assert_eq!(
                list_view.read(cx).typing_indicator_text(cx).as_deref(),
                Some("Alice is typing…")
            );

            // Reaction toggle adds own DID optimistically onto m1.
            list_view.update(cx, |v, cx| v.toggle_reaction("m1", "👍", cx));
            let pills = folded_reaction_pills(
                &stores.messages.read(cx).messages_for("c1")[0],
                Some("did:plc:self00000000000000000000"),
            );
            assert_eq!(pills[0].count, 2);
            assert!(pills[0].own_reacted);

            // Voice waveform seek updates AudioPlayerController playhead O(1).
            list_view.update(cx, |v, cx| v.seek_voice("voice-blob-1", 0.5, cx));
            let snap = cx.global::<AudioPlayerController>().snapshot();
            assert_eq!(snap.active_blob_id.as_deref(), Some("voice-blob-1"));
            assert_eq!(snap.playhead_frame, snap.total_frames / 2);

            // Prepending older paginated messages splices in place cleanly.
            stores.messages.update(cx, |m, cx| {
                m.prepend_older_messages(
                    "c1",
                    vec![make_message(
                        "m0",
                        5,
                        "did:plc:alice0000000000000000000",
                        "Older",
                    )],
                    false,
                    cx,
                );
            });
        });

        // Flush GPUI observers and render pass before asserting updated rows.
        visual_cx.refresh().unwrap();

        visual_cx.update(|_window, cx| {
            // has_more is now false => rows = [DateSeparator, m0, m1, UnreadDivider, m2]
            assert_eq!(list_view.read(cx).rows().len(), 5);
            assert!(matches!(
                &list_view.read(cx).rows()[0],
                MessageRowItem::DateSeparator { .. }
            ));
            assert!(matches!(
                &list_view.read(cx).rows()[1],
                MessageRowItem::Message { message, .. } if message.id == "m0"
            ));

            // Lightbox open -> Copy Image writes PNG to clipboard -> Close clears overlay.
            let png = {
                let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 200, 100, 255]));
                let mut out = std::io::Cursor::new(Vec::new());
                img.write_to(&mut out, image::ImageFormat::Png)
                    .expect("encode png");
                out.into_inner()
            };
            let frame = decode_image_to_bgra(&png).expect("decode bgra");
            let render_image = bgra_frame_to_render_image(frame).expect("render image");
            list_view.update(cx, |v, cx| {
                v.open_lightbox(
                    LightboxImage {
                        blob_id: "img-lb-1".to_string(),
                        render_image,
                        raw_bytes: png.clone(),
                        content_type: "image/png".to_string(),
                        alt_text: Some("Green tile".to_string()),
                        width: 4,
                        height: 4,
                    },
                    cx,
                );
                v.copy_lightbox_image(cx);
            });
            assert!(list_view.read(cx).active_lightbox().is_some());
            assert_eq!(
                clipboard::read_image_as_png(cx).expect("read png"),
                Some(png)
            );
        });
        visual_cx.refresh().unwrap();

        visual_cx.update(|_window, cx| {
            list_view.update(cx, |v, cx| v.close_lightbox(cx));
            assert!(list_view.read(cx).active_lightbox().is_none());

            // Adding a GIF embed lazily allocates a GifEmbedView; switching conversations cleans it up.
            let mut gif_msg = make_message("m-gif", 12, "did:plc:alice0000000000000000000", "");
            gif_msg.embed = Some(serde_json::json!({
                "type": "gif",
                "data": {
                    "mp4_url": "https://media.tenor.com/example.mp4",
                    "tenor_url": "https://tenor.com/view/example",
                    "title": "Wave",
                    "width": 320,
                    "height": 240
                }
            }));
            stores
                .messages
                .update(cx, |m, cx| m.upsert_message(gif_msg, cx));
        });
        visual_cx.refresh().unwrap();

        visual_cx.update(|_window, cx| {
            assert_eq!(list_view.read(cx).gif_view_count(), 1);
            stores.conversations.update(cx, |c, cx| c.select(None, cx));
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|_window, cx| {
            assert_eq!(list_view.read(cx).gif_view_count(), 0);
        });
    }

    #[gpui::test]
    async fn quote_navigation_preserves_find_on_miss_and_returns_by_id(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));
        let history = |range: std::ops::Range<u64>| {
            range
                .map(|seq| make_message(&format!("m-{seq}"), seq, "did:plc:alice", "Message"))
                .collect::<Vec<_>>()
        };
        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            cx.set_global(AudioPlayerController::new_headless());
            let stores = AppStores::install(cx, engine);
            stores
                .conversations
                .update(cx, |c, cx| c.select(Some("c1".into()), cx));
            stores.messages.update(cx, |m, cx| {
                m.set_messages("c1".into(), history(10..50), false, cx)
            });
            stores
        });
        let (view, visual) = cx.add_window_view(MessageListView::new);
        visual.refresh().unwrap();
        visual.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.open_find(window, cx);
                v.follow_quote("m-49", "missing", cx);
                assert!(v.find.is_some());
                assert!(v.reply_origin.is_none());
                assert!(
                    stores
                        .ui
                        .read(cx)
                        .toasts
                        .last()
                        .unwrap()
                        .message
                        .contains("loaded")
                );
                v.follow_quote("m-49", "m-11", cx);
                assert!(v.find.is_none());
                assert!(!v.is_near_bottom());
                assert_eq!(
                    stores.messages.read(cx).highlight_message_id.as_deref(),
                    Some("m-11")
                );
                v.back_to_reply(cx);
                assert!(v.is_following_tail());
                assert!(v.reply_origin.is_none());
                v.follow_quote("m-49", "m-11", cx);
            });
        });
        visual.refresh().unwrap();
        visual.update(|_, cx| {
            stores.messages.update(cx, |m, cx| {
                m.set_messages("c1".into(), history(5..52), false, cx)
            });
        });
        visual.refresh().unwrap();
        visual.update(|_, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(v.new_messages_while_scrolled, 2);
                v.back_to_reply(cx);
                assert_eq!(
                    stores.messages.read(cx).highlight_message_id.as_deref(),
                    Some("m-49")
                );
                assert!(!v.is_following_tail());
                v.follow_quote("m-49", "m-11", cx);
                v.jump_to_bottom(cx);
                assert!(v.reply_origin.is_none());
                assert_eq!(v.new_messages_while_scrolled, 0);
                v.follow_quote("m-49", "m-11", cx);
            });
            stores.conversations.update(cx, |c, cx| c.select(None, cx));
        });
        visual.refresh().unwrap();
        visual.update(|_, cx| assert!(view.read(cx).reply_origin.is_none()));
    }

    #[gpui::test]
    async fn message_list_preserves_scroll_anchor_across_highlight_clear_reaction_and_prepend(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            cx.set_global(AudioPlayerController::new_headless());
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:self00000000000000000000".to_string(),
                        handle: "self.bsky.social".to_string(),
                        display_name: Some("Self".to_string()),
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "c1".to_string(),
                        group_id: "g1".to_string(),
                        display_name: "Long Thread".to_string(),
                        description: None,
                        members: vec![
                            "did:plc:self00000000000000000000".to_string(),
                            "did:plc:alice0000000000000000000".to_string(),
                        ],
                        last_message: None,
                        last_message_at: None,
                        unread_count: 0,
                        is_group: false,
                        avatar_data_url: None,
                        conversation_kind: None,
                        workspace_binding: None,
                        post_policy: None,
                    }],
                    cx,
                );
                c.select(Some("c1".to_string()), cx);
            });

            // Seed 40 messages so the list overflows the viewport height.
            let initial_msgs: Vec<Message> = (10..50u64)
                .map(|seq| {
                    make_message(
                        &format!("m-{seq}"),
                        seq,
                        "did:plc:alice0000000000000000000",
                        &format!(
                            "Overflow message line {seq} with enough content to occupy row height"
                        ),
                    )
                })
                .collect();
            stores.messages.update(cx, |m, cx| {
                m.set_messages("c1".to_string(), initial_msgs, true, cx);
            });
            stores
        });

        let (list_view, visual_cx) = cx.add_window_view(MessageListView::new);
        visual_cx.refresh().unwrap();

        // Scroll up to an early message near the top of the 40-message history.
        visual_cx.update(|_window, cx| {
            assert!(list_view.update(cx, |v, cx| v.scroll_to_message("m-12", cx)));
        });
        visual_cx.refresh().unwrap();

        let anchor_after_jump = visual_cx.update(|_window, cx| {
            assert!(
                !list_view.read(cx).is_following_tail(),
                "scrolling up to m-12 must pause tail following"
            );
            let top = list_view.read(cx).logical_scroll_top();
            assert!(
                top.item_ix < 15,
                "expected scroll top near m-12, got item_ix={}",
                top.item_ix
            );
            top
        });

        // 1. Clearing highlight must NOT snap back to bottom.
        visual_cx.update(|_window, cx| {
            stores
                .messages
                .update(cx, |m, cx| m.set_highlight(None, cx));
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|_window, cx| {
            assert!(!list_view.read(cx).is_following_tail());
            assert_eq!(
                list_view.read(cx).logical_scroll_top().item_ix,
                anchor_after_jump.item_ix
            );
        });

        // 2. Toggling a reaction must NOT snap back to bottom.
        visual_cx.update(|_window, cx| {
            list_view.update(cx, |v, cx| v.toggle_reaction("m-12", "🔥", cx));
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|_window, cx| {
            assert!(!list_view.read(cx).is_following_tail());
            assert_eq!(
                list_view.read(cx).logical_scroll_top().item_ix,
                anchor_after_jump.item_ix
            );
        });

        // 3. Prepending 5 older messages (has_more still true) must splice & shift anchor by +5,
        //    never snapping to the tail (index ~45).
        visual_cx.update(|_window, cx| {
            let older: Vec<Message> = (5..10u64)
                .map(|seq| {
                    make_message(
                        &format!("m-{seq}"),
                        seq,
                        "did:plc:alice0000000000000000000",
                        &format!("Older prepended message {seq}"),
                    )
                })
                .collect();
            stores.messages.update(cx, |m, cx| {
                m.prepend_older_messages("c1", older, true, cx);
            });
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|_window, cx| {
            assert!(!list_view.read(cx).is_following_tail());
            assert_eq!(
                list_view.read(cx).logical_scroll_top().item_ix,
                anchor_after_jump.item_ix + 5,
                "splice must shift anchor by +5 prepended items rather than snapping to bottom"
            );
        });

        // 4. Appending a new incoming message while scrolled up must NOT snap to bottom.
        visual_cx.update(|_window, cx| {
            stores.messages.update(cx, |m, cx| {
                m.upsert_message(
                    make_message(
                        "m-50",
                        50,
                        "did:plc:alice0000000000000000000",
                        "New message arriving while scrolled up",
                    ),
                    cx,
                );
            });
        });
        visual_cx.refresh().unwrap();
        visual_cx.update(|_window, cx| {
            assert!(!list_view.read(cx).is_following_tail());
            assert_eq!(
                list_view.read(cx).logical_scroll_top().item_ix,
                anchor_after_jump.item_ix + 5
            );
        });
    }

    #[gpui::test]
    async fn message_list_inserts_date_separators_across_days_and_breaks_clusters(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let tmp = tempfile::tempdir().expect("tempdir");
        let engine = DesktopEngine::new(tmp.path().to_path_buf(), Arc::new(NoopBrowser));

        let mut day1_a = make_message("d1-a", 1, "did:plc:alice0000000000000000000", "Day 1 a");
        day1_a.timestamp = "2026-12-21T12:00:00Z".to_string();
        let mut day1_b = make_message("d1-b", 2, "did:plc:alice0000000000000000000", "Day 1 b");
        day1_b.timestamp = "2026-12-21T12:02:00Z".to_string();
        let mut day1_late = make_message("d1-late", 3, "did:plc:alice0000000000000000000", "Late");
        day1_late.timestamp = "2026-12-21T12:15:00Z".to_string();
        let mut day2_a = make_message("d2-a", 4, "did:plc:alice0000000000000000000", "Day 2 a");
        day2_a.timestamp = "2026-12-22T12:00:00Z".to_string();

        // Pure clustering helper: d1-a & d1-b cluster (2m apart); d1-late (>5m) & d2-a (next day) are Single.
        let clusters = compute_cluster_positions(&[
            day1_a.clone(),
            day1_b.clone(),
            day1_late.clone(),
            day2_a.clone(),
        ]);
        assert_eq!(
            clusters,
            vec![
                ClusterPosition::First,
                ClusterPosition::Last,
                ClusterPosition::Single,
                ClusterPosition::Single,
            ]
        );

        let stores = cx.update(|cx| {
            crate::runtime::init(cx);
            gpui_kit::init(cx);
            CatbirdTheme::init(cx, &DesktopPreferences::default(), WindowAppearance::Light);
            cx.set_global(AudioPlayerController::new_headless());
            let stores = AppStores::install(cx, engine);
            stores.auth.update(cx, |a, cx| {
                a.set_user(
                    AuthResponse {
                        did: "did:plc:self00000000000000000000".to_string(),
                        handle: "self.bsky.social".to_string(),
                        display_name: Some("Self".to_string()),
                        avatar: None,
                        granted_scopes: vec![],
                        approving_member_did: None,
                    },
                    cx,
                );
            });
            stores.conversations.update(cx, |c, cx| {
                c.set_conversations(
                    vec![Conversation {
                        id: "c1".to_string(),
                        group_id: "g1".to_string(),
                        display_name: "Alice".to_string(),
                        description: None,
                        members: vec![
                            "did:plc:self00000000000000000000".to_string(),
                            "did:plc:alice0000000000000000000".to_string(),
                        ],
                        last_message: None,
                        last_message_at: None,
                        unread_count: 0,
                        is_group: false,
                        avatar_data_url: None,
                        conversation_kind: None,
                        workspace_binding: None,
                        post_policy: None,
                    }],
                    cx,
                );
                c.select(Some("c1".to_string()), cx);
            });
            stores.messages.update(cx, |m, cx| {
                m.set_messages(
                    "c1".to_string(),
                    vec![day1_a, day1_b, day1_late, day2_a],
                    false,
                    cx,
                );
            });
            stores
        });

        let (list_view, visual_cx) = cx.add_window_view(MessageListView::new);
        visual_cx.refresh().unwrap();

        visual_cx.update(|_window, cx| {
            let rows = list_view.read(cx).rows();
            // [DateSeparator(day1), d1-a, d1-b, d1-late, DateSeparator(day2), d2-a]
            assert_eq!(rows.len(), 6);
            assert!(matches!(rows[0], MessageRowItem::DateSeparator { .. }));
            assert!(matches!(
                rows[1],
                MessageRowItem::Message {
                    cluster: ClusterPosition::First,
                    ..
                }
            ));
            assert!(matches!(
                rows[2],
                MessageRowItem::Message {
                    cluster: ClusterPosition::Last,
                    ..
                }
            ));
            assert!(matches!(
                rows[3],
                MessageRowItem::Message {
                    cluster: ClusterPosition::Single,
                    ..
                }
            ));
            assert!(matches!(rows[4], MessageRowItem::DateSeparator { .. }));
            assert!(matches!(
                rows[5],
                MessageRowItem::Message {
                    cluster: ClusterPosition::Single,
                    ..
                }
            ));
            let _ = stores;
        });
    }
}
