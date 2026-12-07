//! 3-tier swappable voice transcription (`MoonshineTranscriber`, `WhisperLargeTranscriber`, `ApiTranscriber`),
//! shared `cpal` `AudioRecorder`, audio DSP helpers, and `VoiceService` hot-swapping.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};

use crate::config::{MoonshineArchKind, VoiceEngineKind, VoiceSettings};
use crate::core::redactor::SecretRedactor;
use crate::core::secrets::{MemorySecretStore, SecretStore};

#[cfg(feature = "local-voice")]
use anyhow::Context;
#[cfg(feature = "local-voice")]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
#[cfg(feature = "local-voice")]
use cpal::SampleFormat;
#[cfg(feature = "local-voice")]
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(feature = "local-voice")]
use std::sync::{mpsc, Mutex};
#[cfg(feature = "local-voice")]
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub const WHISPER_SAMPLE_RATE_HZ: u32 = 16_000;

/// Downmixes interleaved multi-channel PCM `f32` samples to mono by averaging each frame.
pub fn downmix_to_mono(interleaved: &[f32], channels: u16) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }

    let stride = channels as usize;
    let mut mono = Vec::with_capacity(interleaved.len().div_ceil(stride));
    for frame in interleaved.chunks(stride) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push(sum / frame.len() as f32);
    }
    mono
}

/// Resamples mono `f32` PCM from `source_rate_hz` to Whisper/Moonshine's 16 kHz rate using linear interpolation.
pub fn resample_to_16khz(mono: &[f32], source_rate_hz: u32) -> Vec<f32> {
    if mono.is_empty() || source_rate_hz == WHISPER_SAMPLE_RATE_HZ {
        return mono.to_vec();
    }
    if source_rate_hz == 0 {
        return Vec::new();
    }

    let out_len = ((mono.len() as f64 * WHISPER_SAMPLE_RATE_HZ as f64) / source_rate_hz as f64)
        .round()
        .max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let step = source_rate_hz as f64 / WHISPER_SAMPLE_RATE_HZ as f64;
    let last_idx = mono.len() - 1;

    for i in 0..out_len {
        let src_pos = (i as f64) * step;
        let idx = src_pos.floor() as usize;
        if idx >= last_idx {
            out.push(mono[last_idx]);
        } else {
            let frac = (src_pos - idx as f64) as f32;
            let sample = mono[idx] + (mono[idx + 1] - mono[idx]) * frac;
            out.push(sample);
        }
    }

    out
}

/// Encodes mono 16 kHz `f32` PCM samples (`[-1.0, 1.0]`) into a 44-byte RIFF/WAVE PCM16 buffer.
pub fn encode_pcm_16khz_wav(pcm_16khz: &[f32]) -> Vec<u8> {
    const CHANNELS: u16 = 1;
    const BITS_PER_SAMPLE: u16 = 16;
    const BLOCK_ALIGN: u16 = CHANNELS * (BITS_PER_SAMPLE / 8);
    const BYTE_RATE: u32 = WHISPER_SAMPLE_RATE_HZ * BLOCK_ALIGN as u32;

    let data_size = (pcm_16khz.len() * std::mem::size_of::<i16>()) as u32;
    let riff_size = 36u32.saturating_add(data_size);

    let mut wav = Vec::with_capacity(44 + data_size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk length
    wav.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&WHISPER_SAMPLE_RATE_HZ.to_le_bytes());
    wav.extend_from_slice(&BYTE_RATE.to_le_bytes());
    wav.extend_from_slice(&BLOCK_ALIGN.to_le_bytes());
    wav.extend_from_slice(&BITS_PER_SAMPLE.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());

    for &sample in pcm_16khz {
        let clamped = sample.clamp(-1.0, 1.0);
        let pcm_i16 = (clamped * 32767.0).round() as i16;
        wav.extend_from_slice(&pcm_i16.to_le_bytes());
    }

    wav
}

/// Interchangeable speech-to-text transcription backend.
#[async_trait]
pub trait VoiceTranscriber: Send + Sync {
    fn backend_id(&self) -> &'static str;
    async fn transcribe(&self, pcm_audio: &[f32]) -> Result<String>;
}

#[cfg(feature = "local-voice")]
enum RecorderCommand {
    Start(mpsc::Sender<Result<()>>),
    Snapshot(mpsc::Sender<Result<(Vec<f32>, f32)>>),
    Stop(mpsc::Sender<Result<Vec<f32>>>),
}

#[cfg(feature = "local-voice")]
struct ActiveRecording {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    channels: u16,
    sample_rate_hz: u32,
}

/// Shared microphone capture service running `cpal::Stream` on a dedicated non-async thread.
#[cfg(feature = "local-voice")]
pub struct AudioRecorder {
    recording: AtomicBool,
    level_bits: Arc<AtomicU32>,
    cmd_tx: Mutex<mpsc::Sender<RecorderCommand>>,
}

#[cfg(feature = "local-voice")]
impl Default for AudioRecorder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "local-voice")]
impl AudioRecorder {
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<RecorderCommand>();
        let level_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let thread_level = Arc::clone(&level_bits);
        std::thread::Builder::new()
            .name("ai-harness-voice-recorder".to_string())
            .spawn(move || recorder_thread_loop(cmd_rx, thread_level))
            .expect("failed to spawn voice recorder thread");

        Self {
            recording: AtomicBool::new(false),
            level_bits,
            cmd_tx: Mutex::new(cmd_tx),
        }
    }

    pub fn start_recording(&self) -> Result<()> {
        if self.recording.load(Ordering::SeqCst) {
            bail!("Voice recording is already in progress");
        }

        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let tx = self
                .cmd_tx
                .lock()
                .map_err(|e| anyhow!("Voice recorder channel lock poisoned: {e}"))?;
            tx.send(RecorderCommand::Start(reply_tx))
                .map_err(|_| anyhow!("Voice recorder background thread has stopped"))?;
        }

        let result = reply_rx
            .recv()
            .map_err(|_| anyhow!("Voice recorder thread dropped start reply"))?;

        if result.is_ok() {
            self.level_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
            self.recording.store(true, Ordering::SeqCst);
        }

        result
    }

    /// Returns a non-destructive 16 kHz mono snapshot of the audio captured so far
    /// along with the latest normalized audio level (`0.0..=1.0`).
    pub fn snapshot_recording(&self) -> Result<(Vec<f32>, f32)> {
        if !self.recording.load(Ordering::SeqCst) {
            return Ok((Vec::new(), 0.0));
        }

        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let tx = self
                .cmd_tx
                .lock()
                .map_err(|e| anyhow!("Voice recorder channel lock poisoned: {e}"))?;
            tx.send(RecorderCommand::Snapshot(reply_tx))
                .map_err(|_| anyhow!("Voice recorder background thread has stopped"))?;
        }

        reply_rx
            .recv()
            .map_err(|_| anyhow!("Voice recorder thread dropped snapshot reply"))?
    }

    pub fn recent_audio_level(&self) -> f32 {
        if !self.recording.load(Ordering::Relaxed) {
            return 0.0;
        }
        f32::from_bits(self.level_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    pub fn stop_recording(&self) -> Result<Vec<f32>> {
        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let tx = self
                .cmd_tx
                .lock()
                .map_err(|e| anyhow!("Voice recorder channel lock poisoned: {e}"))?;
            tx.send(RecorderCommand::Stop(reply_tx))
                .map_err(|_| anyhow!("Voice recorder background thread has stopped"))?;
        }

        let pcm_result = reply_rx
            .recv()
            .map_err(|_| anyhow!("Voice recorder thread dropped stop reply"))?;

        self.recording.store(false, Ordering::SeqCst);
        self.level_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        pcm_result
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Ordering::SeqCst)
    }
}

