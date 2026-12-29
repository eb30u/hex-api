use crate::cloud::CancelToken;
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::sync::{Arc, OnceLock, mpsc};
use tinyasr::{Files, Models, Transcription, lid};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub language: Language,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            language: Language::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Auto,
    Fa,
    En,
}

struct Engine {
    asr: Models,
    detector: lid::Model,
}

fn unpack(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    GzDecoder::new(bytes)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    Ok(data)
}

impl Engine {
    fn load() -> Result<Self, String> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let vad = unpack(include_bytes!(
            "../vendor/tinyasr/models/silero_vad.onnx.gz"
        ))?;
        let mut asr = Models::load(Files {
            asr: &unpack(include_bytes!("../vendor/tinyasr/models/en-fa.tzf.gz"))?,
            vad: &vad,
        })?;
        asr.set_threads(threads);
        let mut detector = lid::Model::from_bytes(&unpack(include_bytes!(
            "../vendor/tinyasr/models/tinylid.bin.gz"
        ))?)?;
        detector.set_vad(&vad)?;
        detector.set_threads(threads);
        Ok(Self { asr, detector })
    }
}

/// The runtime owns this only while Telegram is selected. Workers keep a clone
/// until in-flight inference is cancelled or complete.
#[derive(Clone, Default)]
pub struct Model(Arc<OnceLock<Result<Engine, String>>>);

