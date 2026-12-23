//! Feedback keyboard/dictation sounds (`Thock` by default, plus `Click` and `Classic`).
//! Opens the Windows output lazily on the first tone and releases it after idle grace.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use color_eyre::eyre::{Result, WrapErr, eyre};
use rodio::buffer::SamplesBuffer;
use rodio::cpal::BufferSize;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Source};

use crate::config::SoundTheme;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tone {
    DictationStart,
    DictationStop,
    #[allow(dead_code)]
    Cancel,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Request {
    Play(Tone),
    ProvisionalStart,
    RetractStart,
}

static PLAYER: OnceLock<SyncSender<Request>> = OnceLock::new();
static LOADER_STARTED: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(true);
static THEME: AtomicU8 = AtomicU8::new(SoundTheme::Thock as u8);
pub const DEFAULT_VOLUME: f32 = 0.5;
static VOLUME: AtomicU32 = AtomicU32::new(DEFAULT_VOLUME.to_bits());

const IDLE_RELEASE_GRACE: Duration = Duration::from_secs(45);
const OPEN_RETRY_BACKOFF: Duration = Duration::from_secs(2);
pub const CHORD_GRACE: Duration = Duration::from_millis(40);
const RETRACT_FADE: Duration = Duration::from_millis(20);
const OBSERVATION_INTERVAL: Duration = Duration::from_millis(250);
const OUTPUT_BUFFER_FRAMES: u32 = 512;

pub fn configure(enabled: bool, theme: SoundTheme, volume: f32) {
    ENABLED.store(enabled, Ordering::Relaxed);
    THEME.store(theme as u8, Ordering::Relaxed);
    VOLUME.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
}

fn current_theme() -> SoundTheme {
    match THEME.load(Ordering::Relaxed) {
        1 => SoundTheme::Click,
        2 => SoundTheme::Classic,
        _ => SoundTheme::Thock,
    }
}

fn feedback_volume() -> Option<f32> {
    let level = f32::from_bits(VOLUME.load(Ordering::Relaxed));
    (ENABLED.load(Ordering::Relaxed) && level > 0.0).then_some(level)
}

fn sounds_enabled() -> bool {
    feedback_volume().is_some()
}

pub fn play(tone: Tone) {
    if sounds_enabled() {
        enqueue(PLAYER.get(), Request::Play(tone));
    }
}

pub fn play_provisional_start() {
    if sounds_enabled() {
        enqueue(PLAYER.get(), Request::ProvisionalStart);
    }
}

pub fn retract_start() {
    enqueue(PLAYER.get(), Request::RetractStart);
}

fn enqueue(player: Option<&SyncSender<Request>>, request: Request) {
    if let Some(player) = player {
        let _ = player.try_send(request);
    }
}

pub fn preload() -> Result<()> {
    if PLAYER.get().is_some() {
        return Ok(());
    }
    if LOADER_STARTED.swap(true, Ordering::AcqRel) {
        return Err(eyre!("feedback audio is still initializing"));
    }
    let (sender, receiver) = mpsc::sync_channel::<Request>(32);
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    let spawned = thread::Builder::new()
        .name("hex-sound".into())
        .spawn(move || {
            let mut sounds = match Sounds::load() {
                Ok(sounds) => sounds,
                Err(error) => {
                    let _ = ready_sender.send(Err(error));
                    LOADER_STARTED.store(false, Ordering::Release);
                    return;
                }
            };
            let mut output = FeedbackOutput::new();
            let _ = PLAYER.set(sender);
            let _ = ready_sender.send(Ok(()));
            let mut start_tone = ProvisionalStart::default();
            loop {
                let timeout = start_tone.wait(Instant::now(), OBSERVATION_INTERVAL);
                let request = match receiver.recv_timeout(timeout) {
                    Ok(request) => Some(request),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                let now = Instant::now();
                let timed_out = request.is_none();
                let level = feedback_volume();
                output.release_when_idle(level.is_some(), now);
                if level.is_none() {
                    start_tone.retract();
                }
                let tone = match request {
                    _ if level.is_none() => continue,
                    Some(Request::Play(tone)) => {
                        if tone == Tone::DictationStart {
                            start_tone.cancel_pending();
                        }
                        Some(tone)
                    }
                    Some(Request::ProvisionalStart) => {
                        start_tone.request(now);
                        output.prepare(now);
                        None
                    }
                    Some(Request::RetractStart) => {
                        start_tone.retract();
                        None
                    }
                    None => None,
                };
                if let Some(tone) = tone {
                    if let Some(sound) = sounds.get(current_theme(), tone) {
                        output.play(sound.clone(), tone);
                    }
                } else if timed_out && start_tone.is_due(Instant::now()) {
                    let start = sounds.set(current_theme()).start.clone();
                    let (sound, retracted) = Retractable::new(start);
                    if output.play(sound, Tone::DictationStart) {
                        start_tone.sounding(retracted);
                    } else {
                        start_tone.retract();
                    }
                }
            }
        });
    if let Err(error) = spawned {
        LOADER_STARTED.store(false, Ordering::Release);
        return Err(eyre!("could not start feedback audio: {error}"));
    }
    match ready_receiver.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(eyre!("timed out preloading feedback audio")),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(eyre!("feedback audio loader exited before initializing"))
        }
    }
}