#[cfg(not(feature = "local-voice"))]
#[derive(Debug, Default)]
pub struct AudioRecorder;

#[cfg(not(feature = "local-voice"))]
impl AudioRecorder {
    pub fn new() -> Self {
        Self
    }

    pub fn start_recording(&self) -> Result<()> {
        bail!("Local audio capture is disabled (build with --features local-voice)")
    }

    pub fn snapshot_recording(&self) -> Result<(Vec<f32>, f32)> {
        Ok((Vec::new(), 0.0))
    }

    pub fn recent_audio_level(&self) -> f32 {
        0.0
    }

    pub fn stop_recording(&self) -> Result<Vec<f32>> {
        bail!("Local audio capture is disabled (build with --features local-voice)")
    }

    pub fn is_recording(&self) -> bool {
        false
    }
}

#[cfg(feature = "local-voice")]
fn recorder_thread_loop(cmd_rx: mpsc::Receiver<RecorderCommand>, level_bits: Arc<AtomicU32>) {
    let mut active: Option<ActiveRecording> = None;

    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            RecorderCommand::Start(reply_tx) => {
                if active.is_some() {
                    let _ = reply_tx.send(Err(anyhow!("Voice recording is already in progress")));
                    continue;
                }
                match start_cpal_capture(Arc::clone(&level_bits)) {
                    Ok(rec) => {
                        active = Some(rec);
                        let _ = reply_tx.send(Ok(()));
                    }
                    Err(err) => {
                        let _ = reply_tx.send(Err(err));
                    }
                }
            }
            RecorderCommand::Snapshot(reply_tx) => {
                let Some(rec) = active.as_ref() else {
                    let _ = reply_tx.send(Ok((Vec::new(), 0.0)));
                    continue;
                };
                let captured = match rec.samples.lock() {
                    Ok(guard) => guard.clone(),
                    Err(e) => {
                        let _ = reply_tx.send(Err(anyhow!("Audio capture buffer poisoned: {e}")));
                        continue;
                    }
                };
                let mono = downmix_to_mono(&captured, rec.channels);
                let pcm_16khz = resample_to_16khz(&mono, rec.sample_rate_hz);
                let level = f32::from_bits(level_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0);
                let _ = reply_tx.send(Ok((pcm_16khz, level)));
            }
            RecorderCommand::Stop(reply_tx) => {
                let Some(rec) = active.take() else {
                    let _ = reply_tx.send(Err(anyhow!("Voice recording is not active")));
                    continue;
                };

                // Drop the stream first so the audio backend stops invoking callbacks cleanly.
                drop(rec.stream);

                let captured = match rec.samples.lock() {
                    Ok(mut guard) => std::mem::take(&mut *guard),
                    Err(e) => {
                        let _ = reply_tx.send(Err(anyhow!("Audio capture buffer poisoned: {e}")));
                        continue;
                    }
                };

                let mono = downmix_to_mono(&captured, rec.channels);
                let pcm_16khz = resample_to_16khz(&mono, rec.sample_rate_hz);
                let _ = reply_tx.send(Ok(pcm_16khz));
            }
        }
    }
}

#[cfg(feature = "local-voice")]
fn build_typed_input_stream<T, F>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
    level_bits: Arc<AtomicU32>,
    convert: F,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample,
    F: Fn(T) -> f32 + Send + 'static,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let mut sum_sq = 0.0f64;
                if let Ok(mut buf) = samples.lock() {
                    buf.reserve(data.len());
                    for &raw in data {
                        let v = convert(raw);
                        sum_sq += (v as f64) * (v as f64);
                        buf.push(v);
                    }
                }
                if !data.is_empty() {
                    let rms = (sum_sq / data.len() as f64).sqrt() as f32;
                    // Scale typical speech RMS (~0.02..0.25) into a responsive 0..1 UI meter.
                    let normalized = (rms * 5.0).clamp(0.0, 1.0);
                    level_bits.store(normalized.to_bits(), Ordering::Relaxed);
                }
            },
            |err| eprintln!("AI Harness audio capture error: {err}"),
            None,
        )
        .context("Failed to build audio input stream")
}

#[cfg(feature = "local-voice")]
fn select_input_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig> {
    if let Ok(cfg) = device.default_input_config() {
        return Ok(cfg);
    }

    let mut configs: Vec<cpal::SupportedStreamConfigRange> = device
        .supported_input_configs()
        .context("Failed to query supported audio input configurations")?
        .collect();

    if configs.is_empty() {
        bail!("Audio input device reports no supported capture configurations");
    }

    // Prefer F32, then I16, then I32, with mono/stereo channels.
    configs.sort_by_key(|c| {
        let fmt_rank = match c.sample_format() {
            SampleFormat::F32 => 0,
            SampleFormat::I16 => 1,
            SampleFormat::I32 => 2,
            SampleFormat::U16 => 3,
            _ => 4,
        };
        let ch_rank = if c.channels() == 1 {
            0
        } else if c.channels() == 2 {
            1
        } else {
            2
        };
        (fmt_rank, ch_rank)
    });

    let best = configs.remove(0);
    let preferred_rate = WHISPER_SAMPLE_RATE_HZ
        .clamp(best.min_sample_rate().0, best.max_sample_rate().0);
    Ok(best.with_sample_rate(cpal::SampleRate(preferred_rate)))
}

