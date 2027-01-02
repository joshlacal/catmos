//! Pure-Rust desktop core engine for Catmos.
//!
//! Owns OAuth/CAB, OS keyring custody, SQLCipher encrypted storage, MLS group
//! orchestration, Labyrinth backup/recovery, atomic UI state persistence, and
//! a typed [`DesktopEvent`] broadcast bus with zero Tauri or GPUI dependencies.

pub mod auth;
mod channel_send_hold;
pub mod chat_payload;
pub mod events;
mod history_catch_up;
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
mod sync_gate;
pub mod types;

pub use catbird_mls;
pub use catbird_mls::groups::lifecycle::MemberRole;
pub use catbird_mls::{
    CHANNEL_AUTH_OUTAGE_BANNER_DEFAULT_MESSAGE, CachedChannelArchiveToken, CategoryRecordDto,
    ChannelArchiveFlushReport, ChannelArchiveIndexerConfig, ChannelAuthOutageState,
    ChannelD1QuarantineRecord, ChannelDelegationErrorKind, ChannelDelegationLeaseRecord,
    ChannelEraStateDto, ChannelHistoryPolicy, ChannelHistoryVisibilityDto, ChannelMessageRow,
    ChannelNotificationMode, ChannelPostPolicy, ChannelReconciliationOutcome, ChannelRecordDto,
    ChannelRosterLeaf, ChannelRosterParticipant, ChannelScrollbackPage, ChannelScrollbackSource,
    ChannelVerificationProgress, CreateChannelInput, CreateWorkspaceInput,
    DelegationRefreshSlotAcquisition, EnableChannelsInput, GroupRosterReconciler, JoinChannelInput,
    JoinChannelOd1cInput, JoinedGroupWithoutChannels, MlsSessionRouting, PaginatedRosterPage,
    PartridgeV2GoldenVectorReport, PostPolicyRejectionRecord, SPACES_UNSUPPORTED_BY_PDS_MESSAGE,
    SessionIdentityContext, SetWorkspaceBindingResult, UpdateChannelCategoryInput,
    VerifiedChannelArchiveMessage, WorkspaceBinding, WorkspaceBindingStatus, WorkspaceClient,
    WorkspaceConfigDto, WorkspaceDriftReport, WorkspaceRoleUpdate, WorkspaceSummary,
    is_legacy_pds_spaces_unsupported, strip_static_invite_secret_from_channel_record,
    verify_partridge_v2_golden_vectors_json,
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
    GroupMetadataSnapshot, LabyrinthArchiveRestoreSummary, format_channel_error_for_display,
    is_snapshot_changed_error, is_spaces_unsupported_error,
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
