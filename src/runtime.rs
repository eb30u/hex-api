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
use crate::{dictation, local, picker};

const MAX_RECORDING_SAMPLES: usize = 16_000 * 60 * 5;
const POST_RELEASE_TAIL: Duration = Duration::from_millis(60);
const CONFIG_POLL_INTERVAL: Duration = Duration::from_secs(2);
const LIVE_START_GRACE: Duration = Duration::from_millis(45);
const PICKER_LIVE_GRACE: Duration = Duration::from_millis(750);

struct RecordingSession {
    translate: bool,
    recover: bool,
    dictionary: dictation::Dictionary,
    picker: Option<picker::Picker>,
    route: Option<picker::Engine>,
    local_model: Option<local::Model>,
    local_preview: Option<local::Preview>,
    cloud_cancel: CancelToken,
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
    fn update_route(
        &mut self,
        selected: Option<picker::Engine>,
        config: &Config,
        cached: &mut Option<local::Model>,
        interim_rx: &mut mpsc::Receiver<String>,
        live_text: &LiveTextSender,
    ) -> Result<(), String> {
        let changed = self.route != selected;
        let switched = changed && self.route.is_some();
        if changed {
            if switched {
                self.cloud_cancel.cancel();
                if let Some(live) = self.live.take() {
                    live.cancel();
                }
                self.local_preview = None;
                self.local_model = None;
                self.samples.clear();
                while self.capture.chunks.try_recv().is_ok() {}
                self.resampler = StreamingResampler::new(self.capture.sample_rate)
                    .map_err(|e| format!("{e:#}"))?;
                let (tx, rx) = mpsc::channel();
                self.interim_out = tx;
                *interim_rx = rx;
                live_text.show("");
            }
            self.route = selected;
            self.started_at = Instant::now();
            self.cloud_cancel = CancelToken::default();
            self.live_attempted = false;
        }
        let is_local = selected.map_or(config.tinyasr.enabled, |engine| {
            engine == picker::Engine::Telegram
        });
        if is_local {
            let start = cached.is_some()
                || switched
                || !audio::should_discard(
                    &self.samples[self.samples.len().saturating_sub(8_000)..],
                );
            if self.local_preview.is_none() && start {
                let model = cached.get_or_insert_with(local::Model::default).clone();
                self.local_model = Some(model.clone());
                self.local_preview = Some(local::Preview::start(
                    model,
                    config.tinyasr.language,
                    self.interim_out.clone(),
                ));
                if let Some(preview) = &self.local_preview {
                    preview.push(&self.samples);
                }
            }
        } else {
            *cached = None;
        }
        Ok(())
    }

    fn maybe_start_live(&mut self, config: &Config) {
        let delay = if self.picker.is_some() {
            PICKER_LIVE_GRACE
        } else {
            LIVE_START_GRACE
        };
        if self.live_attempted || self.started_at.elapsed() < delay {
            return;
        }
        self.live_attempted = true;
        if !config.live.enabled {
            return;
        }
        let profile = match self.route {
            Some(picker::Engine::Gemini) => picker::Engine::Gemini.profile(config).ok().flatten(),
            Some(_) => None,
            None if !config.tinyasr.enabled => config.active_profile().ok(),
            None => None,
        };
        let Some(profile) = profile.filter(|p| p.provider == Provider::Gemini) else {
            return;
        };
        let session = LiveSession::start(
            profile,
            config.live.clone(),
            config.proxy.clone(),
            self.cloud_cancel.clone(),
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
            if let Some(preview) = &self.local_preview {
                preview.push(slice);
            }
        }
    }