#[cfg(feature = "local-voice")]
fn open_cpal_device(
    device: &cpal::Device,
    level_bits: Arc<AtomicU32>,
) -> Result<ActiveRecording> {
    let supported_config = select_input_config(device)?;

    let sample_format = supported_config.sample_format();
    let channels = supported_config.channels();
    let sample_rate_hz = supported_config.sample_rate().0;
    let stream_config: cpal::StreamConfig = supported_config.into();
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));

    let stream = match sample_format {
        SampleFormat::F32 => build_typed_input_stream::<f32, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| s,
        )?,
        SampleFormat::F64 => build_typed_input_stream::<f64, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| (s as f32).clamp(-1.0, 1.0),
        )?,
        SampleFormat::I8 => build_typed_input_stream::<i8, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| (s as f32 / 128.0).clamp(-1.0, 1.0),
        )?,
        SampleFormat::I16 => build_typed_input_stream::<i16, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| (s as f32 / 32768.0).clamp(-1.0, 1.0),
        )?,
        SampleFormat::I32 => build_typed_input_stream::<i32, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| (s as f64 / 2_147_483_648.0) as f32,
        )?,
        SampleFormat::I64 => build_typed_input_stream::<i64, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| (s as f64 / (i64::MAX as f64)) as f32,
        )?,
        SampleFormat::U8 => build_typed_input_stream::<u8, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| ((s as f32 - 128.0) / 128.0).clamp(-1.0, 1.0),
        )?,
        SampleFormat::U16 => build_typed_input_stream::<u16, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| ((s as f32 - 32768.0) / 32768.0).clamp(-1.0, 1.0),
        )?,
        SampleFormat::U32 => build_typed_input_stream::<u32, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| ((s as f64 - 2_147_483_648.0) / 2_147_483_648.0) as f32,
        )?,
        SampleFormat::U64 => build_typed_input_stream::<u64, _>(
            device,
            &stream_config,
            Arc::clone(&samples),
            level_bits,
            |s| (((s as f64) / (u64::MAX as f64)) * 2.0 - 1.0) as f32,
        )?,
        other => bail!("Unsupported audio sample format: {other:?}"),
    };

    stream
        .play()
        .context("Failed to start audio input stream")?;

    Ok(ActiveRecording {
        stream,
        samples,
        channels,
        sample_rate_hz,
    })
}

#[cfg(feature = "local-voice")]
fn start_cpal_capture(level_bits: Arc<AtomicU32>) -> Result<ActiveRecording> {
    let host = cpal::default_host();
    let mut candidates: Vec<(String, cpal::Device)> = Vec::new();

    #[cfg(target_os = "linux")]
    {
        // On PipeWire/PulseAudio Linux hosts (e.g. Fedora), preferring the `pipewire` or `default`
        // ALSA virtual device respects the desktop's active microphone and avoids exclusive hw locks.
        if let Ok(devs) = host.input_devices() {
            let mut pipewire_devs = Vec::new();
            let mut default_devs = Vec::new();
            let mut other_devs = Vec::new();
            for dev in devs {
                let name = dev.name().unwrap_or_else(|_| "unknown".to_string());
                let lower = name.to_lowercase();
                if lower == "null" || lower.contains("discard") {
                    continue;
                }
                if lower == "pipewire" || lower == "pulse" {
                    pipewire_devs.push((name, dev));
                } else if lower == "default" || lower.starts_with("sysdefault") {
                    default_devs.push((name, dev));
                } else {
                    other_devs.push((name, dev));
                }
            }
            candidates.extend(pipewire_devs);
            candidates.extend(default_devs);
            if let Some(def) = host.default_input_device() {
                let name = def.name().unwrap_or_else(|_| "default".to_string());
                if !candidates.iter().any(|(n, _)| n == &name) {
                    candidates.push((name, def));
                }
            }
            candidates.extend(other_devs);
        }
    }

    if candidates.is_empty() {
        if let Some(def) = host.default_input_device() {
            let name = def.name().unwrap_or_else(|_| "default".to_string());
            candidates.push((name, def));
        }
        if let Ok(devs) = host.input_devices() {
            for dev in devs {
                let name = dev.name().unwrap_or_else(|_| "unknown".to_string());
                if !candidates.iter().any(|(n, _)| n == &name) {
                    candidates.push((name, dev));
                }
            }
        }
    }

    if candidates.is_empty() {
        bail!("No audio input device (microphone) was found on this system");
    }

    let mut errors = Vec::new();
    for (name, device) in candidates {
        match open_cpal_device(&device, Arc::clone(&level_bits)) {
            Ok(recording) => return Ok(recording),
            Err(err) => errors.push(format!("{name}: {err:#}")),
        }
    }

    bail!(
        "Failed to open any microphone input device ({})",
        errors.into_iter().take(3).collect::<Vec<_>>().join("; ")
    )
}

/// Tier 1 (Default): Local ultra-fast Moonshine ONNX speech-to-text backend.
pub struct MoonshineTranscriber {
    model_dir: PathBuf,
    arch: MoonshineArchKind,
    #[cfg(feature = "moonshine-voice")]
    transcriber_cache: Arc<std::sync::Mutex<Option<moonshine_rs::Transcriber>>>,
}

impl MoonshineTranscriber {
    pub fn new(model_dir: PathBuf, arch: MoonshineArchKind) -> Self {
        Self {
            model_dir,
            arch,
            #[cfg(feature = "moonshine-voice")]
            transcriber_cache: Arc::new(std::sync::Mutex::new(None)),
        }
    }
}

#[async_trait]
impl VoiceTranscriber for MoonshineTranscriber {
    fn backend_id(&self) -> &'static str {
        "moonshine"
    }

    async fn transcribe(&self, pcm_audio: &[f32]) -> Result<String> {
        if !self.model_dir.is_dir() {
            bail!(
                "Moonshine model directory not found at '{}'. Download the ONNX model files (encoder_model.ort, decoder_model_merged.ort, tokenizer.bin) into that directory.",
                self.model_dir.display()
            );
        }

        if pcm_audio.is_empty() {
            return Ok(String::new());
        }

        #[cfg(feature = "moonshine-voice")]
        {
            let model_dir = self.model_dir.clone();
            let arch = match self.arch {
                MoonshineArchKind::Tiny => moonshine_rs::ModelArch::Tiny,
                MoonshineArchKind::Base => moonshine_rs::ModelArch::Base,
            };
            let cache = Arc::clone(&self.transcriber_cache);
            let pcm = pcm_audio.to_vec();

            tokio::task::spawn_blocking(move || -> Result<String> {
                let mut guard = cache
                    .lock()
                    .map_err(|e| anyhow!("Moonshine transcriber cache lock poisoned: {e}"))?;
                if guard.is_none() {
                    let loaded = moonshine_rs::Transcriber::from_files(&model_dir, arch, None)
                        .map_err(|e| {
                            anyhow!(
                                "Failed to load Moonshine model from '{}': {e}",
                                model_dir.display()
                            )
                        })?;
                    *guard = Some(loaded);
                }
                let transcriber = guard
                    .as_ref()
                    .ok_or_else(|| anyhow!("Moonshine transcriber unavailable after load"))?;
                let transcript = transcriber
                    .transcribe(&pcm, WHISPER_SAMPLE_RATE_HZ)
                    .map_err(|e| anyhow!("Moonshine transcription failed: {e}"))?;
                Ok(transcript.text().trim().to_string())
            })
            .await
            .map_err(|e| anyhow!("Moonshine transcription task failed: {e}"))?
        }

        #[cfg(not(feature = "moonshine-voice"))]
        {
            let _ = self.arch;
            bail!("Moonshine transcription is disabled (build with --features moonshine-voice)")
        }
    }
}

