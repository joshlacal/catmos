//! Pure-Rust desktop core engine for Catmos.
//!
//! Owns OAuth/CAB, OS keyring custody, SQLCipher encrypted storage, MLS group
//! orchestration, Labyrinth backup/recovery, atomic UI state persistence, and
//! a typed [`DesktopEvent`] broadcast bus with zero Tauri or GPUI dependencies.

pub mod auth;
pub mod chat_payload;
pub mod events;
pub mod media;
pub mod media_gif;
pub mod media_voice;
pub mod mls;
#[cfg(test)]
#[allow(clippy::collapsible_if)]
#[rustfmt::skip]
#[path = "../../../../catbird-mls/tests/support/native_archive_auth.rs"]
pub(crate) mod native_archive_auth;
pub mod native_keyring;
pub mod prefs;
pub mod realtime;
pub mod recovery;
pub mod service;
pub mod types;

pub use catbird_mls;
pub use catbird_mls::groups::lifecycle::MemberRole;
pub use catbird_mls::{
    CategoryRecordDto, ChannelD1QuarantineRecord, ChannelHistoryPolicy, ChannelMessageRow,
    ChannelNotificationMode, ChannelPostPolicy, ChannelReconciliationOutcome, ChannelRecordDto,
    ChannelRosterLeaf, ChannelRosterParticipant, ChannelVerificationProgress, CreateChannelInput,
    CreateWorkspaceInput, EnableChannelsInput, GroupRosterReconciler, JoinChannelInput,
    JoinedGroupWithoutChannels, MlsSessionRouting, PaginatedRosterPage, PostPolicyRejectionRecord,
    SessionIdentityContext, UpdateChannelCategoryInput, WorkspaceBinding, WorkspaceBindingStatus,
    WorkspaceClient, WorkspaceConfigDto, WorkspaceDriftReport, WorkspaceRoleUpdate,
    WorkspaceSummary,
};
pub use chat_payload::ReactionRef;
pub use events::{DesktopEvent, platform_change_kind};
pub use media::{
    BgraFrame, IMAGE_DECODE_MAX_PIXELS, IMAGE_MAX_DIMENSION, IMAGE_PLAINTEXT_MAX_BYTES, MediaError,
    PreparedImage, decode_image_to_bgra, prepare_outbound_image, sniff_image_mime,
};
pub use media_gif::{
    GIF_FETCH_TIMEOUT, GIF_MAX_DIMENSION, GIF_MAX_DOWNLOAD_BYTES, GIF_MAX_DURATION_SECS,
    GIF_MAX_PIXELS, GIF_MAX_REDIRECTS, GIF_MAX_SAMPLES, GIF_MIN_FRAME_DELAY, GifEmbedInfo,
    GifFallbackRequired, GifStreamDecoder, TimedBgraFrame, build_gif_http_client,
    fetch_gif_mp4_bounded, gif_redirect_policy, is_disallowed_ip, parse_gif_embed,
    validate_gif_url,
};
pub use media_voice::{
    DecodedAudio, MAX_DECODED_PCM_BYTES, MAX_DECODED_SAMPLES, MAX_VOICE_DURATION_MS,
    MAX_VOICE_DURATION_SECS, MAX_VOICE_INPUT_BYTES, VOICE_OGG_OPUS_MIME, VOICE_PLAINTEXT_MAX_BYTES,
    decode_voice_audio,
};
pub use mls::{
    DesktopChangeObserver, DesktopKeyStore, DesktopMlsManager, DesktopTransport,
    GroupMetadataSnapshot, LabyrinthArchiveRestoreSummary, is_snapshot_changed_error,
};
pub use prefs::{DesktopPreferences, PrefsStore};
pub use realtime::{
    EventStreamItem, RealtimeReconnectBackoff, RealtimeStreamController,
    RealtimeSubscriptionTicket, TypingThrottle, TypingTracker, recv_event_or_resync,
};
pub use service::{
    BrowserOpener, DesktopEngine, DesktopResult, SystemBrowserOpener, resolve_data_dir,
    resolve_workspace_admission_target_from, workspace_admission_target,
};
pub use types::*;
