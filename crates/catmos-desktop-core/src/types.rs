//! Shared data transfer objects for `catmos-desktop-core` and desktop UI frontends.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::chat_payload::ReactionRef;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthResponse {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
    #[serde(default)]
    pub granted_scopes: Vec<String>,
    /// Approving personal member DID when signed in as an Atmosphere Group
    /// (`Session.member != nil`, `"Acting as @group via @member"`).
    /// When `Some(_)`, MLS device enrollment on `did` is strictly forbidden and
    /// MLS operations route to this personal member DID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approving_member_did: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub group_id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub members: Vec<String>,
    pub last_message: Option<String>,
    pub last_message_at: Option<String>,
    pub unread_count: u32,
    pub is_group: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_data_url: Option<String>,
    /// Conversation kind (`"direct" | "group" | "channel"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_kind: Option<String>,
    /// Verified/stored two-way Atmosphere Group workspace binding for `#channel` conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_binding: Option<catbird_mls::WorkspaceBinding>,
    /// Active posting policy projected from `workspace_binding` for `#channel` conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_policy: Option<catbird_mls::ChannelPostPolicy>,
}

fn default_message_type() -> String {
    "text".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub sender_did: String,
    pub sender_handle: String,
    pub content: String,
    pub timestamp: String,
    #[serde(default)]
    pub sequence_number: u64,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_own: Option<bool>,
    #[serde(default = "default_message_type")]
    pub message_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<ImageAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_attachment: Option<AudioAttachment>,
    /// Display-only rich embed (`post`, `link`, `gif`) in the Catbird wire
    /// shape `{"type": kind, "data": {...snake_case...}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<serde_json::Value>,
    /// Set on `messageType: "reaction"` rows; folded onto the target message, never rendered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<ReactionRef>,
    /// Folded emoji reactions keyed by reaction string -> list of sender DIDs.
    /// Always serialized: an empty map tells the web UI that the last reaction was removed.
    #[serde(default)]
    pub reactions: HashMap<String, Vec<String>>,
    /// `true` iff this message belongs to a workspace `#channel` and `sender_did` is in the
    /// viewer's locally cached Bluesky block list (`Spec §6.1` — zero pairwise `getRelationships`).
    #[serde(default)]
    pub collapsed_by_local_block: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ImageAttachment {
    pub blob_id: String,
    pub key_b64: String,
    pub iv_b64: String,
    pub sha256: String,
    pub content_type: String,
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub alt_text: Option<String>,
    pub blurhash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioAttachment {
    pub blob_id: String,
    pub key: Vec<u8>,
    pub iv: Vec<u8>,
    pub key_b64: String,
    pub iv_b64: String,
    pub sha256: String,
    pub content_type: String,
    pub size: u64,
    pub duration_ms: u64,
    pub waveform: Vec<f32>,
    pub transcript: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub did: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub avatar: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OptInStatusResult {
    pub did: String,
    pub opted_in: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub message_id: String,
    pub conversation_id: String,
    pub conversation_name: String,
    pub sender_did: String,
    pub content: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineStateView {
    pub reason_tag: String,
    pub since_ms: i64,
    pub suspected_dids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum WsConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting { attempt: u32, retry_in_secs: u64 },
    RateLimited { retry_in_secs: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReactionEvent {
    pub conversation_id: String,
    pub message_id: String,
    pub sender_did: String,
    pub emoji: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TypingEvent {
    pub typing_id: String,
    pub conversation_id: String,
    pub actor_did: String,
    pub actor_device_id: String,
    pub is_typing: bool,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GroupResetEvent {
    pub conversation_id: String,
    pub new_group_id: String,
    pub new_reset_generation: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineEnteredEvent {
    pub conversation_id: String,
    pub state: QuarantineStateView,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineClearedEvent {
    pub conversation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousStartView {
    pub channel_url: String,
    pub qr_json: String,
    pub expires_in: u64,
    pub jkt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousPollView {
    /// `"waiting" | "check_code" | "completed" | "oauth_required" | "expired"`
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub did: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_handoff: Option<catbird_mls::client::PartridgeAppHandoff>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousScannedView {
    pub channel_url: String,
    pub check_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_label: Option<String>,
    pub requested_jkt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRendezvousConfirmView {
    pub channel_url: String,
}

/// Default Catbird-hosted Atmosphere Group server origin.
pub const DEFAULT_WORKSPACE_HOST_ORIGIN: &str = "https://groups.catbird.blue";
/// Default Catbird-hosted Atmosphere Group server DID.
pub const DEFAULT_WORKSPACE_HOST_DID: &str = "did:web:groups.catbird.blue";
/// Default Catbird Nest gateway origin hosting `blue.catbird.chat.requestWorkspaceAdmission` (Option 5A).
pub const DEFAULT_WORKSPACE_ADMISSION_ENDPOINT: &str = "https://api.catbird.blue";
/// Default Catbird Nest gateway DID used as the `ServiceJWT` audience base (`<did>#atproto_gateway`).
pub const DEFAULT_WORKSPACE_ADMISSION_DID: &str = "did:web:api.catbird.blue";
/// ATProto service fragment verified by Nest for `blue.catbird.chat.requestWorkspaceAdmission`.
pub const WORKSPACE_ADMISSION_SERVICE_ID: &str = "atproto_gateway";

/// Resolved Nest admission gateway target (`endpoint`, `service_did`, and full `ServiceJWT` `aud`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceAdmissionTarget {
    pub endpoint: String,
    pub service_did: String,
    pub audience: String,
}

/// Result of `blue.catbird.chat.requestWorkspaceAdmission` (Option 5A).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAdmissionResponse {
    pub token: String,
    pub expires_at: String,
    pub group_host_did: String,
    pub issuer_did: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_quota: Option<i64>,
}

/// Non-blocking host reachability error reported for a joined Atmosphere Group during discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceHostIssue {
    pub group_did: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_origin: Option<String>,
    pub message: String,
}

/// Partitioned Atmosphere Group discovery result: chat-enabled workspaces, joined groups
/// without channels yet, and any joined groups whose `group-host` could not be reached.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDiscoverySnapshot {
    pub workspaces: Vec<catbird_mls::WorkspaceSummary>,
    pub groups_without_channels: Vec<catbird_mls::JoinedGroupWithoutChannels>,
    #[serde(default)]
    pub unreachable_hosts: Vec<WorkspaceHostIssue>,
}

/// Input for joining an Atmosphere Group workspace by handle, DID, or invite AT-URI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinWorkspaceInput {
    /// Group handle (e.g. `catbird.groups.catbird.blue`), group DID (`did:plc:...`), or group URL.
    pub target: String,
    /// Optional invite AT-URI from the caller's inbox space (`org.atgrp.requestJoin#invite`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite_uri: Option<String>,
    /// Optional note shown to workspace admins when approval is required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Result of calling `org.atgrp.requestJoin` against a resolved workspace's `group-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinWorkspaceResult {
    pub group_did: String,
    pub host_origin: String,
    pub host_did: String,
    /// `"admitted"`, `"pending"`, etc. as returned by `org.atgrp.requestJoin`.
    pub status: String,
    /// `true` iff the joined group already has `blue.catbird.chat.workspace/self` initialized.
    pub has_channels: bool,
}