struct BundledSet {
    start: &'static [u8],
    stop: &'static [u8],
    cancel: &'static [u8],
    error: &'static [u8],
}

macro_rules! bundled_sound {
    ($set:literal, $name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/resources/audio/sounds/",
            $set,
            "/",
            $name,
            ".wav"
        ))
        .as_slice()
    };
}

const BUNDLED_SETS: [BundledSet; 3] = [
    BundledSet {
        start: bundled_sound!("thock", "start"),
        stop: bundled_sound!("thock", "stop"),
        cancel: bundled_sound!("thock", "cancel"),
        error: bundled_sound!("thock", "error"),
    },
    BundledSet {
        start: bundled_sound!("click", "start"),
        stop: bundled_sound!("click", "stop"),
        cancel: bundled_sound!("click", "cancel"),
        error: bundled_sound!("click", "error"),
    },
    BundledSet {
        start: bundled_sound!("classic", "start"),
        stop: bundled_sound!("classic", "stop"),
        cancel: bundled_sound!("classic", "cancel"),
        error: bundled_sound!("signature", "error"),
    },
];

struct SetSounds {
    start: SamplesBuffer,
    stop: SamplesBuffer,
    cancel: SamplesBuffer,
    error: SamplesBuffer,
}

impl SetSounds {
    fn load(bundled: &BundledSet) -> Result<Self> {
        Ok(Self {
            start: decode_wav(bundled.start)?,
            stop: decode_wav(bundled.stop)?,
            cancel: decode_wav(bundled.cancel)?,
            error: decode_wav(bundled.error)?,
        })
    }
}

struct Sounds {
    theme: SoundTheme,
    active: SetSounds,
}

impl Sounds {
    fn load() -> Result<Self> {
        let theme = current_theme();
        Ok(Self {
            theme,
            active: SetSounds::load(&BUNDLED_SETS[theme as usize])?,
        })
    }
    fn set(&mut self, theme: SoundTheme) -> &SetSounds {
        if self.theme as usize != theme as usize {
            if let Ok(next) = SetSounds::load(&BUNDLED_SETS[theme as usize]) {
                self.theme = theme;
                self.active = next;
            }
        }
        &self.active
    }
    fn get(&mut self, theme: SoundTheme, tone: Tone) -> Option<&SamplesBuffer> {
        let s = self.set(theme);
        Some(match tone {
            Tone::DictationStart => &s.start,
            Tone::DictationStop => &s.stop,
            Tone::Cancel => &s.cancel,
            Tone::Error => &s.error,
        })
    }
}

fn decode_wav(bytes: &'static [u8]) -> Result<SamplesBuffer> {
    let reader =
        hound::WavReader::new(Cursor::new(bytes)).wrap_err("could not decode feedback audio")?;
    let spec = reader.spec();
    let channels = std::num::NonZero::new(spec.channels)
        .ok_or_else(|| eyre!("feedback audio has no channels"))?;
    let sample_rate = std::num::NonZero::new(spec.sample_rate)
        .ok_or_else(|| eyre!("feedback audio has no sample rate"))?;
    let samples = reader
        .into_samples::<i16>()
        .map(|s| s.map(|v| f32::from(v) / f32::from(i16::MAX)))
        .collect::<Result<Vec<_>, _>>()
        .wrap_err("could not decode feedback audio")?;
    Ok(SamplesBuffer::new(channels, sample_rate, samples))
}

#[derive(Default)]
struct ProvisionalStart {
    due: Option<Instant>,
    sounding: Option<Arc<AtomicBool>>,
}

impl ProvisionalStart {
    fn request(&mut self, at: Instant) {
        self.retract();
        self.due = Some(at + CHORD_GRACE);
    }

    fn wait(&self, now: Instant, observation: Duration) -> Duration {
        self.due
            .map_or(observation, |due| due.saturating_duration_since(now))
            .min(observation)
    }

    fn is_due(&self, now: Instant) -> bool {
        self.due.is_some_and(|due| now >= due)
    }

    fn sounding(&mut self, retracted: Arc<AtomicBool>) {
        self.due = None;
        self.sounding = Some(retracted);
    }

    fn cancel_pending(&mut self) {
        self.due = None;
    }

    fn retract(&mut self) {
        self.due = None;
        if let Some(retracted) = self.sounding.take() {
            retracted.store(true, Ordering::Release);
        }
    }
}

