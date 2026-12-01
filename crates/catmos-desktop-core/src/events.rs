//! Typed event bus emitted by [`crate::DesktopEngine`] over `tokio::sync::broadcast`.

use catbird_mls::client::PlatformChangeEvent;
use serde::Serialize;

use crate::types::{
    AuthResponse, GroupResetEvent, Message, QuarantineClearedEvent, QuarantineEnteredEvent,
    ReactionEvent, TypingEvent, WsConnectionStatus,
};

/// Default broadcast channel capacity for desktop events.
pub const DESKTOP_EVENT_BUS_CAPACITY: usize = 256;

/// Typed desktop engine events consumed by GPUI stores or the thin Tauri bridge.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
#[allow(clippy::large_enum_variant)]
pub enum DesktopEvent {
    OAuthSignedIn(AuthResponse),
    OAuthError(String),
    IncomingMessage(Message),
    RefreshGroup { conversation_id: String },
    PlatformChange(PlatformChangeEvent),
    ConnectionStatus(WsConnectionStatus),
    Reaction(ReactionEvent),
    Typing(TypingEvent),
    GroupReset(GroupResetEvent),
    QuarantineEntered(QuarantineEnteredEvent),
    QuarantineCleared(QuarantineClearedEvent),
}

/// Exhaustive tag classifier for [`PlatformChangeEvent`] so any new `catbird-mls`
/// variant is caught at compile time.
pub fn platform_change_kind(event: &PlatformChangeEvent) -> &'static str {
    match event {
        PlatformChangeEvent::ConversationsUpdated => "conversationsUpdated",
        PlatformChangeEvent::MessagesUpdated { .. } => "messagesUpdated",
        PlatformChangeEvent::RequestsUpdated => "requestsUpdated",
        PlatformChangeEvent::GroupMetadataUpdated { .. } => "groupMetadataUpdated",
        PlatformChangeEvent::InviteLinksUpdated { .. } => "inviteLinksUpdated",
        PlatformChangeEvent::JoinRequestsUpdated { .. } => "joinRequestsUpdated",
        PlatformChangeEvent::SpacesEligibilityChanged { .. } => "spacesEligibilityChanged",
        PlatformChangeEvent::LabyrinthStatusChanged { .. } => "labyrinthStatusChanged",
        PlatformChangeEvent::UnrecognizedOwnDeviceDetected { .. } => {
            "unrecognizedOwnDeviceDetected"
        }
        PlatformChangeEvent::UnexpectedOwnLeafAdded { .. } => "unexpectedOwnLeafAdded",
        PlatformChangeEvent::PeerDeviceAdded { .. } => "peerDeviceAdded",
        PlatformChangeEvent::PeerIdentityKeyChanged { .. } => "peerIdentityKeyChanged",
        PlatformChangeEvent::Backgrounded => "backgrounded",
        PlatformChangeEvent::Resumed => "resumed",
        PlatformChangeEvent::OwnDeviceAddedWithRecoveryCode { .. } => {
            "ownDeviceAddedWithRecoveryCode"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_change_kind_covers_invite_links_and_join_requests() {
        assert_eq!(
            platform_change_kind(&PlatformChangeEvent::InviteLinksUpdated {
                conversation_id: "c1".into(),
            }),
            "inviteLinksUpdated"
        );
        assert_eq!(
            platform_change_kind(&PlatformChangeEvent::JoinRequestsUpdated {
                conversation_id: "c1".into(),
                kind: "created".into(),
                join_request_id: "jr1".into(),
            }),
            "joinRequestsUpdated"
        );
    }
}
