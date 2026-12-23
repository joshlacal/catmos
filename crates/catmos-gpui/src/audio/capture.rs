//! Lock-free `cpal 0.18.2` voice capture, exotic-rate downmix/resampling, live 50 ms
//! RMS metering, `0700` temp PCM staging, and `catbird_mls::voice::prepare_voice_message`
//! Ogg/Opus encoding.

use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use catmos_desktop_core::VOICE_PLAINTEXT_MAX_BYTES;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, Stream, SupportedStreamConfig};
use tempfile::{NamedTempFile, TempDir};

use crate::audio::{
    AudioError, RMS_WINDOW_MS, VOICE_ALLOWED_PREPARE_RATES, VOICE_CAPTURE_TARGET_SAMPLE_RATE,
    VOICE_CONTENT_TYPE, VOICE_MAX_DURATION_SECS,
};

const DEFAULT_RING_BUFFER_SECONDS: usize = 2;
const MIN_RING_BUFFER_SAMPLES: usize = 65_536;
const WRITER_POLL_INTERVAL: Duration = Duration::from_millis(8);
const PCM_BUF_WRITER_CAPACITY: usize = 32 * 1024;

/// Encoded voice note ready for `DesktopEngine::send_voice`.
///
/// Always surfaces raw unencrypted `opus_data` (`OggS`) with
/// `content_type == "audio/ogg; codecs=opus"` — never `prepared.encrypted_blob`
/// — so `upload_conversation_attachment` encrypts the payload exactly once.
#[derive(Debug, Clone)]
pub struct PreparedVoiceNote {
    pub opus_data: Vec<u8>,
    pub duration_ms: u64,
    pub waveform: Vec<f32>,
    pub content_type: String,
}

/// Returns `true` if `sample_rate` is directly accepted by `prepare_voice_message`.
pub fn is_supported_prepare_rate(sample_rate: u32) -> bool {
    VOICE_ALLOWED_PREPARE_RATES.contains(&sample_rate)
}

/// Selects the mono PCM output sample rate for a given hardware capture rate.
///
/// Rates within `prepare_voice_message`'s whitelist (`{8000, 12000, 16000, 24000, 44100, 48000}`)
/// pass through unchanged; any exotic hardware rate (e.g., `96_000`, `88_200`, `192_000`,
/// `32_000`, `22_050`) is linearly resampled to `48_000` Hz.
pub fn target_pcm_sample_rate(hardware_rate: u32) -> u32 {
    if is_supported_prepare_rate(hardware_rate) {
        hardware_rate
    } else {
        VOICE_CAPTURE_TARGET_SAMPLE_RATE
    }
}

