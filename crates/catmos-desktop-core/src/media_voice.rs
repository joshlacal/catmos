//! Cross-client voice message decoding (Ogg/Opus, WebM/Opus, M4A/AAC, ADTS, WAV)
//! and desktop voice payload constants.

use std::io::Cursor;
use std::sync::Arc;

use audiopus::coder::Decoder as OpusDecoder;
use audiopus::{Channels as OpusChannels, MutSignals, SampleRate as OpusSampleRate};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::default::formats::{AdtsReader, IsoMp4Reader, MkvReader, WavReader};

pub use crate::media::MediaError;

/// Maximum plaintext voice payload size (`8 MiB - 16` bytes = `8_388_592` B) so
/// AES-256-GCM encryption (`+ 16` byte tag) fits within `AUDIO_CIPHERTEXT_MAX` (8 MiB).
pub const VOICE_PLAINTEXT_MAX_BYTES: usize = 8 * 1024 * 1024 - 16;

/// Canonical desktop voice attachment MIME type for Ogg/Opus voice messages.
pub const VOICE_OGG_OPUS_MIME: &str = "audio/ogg; codecs=opus";

/// Maximum compressed voice attachment size accepted for decode (8 MiB).
pub const MAX_VOICE_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// Maximum voice note duration (5 minutes = 300 seconds).
pub const MAX_VOICE_DURATION_SECS: u64 = 300;

/// Maximum voice note duration in milliseconds.
pub const MAX_VOICE_DURATION_MS: u64 = MAX_VOICE_DURATION_SECS * 1000;

/// Maximum decoded mono samples at 48 kHz (`300 s * 48_000 Hz = 14_400_000`).
pub const MAX_DECODED_SAMPLES: usize = 48_000 * MAX_VOICE_DURATION_SECS as usize;

/// Maximum decoded `f32` PCM buffer size in bytes (64 MiB).
pub const MAX_DECODED_PCM_BYTES: usize = 64 * 1024 * 1024;

/// Minimum accepted decoded audio sample rate (Hz).
pub const MIN_VOICE_SAMPLE_RATE: u32 = 8_000;

/// Maximum accepted decoded audio sample rate (Hz).
pub const MAX_VOICE_SAMPLE_RATE: u32 = 96_000;

const OPUS_OUTPUT_SAMPLE_RATE: u32 = 48_000;
const MIN_OPUS_PACKET_SAMPLES: usize = OPUS_OUTPUT_SAMPLE_RATE as usize / 400; // 2.5 ms
const MAX_OPUS_PACKET_SAMPLES: usize = OPUS_OUTPUT_SAMPLE_RATE as usize * 120 / 1000; // 120 ms
const MAX_OPUS_DECODE_PACKETS: usize =
    (MAX_DECODED_SAMPLES + u16::MAX as usize).div_ceil(MIN_OPUS_PACKET_SAMPLES);
const MAX_SYMPHONIA_DECODE_PACKETS: usize = 200_000;

/// Decoded interleaved `f32` PCM audio ready for lock-free `cpal` playback.
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub samples: Arc<Vec<f32>>,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_ms: u64,
}

impl DecodedAudio {
    /// Approximate heap footprint in bytes of the decoded `f32` sample buffer.
    pub fn byte_len(&self) -> usize {
        self.samples.len() * std::mem::size_of::<f32>()
    }

    /// Number of multi-channel sample frames in `samples`.
    pub fn total_frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / usize::from(self.channels)
        }
    }
}

fn validate_audio_spec(sample_rate: u32, channels: usize) -> Result<u16, MediaError> {
    let channels_u16 = u16::try_from(channels).unwrap_or(u16::MAX);
    if channels == 0
        || channels > 2
        || !(MIN_VOICE_SAMPLE_RATE..=MAX_VOICE_SAMPLE_RATE).contains(&sample_rate)
    {
        return Err(MediaError::InvalidAudioSpec {
            sample_rate,
            channels: channels_u16,
        });
    }
    Ok(channels_u16)
}

fn i16_sample_to_f32(sample: i16) -> f32 {
    (f32::from(sample) / 32_768.0).clamp(-1.0, 1.0)
}

fn compute_duration_ms(total_frames: usize, sample_rate: u32) -> u64 {
    if total_frames == 0 || sample_rate == 0 {
        return 0;
    }
    ((total_frames as u128 * 1000) / u128::from(sample_rate))
        .max(1)
        .min(u128::from(u64::MAX)) as u64
}

fn is_ebml_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3]
}

fn is_isomp4_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 8 && &bytes[4..8] == b"ftyp"
}

fn is_wav_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

fn is_adts_magic(bytes: &[u8]) -> bool {
    // 12-bit syncword 0xFFF, 2-bit layer must be 00, minimum 7-byte header.
    bytes.len() >= 7 && bytes[0] == 0xFF && (bytes[1] & 0xF6) == 0xF0
}

