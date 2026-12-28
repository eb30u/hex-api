use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, WrapErr};
use serde::{Deserialize, Serialize};

use crate::cloud;
use crate::proxy::ProxyConfig;

/// Which key or modifier chord activates dictation.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyTrigger {
    /// Hold or tap Ctrl + Win (either side).
    #[default]
    CtrlWin,
    /// Hold or tap Alt (side selected by `hotkey.alt`).
    Alt,
}

/// Hotkey side for the Alt key when `hotkey.trigger` is `"alt"`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AltSide {
    #[default]
    Left,
    Right,
    Both,
}

/// How the Alt key triggers dictation.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyMode {
    /// Hold Alt to dictate, release to stop. Double-tapping Alt quickly locks hands-free mode.
    #[default]
    HoldOrDoubleTap,
    /// Hold Alt to dictate, release to stop (no double-tap lock).
    Hold,
    /// Press Alt once to start, press Alt again to stop.
    Toggle,
}

/// Keyboard feedback sound theme.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum SoundTheme {
    /// Deep, creamy mechanical keyboard key thock.
    #[default]
    Thock = 0,
    /// Mechanical key clicks.
    Click = 1,
    /// Two clicks to start, a swish to stop.
    Classic = 2,
}

/// Where the floating Dot-scope listening HUD appears.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HudPosition {
    #[default]
    Top,
    Bottom,
    Hidden,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct HotkeyConfig {
    #[serde(skip)]
    pub picker: bool,
    pub trigger: HotkeyTrigger,
    pub alt: AltSide,
    pub mode: HotkeyMode,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            picker: false,
            trigger: HotkeyTrigger::CtrlWin,
            alt: AltSide::Left,
            mode: HotkeyMode::HoldOrDoubleTap,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct SoundConfig {
    pub enabled: bool,
    pub theme: SoundTheme,
    pub volume: f32,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            theme: SoundTheme::Thock,
            volume: 0.5,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct HudConfig {
    pub position: HudPosition,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Specific microphone device name, or `null` for the Windows default input.
    pub device: Option<String>,
    /// Close the microphone stream while idle (recommended).
    pub release_when_idle: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            device: None,
            release_when_idle: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PasteConfig {
    /// Send Ctrl+Shift+V instead of Ctrl+V (automatically used for terminals too).
    pub terminal_shift: bool,
    /// Copy the transcript to the clipboard without pasting.
    pub copy_only: bool,
    /// Keep the pasted transcript on the clipboard instead of restoring the previous clipboard.
    pub keep_on_clipboard: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LiveTranscriptionMode {
    #[default]
    Smart,
    Verbatim,
}

impl LiveTranscriptionMode {
    pub fn as_wire_str(self) -> &'static str {
        match self {
            Self::Smart => "SMART",
            Self::Verbatim => "VERBATIM",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct LiveConfig {
    /// Stream audio in real time via Gemini Live WebSocket when provider is Gemini.
    pub enabled: bool,
    /// Live streaming model ID.
    pub model: String,
    /// `smart` (cleans fillers/self-corrections while preserving tone) or `verbatim`.
    pub mode: LiveTranscriptionMode,
    /// Optional domain terms, names, or technical words (up to 1000).
    pub custom_vocabulary: Vec<String>,
    /// Omit or leave empty for automatic spoken language detection.
    pub language_codes: Vec<String>,
    /// Automatically fall back to REST `generateContent` if the Live session fails.
    pub fallback_to_rest: bool,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model: "gemini-3.5-transcribe-live".into(),
            mode: LiveTranscriptionMode::Smart,
            custom_vocabulary: Vec::new(),
            language_codes: Vec::new(),
            fallback_to_rest: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub tinyasr: crate::local::Settings,
    pub hotkey: HotkeyConfig,
    pub sound: SoundConfig,
    pub hud: HudConfig,
    pub audio: AudioConfig,
    pub paste: PasteConfig,
    pub live: LiveConfig,
    pub proxy: ProxyConfig,
    /// When `cloud_stt.profiles` is empty, automatically import API profiles from
    /// `%APPDATA%\hex\settings.json` if present.
    pub import_hex_settings: bool,
    pub cloud_stt: cloud::Settings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tinyasr: Default::default(),
            hotkey: HotkeyConfig::default(),
            sound: SoundConfig::default(),
            hud: HudConfig::default(),
            audio: AudioConfig::default(),
            paste: PasteConfig::default(),
            live: LiveConfig::default(),
            proxy: ProxyConfig::default(),
            import_hex_settings: false,
            cloud_stt: cloud::Settings::default(),
        }
    }
}

impl Config {
    /// Prefer the settings beside this copy of Hex.
    pub fn resolve_path() -> PathBuf {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let candidate = dir.join("config.json");
            if candidate.exists() {
                return candidate;
            }
        }
        let cwd_candidate = PathBuf::from("config.json");
        if cwd_candidate.exists() {
            return cwd_candidate;
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            return dir.join("config.json");
        }
        cwd_candidate
    }

    pub fn load() -> Result<Self> {
        let path = Self::resolve_path();
        let mut config = if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .wrap_err_with(|| format!("failed to read {}", path.display()))?;
            serde_json::from_str::<Config>(&raw)
                .wrap_err_with(|| format!("invalid JSON in {}", path.display()))?
        } else {
            let default = Config::default();
            if let Ok(pretty) = serde_json::to_string_pretty(&default) {
                let _ = std::fs::write(&path, pretty);
            }
            default
        };

        // v0.1 settings may contain only cloud profiles. Every installation
        // includes the offline engine and starts with it selected.
        config.hotkey.picker = true;
        config.tinyasr.enabled = true;
        if config.cloud_stt.profiles.is_empty() && config.import_hex_settings {
            config.try_import_hex_settings();
        }
        config.sound.volume = config.sound.volume.clamp(0.0, 1.0);
        Ok(config)
    }

    fn try_import_hex_settings(&mut self) {
        let Some(roaming) = dirs::config_dir() else {
            return;
        };
        let hex_settings = roaming.join("hex").join("settings.json");
        if !hex_settings.exists() {
            return;
        }
        let Ok(raw) = std::fs::read_to_string(&hex_settings) else {
            return;
        };
        #[derive(Deserialize)]
        struct HexSettingsSubset {
            #[serde(default)]
            cloud_stt: cloud::Settings,
            #[serde(default)]
            microphone: Option<String>,
        }
        if let Ok(subset) = serde_json::from_str::<HexSettingsSubset>(&raw) {
            if !subset.cloud_stt.profiles.is_empty() {
                tracing::info!(
                    profiles = subset.cloud_stt.profiles.len(),
                    path = %hex_settings.display(),
                    "imported API speech profiles from existing Hex settings"
                );
                self.cloud_stt = subset.cloud_stt;
            }
            if self.audio.device.is_none() && subset.microphone.is_some() {
                self.audio.device = subset.microphone;
            }
        }
    }

    pub fn active_profile(&self) -> Result<cloud::Profile, String> {
        cloud::resolve_profile(&self.cloud_stt)
    }
}

pub fn log_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        return dir.join("logs");
    }
    Path::new("logs").to_path_buf()
}