/// Tier 2 (Local Accuracy): Local Whisper Large GGML CPU speech-to-text backend.
pub struct WhisperLargeTranscriber {
    model_path: PathBuf,
    language: Option<String>,
    #[cfg(feature = "local-voice")]
    ctx_cache: Arc<Mutex<Option<WhisperContext>>>,
}

impl WhisperLargeTranscriber {
    pub fn new(model_path: PathBuf, language: Option<String>) -> Self {
        Self {
            model_path,
            language,
            #[cfg(feature = "local-voice")]
            ctx_cache: Arc::new(Mutex::new(None)),
        }
    }
}

#[async_trait]
impl VoiceTranscriber for WhisperLargeTranscriber {
    fn backend_id(&self) -> &'static str {
        "whisper_large"
    }

    async fn transcribe(&self, pcm_audio: &[f32]) -> Result<String> {
        if !self.model_path.is_file() {
            bail!(
                "Whisper GGML model not found at '{}'. Download a model (e.g. ggml-large-v3-turbo.bin or ggml-base.en.bin) to that path.",
                self.model_path.display()
            );
        }

        if pcm_audio.is_empty() {
            return Ok(String::new());
        }

        #[cfg(feature = "local-voice")]
        {
            let model_path = self.model_path.clone();
            let language = self.language.clone();
            let ctx_cache = Arc::clone(&self.ctx_cache);
            let pcm = pcm_audio.to_vec();

            tokio::task::spawn_blocking(move || -> Result<String> {
                let mut cache_guard = ctx_cache
                    .lock()
                    .map_err(|e| anyhow!("Whisper context cache lock poisoned: {e}"))?;

                if cache_guard.is_none() {
                    let model_path_str = model_path.to_str().ok_or_else(|| {
                        anyhow!(
                            "Whisper model path is not valid UTF-8: '{}'",
                            model_path.display()
                        )
                    })?;
                    let ctx = WhisperContext::new_with_params(
                        model_path_str,
                        WhisperContextParameters::default(),
                    )
                    .map_err(|e| {
                        anyhow!(
                            "Failed to load Whisper GGML model from '{}': {e}",
                            model_path.display()
                        )
                    })?;
                    *cache_guard = Some(ctx);
                }

                let ctx = cache_guard
                    .as_ref()
                    .ok_or_else(|| anyhow!("Whisper context unavailable after initialization"))?;

                let mut state = ctx
                    .create_state()
                    .map_err(|e| anyhow!("Failed to create Whisper state: {e}"))?;

                let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
                let physical_threads = std::thread::available_parallelism()
                    .map(|n| (n.get() / 2).clamp(4, 16))
                    .unwrap_or(4) as i32;
                params.set_n_threads(physical_threads);
                let whisper_lang = language
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));
                params.set_language(whisper_lang);
                params.set_print_special(false);
                params.set_print_progress(false);
                params.set_print_realtime(false);
                params.set_print_timestamps(false);

                state
                    .full(params, &pcm)
                    .map_err(|e| anyhow!("Whisper transcription failed: {e}"))?;

                let mut transcript = String::new();
                for segment in state.as_iter() {
                    transcript.push_str(&segment.to_string());
                }

                Ok(transcript.trim().to_string())
            })
            .await
            .map_err(|e| anyhow!("Whisper transcription task failed: {e}"))?
        }

        #[cfg(not(feature = "local-voice"))]
        {
            let _ = &self.language;
            bail!("Local Whisper transcription is disabled (build with --features local-voice)")
        }
    }
}

/// Tier 3 (Cloud Fast): OpenAI-compatible `/audio/transcriptions` REST client (Groq / OpenAI / Custom).
#[derive(Clone)]
pub struct ApiTranscriber {
    base_url: String,
    model: String,
    secret_ref: Option<String>,
    api_key: String,
    language: Option<String>,
    client: reqwest::Client,
    secret_store: Arc<dyn SecretStore>,
    redactor: Arc<SecretRedactor>,
}

impl std::fmt::Debug for ApiTranscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiTranscriber")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("secret_ref", &self.secret_ref)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
struct ApiTranscriptionResponse {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    transcript: Option<String>,
}

fn is_sarvam_endpoint(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    lower.contains("sarvam.ai") || lower.ends_with("/speech-to-text")
}

fn to_sarvam_language_code(lang: Option<&str>) -> String {
    let Some(raw) = lang.map(str::trim).filter(|s| !s.is_empty()) else {
        return "unknown".to_string();
    };
    if raw.contains('-') {
        return raw.to_string();
    }
    match raw.to_ascii_lowercase().as_str() {
        "auto" | "unknown" => "unknown".to_string(),
        "hi" => "hi-IN".to_string(),
        "en" => "en-IN".to_string(),
        "bn" => "bn-IN".to_string(),
        "gu" => "gu-IN".to_string(),
        "kn" => "kn-IN".to_string(),
        "ml" => "ml-IN".to_string(),
        "mr" => "mr-IN".to_string(),
        "od" | "or" => "od-IN".to_string(),
        "pa" => "pa-IN".to_string(),
        "ta" => "ta-IN".to_string(),
        "te" => "te-IN".to_string(),
        other => other.to_string(),
    }
}

impl ApiTranscriber {
    pub fn new(
        base_url: String,
        model: String,
        api_key: String,
        language: Option<String>,
    ) -> Self {
        Self::with_security(
            base_url,
            model,
            None,
            api_key,
            language,
            Arc::new(MemorySecretStore::new()),
            Arc::new(SecretRedactor::new_empty()),
        )
    }

    pub fn with_security(
        base_url: String,
        model: String,
        secret_ref: Option<String>,
        api_key: String,
        language: Option<String>,
        secret_store: Arc<dyn SecretStore>,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        Self {
            base_url,
            model,
            secret_ref,
            api_key,
            language,
            client: crate::core::build_http_client(std::time::Duration::from_secs(120)),
            secret_store,
            redactor,
        }
    }

    fn resolve_api_key(&self) -> Option<SecretString> {
        if let Some(ref_id) = self
            .secret_ref
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(Some(sec)) = self.secret_store.get_secret(ref_id) {
                if !sec.expose_secret().trim().is_empty() {
                    return Some(sec);
                }
            }
        }
        let inline = self.api_key.trim();
        if inline.is_empty() {
            None
        } else {
            Some(SecretString::from(inline.to_string()))
        }
    }
}

