//! Message bubble renderer (`MessageBubble` / `MessageBubbleView`): text bubbles,
//! system/history-boundary pills, clickable reply quotes, folded reaction pills +
//! quick reaction picker, inline decrypted BGRA `MessageImage` with lightbox trigger,
//! seekable 64-bar `VoicePlayer`, streaming 3B `GifEmbedView` slot, Bluesky post cards,
//! strict `https://` link preview cards, and hover/context actions (Reply, React, Copy, Report).

use std::sync::Arc;

use catbird_mls::client::normalize_account_did;
use catmos_desktop_core::media_gif::parse_gif_embed;
use catmos_desktop_core::{AudioAttachment, ImageAttachment, Message};
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, Render, RenderImage, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, Window, div, img, prelude::FluentBuilder as _, px,
};

use crate::audio::{AudioPlayerController, PlaybackSnapshot};
use crate::gif::GifEmbedView;
use crate::state::AppStores;
use crate::state::conversations::extract_message_preview;
use crate::theme::CatbirdTheme;
use crate::views::chat::media_cache::{
    BlueskyPostPreview, CachedChatImage, format_clock_time, format_duration_ms, open_https_url,
    parse_bluesky_post_ref, render_avatar_badge, validate_https_url, with_alpha,
};

/// Default quick reaction emoji palette matching Catmos web & Catbird mobile.
pub const QUICK_REACTION_EMOJIS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🔥"];

const MAX_INLINE_IMAGE_WIDTH_PX: f32 = 340.0;
const MAX_INLINE_IMAGE_HEIGHT_PX: f32 = 300.0;
const MIN_INLINE_IMAGE_DIM_PX: f32 = 96.0;
const VOICE_WAVEFORM_BAR_COUNT: usize = 48;

/// Position of a bubble within a contiguous cluster of messages from the same sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClusterPosition {
    #[default]
    Single,
    First,
    Middle,
    Last,
}

/// Wire-compatible reply reference parsed from a JSON message envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyReference {
    pub message_id: String,
    pub sender_did: String,
    pub preview: String,
}

/// Parsed message text + optional reply reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMessageContent {
    pub text: String,
    pub reply: Option<ReplyReference>,
}

/// Parses Catmos's reply JSON envelope (`{"text": "...", "reply": {...}}`), falling
/// back cleanly to plain text if the message is not a reply envelope.
pub fn parse_message_envelope(content: &str) -> ParsedMessageContent {
    let trimmed = content.trim();
    if trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let Some(text) = val.get("text").and_then(|v| v.as_str())
    {
        let reply = val.get("reply").and_then(|r| {
            let message_id = r.get("messageId")?.as_str()?.trim();
            let sender_did = r.get("senderDid")?.as_str()?.trim();
            if message_id.is_empty() || sender_did.is_empty() {
                return None;
            }
            let preview = r
                .get("preview")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(ReplyReference {
                message_id: message_id.to_string(),
                sender_did: sender_did.to_string(),
                preview,
            })
        });
        return ParsedMessageContent {
            text: text.to_string(),
            reply,
        };
    }
    ParsedMessageContent {
        text: content.to_string(),
        reply: None,
    }
}

/// Serializes an outbound reply payload matching `Composer.svelte` wire shape.
pub fn format_reply_payload(text: &str, reply_to: &Message) -> String {
    let base_preview = extract_message_preview(Some(&reply_to.content));
    let preview = if !base_preview.is_empty() {
        base_preview
    } else if reply_to.image.is_some() {
        "Photo".to_string()
    } else if reply_to.audio.is_some() || reply_to.audio_attachment.is_some() {
        "Voice message".to_string()
    } else if let Some(kind) = reply_to
        .embed
        .as_ref()
        .and_then(|e| e.get("type"))
        .and_then(|v| v.as_str())
    {
        match kind {
            "post" => "Shared post".to_string(),
            "link" => "Shared link".to_string(),
            "gif" => "GIF".to_string(),
            _ => String::new(),
        }
    } else {
        String::new()
    };

    let sender_bare = reply_to
        .sender_did
        .split('#')
        .next()
        .unwrap_or(&reply_to.sender_did)
        .trim();
    let truncated_preview: String = preview.chars().take(120).collect();

    serde_json::json!({
        "text": text,
        "reply": {
            "messageId": reply_to.id,
            "senderDid": sender_bare,
            "preview": truncated_preview,
        }
    })
    .to_string()
}

/// Link preview card extracted from `message.embed` (`type == "link"`), strictly `https://`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkEmbedData {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub domain: String,
}

/// Parses a `link` embed from `message.embed`, rejecting non-`https://` URLs.
pub fn parse_link_embed(embed: &serde_json::Value) -> Option<LinkEmbedData> {
    if embed.get("type").and_then(|v| v.as_str()) != Some("link") {
        return None;
    }
    let data = embed.get("data")?.as_object()?;
    let raw_url = data.get("url")?.as_str()?;
    let safe_url = validate_https_url(raw_url)?;
    let domain = data
        .get("domain")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            url::Url::parse(&safe_url)
                .ok()
                .and_then(|u| u.host_str().map(ToOwned::to_owned))
        })
        .unwrap_or_default();
    let title = data
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let description = data
        .get("description")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    Some(LinkEmbedData {
        url: safe_url,
        title,
        description,
        domain,
    })
}

/// Extracts a Bluesky post URL or `at://` URI from a message's embed or text body.
pub fn extract_bluesky_post_ref_str(message: &Message, plain_text: &str) -> Option<String> {
    if let Some(embed) = message.embed.as_ref()
        && embed.get("type").and_then(|v| v.as_str()) == Some("post")
        && let Some(uri) = embed
            .get("data")
            .and_then(|d| d.get("uri"))
            .and_then(|v| v.as_str())
        && parse_bluesky_post_ref(uri).is_some()
    {
        return Some(uri.trim().to_string());
    }

    for token in plain_text.split_whitespace() {
        let cleaned = token.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
        if parse_bluesky_post_ref(cleaned).is_some() {
            return Some(cleaned.to_string());
        }
    }
    None
}

