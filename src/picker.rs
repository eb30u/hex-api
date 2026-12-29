use crate::{
    cloud::{Profile, Provider},
    config::Config,
};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    Gap,
    Gemini,
    #[default]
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
pub struct Picker {
    state: Arc<Mutex<View>>,
    preference: Option<PathBuf>,
}

impl Default for Picker {
    fn default() -> Self {
        Self::restore(None)
    }
}

impl Picker {
    pub fn for_user(config: &Config) -> Self {
        let path = dirs::data_local_dir().map(|dir| dir.join("Hex API/last-model.json"));
        let picker = Self::restore(path);
        picker.refresh(config, false);
        picker
    }

    fn restore(preference: Option<PathBuf>) -> Self {
        let selected = preference
            .as_ref()
            .and_then(|path| fs::read(path).ok())
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            state: Arc::new(Mutex::new(View {
                selected,
                available: [false, false, true],
                active: false,
            })),
            preference,
        }
    }

    fn save(&self, engine: Engine) -> std::io::Result<()> {
        let Some(path) = &self.preference else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&engine)?)?;
        fs::rename(tmp, path)
    }

    pub fn begin(&self, config: &Config) {
        self.refresh(config, true);
    }

    fn refresh(&self, config: &Config, active: bool) {
        let mut state = self.state.lock().unwrap();
        state.available = [crate::gap::enabled(), gemini(config).is_some(), true];
        let last = state.selected;
        if !state.enabled(last) {
            state.selected = Engine::Telegram;
        }
        state.active = active;
    }
    pub fn view(&self) -> View {
        *self.state.lock().unwrap()
    }
    pub fn select(&self, engine: Engine) {
        let mut s = self.state.lock().unwrap();
        if s.active && s.enabled(engine) {
            s.selected = engine;
            if let Err(err) = self.save(engine) {
                tracing::warn!(%err, "could not remember speech model");
            }
        }
    }
    pub fn close(&self) -> Engine {
        let mut s = self.state.lock().unwrap();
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
    fn remember_explicit_choices_across_restarts() {
        let dir = std::env::temp_dir().join(format!("hex-model-test-{}", std::process::id()));
        let path = dir.join("model.json");
        let restart = || Picker::restore(Some(path.clone()));
        let mut picker = restart();
        for engine in [
            Engine::Gemini,
            Engine::Gap,
            Engine::Telegram,
            Engine::Gemini,
        ] {
            picker.begin(&Config::default());
            picker.state.lock().unwrap().available = [true; 3];
            picker.select(engine);
            picker.close();
            picker = restart();
            assert_eq!(picker.view().selected, engine);
        }
        picker.begin(&Config::default());
        assert_eq!(picker.view().selected, Engine::Telegram);
        picker.select(Engine::Gemini);
        assert_eq!(picker.view().selected, Engine::Telegram);
        fs::write(&path, "invalid").unwrap();
        assert_eq!(restart().view().selected, Engine::Telegram);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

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
