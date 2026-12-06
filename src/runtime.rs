//! Core dictation runtime: Alt hotkey -> thock sound -> HUD + mic capture -> Live/API STT -> paste.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::audio::{self, ActiveCapture, StreamingResampler};
use crate::cloud::{self, CancelToken, Provider};
use crate::config::Config;
use crate::hud::live_text::LiveTextSender;
use crate::hud::{HudEvent, HudSender};
use crate::live::LiveSession;
use crate::sound::{self, Tone};
use crate::win::hotkey::{HotkeyEvent, HotkeyMonitor};
use crate::win::paste::{CaptureWindow, WindowsPaster};

const MAX_RECORDING_SAMPLES: usize = 16_000 * 60 * 5;
const POST_RELEASE_TAIL: Duration = Duration::from_millis(60);
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(250);
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(2);
const LIVE_START_GRACE: Duration = Duration::from_millis(45);

struct RecordingSession {
    capture: ActiveCapture,
    resampler: StreamingResampler,
    samples: Vec<f32>,
    return_to: Option<CaptureWindow>,
    started_at: Instant,
    live: Option<LiveSession>,
    live_attempted: bool,
    /// Where the Live session publishes each interim line it hears.
    interim_out: mpsc::Sender<String>,
}

impl RecordingSession {
    fn maybe_start_live(&mut self, config: &Config, cancel: &CancelToken) {
        if self.live_attempted || self.started_at.elapsed() < LIVE_START_GRACE {
            return;
        }
        self.live_attempted = true;
        if !config.live.enabled {
            return;
        }
        let Ok(profile) = config.active_profile() else {
            return;
        };
        if profile.provider != Provider::Gemini {
            return;
        }
        let session = LiveSession::start(
            profile,
            config.live.clone(),
            config.proxy.clone(),
            cancel.clone(),
            Some(self.interim_out.clone()),
        );
        if !self.samples.is_empty() {
            session.push_audio(&self.samples);
        }
        self.live = Some(session);
    }

    fn drain_chunks(&mut self, hud: &HudSender) -> Result<(), String> {
        while let Ok(chunk) = self.capture.chunks.try_recv() {
            hud.meter(&chunk);
            let resampled = self.resampler.push(&chunk);
            self.push_samples(&resampled);
        }
        if let Ok(err) = self.capture.errors.try_recv() {
            return Err(err);
        }
        Ok(())
    }

    fn push_samples(&mut self, chunk: &[f32]) {
        let remaining = MAX_RECORDING_SAMPLES.saturating_sub(self.samples.len());
        if remaining > 0 {
            let take = chunk.len().min(remaining);
            let slice = &chunk[..take];
            self.samples.extend_from_slice(slice);
            if let Some(live) = &self.live {
                live.push_audio(slice);
            }
        }
    }

    fn cancel(mut self) {
        if let Some(live) = self.live.take() {
            live.cancel();
        }
    }

    fn finish(mut self, hud: &HudSender) -> (Vec<f32>, Option<LiveSession>) {
        let tail_until = Instant::now() + POST_RELEASE_TAIL;
        while Instant::now() < tail_until {
            while let Ok(chunk) = self.capture.chunks.try_recv() {
                hud.meter(&chunk);
                let resampled = self.resampler.push(&chunk);
                self.push_samples(&resampled);
            }
            thread::sleep(Duration::from_millis(10));
        }
        let Self {
            capture,
            resampler,
            mut samples,
            live,
            ..
        } = self;
        drop(capture);
        let flushed = resampler.finish();
        let remaining = MAX_RECORDING_SAMPLES.saturating_sub(samples.len());
        if remaining > 0 {
            let take = flushed.len().min(remaining);
            let slice = &flushed[..take];
            samples.extend_from_slice(slice);
            if let Some(live_ref) = &live {
                live_ref.push_audio(slice);
            }
        }
        (samples, live)
    }
}