#[inline]
fn sanitize_f32(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    (sanitize_f32(sample) * f32::from(i16::MAX))
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

/// Stateful streaming converter that downmixes multi-channel hardware input to mono,
/// converts `F32` / `I16` / `U16` / `I32` to `i16` LE, and linearly resamples rates
/// outside `prepare_voice_message`'s whitelist to 48 kHz without chunk-boundary clicks.
#[derive(Debug, Clone)]
pub struct SampleConverter {
    input_rate: u32,
    output_rate: u32,
    channels: usize,
    ratio: f64,
    phase: f64,
    partial_frame: Vec<f32>,
    mono_buf: Vec<f32>,
}

impl SampleConverter {
    pub fn new(input_rate: u32, channels: u16) -> Result<Self, AudioError> {
        if input_rate == 0 {
            return Err(AudioError::UnsupportedConfig(
                "capture sample rate must be greater than 0".to_string(),
            ));
        }
        if channels == 0 {
            return Err(AudioError::UnsupportedConfig(
                "capture channel count must be at least 1".to_string(),
            ));
        }
        let output_rate = target_pcm_sample_rate(input_rate);
        let ratio = f64::from(input_rate) / f64::from(output_rate);
        Ok(Self {
            input_rate,
            output_rate,
            channels: usize::from(channels),
            ratio,
            phase: 0.0,
            partial_frame: Vec::with_capacity(usize::from(channels)),
            mono_buf: Vec::new(),
        })
    }

    pub fn input_sample_rate(&self) -> u32 {
        self.input_rate
    }

    pub fn output_sample_rate(&self) -> u32 {
        self.output_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels as u16
    }

    /// Pushes interleaved `f32` frames and appends converted mono `i16` samples to `out`.
    pub fn push_f32(&mut self, samples: &[f32], out: &mut Vec<i16>) {
        if samples.is_empty() {
            return;
        }
        self.downmix_f32(samples);
        self.resample_available(out);
    }

    /// Pushes interleaved `i16` frames and appends converted mono `i16` samples to `out`.
    pub fn push_i16(&mut self, samples: &[i16], out: &mut Vec<i16>) {
        self.push_typed(samples, out);
    }

    /// Pushes interleaved `u16` frames and appends converted mono `i16` samples to `out`.
    pub fn push_u16(&mut self, samples: &[u16], out: &mut Vec<i16>) {
        self.push_typed(samples, out);
    }

    /// Pushes interleaved `i32` frames and appends converted mono `i16` samples to `out`.
    pub fn push_i32(&mut self, samples: &[i32], out: &mut Vec<i16>) {
        self.push_typed(samples, out);
    }

    fn push_typed<T>(&mut self, samples: &[T], out: &mut Vec<i16>)
    where
        T: Sample,
        f32: FromSample<T>,
    {
        if samples.is_empty() {
            return;
        }
        let converted: Vec<f32> = samples
            .iter()
            .copied()
            .map(|s| sanitize_f32(f32::from_sample(s)))
            .collect();
        self.push_f32(&converted, out);
    }

    fn downmix_f32(&mut self, samples: &[f32]) {
        if self.channels == 1 {
            self.mono_buf.reserve(samples.len());
            for &s in samples {
                self.mono_buf.push(sanitize_f32(s));
            }
            return;
        }

        let mut slice = samples;
        if !self.partial_frame.is_empty() {
            let needed = self.channels - self.partial_frame.len();
            let take = needed.min(slice.len());
            self.partial_frame
                .extend(slice[..take].iter().copied().map(sanitize_f32));
            slice = &slice[take..];
            if self.partial_frame.len() == self.channels {
                let sum: f32 = self.partial_frame.iter().copied().sum();
                self.mono_buf.push(sum / self.channels as f32);
                self.partial_frame.clear();
            }
        }

        let inv_channels = 1.0 / self.channels as f32;
        let chunks = slice.chunks_exact(self.channels);
        let remainder = chunks.remainder();
        self.mono_buf.reserve(chunks.len());
        for frame in chunks {
            let mut sum = 0.0f32;
            for &s in frame {
                sum += sanitize_f32(s);
            }
            self.mono_buf.push(sum * inv_channels);
        }

        if !remainder.is_empty() {
            self.partial_frame
                .extend(remainder.iter().copied().map(sanitize_f32));
        }
    }

    fn resample_available(&mut self, out: &mut Vec<i16>) {
        if self.mono_buf.is_empty() {
            return;
        }

        if self.input_rate == self.output_rate {
            out.reserve(self.mono_buf.len());
            for &s in &self.mono_buf {
                out.push(f32_to_i16(s));
            }
            self.mono_buf.clear();
            self.phase = 0.0;
            return;
        }

        let len = self.mono_buf.len();
        let estimated = ((len as f64 / self.ratio).ceil() as usize).max(1);
        out.reserve(estimated);

        while {
            let idx = self.phase.floor() as usize;
            idx + 1 < len
        } {
            let idx = self.phase.floor() as usize;
            let frac = self.phase - idx as f64;
            let s0 = f64::from(self.mono_buf[idx]);
            let s1 = f64::from(self.mono_buf[idx + 1]);
            let interp = s0 + frac * (s1 - s0);
            out.push(f32_to_i16(interp as f32));
            self.phase += self.ratio;
        }

        let drop_count = (self.phase.floor() as usize).min(len);
        if drop_count > 0 {
            self.mono_buf.drain(..drop_count);
            self.phase -= drop_count as f64;
        }
    }

    /// Emits any final interpolated sample remaining in the resampler window and resets state.
    pub fn flush(&mut self, out: &mut Vec<i16>) {
        if self.input_rate != self.output_rate && !self.mono_buf.is_empty() {
            let len = self.mono_buf.len();
            while (self.phase.floor() as usize) < len {
                let idx = self.phase.floor() as usize;
                let frac = self.phase - idx as f64;
                let s0 = f64::from(self.mono_buf[idx]);
                let s1 = f64::from(
                    self.mono_buf
                        .get(idx + 1)
                        .copied()
                        .unwrap_or(self.mono_buf[idx]),
                );
                let interp = s0 + frac * (s1 - s0);
                out.push(f32_to_i16(interp as f32));
                self.phase += self.ratio;
            }
        }
        self.mono_buf.clear();
        self.partial_frame.clear();
        self.phase = 0.0;
    }
}

/// Lock-free, zero-allocation SPSC sample ring buffer for the `cpal` RT input callback.
///
/// Stores `f32` bit patterns in `AtomicU32` slots with acquire/release head/tail indices,
/// requiring zero `unsafe` code, zero heap allocations, and zero syscalls on the audio thread.
struct SampleRingBuffer {
    slots: Box<[AtomicU32]>,
    mask: usize,
    channels: usize,
    write_pos: AtomicUsize,
    read_pos: AtomicUsize,
    dropped_frames: AtomicU64,
}

impl SampleRingBuffer {
    fn new(min_capacity: usize, channels: usize) -> Self {
        let cap = min_capacity.max(256).next_power_of_two();
        let slots: Vec<AtomicU32> = (0..cap).map(|_| AtomicU32::new(0)).collect();
        Self {
            slots: slots.into_boxed_slice(),
            mask: cap - 1,
            channels: channels.max(1),
            write_pos: AtomicUsize::new(0),
            read_pos: AtomicUsize::new(0),
            dropped_frames: AtomicU64::new(0),
        }
    }

    /// Called on the real-time audio thread: zero allocations, zero locks, zero syscalls.
    fn push_rt<T>(&self, input: &[T]) -> usize
    where
        T: Sample,
        f32: FromSample<T>,
    {
        let input_aligned = (input.len() / self.channels) * self.channels;
        if input_aligned == 0 {
            return 0;
        }
        let w = self.write_pos.load(Ordering::Relaxed);
        let r = self.read_pos.load(Ordering::Acquire);
        let used = w.wrapping_sub(r);
        let free = self.slots.len().saturating_sub(used);
        let max_writable = (free / self.channels) * self.channels;
        let to_write = input_aligned.min(max_writable);

        if to_write < input_aligned {
            let dropped = ((input_aligned - to_write) / self.channels) as u64;
            self.dropped_frames.fetch_add(dropped, Ordering::Relaxed);
        }

        for (i, sample) in input[..to_write].iter().copied().enumerate() {
            let f = sanitize_f32(f32::from_sample(sample));
            self.slots[w.wrapping_add(i) & self.mask].store(f.to_bits(), Ordering::Relaxed);
        }
        self.write_pos
            .store(w.wrapping_add(to_write), Ordering::Release);
        to_write
    }

    /// Called on the background writer thread.
    fn drain_into(&self, dst: &mut Vec<f32>) -> usize {
        let r = self.read_pos.load(Ordering::Relaxed);
        let w = self.write_pos.load(Ordering::Acquire);
        let avail = w.wrapping_sub(r);
        let to_read = (avail / self.channels) * self.channels;
        if to_read == 0 {
            return 0;
        }
        dst.reserve(to_read);
        for i in 0..to_read {
            let bits = self.slots[r.wrapping_add(i) & self.mask].load(Ordering::Relaxed);
            dst.push(f32::from_bits(bits));
        }
        self.read_pos
            .store(r.wrapping_add(to_read), Ordering::Release);
        to_read
    }

    fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }
}