struct Retractable<S> {
    inner: S,
    retracted: Arc<AtomicBool>,
    gain: f32,
    step: f32,
    channel: u16,
}

impl<S: Source> Retractable<S> {
    fn new(inner: S) -> (Self, Arc<AtomicBool>) {
        let retracted = Arc::new(AtomicBool::new(false));
        let fade_frames = RETRACT_FADE.as_secs_f32() * inner.sample_rate().get() as f32;
        let sound = Self {
            inner,
            retracted: retracted.clone(),
            gain: 1.0,
            step: 1.0 / fade_frames.max(1.0),
            channel: 0,
        };
        (sound, retracted)
    }
}

impl<S: Source> Iterator for Retractable<S> {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<Self::Item> {
        let channels = self.inner.channels().get();
        if self.channel == 0 && self.retracted.load(Ordering::Acquire) {
            if self.gain <= 0.0 {
                return None;
            }
            self.gain = (self.gain - self.step).max(0.0);
        }
        self.channel = (self.channel + 1) % channels;
        self.inner.next().map(|sample| sample * self.gain)
    }
}

impl<S: Source> Source for Retractable<S> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

struct Opened {
    sink: MixerDeviceSink,
    failed: Arc<AtomicBool>,
}

struct FeedbackOutput {
    sink: Option<Opened>,
    retry_at: Instant,
    playing_until: Option<Instant>,
    route: u64,
}

impl FeedbackOutput {
    fn new() -> Self {
        Self {
            sink: None,
            retry_at: Instant::now(),
            playing_until: None,
            route: 0,
        }
    }

    fn drop_failed(&mut self, now: Instant) {
        let failed = self
            .sink
            .as_ref()
            .is_some_and(|opened| opened.failed.load(Ordering::Acquire));
        if failed {
            if let Some(opened) = self.sink.take() {
                opened.failed.store(false, Ordering::Release);
            }
            self.playing_until = None;
            self.retry_at = now;
            tracing::warn!("feedback output stream failed; dropped it for next tone");
        }
    }

    fn release_when_idle(&mut self, enabled: bool, now: Instant) {
        self.drop_failed(now);
        let idle = self
            .playing_until
            .is_none_or(|until| now >= until + IDLE_RELEASE_GRACE);
        if !enabled || idle {
            self.playing_until = None;
            if self.sink.take().is_some() {
                self.retry_at = now;
                tracing::debug!("released feedback output");
            }
        }
    }

    fn prepare(&mut self, now: Instant) {
        self.drop_failed(now);
        let route = crate::audio::output_route_generation();
        if self.route != route {
            self.route = route;
            self.sink.take();
            self.retry_at = now;
        }
        if self.sink.is_none() && now >= self.retry_at {
            self.retry_at = now + OPEN_RETRY_BACKOFF;
            match open_output() {
                Ok(opened) => {
                    self.sink = Some(opened);
                }
                Err(error) => {
                    tracing::warn!(%error, "audio output unavailable for feedback tone");
                }
            }
        }
        self.mark_playing(now, Duration::ZERO);
    }

    fn mark_playing(&mut self, now: Instant, duration: Duration) {
        let until = now + duration;
        self.playing_until = Some(self.playing_until.unwrap_or(until).max(until));
    }

    fn play(&mut self, sound: impl Source + Send + 'static, tone: Tone) -> bool {
        self.prepare(Instant::now());
        let Some(level) = feedback_volume() else {
            self.release_when_idle(false, Instant::now());
            return false;
        };
        let Some(opened) = self.sink.as_ref() else {
            return false;
        };
        let amplified = sound.amplify(level);
        let duration = amplified.total_duration().unwrap_or(Duration::ZERO);
        opened.sink.mixer().add(amplified);
        tracing::debug!(?tone, "playing feedback tone");
        self.mark_playing(Instant::now(), duration);
        true
    }
}

fn open_output() -> Result<Opened> {
    let mut last_error = eyre!("no audio output device is available");
    for device in crate::audio::default_output_candidates() {
        let failed = Arc::new(AtomicBool::new(false));
        let flag = failed.clone();
        let res = DeviceSinkBuilder::from_device(device).and_then(|builder| {
            builder
                .with_buffer_size(BufferSize::Fixed(OUTPUT_BUFFER_FRAMES))
                .with_error_callback(move |err: rodio::cpal::Error| {
                    if !matches!(
                        err.kind(),
                        rodio::cpal::ErrorKind::Xrun | rodio::cpal::ErrorKind::DeviceChanged
                    ) {
                        flag.store(true, Ordering::Release);
                    }
                })
                .open_stream()
        });
        match res {
            Ok(mut sink) => {
                sink.log_on_drop(false);
                return Ok(Opened { sink, failed });
            }
            Err(error) => {
                last_error = eyre!(error);
            }
        }
    }
    Err(last_error)
}