pub fn run(
    mut config: Config,
    hud: HudSender,
    live_text: LiveTextSender,
    shutdown: &'static AtomicBool,
) {
    sound::configure(config.sound.enabled, config.sound.theme, config.sound.volume);
    if let Err(err) = sound::preload() {
        tracing::warn!(%err, "failed to preload feedback sounds");
    }
    audio::init_endpoint_watcher();

    if let Err(err) = config.active_profile() {
        tracing::warn!(%err, "no active API speech profile configured yet; edit config.json");
    }

    let mut monitor = match HotkeyMonitor::start(config.hotkey.alt, config.hotkey.mode) {
        Ok(m) => m,
        Err(err) => {
            tracing::error!(%err, "failed to install Windows Alt hotkey hook");
            return;
        }
    };

    tracing::info!(
        alt = ?config.hotkey.alt,
        mode = ?config.hotkey.mode,
        sound_theme = ?config.sound.theme,
        hud_position = ?config.hud.position,
        live_enabled = config.live.enabled,
        live_model = %config.live.model,
        live_mode = ?config.live.mode,
        proxy_mode = ?config.proxy.mode,
        proxy_require = config.proxy.require,
        "hex-api dictation listener ready"
    );

    let config_path = Config::resolve_path();
    let mut config_mtime = std::fs::metadata(&config_path).and_then(|m| m.modified()).ok();
    let mut last_config_check = Instant::now();

    let mut recording: Option<RecordingSession> = None;
    let mut next_job_id: u64 = 1;
    let mut last_watch = Instant::now();
    let cancel = CancelToken::default();
    // Each Live session publishes its interim lines here; the runtime hands them
    // to the live-text plate, so the words appear while the user still speaks.
    let (interim_tx, interim_rx) = mpsc::channel::<String>();

    while !shutdown.load(Ordering::Acquire) {
        while let Ok(words) = interim_rx.try_recv() {
            live_text.show(&words);
        }

        if last_watch.elapsed() >= WATCH_POLL_INTERVAL {
            hud.poll_watch();
            last_watch = Instant::now();
        }

        if recording.is_none() && last_config_check.elapsed() >= CONFIG_POLL_INTERVAL {
            last_config_check = Instant::now();
            let new_mtime = std::fs::metadata(&config_path).and_then(|m| m.modified()).ok();
            if new_mtime != config_mtime {
                config_mtime = new_mtime;
                match Config::load() {
                    Ok(reloaded) => {
                        sound::configure(
                            reloaded.sound.enabled,
                            reloaded.sound.theme,
                            reloaded.sound.volume,
                        );
                        hud.set_position(reloaded.hud.position);
                        live_text.set_position(reloaded.hud.position);
                        if reloaded.hotkey != config.hotkey {
                            drop(monitor);
                            monitor = match HotkeyMonitor::start(
                                reloaded.hotkey.alt,
                                reloaded.hotkey.mode,
                            ) {
                                Ok(m) => m,
                                Err(err) => {
                                    tracing::error!(%err, "failed to reload Alt hotkey hook");
                                    return;
                                }
                            };
                        }
                        config = reloaded;
                        tracing::info!("reloaded config.json");
                    }
                    Err(err) => {
                        tracing::warn!(%err, "ignored invalid config.json reload");
                    }
                }
            }
        }

        if let Some(session) = recording.as_mut() {
            session.maybe_start_live(&config, &cancel);
            if let Err(err) = session.drain_chunks(&hud) {
                tracing::error!(%err, "microphone capture stream failed");
                if let Some(failed) = recording.take() {
                    failed.cancel();
                }
                live_text.end();
                sound::retract_start();
                sound::play(Tone::Error);
                hud.send(HudEvent::Failed);
                continue;
            }
        }

        let wait = if recording.is_some() {
            Duration::from_millis(10)
        } else {
            Duration::from_millis(40)
        };

        let event = match monitor.receiver().recv_timeout(wait) {
            Ok(ev) => Some(ev),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        let Some(event) = event else {
            if let Some(session) = recording.as_ref()
                && session.samples.len() >= MAX_RECORDING_SAMPLES
            {
                tracing::info!("reached 5-minute API recording limit; submitting automatically");
                let session = recording.take().unwrap();
                submit_recording(session, &config, &hud, &live_text, &mut next_job_id, &cancel);
                live_text.end();
            }
            continue;
        };

        match event {
            HotkeyEvent::Start => {
                tracing::info!("dictation hotkey start");
                if recording.is_some() {
                    continue;
                }
                let return_to = CaptureWindow::read();
                // Drop any interim line a previous dictation left in flight, then
                // start the plate empty so it only ever shows this recording.
                while interim_rx.try_recv().is_ok() {}
                live_text.begin();
                sound::play_provisional_start();
                match start_recording(
                    config.audio.device.as_deref(),
                    return_to,
                    interim_tx.clone(),
                ) {
                    Ok(session) => {
                        hud.send(HudEvent::Started);
                        recording = Some(session);
                    }
                    Err(err) => {
                        tracing::error!(%err, "failed to open microphone");
                        live_text.end();
                        sound::retract_start();
                        sound::play(Tone::Error);
                        hud.send(HudEvent::Failed);
                    }
                }
            }
            HotkeyEvent::Cancel => {
                tracing::info!("dictation hotkey cancel");
                live_text.end();
                if let Some(session) = recording.take() {
                    session.cancel();
                    sound::retract_start();
                    hud.send(HudEvent::Cancelled);
                }
            }
            HotkeyEvent::Stop => {
                tracing::info!("dictation hotkey stop");
                if let Some(session) = recording.take() {
                    submit_recording(
                        session,
                        &config,
                        &hud,
                        &live_text,
                        &mut next_job_id,
                        &cancel,
                    );
                    live_text.end();
                }
            }
        }
    }

    cancel.cancel();
    if let Some(session) = recording.take() {
        session.cancel();
    }
    drop(monitor);
    tracing::info!("hex-api runtime stopped");
}

fn start_recording(
    preferred_device: Option<&str>,
    return_to: Option<CaptureWindow>,
    interim_out: mpsc::Sender<String>,
) -> Result<RecordingSession, String> {
    let capture = audio::open_microphone(preferred_device).map_err(|e| format!("{e:#}"))?;
    let resampler = StreamingResampler::new(capture.sample_rate).map_err(|e| format!("{e:#}"))?;
    tracing::debug!(
        device = %capture.device_name,
        rate = capture.sample_rate,
        "recording started"
    );
    Ok(RecordingSession {
        capture,
        resampler,
        samples: Vec::with_capacity(16_000 * 10),
        return_to,
        started_at: Instant::now(),
        live: None,
        live_attempted: false,
        interim_out,
    })
}

fn submit_recording(
    session: RecordingSession,
    config: &Config,
    hud: &HudSender,
    live_text: &LiveTextSender,
    next_job_id: &mut u64,
    cancel: &CancelToken,
) {
    let return_to = session.return_to;
    let (samples, live) = session.finish(hud);
    if audio::should_discard(&samples) {
        tracing::debug!(samples = samples.len(), "discarded short or silent clip");
        live_text.end();
        if let Some(live) = live {
            live.cancel();
        }
        sound::retract_start();
        hud.send(HudEvent::Discarded);
        return;
    }

    let profile = match config.active_profile() {
        Ok(p) => p,
        Err(err) => {
            tracing::error!(%err, "cannot transcribe without an API profile");
            if let Some(live) = live {
                live.cancel();
            }
            sound::play(Tone::Error);
            hud.send(HudEvent::Failed);
            return;
        }
    };

    sound::play(Tone::DictationStop);
    let job_id = *next_job_id;
    *next_job_id += 1;
    hud.send(HudEvent::Submitted { job_id });

    let hud = hud.clone();
    let paste_cfg = config.paste.clone();
    let proxy_cfg = config.proxy.clone();
    let fallback_to_rest = config.live.fallback_to_rest;
    let cancel = cancel.clone();
    let audio_ms = samples.len() as u64 * 1000 / u64::from(audio::TARGET_SAMPLE_RATE);

    let _ = thread::Builder::new()
        .name(format!("hex-stt-{job_id}"))
        .spawn(move || {
            let started = Instant::now();
            let outcome = match live {
                Some(live_session) => match live_session.finish() {
                    Ok(text) => {
                        tracing::info!(
                            job_id,
                            audio_ms,
                            finish_ms = started.elapsed().as_millis(),
                            chars = text.chars().count(),
                            "Gemini Live transcription succeeded"
                        );
                        Ok(text)
                    }
                    Err(live_err) if fallback_to_rest && !cancel.is_cancelled() => {
                        tracing::warn!(
                            job_id,
                            %live_err,
                            "Gemini Live failed; falling back to REST generateContent"
                        );
                        cloud::transcribe(&profile, &samples, &proxy_cfg, &cancel)
                    }
                    Err(live_err) => Err(live_err),
                },
                None => cloud::transcribe(&profile, &samples, &proxy_cfg, &cancel),
            };

            match outcome {
                Ok(text) => {
                    tracing::info!(
                        job_id,
                        audio_ms,
                        total_ms = started.elapsed().as_millis(),
                        chars = text.chars().count(),
                        "transcription completed"
                    );
                    if text.trim().is_empty() {
                        hud.send(HudEvent::JobCompleted { job_id });
                        return;
                    }
                    match WindowsPaster::new()
                        .and_then(|mut p| p.deliver(&text, return_to, &paste_cfg))
                    {
                        Ok(()) => {
                            hud.send(HudEvent::JobCompleted { job_id });
                        }
                        Err(err) => {
                            tracing::error!(job_id, %err, "failed to paste transcript");
                            sound::play(Tone::Error);
                            hud.send(HudEvent::JobFailed { job_id });
                        }
                    }
                }
                Err(err) => {
                    tracing::error!(job_id, %err, "transcription failed");
                    sound::play(Tone::Error);
                    hud.send(HudEvent::JobFailed { job_id });
                }
            }
        });
}