struct CaptureShared {
    ring: SampleRingBuffer,
    rms_bits: AtomicU32,
    elapsed_ms: AtomicU64,
    max_duration_reached: AtomicBool,
    stop_flag: AtomicBool,
    abort_flag: AtomicBool,
    stream_error: Mutex<Option<AudioError>>,
}

impl CaptureShared {
    fn new(ring_capacity: usize, channels: usize) -> Self {
        Self {
            ring: SampleRingBuffer::new(ring_capacity, channels),
            rms_bits: AtomicU32::new(0.0f32.to_bits()),
            elapsed_ms: AtomicU64::new(0),
            max_duration_reached: AtomicBool::new(false),
            stop_flag: AtomicBool::new(false),
            abort_flag: AtomicBool::new(false),
            stream_error: Mutex::new(None),
        }
    }

    fn record_error(&self, err: AudioError) {
        if let Ok(mut guard) = self.stream_error.lock()
            && guard.is_none()
        {
            *guard = Some(err);
        }
        self.rms_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.elapsed_ms.store(0, Ordering::Relaxed);
        self.abort_flag.store(true, Ordering::Release);
    }

    fn error(&self) -> Option<AudioError> {
        self.stream_error.lock().ok().and_then(|g| g.clone())
    }
}

struct CompletedPcmFile {
    file: NamedTempFile,
    _dir: TempDir,
    output_sample_rate: u32,
    total_output_samples: u64,
}

fn create_private_pcm_staging() -> Result<(TempDir, NamedTempFile), AudioError> {
    let dir = tempfile::Builder::new()
        .prefix("catmos-voice-")
        .tempdir()
        .map_err(|e| AudioError::Io(format!("failed to create voice temp dir: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).map_err(
            |e| AudioError::Io(format!("failed to set 0700 mode on voice temp dir: {e}")),
        )?;
    }

    let file = tempfile::Builder::new()
        .prefix("recording-")
        .suffix(".pcm")
        .tempfile_in(dir.path())
        .map_err(|e| AudioError::Io(format!("failed to create temp PCM file: {e}")))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o600)).map_err(
            |e| AudioError::Io(format!("failed to set 0600 mode on temp PCM file: {e}")),
        )?;
    }

    Ok((dir, file))
}

fn run_writer_loop(
    shared: Arc<CaptureShared>,
    mut converter: SampleConverter,
    dir: TempDir,
    file: NamedTempFile,
    max_duration_secs: u64,
) -> Result<CompletedPcmFile, AudioError> {
    let output_rate = converter.output_sample_rate();
    let max_output_samples = u64::from(output_rate).saturating_mul(max_duration_secs);
    let rms_window_samples = ((output_rate as usize) * RMS_WINDOW_MS as usize / 1000).max(1);

    let mut writer = BufWriter::with_capacity(PCM_BUF_WRITER_CAPACITY, file);
    let mut raw_f32 = Vec::with_capacity(8192);
    let mut mono_i16 = Vec::with_capacity(4096);
    let mut pcm_bytes = Vec::with_capacity(8192);
    let mut total_written: u64 = 0;
    let mut rms_sum_sq: f64 = 0.0;
    let mut rms_count: usize = 0;

    let write_converted = |samples: &[i16],
                           total_written: &mut u64,
                           rms_sum_sq: &mut f64,
                           rms_count: &mut usize,
                           pcm_bytes: &mut Vec<u8>,
                           writer: &mut BufWriter<NamedTempFile>|
     -> Result<(), AudioError> {
        if samples.is_empty() || *total_written >= max_output_samples {
            return Ok(());
        }
        let remaining = max_output_samples.saturating_sub(*total_written) as usize;
        let slice = &samples[..samples.len().min(remaining)];
        pcm_bytes.clear();
        pcm_bytes.reserve(slice.len() * 2);

        let inv_max = 1.0 / f64::from(i16::MAX);
        for &s in slice {
            pcm_bytes.extend_from_slice(&s.to_le_bytes());
            let norm = f64::from(s) * inv_max;
            *rms_sum_sq += norm * norm;
            *rms_count += 1;
            if *rms_count >= rms_window_samples {
                let rms = ((*rms_sum_sq / *rms_count as f64).sqrt() as f32).clamp(0.0, 1.0);
                shared.rms_bits.store(rms.to_bits(), Ordering::Relaxed);
                *rms_sum_sq = 0.0;
                *rms_count = 0;
            }
        }

        writer
            .write_all(pcm_bytes)
            .map_err(|e| AudioError::Io(format!("failed writing PCM capture data: {e}")))?;

        *total_written = total_written.saturating_add(slice.len() as u64);
        let elapsed = (*total_written * 1000) / u64::from(output_rate);
        shared.elapsed_ms.store(elapsed, Ordering::Relaxed);

        if *total_written >= max_output_samples {
            shared.max_duration_reached.store(true, Ordering::Release);
            shared.rms_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        }
        Ok(())
    };

    loop {
        if shared.abort_flag.load(Ordering::Acquire) {
            // Drop writer (closing & unlinking NamedTempFile) and dir immediately.
            drop(writer);
            drop(dir);
            shared.rms_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
            shared.elapsed_ms.store(0, Ordering::Relaxed);
            return Err(shared.error().unwrap_or(AudioError::Cancelled));
        }

        raw_f32.clear();
        let read_count = shared.ring.drain_into(&mut raw_f32);
        if read_count > 0 {
            if total_written < max_output_samples {
                mono_i16.clear();
                converter.push_f32(&raw_f32, &mut mono_i16);
                if let Err(err) = write_converted(
                    &mono_i16,
                    &mut total_written,
                    &mut rms_sum_sq,
                    &mut rms_count,
                    &mut pcm_bytes,
                    &mut writer,
                ) {
                    shared.record_error(err.clone());
                    drop(writer);
                    drop(dir);
                    return Err(err);
                }
            }
            continue;
        }

        if shared.stop_flag.load(Ordering::Acquire) {
            if total_written < max_output_samples {
                mono_i16.clear();
                converter.flush(&mut mono_i16);
                if let Err(err) = write_converted(
                    &mono_i16,
                    &mut total_written,
                    &mut rms_sum_sq,
                    &mut rms_count,
                    &mut pcm_bytes,
                    &mut writer,
                ) {
                    shared.record_error(err.clone());
                    drop(writer);
                    drop(dir);
                    return Err(err);
                }
            }
            if let Err(err) = writer.flush() {
                let audio_err = AudioError::Io(format!("failed flushing PCM capture file: {err}"));
                shared.record_error(audio_err.clone());
                drop(writer);
                drop(dir);
                return Err(audio_err);
            }
            let file = writer.into_inner().map_err(|e| {
                let audio_err =
                    AudioError::Io(format!("failed finalizing PCM capture file: {}", e.error()));
                shared.record_error(audio_err.clone());
                audio_err
            })?;
            shared.rms_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
            return Ok(CompletedPcmFile {
                file,
                _dir: dir,
                output_sample_rate: output_rate,
                total_output_samples: total_written,
            });
        }

        thread::park_timeout(WRITER_POLL_INTERVAL);
    }
}