    fn cancel(mut self) {
        self.cloud_cancel.cancel();
        if let Some(picker) = self.picker.take() {
            picker.close();
        }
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
    sound::configure(
        config.sound.enabled,
        config.sound.theme,
        config.sound.volume,
    );
    let _ = thread::Builder::new().name("audio-init".into()).spawn(|| {
        if let Err(err) = sound::preload() {
            tracing::warn!(%err, "failed to preload feedback sounds");
        }
    });
    audio::init_endpoint_watcher();

    if !config.tinyasr.enabled
        && let Err(err) = config.active_profile()
    {
        tracing::warn!(%err, "no active API speech profile configured yet; edit config.json");
    }

    let mut monitor = match HotkeyMonitor::start(&config.hotkey) {
        Ok(m) => m,
        Err(err) => {
            tracing::error!(%err, "failed to install Windows hotkey hook");
            return;
        }
    };

    let picker = picker::Picker::for_user(&config);
    let selected = picker.view().selected;
    tracing::info!(
        selected = ?selected,
        trigger = ?config.hotkey.trigger,
        alt = ?config.hotkey.alt,
        mode = ?config.hotkey.mode,
        sound_theme = ?config.sound.theme,
        hud_position = ?config.hud.position,
        tinyasr = selected == picker::Engine::Telegram,
        live_enabled = selected == picker::Engine::Gemini && config.live.enabled,
        live_model = %config.live.model,
        live_mode = ?config.live.mode,
        proxy_mode = ?config.proxy.mode,
        proxy_require = config.proxy.require,
        "hex-api dictation listener ready"
    );

    let config_path = Config::resolve_path();
    let mut config_mtime = std::fs::metadata(&config_path)
        .and_then(|m| m.modified())
        .ok();
    let mut last_config_check = Instant::now();

    audio::warm_device(config.audio.device.clone());
    let mut recording: Option<RecordingSession> = None;
    let mut cached_model = None;
    let mut next_job_id: u64 = 1;
    let cancel = CancelToken::default();
    // Each Live session publishes its interim lines here; the runtime hands them
    // to the live-text plate, so the words appear while the user still speaks.
    let mut interim_rx = mpsc::channel::<String>().1;

    while !shutdown.load(Ordering::Acquire) {
        while let Ok(words) = interim_rx.try_recv() {
            if let Some(session) = &recording {
                let line = session.dictionary.apply(&words);
                if session.translate {
                    live_text.show(&format!("EN · {line}"));
                } else {
                    live_text.show(&line);
                }
            }
        }

        if recording.is_none() && last_config_check.elapsed() >= CONFIG_POLL_INTERVAL {
            last_config_check = Instant::now();
            let new_mtime = std::fs::metadata(&config_path)
                .and_then(|m| m.modified())
                .ok();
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

                        if reloaded.hotkey != config.hotkey {
                            drop(monitor);
                            monitor = match HotkeyMonitor::start(&reloaded.hotkey) {
                                Ok(m) => m,
                                Err(err) => {
                                    tracing::error!(%err, "failed to reload hotkey hook");
                                    return;
                                }
                            };
                        }
                        if config.audio.device != reloaded.audio.device {
                            audio::warm_device(reloaded.audio.device.clone());
                        }
                        if reloaded.tinyasr.language != config.tinyasr.language
                            || !reloaded.tinyasr.enabled
                        {
                            cached_model = None;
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
            let selected = session.picker.as_ref().map(|p| p.view().selected);
            let result = if session.recover {
                while session.capture.chunks.try_recv().is_ok() {}
                Ok(())
            } else {
                session
                    .update_route(
                        selected,
                        &config,
                        &mut cached_model,
                        &mut interim_rx,
                        &live_text,
                    )
                    .and_then(|()| {
                        session.maybe_start_live(&config);
                        session.drain_chunks(&hud)
                    })
            };
            if let Err(err) = result {
                tracing::error!(%err, "microphone capture stream failed");
                if let Some(failed) = recording.take() {
                    failed.cancel();
                }
                sound::retract_start();
                sound::play(Tone::Error);
                live_text.end();
                hud.send(HudEvent::Failed);
                continue;
            }
        }

        let wait = if recording.is_some() {
            Duration::from_millis(10)
        } else {
            Duration::from_millis(500)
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
            continue;
        };

        match event {
            HotkeyEvent::Translate => {
                if let Some(session) = &mut recording {
                    let offline = session.picker.as_ref().map(|p| p.view().selected)
                        == Some(picker::Engine::Telegram);
                    if offline || picker::Engine::Gemini.profile(&config).is_ok() {
                        session.translate = !session.translate;
                        live_text.show(if session.translate && offline {
                            "EN · ترجمهٔ آفلاین"
                        } else if session.translate {
                            "EN · ترجمه به انگلیسی"
                        } else {
                            "دیکته"
                        });
                    } else {
                        live_text.show("برای ترجمه کلید Gemini لازم است");
                    }
                }
            }
            HotkeyEvent::Recover => {
                if let Some(session) = recording.as_mut() {
                    session.recover = true;
                    session.cloud_cancel.cancel();
                    if let Some(live) = session.live.take() {
                        live.cancel();
                    }
                    session.local_preview = None;
                    session.live_attempted = true;
                    session.interim_out = mpsc::channel().0;
                    interim_rx = mpsc::channel().1;
                    live_text.show("بازیابی محلی · کلیدها را رها کنید");
                }
            }
            HotkeyEvent::Select(engine) => {
                if let Some(session) = &recording
                    && let Some(menu) = &session.picker
                {
                    menu.select(engine);
                }
            }
            HotkeyEvent::Start => {
                tracing::info!("dictation hotkey start");
                if recording.is_some() {
                    continue;
                }
                let return_to = CaptureWindow::read();
                // Drop any interim line a previous dictation left in flight, then
                // start the plate empty so it only ever shows this recording.
                let (interim_tx, next_rx) = mpsc::channel();
                interim_rx = next_rx;
                live_text.begin();
                sound::play_provisional_start();
                match start_recording(config.audio.device.as_deref(), return_to, interim_tx) {
                    Ok(mut session) => {
                        if config.hotkey.picker {
                            picker.begin(&config);
                            session.picker = Some(picker.clone());
                            hud.picker(picker.clone());
                        }
                        hud.send(HudEvent::Started);
                        recording = Some(session);
                    }
                    Err(err) => {
                        tracing::error!(%err, "failed to open microphone");
                        sound::retract_start();
                        sound::play(Tone::Error);
                        live_text.end();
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
                if config.hotkey.picker && picker.view().selected != picker::Engine::Telegram {
                    cached_model = None;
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
                    if config.hotkey.picker && picker.view().selected != picker::Engine::Telegram {
                        cached_model = None;
                    }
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
    let at = Instant::now();
    let capture = audio::open_microphone(preferred_device).map_err(|e| format!("{e:#}"))?;
    tracing::info!(
        elapsed_ms = at.elapsed().as_millis() as u64,
        "microphone ready"
    );
    let resampler = StreamingResampler::new(capture.sample_rate).map_err(|e| format!("{e:#}"))?;
    tracing::debug!(
        device = %capture.device_name,
        rate = capture.sample_rate,
        "recording started"
    );
    Ok(RecordingSession {
        translate: false,
        recover: false,
        dictionary: dictation::Dictionary::load(),
        picker: None,
        route: None,
        local_model: None,
        local_preview: None,
        cloud_cancel: CancelToken::default(),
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
    let selected = session.picker.as_ref().map(|p| p.close());
    let dictionary = session.dictionary.clone();
    if session.recover {
        let target = session.return_to;
        session.cancel();
        let job_id = *next_job_id;
        *next_job_id += 1;
        hud.send(HudEvent::Submitted { job_id });
        let hud = hud.clone();
        let paste = config.paste.clone();
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let result = dictation::retry(|audio| {
                let text = local::transcribe(
                    &local::Model::default(),
                    audio,
                    local::Language::Auto,
                    &cancel,
                )?;
                if text.trim().is_empty() || cancel.is_cancelled() {
                    return Err("No speech recovered".into());
                }
                WindowsPaster::new()
                    .and_then(|mut p| p.deliver(&dictionary.apply(&text), target, &paste))
                    .map_err(|_| "Recovery paste failed".to_owned())
            });
            if result.is_ok() {
                hud.send(HudEvent::JobCompleted { job_id });
            } else {
                sound::play(Tone::Error);
                hud.send(HudEvent::JobFailed { job_id });
            }
        });
        return;
    }
    let offline = session.translate && selected == Some(picker::Engine::Telegram);
    let translation = (session.translate && !offline)
        .then(|| picker::Engine::Gemini.profile(config));
    if selected != session.route {
        session.cancel();
        hud.send(HudEvent::Discarded);
        return;
    }
    let model = session.local_model.clone();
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

    let local = config.tinyasr;
    let route = match selected {
        Some(engine) => engine.profile(config),
        None if local.enabled => Ok(None),
        None => config.active_profile().map(Some),
    };
    let profile = match route {
        Ok(p) => p,
        Err(err) => {
            dictation::keep(&samples);
            tracing::error!(%err, "cannot transcribe without an API profile");
            if let Some(live) = live {
                live.cancel();
            }
            sound::play(Tone::Error);
            live_text.end();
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
            let samples = std::sync::Arc::new(samples);
            let outcome = if let Some(profile) = profile {
                let was_live = live.is_some();
                let enabled = selected.is_none()
                    && profile.provider == Provider::Gemini
                    && fallback_to_rest
                    && crate::gap::enabled();
                let primary = {
                    let p = profile.clone();
                    let proxy = proxy_cfg.clone();
                    let token = cancel.clone();
                    let audio = samples.clone();
                    move || match live {
                        Some(session) => {
                            let text = session.finish()?;
                            if !text.trim().is_empty() {
                                tracing::info!(
                                    job_id,
                                    audio_ms,
                                    finish_ms = started.elapsed().as_millis(),
                                    chars = text.chars().count(),
                                    "Gemini Live transcription succeeded"
                                );
                            }
                            if text.trim().is_empty() {
                                Err("Gemini Live returned no text".into())
                            } else {
                                Ok(text)
                            }
                        }
                        None => cloud::transcribe(&p, &audio, &proxy, &token),
                    }
                };
                let outcome = if enabled {
                    let proxy = proxy_cfg.clone();
                    let token = cancel.clone();
                    let audio = samples.clone();
                    let lang = profile.language.clone();
                    let backup = move || {
                        let p = crate::gap::profile(&lang)?;
                        let t = Instant::now();
                        let result = cloud::transcribe(&p, &audio, &proxy, &token);
                        tracing::info!(
                            job_id,
                            elapsed_ms = t.elapsed().as_millis(),
                            success = result.is_ok(),
                            "GapGPT Whisper request finished"
                        );
                        result
                    };
                    crate::gap::choose(
                        primary,
                        backup,
                        &cancel,
                        crate::gap::SWITCH,
                        Duration::from_secs(13 + audio_ms / 10_000),
                    )
                } else {
                    primary()
                };
                if cancel.is_cancelled() {
                    return;
                }
                match outcome {
                    Err(_) if was_live && fallback_to_rest => {
                        tracing::warn!(
                            job_id,
                            "No transcript available; trying original Gemini REST fallback"
                        );
                        cloud::transcribe(&profile, &samples, &proxy_cfg, &cancel)
                    }
                    other => other,
                }
            } else {
                local::transcribe(
                    &model.unwrap_or_default(),
                    &samples,
                    local.language,
                    &cancel,
                )
            };
            if cancel.is_cancelled() {
                return;
            }
            let outcome = outcome.and_then(|text| {
                let clean = dictionary.apply(&text);
                if clean.trim().is_empty() {
                    return Err("No transcript".into());
                }
                if offline {
                    return crate::offline::translate(&clean, &cancel);
                }
                if let Some(profile) = translation {
                    let profile = profile?.ok_or("Missing translation profile")?;
                    return cloud::translate(profile, &clean, &proxy_cfg, &cancel);
                }
                Ok(clean)
            });
            if cancel.is_cancelled() {
                return;
            }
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
                        dictation::keep(&samples);
                        hud.send(HudEvent::JobFailed { job_id });
                        return;
                    }
                    match WindowsPaster::new()
                        .and_then(|mut p| p.deliver(&text, return_to, &paste_cfg))
                    {
                        Ok(()) => {
                            hud.send(HudEvent::JobCompleted { job_id });
                        }
                        Err(err) => {
                            dictation::keep(&samples);
                            tracing::error!(job_id, %err, "failed to paste transcript");
                            sound::play(Tone::Error);
                            hud.send(HudEvent::JobFailed { job_id });
                        }
                    }
                }
                Err(err) => {
                    dictation::keep(&samples);
                    tracing::error!(job_id, %err, "transcription failed");
                    sound::play(Tone::Error);
                    hud.send(HudEvent::JobFailed { job_id });
                }
            }
        });
}