/// Tokenized plain-text or clickable `https://` link segment inside a text bubble.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSegment {
    Text(String),
    Link { href: String, label: String },
}

/// Splits message text into plain runs and strictly validated `https://` links.
pub fn tokenize_urls(text: &str) -> Vec<TextSegment> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut segments = Vec::new();
    let mut cursor = 0usize;

    while let Some(rel) = text[cursor..].find("https://") {
        let start = cursor + rel;
        if start > cursor {
            segments.push(TextSegment::Text(text[cursor..start].to_string()));
        }
        let rest = &text[start..];
        let end_rel = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`'))
            .unwrap_or(rest.len());
        let mut raw_url = &rest[..end_rel];
        let mut trailing_start = end_rel;

        while let Some(last) = raw_url.chars().last() {
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | ')') {
                if last == ')' && raw_url.contains('(') {
                    break;
                }
                let ch_len = last.len_utf8();
                raw_url = &raw_url[..raw_url.len() - ch_len];
                trailing_start -= ch_len;
            } else {
                break;
            }
        }

        if let Some(safe) = validate_https_url(raw_url) {
            segments.push(TextSegment::Link {
                href: safe,
                label: raw_url.to_string(),
            });
        } else {
            segments.push(TextSegment::Text(raw_url.to_string()));
        }

        if trailing_start < end_rel {
            segments.push(TextSegment::Text(rest[trailing_start..end_rel].to_string()));
        }
        cursor = start + end_rel;
    }

    if cursor < text.len() {
        segments.push(TextSegment::Text(text[cursor..].to_string()));
    }
    segments
}

/// Image data displayed in the full-pane Lightbox modal.
#[derive(Clone)]
pub struct LightboxImage {
    pub blob_id: String,
    pub render_image: Arc<RenderImage>,
    pub raw_bytes: Vec<u8>,
    pub content_type: String,
    pub alt_text: Option<String>,
    pub width: u32,
    pub height: u32,
}

fn normalize_did_key(did: &str) -> String {
    let bare = did.split('#').next().unwrap_or(did).trim();
    normalize_account_did(bare).unwrap_or_else(|_| bare.to_string())
}

/// Computes display dimensions for an inline encrypted image clamped to fit the bubble.
pub fn inline_image_display_size(width: u32, height: u32) -> (f32, f32) {
    if width == 0 || height == 0 {
        return (240.0, 180.0);
    }
    let w = width as f32;
    let h = height as f32;
    let scale = (MAX_INLINE_IMAGE_WIDTH_PX / w)
        .min(MAX_INLINE_IMAGE_HEIGHT_PX / h)
        .min(1.0);
    (
        (w * scale).clamp(MIN_INLINE_IMAGE_DIM_PX, MAX_INLINE_IMAGE_WIDTH_PX),
        (h * scale).clamp(MIN_INLINE_IMAGE_DIM_PX, MAX_INLINE_IMAGE_HEIGHT_PX),
    )
}

/// Resamples a voice waveform to a fixed bar count for clean rendering and click-to-seek.
pub fn resample_waveform(raw: &[f32], target_bars: usize) -> Vec<f32> {
    let count = target_bars.max(1);
    if raw.is_empty() {
        return vec![0.25; count];
    }
    if raw.len() == count {
        return raw.iter().map(|v| v.clamp(0.08, 1.0)).collect();
    }
    (0..count)
        .map(|i| {
            let start = i * raw.len() / count;
            let end = ((i + 1) * raw.len() / count).max(start + 1).min(raw.len());
            let peak = raw[start..end]
                .iter()
                .copied()
                .filter(|v| v.is_finite())
                .fold(0.0f32, f32::max);
            peak.clamp(0.08, 1.0)
        })
        .collect()
}

/// Sorted reaction pill summary computed from `message.reactions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldedReactionPill {
    pub emoji: String,
    pub count: usize,
    pub own_reacted: bool,
}

/// Produces deterministically sorted reaction pills for a message.
pub fn folded_reaction_pills(message: &Message, own_did: Option<&str>) -> Vec<FoldedReactionPill> {
    let own_norm = own_did.map(normalize_did_key);
    let mut pills: Vec<FoldedReactionPill> = message
        .reactions
        .iter()
        .filter(|(_, senders)| !senders.is_empty())
        .map(|(emoji, senders)| {
            let mut deduped: Vec<String> = senders.iter().map(|s| normalize_did_key(s)).collect();
            deduped.sort();
            deduped.dedup();
            let own_reacted = own_norm
                .as_deref()
                .is_some_and(|own| deduped.iter().any(|s| s == own));
            FoldedReactionPill {
                emoji: emoji.clone(),
                count: deduped.len(),
                own_reacted,
            }
        })
        .collect();
    pills.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.emoji.cmp(&b.emoji)));
    pills
}

/// Callback type aliases for [`MessageBubbleActions`].
pub type MessageCallback = Arc<dyn Fn(Message, &mut Window, &mut App)>;
pub type StringCallback = Arc<dyn Fn(String, &mut Window, &mut App)>;
pub type ReactionCallback = Arc<dyn Fn(String, String, &mut Window, &mut App)>;
pub type LightboxCallback = Arc<dyn Fn(LightboxImage, &mut Window, &mut App)>;
pub type ImageAttachmentCallback = Arc<dyn Fn(ImageAttachment, &mut Window, &mut App)>;
pub type AudioAttachmentCallback = Arc<dyn Fn(AudioAttachment, &mut Window, &mut App)>;
pub type VoiceSeekCallback = Arc<dyn Fn(String, f32, &mut Window, &mut App)>;

