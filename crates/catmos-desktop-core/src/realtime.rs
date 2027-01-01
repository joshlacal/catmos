//! Account-level real-time `blue.catbird.chat.subscribeEvents` WebSocket stream
//! controller, DAG-CBOR `TypingEvent` peek, inbound typing expiry tracker,
//! outbound typing throttle, and lagged-consumer resync primitives.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{broadcast, watch};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use url::Url;

use crate::events::DesktopEvent;
use crate::mls::DesktopMlsManager;
use crate::types::{QuarantineEnteredEvent, ReactionEvent, TypingEvent, WsConnectionStatus};

/// Server-assigned TTL for ephemeral typing indicators (`blue.catbird.chat.publishTyping`).
pub const TYPING_TTL_SECS: u64 = 8;
/// Minimum interval between outbound `isTyping = true` pulses for the same conversation.
pub const OUTBOUND_TYPING_THROTTLE: Duration = Duration::from_millis(3_500);
/// Client WebSocket keepalive ping cadence (matches iOS `MLSRealtimeStreamController`).
const PING_INTERVAL: Duration = Duration::from_secs(25);
/// Wire `$type` for ephemeral typing events emitted on `subscribeEvents`.
const TYPING_EVENT_TYPE: &str = "blue.catbird.chat.defs#typingEvent";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSubscriptionTicket {
    ws_url: Option<String>,
    endpoint: Option<String>,
    ticket: Option<String>,
    cursor: Option<String>,
    expires_at: Option<String>,
}

/// Validated one-use subscription ticket produced by `CatbirdMlsClient::prepare_subscription_ticket`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealtimeSubscriptionTicket {
    pub ws_url: Url,
    pub cursor: Option<String>,
    pub expires_at: Option<String>,
}

impl RealtimeSubscriptionTicket {
    /// Parses the JSON returned by `prepare_subscription_ticket()` into a validated
    /// WebSocket URL. Enforces `wss://` in production; permits `ws://` only for
    /// loopback hosts (`127.0.0.1`, `localhost`, `::1`, `[::1]`) when
    /// `allow_loopback_plaintext` is true.
    pub fn parse(json: &str, allow_loopback_plaintext: bool) -> Result<Self, String> {
        let payload: RawSubscriptionTicket = serde_json::from_str(json)
            .map_err(|e| format!("Malformed subscription ticket JSON: {e}"))?;

        let resolved_url = if let Some(raw_ws) = payload
            .ws_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Url::parse(raw_ws).map_err(|e| format!("Invalid subscription wsUrl: {e}"))?
        } else if let (Some(raw_endpoint), Some(raw_ticket)) = (
            payload
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            payload
                .ticket
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) {
            let mut parsed = Url::parse(raw_endpoint)
                .map_err(|e| format!("Invalid subscription endpoint URL: {e}"))?;
            let has_ticket = parsed.query_pairs().any(|(k, _)| k == "ticket");
            let has_cursor = parsed.query_pairs().any(|(k, _)| k == "cursor");
            {
                let mut pairs = parsed.query_pairs_mut();
                if !has_ticket {
                    pairs.append_pair("ticket", raw_ticket);
                }
                if !has_cursor
                    && let Some(cursor) = payload
                        .cursor
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    pairs.append_pair("cursor", cursor);
                }
            }
            parsed
        } else {
            return Err("Subscription ticket JSON missing wsUrl or endpoint/ticket".to_string());
        };

        validate_ws_url(&resolved_url, allow_loopback_plaintext)?;

        let cursor = payload
            .cursor
            .map(|c| c.trim().to_string())
            .filter(|c| !c.is_empty());
        let expires_at = payload
            .expires_at
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty());

        Ok(Self {
            ws_url: resolved_url,
            cursor,
            expires_at,
        })
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "::1" | "[::1]"
    )
}

fn validate_ws_url(url: &Url, allow_loopback_plaintext: bool) -> Result<(), String> {
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Subscription URL missing host".to_string())?;
    if scheme == "wss" {
        return Ok(());
    }
    if scheme == "ws" && allow_loopback_plaintext && is_loopback_host(host) {
        return Ok(());
    }
    Err(format!(
        "Subscription URL scheme `{scheme}` is not permitted"
    ))
}

/// Builds a native WebSocket upgrade request for `subscribeEvents` that
/// explicitly omits both `Origin` and `Authorization` headers (matching `mls-ds`
/// one-use ticket authentication and iOS `MLSRealtimeStreamController`).
pub fn build_ws_request(url: &Url) -> Result<http::Request<()>, String> {
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("Build subscribeEvents WebSocket request: {e}"))?;
    request.headers_mut().remove(http::header::ORIGIN);
    request.headers_mut().remove(http::header::AUTHORIZATION);
    Ok(request)
}