impl Model {
    fn get(&self) -> Result<&Engine, String> {
        self.0
            .get_or_init(Engine::load)
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Engine {
    fn language(&self, samples: &[f32], language: Language) -> Option<String> {
        match language {
            Language::Fa => Some("fa".into()),
            Language::En => Some("en".into()),
            Language::Auto => self
                .detector
                .detect(samples, &["fa", "en"])
                .map(|(code, _)| code),
        }
    }
}

pub fn transcribe(
    model: &Model,
    samples: &[f32],
    language: Language,
    cancel: &CancelToken,
) -> Result<String, String> {
    if cancel.is_cancelled() {
        return Err("cancelled".into());
    }
    let engine = model.get()?;
    let mut result = String::new();
    let mut start = 0;
    let mut quiet = 0;
    // A long pause lets a bilingual speaker switch languages between phrases.
    if language == Language::Auto {
        for (index, frame) in samples.chunks(320).enumerate() {
            if frame.iter().map(|x| x * x).sum::<f32>() < 0.008 {
                quiet += 1;
            } else {
                let edge = index * 320;
                if quiet >= 23 && edge - start >= 24000 {
                    let end = edge - 320 * 10;
                    decode(engine, &samples[start..end], language, cancel, &mut result)?;
                    start = end;
                }
                quiet = 0;
            }
        }
    }
    decode(engine, &samples[start..], language, cancel, &mut result)?;
    Ok(result)
}

fn decode(
    engine: &Engine,
    samples: &[f32],
    language: Language,
    cancel: &CancelToken,
    text: &mut String,
) -> Result<(), String> {
    if samples.len() < 1600 || cancel.is_cancelled() {
        return Ok(());
    }
    let Some(code) = engine.language(samples, language) else {
        return Ok(());
    };
    tracing::info!(language = code, "TinyASR offline dictation");
    let mut decoder = Transcription::new(&engine.asr, &code, tinyasr::DEFAULT_BEAM)?;
    decoder.push(samples);
    decoder.finish();
    for words in decoder {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        append(text, &words);
    }
    Ok(())
}

fn append(text: &mut String, words: &[tinyasr::Word]) {
    for word in words {
        if !word.join && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
}

pub struct Preview {
    audio: mpsc::Sender<Vec<f32>>,
    stop: CancelToken,
}

impl Preview {
    pub fn start(model: Model, language: Language, text: mpsc::Sender<String>) -> Self {
        let (audio, rx) = mpsc::channel();
        let stop = CancelToken::default();
        let cancel = stop.clone();
        let _ = std::thread::Builder::new()
            .name("tinyasr-preview".into())
            .spawn(move || {
                if let Err(err) = preview(&model, language, rx, text, &cancel) {
                    tracing::warn!(%err, "TinyASR preview failed");
                }
            });
        Self { audio, stop }
    }

    pub fn push(&self, samples: &[f32]) {
        if !samples.is_empty() {
            let _ = self.audio.send(samples.to_vec());
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

fn preview(
    model: &Model,
    language: Language,
    audio: mpsc::Receiver<Vec<f32>>,
    text: mpsc::Sender<String>,
    cancel: &CancelToken,
) -> Result<(), String> {
    if cancel.is_cancelled() {
        return Ok(());
    }
    let engine = model.get()?;
    let mut initial = Vec::new();
    let mut next_detection = 16_000;
    let mut decoder = loop {
        let Ok(chunk) = audio.recv() else {
            return Ok(());
        };
        if cancel.is_cancelled() {
            return Ok(());
        }
        initial.extend(chunk);
        if matches!(language, Language::Auto) && initial.len() < next_detection {
            continue;
        }
        let probe = &initial[initial.len().saturating_sub(64_000)..];
        if let Some(code) = engine.language(probe, language) {
            break tinyasr::Session::new(&engine.asr, &code, tinyasr::Options::default())?;
        }
        next_detection = initial.len() + 12_800;
        // Drop old silence once the detector has considered it.
        if initial.len() > 64_000 {
            initial.drain(..initial.len() - 64_000);
            next_detection = initial.len() + 12_800;
        }
    };
    let mut committed = String::new();
    let mut shown = String::new();
    let mut update = |events| {
        for event in events {
            let line = match event {
                tinyasr::Event::Commit(words) => {
                    append(&mut committed, &words);
                    committed.clone()
                }
                tinyasr::Event::Partial { open, tail } => {
                    let mut line = committed.clone();
                    append(&mut line, &open);
                    append(&mut line, &tail);
                    line
                }
                _ => continue,
            };
            if line != shown {
                shown = line;
                let _ = text.send(shown.clone());
            }
        }
    };
    for chunk in initial.chunks(1600) {
        if cancel.is_cancelled() {
            return Ok(());
        }
        update(decoder.push(chunk));
    }
    while let Ok(chunk) = audio.recv() {
        if cancel.is_cancelled() {
            break;
        }
        update(decoder.push(&chunk));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    #[ignore = "samples process memory with a local 16 kHz f32le recording"]
    fn memory_probe() {
        use std::io::Write;
        let path = std::env::var_os("HEX_ASR_PROBE_PCM").unwrap();
        let data = std::fs::read(path).unwrap();
        let audio: Vec<_> = data
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let measure = |phase| {
            println!("PROBE {phase}");
            std::io::stdout().flush().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        measure("baseline");
        let model = Model::default();
        assert!(model.get().is_ok());
        measure("loaded");
        for _ in 0..8 {
            assert!(
                !transcribe(&model, &audio, Language::Auto, &CancelToken::default())
                    .unwrap()
                    .is_empty()
            );
        }
        measure("after");
        let lease = Arc::downgrade(&model.0);
        drop(model);
        assert!(lease.upgrade().is_none());
        measure("unloaded");
    }

    #[test]
    #[ignore = "requires local Persian and English 16 kHz f32le speech samples"]
    fn preview_publishes_both_languages_before_release() {
        for (fixture, expected) in [("ganji", "رنگین"), ("lessac", "rainbow")] {
            let file = std::fs::read(format!("../{fixture}.pcm")).unwrap();
            let audio: Vec<f32> = file
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let model = Model::default();
            let remaining = Arc::downgrade(&model.0);
            let (tx, rx) = mpsc::channel();
            let session = Preview::start(model.clone(), Language::Auto, tx);
            for chunk in audio.chunks(1600) {
                session.push(chunk);
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            loop {
                let line = rx
                    .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .unwrap();
                if line.to_lowercase().contains(expected) {
                    break;
                }
            }
            drop(session);
            drop(model);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while remaining.upgrade().is_some() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(remaining.upgrade().is_none());
        }
    }

    #[test]
    fn offline_without_keys() {
        let old: Config = serde_json::from_str("{}").unwrap();
        assert!(old.tinyasr.enabled);
        assert!(serde_json::from_str::<Settings>(r#"{"language":"de"}"#).is_err());
        let cfg: Config = serde_json::from_str(include_str!("../config.example.json")).unwrap();
        assert!(cfg.tinyasr.enabled && cfg.cloud_stt.profiles.is_empty());
        let model = Model::default();
        let token = CancelToken::default();
        let silence = vec![0.; 32000];
        assert!(
            transcribe(&model, &silence, cfg.tinyasr.language, &token)
                .unwrap()
                .is_empty()
        );
        token.cancel();
        assert!(transcribe(&model, &silence, Language::En, &token).is_err());
    }

    #[test]
    #[ignore = "requires local 16 kHz mono f32le speech fixtures"]
    fn bilingual() {
        let model = Model::default();
        for (name, lang) in [
            ("amir", Language::Fa),
            ("ganji", Language::Fa),
            ("lessac", Language::En),
            ("amy", Language::En),
        ] {
            let pcm = std::fs::read(format!("../{name}.pcm")).unwrap();
            let samples: Vec<f32> = pcm
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                .collect();
            let short = &samples[..48000];
            let short_text =
                transcribe(&model, short, Language::Auto, &CancelToken::default()).unwrap();
            println!("{name} short: {short_text}");
            assert!(!short_text.is_empty());
            let mut reference = String::new();
            for choice in [lang, Language::Auto] {
                let t = std::time::Instant::now();
                let text = transcribe(&model, &samples, choice, &CancelToken::default()).unwrap();
                println!(
                    "{name} {choice:?} {:.2}s {:?} {text}",
                    samples.len() as f32 / 16000.,
                    t.elapsed()
                );
                assert!(!text.is_empty());
                if matches!(choice, Language::Auto) {
                    assert_eq!(reference, text);
                }
                reference = text;
            }
        }
    }
}

#[test]
#[ignore = "requires Persian and English PCM fixtures"]
fn mixed_dictation() {
    let mut samples = Vec::new();
    for file in ["ganji", "lessac"] {
        let bytes = std::fs::read(format!("../{file}.pcm")).unwrap();
        samples.extend(
            bytes
                .chunks_exact(4)
                .map(|p| f32::from_le_bytes(p.try_into().unwrap())),
        );
        samples.extend(vec![0.; 12000]);
    }
    let text = transcribe(
        &Model::default(),
        &samples,
        Language::Auto,
        &CancelToken::default(),
    )
    .unwrap();
    assert!(text.contains("رنگین") && text.to_lowercase().contains("rainbow"));
}