/// Callbacks supplied by [`crate::views::chat::message_list::MessageListView`] (or
/// [`MessageBubble`]) when rendering a single message row.
pub struct MessageBubbleActions {
    pub on_reply: MessageCallback,
    pub on_toggle_reaction_picker: StringCallback,
    pub on_toggle_reaction: ReactionCallback,
    pub on_copy: StringCallback,
    pub on_report: StringCallback,
    pub on_jump_to_message: StringCallback,
    pub on_open_lightbox: LightboxCallback,
    pub on_retry_image: ImageAttachmentCallback,
    pub on_voice_toggle: AudioAttachmentCallback,
    pub on_voice_seek: VoiceSeekCallback,
    pub on_toggle_context_menu: StringCallback,
}

/// Pre-resolved visual inputs for rendering a message row inside a virtualized list.
pub struct MessageBubbleRenderProps<'a> {
    pub message: &'a Message,
    pub cluster: ClusterPosition,
    pub is_group: bool,
    pub highlighted: bool,
    pub reaction_picker_open: bool,
    pub context_menu_open: bool,
    pub sender_avatar: Option<Arc<RenderImage>>,
    pub cached_image: Option<CachedChatImage>,
    pub image_error: Option<String>,
    pub gif_view: Option<Entity<GifEmbedView>>,
    pub bsky_post: Option<BlueskyPostPreview>,
    pub bsky_failed: bool,
    pub voice_snapshot: PlaybackSnapshot,
    pub voice_loading: bool,
    pub voice_error: Option<String>,
    pub actions: &'a MessageBubbleActions,
}