async fn run_blocking_prepare<F, R>(f: F) -> Result<R, AudioError>
where
    F: FnOnce() -> Result<R, AudioError> + Send + 'static,
    R: Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle
            .spawn_blocking(f)
            .await
            .map_err(|e| AudioError::EncodeFailed(format!("voice encode task failed: {e}")))?
    } else {
        let (tx, rx) = futures::channel::oneshot::channel();
        thread::Builder::new()
            .name("catmos-voice-encode".to_string())
            .spawn(move || {
                let _ = tx.send(f());
            })
            .map_err(|e| AudioError::Io(format!("failed to spawn voice encode thread: {e}")))?;
        rx.await.map_err(|_| {
            AudioError::EncodeFailed("voice encode thread exited unexpectedly".into())
        })?
    }
}

/// Manages background PCM staging into a `0700` temp directory, 50 ms live RMS
/// calculation, 300 s hard duration cap, and `prepare_voice_message` encoding.
///
/// Usable directly in unit tests without audio hardware; wrapped by [`VoiceRecorder`]
/// when capturing from a live `cpal` input stream.
pub struct PcmWriterSession {
    shared: Arc<CaptureShared>,
    pcm_path: PathBuf,
    dir_path: PathBuf,
    output_sample_rate: u32,
    writer_handle: Option<JoinHandle<Result<CompletedPcmFile, AudioError>>>,
}

impl PcmWriterSession {
    /// Starts a new capture writer session with the default 300 s cap.
    pub fn start(input_rate: u32, channels: u16) -> Result<Self, AudioError> {
        Self::start_with_max_duration(input_rate, channels, VOICE_MAX_DURATION_SECS)
    }

    /// Starts a capture writer session with a custom duration ceiling (in seconds).
    pub fn start_with_max_duration(
        input_rate: u32,
        channels: u16,
        max_duration_secs: u64,
    ) -> Result<Self, AudioError> {
        let converter = SampleConverter::new(input_rate, channels)?;
        let output_sample_rate = converter.output_sample_rate();
        let (dir, file) = create_private_pcm_staging()?;
        let pcm_path = file.path().to_path_buf();
        let dir_path = dir.path().to_path_buf();

        let ring_samples = (input_rate as usize)
            .saturating_mul(usize::from(channels))
            .saturating_mul(DEFAULT_RING_BUFFER_SECONDS)
            .max(MIN_RING_BUFFER_SAMPLES);
        let shared = Arc::new(CaptureShared::new(ring_samples, usize::from(channels)));
        let shared_thread = Arc::clone(&shared);

        let handle = thread::Builder::new()
            .name("catmos-voice-writer".to_string())
            .spawn(move || run_writer_loop(shared_thread, converter, dir, file, max_duration_secs))
            .map_err(|e| AudioError::Io(format!("failed to spawn voice writer thread: {e}")))?;

        Ok(Self {
            shared,
            pcm_path,
            dir_path,
            output_sample_rate,
            writer_handle: Some(handle),
        })
    }

    pub fn temp_pcm_path(&self) -> PathBuf {
        self.pcm_path.clone()
    }

    pub fn temp_dir_path(&self) -> PathBuf {
        self.dir_path.clone()
    }

    pub fn output_sample_rate(&self) -> u32 {
        self.output_sample_rate
    }

    /// Pushes interleaved `f32` audio samples into the lock-free capture ring.
    pub fn push_f32(&self, samples: &[f32]) -> usize {
        self.shared.ring.push_rt(samples)
    }

    /// Signals a fatal mid-recording error (e.g. permission revoked or device disconnected),
    /// halting capture and immediately unlinking the `0700` temp PCM file.
    pub fn inject_error(&self, err: AudioError) {
        self.shared.record_error(err);
        if let Some(handle) = self.writer_handle.as_ref() {
            handle.thread().unpark();
        }
    }

    /// Latest 50 ms RMS amplitude in `0.0..=1.0`.
    pub fn rms_level(&self) -> f32 {
        f32::from_bits(self.shared.rms_bits.load(Ordering::Relaxed))
    }

    /// Recorded duration written so far in milliseconds.
    pub fn elapsed_ms(&self) -> u64 {
        self.shared.elapsed_ms.load(Ordering::Relaxed)
    }

