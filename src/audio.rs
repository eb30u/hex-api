//! Clean Windows microphone capture + 16 kHz mono resampling + output device candidates.

mod default_endpoint;
mod mix_format;
mod wasapi_capture;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use color_eyre::eyre::{Result, WrapErr, eyre};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, SampleFormat, Stream, StreamConfig, SupportedStreamConfig};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler, WindowFunction};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
const CHUNK_SIZE: usize = 1024;
const SILENCE_THRESHOLD_DBFS: f32 = -58.0;
const MIN_CLIP_DURATION: Duration = Duration::from_millis(180);

static INPUT_ROUTE_GEN: AtomicU64 = AtomicU64::new(0);
static OUTPUT_ROUTE_GEN: AtomicU64 = AtomicU64::new(0);

pub fn init_endpoint_watcher() {
    default_endpoint::watch();
}

pub fn notify_input_route_changed() {
    INPUT_ROUTE_GEN.fetch_add(1, Ordering::AcqRel);
}

pub fn notify_output_route_changed() {
    OUTPUT_ROUTE_GEN.fetch_add(1, Ordering::AcqRel);
}

pub fn output_route_generation() -> u64 {
    OUTPUT_ROUTE_GEN.load(Ordering::Acquire)
}

/// Ordered list of Windows output devices, starting with the default console endpoint.
pub fn default_output_candidates() -> Vec<cpal::Device> {
    let host = cpal::default_host();
    let mut devices = Vec::new();
    if let Some(device) = default_endpoint::default_output(&host) {
        devices.push(device);
    }
    let Ok(listed) = host.output_devices() else {
        return devices;
    };
    for device in listed {
        let id = device.id().ok().map(|id| id.id().to_owned());
        let duplicate = id.as_deref().is_some_and(|id| {
            devices
                .iter()
                .any(|chosen| chosen.id().is_ok_and(|c| c.id() == id))
        });
        if !duplicate {
            devices.push(device);
        }
    }
    devices
}

enum InputStream {
    Cpal(#[allow(dead_code)] Stream),
    Wasapi(#[allow(dead_code)] wasapi_capture::WasapiCapture),
}

pub struct ActiveCapture {
    _stream: InputStream,
    pub chunks: Receiver<Vec<f32>>,
    pub errors: Receiver<String>,
    pub device_name: String,
    pub sample_rate: u32,
}

pub fn open_microphone(preferred: Option<&str>) -> Result<ActiveCapture> {
    let host = cpal::default_host();
    let generation = INPUT_ROUTE_GEN.load(Ordering::Acquire);
    let cached = DEVICE.lock().ok().and_then(|entry| {
        entry
            .as_ref()
            .filter(|(g, name, _)| *g == generation && name.as_deref() == preferred)
            .map(|(_, _, d)| d.clone())
    });
    let device = match cached {
        Some(d) => d,
        None => resolve_input_device(&host, preferred)?,
    };
    let device_name = device
        .description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| "Default Microphone".into());

    if let Ok(started) = open_cpal_stream(&device, &device_name) {
        return Ok(started);
    }

    tracing::warn!(device = %device_name, "cpal input open failed; trying direct WASAPI paths");
    let wasapi = wasapi_capture::start(&device)
        .wrap_err_with(|| format!("failed to open microphone '{device_name}'"))?;
    Ok(ActiveCapture {
        _stream: InputStream::Wasapi(wasapi.capture),
        chunks: wasapi.chunks,
        errors: wasapi.errors,
        device_name,
        sample_rate: wasapi.sample_rate,
    })
}

fn resolve_input_device(host: &cpal::Host, preferred: Option<&str>) -> Result<Device> {
    if let Some(name) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(devices) = host.input_devices() {
            for dev in devices {
                if dev
                    .description()
                    .is_ok_and(|d| d.name().eq_ignore_ascii_case(name))
                {
                    return Ok(dev);
                }
            }
        }
        tracing::warn!(
            preferred = name,
            "configured microphone not found; falling back to default"
        );
    }
    if let Some(dev) = default_endpoint::default_input(host) {
        return Ok(dev);
    }
    host.input_devices()
        .ok()
        .and_then(|mut iter| iter.next())
        .ok_or_else(|| eyre!("no microphone is available"))
}