/// Renders a single message bubble row (system pill or full rich message bubble)
/// using exclusively `CatbirdTheme` tokens.
pub fn render_message_bubble_row(props: MessageBubbleRenderProps<'_>, cx: &App) -> AnyElement {
    let theme = CatbirdTheme::global(cx);
    let c = theme.colors;
    let message = props.message;

    // 1. System / history-boundary pill
    if message.message_type == "system" || message.message_type == "event" {
        let label = if message.content.trim().is_empty() {
            "Conversation event".to_string()
        } else {
            message.content.clone()
        };
        return div()
            .id(SharedString::from(format!("msg-system-{}", message.id)))
            .flex()
            .flex_row()
            .justify_center()
            .w_full()
            .px(theme.space_4())
            .py(theme.space_2())
            .child(
                div()
                    .px(theme.space_3())
                    .py(theme.space_1())
                    .rounded(theme.radius_pill())
                    .bg(c.bg_surface)
                    .border_1()
                    .border_color(c.border_subtle)
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .child(label),
            )
            .into_any_element();
    }

    let stores = AppStores::global(cx);
    let own_did = stores.auth.read(cx).current_did();
    let own_norm = own_did.map(normalize_did_key);
    let sender_norm = normalize_did_key(&message.sender_did);
    let is_own = message
        .is_own
        .unwrap_or_else(|| own_norm.as_deref() == Some(sender_norm.as_str()));

    let profiles = stores.profiles.read(cx);
    let sender_name = if is_own {
        "You".to_string()
    } else {
        let resolved = profiles.display_label(&sender_norm);
        if resolved != sender_norm {
            resolved
        } else if !message.sender_handle.trim().is_empty() {
            format!("@{}", message.sender_handle.trim_start_matches('@'))
        } else {
            resolved
        }
    };

    let show_sender_name = !is_own
        && props.is_group
        && matches!(
            props.cluster,
            ClusterPosition::Single | ClusterPosition::First
        );
    let show_avatar = !is_own
        && matches!(
            props.cluster,
            ClusterPosition::Single | ClusterPosition::Last
        );

    let parsed = parse_message_envelope(&message.content);
    let bsky_ref = extract_bluesky_post_ref_str(message, &parsed.text);
    let link_embed = message.embed.as_ref().and_then(parse_link_embed);
    let has_gif_embed = message.embed.as_ref().and_then(parse_gif_embed).is_some();

    let display_text = if let Some(ref bsky) = bsky_ref
        && parsed.text.trim() == bsky.as_str()
    {
        String::new()
    } else {
        parsed.text.clone()
    };

    let bubble_bg = if is_own { c.accent } else { c.bg_surface };
    let bubble_fg = if is_own { c.on_accent } else { c.text_primary };
    let bubble_muted = if is_own {
        with_alpha(c.on_accent, 0.78)
    } else {
        c.text_secondary
    };
    let bubble_border = if props.highlighted {
        c.warning
    } else if is_own {
        c.accent
    } else {
        c.border_subtle
    };

    let mut bubble = div()
        .id(SharedString::from(format!("msg-bubble-{}", message.id)))
        .flex()
        .flex_col()
        .gap(theme.space_2())
        .max_w(px(520.0))
        .px(theme.space_3())
        .py(theme.space_2())
        .rounded(theme.radius_lg())
        .bg(bubble_bg)
        .border_1()
        .border_color(bubble_border)
        .text_color(bubble_fg)
        .on_mouse_down(MouseButton::Right, {
            let msg_id = message.id.clone();
            let on_ctx = Arc::clone(&props.actions.on_toggle_context_menu);
            move |_ev, window, cx| {
                on_ctx(msg_id.clone(), window, cx);
            }
        });

    // Clickable reply quote
    if let Some(reply) = parsed.reply.as_ref() {
        let reply_sender =
            if own_norm.as_deref() == Some(normalize_did_key(&reply.sender_did).as_str()) {
                "You".to_string()
            } else {
                profiles.display_label(&reply.sender_did)
            };
        let reply_preview = {
            let extracted = extract_message_preview(Some(&reply.preview));
            if extracted.is_empty() {
                "Original message".to_string()
            } else {
                extracted
            }
        };
        let quote_bg = if is_own {
            with_alpha(c.on_accent, 0.14)
        } else {
            c.bg_container_high
        };
        let quote_bar = if is_own { c.on_accent } else { c.accent };
        let target_id = reply.message_id.clone();
        let on_jump = Arc::clone(&props.actions.on_jump_to_message);

        bubble = bubble.child(
            div()
                .id(SharedString::from(format!(
                    "msg-reply-quote-{}",
                    message.id
                )))
                .flex()
                .flex_col()
                .gap(theme.space_fine())
                .px(theme.space_2())
                .py(theme.space_1())
                .rounded(theme.radius_sm())
                .bg(quote_bg)
                .border_l_4()
                .border_color(quote_bar)
                .cursor_pointer()
                .on_click(move |_ev, window, cx| {
                    on_jump(target_id.clone(), window, cx);
                })
                .child(
                    div()
                        .text_size(theme.font_size_caption())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(bubble_fg)
                        .child(reply_sender),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(theme.font_size_caption())
                        .text_color(bubble_muted)
                        .child(reply_preview),
                ),
        );
    }

    // Inline decrypted encrypted MessageImage
    if let Some(img_att) = message.image.as_ref() {
        let (disp_w, disp_h) = inline_image_display_size(img_att.width, img_att.height);
        let placeholder_bg = if is_own {
            with_alpha(c.on_accent, 0.12)
        } else {
            c.bg_container_high
        };

        if let Some(cached) = props.cached_image.clone() {
            let alt = img_att.alt_text.clone();
            let lightbox_payload = LightboxImage {
                blob_id: img_att.blob_id.clone(),
                render_image: Arc::clone(&cached.render_image),
                raw_bytes: cached.raw_bytes,
                content_type: cached.content_type,
                alt_text: alt.clone(),
                width: cached.width,
                height: cached.height,
            };
            let on_open_lightbox = Arc::clone(&props.actions.on_open_lightbox);

            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!("msg-image-{}", img_att.blob_id)))
                    .relative()
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .rounded(theme.radius_md())
                    .overflow_hidden()
                    .bg(placeholder_bg)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| {
                        on_open_lightbox(lightbox_payload.clone(), window, cx);
                    })
                    .child(
                        img(cached.render_image)
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .object_fit(ObjectFit::Cover),
                    )
                    .when_some(alt.filter(|a| !a.trim().is_empty()), |el, alt_text| {
                        el.child(
                            div()
                                .absolute()
                                .bottom(theme.space_1())
                                .left(theme.space_1())
                                .px(theme.space_2())
                                .py(theme.space_fine())
                                .rounded(theme.radius_xs())
                                .bg(with_alpha(c.bg_app, 0.80))
                                .text_size(theme.font_size_caption())
                                .text_color(c.text_primary)
                                .child(format!("ALT: {alt_text}")),
                        )
                    }),
            );
        } else if let Some(err) = props.image_error.clone() {
            let att_retry = img_att.clone();
            let on_retry = Arc::clone(&props.actions.on_retry_image);
            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-image-err-{}",
                        img_att.blob_id
                    )))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_2())
                    .w(px(disp_w))
                    .h(px(disp_h.min(160.0)))
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(placeholder_bg)
                    .border_1()
                    .border_color(c.danger)
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(bubble_fg)
                            .child(format!("Could not load image: {err}")),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "msg-image-retry-{}",
                                img_att.blob_id
                            )))
                            .px(theme.space_3())
                            .py(theme.space_1())
                            .rounded(theme.radius_sm())
                            .bg(c.bg_elevated)
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.text_primary)
                            .cursor_pointer()
                            .on_click(move |_ev, window, cx| {
                                on_retry(att_retry.clone(), window, cx);
                            })
                            .child("Retry"),
                    ),
            );
        } else {
            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-image-loading-{}",
                        img_att.blob_id
                    )))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(theme.space_1())
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .rounded(theme.radius_md())
                    .bg(placeholder_bg)
                    .child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(bubble_muted)
                            .child("Decrypting image…"),
                    ),
            );
        }
    }

    // Seekable VoicePlayer backed by AudioPlayerController
    let voice_att = message.audio.as_ref().or(message.audio_attachment.as_ref());
    if let Some(audio) = voice_att {
        let is_active =
            props.voice_snapshot.active_blob_id.as_deref() == Some(audio.blob_id.as_str());
        let is_playing = is_active && props.voice_snapshot.is_playing;
        let progress = if is_active {
            props.voice_snapshot.progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let duration_ms = if is_active && props.voice_snapshot.duration_ms > 0 {
            props.voice_snapshot.duration_ms
        } else {
            audio.duration_ms
        };
        let pos_ms = if is_active {
            props.voice_snapshot.position_ms
        } else {
            0
        };
        let bars = resample_waveform(&audio.waveform, VOICE_WAVEFORM_BAR_COUNT);
        let active_bar_cutoff = (progress * bars.len() as f32).round() as usize;
        let play_bg = if is_own { c.on_accent } else { c.accent };
        let play_fg = if is_own { c.accent } else { c.on_accent };
        let bar_active_color = if is_own { c.on_accent } else { c.accent };
        let bar_idle_color = if is_own {
            with_alpha(c.on_accent, 0.36)
        } else {
            c.border_prominent
        };
        let audio_for_toggle = audio.clone();
        let on_voice_toggle = Arc::clone(&props.actions.on_voice_toggle);
        let min_h = theme.min_hit_target();

        bubble = bubble.child(
            div()
                .id(SharedString::from(format!("msg-voice-{}", audio.blob_id)))
                .flex()
                .flex_col()
                .gap(theme.space_2())
                .w(px(300.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(theme.space_2())
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "msg-voice-play-{}",
                                    audio.blob_id
                                )))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .w(min_h)
                                .h(min_h)
                                .rounded(theme.radius_pill())
                                .bg(play_bg)
                                .text_color(play_fg)
                                .text_size(theme.font_size_caption())
                                .font_weight(FontWeight::BOLD)
                                .cursor_pointer()
                                .on_click(move |_ev, window, cx| {
                                    on_voice_toggle(audio_for_toggle.clone(), window, cx);
                                })
                                .child(if props.voice_loading {
                                    "…"
                                } else if is_playing {
                                    "❚❚"
                                } else {
                                    "▶"
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(theme.space_1())
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(theme.space_fine())
                                        .h(px(theme.tokens.space.s8))
                                        .children(bars.into_iter().enumerate().map(|(i, amp)| {
                                            let bar_h = (amp * 28.0).clamp(4.0, 28.0);
                                            let ratio =
                                                (i as f32 + 0.5) / VOICE_WAVEFORM_BAR_COUNT as f32;
                                            let blob_id = audio.blob_id.clone();
                                            let on_seek = Arc::clone(&props.actions.on_voice_seek);
                                            let bar_color = if i < active_bar_cutoff {
                                                bar_active_color
                                            } else {
                                                bar_idle_color
                                            };
                                            div()
                                                .id(SharedString::from(format!(
                                                    "msg-voice-bar-{}-{i}",
                                                    audio.blob_id
                                                )))
                                                .flex_1()
                                                .h(px(bar_h))
                                                .rounded(theme.radius_pill())
                                                .bg(bar_color)
                                                .cursor_pointer()
                                                .on_click(move |_ev, window, cx| {
                                                    on_seek(blob_id.clone(), ratio, window, cx);
                                                })
                                        })),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .justify_between()
                                        .text_size(theme.font_size_caption())
                                        .text_color(bubble_muted)
                                        .child(format_duration_ms(pos_ms))
                                        .child(format_duration_ms(duration_ms)),
                                ),
                        ),
                )
                .when_some(
                    audio
                        .transcript
                        .as_deref()
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(ToOwned::to_owned),
                    |el, transcript| {
                        el.child(
                            div()
                                .pt(theme.space_1())
                                .border_t_1()
                                .border_color(with_alpha(bubble_muted, 0.28))
                                .text_size(theme.font_size_caption())
                                .text_color(bubble_muted)
                                .child(transcript),
                        )
                    },
                )
                .when_some(props.voice_error.clone(), |el, err| {
                    el.child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(c.danger)
                            .child(err),
                    )
                }),
        );
    }

    // Streaming 3B GifEmbedView
    if has_gif_embed && let Some(gif_entity) = props.gif_view {
        bubble = bubble.child(gif_entity);
    }

    // Text content with strictly validated https:// links
    if !display_text.is_empty() {
        let segments = tokenize_urls(&display_text);
        let link_color = if is_own { c.on_accent } else { c.accent_text };

        if segments.iter().all(|s| matches!(s, TextSegment::Text(_))) {
            bubble = bubble.child(
                div()
                    .text_size(theme.font_size_body())
                    .text_color(bubble_fg)
                    .child(display_text.clone()),
            );
        } else {
            bubble = bubble.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(theme.space_fine())
                    .text_size(theme.font_size_body())
                    .children(
                        segments
                            .into_iter()
                            .enumerate()
                            .map(|(idx, seg)| match seg {
                                TextSegment::Text(t) => {
                                    div().text_color(bubble_fg).child(t).into_any_element()
                                }
                                TextSegment::Link { href, label } => {
                                    let href_open = href.clone();
                                    div()
                                        .id(SharedString::from(format!(
                                            "msg-link-{}-{idx}",
                                            message.id
                                        )))
                                        .text_color(link_color)
                                        .underline()
                                        .cursor_pointer()
                                        .on_click(move |_ev, _w, _cx| {
                                            let _ = open_https_url(&href_open);
                                        })
                                        .child(label)
                                        .into_any_element()
                                }
                            }),
                    ),
            );
        }
    }

    // Bluesky Post Card (hydrated via app.bsky.feed.getPosts, strictly https://)
    if let Some(bsky_raw) = bsky_ref {
        let card_bg = if is_own {
            with_alpha(c.on_accent, 0.12)
        } else {
            c.bg_elevated
        };
        if let Some(post) = props.bsky_post {
            let web_url = post.web_url.clone();
            let author_title = post
                .author_display_name
                .clone()
                .unwrap_or_else(|| format!("@{}", post.author_handle));
            let stats = [
                post.reply_count
                    .filter(|&n| n > 0)
                    .map(|n| format!("{n} replies")),
                post.repost_count
                    .filter(|&n| n > 0)
                    .map(|n| format!("{n} reposts")),
                post.like_count
                    .filter(|&n| n > 0)
                    .map(|n| format!("{n} likes")),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");

            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!("msg-bsky-card-{}", message.id)))
                    .flex()
                    .flex_col()
                    .gap(theme.space_2())
                    .p(theme.space_3())
                    .rounded(theme.radius_md())
                    .bg(card_bg)
                    .border_1()
                    .border_color(if is_own {
                        with_alpha(c.on_accent, 0.25)
                    } else {
                        c.border_subtle
                    })
                    .cursor_pointer()
                    .on_click(move |_ev, _w, _cx| {
                        let _ = open_https_url(&web_url);
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(theme.space_2())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(bubble_fg)
                                            .child(author_title),
                                    )
                                    .child(
                                        div()
                                            .text_size(theme.font_size_caption())
                                            .text_color(bubble_muted)
                                            .child(format!("@{}", post.author_handle)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(theme.font_size_caption())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_own { c.on_accent } else { c.accent_text })
                                    .child("Bluesky"),
                            ),
                    )
                    .when(!post.text.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(bubble_fg)
                                .child(post.text),
                        )
                    })
                    .when(!stats.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(theme.font_size_caption())
                                .text_color(bubble_muted)
                                .child(stats),
                        )
                    }),
            );
        } else if !props.bsky_failed {
            bubble = bubble.child(
                div()
                    .p(theme.space_2())
                    .rounded(theme.radius_sm())
                    .bg(card_bg)
                    .text_size(theme.font_size_caption())
                    .text_color(bubble_muted)
                    .child("Loading Bluesky post…"),
            );
        } else if let Some(fallback_url) = parse_bluesky_post_ref(&bsky_raw)
            .and_then(|r| r.canonical_web_url(None))
            .or_else(|| validate_https_url(&bsky_raw))
        {
            let url_open = fallback_url.clone();
            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-bsky-fallback-{}",
                        message.id
                    )))
                    .p(theme.space_2())
                    .rounded(theme.radius_sm())
                    .bg(card_bg)
                    .text_size(theme.font_size_caption())
                    .text_color(if is_own { c.on_accent } else { c.accent_text })
                    .underline()
                    .cursor_pointer()
                    .on_click(move |_ev, _w, _cx| {
                        let _ = open_https_url(&url_open);
                    })
                    .child(fallback_url),
            );
        }
    }

    // Link Preview Card (strictly https://)
    if let Some(link) = link_embed {
        let card_bg = if is_own {
            with_alpha(c.on_accent, 0.12)
        } else {
            c.bg_elevated
        };
        let url_open = link.url.clone();
        bubble = bubble.child(
            div()
                .id(SharedString::from(format!("msg-link-card-{}", message.id)))
                .flex()
                .flex_col()
                .gap(theme.space_fine())
                .p(theme.space_3())
                .rounded(theme.radius_md())
                .bg(card_bg)
                .border_1()
                .border_color(if is_own {
                    with_alpha(c.on_accent, 0.25)
                } else {
                    c.border_subtle
                })
                .cursor_pointer()
                .on_click(move |_ev, _w, _cx| {
                    let _ = open_https_url(&url_open);
                })
                .when(!link.domain.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(bubble_muted)
                            .child(link.domain),
                    )
                })
                .when_some(link.title, |el, title| {
                    el.child(
                        div()
                            .text_size(theme.font_size_caption())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(bubble_fg)
                            .child(title),
                    )
                })
                .when_some(link.description, |el, desc| {
                    el.child(
                        div()
                            .text_size(theme.font_size_caption())
                            .text_color(bubble_muted)
                            .child(desc),
                    )
                }),
        );
    }

    // Timestamp & delivery status line inside bubble footer
    let time_str = format_clock_time(&message.timestamp);
    let status_label = if is_own && !message.status.is_empty() {
        Some(message.status.clone())
    } else {
        None
    };
    bubble = bubble.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(theme.space_2())
            .when(!time_str.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(bubble_muted)
                        .child(time_str),
                )
            })
            .when_some(status_label, |el, st| {
                el.child(
                    div()
                        .text_size(theme.font_size_caption())
                        .text_color(if st == "failed" {
                            c.danger
                        } else {
                            bubble_muted
                        })
                        .child(st),
                )
            }),
    );

    // Folded reaction pills + quick reaction picker
    let pills = folded_reaction_pills(message, own_did);
    let has_reactions_row = !pills.is_empty() || props.reaction_picker_open;

    let reactions_row = has_reactions_row.then(|| {
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(theme.space_1())
            .pt(theme.space_fine());

        for pill in pills {
            let msg_id = message.id.clone();
            let emoji = pill.emoji.clone();
            let on_toggle = Arc::clone(&props.actions.on_toggle_reaction);
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-react-pill-{}-{}",
                        message.id, pill.emoji
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_1())
                    .px(theme.space_2())
                    .py(theme.space_fine())
                    .rounded(theme.radius_pill())
                    .bg(if pill.own_reacted {
                        c.accent_soft
                    } else {
                        c.bg_surface
                    })
                    .border_1()
                    .border_color(if pill.own_reacted {
                        c.accent
                    } else {
                        c.border_subtle
                    })
                    .text_size(theme.font_size_caption())
                    .text_color(if pill.own_reacted {
                        c.accent_text
                    } else {
                        c.text_primary
                    })
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| {
                        on_toggle(msg_id.clone(), emoji.clone(), window, cx);
                    })
                    .child(pill.emoji)
                    .child(pill.count.to_string()),
            );
        }

        if props.reaction_picker_open {
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-react-picker-{}",
                        message.id
                    )))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(theme.space_1())
                    .px(theme.space_2())
                    .py(theme.space_fine())
                    .rounded(theme.radius_pill())
                    .bg(c.bg_elevated)
                    .border_1()
                    .border_color(c.border_prominent)
                    .children(QUICK_REACTION_EMOJIS.into_iter().map(|emoji| {
                        let msg_id = message.id.clone();
                        let emoji_str = emoji.to_string();
                        let on_toggle = Arc::clone(&props.actions.on_toggle_reaction);
                        div()
                            .id(SharedString::from(format!(
                                "msg-quick-react-{}-{emoji}",
                                message.id
                            )))
                            .px(theme.space_1())
                            .py(theme.space_fine())
                            .rounded(theme.radius_sm())
                            .text_size(theme.font_size_body())
                            .cursor_pointer()
                            .on_click(move |_ev, window, cx| {
                                on_toggle(msg_id.clone(), emoji_str.clone(), window, cx);
                            })
                            .child(emoji)
                    })),
            );
        }

        row
    });

    // Hover / Context actions bar: Reply, React, Copy, Report
    let copy_text_payload = if !display_text.is_empty() {
        display_text
    } else if !parsed.text.is_empty() {
        parsed.text
    } else {
        message.content.clone()
    };
    let msg_for_reply = message.clone();
    let msg_id_for_react = message.id.clone();
    let sender_for_report = sender_norm.clone();
    let on_reply = Arc::clone(&props.actions.on_reply);
    let on_react_open = Arc::clone(&props.actions.on_toggle_reaction_picker);
    let on_copy = Arc::clone(&props.actions.on_copy);
    let on_report = Arc::clone(&props.actions.on_report);

    let row_group = SharedString::from(format!("msg-row-group-{}", message.id));
    let keep_actions_visible = props.reaction_picker_open || props.context_menu_open;

    let action_bar = div()
        .id(SharedString::from(format!("msg-actions-{}", message.id)))
        .flex()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .gap(theme.space_1())
        .when(!keep_actions_visible, |el| {
            el.opacity(0.0)
                .group_hover(row_group.clone(), |style| style.opacity(1.0))
        })
        .child(
            div()
                .id(SharedString::from(format!(
                    "msg-action-reply-{}",
                    message.id
                )))
                .px(theme.space_2())
                .py(theme.space_fine())
                .rounded(theme.radius_xs())
                .bg(c.bg_container_high)
                .text_size(theme.font_size_caption())
                .text_color(c.text_secondary)
                .cursor_pointer()
                .on_click(move |_ev, window, cx| {
                    on_reply(msg_for_reply.clone(), window, cx);
                })
                .child("Reply"),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "msg-action-react-{}",
                    message.id
                )))
                .px(theme.space_2())
                .py(theme.space_fine())
                .rounded(theme.radius_xs())
                .bg(c.bg_container_high)
                .text_size(theme.font_size_caption())
                .text_color(c.text_secondary)
                .cursor_pointer()
                .on_click(move |_ev, window, cx| {
                    on_react_open(msg_id_for_react.clone(), window, cx);
                })
                .child("React"),
        )
        .when(!copy_text_payload.trim().is_empty(), |el| {
            el.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-action-copy-{}",
                        message.id
                    )))
                    .px(theme.space_2())
                    .py(theme.space_fine())
                    .rounded(theme.radius_xs())
                    .bg(c.bg_container_high)
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| {
                        on_copy(copy_text_payload.clone(), window, cx);
                    })
                    .child("Copy"),
            )
        })
        .when(!is_own && props.context_menu_open, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-action-report-{}",
                        message.id
                    )))
                    .px(theme.space_2())
                    .py(theme.space_fine())
                    .rounded(theme.radius_xs())
                    .bg(c.danger_bg)
                    .border_1()
                    .border_color(c.danger)
                    .text_size(theme.font_size_caption())
                    .text_color(c.danger)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| {
                        on_report(sender_for_report.clone(), window, cx);
                    })
                    .child("Report"),
            )
        })
        .when(!is_own && !props.context_menu_open, |el| {
            let msg_id_ctx = message.id.clone();
            let on_ctx = Arc::clone(&props.actions.on_toggle_context_menu);
            el.child(
                div()
                    .id(SharedString::from(format!(
                        "msg-action-more-{}",
                        message.id
                    )))
                    .px(theme.space_2())
                    .py(theme.space_fine())
                    .rounded(theme.radius_xs())
                    .bg(c.bg_container_high)
                    .text_size(theme.font_size_caption())
                    .text_color(c.text_secondary)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| {
                        on_ctx(msg_id_ctx.clone(), window, cx);
                    })
                    .child("More"),
            )
        });

    let avatar_size = theme.tokens.control.avatar.sm;
    let avatar_indent = px(avatar_size + theme.tokens.space.s2);

    let mut bubble_line = div()
        .flex()
        .flex_row()
        .items_end()
        .gap(theme.space_2())
        .when(!is_own, |el| {
            if show_avatar {
                el.child(render_avatar_badge(
                    props.sender_avatar,
                    &sender_name,
                    &sender_norm,
                    avatar_size,
                    theme,
                ))
            } else {
                el.child(div().flex_shrink_0().w(px(avatar_size)).h(px(1.0)))
            }
        });
    if is_own {
        bubble_line = bubble_line.child(action_bar).child(bubble);
    } else {
        bubble_line = bubble_line.child(bubble).child(action_bar);
    }

    let column = div()
        .flex()
        .flex_col()
        .gap(theme.space_fine())
        .when(is_own, |el| el.items_end())
        .when(!is_own, |el| el.items_start())
        .when(show_sender_name, |el| {
            el.child(
                div()
                    .pl(avatar_indent)
                    .text_size(theme.font_size_caption())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.text_secondary)
                    .child(sender_name.clone()),
            )
        })
        .child(bubble_line)
        .when_some(reactions_row, |el, r| {
            el.child(div().when(!is_own, |d| d.pl(avatar_indent)).child(r))
        });

    let row_bg = if props.highlighted {
        with_alpha(c.warning, 0.14)
    } else {
        with_alpha(c.bg_app, 0.0)
    };

    div()
        .id(SharedString::from(format!("msg-row-{}", message.id)))
        .group(row_group)
        .flex()
        .flex_row()
        .items_end()
        .w_full()
        .px(theme.space_4())
        .py(theme.space_1())
        .bg(row_bg)
        .when(is_own, |el| el.justify_end())
        .when(!is_own, |el| el.justify_start())
        .child(column)
        .into_any_element()
}

