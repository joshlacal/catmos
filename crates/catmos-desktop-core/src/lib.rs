//! Pure-Rust desktop core engine for Catmos.
//!
//! Owns OAuth/CAB, OS keyring custody, SQLCipher encrypted storage, MLS group
//! orchestration, Labyrinth backup/recovery, atomic UI state persistence, and
//! a typed [`DesktopEvent`] broadcast bus with zero Tauri or GPUI dependencies.

pub mod auth;
pub mod events;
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
pub use events::{DesktopEvent, platform_change_kind};
pub use mls::{
    DesktopChangeObserver, DesktopKeyStore, DesktopMlsManager, DesktopTransport,
    GroupMetadataSnapshot, LabyrinthArchiveRestoreSummary,
};
pub use prefs::{DesktopPreferences, PrefsStore};
pub use realtime::{
    EventStreamItem, RealtimeReconnectBackoff, RealtimeStreamController,
    RealtimeSubscriptionTicket, TypingThrottle, TypingTracker, recv_event_or_resync,
};
pub use service::{
    BrowserOpener, DesktopEngine, DesktopResult, SystemBrowserOpener, resolve_data_dir,
};
pub use types::*;