#[async_trait]
impl VoiceTranscriber for ApiTranscriber {
    fn backend_id(&self) -> &'static str {
        "api"
    }

    async fn transcribe(&self, pcm_audio: &[f32]) -> Result<String> {
        let Some(resolved_key) = self.resolve_api_key() else {
            bail!(
                "Cloud speech-to-text API key is not configured. Open Settings -> Voice -> Cloud API and enter your API key."
            );
        };
        let api_key = resolved_key.expose_secret().trim();

        if pcm_audio.is_empty() {
            return Ok(String::new());
        }

        let wav_bytes = encode_pcm_16khz_wav(pcm_audio);
        let file_part = reqwest::multipart::Part::bytes(wav_bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")?;

        let sarvam_mode = is_sarvam_endpoint(&self.base_url);
        let mut form = reqwest::multipart::Form::new()
            .part("file", file_part)
            .text("model", self.model.clone());

        let (endpoint, request) = if sarvam_mode {
            let trimmed = self.base_url.trim_end_matches('/');
            let ep = if trimmed.to_ascii_lowercase().ends_with("/speech-to-text") {
                trimmed.to_string()
            } else {
                format!("{trimmed}/speech-to-text")
            };
            form = form.text(
                "language_code",
                to_sarvam_language_code(self.language.as_deref()),
            );
            let req = self
                .client
                .post(&ep)
                .header("api-subscription-key", api_key)
                .multipart(form);
            (ep, req)
        } else {
            form = form.text("response_format", "json");
            if let Some(lang) = self
                .language
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
            {
                form = form.text("language", lang.to_string());
            }
            let ep = format!("{}/audio/transcriptions", self.base_url.trim_end_matches('/'));
            let req = self.client.post(&ep).bearer_auth(api_key).multipart(form);
            (ep, req)
        };

        let resp = request.send().await.map_err(|e| {
            let scrubbed = self.redactor.scrub_str(&e.to_string());
            anyhow!("Failed to reach transcription API at '{endpoint}': {scrubbed}")
        })?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let scrubbed = self.redactor.scrub_str(body.trim());
            bail!("Transcription API at '{endpoint}' returned HTTP {status}: {scrubbed}");
        }

        let parsed: ApiTranscriptionResponse = resp.json().await.map_err(|e| {
            let scrubbed = self.redactor.scrub_str(&e.to_string());
            anyhow!("Failed to parse transcription API JSON response: {scrubbed}")
        })?;

        let out = parsed
            .transcript
            .or(parsed.text)
            .unwrap_or_default();
        Ok(out.trim().to_string())
    }
}

/// Composes the shared `AudioRecorder` with a hot-swappable `VoiceTranscriber` backend.
pub struct VoiceService {
    recorder: AudioRecorder,
    settings: RwLock<VoiceSettings>,
    transcriber: RwLock<Arc<dyn VoiceTranscriber>>,
    secret_store: Arc<dyn SecretStore>,
    redactor: Arc<SecretRedactor>,
}

impl VoiceService {
    pub fn from_settings(settings: VoiceSettings) -> Self {
        Self::from_settings_with_security(
            settings,
            Arc::new(MemorySecretStore::new()),
            Arc::new(SecretRedactor::new_empty()),
        )
    }

    pub fn from_settings_with_security(
        settings: VoiceSettings,
        secret_store: Arc<dyn SecretStore>,
        redactor: Arc<SecretRedactor>,
    ) -> Self {
        let transcriber = Self::build_transcriber_with_security(
            &settings,
            Arc::clone(&secret_store),
            Arc::clone(&redactor),
        );
        Self {
            recorder: AudioRecorder::new(),
            settings: RwLock::new(settings),
            transcriber: RwLock::new(transcriber),
            secret_store,
            redactor,
        }
    }

    pub fn build_transcriber(settings: &VoiceSettings) -> Arc<dyn VoiceTranscriber> {
        Self::build_transcriber_with_security(
            settings,
            Arc::new(MemorySecretStore::new()),
            Arc::new(SecretRedactor::new_empty()),
        )
    }

    pub fn build_transcriber_with_security(
        settings: &VoiceSettings,
        secret_store: Arc<dyn SecretStore>,
        redactor: Arc<SecretRedactor>,
    ) -> Arc<dyn VoiceTranscriber> {
        match settings.engine {
            VoiceEngineKind::Moonshine => Arc::new(MoonshineTranscriber::new(
                settings.moonshine_model_dir.clone(),
                settings.moonshine_arch,
            )),
            VoiceEngineKind::WhisperLarge => Arc::new(WhisperLargeTranscriber::new(
                settings.whisper_model_path.clone(),
                settings.language.clone(),
            )),
            VoiceEngineKind::Api => {
                let (base_url, model, secret_ref, api_key) = settings.resolved_api_target();
                Arc::new(ApiTranscriber::with_security(
                    base_url.to_string(),
                    model.to_string(),
                    secret_ref.map(ToString::to_string),
                    api_key.to_string(),
                    settings.language.clone(),
                    secret_store,
                    redactor,
                ))
            }
        }
    }

    pub fn reconfigure(&self, settings: VoiceSettings) {
        let next_transcriber = Self::build_transcriber_with_security(
            &settings,
            Arc::clone(&self.secret_store),
            Arc::clone(&self.redactor),
        );
        if let Ok(mut guard) = self.transcriber.write() {
            *guard = next_transcriber;
        }
        if let Ok(mut guard) = self.settings.write() {
            *guard = settings;
        }
    }

    pub fn start_recording(&self) -> Result<()> {
        self.recorder.start_recording()
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.is_recording()
    }

    pub fn snapshot_recording(&self) -> Result<(Vec<f32>, f32)> {
        self.recorder.snapshot_recording()
    }

    pub fn recent_audio_level(&self) -> f32 {
        self.recorder.recent_audio_level()
    }

    pub async fn stop_and_transcribe(&self) -> Result<String> {
        let pcm = self.recorder.stop_recording()?;
        if pcm.is_empty() {
            bail!("No audio samples were captured from the microphone. Check that your microphone is selected and unmuted in system sound settings.");
        }
        let raw = self.transcribe_pcm(&pcm).await?;
        Ok(clean_transcript_artifacts(&raw))
    }

    pub async fn transcribe_live_snapshot(&self, pcm_audio: &[f32]) -> Result<String> {
        let raw = self.transcribe_pcm(pcm_audio).await?;
        Ok(clean_transcript_artifacts(&raw))
    }

    pub async fn transcribe_pcm(&self, pcm_audio: &[f32]) -> Result<String> {
        let transcriber = self
            .transcriber
            .read()
            .map_err(|e| anyhow!("Voice transcriber lock poisoned: {e}"))?
            .clone();
        transcriber.transcribe(pcm_audio).await
    }