/// Standalone `Entity<MessageBubble>` wrapper for embedding or testing a single
/// message bubble outside `MessageListView`.
pub struct MessageBubble {
    pub message: Message,
    pub cluster: ClusterPosition,
    pub is_group: bool,
    pub highlighted: bool,
    reaction_picker_open: bool,
    context_menu_open: bool,
}

/// Alias matching Task 9 plan naming (`MessageBubbleView`).
pub type MessageBubbleView = MessageBubble;

impl MessageBubble {
    pub fn new(message: Message, is_group: bool) -> Self {
        Self {
            message,
            cluster: ClusterPosition::Single,
            is_group,
            highlighted: false,
            reaction_picker_open: false,
            context_menu_open: false,
        }
    }

    pub fn set_highlighted(&mut self, highlighted: bool, cx: &mut Context<Self>) {
        self.highlighted = highlighted;
        cx.notify();
    }
}

impl Render for MessageBubble {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let voice_snapshot = cx
            .try_global::<AudioPlayerController>()
            .map(|a| a.snapshot())
            .unwrap_or_else(|| PlaybackSnapshot::idle(None));

        let weak = cx.weak_entity();
        let actions = MessageBubbleActions {
            on_reply: Arc::new(|msg, _w, cx| {
                let cid = msg.conversation_id.clone();
                let messages = AppStores::global(cx).messages.clone();
                messages.update(cx, |m, cx| m.set_reply_target(cid, msg, cx));
            }),
            on_toggle_reaction_picker: Arc::new({
                let weak = weak.clone();
                move |_id, _w, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.reaction_picker_open = !this.reaction_picker_open;
                        cx.notify();
                    });
                }
            }),
            on_toggle_reaction: Arc::new(|_msg_id, _emoji, _w, _cx| {}),
            on_copy: Arc::new(|text, _w, cx| {
                crate::platform::clipboard::copy_text(cx, text);
            }),
            on_report: Arc::new(|_did, _w, _cx| {}),
            on_jump_to_message: Arc::new(|msg_id, _w, cx| {
                let messages = AppStores::global(cx).messages.clone();
                messages.update(cx, |m, cx| m.set_highlight(Some(msg_id), cx));
            }),
            on_open_lightbox: Arc::new(|_img, _w, _cx| {}),
            on_retry_image: Arc::new(|_att, _w, _cx| {}),
            on_voice_toggle: Arc::new(|_att, _w, _cx| {}),
            on_voice_seek: Arc::new(|blob_id, ratio, _w, cx| {
                if let Some(audio) = cx.try_global::<AudioPlayerController>() {
                    audio.seek_ratio_for(&blob_id, ratio);
                }
            }),
            on_toggle_context_menu: Arc::new(move |_id, _w, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.context_menu_open = !this.context_menu_open;
                    cx.notify();
                });
            }),
        };

        render_message_bubble_row(
            MessageBubbleRenderProps {
                message: &self.message,
                cluster: self.cluster,
                is_group: self.is_group,
                highlighted: self.highlighted,
                reaction_picker_open: self.reaction_picker_open,
                context_menu_open: self.context_menu_open,
                sender_avatar: None,
                cached_image: None,
                image_error: None,
                gif_view: None,
                bsky_post: None,
                bsky_failed: false,
                voice_snapshot,
                voice_loading: false,
                voice_error: None,
                actions: &actions,
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sample_msg(id: &str, content: &str) -> Message {
        Message {
            id: id.to_string(),
            conversation_id: "c1".to_string(),
            sender_did: "did:plc:alice0000000000000000000".to_string(),
            sender_handle: "alice.bsky.social".to_string(),
            content: content.to_string(),
            timestamp: "2026-12-23T12:00:00Z".to_string(),
            sequence_number: 1,
            status: "sent".to_string(),
            is_own: Some(false),
            message_type: "text".to_string(),
            image: None,
            audio: None,
            audio_attachment: None,
            embed: None,
            reactions: HashMap::new(),
        }
    }

    #[test]
    fn reply_envelope_roundtrip_and_plain_text_passthrough() {
        let target = sample_msg("m-orig", "Original text");
        let serialized = format_reply_payload("Got it!", &target);
        let parsed = parse_message_envelope(&serialized);
        assert_eq!(parsed.text, "Got it!");
        let reply = parsed.reply.expect("reply metadata present");
        assert_eq!(reply.message_id, "m-orig");
        assert_eq!(reply.sender_did, "did:plc:alice0000000000000000000");
        assert_eq!(reply.preview, "Original text");

        let plain = parse_message_envelope("{not valid json");
        assert_eq!(plain.text, "{not valid json");
        assert!(plain.reply.is_none());
    }

    #[test]
    fn link_embed_and_url_tokenizer_enforce_strict_https() {
        let good = serde_json::json!({
            "type": "link",
            "data": {
                "url": "https://catbird.blue/docs",
                "title": "Catbird Docs",
                "description": "Encrypted chat"
            }
        });
        let parsed = parse_link_embed(&good).expect("https link allowed");
        assert_eq!(parsed.domain, "catbird.blue");
        assert_eq!(parsed.title.as_deref(), Some("Catbird Docs"));

        let bad_http = serde_json::json!({
            "type": "link",
            "data": { "url": "http://insecure.example.com" }
        });
        assert!(parse_link_embed(&bad_http).is_none());

        let bad_js = serde_json::json!({
            "type": "link",
            "data": { "url": "javascript:alert(1)" }
        });
        assert!(parse_link_embed(&bad_js).is_none());

        let tokens = tokenize_urls("Check https://catbird.blue, and http://no.example!");
        assert_eq!(
            tokens,
            vec![
                TextSegment::Text("Check ".to_string()),
                TextSegment::Link {
                    href: "https://catbird.blue/".to_string(),
                    label: "https://catbird.blue".to_string(),
                },
                TextSegment::Text(",".to_string()),
                TextSegment::Text(" and http://no.example!".to_string()),
            ]
        );
    }

    #[test]
    fn folded_reaction_pills_dedup_did_fragments_and_mark_own_reaction() {
        let mut msg = sample_msg("m1", "hi");
        msg.reactions.insert(
            "👍".to_string(),
            vec![
                "did:plc:alice0000000000000000000".to_string(),
                "did:plc:alice0000000000000000000#device-2".to_string(),
                "did:plc:bob000000000000000000000".to_string(),
            ],
        );
        msg.reactions.insert(
            "🔥".to_string(),
            vec!["did:plc:bob000000000000000000000".to_string()],
        );

        let pills = folded_reaction_pills(&msg, Some("did:plc:alice0000000000000000000"));
        assert_eq!(pills.len(), 2);
        assert_eq!(pills[0].emoji, "👍");
        assert_eq!(pills[0].count, 2);
        assert!(pills[0].own_reacted);
        assert_eq!(pills[1].emoji, "🔥");
        assert_eq!(pills[1].count, 1);
        assert!(!pills[1].own_reacted);
    }
}