/// Peeks a raw binary DAG-CBOR or UTF-8 JSON `subscribeEvents` frame and returns
/// [`Some(TypingEvent)`] when the frame is `blue.catbird.chat.defs#typingEvent`.
///
/// `CatbirdMlsClient::apply_realtime_event_json` silently ignores `#typingEvent`
/// frames, so the desktop stream loop intercepts them here and emits
/// [`DesktopEvent::Typing`] directly without invoking `apply_realtime_event_frame`.
pub fn peek_typing_event(frame_bytes: &[u8]) -> Option<TypingEvent> {
    if frame_bytes.is_empty() || frame_bytes.len() > petrel_core::subscription::MAXIMUM_FRAME_BYTES
    {
        return None;
    }

    if frame_bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        == Some(b'{')
    {
        let value: serde_json::Value = serde_json::from_slice(frame_bytes).ok()?;
        let body = if value.get("payload").is_some() {
            value.get("payload")?
        } else {
            &value
        };
        if body.get("$type").and_then(|v| v.as_str()) != Some(TYPING_EVENT_TYPE) {
            return None;
        }
        return Some(TypingEvent {
            typing_id: body.get("typingId")?.as_str()?.to_string(),
            conversation_id: body.get("conversationId")?.as_str()?.to_string(),
            actor_did: body.get("actorDid")?.as_str()?.to_string(),
            actor_device_id: body.get("actorDeviceId")?.as_str()?.to_string(),
            is_typing: body.get("isTyping")?.as_bool()?,
            expires_at: body.get("expiresAt")?.as_str()?.to_string(),
        });
    }

    let decoded =
        petrel_core::subscription::decode_frame_with(frame_bytes, Some("blue.catbird.chat.defs"))
            .ok()?;
    let petrel_core::subscription::SubscriptionFrame::Message {
        message_type,
        payload,
        ..
    } = decoded
    else {
        return None;
    };
    if message_type != TYPING_EVENT_TYPE {
        return None;
    }
    let petrel_core::Value::Object(map) = payload else {
        return None;
    };
    let str_field = |key: &str| match map.get(key) {
        Some(petrel_core::Value::String(s)) => Some(s.clone()),
        _ => None,
    };
    let bool_field = |key: &str| match map.get(key) {
        Some(petrel_core::Value::Bool(b)) => Some(*b),
        _ => None,
    };

    Some(TypingEvent {
        typing_id: str_field("typingId")?,
        conversation_id: str_field("conversationId")?,
        actor_did: str_field("actorDid")?,
        actor_device_id: str_field("actorDeviceId")?,
        is_typing: bool_field("isTyping")?,
        expires_at: str_field("expiresAt")?,
    })
}

/// Capped exponential reconnect backoff (`1, 2, 4, 8, 16, 30s`; immediate `30s` on
/// `RateLimited`; resets on a healthy frame or `>= 10s` healthy connection).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RealtimeReconnectBackoff {
    pub consecutive_failures: u32,
}

impl RealtimeReconnectBackoff {
    pub const SCHEDULE_SECS: [u64; 6] = [1, 2, 4, 8, 16, 30];
    pub const RATE_LIMITED_SECS: u64 = 30;
    pub const HEALTHY_CONNECTION_THRESHOLD: Duration = Duration::from_secs(10);

    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_healthy_frame(&mut self) {
        self.consecutive_failures = 0;
    }

    pub fn record_failure(
        &mut self,
        connected_for: Option<Duration>,
        is_rate_limited: bool,
    ) -> Duration {
        if connected_for.is_some_and(|elapsed| elapsed >= Self::HEALTHY_CONNECTION_THRESHOLD) {
            self.consecutive_failures = 0;
        }
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        Self::delay(self.consecutive_failures, is_rate_limited)
    }

    pub fn delay(consecutive_failures: u32, is_rate_limited: bool) -> Duration {
        if is_rate_limited {
            return Duration::from_secs(Self::RATE_LIMITED_SECS);
        }
        let idx = consecutive_failures
            .saturating_sub(1)
            .min((Self::SCHEDULE_SECS.len() - 1) as u32) as usize;
        Duration::from_secs(Self::SCHEDULE_SECS[idx])
    }
}

/// Tracks active inbound typing indicators per `(conversation_id, actor_did, actor_device_id)`
/// and expires them deterministically at `expiresAt` (8 s server TTL).
#[derive(Debug, Default)]
pub struct TypingTracker {
    entries: HashMap<(String, String, String), DateTime<Utc>>,
}