fn base_mime(content_type: Option<&str>) -> String {
    content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

fn decode_ogg_opus(bytes: &[u8]) -> Result<DecodedAudio, MediaError> {
    let pcm_le = catbird_mls::voice::decode_opus_to_pcm(bytes).map_err(|err| match err {
        catbird_mls::voice::VoiceError::InputTooLarge => MediaError::InputTooLarge {
            size: bytes.len(),
            max: MAX_VOICE_INPUT_BYTES,
        },
        catbird_mls::voice::VoiceError::DecodedTooLong => MediaError::DurationExceeded {
            duration_ms: MAX_VOICE_DURATION_MS + 1,
            max_ms: MAX_VOICE_DURATION_MS,
        },
        catbird_mls::voice::VoiceError::TooManyPackets { limit } => {
            MediaError::PacketLimitExceeded { limit }
        }
        other => MediaError::DecodeFailed(other.to_string()),
    })?;

    let sample_count = pcm_le.len() / 2;
    if sample_count == 0 {
        return Err(MediaError::EmptyInput);
    }
    if sample_count > MAX_DECODED_SAMPLES {
        return Err(MediaError::DurationExceeded {
            duration_ms: compute_duration_ms(sample_count, OPUS_OUTPUT_SAMPLE_RATE),
            max_ms: MAX_VOICE_DURATION_MS,
        });
    }
    let f32_bytes = sample_count.checked_mul(std::mem::size_of::<f32>()).ok_or(
        MediaError::DecodedTooLarge {
            bytes: usize::MAX,
            max: MAX_DECODED_PCM_BYTES,
        },
    )?;
    if f32_bytes > MAX_DECODED_PCM_BYTES {
        return Err(MediaError::DecodedTooLarge {
            bytes: f32_bytes,
            max: MAX_DECODED_PCM_BYTES,
        });
    }

    let mut samples = Vec::with_capacity(sample_count);
    for chunk in pcm_le.as_chunks::<2>().0 {
        samples.push(i16_sample_to_f32(i16::from_le_bytes(*chunk)));
    }
    let duration_ms = compute_duration_ms(samples.len(), OPUS_OUTPUT_SAMPLE_RATE);
    if duration_ms > MAX_VOICE_DURATION_MS {
        return Err(MediaError::DurationExceeded {
            duration_ms,
            max_ms: MAX_VOICE_DURATION_MS,
        });
    }
    Ok(DecodedAudio {
        samples: Arc::new(samples),
        sample_rate: OPUS_OUTPUT_SAMPLE_RATE,
        channels: 1,
        duration_ms,
    })
}

fn opus_pre_skip_from_extra_data(extra_data: Option<&[u8]>) -> usize {
    let Some(data) = extra_data else {
        return 0;
    };
    if data.len() >= 12 && data.starts_with(b"OpusHead") && data[8] == 1 {
        return usize::from(u16::from_le_bytes([data[10], data[11]]));
    }
    0
}

fn decode_opus_packets_from_reader(
    reader: &mut dyn FormatReader,
    track_id: u32,
    params: &AudioCodecParameters,
    track_delay: Option<u32>,
) -> Result<DecodedAudio, MediaError> {
    let declared_channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(1);
    let declared_rate = params.sample_rate.unwrap_or(OPUS_OUTPUT_SAMPLE_RATE);
    let _ = validate_audio_spec(declared_rate, declared_channels)?;

    let mut pre_skip_remaining = track_delay
        .map(|d| d as usize)
        .unwrap_or_else(|| opus_pre_skip_from_extra_data(params.extra_data.as_deref()));
    let packet_limit = (MAX_DECODED_SAMPLES.saturating_add(pre_skip_remaining))
        .div_ceil(MIN_OPUS_PACKET_SAMPLES)
        .min(MAX_OPUS_DECODE_PACKETS);

    let mut decoder = OpusDecoder::new(OpusSampleRate::Hz48000, OpusChannels::Mono)
        .map_err(|e| MediaError::DecodeFailed(format!("Opus decoder init failed: {e}")))?;
    let mut decode_buf = vec![0i16; MAX_OPUS_PACKET_SAMPLES];
    let mut samples: Vec<f32> = Vec::new();
    let mut packet_count = 0usize;

    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(err) => {
                return Err(MediaError::DecodeFailed(format!(
                    "container demux error: {err}"
                )));
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        packet_count = packet_count
            .checked_add(1)
            .ok_or(MediaError::PacketLimitExceeded {
                limit: packet_limit,
            })?;
        if packet_count > packet_limit {
            return Err(MediaError::PacketLimitExceeded {
                limit: packet_limit,
            });
        }
        if packet.data.is_empty() {
            continue;
        }

        let input_packet: audiopus::packet::Packet<'_> = (&packet.data[..])
            .try_into()
            .map_err(|e: audiopus::Error| MediaError::DecodeFailed(format!("Opus packet: {e}")))?;
        let output_signals: MutSignals<'_, i16> = (&mut decode_buf)
            .try_into()
            .map_err(|e: audiopus::Error| MediaError::DecodeFailed(format!("Opus buffer: {e}")))?;
        let decoded_samples = decoder
            .decode(Some(input_packet), output_signals, false)
            .map_err(|e| MediaError::DecodeFailed(format!("Opus decode error: {e}")))?;

        let skip_now = pre_skip_remaining.min(decoded_samples);
        pre_skip_remaining -= skip_now;
        let playable = &decode_buf[skip_now..decoded_samples];

        let next_len =
            samples
                .len()
                .checked_add(playable.len())
                .ok_or(MediaError::DecodedTooLarge {
                    bytes: usize::MAX,
                    max: MAX_DECODED_PCM_BYTES,
                })?;
        if next_len > MAX_DECODED_SAMPLES {
            return Err(MediaError::DurationExceeded {
                duration_ms: compute_duration_ms(next_len, OPUS_OUTPUT_SAMPLE_RATE),
                max_ms: MAX_VOICE_DURATION_MS,
            });
        }
        let next_bytes = next_len.checked_mul(std::mem::size_of::<f32>()).ok_or(
            MediaError::DecodedTooLarge {
                bytes: usize::MAX,
                max: MAX_DECODED_PCM_BYTES,
            },
        )?;
        if next_bytes > MAX_DECODED_PCM_BYTES {
            return Err(MediaError::DecodedTooLarge {
                bytes: next_bytes,
                max: MAX_DECODED_PCM_BYTES,
            });
        }
        samples.extend(playable.iter().copied().map(i16_sample_to_f32));
    }

    if samples.is_empty() {
        return Err(MediaError::DecodeFailed(
            "Opus container yielded zero audio samples".to_string(),
        ));
    }
    let duration_ms = compute_duration_ms(samples.len(), OPUS_OUTPUT_SAMPLE_RATE);
    if duration_ms > MAX_VOICE_DURATION_MS {
        return Err(MediaError::DurationExceeded {
            duration_ms,
            max_ms: MAX_VOICE_DURATION_MS,
        });
    }
    Ok(DecodedAudio {
        samples: Arc::new(samples),
        sample_rate: OPUS_OUTPUT_SAMPLE_RATE,
        channels: 1,
        duration_ms,
    })
}

fn decode_symphonia_reader(reader: &mut dyn FormatReader) -> Result<DecodedAudio, MediaError> {
    let track = reader
        .default_track(TrackType::Audio)
        .or_else(|| reader.first_track(TrackType::Audio))
        .ok_or_else(|| MediaError::UnsupportedFormat("container has no audio track".to_string()))?;
    let track_id = track.id;
    let track_delay = track.delay;
    let track_duration = track.duration;
    let track_time_base = track.time_base;

    let audio_params = match track.codec_params.as_ref() {
        Some(CodecParameters::Audio(params)) => params.clone(),
        _ => {
            return Err(MediaError::UnsupportedFormat(
                "audio track has missing or non-audio codec parameters".to_string(),
            ));
        }
    };

    if let (Some(dur), Some(tb)) = (track_duration, track_time_base)
        && let Some(time) = tb.calc_duration(dur)
        && time.as_secs() > (MAX_VOICE_DURATION_SECS + 1) as i64
    {
        return Err(MediaError::DurationExceeded {
            duration_ms: time.as_millis().max(0).min(i128::from(u64::MAX)) as u64,
            max_ms: MAX_VOICE_DURATION_MS,
        });
    }

    if audio_params.codec == CODEC_ID_OPUS {
        return decode_opus_packets_from_reader(reader, track_id, &audio_params, track_delay);
    }

    if let (Some(rate), Some(channels)) = (audio_params.sample_rate, audio_params.channels.as_ref())
    {
        let _ = validate_audio_spec(rate, channels.count())?;
    }

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|e| MediaError::UnsupportedFormat(format!("audio codec unsupported: {e}")))?;

    let mut samples: Vec<f32> = Vec::new();
    let mut scratch: Vec<f32> = Vec::new();
    let mut out_sample_rate: Option<u32> = None;
    let mut out_channels: Option<u16> = None;
    let mut total_frames: usize = 0;
    let mut packet_count: usize = 0;

    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(err) => {
                return Err(MediaError::DecodeFailed(format!(
                    "container demux error: {err}"
                )));
            }
        };
        if packet.track_id != track_id {
            continue;
        }
        packet_count = packet_count
            .checked_add(1)
            .ok_or(MediaError::PacketLimitExceeded {
                limit: MAX_SYMPHONIA_DECODE_PACKETS,
            })?;
        if packet_count > MAX_SYMPHONIA_DECODE_PACKETS {
            return Err(MediaError::PacketLimitExceeded {
                limit: MAX_SYMPHONIA_DECODE_PACKETS,
            });
        }

        let decoded = decoder
            .decode(&packet)
            .map_err(|e| MediaError::DecodeFailed(format!("audio decode error: {e}")))?;
        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }

        let spec = decoded.spec();
        let rate = spec.rate();
        let ch_count = spec.channels().count();
        let channels = validate_audio_spec(rate, ch_count)?;
        match (out_sample_rate, out_channels) {
            (None, None) => {
                out_sample_rate = Some(rate);
                out_channels = Some(channels);
            }
            (Some(prev_rate), Some(prev_ch)) if prev_rate == rate && prev_ch == channels => {}
            _ => {
                return Err(MediaError::DecodeFailed(
                    "audio stream changed sample rate or channel count mid-stream".to_string(),
                ));
            }
        }

        let next_frames = total_frames
            .checked_add(frames)
            .ok_or(MediaError::DurationExceeded {
                duration_ms: u64::MAX,
                max_ms: MAX_VOICE_DURATION_MS,
            })?;
        let max_frames_for_rate = (rate as usize).saturating_mul(MAX_VOICE_DURATION_SECS as usize);
        if next_frames > max_frames_for_rate {
            return Err(MediaError::DurationExceeded {
                duration_ms: compute_duration_ms(next_frames, rate),
                max_ms: MAX_VOICE_DURATION_MS,
            });
        }

        let needed_samples = frames
            .checked_mul(ch_count)
            .ok_or(MediaError::DecodedTooLarge {
                bytes: usize::MAX,
                max: MAX_DECODED_PCM_BYTES,
            })?;
        let next_total_samples =
            samples
                .len()
                .checked_add(needed_samples)
                .ok_or(MediaError::DecodedTooLarge {
                    bytes: usize::MAX,
                    max: MAX_DECODED_PCM_BYTES,
                })?;
        let next_bytes = next_total_samples
            .checked_mul(std::mem::size_of::<f32>())
            .ok_or(MediaError::DecodedTooLarge {
                bytes: usize::MAX,
                max: MAX_DECODED_PCM_BYTES,
            })?;
        if next_bytes > MAX_DECODED_PCM_BYTES {
            return Err(MediaError::DecodedTooLarge {
                bytes: next_bytes,
                max: MAX_DECODED_PCM_BYTES,
            });
        }

        if scratch.len() < needed_samples {
            scratch.resize(needed_samples, 0.0);
        }
        decoded.copy_to_slice_interleaved(&mut scratch[..needed_samples]);
        samples.extend_from_slice(&scratch[..needed_samples]);
        total_frames = next_frames;
    }

    let (Some(sample_rate), Some(channels)) = (out_sample_rate, out_channels) else {
        return Err(MediaError::DecodeFailed(
            "audio container yielded zero decoded frames".to_string(),
        ));
    };
    let duration_ms = compute_duration_ms(total_frames, sample_rate);
    if duration_ms > MAX_VOICE_DURATION_MS {
        return Err(MediaError::DurationExceeded {
            duration_ms,
            max_ms: MAX_VOICE_DURATION_MS,
        });
    }
    Ok(DecodedAudio {
        samples: Arc::new(samples),
        sample_rate,
        channels,
        duration_ms,
    })
}