fn open_cpal_stream(device: &Device, device_name: &str) -> Result<ActiveCapture> {
    let supported = device
        .default_input_config()
        .wrap_err("could not read default input config")?;
    let sample_rate = supported.sample_rate();
    let channels = usize::from(supported.channels());
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();

    let (tx, chunks) = mpsc::channel();
    let (err_tx, errors) = mpsc::sync_channel(1);

    let mut window = std::time::Instant::now();
    let mut glitches = 0u32;
    let err_fn = move |err: cpal::Error| {
        // CPAL reports transient discontinuities while the stream continues.
        // Escalate a sustained run of overruns or any device/driver failure.
        if err.kind() == cpal::ErrorKind::Xrun {
            let now = std::time::Instant::now();
            if now.duration_since(window) > Duration::from_secs(1) {
                window = now;
                glitches = 0;
            }
            glitches += 1;
            if glitches < 5 {
                return;
            }
        }
        let _ = err_tx.try_send(err.to_string());
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                let mono = mix_to_mono_f32(data, channels);
                if !mono.is_empty() {
                    let _ = tx.send(mono);
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| {
                let mono = mix_to_mono_i16(data, channels);
                if !mono.is_empty() {
                    let _ = tx.send(mono);
                }
            },
            err_fn,
            None,
        )?,
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| {
                let mono = mix_to_mono_u16(data, channels);
                if !mono.is_empty() {
                    let _ = tx.send(mono);
                }
            },
            err_fn,
            None,
        )?,
        other => return Err(eyre!("unsupported sample format: {other:?}")),
    };
    stream.play()?;
    let _ = (BufferSize::Default, SupportedStreamConfig::sample_rate);
    Ok(ActiveCapture {
        _stream: InputStream::Cpal(stream),
        chunks,
        errors,
        device_name: device_name.to_owned(),
        sample_rate,
    })
}

fn mix_to_mono_f32(data: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    data.chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

fn mix_to_mono_i16(data: &[i16], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return data.iter().map(|&s| f32::from(s) / 32_768.0).collect();
    }
    data.chunks_exact(channels)
        .map(|frame| frame.iter().map(|&s| f32::from(s) / 32_768.0).sum::<f32>() / channels as f32)
        .collect()
}

fn mix_to_mono_u16(data: &[u16], channels: usize) -> Vec<f32> {
    let to_f32 = |s: u16| (f32::from(s) - 32_768.0) / 32_768.0;
    if channels <= 1 {
        return data.iter().map(|&s| to_f32(s)).collect();
    }
    data.chunks_exact(channels)
        .map(|frame| frame.iter().map(|&s| to_f32(s)).sum::<f32>() / channels as f32)
        .collect()
}

/// Streams incoming mono samples at `source_rate` into 16 kHz mono PCM samples.
pub struct StreamingResampler {
    source_rate: u32,
    resampler: Option<Fft<f32>>,
    input: Vec<f32>,
    source_samples: usize,
    delay_remaining: usize,
    produced: usize,
}

impl StreamingResampler {
    pub fn new(source_rate: u32) -> Result<Self> {
        let resampler = (source_rate != TARGET_SAMPLE_RATE)
            .then(|| {
                Fft::new_custom(
                    source_rate as usize,
                    TARGET_SAMPLE_RATE as usize,
                    CHUNK_SIZE,
                    1,
                    1,
                    WindowFunction::BlackmanHarris2,
                    FixedSync::Input,
                )
                .map_err(|e| eyre!("resampler error: {e}"))
            })
            .transpose()?;
        let delay_remaining = resampler.as_ref().map_or(0, Fft::output_delay);
        Ok(Self {
            source_rate,
            resampler,
            input: Vec::with_capacity(CHUNK_SIZE),
            source_samples: 0,
            delay_remaining,
            produced: 0,
        })
    }