impl TypingTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_event(&mut self, event: TypingEvent, now: DateTime<Utc>) {
        let key = (
            event.conversation_id,
            event.actor_did,
            event.actor_device_id,
        );
        if !event.is_typing {
            self.entries.remove(&key);
            return;
        }
        let Ok(parsed) = DateTime::parse_from_rfc3339(event.expires_at.trim()) else {
            self.entries.remove(&key);
            return;
        };
        let expires_at = parsed.with_timezone(&Utc);
        if expires_at <= now {
            self.entries.remove(&key);
            return;
        }
        self.entries.insert(key, expires_at);
    }

    /// Removes all entries whose `expires_at <= now`, returning `(conversation_id, actor_did)` pairs.
    pub fn prune_expired(&mut self, now: DateTime<Utc>) -> Vec<(String, String)> {
        let mut expired = Vec::new();
        self.entries.retain(|(cid, did, _), exp| {
            if *exp <= now {
                expired.push((cid.clone(), did.clone()));
                false
            } else {
                true
            }
        });
        expired
    }

    /// Active typing `actor_did`s in `conversation_id` at `now` (deduplicated & sorted).
    pub fn active_typers(&self, conversation_id: &str, now: DateTime<Utc>) -> Vec<String> {
        let mut dids = BTreeSet::new();
        for ((cid, did, _), exp) in &self.entries {
            if cid == conversation_id && *exp > now {
                dids.insert(did.clone());
            }
        }
        dids.into_iter().collect()
    }
}

/// Throttles outbound `isTyping = true` pulses to every ~3.5 s per conversation while
/// always allowing `isTyping = false` immediately (e.g. on send or composer blur).
#[derive(Debug, Default)]
pub struct TypingThrottle {
    last_active_sent: HashMap<String, Instant>,
}

impl TypingThrottle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn should_publish(&mut self, conversation_id: &str, is_typing: bool, now: Instant) -> bool {
        if !is_typing {
            self.last_active_sent.remove(conversation_id);
            return true;
        }
        if let Some(prev) = self.last_active_sent.get(conversation_id)
            && now.saturating_duration_since(*prev) < OUTBOUND_TYPING_THROTTLE
        {
            return false;
        }
        self.last_active_sent
            .insert(conversation_id.to_string(), now);
        true
    }

    pub fn clear(&mut self) {
        self.last_active_sent.clear();
    }
}

/// Outcome of receiving from [`crate::DesktopEngine::subscribe_events`], surfacing
/// broadcast channel lag explicitly so consumers trigger a full resync instead of
/// silently dropping events.
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum EventStreamItem {
    Event(DesktopEvent),
    ResyncRequired { lagged_count: u64 },
}

/// Receives the next [`DesktopEvent`] or an explicit [`EventStreamItem::ResyncRequired`]
/// signal if the broadcast channel lagged. Returns `None` when closed.
pub async fn recv_event_or_resync(
    rx: &mut broadcast::Receiver<DesktopEvent>,
) -> Option<EventStreamItem> {
    match rx.recv().await {
        Ok(event) => Some(EventStreamItem::Event(event)),
        Err(broadcast::error::RecvError::Lagged(lagged_count)) => {
            Some(EventStreamItem::ResyncRequired { lagged_count })
        }
        Err(broadcast::error::RecvError::Closed) => None,
    }
}

pub(crate) fn is_rate_limited_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("ratelimited") || lower.contains("rate_limited") || lower.contains("http 429")
}

fn is_context_closed_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("contextclosed")
        || lower.contains("context closed")
        || lower.contains("contextnotinitialized")
}

fn is_fork_detected_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("forkdetected") || lower.contains("fork detected")
}

