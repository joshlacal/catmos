//! Message bubble renderer (`MessageBubble` / `MessageBubbleView`): text bubbles,
//! system events, clickable reply quotes, folded reaction pills +
//! quick reaction picker, inline decrypted BGRA `MessageImage` with lightbox trigger,
//! seekable voice waveforms, streaming 3B `GifEmbedView` slot, Bluesky post cards,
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

use crate::assets::{CatmosIcon, catbird_brand_mark, catmos_icon};
use crate::audio::{AudioPlayerController, PlaybackSnapshot};
use crate::gif::GifEmbedView;
use crate::state::AppStores;
use crate::state::conversations::extract_message_preview;
use crate::theme::{CatbirdTheme, ContrastMode};
use crate::views::chat::media_cache::{
    BlueskyPostPreview, CachedChatImage, format_clock_time, format_duration_ms, open_https_url,
    parse_bluesky_post_ref, render_avatar_badge, validate_https_url, with_alpha,
};

/// Default quick reaction emoji palette matching Catmos web & Catbird mobile.
pub const QUICK_REACTION_EMOJIS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🔥"];

const MAX_INLINE_IMAGE_WIDTH_PX: f32 = 340.0;
const MAX_INLINE_IMAGE_HEIGHT_PX: f32 = 300.0;
const MIN_INLINE_IMAGE_DIM_PX: f32 = 96.0;
const VOICE_WAVEFORM_BAR_COUNT: usize = 40;
pub(super) const COMPACT_ACTIONS_BELOW: f32 = 660.0;
const BUBBLE_OUTER_RADIUS_PX: f32 = 14.0;
const BUBBLE_INNER_RADIUS_PX: f32 = 5.0;

/// Position of a bubble within a contiguous cluster of messages from the same sender.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClusterPosition {
    #[default]
    Single,
    First,
    Middle,
    Last,
}

/// Keep single bubbles fully rounded. Only corners that meet another
/// message from the same sender have a smaller radius.
pub const fn bubble_corner_radii(is_own: bool, cluster: ClusterPosition) -> (f32, f32, f32, f32) {
    let outer = BUBBLE_OUTER_RADIUS_PX;
    let top = if starts_cluster(cluster) {
        outer
    } else {
        BUBBLE_INNER_RADIUS_PX
    };
    let bottom = match cluster {
        ClusterPosition::Single | ClusterPosition::Last => outer,
        _ => BUBBLE_INNER_RADIUS_PX,
    };
    if is_own {
        (outer, top, bottom, outer)
    } else {
        (top, outer, outer, bottom)
    }
}

const fn starts_cluster(cluster: ClusterPosition) -> bool {
    matches!(cluster, ClusterPosition::Single | ClusterPosition::First)
}

/// Four points within a run and ten between senders.
pub const fn cluster_vertical_padding(cluster: ClusterPosition) -> (f32, f32) {
    (if starts_cluster(cluster) { 8.0 } else { 2.0 }, 2.0)
}