    /// Returns `true` if capture reached the 300 s hard duration cap.
    pub fn max_duration_reached(&self) -> bool {
        self.shared.max_duration_reached.load(Ordering::Acquire)
    }

    /// Returns `true` if capture is still active (neither aborted nor stopped).
    pub fn is_active(&self) -> bool {
        !self.shared.abort_flag.load(Ordering::Acquire)
            && !self.shared.stop_flag.load(Ordering::Acquire)
            && !self.shared.max_duration_reached.load(Ordering::Acquire)
    }

    /// Number of hardware input frames dropped due to ring overrun.
    pub fn dropped_frames(&self) -> u64 {
        self.shared.ring.dropped_frames()
    }

    /// Returns the first stream/I/O error encountered during capture, if any.
    pub fn error(&self) -> Option<AudioError> {
        self.shared.error()
    }

    fn writer_thread(&self) -> Option<thread::Thread> {
        self.writer_handle.as_ref().map(|h| h.thread().clone())
    }

    fn abort_and_join(&mut self) {
        self.shared.abort_flag.store(true, Ordering::Release);
        self.shared
            .rms_bits
            .store(0.0f32.to_bits(), Ordering::Relaxed);
        self.shared.elapsed_ms.store(0, Ordering::Relaxed);
        if let Some(handle) = self.writer_handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }

    /// Cancels capture and guarantees the `0700` temp PCM file is unlinked before returning.
    pub fn cancel(mut self) {
        self.abort_and_join();
    }

    /// Finalizes capture, runs `catbird_mls::voice::prepare_voice_message` off-thread,
    /// unlinks the temp PCM file immediately, and returns raw unencrypted Ogg/Opus bytes.
    pub async fn finish_and_prepare(mut self) -> Result<PreparedVoiceNote, AudioError> {
        if let Some(err) = self.shared.error() {
            self.abort_and_join();
            return Err(err);
        }

        self.shared.stop_flag.store(true, Ordering::Release);
        let completed = match self.writer_handle.take() {
            Some(handle) => {
                handle.thread().unpark();
                handle.join().map_err(|_| {
                    AudioError::Io("voice capture writer thread panicked".to_string())
                })??
            }
            None => return Err(AudioError::Cancelled),
        };

        if completed.total_output_samples == 0 {
            drop(completed);
            return Err(AudioError::EmptyRecording);
        }

        run_blocking_prepare(move || {
            let pcm_path_str = completed.file.path().to_str().ok_or_else(|| {
                AudioError::Io("temp PCM file path is not valid UTF-8".to_string())
            })?;
            let prepared = catbird_mls::voice::prepare_voice_message(
                pcm_path_str,
                completed.output_sample_rate,
            )
            .map_err(|e| AudioError::EncodeFailed(e.to_string()));

            // Unlink temp PCM file and 0700 parent directory immediately after encoding.
            drop(completed);

            let prepared = prepared?;
            if prepared.opus_data.is_empty() {
                return Err(AudioError::EmptyRecording);
            }
            if !prepared.opus_data.starts_with(b"OggS") {
                return Err(AudioError::EncodeFailed(
                    "prepared voice payload is missing OggS header".to_string(),
                ));
            }
            if prepared.opus_data.len() > VOICE_PLAINTEXT_MAX_BYTES {
                return Err(AudioError::PayloadTooLarge {
                    size: prepared.opus_data.len(),
                    max: VOICE_PLAINTEXT_MAX_BYTES,
                });
            }

            // CRITICAL: Surface raw `prepared.opus_data` (NEVER `prepared.encrypted_blob`)
            // so `DesktopEngine::send_voice` / `upload_conversation_attachment` encrypts once.
            Ok(PreparedVoiceNote {
                opus_data: prepared.opus_data,
                duration_ms: prepared.duration_ms,
                waveform: prepared.waveform,
                content_type: VOICE_CONTENT_TYPE.to_string(),
            })
        })
        .await
    }
}

impl Drop for PcmWriterSession {
    fn drop(&mut self) {
        self.abort_and_join();
    }
}

fn format_priority(fmt: SampleFormat) -> Option<u8> {
    match fmt {
        SampleFormat::F32 => Some(4),
        SampleFormat::I16 => Some(3),
        SampleFormat::I32 => Some(2),
        SampleFormat::U16 => Some(1),
        _ => None,
    }
}

fn preferred_mono_48k_config(device: &cpal::Device) -> Option<SupportedStreamConfig> {
    let ranges = device.supported_input_configs().ok()?;
    ranges
        .filter(|r| {
            r.channels() == 1
                && r.contains_rate(VOICE_CAPTURE_TARGET_SAMPLE_RATE)
                && format_priority(r.sample_format()).is_some()
        })
        .max_by_key(|r| format_priority(r.sample_format()).unwrap_or(0))
        .and_then(|r| r.try_with_sample_rate(VOICE_CAPTURE_TARGET_SAMPLE_RATE))
}

fn build_capture_stream(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    shared: Arc<CaptureShared>,
    writer_thread: Option<thread::Thread>,
) -> Result<Stream, AudioError> {
    let config = supported.config();
    let sample_format = supported.sample_format();

    let err_shared = Arc::clone(&shared);
    let err_callback = move |err: cpal::Error| {
        if err.kind() == cpal::ErrorKind::DeviceChanged {
            tracing::info!("voice input device route changed: {err}");
            return;
        }
        if err.kind() == cpal::ErrorKind::Xrun {
            tracing::warn!("voice input buffer overrun/underrun: {err}");
            return;
        }
        tracing::error!("voice capture stream error: {err}");
        err_shared.record_error(AudioError::from_cpal(&err));
        if let Some(ref th) = writer_thread {
            th.unpark();
        }
    };

    let result = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                shared.ring.push_rt(data);
            },
            err_callback,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| {
                shared.ring.push_rt(data);
            },
            err_callback,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| {
                shared.ring.push_rt(data);
            },
            err_callback,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            config,
            move |data: &[i32], _| {
                shared.ring.push_rt(data);
            },
            err_callback,
            None,
        ),
        other => {
            return Err(AudioError::UnsupportedConfig(format!(
                "unsupported microphone sample format `{other}`"
            )));
        }
    };

    result.map_err(|e| AudioError::from_cpal(&e))
}