    pub fn push(&mut self, mut samples: &[f32]) -> Vec<f32> {
        self.source_samples += samples.len();
        let Some(resampler) = &mut self.resampler else {
            self.produced += samples.len();
            return samples.to_vec();
        };
        let mut output = Vec::new();
        while !samples.is_empty() {
            let take = samples.len().min(CHUNK_SIZE - self.input.len());
            self.input.extend_from_slice(&samples[..take]);
            samples = &samples[take..];
            if self.input.len() == CHUNK_SIZE {
                output.extend(resample_chunk(resampler, &self.input, false));
                self.input.clear();
            }
        }
        self.trim_delay(output)
    }

    pub fn finish(mut self) -> Vec<f32> {
        let expected =
            self.source_samples * TARGET_SAMPLE_RATE as usize / self.source_rate as usize;
        let Some(mut resampler) = self.resampler.take() else {
            return Vec::new();
        };
        let mut output = Vec::new();
        if !self.input.is_empty() {
            let flushed = resample_chunk(&mut resampler, &self.input, true);
            output.extend(self.trim_delay(flushed));
        }
        for _ in 0..8 {
            if self.produced >= expected {
                break;
            }
            let flushed = resample_chunk(&mut resampler, &[], true);
            output.extend(self.trim_delay(flushed));
        }
        let excess = self.produced.saturating_sub(expected);
        output.truncate(output.len().saturating_sub(excess));
        output
    }

    fn trim_delay(&mut self, mut output: Vec<f32>) -> Vec<f32> {
        let trimmed = self.delay_remaining.min(output.len());
        output.drain(..trimmed);
        self.delay_remaining -= trimmed;
        self.produced += output.len();
        output
    }
}

fn resample_chunk(resampler: &mut Fft<f32>, samples: &[f32], partial: bool) -> Vec<f32> {
    let input = InterleavedSlice::new(samples, 1, samples.len()).expect("mono slice fits");
    let indexing = partial.then(|| Indexing {
        partial_len: Some(samples.len()),
        ..Indexing::default()
    });
    resampler
        .process(&input, indexing.as_ref())
        .expect("resampling succeeds")
        .take_data()
}

/// Returns true if the 16 kHz recording is too short or contains no real speech energy.
pub fn should_discard(samples: &[f32]) -> bool {
    let min_samples = (MIN_CLIP_DURATION.as_secs_f32() * TARGET_SAMPLE_RATE as f32) as usize;
    if samples.len() < min_samples {
        return true;
    }
    // Check 40 ms windows for peak RMS above SILENCE_THRESHOLD_DBFS.
    let window = 640; // 40 ms @ 16 kHz
    let mut loudest_rms = 0.0_f32;
    for chunk in samples.chunks(window) {
        let n = chunk.len() as f32;
        let mean = chunk.iter().sum::<f32>() / n;
        let rms = (chunk.iter().map(|s| (s - mean) * (s - mean)).sum::<f32>() / n).sqrt();
        loudest_rms = loudest_rms.max(rms);
    }
    let dbfs = if loudest_rms <= 1e-9 {
        -120.0
    } else {
        20.0 * loudest_rms.log10()
    };
    dbfs < SILENCE_THRESHOLD_DBFS
}

// Cache only the matching endpoint, never a live capture stream.
static DEVICE: std::sync::Mutex<Option<(u64, Option<String>, Device)>> =
    std::sync::Mutex::new(None);
pub fn warm_device(preferred: Option<String>) {
    let _ = std::thread::Builder::new()
        .name("hex-device-lookup".into())
        .spawn(move || {
            let generation = INPUT_ROUTE_GEN.load(Ordering::Acquire);
            if let Ok(d) = resolve_input_device(&cpal::default_host(), preferred.as_deref()) {
                if let Ok(mut cache) = DEVICE.lock() {
                    *cache = Some((generation, preferred, d));
                }
            }
        });
}