/// One identity per received run. Group names live in a separate row
/// above the first bubble. Direct messages only need the portrait.
pub(super) const fn sender_identity(
    is_own: bool,
    is_group: bool,
    cluster: ClusterPosition,
) -> (bool, bool) {
    let portrait = !is_own && starts_cluster(cluster);
    (portrait && is_group, portrait)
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
    // Only label a preview with the host the user will actually open.
    let domain = url::Url::parse(&safe_url).ok()?.host_str()?.to_owned();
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

/// Fold a trailing standalone URL into its matching preview. Preserve the
/// original content for copying and leave links in the middle of prose intact.
fn text_before_preview<'a>(text: &'a str, link: Option<&LinkEmbedData>) -> &'a str {
    if let Some(link) = link
        && link.title.is_some()
        && let Some(last) = text.split_whitespace().next_back()
        && last.starts_with("https://")
        && validate_https_url(last).as_deref() == Some(link.url.as_str())
        && let Some(before) = text.trim_end().strip_suffix(last)
        && !before.trim().is_empty()
    {
        return before.trim_end();
    }
    text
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
    pub compact_actions: bool,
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
    let hairline = theme.hairline_subtle();
    let hover_bg = theme.hover_surface();
    let pill_bg = theme.floating_pill_bg();
    let active_glass = theme.active_row_glass();
    let message = props.message;

    // A quiet timestamped event between message runs.
    if message.message_type == "system" || message.message_type == "event" {
        let label = if message.content.trim().is_empty() {
            "Conversation event".to_string()
        } else {
            message.content.clone()
        };
        let is_security_event = label.to_ascii_lowercase().contains("encrypt")
            || label.to_ascii_lowercase().contains("mls");
        return div()
            .id(SharedString::from(format!("msg-system-{}", message.id)))
            .when(props.highlighted, |el| el.bg(theme.active_row_glass()))
            .flex()
            .flex_row()
            .justify_center()
            .w_full()
            .px(theme.space_4())
            .py(px(5.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .text_color(c.text_secondary)
                    .when(is_security_event, |el| {
                        el.child(catmos_icon(CatmosIcon::Lock, 11.5, c.encryption_shield))
                    })
                    .child(div().min_w_0().child(label))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .child(format_clock_time(&message.timestamp)),
                    ),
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

    let (show_sender_name, show_avatar) = sender_identity(is_own, props.is_group, props.cluster);

    let parsed = parse_message_envelope(&message.content);
    let bsky_ref = extract_bluesky_post_ref_str(message, &parsed.text);
    let link_embed = message.embed.as_ref().and_then(parse_link_embed);
    let has_gif_embed = message.embed.as_ref().and_then(parse_gif_embed).is_some();

    let display_text = if let Some(ref bsky) = bsky_ref
        && parsed.text.trim() == bsky.as_str()
    {
        ""
    } else {
        text_before_preview(&parsed.text, link_embed.as_ref())
    };

    let bubble_fg = if is_own { c.on_accent } else { c.text_primary };
    let bubble_muted = if is_own {
        c.on_accent
    } else {
        c.text_secondary
    };
    let (r_tl, r_tr, r_br, r_bl) = bubble_corner_radii(is_own, props.cluster);
    let (pad_top, pad_bottom) = cluster_vertical_padding(props.cluster);

    let mut bubble = div()
        .id(SharedString::from(format!("msg-bubble-{}", message.id)))
        .debug_selector(|| format!("msg-bubble-{}", message.id))
        .flex()
        .flex_col()
        .flex_shrink(1.0)
        .gap(px(4.0))
        .min_w_0()
        .max_w(px(584.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded_tl(px(r_tl))
        .rounded_tr(px(r_tr))
        .rounded_br(px(r_br))
        .rounded_bl(px(r_bl))
        .text_color(bubble_fg)
        .when(is_own, |el| el.bg(theme.bubble_outgoing_gradient()))
        .when(!is_own, |el| {
            el.bg(theme.bubble_incoming_bg())
                .when(theme.contrast == ContrastMode::More, |d| {
                    d.border_1().border_color(hairline)
                })
        })
        .when(props.highlighted, |el| {
            el.border_1().border_color(c.warning)
        })
        .on_mouse_down(MouseButton::Right, {
            let msg_id = message.id.clone();
            let on_ctx = Arc::clone(&props.actions.on_toggle_context_menu);
            move |_ev, window, cx| {
                on_ctx(msg_id.clone(), window, cx);
            }
        });

    // Reserve the final baseline for the timestamp and delivery state.
    let time_str = format_clock_time(&message.timestamp);
    let delivery_indicator: Option<AnyElement> = if is_own && !message.status.is_empty() {
        match message.status.as_str() {
            "delivered" | "read" => {
                Some(catmos_icon(CatmosIcon::CheckCheck, 13.0, bubble_muted).into_any_element())
            }
            "sent" => Some(catmos_icon(CatmosIcon::Check, 13.0, bubble_muted).into_any_element()),
            "failed" => Some(
                div()
                    .debug_selector(|| format!("msg-failed-{}", message.id))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .rounded(px(5.0))
                    .px(px(4.0))
                    .bg(c.bg_elevated)
                    .text_color(c.text_primary)
                    .child(catmos_icon(CatmosIcon::AlertTriangle, 12.0, c.danger))
                    .child("Failed")
                    .into_any_element(),
            ),
            "sending" | "pending" => Some(
                div()
                    .w(px(5.0))
                    .h(px(5.0))
                    .rounded_full()
                    .bg(bubble_muted)
                    .into_any_element(),
            ),
            _ => Some(catmos_icon(CatmosIcon::Check, 13.0, bubble_muted).into_any_element()),
        }
    } else {
        None
    };

    let mut metadata = Some(
        div()
            .debug_selector(|| format!("msg-stamp-{}", message.id))
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .flex_shrink_0()
            .line_height(px(19.0))
            .gap(px(4.0))
            .when(!time_str.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(bubble_muted)
                        .child(time_str),
                )
            })
            .when_some(delivery_indicator, |el, icon| el.child(icon)),
    );

    // Keep the attribution alongside the sender above the bubble. Only
    // the clickable excerpt belongs in the quote inside the message.
    let reply_sender = parsed.reply.as_ref().map(|reply| {
        if own_norm.as_deref() == Some(normalize_did_key(&reply.sender_did).as_str()) {
            "You".to_string()
        } else {
            profiles.display_label(&reply.sender_did)
        }
    });
    if let Some(reply) = parsed.reply.as_ref() {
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
            hover_bg
        };
        let quote_bar = if is_own {
            with_alpha(c.on_accent, 0.78)
        } else {
            c.accent
        };
        let target_id = reply.message_id.clone();
        let on_jump = Arc::clone(&props.actions.on_jump_to_message);

        bubble = bubble.child(
            div()
                .id(SharedString::from(format!(
                    "msg-reply-quote-{}",
                    message.id
                )))
                .flex()
                .flex_row()
                .overflow_hidden()
                .rounded(theme.radius_md())
                .bg(quote_bg)
                .role(gpui::Role::Button)
                .aria_label(format!("Show original message: {reply_preview}"))
                .cursor_pointer()
                .on_click(move |_ev, window, cx| {
                    on_jump(target_id.clone(), window, cx);
                })
                .child(div().w(px(3.0)).flex_shrink_0().bg(quote_bar))
                .child(
                    div().flex_1().min_w_0().px(px(8.0)).py(px(4.0)).child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(11.5))
                            .text_color(bubble_muted)
                            .child(reply_preview),
                    ),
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

        let description = img_att
            .alt_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // This message text is available independently of the decrypted image.
        // Place it first so a Find jump reveals the match even for tall photos.
        if let Some(text) = description {
            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!(
                        "image-description-{}",
                        message.id
                    )))
                    .debug_selector(|| format!("image-description-{}", message.id))
                    // The open button carries the accessible description once
                    // decoded. Until then, expose the same text independently.
                    .when(props.cached_image.is_none(), |el| {
                        el.role(gpui::Role::Image).aria_label(text.to_owned())
                    })
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .min_w_0()
                    .max_w(px(MAX_INLINE_IMAGE_WIDTH_PX))
                    .text_size(theme.font_size_caption())
                    .line_height(px(18.))
                    .text_color(bubble_fg)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .text_color(bubble_muted)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(catmos_icon(CatmosIcon::Image, 13., bubble_muted))
                            .child("Image description"),
                    )
                    .child(text.to_owned()),
            );
        }
        if let Some(cached) = props.cached_image.clone() {
            let lightbox_payload = LightboxImage {
                blob_id: img_att.blob_id.clone(),
                render_image: Arc::clone(&cached.render_image),
                raw_bytes: cached.raw_bytes,
                content_type: cached.content_type,
                alt_text: description.map(str::to_owned),
                width: cached.width,
                height: cached.height,
            };
            let on_open_lightbox = Arc::clone(&props.actions.on_open_lightbox);

            bubble = bubble.child(
                div()
                    .id(SharedString::from(format!("msg-image-{}", img_att.blob_id)))
                    .debug_selector(|| format!("photo-{}", message.id))
                    .role(gpui::Role::Button)
                    .aria_label("Open image")
                    .when_some(description, |el, alt| {
                        el.self_center().aria_description(alt.to_owned())
                    })
                    .relative()
                    .w(px(disp_w))
                    .max_w_full()
                    .aspect_ratio(disp_w / disp_h)
                    .rounded(theme.radius_md())
                    .overflow_hidden()
                    .bg(placeholder_bg)
                    .cursor_pointer()
                    .on_click(move |_ev, window, cx| {
                        on_open_lightbox(lightbox_payload.clone(), window, cx);
                    })
                    .child(
                        img(cached.render_image)
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    ),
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
                    .max_w_full()
                    .min_h(px(disp_h.min(160.0)))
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
                    .max_w_full()
                    .aspect_ratio(disp_w / disp_h)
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

    // Seekable tactile Voice Note player backed by AudioPlayerController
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
            with_alpha(c.on_accent, 0.34)
        } else {
            with_alpha(c.accent, if is_active { 0.36 } else { 0.82 })
        };
        let speed_badge_bg = if is_own {
            with_alpha(c.on_accent, 0.18)
        } else {
            hover_bg
        };
        let duration_text = if is_active && pos_ms > 0 {
            format!(
                "{} / {}",
                format_duration_ms(pos_ms),
                format_duration_ms(duration_ms)
            )
        } else {
            format_duration_ms(duration_ms)
        };
        let audio_for_toggle = audio.clone();
        let on_voice_toggle = Arc::clone(&props.actions.on_voice_toggle);
        let min_h = theme.min_hit_target();
        let transcript = audio
            .transcript
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty());

        let play_icon: AnyElement = if props.voice_loading {
            catmos_icon(CatmosIcon::RefreshCw, 16.0, play_fg).into_any_element()
        } else if is_playing {
            catmos_icon(CatmosIcon::Pause, 16.0, play_fg).into_any_element()
        } else {
            div()
                .pl(px(2.0))
                .child(catmos_icon(CatmosIcon::Play, 16.0, play_fg))
                .into_any_element()
        };

        bubble = bubble.child(
            div()
                .id(SharedString::from(format!("msg-voice-{}", audio.blob_id)))
                .debug_selector(|| format!("msg-voice-{}", audio.blob_id))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .w(px(354.0))
                .max_w_full()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "msg-voice-play-{}",
                                    audio.blob_id
                                )))
                                .debug_selector(|| format!("msg-voice-play-{}", audio.blob_id))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .w(min_h)
                                .h(min_h)
                                .cursor_pointer()
                                .on_click(move |_ev, window, cx| {
                                    on_voice_toggle(audio_for_toggle.clone(), window, cx);
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(36.0))
                                        .rounded_full()
                                        .bg(play_bg)
                                        .child(play_icon),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .h(min_h)
                                .children(bars.into_iter().enumerate().map(|(i, amp)| {
                                    let ratio = (i as f32 + 0.5) / VOICE_WAVEFORM_BAR_COUNT as f32;
                                    let blob_id = audio.blob_id.clone();
                                    let on_seek = Arc::clone(&props.actions.on_voice_seek);
                                    let bar_color = if i < active_bar_cutoff {
                                        bar_active_color
                                    } else {
                                        bar_idle_color
                                    };
                                    // The entire column seeks, including gaps between the bars.
                                    div()
                                        .id(SharedString::from(format!(
                                            "msg-voice-bar-{}-{i}",
                                            audio.blob_id
                                        )))
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(move |_ev, window, cx| {
                                            on_seek(blob_id.clone(), ratio, window, cx);
                                        })
                                        .child(
                                            div()
                                                .w(gpui::relative(0.62))
                                                .h(px((amp * 24.0).clamp(4.0, 24.0)))
                                                .rounded_full()
                                                .bg(bar_color),
                                        )
                                })),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(bubble_fg)
                                .child(duration_text),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.0))
                                .py(px(1.0))
                                .rounded_full()
                                .bg(speed_badge_bg)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(bubble_fg)
                                .child("1×"),
                        ),
                )
                .when_some(transcript, |el, transcript| {
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_end()
                            .justify_between()
                            .min_w_0()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(theme.font_size_caption())
                                    .line_height(px(18.0))
                                    .text_color(bubble_fg)
                                    .child(transcript.to_owned()),
                            )
                            .when(display_text.is_empty(), |row| row.children(metadata.take())),
                    )
                })
                .when_some(props.voice_error.clone(), |el, err| {
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(theme.font_size_caption())
                            .text_color(c.danger)
                            .child(catmos_icon(CatmosIcon::AlertTriangle, 12.0, c.danger))
                            .child(err),
                    )
                }),
        );
    }

    // Streaming 3B GifEmbedView
    if has_gif_embed && let Some(gif_entity) = props.gif_view {
        bubble = bubble.child(gif_entity);
    }

    // Give text its own wrapping width, keeping the clock on the
    // bottom baseline and the sender name outside the bubble.
    if !display_text.is_empty() {
        let segments = tokenize_urls(display_text);
        let link_color = if is_own {
            c.on_accent
        } else {
            theme.incoming_link_color()
        };
        let mut body = div()
            .debug_selector(|| format!("msg-text-{}", message.id))
            .min_w_0()
            .flex_shrink(1.0)
            .text_size(theme.font_size_body())
            .line_height(px(20.0))
            .text_color(bubble_fg);
        if segments.iter().all(|s| matches!(s, TextSegment::Text(_))) {
            body = body.child(display_text.to_owned());
        } else {
            body = body
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(theme.space_fine())
                .children(segments.into_iter().enumerate().map(|(idx, seg)| {
                    match seg {
                        TextSegment::Text(t) => {
                            div().max_w_full().min_w_0().child(t).into_any_element()
                        }
                        TextSegment::Link { href, label } => div()
                            .id(SharedString::from(format!("msg-link-{}-{idx}", message.id)))
                            .debug_selector(|| format!("msg-link-{}-{idx}", message.id))
                            .max_w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(link_color)
                            .underline()
                            .cursor_pointer()
                            .on_click(move |_ev, _w, _cx| {
                                let _ = open_https_url(&href);
                            })
                            .child(label)
                            .into_any_element(),
                    }
                }));
        }
        bubble = bubble.child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .justify_between()
                .min_w_0()
                .gap(px(12.0))
                .child(body)
                .children(metadata.take()),
        );
    }

    // Bluesky Post Card (recessed translucent card with delicate 3px accent strip)
    if let Some(bsky_raw) = bsky_ref {
        let card_bg = if is_own {
            with_alpha(c.on_accent, 0.14)
        } else {
            hover_bg
        };
        let strip_color = if is_own {
            with_alpha(c.on_accent, 0.72)
        } else {
            c.accent
        };
        let ext_color = if is_own {
            with_alpha(c.on_accent, 0.85)
        } else {
            c.accent_text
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
                    .flex_row()
                    .overflow_hidden()
                    .rounded(theme.radius_md())
                    .bg(card_bg)
                    .cursor_pointer()
                    .on_click(move |_ev, _w, _cx| {
                        let _ = open_https_url(&web_url);
                    })
                    .child(div().w(px(3.0)).flex_shrink_0().bg(strip_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .px(px(10.0))
                            .py(px(8.0))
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
                                                    .text_size(px(11.0))
                                                    .text_color(bubble_muted)
                                                    .child(format!("@{}", post.author_handle)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .flex_shrink_0()
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ext_color)
                                            .child("Bluesky")
                                            .child(catmos_icon(
                                                CatmosIcon::ExternalLink,
                                                11.5,
                                                ext_color,
                                            )),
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
                                        .text_size(px(11.0))
                                        .text_color(bubble_muted)
                                        .child(stats),
                                )
                            }),
                    ),
            );
        } else if !props.bsky_failed {
            bubble = bubble.child(
                div()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .rounded(theme.radius_md())
                    .bg(card_bg)
                    .child(div().w(px(3.0)).flex_shrink_0().bg(strip_color))
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .text_size(theme.font_size_caption())
                            .text_color(bubble_muted)
                            .child("Loading Bluesky post…"),
                    ),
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
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .rounded(theme.radius_md())
                    .bg(card_bg)
                    .cursor_pointer()
                    .on_click(move |_ev, _w, _cx| {
                        let _ = open_https_url(&url_open);
                    })
                    .child(div().w(px(3.0)).flex_shrink_0().bg(strip_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(10.0))
                            .py(px(8.0))
                            .text_size(theme.font_size_caption())
                            .text_color(ext_color)
                            .child(catmos_icon(CatmosIcon::ExternalLink, 12.0, ext_color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .underline()
                                    .child(fallback_url),
                            ),
                    ),
            );
        }
    }

    // The host and the title share a baseline when space allows.
    if let Some(link) = link_embed {
        let link_color = if is_own {
            c.on_accent
        } else {
            theme.incoming_link_color()
        };
        let catbird = link.domain == "catbird.blue";
        let url_open = link.url;
        bubble = bubble.child(
            div()
                .id(SharedString::from(format!("msg-link-card-{}", message.id)))
                .flex()
                .flex_row()
                .items_center()
                .min_w_0()
                .gap(px(10.0))
                .pl(px(10.0))
                .border_l(px(3.0))
                .border_color(if is_own { c.on_accent } else { c.accent })
                .cursor_pointer()
                .on_click(move |_ev, _w, _cx| {
                    let _ = open_https_url(&url_open);
                })
                .when(catbird, |el| el.child(catbird_brand_mark(40.0, true)))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .text_size(theme.font_size_caption())
                        .line_height(px(18.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_x(px(10.0))
                                .when_some(link.title, |el, title| {
                                    el.child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .max_w_full()
                                            .text_color(bubble_fg)
                                            .child(title),
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(3.0))
                                        .max_w_full()
                                        .text_color(link_color)
                                        .child(div().min_w_0().child(link.domain))
                                        .child(catmos_icon(
                                            CatmosIcon::ExternalLink,
                                            11.5,
                                            link_color,
                                        )),
                                ),
                        )
                        .when_some(link.description, |el, desc| {
                            el.child(div().text_color(bubble_muted).child(desc))
                        }),
                ),
        );
    }

    // Media-only messages and links without a caption still need a time.
    if let Some(status) = metadata {
        bubble = bubble.child(status);
    }

    // Folded reaction pills + quick reaction picker
    let pills = folded_reaction_pills(message, own_did);
    let has_reactions_row = !pills.is_empty() || props.reaction_picker_open;

    let reactions_row = has_reactions_row.then(|| {
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(4.0));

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
                    .gap(px(4.0))
                    .px(px(7.0))
                    .py(px(2.0))
                    .line_height(px(16.0))
                    .rounded_full()
                    .bg(if is_own {
                        c.bg_elevated
                    } else if pill.own_reacted {
                        active_glass
                    } else {
                        pill_bg
                    })
                    .border_1()
                    .border_color(if pill.own_reacted {
                        with_alpha(c.accent, 0.45)
                    } else {
                        hairline
                    })
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.text_primary)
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
                    .gap(px(2.0))
                    .px(px(6.0))
                    .py(px(3.0))
                    .rounded_full()
                    .bg(pill_bg)
                    .border_1()
                    .border_color(hairline)
                    .shadow(theme.floating_shadow())
                    .children(QUICK_REACTION_EMOJIS.into_iter().map(|emoji| {
                        let msg_id = message.id.clone();
                        let emoji_str = emoji.to_string();
                        let on_toggle = Arc::clone(&props.actions.on_toggle_reaction);
                        div()
                            .id(SharedString::from(format!(
                                "msg-quick-react-{}-{emoji}",
                                message.id
                            )))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .text_size(theme.font_size_body())
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_ev, window, cx| {
                                on_toggle(msg_id.clone(), emoji_str.clone(), window, cx);
                            })
                            .child(emoji)
                    })),
            );
        }

        row
    });

    if let Some(reactions) = reactions_row {
        bubble = bubble.child(reactions);
    }

    // Copy the authored text, including any URL folded into a preview.
    let copy_text_payload = if parsed.text.is_empty() {
        message.content.clone()
    } else {
        parsed.text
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

    let more_button = || {
        let id = message.id.clone();
        let on_toggle = Arc::clone(&props.actions.on_toggle_context_menu);
        div()
            .id(SharedString::from(format!("msg-action-more-{id}")))
            .debug_selector(|| format!("msg-action-more-{id}"))
            .flex()
            .items_center()
            .justify_center()
            .size(px(28.0))
            .flex_shrink_0()
            .rounded_full()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, window, cx| on_toggle(id.clone(), window, cx))
            .child(catmos_icon(
                CatmosIcon::MoreHorizontal,
                14.0,
                c.text_secondary,
            ))
    };

    let action_bar = || {
        div()
            .id(SharedString::from(format!("msg-actions-{}", message.id)))
            .debug_selector(|| format!("msg-actions-{}", message.id))
            .self_center()
            .flex()
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .gap(px(2.0))
            .p(px(1.0))
            .rounded_full()
            .bg(pill_bg)
            .border_1()
            .border_color(hairline)
            .shadow(theme.floating_shadow())
            .when(!keep_actions_visible, |el| {
                el.invisible()
                    .group_hover(row_group.clone(), |style| style.visible())
            })
            .child(
                div()
                    .id(SharedString::from(format!(
                        "msg-action-react-{}",
                        message.id
                    )))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_ev, window, cx| {
                        on_react_open(msg_id_for_react.clone(), window, cx);
                    })
                    .child(catmos_icon(CatmosIcon::Smile, 14.0, c.text_secondary)),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "msg-action-reply-{}",
                        message.id
                    )))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded_full()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_ev, window, cx| {
                        on_reply(msg_for_reply.clone(), window, cx);
                    })
                    .child(catmos_icon(CatmosIcon::Reply, 14.0, c.text_secondary)),
            )
            .when(!copy_text_payload.trim().is_empty(), |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!(
                            "msg-action-copy-{}",
                            message.id
                        )))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded_full()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_ev, window, cx| {
                            on_copy(copy_text_payload.clone(), window, cx);
                        })
                        .child(catmos_icon(CatmosIcon::Copy, 14.0, c.text_secondary)),
                )
            })
            .when(!is_own && props.context_menu_open, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!(
                            "msg-action-report-{}",
                            message.id
                        )))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(28.0))
                        .h(px(28.0))
                        .rounded_full()
                        .bg(c.danger_bg)
                        .cursor_pointer()
                        .on_click(move |_ev, window, cx| {
                            on_report(sender_for_report.clone(), window, cx);
                        })
                        .child(catmos_icon(CatmosIcon::Flag, 14.0, c.danger)),
                )
            })
            .when(!is_own && !props.context_menu_open, |el| {
                el.child(more_button())
            })
    };

    // A hidden four-button bar takes up as much room as a line of text
    // in a small window. Expand it below the bubble only on demand.
    let mut expanded_actions = None;
    let action_bar = if props.compact_actions {
        if props.context_menu_open {
            let id = message.id.clone();
            let on_toggle = Arc::clone(&props.actions.on_toggle_context_menu);
            expanded_actions = Some(action_bar().on_click(move |_, window, cx| {
                on_toggle(id.clone(), window, cx);
            }));
        }
        more_button()
            .self_center()
            .when(!keep_actions_visible, |el| {
                el.invisible()
                    .group_hover(row_group.clone(), |style| style.visible())
            })
            .into_any_element()
    } else {
        action_bar().into_any_element()
    };

    let avatar_size = theme.tokens.control.avatar.sm;
    let avatar_indent = px(avatar_size + theme.tokens.space.s2);

    let mut bubble_line = div()
        .flex()
        .flex_row()
        .items_start()
        .max_w_full()
        .min_w_0()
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
        .max_w_full()
        .min_w_0()
        .gap(px(2.0))
        .when(is_own, |el| el.items_end())
        .when(!is_own, |el| el.items_start())
        .when(show_sender_name || reply_sender.is_some(), |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .max_w_full()
                    .min_w_0()
                    .gap(px(6.0))
                    .when(!is_own, |line| line.pl(avatar_indent + px(5.0)))
                    .when(is_own, |line| line.pr(px(5.0)))
                    .line_height(px(17.0))
                    .when(show_sender_name, |line| {
                        line.child(
                            div()
                                .id(SharedString::from(format!("msg-sender-{}", message.id)))
                                .debug_selector(|| format!("msg-sender-{}", message.id))
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.sender_label_color(&sender_norm))
                                .child(sender_name),
                        )
                    })
                    .when_some(reply_sender, |line, author| {
                        line.child(catmos_icon(CatmosIcon::Reply, 11.0, c.text_secondary))
                            .child(
                                div()
                                    .debug_selector(|| format!("msg-reply-author-{}", message.id))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.0))
                                    .text_color(c.text_secondary)
                                    .child(author),
                            )
                    }),
            )
        })
        .child(bubble_line)
        .children(expanded_actions);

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
        .pt(px(pad_top))
        .pb(px(pad_bottom))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                compact_actions: window.viewport_size().width < px(COMPACT_ACTIONS_BELOW),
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
            reaction: None,
            reactions: HashMap::new(),
            collapsed_by_local_block: false,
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

    #[test]
    fn only_adjacent_cluster_corners_are_tightened() {
        use ClusterPosition::*;
        for position in [Single, First, Middle, Last] {
            let top = if matches!(position, Single | First) {
                14.0
            } else {
                5.0
            };
            let bottom = if matches!(position, Single | Last) {
                14.0
            } else {
                5.0
            };
            assert_eq!(
                bubble_corner_radii(true, position),
                (14.0, top, bottom, 14.0)
            );
            assert_eq!(
                bubble_corner_radii(false, position),
                (top, 14.0, 14.0, bottom)
            );
        }
        let gap = |a, b| cluster_vertical_padding(a).1 + cluster_vertical_padding(b).0;
        assert_eq!(gap(First, Middle), 4.0);
        assert_eq!(gap(Middle, Last), 4.0);
        assert_eq!(gap(Last, Single), 10.0);
        assert_eq!(gap(Single, First), 10.0);
    }

    #[test]
    fn only_incoming_group_starts_show_a_sender_label() {
        use ClusterPosition::*;
        for position in [Single, First, Middle, Last] {
            let first = matches!(position, Single | First);
            assert_eq!(sender_identity(false, true, position), (first, first));
            assert_eq!(sender_identity(false, false, position), (false, first));
            for is_group in [false, true] {
                assert_eq!(sender_identity(true, is_group, position), (false, false));
            }
        }
    }

    #[test]
    fn previews_only_replace_a_matching_trailing_link_after_prose() {
        let mut preview = parse_link_embed(&serde_json::json!({
            "type": "link",
            "data": {"url": "https://catbird.blue/", "domain":"other.example", "title":"Catbird"}
        }))
        .unwrap();
        assert_eq!(preview.domain, "catbird.blue");
        let original = "Read this  https://catbird.blue  ";
        assert_eq!(text_before_preview(original, Some(&preview)), "Read this");
        assert_eq!(text_before_preview(original, None), original);
        for text in [
            "https://catbird.blue",
            "Read https://catbird.blue later",
            "Read https://catbird.blue/docs",
            "Read https://other.example",
            "Read https://catbird.blue!",
        ] {
            assert_eq!(text_before_preview(text, Some(&preview)), text);
        }
        preview.title = None;
        assert_eq!(text_before_preview(original, Some(&preview)), original);
    }
}