fn make_mss(bytes: &[u8]) -> MediaSourceStream<'static> {
    MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default())
}

/// Decodes a decrypted Catbird voice attachment into interleaved `f32` PCM.
///
/// Sniffs container magic bytes first (`OggS`, EBML `0x1A45DFA3`, ISO MP4 `ftyp`,
/// `RIFF..WAVE`, ADTS `0xFFF0`) before consulting `content_type`. Enforces strict
/// pre-decode and streaming DoS bounds (`<= 8 MiB` compressed input, `<= 300 s`,
/// `<= 64 MiB` decoded PCM, `1..=2` channels, `8_000..=96_000` Hz, packet caps).
pub fn decode_voice_audio(
    bytes: &[u8],
    content_type: Option<&str>,
) -> Result<DecodedAudio, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::EmptyInput);
    }
    if bytes.len() > MAX_VOICE_INPUT_BYTES {
        return Err(MediaError::InputTooLarge {
            size: bytes.len(),
            max: MAX_VOICE_INPUT_BYTES,
        });
    }

    if bytes.starts_with(b"OggS") {
        return decode_ogg_opus(bytes);
    }
    if is_ebml_magic(bytes) {
        let mut reader = MkvReader::try_new(make_mss(bytes), FormatOptions::default())
            .map_err(|e| MediaError::DecodeFailed(format!("WebM/MKV open failed: {e}")))?;
        return decode_symphonia_reader(&mut reader);
    }
    if is_isomp4_magic(bytes) {
        let mut reader = IsoMp4Reader::try_new(make_mss(bytes), FormatOptions::default())
            .map_err(|e| MediaError::DecodeFailed(format!("MP4/M4A open failed: {e}")))?;
        return decode_symphonia_reader(&mut reader);
    }
    if is_wav_magic(bytes) {
        let mut reader = WavReader::try_new(make_mss(bytes), FormatOptions::default())
            .map_err(|e| MediaError::DecodeFailed(format!("WAV open failed: {e}")))?;
        return decode_symphonia_reader(&mut reader);
    }
    if is_adts_magic(bytes) {
        let mut reader = AdtsReader::try_new(make_mss(bytes), FormatOptions::default())
            .map_err(|e| MediaError::DecodeFailed(format!("ADTS open failed: {e}")))?;
        return decode_symphonia_reader(&mut reader);
    }

    match base_mime(content_type).as_str() {
        "audio/opus" => Err(MediaError::UnsupportedFormat(
            "Unframed raw audio/opus is not supported; expected an Ogg/Opus container".to_string(),
        )),
        mime if !mime.is_empty() => Err(MediaError::UnsupportedFormat(format!(
            "unrecognized audio container magic bytes for MIME type `{mime}`"
        ))),
        _ => Err(MediaError::UnsupportedFormat(
            "unrecognized voice audio container magic bytes".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use catbird_mls::{MLSError, PlatformHttpRequest, PlatformHttpResponse, PlatformTransport};

    use crate::mls::DesktopMlsManager;
    use crate::native_archive_auth;
    use crate::service::{BrowserOpener, DesktopEngine};

    const FIXTURE_WEBM_OPUS: &[u8] = include_bytes!("../tests/fixtures/voice_opus.webm");
    const FIXTURE_M4A_AAC: &[u8] = include_bytes!("../tests/fixtures/voice_aac.m4a");
    const FIXTURE_ADTS_AAC: &[u8] = include_bytes!("../tests/fixtures/voice_aac.aac");
    const FIXTURE_WEBM_BOMB_302S: &[u8] = include_bytes!("../tests/fixtures/voice_bomb_302s.webm");
    const FIXTURE_M4A_BOMB_64MIB: &[u8] =
        include_bytes!("../tests/fixtures/voice_bomb_64mib_pcm.m4a");

    fn generate_sine_pcm_i16(freq_hz: f32, duration_secs: f32, sample_rate: u32) -> Vec<i16> {
        let count = (sample_rate as f32 * duration_secs) as usize;
        (0..count)
            .map(|i| {
                let t = i as f32 / sample_rate as f32;
                (f32::sin(2.0 * std::f32::consts::PI * freq_hz * t) * i16::MAX as f32 * 0.5) as i16
            })
            .collect()
    }

    fn build_wav_pcm16(samples: &[i16], sample_rate: u32, channels: u16) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36u32.saturating_add(data_len)).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|&s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    struct NoopBrowser;
    impl BrowserOpener for NoopBrowser {
        fn open_url(&self, _url: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct VoiceSpaceState {
        repo: HashMap<(String, String, String), serde_json::Value>,
        heads: HashMap<String, Vec<serde_json::Value>>,
        chat_keys: HashMap<String, Vec<serde_json::Value>>,
        uploaded_blobs: Vec<Vec<u8>>,
    }

    struct VoiceRecordingTransport {
        did: String,
        pds_url: String,
        archive_auth: Arc<native_archive_auth::NativeArchiveAuthFixture>,
        state: Arc<Mutex<VoiceSpaceState>>,
    }

    impl VoiceRecordingTransport {
        fn ok_json(v: serde_json::Value) -> Result<PlatformHttpResponse, MLSError> {
            Ok(PlatformHttpResponse {
                status: 200,
                headers: vec![],
                body: serde_json::to_vec(&v).unwrap(),
            })
        }

        fn err_json(status: u16, code: &str) -> Result<PlatformHttpResponse, MLSError> {
            Ok(PlatformHttpResponse {
                status,
                headers: vec![],
                body: serde_json::to_vec(&serde_json::json!({ "error": code })).unwrap(),
            })
        }
    }

    impl PlatformTransport for VoiceRecordingTransport {
        fn execute_http(
            &self,
            request: PlatformHttpRequest,
        ) -> Result<PlatformHttpResponse, MLSError> {
            if let Some(did) = request.url.strip_prefix("https://plc.directory/") {
                return Self::ok_json(self.archive_auth.did_document(did, &self.pds_url)?);
            }
            if request.url.contains("uploadBlob")
                && let Some(body) = request.body.as_ref()
            {
                self.state.lock().unwrap().uploaded_blobs.push(body.clone());
            }
            self.archive_auth.execute_for(&self.did, &request, |req| {
                if let Some(host) = req
                    .url
                    .strip_prefix("https://")
                    .and_then(|s| s.strip_suffix("/.well-known/did.json"))
                    .filter(|s| !s.contains('/'))
                {
                    let web_did = format!("did:web:{host}");
                    return Self::ok_json(serde_json::json!({
                        "id": web_did,
                        "service": [{
                            "id": format!("{web_did}#atproto_pds"),
                            "type": "AtprotoPersonalDataServer",
                            "serviceEndpoint": format!("https://{host}"),
                        }]
                    }));
                }
                let (path, query_opt) = match req.url.split_once('?') {
                    Some((p, q)) => (p, Some(q)),
                    None => (req.url.as_str(), None),
                };
                let Some((_, nsid)) = path.rsplit_once("/xrpc/") else {
                    return Self::err_json(404, "NotFound");
                };
                let mut q = HashMap::new();
                if let Some(qs) = query_opt {
                    for pair in qs.split('&').filter(|s| !s.is_empty()) {
                        if let Some((k, v)) = pair.split_once('=') {
                            q.insert(
                                k.to_string(),
                                urlencoding::decode(v).unwrap_or_default().into_owned(),
                            );
                        }
                    }
                }
                let body: serde_json::Value = req
                    .body
                    .as_deref()
                    .and_then(|b| serde_json::from_slice(b).ok())
                    .unwrap_or(serde_json::Value::Null);
                let mut st = self.state.lock().unwrap();
                match nsid {
                    "com.atproto.repo.createRecord" | "com.atproto.repo.putRecord" => {
                        let repo = body["repo"].as_str().unwrap_or_default().to_string();
                        let col = body["collection"].as_str().unwrap_or_default().to_string();
                        let rkey = body["rkey"].as_str().unwrap_or_default().to_string();
                        let uri = format!("at://{repo}/{col}/{rkey}");
                        st.repo.insert((repo, col, rkey), body["record"].clone());
                        Self::ok_json(serde_json::json!({ "uri": uri, "cid": "bafyreivoicetest" }))
                    }
                    "com.atproto.repo.getRecord" => {
                        let repo = q.get("repo").cloned().unwrap_or_default();
                        let col = q.get("collection").cloned().unwrap_or_default();
                        let rkey = q.get("rkey").cloned().unwrap_or_default();
                        match st.repo.get(&(repo, col, rkey)) {
                            Some(val) => Self::ok_json(serde_json::json!({
                                "uri": "at://test",
                                "cid": "bafyreivoicetest",
                                "value": val,
                            })),
                            None => Self::err_json(400, "RecordNotFound"),
                        }
                    }
                    "com.atproto.repo.listRecords" => {
                        let repo = q.get("repo").cloned().unwrap_or_default();
                        let col = q.get("collection").cloned().unwrap_or_default();
                        let records: Vec<serde_json::Value> = st
                            .repo
                            .iter()
                            .filter(|((r, c, _), _)| *r == repo && *c == col)
                            .map(|((r, c, k), v)| {
                                serde_json::json!({
                                    "uri": format!("at://{r}/{c}/{k}"),
                                    "cid": "bafyreivoicetest",
                                    "value": v,
                                })
                            })
                            .collect();
                        Self::ok_json(serde_json::json!({ "records": records }))
                    }
                    "blue.catbird.chat.enrollDevice" | "blue.catbird.chat.registerDevice" => {
                        let b = &body["signedRequest"]["body"];
                        let dev = b["deviceId"].as_str().unwrap_or_default().to_string();
                        let pk_raw =
                            catbird_mls::client::chat_wire::json_bytes(&b["signaturePublicKey"])?;
                        let key_id = catbird_mls::canonical_transport::derive_key_id(&pk_raw);
                        let pk = if b["signaturePublicKey"].is_string() {
                            serde_json::json!({ "$bytes": b["signaturePublicKey"] })
                        } else {
                            b["signaturePublicKey"].clone()
                        };
                        let keys = st.chat_keys.entry(self.did.clone()).or_default();
                        if !keys.contains(&pk) {
                            keys.push(pk.clone());
                        }
                        Self::ok_json(serde_json::json!({
                            "device": {
                                "deviceId": dev,
                                "keyId": key_id,
                                "signaturePublicKey": pk,
                                "authGeneration": 1,
                                "status": "active",
                                "createdAt": "2026-12-23T00:00:00.000Z",
                                "updatedAt": "2026-12-23T00:00:00.000Z",
                                "availablePackageCount": 2,
                                "reservedPackageCount": 0,
                            }
                        }))
                    }
                    "blue.catbird.chat.publishDirectRequestKeys" => {
                        Self::ok_json(serde_json::json!({ "published": true }))
                    }
                    "blue.catbird.chat.replenishKeyPackages" => {
                        Self::ok_json(serde_json::json!({ "acceptedCount": 4 }))
                    }
                    "blue.catbird.partridge.publishEpochHead"
                    | "blue.catbird.labyrinth.publishEpochHead" => {
                        let epoch = body["epoch"].clone();
                        let n = epoch["epochNumber"].as_u64();
                        let list = st.heads.entry(self.did.clone()).or_default();
                        list.retain(|e| e["epochNumber"].as_u64() != n);
                        list.push(epoch);
                        list.sort_by_key(|e| e["epochNumber"].as_u64());
                        Self::ok_json(serde_json::json!({}))
                    }
                    "blue.catbird.partridge.getEpochHead"
                    | "blue.catbird.labyrinth.getEpochHead" => {
                        let did = q.get("did").cloned().unwrap_or_default();
                        let list = st.heads.get(&did).cloned().unwrap_or_default();
                        match list.last().cloned() {
                            Some(epoch) => Self::ok_json(serde_json::json!({
                                "epoch": epoch,
                                "chain": list,
                                "floorSeq": 0,
                                "receivedAt": "2026-12-23T00:00:00Z",
                            })),
                            None => Self::err_json(404, "EpochNotFound"),
                        }
                    }
                    "blue.catbird.partridge.getChatDeviceKeys"
                    | "blue.catbird.partridge.getMemberDevices"
                    | "blue.catbird.labyrinth.getChatDeviceKeys"
                    | "blue.catbird.labyrinth.getMemberDevices" => {
                        let did = q.get("did").cloned().unwrap_or_default();
                        let items: Vec<serde_json::Value> = st
                            .chat_keys
                            .get(&did)
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|k| serde_json::json!({ "signingPublicKey": k, "joinedSeq": 0 }))
                            .collect();
                        Self::ok_json(serde_json::json!({ "items": items }))
                    }
                    other => Self::err_json(501, other),
                }
            })
        }

        fn connect_realtime_stream(&self, _: String, _: Option<i64>) -> Result<(), MLSError> {
            Ok(())
        }

        fn disconnect_realtime_stream(&self) -> Result<(), MLSError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn send_voice_passes_raw_opus_once_with_8mib_cap_and_ogg_mime() {
        let pcm = generate_sine_pcm_i16(440.0, 1.0, 48_000);
        let mut tmp_pcm = tempfile::NamedTempFile::new().expect("temp pcm");
        for s in &pcm {
            tmp_pcm.write_all(&s.to_le_bytes()).unwrap();
        }
        tmp_pcm.flush().unwrap();

        let prepared =
            catbird_mls::voice::prepare_voice_message(tmp_pcm.path().to_str().unwrap(), 48_000)
                .expect("prepare_voice_message");
        assert!(prepared.opus_data.starts_with(b"OggS"));
        assert!(!prepared.encrypted_blob.starts_with(b"OggS"));

        let tmp = tempfile::tempdir().expect("tempdir");
        // Valid 24-char base32 did:plc suffix (lowercase a-z2-7).
        let did = "did:plc:catmosvoiceguardaaaaabbb";
        let pds_url = "https://pds.catmos.test";
        let ds_url = "https://chat.catbird.blue";
        let ds_did = "did:web:chat.catbird.blue";
        let archive_auth = Arc::new(native_archive_auth::NativeArchiveAuthFixture::new(
            did,
            Arc::new(|| chrono::Utc::now().timestamp_millis()),
        ));
        let state = Arc::new(Mutex::new(VoiceSpaceState::default()));
        let transport: Arc<dyn PlatformTransport> = Arc::new(VoiceRecordingTransport {
            did: did.to_string(),
            pds_url: pds_url.to_string(),
            archive_auth,
            state: Arc::clone(&state),
        });

        let mgr = Arc::new(DesktopMlsManager::new_offline_with_transport_for_testing(
            tmp.path().to_path_buf(),
            transport,
            pds_url,
            ds_url,
            ds_did,
        ));
        mgr.enable_and_enroll(did, Some(true), None)
            .expect("enroll");

        let (group, _, _) = mgr
            .create_group_detailed(did, "Voice Room".to_string(), vec![], None)
            .expect("create group");
        let convo_id = group.conversation_id.clone();

        let engine = DesktopEngine::new_with_manager_for_testing(
            tmp.path().to_path_buf(),
            Arc::new(NoopBrowser),
            mgr.clone(),
            did.to_string(),
        );

        // 1. Reject > VOICE_PLAINTEXT_MAX_BYTES (8 MiB - 16).
        let oversized = vec![0x4F; VOICE_PLAINTEXT_MAX_BYTES + 1];
        let err = engine
            .send_voice(
                convo_id.clone(),
                oversized,
                1000,
                prepared.waveform.clone(),
                None,
                Some("too big".to_string()),
            )
            .await
            .expect_err("oversized voice plaintext must be rejected");
        assert!(
            err.contains("8") || err.to_lowercase().contains("large"),
            "unexpected oversized error: {err}"
        );

        // 2. Double-encryption guard: passing pre-encrypted `prepared.encrypted_blob`
        // under default / Ogg MIME must be rejected immediately.
        let dbl_err = engine
            .send_voice(
                convo_id.clone(),
                prepared.encrypted_blob.clone(),
                prepared.duration_ms,
                prepared.waveform.clone(),
                None,
                Some("hello".to_string()),
            )
            .await
            .expect_err("pre-encrypted blob must be rejected by double-encryption guard");
        assert!(
            dbl_err.to_lowercase().contains("ogg")
                || dbl_err.to_lowercase().contains("unencrypted"),
            "unexpected double-encryption guard error: {dbl_err}"
        );

        // 3. Valid send with raw `prepared.opus_data`, default MIME -> "audio/ogg; codecs=opus",
        // transcript preserved, and ciphertext encrypted ONCE (wire decrypt starts with "OggS"
        // and equals `prepared.opus_data` byte-for-byte).
        let sent = engine
            .send_voice(
                convo_id.clone(),
                prepared.opus_data.clone(),
                prepared.duration_ms,
                prepared.waveform.clone(),
                None,
                Some("hello".to_string()),
            )
            .await
            .expect("send_voice with raw opus_data");
        assert_eq!(sent.message_type, "voice");
        let aud = sent.audio.as_ref().expect("voice audio attachment");
        assert_eq!(aud.content_type, VOICE_OGG_OPUS_MIME);
        assert_eq!(aud.transcript.as_deref(), Some("hello"));
        assert_eq!(
            aud.size,
            prepared.opus_data.len() as u64 + 16,
            "ciphertext must be encrypted exactly once (plaintext + 16-byte AEAD tag)"
        );

        let uploaded = state.lock().unwrap().uploaded_blobs.clone();
        assert_eq!(uploaded.len(), 1, "expected exactly 1 Space blob upload");
        let decrypted_wire =
            catbird_mls::blob_crypto::decrypt_blob(&uploaded[0], &aud.key, &aud.iv, &aud.sha256)
                .expect("decrypt uploaded Space blob once");
        assert!(
            decrypted_wire.starts_with(b"OggS"),
            "decrypted wire blob must start with OggS (proving no double-encryption)"
        );
        assert_eq!(
            decrypted_wire, prepared.opus_data,
            "decrypted wire blob must match raw prepared.opus_data byte-for-byte"
        );

        // Verify persisted message row in SQLCipher preserves MIME + transcript.
        let fetched = engine
            .get_messages(convo_id, None, Some(false))
            .await
            .expect("get_messages");
        let persisted = fetched
            .iter()
            .find(|m| m.id == sent.id)
            .expect("sent voice message persisted");
        let persisted_aud = persisted.audio.as_ref().expect("persisted audio");
        assert_eq!(persisted_aud.content_type, VOICE_OGG_OPUS_MIME);
        assert_eq!(persisted_aud.transcript.as_deref(), Some("hello"));

        // Verify decrypted wire bytes round-trip cleanly through decode_voice_audio.
        let decoded_roundtrip = decode_voice_audio(&decrypted_wire, Some(&aud.content_type))
            .expect("round-trip decode decrypted wire opus");
        assert_eq!(decoded_roundtrip.sample_rate, 48_000);
        assert_eq!(decoded_roundtrip.channels, 1);
        assert!(decoded_roundtrip.duration_ms >= 900 && decoded_roundtrip.duration_ms <= 1100);
        assert!(rms(&decoded_roundtrip.samples) > 0.01);
    }

    #[test]
    fn voice_decoder_decodes_ogg_webm_aac_wav_and_rejects_oversized_and_packet_bomb_inputs() {
        // 1. Ogg/Opus from non-48kHz (16kHz) resample round-trip via prepare_voice_message.
        let pcm_16k = generate_sine_pcm_i16(440.0, 0.5, 16_000);
        let mut tmp_pcm = tempfile::NamedTempFile::new().expect("temp pcm");
        for s in &pcm_16k {
            tmp_pcm.write_all(&s.to_le_bytes()).unwrap();
        }
        tmp_pcm.flush().unwrap();
        let prepared_16k =
            catbird_mls::voice::prepare_voice_message(tmp_pcm.path().to_str().unwrap(), 16_000)
                .expect("prepare 16k voice");
        let ogg_dec = decode_voice_audio(&prepared_16k.opus_data, Some(VOICE_OGG_OPUS_MIME))
            .expect("decode Ogg/Opus");
        assert_eq!(ogg_dec.sample_rate, 48_000);
        assert_eq!(ogg_dec.channels, 1);
        assert!(ogg_dec.duration_ms >= 450 && ogg_dec.duration_ms <= 550);
        assert!(rms(&ogg_dec.samples) > 0.01);

        // 2. WebM/Opus (Chromium/Firefox).
        let webm_dec = decode_voice_audio(FIXTURE_WEBM_OPUS, Some("audio/webm;codecs=opus"))
            .expect("decode WebM/Opus");
        assert_eq!(webm_dec.sample_rate, 48_000);
        assert_eq!(webm_dec.channels, 1);
        assert!(webm_dec.duration_ms >= 150 && webm_dec.duration_ms <= 350);
        assert!(rms(&webm_dec.samples) > 0.05);

        // 3. M4A / ISO MP4 AAC (Safari).
        let m4a_dec = decode_voice_audio(FIXTURE_M4A_AAC, Some("audio/mp4")).expect("decode M4A");
        assert_eq!(m4a_dec.sample_rate, 44_100);
        assert_eq!(m4a_dec.channels, 1);
        assert!(m4a_dec.duration_ms >= 150 && m4a_dec.duration_ms <= 350);
        assert!(rms(&m4a_dec.samples) > 0.05);

        // 4. Raw ADTS AAC.
        let adts_dec =
            decode_voice_audio(FIXTURE_ADTS_AAC, Some("audio/aac")).expect("decode ADTS AAC");
        assert_eq!(adts_dec.sample_rate, 44_100);
        assert_eq!(adts_dec.channels, 1);
        assert!(rms(&adts_dec.samples) > 0.05);

        // 5. WAV PCM (even with mismatched/missing content_type -> magic-byte dispatch wins!).
        let wav_pcm = generate_sine_pcm_i16(440.0, 0.25, 24_000);
        let wav_bytes = build_wav_pcm16(&wav_pcm, 24_000, 1);
        let wav_dec = decode_voice_audio(&wav_bytes, None).expect("decode WAV");
        assert_eq!(wav_dec.sample_rate, 24_000);
        assert_eq!(wav_dec.channels, 1);
        assert_eq!(wav_dec.total_frames(), wav_pcm.len());
        assert!(rms(&wav_dec.samples) > 0.1);

        // 6. Reject > 8 MiB compressed input.
        let too_large = vec![0u8; MAX_VOICE_INPUT_BYTES + 1];
        assert!(matches!(
            decode_voice_audio(&too_large, Some(VOICE_OGG_OPUS_MIME)),
            Err(MediaError::InputTooLarge { .. })
        ));

        // 7. Reject unframed raw audio/opus cleanly.
        let raw_opus_frame = [0xFCu8, 0xFF, 0xFE, 0x00, 0x01, 0x02];
        assert!(matches!(
            decode_voice_audio(&raw_opus_frame, Some("audio/opus")),
            Err(MediaError::UnsupportedFormat(_))
        ));

        // 8. Reject WAV exceeding > 300s and invalid sample rate / channels.
        let mut bad_rate_wav = build_wav_pcm16(&[0i16; 16], 192_000, 1);
        assert!(decode_voice_audio(&bad_rate_wav, Some("audio/wav")).is_err());
        bad_rate_wav = build_wav_pcm16(&[0i16; 16], 48_000, 4);
        assert!(decode_voice_audio(&bad_rate_wav, Some("audio/wav")).is_err());

        // Craft a compact > 300s WAV (8000 Hz mono 16-bit: 301s = 4.816 MB <= 8 MiB input).
        let long_wav_samples = vec![0i16; 8_000 * 301];
        let long_wav = build_wav_pcm16(&long_wav_samples, 8_000, 1);
        assert!(long_wav.len() <= MAX_VOICE_INPUT_BYTES);
        assert!(matches!(
            decode_voice_audio(&long_wav, Some("audio/wav")),
            Err(MediaError::DurationExceeded { .. } | MediaError::DecodedTooLarge { .. })
        ));

        // 9. Compressed decompression bombs:
        //    - 101 KB WebM/Opus expanding past 300s -> DurationExceeded
        //    - 84 KB stereo M4A/AAC (180s < 300s) expanding past 64 MiB f32 PCM -> DecodedTooLarge
        assert!(matches!(
            decode_voice_audio(FIXTURE_WEBM_BOMB_302S, Some("audio/webm;codecs=opus")),
            Err(MediaError::DurationExceeded { .. } | MediaError::PacketLimitExceeded { .. })
        ));
        assert!(matches!(
            decode_voice_audio(FIXTURE_M4A_BOMB_64MIB, Some("audio/mp4")),
            Err(MediaError::DecodedTooLarge { .. })
        ));

        // 10. Corrupted WebM/Ogg packet-bomb / truncated inputs fail closed without panic.
        let mut corrupt_webm = FIXTURE_WEBM_OPUS[..64].to_vec();
        corrupt_webm.extend_from_slice(&[0xFF; 128]);
        assert!(decode_voice_audio(&corrupt_webm, Some("audio/webm;codecs=opus")).is_err());
        assert!(decode_voice_audio(b"OggS\x00\x02corrupt_packet_bomb", Some("audio/ogg")).is_err());
    }
}
