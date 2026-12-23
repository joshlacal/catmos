//! Day-1 voice note capture and seekable cross-client playback (Task 6).
//!
//! - [`capture`] (also re-exported as [`recorder`]): Lock-free `cpal 0.18.2`
//!   microphone capture, hardware format conversion (`F32`, `I16`, `U16`, `I32`),
//!   multi-channel downmix + linear resampling for exotic sample rates (such as
//!   96 kHz stereo → 48 kHz mono `i16` LE), live 50 ms RMS metering, `0700`
//!   private temp PCM staging unlinked on cancel/drop/error, 300 s hard cap, and
//!   `catbird_mls::voice::prepare_voice_message` encoding surfacing raw
//!   unencrypted `opus_data` (`OggS`) with `"audio/ogg; codecs=opus"`.
//! - [`playback`] (also re-exported as [`player`]): App-global
//!   [`AudioPlayerController`] (`impl gpui::Global`) enforcing single-active
//!   playback, lock-free `cpal 0.18.2` output with live source→device linear
//!   resampling, O(1) click-to-seek, 30 Hz GPUI progress notifications while
//!   playing, and a bounded `<= 2` clip / `<= 64 MiB` decoded PCM LRU cache
//!   evicted on conversation switch and cleared on sign-out.

pub mod capture;
pub mod playback;

pub use capture as recorder;
pub use playback as player;

use std::fmt;
use std::time::Duration;

pub use capture::{
    PcmWriterSession, PreparedVoiceNote, SampleConverter, VoiceRecorder, is_supported_prepare_rate,
    target_pcm_sample_rate,
};
pub use playback::{
    ActiveStreamHandle, AudioPlayerController, PlaybackBackend, PlaybackSharedAtomics,
    PlaybackSnapshot,
};

/// Preferred target sample rate for non-whitelisted hardware rates and Opus encoding (48 kHz).
pub const VOICE_CAPTURE_TARGET_SAMPLE_RATE: u32 = 48_000;

/// Sample rates directly accepted by `catbird_mls::voice::prepare_voice_message`.
pub const VOICE_ALLOWED_PREPARE_RATES: &[u32] = &[8_000, 12_000, 16_000, 24_000, 44_100, 48_000];

/// Maximum voice note duration in seconds (5 minutes).
pub const VOICE_MAX_DURATION_SECS: u64 = catmos_desktop_core::MAX_VOICE_DURATION_SECS;

/// Maximum voice note duration in milliseconds (300,000 ms).
pub const VOICE_MAX_DURATION_MS: u64 = catmos_desktop_core::MAX_VOICE_DURATION_MS;

/// Canonical MIME type for recorded desktop voice notes.
pub const VOICE_CONTENT_TYPE: &str = catmos_desktop_core::VOICE_OGG_OPUS_MIME;

/// Live RMS metering window in milliseconds (50 ms = 20 Hz updates).
pub const RMS_WINDOW_MS: u64 = 50;

/// Maximum number of decoded voice clips kept in the playback LRU cache.
pub const PLAYBACK_LRU_MAX_CLIPS: usize = 2;

/// Maximum heap bytes of decoded `f32` PCM kept in the playback LRU cache (64 MiB).
pub const PLAYBACK_LRU_MAX_BYTES: usize = catmos_desktop_core::MAX_DECODED_PCM_BYTES;

/// Progress notification interval while audio is actively playing (~30 Hz).
pub const PROGRESS_NOTIFY_INTERVAL: Duration = Duration::from_millis(33);

/// Errors returned by desktop voice capture and playback operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    NoInputDevice,
    NoOutputDevice,
    PermissionDenied(String),
    DeviceBusy(String),
    DeviceDisconnected(String),
    UnsupportedConfig(String),
    EmptyRecording,
    PayloadTooLarge { size: usize, max: usize },
    EncodeFailed(String),
    DecodeFailed(String),
    StreamFailed(String),
    Io(String),
    Cancelled,
}

impl AudioError {
    /// Maps a `cpal::Error` into an actionable [`AudioError`].
    pub fn from_cpal(err: &cpal::Error) -> Self {
        match err.kind() {
            cpal::ErrorKind::PermissionDenied => Self::PermissionDenied(format!(
                "Microphone or audio permission denied ({err}). Check system privacy settings and try again."
            )),
            cpal::ErrorKind::DeviceBusy => Self::DeviceBusy(format!(
                "Audio device is currently busy in another application ({err})."
            )),
            cpal::ErrorKind::DeviceNotAvailable
            | cpal::ErrorKind::HostUnavailable
            | cpal::ErrorKind::StreamInvalidated => {
                Self::DeviceDisconnected(format!("Audio device became unavailable ({err})."))
            }
            cpal::ErrorKind::UnsupportedConfig | cpal::ErrorKind::UnsupportedOperation => {
                Self::UnsupportedConfig(format!("Unsupported audio device configuration ({err})."))
            }
            _ => Self::StreamFailed(err.to_string()),
        }
    }

    pub fn is_permission_denied(&self) -> bool {
        matches!(self, Self::PermissionDenied(_))
    }

    pub fn is_device_error(&self) -> bool {
        matches!(
            self,
            Self::NoInputDevice
                | Self::NoOutputDevice
                | Self::PermissionDenied(_)
                | Self::DeviceBusy(_)
                | Self::DeviceDisconnected(_)
                | Self::UnsupportedConfig(_)
        )
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoInputDevice => write!(
                f,
                "No microphone was found. Connect an input device and try again."
            ),
            Self::NoOutputDevice => write!(
                f,
                "No audio output device was found. Connect speakers or headphones and try again."
            ),
            Self::PermissionDenied(msg)
            | Self::DeviceBusy(msg)
            | Self::DeviceDisconnected(msg)
            | Self::UnsupportedConfig(msg)
            | Self::EncodeFailed(msg)
            | Self::DecodeFailed(msg)
            | Self::StreamFailed(msg)
            | Self::Io(msg) => f.write_str(msg),
            Self::EmptyRecording => write!(f, "Voice recording was empty."),
            Self::PayloadTooLarge { size, max } => write!(
                f,
                "Encoded voice note is too large ({size} bytes; maximum is {max} bytes)."
            ),
            Self::Cancelled => write!(f, "Voice recording was cancelled."),
        }
    }
}

impl std::error::Error for AudioError {}
