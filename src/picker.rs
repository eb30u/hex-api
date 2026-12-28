use crate::{
    cloud::{Profile, Provider},
    config::Config,
};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Gap,
    Gemini,
    Telegram,
}

impl Engine {
    pub const ALL: [Self; 3] = [Self::Gap, Self::Gemini, Self::Telegram];

    pub fn profile(self, config: &Config) -> Result<Option<Profile>, String> {
        match self {
            Self::Telegram => Ok(None),
            Self::Gemini => gemini(config)
                .cloned()
                .map(|mut profile| {
                    profile.language = match config.live.language_codes.as_slice() {
                        [only] => only.clone(),
                        _ => String::new(),
                    };
                    Some(profile)
                })
                .ok_or_else(|| "Gemini is unavailable".into()),
            Self::Gap => {
                let lang = match config.tinyasr.language {
                    crate::local::Language::Auto => "",
                    crate::local::Language::Fa => "fa",
                    crate::local::Language::En => "en",
                };
                crate::gap::profile(lang).map(Some)
            }
        }
    }
}

fn gemini(config: &Config) -> Option<&Profile> {
    let saved = &config.cloud_stt;
    saved
        .profiles
        .iter()
        .filter(|p| p.provider == Provider::Gemini && p.validate().is_ok())
        .max_by_key(|p| Some(&p.id) == saved.selected.as_ref())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct View {
    pub selected: Engine,
    pub available: [bool; 3],
    pub active: bool,
}

// The hook and UI only exchange the provider, never credentials or audio.
#[derive(Clone)]
pub struct Picker(Arc<Mutex<View>>);

impl Default for Picker {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(View {
            selected: Engine::Telegram,
            available: [false, false, true],
            active: false,
        })))
    }
}

impl Picker {
    pub fn begin(&self, config: &Config) {
        let mut state = self.0.lock().unwrap();
        state.available = [crate::gap::enabled(), gemini(config).is_some(), true];
        let last = state.selected;
        if !state.enabled(last) {
            state.selected = Engine::Telegram;
        }
        state.active = true;
    }
    pub fn view(&self) -> View {
        *self.0.lock().unwrap()
    }
    pub fn select(&self, engine: Engine) {
        let mut s = self.0.lock().unwrap();
        if s.active && s.enabled(engine) {
            s.selected = engine;
        }
    }
    pub fn close(&self) -> Engine {
        let mut s = self.0.lock().unwrap();
        s.active = false;
        s.selected
    }
}

impl View {
    pub fn enabled(&self, engine: Engine) -> bool {
        self.available[engine as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_release_cannot_use_cloud_or_switch_late() {
        let mut cfg = Config::default();
        cfg.hotkey.picker = true;
        assert!(Engine::Gemini.profile(&cfg).is_err());
        cfg.cloud_stt.profiles.push(Profile {
            id: "demo".into(),
            name: "Demo".into(),
            provider: Provider::Gemini,
            endpoint: "https://example.org/v1".into(),
            model: "test-model".into(),
            language: String::new(),
            api_keys: vec!["example-key".into()],
        });
        let picker = Picker::default();
        picker.begin(&cfg);
        assert_eq!(picker.view().selected, Engine::Telegram);
        picker.select(Engine::Gemini);
        assert!(picker.close().profile(&cfg).unwrap().is_some());
        picker.begin(&cfg);
        assert_eq!(picker.view().selected, Engine::Gemini);
        picker.select(Engine::Telegram);
        assert!(picker.close().profile(&cfg).unwrap().is_none());
        picker.select(Engine::Gemini);
        assert_eq!(picker.view().selected, Engine::Telegram);
        cfg.cloud_stt.profiles.clear();
        picker.begin(&cfg);
        picker.select(Engine::Gemini);
        assert_eq!(picker.close(), Engine::Telegram);
    }
}