/// Active desktop voice recorder backed by `cpal 0.18.2` input capture and
/// `catbird_mls::voice::prepare_voice_message`.
pub struct VoiceRecorder {
    stream: Option<Stream>,
    session: Option<PcmWriterSession>,
}

impl VoiceRecorder {
    /// Opens the default OS microphone and begins capturing audio immediately.
    ///
    /// Prefers 48 kHz mono when supported by hardware and automatically falls back
    /// to the device's default input configuration, downmixing and linearly resampling
    /// exotic rates (such as 96 kHz stereo) to 48 kHz mono `i16` LE.
    pub fn start() -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or(AudioError::NoInputDevice)?;

        let mut candidates = Vec::with_capacity(2);
        if let Some(mono_48k) = preferred_mono_48k_config(&device) {
            candidates.push(mono_48k);
        }
        let default_cfg = device
            .default_input_config()
            .map_err(|e| AudioError::from_cpal(&e))?;
        if !candidates.contains(&default_cfg) {
            candidates.push(default_cfg);
        }

        let mut last_err = AudioError::UnsupportedConfig(
            "no compatible microphone input configuration found".to_string(),
        );

        for candidate in candidates {
            let session = PcmWriterSession::start(candidate.sample_rate(), candidate.channels())?;
            let writer_thread = session.writer_thread();
            match build_capture_stream(
                &device,
                &candidate,
                Arc::clone(&session.shared),
                writer_thread,
            ) {
                Ok(stream) => {
                    if let Err(err) = stream.play() {
                        drop(stream);
                        session.cancel();
                        return Err(AudioError::from_cpal(&err));
                    }
                    return Ok(Self {
                        stream: Some(stream),
                        session: Some(session),
                    });
                }
                Err(err) => {
                    let retryable_config = matches!(err, AudioError::UnsupportedConfig(_));
                    session.cancel();
                    if !retryable_config {
                        return Err(err);
                    }
                    last_err = err;
                }
            }
        }

        Err(last_err)
    }

    /// Wraps an already-started [`PcmWriterSession`] without opening a hardware stream
    /// (useful for deterministic testing and integration harnesses).
    pub fn from_session(session: PcmWriterSession) -> Self {
        Self {
            stream: None,
            session: Some(session),
        }
    }

    /// Latest live RMS level in `0.0..=1.0`, updated every 50 ms.
    pub fn rms_level(&self) -> f32 {
        self.session
            .as_ref()
            .map(PcmWriterSession::rms_level)
            .unwrap_or(0.0)
    }

    /// Recorded duration in milliseconds.
    pub fn elapsed_ms(&self) -> u64 {
        self.session
            .as_ref()
            .map(PcmWriterSession::elapsed_ms)
            .unwrap_or(0)
    }

    /// Returns `true` if the 300 s hard duration limit has been reached.
    pub fn max_duration_reached(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(PcmWriterSession::max_duration_reached)
    }

    /// Returns `true` if capture is actively recording without fatal error.
    pub fn is_active(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(PcmWriterSession::is_active)
    }

    /// Returns any mid-recording error (permission revoked, disconnect, I/O).
    pub fn error(&self) -> Option<AudioError> {
        self.session.as_ref().and_then(PcmWriterSession::error)
    }

    /// Stops capture immediately and unlinks the `0700` temp PCM file.
    pub fn cancel(mut self) {
        // Drop hardware stream first so RT callbacks cannot fire while aborting.
        drop(self.stream.take());
        if let Some(session) = self.session.take() {
            session.cancel();
        }
    }

    /// Stops capture, encodes the PCM recording via `catbird_mls::voice::prepare_voice_message`
    /// on a blocking worker, unlinks the `0700` temp PCM file, and returns raw unencrypted
    /// Ogg/Opus audio with `"audio/ogg; codecs=opus"`.
    pub async fn stop_and_prepare(mut self) -> Result<PreparedVoiceNote, AudioError> {
        // Close hardware input stream before draining/finalizing the PCM writer.
        drop(self.stream.take());
        match self.session.take() {
            Some(session) => session.finish_and_prepare().await,
            None => Err(AudioError::Cancelled),
        }
    }
}