    pub fn active_backend_id(&self) -> &'static str {
        self.transcriber
            .read()
            .map(|guard| guard.backend_id())
            .unwrap_or("unknown")
    }

    pub fn is_ready(&self) -> bool {
        let s = self.settings();
        match s.engine {
            VoiceEngineKind::Moonshine => {
                cfg!(feature = "moonshine-voice") && moonshine_dir_is_complete(&s.moonshine_model_dir)
            }
            VoiceEngineKind::WhisperLarge => {
                cfg!(feature = "local-voice") && file_is_non_empty(&s.whisper_model_path)
            }
            VoiceEngineKind::Api => {
                let (_base_url, _model, secret_ref, api_key) = s.resolved_api_target();
                let has_vaulted = secret_ref
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .and_then(|r| self.secret_store.metadata(r).ok())
                    .is_some_and(|m| m.configured);
                has_vaulted || !api_key.trim().is_empty()
            }
        }
    }

    pub fn settings(&self) -> VoiceSettings {
        self.settings
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

/// Computes the root-mean-square energy of PCM `f32` samples.
pub fn pcm_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Strips Whisper/Moonshine silence markers (`[BLANK_AUDIO]`, `(silence)`, `[Silence]`, etc.)
/// while keeping genuine dictated text verbatim.
pub fn clean_transcript_artifacts(raw: &str) -> String {
    let mut cleaned = raw.trim().to_string();
    for marker in [
        "[BLANK_AUDIO]",
        "[blank_audio]",
        "[SILENCE]",
        "[Silence]",
        "[silence]",
        "(silence)",
        "(Silence)",
        "[INAUDIBLE]",
        "[inaudible]",
    ] {
        cleaned = cleaned.replace(marker, "");
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Checks that a Moonshine ONNX model directory contains all 3 required files.
pub fn moonshine_dir_is_complete(dir: &Path) -> bool {
    file_is_non_empty(&dir.join("encoder_model.ort"))
        && file_is_non_empty(&dir.join("decoder_model_merged.ort"))
        && file_is_non_empty(&dir.join("tokenizer.bin"))
}

fn file_is_non_empty(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceModelCatalogItem {
    pub id: String,
    pub label: String,
    pub engine: VoiceEngineKind,
    pub ram_tier: String,
    pub size_label: String,
    pub description: String,
    pub local_path: String,
    pub installed: bool,
    pub active: bool,
}

/// Returns the built-in 4-model local STT catalog (1 Moonshine + 3 Whisper RAM tiers)
/// annotated with live disk installation status and active selection.
pub fn voice_model_catalog(settings: &VoiceSettings) -> Vec<VoiceModelCatalogItem> {
    let models_root = crate::core::harness_home_dir().join("models");
    let moonshine_dir = models_root.join("moonshine-base-en");
    let large_path = models_root.join("ggml-large-v3.bin");
    let turbo_path = models_root.join("ggml-large-v3-turbo-q5_0.bin");
    let medium_path = models_root.join("ggml-medium.en.bin");
    let small_path = models_root.join("ggml-small.en.bin");

    let active_whisper = settings.whisper_model_path.to_string_lossy().to_lowercase();

    vec![
        VoiceModelCatalogItem {
            id: "moonshine-base-en".to_string(),
            label: "Moonshine Base EN".to_string(),
            engine: VoiceEngineKind::Moonshine,
            ram_tier: "Default · Any RAM (4 GB+)".to_string(),
            size_label: "~134 MB".to_string(),
            description: "Ultra-fast local ONNX Runtime CPU dictation — default 1st preference for English.".to_string(),
            local_path: moonshine_dir.to_string_lossy().into_owned(),
            installed: moonshine_dir_is_complete(&moonshine_dir),
            active: settings.engine == VoiceEngineKind::Moonshine,
        },
        VoiceModelCatalogItem {
            id: "whisper-large-v3-turbo".to_string(),
            label: "Whisper Large v3 Turbo (Hindi + Multilingual)".to_string(),
            engine: VoiceEngineKind::WhisperLarge,
            ram_tier: "Multilingual · Fast Hindi / Hinglish / 99 langs".to_string(),
            size_label: "~547 MB".to_string(),
            description: "Fast quantized Whisper Large v3 Turbo GGML model — ideal for local offline Hindi, Hinglish, and English dictation on CPU.".to_string(),
            local_path: turbo_path.to_string_lossy().into_owned(),
            installed: file_is_non_empty(&turbo_path),
            active: settings.engine == VoiceEngineKind::WhisperLarge
                && active_whisper.ends_with("ggml-large-v3-turbo-q5_0.bin"),
        },
        VoiceModelCatalogItem {
            id: "whisper-large-v3".to_string(),
            label: "Whisper Large v3 (Hindi + Multilingual)".to_string(),
            engine: VoiceEngineKind::WhisperLarge,
            ram_tier: "Max Accuracy · Hindi + 99 Languages".to_string(),
            size_label: "~2.95 GB".to_string(),
            description: "Full flagship multilingual Whisper Large v3 GGML model for maximum offline accuracy in Hindi, Hinglish, and English.".to_string(),
            local_path: large_path.to_string_lossy().into_owned(),
            installed: file_is_non_empty(&large_path),
            active: settings.engine == VoiceEngineKind::WhisperLarge
                && active_whisper.ends_with("ggml-large-v3.bin"),
        },
        VoiceModelCatalogItem {
            id: "whisper-medium-en".to_string(),
            label: "Whisper Medium EN".to_string(),
            engine: VoiceEngineKind::WhisperLarge,
            ram_tier: "16 GB RAM Tier · Balanced".to_string(),
            size_label: "~1.46 GB".to_string(),
            description: "High-accuracy English Whisper Medium model sized cleanly for 16 GB RAM systems.".to_string(),
            local_path: medium_path.to_string_lossy().into_owned(),
            installed: file_is_non_empty(&medium_path),
            active: settings.engine == VoiceEngineKind::WhisperLarge
                && active_whisper.ends_with("ggml-medium.en.bin"),
        },
        VoiceModelCatalogItem {
            id: "whisper-small-en".to_string(),
            label: "Whisper Small EN".to_string(),
            engine: VoiceEngineKind::WhisperLarge,
            ram_tier: "8 GB RAM Tier · Lightweight".to_string(),
            size_label: "~465 MB".to_string(),
            description: "Compact, fast English Whisper Small model that fits comfortably on 8 GB RAM machines.".to_string(),
            local_path: small_path.to_string_lossy().into_owned(),
            installed: file_is_non_empty(&small_path),
            active: settings.engine == VoiceEngineKind::WhisperLarge
                && active_whisper.ends_with("ggml-small.en.bin"),
        },
    ]
}

async fn download_file_atomic(client: &reqwest::Client, url: &str, dst: &Path) -> Result<()> {
    use tokio::io::AsyncWriteExt;

    if let Some(parent) = dst.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| anyhow!("Failed to start download from '{url}': {e}"))?;

    if !resp.status().is_success() {
        bail!("Download from '{url}' failed with HTTP {}", resp.status());
    }

    let tmp_path = dst.with_extension("part");
    let mut file = tokio::fs::File::create(&tmp_path).await?;
    while let Some(chunk) = resp.chunk().await? {
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);

    tokio::fs::rename(&tmp_path, dst).await?;
    Ok(())
}

/// Downloads a built-in voice model from its official upstream host into `~/.harness/models/`.
pub async fn download_voice_model(
    model_id: &str,
    settings: &VoiceSettings,
) -> Result<VoiceModelCatalogItem> {
    let models_root = crate::core::harness_home_dir().join("models");
    let client = reqwest::Client::new();

    match model_id {
        "moonshine-base-en" => {
            let dir = models_root.join("moonshine-base-en");
            let base = "https://download.moonshine.ai/model/base-en/quantized/base-en";
            for fname in ["encoder_model.ort", "decoder_model_merged.ort", "tokenizer.bin"] {
                download_file_atomic(&client, &format!("{base}/{fname}"), &dir.join(fname)).await?;
            }
        }
        "whisper-large-v3-turbo" => {
            download_file_atomic(
                &client,
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
                &models_root.join("ggml-large-v3-turbo-q5_0.bin"),
            )
            .await?;
        }
        "whisper-large-v3" => {
            download_file_atomic(
                &client,
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3.bin",
                &models_root.join("ggml-large-v3.bin"),
            )
            .await?;
        }
        "whisper-medium-en" => {
            download_file_atomic(
                &client,
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium.en.bin",
                &models_root.join("ggml-medium.en.bin"),
            )
            .await?;
        }
        "whisper-small-en" => {
            download_file_atomic(
                &client,
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.en.bin",
                &models_root.join("ggml-small.en.bin"),
            )
            .await?;
        }
        other => bail!("Unknown voice model catalog ID: '{other}'"),
    }

    voice_model_catalog(settings)
        .into_iter()
        .find(|item| item.id == model_id)
        .ok_or_else(|| anyhow!("Model '{model_id}' not found in catalog"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn downmix_to_mono_averages_stereo_and_preserves_mono() {
        let mono_input = vec![0.1, -0.5, 0.9];
        assert_eq!(downmix_to_mono(&mono_input, 1), mono_input);
        assert_eq!(downmix_to_mono(&mono_input, 0), mono_input);

        let stereo = vec![1.0, -1.0, 0.25, 0.75, 0.6];
        let downmixed = downmix_to_mono(&stereo, 2);
        assert_eq!(downmixed.len(), 3);
        assert!((downmixed[0] - 0.0).abs() < 1e-6);
        assert!((downmixed[1] - 0.5).abs() < 1e-6);
        // Partial trailing frame averages cleanly across remaining samples.
        assert!((downmixed[2] - 0.6).abs() < 1e-6);
    }

    #[test]
    fn resample_to_16khz_converts_48khz_and_44100hz_accurately() {
        assert!(resample_to_16khz(&[], 48_000).is_empty());

        let native = vec![0.1, 0.2, 0.3, 0.4];
        assert_eq!(resample_to_16khz(&native, 16_000), native);

        // 1 second linear ramp from 0.0 to 1.0 at 48 kHz -> 16 kHz.
        let ramp_48k: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        let resampled_48k = resample_to_16khz(&ramp_48k, 48_000);
        assert_eq!(resampled_48k.len(), 16_000);
        assert!((resampled_48k[0] - 0.0).abs() < 1e-5);
        assert!((resampled_48k[8_000] - 0.5).abs() < 1e-4);
        assert!((resampled_48k[15_999] - (15_999.0 / 16_000.0)).abs() < 1e-4);

        // 1 second 440 Hz sine wave at 44.1 kHz -> 16 kHz.
        let freq = 440.0_f32;
        let sine_441k: Vec<f32> = (0..44_100)
            .map(|i| (2.0 * std::f32::consts::PI * freq * (i as f32 / 44_100.0)).sin())
            .collect();
        let resampled_441k = resample_to_16khz(&sine_441k, 44_100);
        assert_eq!(resampled_441k.len(), 16_000);
        for (i, &sample) in resampled_441k.iter().enumerate().take(15_990) {
            let expected = (2.0 * std::f32::consts::PI * freq * (i as f32 / 16_000.0)).sin();
            assert!(
                (sample - expected).abs() < 0.01,
                "sample {i} diverged: got {sample}, expected {expected}"
            );
        }
    }

    #[test]
    fn encode_pcm_16khz_wav_produces_valid_riff_wave_header_and_samples() {
        let pcm = [0.0_f32, 1.0, -1.0, 2.0];
        let wav = encode_pcm_16khz_wav(&pcm);

        assert_eq!(wav.len(), 44 + pcm.len() * 2);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(wav[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u32::from_le_bytes(wav[28..32].try_into().unwrap()), 32_000);
        assert_eq!(u16::from_le_bytes(wav[32..34].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(wav[34..36].try_into().unwrap()), 16);
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()), 8);

        assert_eq!(i16::from_le_bytes(wav[44..46].try_into().unwrap()), 0);
        assert_eq!(i16::from_le_bytes(wav[46..48].try_into().unwrap()), 32767);
        assert_eq!(i16::from_le_bytes(wav[48..50].try_into().unwrap()), -32767);
        // Out-of-range sample is clamped to +1.0 -> 32767.
        assert_eq!(i16::from_le_bytes(wav[50..52].try_into().unwrap()), 32767);
    }

    #[tokio::test]
    async fn moonshine_transcriber_reports_missing_model_dir_cleanly() {
        let missing_dir = std::env::temp_dir().join(format!(
            "ai-harness-missing-moonshine-{}",
            uuid::Uuid::new_v4()
        ));
        let transcriber = MoonshineTranscriber::new(missing_dir.clone(), MoonshineArchKind::Base);
        assert_eq!(transcriber.backend_id(), "moonshine");

        let err = transcriber.transcribe(&[0.0; 1600]).await.unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Moonshine model directory not found"),
            "unexpected error: {msg}"
        );
        assert!(
            msg.contains(&missing_dir.to_string_lossy().to_string()),
            "expected missing model dir in error: {msg}"
        );
    }

    #[tokio::test]
    async fn whisper_large_transcriber_reports_missing_model_cleanly() {
        let missing_path = std::env::temp_dir().join(format!(
            "ai-harness-missing-whisper-model-{}.bin",
            uuid::Uuid::new_v4()
        ));
        let transcriber =
            WhisperLargeTranscriber::new(missing_path.clone(), Some("en".to_string()));
        assert_eq!(transcriber.backend_id(), "whisper_large");

        let err = transcriber.transcribe(&[0.0; 1600]).await.unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("Whisper GGML model not found"),
            "unexpected error: {msg}"
        );
        assert!(
            msg.contains(&missing_path.to_string_lossy().to_string()),
            "expected missing model path in error: {msg}"
        );
    }

    #[tokio::test]
    async fn api_transcriber_requires_api_key_and_parses_mock_http_response() {
        let empty_key = ApiTranscriber::new(
            "http://127.0.0.1:9".to_string(),
            "whisper-large-v3-turbo".to_string(),
            "   ".to_string(),
            Some("en".to_string()),
        );
        assert_eq!(empty_key.backend_id(), "api");
        let err = empty_key.transcribe(&[0.0; 1600]).await.unwrap_err();
        assert!(err.to_string().contains("API key is not configured"));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];

            // Read HTTP headers and body until Content-Length is satisfied.
            let mut expected_total: Option<usize> = None;
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);

                if expected_total.is_none() {
                    if let Some(hdr_end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers_str = String::from_utf8_lossy(&raw[..hdr_end]);
                        let content_len = headers_str
                            .lines()
                            .find_map(|line| {
                                let (name, val) = line.split_once(':')?;
                                if name.eq_ignore_ascii_case("content-length") {
                                    val.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        expected_total = Some(hdr_end + 4 + content_len);
                    }
                }

                if let Some(total) = expected_total {
                    if raw.len() >= total {
                        break;
                    }
                }
            }

            let req_text = String::from_utf8_lossy(&raw).to_string();
            let body = r#"{"text":"  deploy the worker pool  "}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            req_text
        });

        let client = ApiTranscriber::new(
            format!("http://{addr}/openai/v1"),
            "whisper-large-v3-turbo".to_string(),
            "gsk_test_secret_123".to_string(),
            Some("en".to_string()),
        );

        let transcript = client.transcribe(&[0.1, -0.1, 0.2, -0.2]).await.unwrap();
        assert_eq!(transcript, "deploy the worker pool");

        let captured_req = server.await.unwrap();
        assert!(captured_req.starts_with("POST /openai/v1/audio/transcriptions HTTP/1.1"));
        assert!(
            captured_req
                .to_ascii_lowercase()
                .contains("authorization: bearer gsk_test_secret_123"),
            "missing bearer auth header in request:\n{captured_req}"
        );
        assert!(captured_req.contains("name=\"file\"; filename=\"audio.wav\""));
        assert!(captured_req.contains("whisper-large-v3-turbo"));
    }

    #[test]
    fn voice_service_hot_swaps_between_all_three_backends() {
        let temp = tempfile::tempdir().unwrap();
        let moonshine_dir = temp.path().join("moonshine-base-en");
        std::fs::create_dir_all(&moonshine_dir).unwrap();

        let whisper_file = temp.path().join("ggml-large-v3.bin");
        std::fs::write(&whisper_file, b"stub").unwrap();

        let mut settings = VoiceSettings {
            engine: VoiceEngineKind::Moonshine,
            moonshine_model_dir: moonshine_dir.clone(),
            whisper_model_path: whisper_file.clone(),
            api_key: String::new(),
            ..Default::default()
        };

        // Empty Moonshine directory must report not ready.
        let service = VoiceService::from_settings(settings.clone());
        assert_eq!(service.active_backend_id(), "moonshine");
        assert!(!service.is_ready());

        // Populate all 3 required Moonshine ONNX files -> ready.
        std::fs::write(moonshine_dir.join("encoder_model.ort"), b"enc").unwrap();
        std::fs::write(moonshine_dir.join("decoder_model_merged.ort"), b"dec").unwrap();
        std::fs::write(moonshine_dir.join("tokenizer.bin"), b"tok").unwrap();
        assert_eq!(service.is_ready(), cfg!(feature = "moonshine-voice"));

        settings.engine = VoiceEngineKind::WhisperLarge;
        service.reconfigure(settings.clone());
        assert_eq!(service.active_backend_id(), "whisper_large");
        assert_eq!(service.is_ready(), cfg!(feature = "local-voice"));

        settings.engine = VoiceEngineKind::Api;
        service.reconfigure(settings.clone());
        assert_eq!(service.active_backend_id(), "api");
        assert!(!service.is_ready());

        settings.api_key = "sk-live-ready".to_string();
        service.reconfigure(settings);
        assert_eq!(service.active_backend_id(), "api");
        assert!(service.is_ready());
    }

    #[tokio::test]
    #[ignore = "Requires downloaded models under ~/.harness/models"]
    async fn smoke_test_downloaded_moonshine_and_whisper_models() {
        let models_dir = crate::core::harness_home_dir().join("models");
        let silence = vec![0.0_f32; 16_000];

        let moonshine = MoonshineTranscriber::new(
            models_dir.join("moonshine-base-en"),
            MoonshineArchKind::Base,
        );
        let ms_out = moonshine
            .transcribe(&silence)
            .await
            .expect("Moonshine Base EN must load and run inference cleanly");
        println!("Moonshine Base EN smoke output: {ms_out:?}");

        let whisper_small = WhisperLargeTranscriber::new(
            models_dir.join("ggml-small.en.bin"),
            Some("en".to_string()),
        );
        let ws_out = whisper_small
            .transcribe(&silence)
            .await
            .expect("Whisper Small EN must load and run inference cleanly");
        println!("Whisper Small EN smoke output: {ws_out:?}");
    }

    #[test]
    #[ignore = "Requires live microphone hardware"]
    fn smoke_test_live_microphone_capture() {
        let recorder = AudioRecorder::new();
        recorder
            .start_recording()
            .expect("AudioRecorder must open host microphone");
        std::thread::sleep(std::time::Duration::from_millis(350));
        let pcm = recorder
            .stop_recording()
            .expect("AudioRecorder must stop and return 16 kHz PCM");
        println!("Captured {} 16kHz PCM samples", pcm.len());
        assert!(!pcm.is_empty(), "Expected non-empty microphone capture");
    }

    #[test]
    fn sarvam_endpoint_and_language_mapping_work() {
        assert!(is_sarvam_endpoint("https://api.sarvam.ai/speech-to-text"));
        assert!(is_sarvam_endpoint("https://api.sarvam.ai"));
        assert!(!is_sarvam_endpoint("https://api.groq.com/openai/v1"));

        assert_eq!(to_sarvam_language_code(Some("hi")), "hi-IN");
        assert_eq!(to_sarvam_language_code(Some("en")), "en-IN");
        assert_eq!(to_sarvam_language_code(None), "unknown");
        assert_eq!(to_sarvam_language_code(Some("auto")), "unknown");
        assert_eq!(to_sarvam_language_code(Some("ta-IN")), "ta-IN");

        let parsed: ApiTranscriptionResponse =
            serde_json::from_str(r#"{"request_id":"1","transcript":"नमस्ते दुनिया"}"#).unwrap();
        assert_eq!(parsed.transcript.as_deref(), Some("नमस्ते दुनिया"));

        assert_eq!(clean_transcript_artifacts(" [BLANK_AUDIO]  "), "");
        assert_eq!(
            clean_transcript_artifacts("hello [BLANK_AUDIO] world"),
            "hello world"
        );
        assert!(pcm_rms(&[0.0, 0.0, 0.0]) < 1e-6);
        assert!((pcm_rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-5);
    }
}