/// Single account-level `blue.catbird.chat.subscribeEvents` WebSocket controller.
pub struct RealtimeStreamController {
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RealtimeStreamController {
    pub fn spawn(
        mgr: Arc<DesktopMlsManager>,
        did: String,
        event_tx: broadcast::Sender<DesktopEvent>,
    ) -> Self {
        Self::spawn_with_options(mgr, did, event_tx, false)
    }

    pub fn spawn_with_options(
        mgr: Arc<DesktopMlsManager>,
        did: String,
        event_tx: broadcast::Sender<DesktopEvent>,
        allow_loopback_plaintext: bool,
    ) -> Self {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        mgr.register_realtime_shutdown(shutdown_tx.clone());
        let shutdown_owner = shutdown_tx.clone();
        let task = tokio::spawn(async move {
            run_realtime_stream_loop(
                Arc::clone(&mgr),
                did,
                event_tx,
                shutdown_rx,
                allow_loopback_plaintext,
            )
            .await;
            mgr.clear_realtime_shutdown(&shutdown_owner);
        });
        Self { shutdown_tx, task }
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub async fn stop_and_wait(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }

    pub fn is_finished(&self) -> bool {
        self.task.is_finished()
    }
}

async fn sleep_interruptible(duration: Duration, shutdown_rx: &mut watch::Receiver<bool>) -> bool {
    if *shutdown_rx.borrow() {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(duration) => *shutdown_rx.borrow(),
        _ = shutdown_rx.changed() => true,
    }
}

async fn emit_new_rows_after_frame(
    mgr: &Arc<DesktopMlsManager>,
    did: &str,
    event_tx: &broadcast::Sender<DesktopEvent>,
    seen_ids: &mut std::collections::HashSet<(String, String)>,
) {
    let mgr_scan = Arc::clone(mgr);
    let did_scan = did.to_string();
    let scanned =
        tokio::task::spawn_blocking(move || mgr_scan.scan_recent_messages_and_reactions(&did_scan))
            .await;

    let Ok(Ok((displayable_rows, reaction_rows))) = scanned else {
        return;
    };

    let mut refreshed_convos = BTreeSet::new();
    for (row, folded_reactions, collapsed_by_local_block) in displayable_rows {
        let key = (row.conversation_id.clone(), row.message_id.clone());
        if seen_ids.insert(key) {
            let cid = row.conversation_id.clone();
            let mut ui_msg = crate::service::ui_message_from_row(row);
            ui_msg.reactions = folded_reactions;
            ui_msg.collapsed_by_local_block = collapsed_by_local_block;
            let _ = event_tx.send(DesktopEvent::IncomingMessage(ui_msg));
            refreshed_convos.insert(cid);
        }
    }
    for (convo_id, msg_id, sender_did, target_msg_id, emoji, action) in reaction_rows {
        let key = (convo_id.clone(), msg_id);
        if seen_ids.insert(key) {
            let _ = event_tx.send(DesktopEvent::Reaction(ReactionEvent {
                conversation_id: convo_id.clone(),
                message_id: target_msg_id,
                sender_did,
                emoji,
                action,
            }));
            refreshed_convos.insert(convo_id);
        }
    }
    for conversation_id in refreshed_convos {
        let _ = event_tx.send(DesktopEvent::RefreshGroup { conversation_id });
    }
}

async fn probe_and_emit_quarantines(
    mgr: &Arc<DesktopMlsManager>,
    did: &str,
    event_tx: &broadcast::Sender<DesktopEvent>,
) {
    let mgr_probe = Arc::clone(mgr);
    let did_probe = did.to_string();
    let states =
        tokio::task::spawn_blocking(move || mgr_probe.list_quarantined_conversations(&did_probe))
            .await;
    if let Ok(Ok(items)) = states {
        for (conversation_id, state) in items {
            let _ = event_tx.send(DesktopEvent::QuarantineEntered(QuarantineEnteredEvent {
                conversation_id,
                state,
            }));
        }
    }
}

async fn run_realtime_stream_loop(
    mgr: Arc<DesktopMlsManager>,
    did: String,
    event_tx: broadcast::Sender<DesktopEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    allow_loopback_plaintext: bool,
) {
    let mut backoff = RealtimeReconnectBackoff::new();
    let mut seen_ids = std::collections::HashSet::<(String, String)>::new();
    let mut had_disconnect = false;

    // Seed seen_ids from existing local rows so initial connect doesn't re-emit history as new.
    {
        let mgr_seed = Arc::clone(&mgr);
        let did_seed = did.clone();
        if let Ok(Ok((displayable, reactions))) = tokio::task::spawn_blocking(move || {
            mgr_seed.scan_recent_messages_and_reactions(&did_seed)
        })
        .await
        {
            for (row, _, _) in displayable {
                seen_ids.insert((row.conversation_id, row.message_id));
            }
            for (cid, mid, _, _, _, _) in reactions {
                seen_ids.insert((cid, mid));
            }
        }
    }

    while !*shutdown_rx.borrow() {
        let _ = event_tx.send(DesktopEvent::ConnectionStatus(
            WsConnectionStatus::Connecting,
        ));

        let mgr_ticket = Arc::clone(&mgr);
        let did_ticket = did.clone();
        let ticket_res = tokio::task::spawn_blocking(move || {
            mgr_ticket.prepare_subscription_ticket(&did_ticket)
        })
        .await;

        let ticket_json = match ticket_res {
            Ok(Ok(json)) => json,
            Ok(Err(err)) => {
                if is_context_closed_error(&err) {
                    break;
                }
                if is_fork_detected_error(&err) {
                    probe_and_emit_quarantines(&mgr, &did, &event_tx).await;
                }
                let rate_limited = is_rate_limited_error(&err);
                let delay = backoff.record_failure(None, rate_limited);
                let status = if rate_limited {
                    WsConnectionStatus::RateLimited {
                        retry_in_secs: delay.as_secs(),
                    }
                } else {
                    WsConnectionStatus::Reconnecting {
                        attempt: backoff.consecutive_failures,
                        retry_in_secs: delay.as_secs(),
                    }
                };
                let _ = event_tx.send(DesktopEvent::ConnectionStatus(status));
                had_disconnect = true;
                if sleep_interruptible(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            }
            Err(_) => break,
        };

        let ticket = match RealtimeSubscriptionTicket::parse(&ticket_json, allow_loopback_plaintext)
        {
            Ok(t) => t,
            Err(err) => {
                tracing::warn!("Invalid subscribeEvents ticket: {err}");
                let delay = backoff.record_failure(None, false);
                let _ = event_tx.send(DesktopEvent::ConnectionStatus(
                    WsConnectionStatus::Reconnecting {
                        attempt: backoff.consecutive_failures,
                        retry_in_secs: delay.as_secs(),
                    },
                ));
                had_disconnect = true;
                if sleep_interruptible(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            }
        };

        let request = match build_ws_request(&ticket.ws_url) {
            Ok(req) => req,
            Err(err) => {
                tracing::warn!("Could not build subscribeEvents request: {err}");
                let delay = backoff.record_failure(None, false);
                let _ = event_tx.send(DesktopEvent::ConnectionStatus(
                    WsConnectionStatus::Reconnecting {
                        attempt: backoff.consecutive_failures,
                        retry_in_secs: delay.as_secs(),
                    },
                ));
                had_disconnect = true;
                if sleep_interruptible(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            }
        };

        let connect_outcome = tokio::select! {
            res = tokio_tungstenite::connect_async(request) => Some(res),
            _ = shutdown_rx.changed() => None,
        };
        let Some(connect_res) = connect_outcome else {
            break;
        };

        let mut ws_stream = match connect_res {
            Ok((stream, _response)) => stream,
            Err(err) => {
                let err_str = err.to_string();
                let rate_limited = is_rate_limited_error(&err_str);
                let delay = backoff.record_failure(None, rate_limited);
                let status = if rate_limited {
                    WsConnectionStatus::RateLimited {
                        retry_in_secs: delay.as_secs(),
                    }
                } else {
                    WsConnectionStatus::Reconnecting {
                        attempt: backoff.consecutive_failures,
                        retry_in_secs: delay.as_secs(),
                    }
                };
                let _ = event_tx.send(DesktopEvent::ConnectionStatus(status));
                had_disconnect = true;
                if sleep_interruptible(delay, &mut shutdown_rx).await {
                    break;
                }
                continue;
            }
        };

        let connected_since = Instant::now();
        let _ = event_tx.send(DesktopEvent::ConnectionStatus(
            WsConnectionStatus::Connected,
        ));
        if had_disconnect {
            // Listeners of this event only re-read local rows, so fetch what was missed first.
            let mgr_catch_up = Arc::clone(&mgr);
            let did_catch_up = did.clone();
            let event_tx_catch_up = event_tx.clone();
            tokio::task::spawn_blocking(move || {
                if mgr_catch_up.is_opted_in(&did_catch_up)
                    && let Err(err) = mgr_catch_up.sync(&did_catch_up)
                {
                    tracing::debug!("Sync after reconnect: {err}");
                }
                let _ = event_tx_catch_up.send(DesktopEvent::PlatformChange(
                    catbird_mls::client::PlatformChangeEvent::ConversationsUpdated,
                ));
            });
        }

        let mut ping_interval = tokio::time::interval(PING_INTERVAL);
        ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume the immediate first tick.
        ping_interval.tick().await;

        let mut rate_limited = false;
        let mut closed_cleanly = false;

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    let _ = ws_stream.close(None).await;
                    closed_cleanly = true;
                    break;
                }
                _ = ping_interval.tick() => {
                    if ws_stream.send(WsMessage::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
                next_msg = ws_stream.next() => {
                    match next_msg {
                        Some(Ok(WsMessage::Binary(bytes))) => {
                            if bytes.is_empty() {
                                continue;
                            }
                            if let Some(typing) = peek_typing_event(&bytes) {
                                backoff.record_healthy_frame();
                                let _ = event_tx.send(DesktopEvent::Typing(typing));
                                continue;
                            }
                            let mgr_apply = Arc::clone(&mgr);
                            let did_apply = did.clone();
                            let raw_vec = bytes.to_vec();
                            let applied = tokio::task::spawn_blocking(move || {
                                mgr_apply.apply_realtime_event_frame(&did_apply, &raw_vec)
                            }).await;
                            match applied {
                                Ok(Ok(count)) => {
                                    backoff.record_healthy_frame();
                                    if count > 0 {
                                        emit_new_rows_after_frame(&mgr, &did, &event_tx, &mut seen_ids).await;
                                    }
                                }
                                Ok(Err(err)) => {
                                    if is_context_closed_error(&err) {
                                        closed_cleanly = true;
                                        break;
                                    }
                                    if is_fork_detected_error(&err) {
                                        probe_and_emit_quarantines(&mgr, &did, &event_tx).await;
                                    }
                                    rate_limited = is_rate_limited_error(&err);
                                    tracing::debug!("subscribeEvents frame error: {err}");
                                    let _ = ws_stream.close(None).await;
                                    break;
                                }
                                Err(_) => {
                                    closed_cleanly = true;
                                    break;
                                }
                            }
                        }
                        Some(Ok(WsMessage::Text(text))) => {
                            let bytes = text.as_bytes();
                            if bytes.is_empty() {
                                continue;
                            }
                            if let Some(typing) = peek_typing_event(bytes) {
                                backoff.record_healthy_frame();
                                let _ = event_tx.send(DesktopEvent::Typing(typing));
                                continue;
                            }
                            let mgr_apply = Arc::clone(&mgr);
                            let did_apply = did.clone();
                            let raw_vec = bytes.to_vec();
                            let applied = tokio::task::spawn_blocking(move || {
                                mgr_apply.apply_realtime_event_frame(&did_apply, &raw_vec)
                            }).await;
                            match applied {
                                Ok(Ok(count)) => {
                                    backoff.record_healthy_frame();
                                    if count > 0 {
                                        emit_new_rows_after_frame(&mgr, &did, &event_tx, &mut seen_ids).await;
                                    }
                                }
                                Ok(Err(err)) => {
                                    if is_context_closed_error(&err) {
                                        closed_cleanly = true;
                                        break;
                                    }
                                    if is_fork_detected_error(&err) {
                                        probe_and_emit_quarantines(&mgr, &did, &event_tx).await;
                                    }
                                    rate_limited = is_rate_limited_error(&err);
                                    tracing::debug!("subscribeEvents text frame error: {err}");
                                    let _ = ws_stream.close(None).await;
                                    break;
                                }
                                Err(_) => {
                                    closed_cleanly = true;
                                    break;
                                }
                            }
                        }
                        Some(Ok(WsMessage::Ping(payload))) => {
                            if ws_stream.send(WsMessage::Pong(payload)).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(WsMessage::Pong(_))) => {}
                        Some(Ok(WsMessage::Frame(_))) => {}
                        Some(Ok(WsMessage::Close(_))) | None => {
                            break;
                        }
                        Some(Err(err)) => {
                            rate_limited = is_rate_limited_error(&err.to_string());
                            break;
                        }
                    }
                }
            }
        }

        if closed_cleanly || *shutdown_rx.borrow() {
            break;
        }

        had_disconnect = true;
        let elapsed = connected_since.elapsed();
        let delay = backoff.record_failure(Some(elapsed), rate_limited);
        let status = if rate_limited {
            WsConnectionStatus::RateLimited {
                retry_in_secs: delay.as_secs(),
            }
        } else {
            WsConnectionStatus::Reconnecting {
                attempt: backoff.consecutive_failures,
                retry_in_secs: delay.as_secs(),
            }
        };
        let _ = event_tx.send(DesktopEvent::ConnectionStatus(status));
        if sleep_interruptible(delay, &mut shutdown_rx).await {
            break;
        }
    }

    let _ = event_tx.send(DesktopEvent::ConnectionStatus(
        WsConnectionStatus::Disconnected,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use petrel_core::subscription::{FrameHeader, SubscriptionFrame, encode_frame};
    use petrel_core::{Map as PetrelMap, Value as PetrelValue};

    #[tokio::test]
    async fn realtime_loop_peeks_typing_event_omits_origin_header_and_resyncs_on_lag() {
        // 1. Construct a synthetic canonical ATProto DAG-CBOR typingEvent frame.
        let mut payload = PetrelMap::new();
        payload.insert(
            "typingId".to_string(),
            PetrelValue::String("11111111-1111-4111-8111-111111111111".to_string()),
        );
        payload.insert(
            "conversationId".to_string(),
            PetrelValue::String("22222222-2222-4222-8222-222222222222".to_string()),
        );
        payload.insert(
            "actorDid".to_string(),
            PetrelValue::String("did:plc:alice00000000000000001".to_string()),
        );
        payload.insert(
            "actorDeviceId".to_string(),
            PetrelValue::String("33333333-3333-4333-8333-333333333333".to_string()),
        );
        payload.insert("isTyping".to_string(), PetrelValue::Bool(true));
        payload.insert(
            "expiresAt".to_string(),
            PetrelValue::String("2026-12-23T12:00:08.000Z".to_string()),
        );
        let frame = SubscriptionFrame::Message {
            header: FrameHeader::message("#typingEvent"),
            message_type: "blue.catbird.chat.defs#typingEvent".to_string(),
            payload: PetrelValue::Object(payload),
            sequence: None,
        };
        let frame_bytes = encode_frame(&frame).expect("encode DAG-CBOR typing frame");

        let peeked = peek_typing_event(&frame_bytes).expect("must peek DAG-CBOR typingEvent");
        assert_eq!(peeked.typing_id, "11111111-1111-4111-8111-111111111111");
        assert_eq!(
            peeked.conversation_id,
            "22222222-2222-4222-8222-222222222222"
        );
        assert_eq!(peeked.actor_did, "did:plc:alice00000000000000001");
        assert_eq!(
            peeked.actor_device_id,
            "33333333-3333-4333-8333-333333333333"
        );
        assert!(peeked.is_typing);
        assert_eq!(peeked.expires_at, "2026-12-23T12:00:08.000Z");

        // 2. Assert WS request omits Origin and Authorization headers, and enforces wss://.
        let wss_url =
            Url::parse("wss://chat.catbird.blue/xrpc/blue.catbird.chat.subscribeEvents?ticket=t1")
                .unwrap();
        let req = build_ws_request(&wss_url).expect("build ws request");
        assert!(
            req.headers().get("origin").is_none(),
            "native subscribeEvents WS request MUST NOT send Origin"
        );
        assert!(
            req.headers().get("authorization").is_none(),
            "ticket-auth subscribeEvents WS request MUST NOT send Authorization"
        );
        let non_loopback_ws = serde_json::json!({
            "wsUrl": "ws://chat.catbird.blue/xrpc/blue.catbird.chat.subscribeEvents?ticket=t1"
        })
        .to_string();
        assert!(
            RealtimeSubscriptionTicket::parse(&non_loopback_ws, false).is_err(),
            "plaintext ws:// must be rejected for non-loopback hosts"
        );
        let loopback_ws = serde_json::json!({
            "wsUrl": "ws://127.0.0.1:9000/xrpc/blue.catbird.chat.subscribeEvents?ticket=t1"
        })
        .to_string();
        assert!(
            RealtimeSubscriptionTicket::parse(&loopback_ws, true).is_ok(),
            "loopback ws:// must be allowed when allow_loopback_plaintext=true"
        );

        // 3. Spin up a real loopback WebSocket server, connect with build_ws_request,
        //    assert the server sees ZERO Origin / Authorization headers, and receives
        //    the binary DAG-CBOR typingEvent frame cleanly.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_frame = frame_bytes.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut saw_origin = false;
            let mut saw_auth = false;
            let mut ws = tokio_tungstenite::accept_hdr_async(
                stream,
                |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                 resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                    saw_origin = req.headers().get("origin").is_some();
                    saw_auth = req.headers().get("authorization").is_some();
                    Ok(resp)
                },
            )
            .await
            .unwrap();
            ws.send(WsMessage::Binary(server_frame.into()))
                .await
                .unwrap();
            let _ = ws.close(None).await;
            (saw_origin, saw_auth)
        });

        let ws_url = Url::parse(&format!(
            "ws://{addr}/xrpc/blue.catbird.chat.subscribeEvents?ticket=loopback"
        ))
        .unwrap();
        let ws_req = build_ws_request(&ws_url).unwrap();
        let (mut client_ws, _) = tokio_tungstenite::connect_async(ws_req).await.unwrap();
        let received = client_ws.next().await.unwrap().unwrap();
        let WsMessage::Binary(raw) = received else {
            panic!("expected binary DAG-CBOR frame");
        };
        let wire_typing = peek_typing_event(&raw).expect("peek live WS typingEvent");
        assert_eq!(wire_typing, peeked);
        let (saw_origin, saw_auth) = server.await.unwrap();
        assert!(!saw_origin, "WS upgrade must not carry Origin header");
        assert!(!saw_auth, "WS upgrade must not carry Authorization header");

        // 4. Assert broadcast::error::RecvError::Lagged produces explicit ResyncRequired.
        let (tx, mut rx) = broadcast::channel::<DesktopEvent>(2);
        for i in 0..5 {
            let _ = tx.send(DesktopEvent::RefreshGroup {
                conversation_id: format!("c-{i}"),
            });
        }
        let item = recv_event_or_resync(&mut rx)
            .await
            .expect("lagged receiver must yield ResyncRequired");
        match item {
            EventStreamItem::ResyncRequired { lagged_count } => {
                assert!(lagged_count >= 1);
            }
            other => panic!("expected ResyncRequired on lagged channel, got {other:?}"),
        }
    }

    #[test]
    fn typing_indicator_mints_unique_ids_and_expires_stale_events() {
        let now = DateTime::parse_from_rfc3339("2026-12-23T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut tracker = TypingTracker::new();
        let cid = "22222222-2222-4222-8222-222222222222";

        // Active typing event with 8s TTL.
        tracker.record_event(
            TypingEvent {
                typing_id: "11111111-1111-4111-8111-111111111111".to_string(),
                conversation_id: cid.to_string(),
                actor_did: "did:plc:alice00000000000000001".to_string(),
                actor_device_id: "33333333-3333-4333-8333-333333333333".to_string(),
                is_typing: true,
                expires_at: "2026-12-23T12:00:08Z".to_string(),
            },
            now,
        );
        assert_eq!(
            tracker.active_typers(cid, now + chrono::Duration::seconds(7)),
            vec!["did:plc:alice00000000000000001".to_string()]
        );
        // At expiresAt (8s), entry must expire cleanly.
        assert!(
            tracker
                .active_typers(cid, now + chrono::Duration::seconds(8))
                .is_empty()
        );
        let expired = tracker.prune_expired(now + chrono::Duration::seconds(8));
        assert_eq!(expired.len(), 1);

        // Malformed or past timestamps are ignored without panic.
        tracker.record_event(
            TypingEvent {
                typing_id: "44444444-4444-4444-8444-444444444444".to_string(),
                conversation_id: cid.to_string(),
                actor_did: "did:plc:bob0000000000000000001".to_string(),
                actor_device_id: "55555555-5555-4555-8555-555555555555".to_string(),
                is_typing: true,
                expires_at: "not-a-timestamp".to_string(),
            },
            now,
        );
        tracker.record_event(
            TypingEvent {
                typing_id: "66666666-6666-4666-8666-666666666666".to_string(),
                conversation_id: cid.to_string(),
                actor_did: "did:plc:bob0000000000000000001".to_string(),
                actor_device_id: "55555555-5555-4555-8555-555555555555".to_string(),
                is_typing: true,
                expires_at: "2026-12-23T11:59:59Z".to_string(),
            },
            now,
        );
        assert!(tracker.active_typers(cid, now).is_empty());

        // Outbound TypingThrottle throttles active true pulses to 3.5s, allows false immediately.
        let mut throttle = TypingThrottle::new();
        let t0 = Instant::now();
        assert!(throttle.should_publish(cid, true, t0));
        assert!(!throttle.should_publish(cid, true, t0 + Duration::from_secs(2)));
        assert!(throttle.should_publish(cid, true, t0 + Duration::from_secs(4)));
        // Sending is_typing=false on send/blur is NEVER throttled and resets the window.
        assert!(throttle.should_publish(cid, false, t0 + Duration::from_millis(4_100)));
        assert!(throttle.should_publish(cid, true, t0 + Duration::from_millis(4_200)));

        // Backoff schedule: 1, 2, 4, 8, 16, 30s; RateLimited immediately 30s; resets on >=10s open.
        let mut backoff = RealtimeReconnectBackoff::new();
        assert_eq!(backoff.record_failure(None, false), Duration::from_secs(1));
        assert_eq!(backoff.record_failure(None, false), Duration::from_secs(2));
        assert_eq!(backoff.record_failure(None, false), Duration::from_secs(4));
        assert_eq!(backoff.record_failure(None, true), Duration::from_secs(30));
        assert_eq!(
            backoff.record_failure(Some(Duration::from_secs(10)), false),
            Duration::from_secs(1)
        );
    }
}