impl Drop for VoiceRecorder {
    fn drop(&mut self) {
        drop(self.stream.take());
        if let Some(session) = self.session.take() {
            session.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catmos_desktop_core::decode_voice_audio;

    fn generate_stereo_sine_96k(duration_secs: f32) -> Vec<f32> {
        let frames = (96_000.0 * duration_secs) as usize;
        let mut interleaved = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / 96_000.0;
            let wave = (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            // Left = 0.6 * sin, Right = 0.2 * sin => mono downmix = 0.4 * sin.
            interleaved.push(wave * 0.6);
            interleaved.push(wave * 0.2);
        }
        interleaved
    }

    fn rms_f32(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|&s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn capture_downmixes_and_resamples_96khz_stereo_to_48khz_mono() {
        // Review Focus #4: 96 kHz stereo hardware -> 48 kHz mono i16 LE -> prepare_voice_message.
        let mut converter = SampleConverter::new(96_000, 2).expect("96kHz stereo converter");
        assert_eq!(converter.output_sample_rate(), 48_000);

        let interleaved = generate_stereo_sine_96k(1.0);
        let mut mono_i16 = Vec::new();
        // Feed irregular odd-frame chunks to verify zero chunk-boundary drift.
        let chunk_sizes = [777 * 2, 1024 * 2, 513 * 2, 255 * 2];
        let mut offset = 0;
        let mut ci = 0;
        while offset < interleaved.len() {
            let len = chunk_sizes[ci % chunk_sizes.len()].min(interleaved.len() - offset);
            converter.push_f32(&interleaved[offset..offset + len], &mut mono_i16);
            offset += len;
            ci += 1;
        }
        converter.flush(&mut mono_i16);

        assert_eq!(
            mono_i16.len(),
            48_000,
            "96kHz -> 48kHz must halve frame count"
        );

        // Verify mono downmix amplitude matches 0.4 * sin(2*pi*440*t) within tight tolerance.
        let mut max_err = 0.0f32;
        for (i, &sample) in mono_i16.iter().enumerate() {
            let t = i as f32 / 48_000.0;
            let expected = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4;
            let actual = f32::from(sample) / f32::from(i16::MAX);
            max_err = max_err.max((actual - expected).abs());
        }
        assert!(
            max_err < 0.01,
            "96kHz->48kHz mono sine max error {max_err} exceeded tolerance"
        );

        // Full VoiceRecorder + PcmWriterSession -> prepare_voice_message round-trip.
        let session = PcmWriterSession::start(96_000, 2).expect("start session");
        let pcm_path = session.temp_pcm_path();
        let dir_path = session.temp_dir_path();
        assert!(
            pcm_path.exists(),
            "temp PCM file should exist while recording"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir_path)
                .expect("dir metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700, "temp voice dir must have 0700 permissions");
        }

        // Feed in 1024-frame chunks through the lock-free ring buffer.
        for chunk in interleaved.chunks(2048) {
            let written = session.push_f32(chunk);
            assert_eq!(written, chunk.len());
            // Give writer thread a moment if ring fills on large inputs.
            thread::sleep(Duration::from_millis(1));
        }

        let recorder = VoiceRecorder::from_session(session);
        let prepared = futures::executor::block_on(recorder.stop_and_prepare())
            .expect("prepare_voice_message must succeed on 96kHz->48kHz capture");

        assert_eq!(prepared.content_type, VOICE_CONTENT_TYPE);
        assert!(
            prepared.opus_data.starts_with(b"OggS"),
            "VoiceRecorder must surface raw Ogg/Opus, never encrypted_blob"
        );
        assert!(prepared.opus_data.len() <= VOICE_PLAINTEXT_MAX_BYTES);
        assert_eq!(prepared.waveform.len(), 64);
        assert!(prepared.waveform.iter().all(|&v| (0.0..=1.0).contains(&v)));
        assert!(prepared.waveform.iter().any(|&v| v > 0.1));
        assert!(
            (900..=1100).contains(&prepared.duration_ms),
            "expected ~1000ms duration, got {}ms",
            prepared.duration_ms
        );
        assert!(
            !pcm_path.exists(),
            "temp PCM file must be unlinked after stop_and_prepare"
        );
        assert!(
            !dir_path.exists(),
            "0700 temp dir must be removed after stop_and_prepare"
        );

        // Verify raw opus_data decodes cleanly back through catmos-desktop-core.
        let decoded = decode_voice_audio(&prepared.opus_data, Some(&prepared.content_type))
            .expect("decode prepared voice note");
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels, 1);
        assert!(rms_f32(&decoded.samples) > 0.05);
    }

    #[test]
    fn capture_supports_all_sample_formats_and_whitelisted_rates() {
        for &rate in VOICE_ALLOWED_PREPARE_RATES {
            assert!(is_supported_prepare_rate(rate));
            assert_eq!(target_pcm_sample_rate(rate), rate);
        }
        for exotic in [11_025, 22_050, 32_000, 88_200, 96_000, 192_000] {
            assert!(!is_supported_prepare_rate(exotic));
            assert_eq!(target_pcm_sample_rate(exotic), 48_000);
        }

        assert!(matches!(
            SampleConverter::new(0, 1),
            Err(AudioError::UnsupportedConfig(_))
        ));
        assert!(matches!(
            SampleConverter::new(48_000, 0),
            Err(AudioError::UnsupportedConfig(_))
        ));

        // Check F32, I16, U16, I32 conversions at 0.5 amplitude.
        let mut c_f32 = SampleConverter::new(48_000, 1).unwrap();
        let mut out_f32 = Vec::new();
        c_f32.push_f32(&[0.5, -0.5, 0.0, f32::NAN], &mut out_f32);
        assert!((out_f32[0] - 16_384).abs() <= 2);
        assert!((out_f32[1] + 16_384).abs() <= 2);
        assert_eq!(out_f32[2], 0);
        assert_eq!(out_f32[3], 0);

        let mut c_i16 = SampleConverter::new(48_000, 1).unwrap();
        let mut out_i16 = Vec::new();
        c_i16.push_i16(&[16_384, -16_384, 0], &mut out_i16);
        assert!((out_i16[0] - 16_384).abs() <= 2);
        assert!((out_i16[1] + 16_384).abs() <= 2);
        assert_eq!(out_i16[2], 0);

        let mut c_u16 = SampleConverter::new(48_000, 1).unwrap();
        let mut out_u16 = Vec::new();
        // u16 equilibrium is 32_768; +0.5 is 49_152; -0.5 is 16_384.
        c_u16.push_u16(&[49_152, 16_384, 32_768], &mut out_u16);
        assert!((out_u16[0] - 16_384).abs() <= 2);
        assert!((out_u16[1] + 16_384).abs() <= 2);
        assert_eq!(out_u16[2], 0);

        let mut c_i32 = SampleConverter::new(48_000, 1).unwrap();
        let mut out_i32 = Vec::new();
        c_i32.push_i32(&[i32::MAX / 2, -(i32::MAX / 2), 0], &mut out_i32);
        assert!((out_i32[0] - 16_384).abs() <= 2);
        assert!((out_i32[1] + 16_384).abs() <= 2);
        assert_eq!(out_i32[2], 0);
    }

    #[test]
    fn capture_cancel_or_error_unlinks_temp_pcm_file() {
        // Review Focus #4 Sub-case A: explicit mid-recording cancel unlinks 0700 temp file.
        let session = PcmWriterSession::start(48_000, 1).expect("start session");
        let pcm_path = session.temp_pcm_path();
        let dir_path = session.temp_dir_path();
        assert!(pcm_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }

        // Push 100 ms of audible signal so RMS & elapsed become non-zero.
        let tone: Vec<f32> = (0..4_800)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        session.push_f32(&tone);
        for _ in 0..50 {
            if session.elapsed_ms() >= 100 && session.rms_level() > 0.1 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(session.elapsed_ms() >= 100);
        assert!(session.rms_level() > 0.1);

        let recorder = VoiceRecorder::from_session(session);
        recorder.cancel();
        assert!(!pcm_path.exists(), "cancel must unlink temp PCM file");
        assert!(!dir_path.exists(), "cancel must remove 0700 temp dir");

        // Review Focus #4 Sub-case B: mid-recording permission denial immediately unlinks temp file.
        let session_perm = PcmWriterSession::start(48_000, 1).expect("start perm session");
        let perm_pcm_path = session_perm.temp_pcm_path();
        let perm_dir_path = session_perm.temp_dir_path();
        session_perm.push_f32(&tone);
        session_perm.inject_error(AudioError::PermissionDenied(
            "microphone permission revoked".to_string(),
        ));

        for _ in 0..100 {
            if !perm_pcm_path.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !perm_pcm_path.exists(),
            "permission error must unlink temp PCM file immediately"
        );
        assert!(!perm_dir_path.exists());
        assert_eq!(session_perm.rms_level(), 0.0);
        assert_eq!(session_perm.elapsed_ms(), 0);
        assert!(matches!(
            session_perm.error(),
            Some(AudioError::PermissionDenied(_))
        ));

        let recorder_perm = VoiceRecorder::from_session(session_perm);
        let res = futures::executor::block_on(recorder_perm.stop_and_prepare());
        assert!(matches!(res, Err(AudioError::PermissionDenied(_))));

        // Review Focus #4 Sub-case C: Drop without cancel/stop unlinks temp PCM file.
        let session_drop = PcmWriterSession::start(48_000, 1).expect("start drop session");
        let drop_pcm_path = session_drop.temp_pcm_path();
        let drop_dir_path = session_drop.temp_dir_path();
        assert!(drop_pcm_path.exists());
        drop(VoiceRecorder::from_session(session_drop));
        assert!(!drop_pcm_path.exists(), "Drop must unlink temp PCM file");
        assert!(!drop_dir_path.exists(), "Drop must remove 0700 temp dir");
    }

    #[test]
    fn capture_enforces_duration_cap_50ms_rms_and_empty_rejection() {
        assert_eq!(VOICE_MAX_DURATION_SECS, 300);

        // Live 50 ms RMS metering + hard duration cap (using 1 s cap for fast deterministic test).
        let session = PcmWriterSession::start_with_max_duration(48_000, 1, 1).expect("session");
        let pcm_path = session.temp_pcm_path();

        // Push 50 ms of 0.5-amplitude 440 Hz sine => expected RMS ≈ 0.5 / sqrt(2) ≈ 0.3535.
        let sine_50ms: Vec<f32> = (0..2_400)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        session.push_f32(&sine_50ms);
        for _ in 0..50 {
            if session.rms_level() > 0.25 {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let rms = session.rms_level();
        assert!(
            (rms - 0.3535).abs() < 0.03,
            "expected ~0.3535 RMS over 50 ms window, got {rms}"
        );

        // Push 1.25 s of silence to cross the 1 s cap.
        let silence = vec![0.0f32; 60_000];
        session.push_f32(&silence);
        for _ in 0..100 {
            if session.max_duration_reached() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(session.max_duration_reached());
        assert_eq!(session.elapsed_ms(), 1_000);
        assert_eq!(session.rms_level(), 0.0);

        let prepared = futures::executor::block_on(session.finish_and_prepare()).expect("prepare");
        assert!(
            (950..=1050).contains(&prepared.duration_ms),
            "cap must bound recording to ~1000ms, got {}ms",
            prepared.duration_ms
        );
        assert!(!pcm_path.exists());

        // Empty recording fails cleanly and unlinks temp file.
        let empty = PcmWriterSession::start(48_000, 1).expect("empty session");
        let empty_path = empty.temp_pcm_path();
        let res = futures::executor::block_on(empty.finish_and_prepare());
        assert!(matches!(res, Err(AudioError::EmptyRecording)));
        assert!(!empty_path.exists());
    }

    #[test]
    fn cpal_error_mapping_surfaces_permission_busy_and_disconnect() {
        let perm = AudioError::from_cpal(&cpal::Error::new(cpal::ErrorKind::PermissionDenied));
        assert!(perm.is_permission_denied());
        assert!(perm.is_device_error());

        let busy = AudioError::from_cpal(&cpal::Error::new(cpal::ErrorKind::DeviceBusy));
        assert!(matches!(busy, AudioError::DeviceBusy(_)));

        let disc = AudioError::from_cpal(&cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable));
        assert!(matches!(disc, AudioError::DeviceDisconnected(_)));

        let inv = AudioError::from_cpal(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated));
        assert!(matches!(inv, AudioError::DeviceDisconnected(_)));

        let cfg = AudioError::from_cpal(&cpal::Error::new(cpal::ErrorKind::UnsupportedConfig));
        assert!(matches!(cfg, AudioError::UnsupportedConfig(_)));
    }
}
