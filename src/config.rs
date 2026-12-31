use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

pub const DEFAULT_LANGUAGE: &str = "en";
pub const DEFAULT_MODEL: &str = "en-es-it-pt";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    #[default]
    Auto,
    Ydotool,
    Wtype,
    Xdotool,
    Paste,
    Clipboard,
    Stdout,
}

impl std::fmt::Display for OutputMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Auto => write!(f, "auto"),
            Self::Ydotool => write!(f, "ydotool"),
            Self::Wtype => write!(f, "wtype"),
            Self::Xdotool => write!(f, "xdotool"),
            Self::Paste => write!(f, "paste"),
            Self::Clipboard => write!(f, "clipboard"),
            Self::Stdout => write!(f, "stdout"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum PasteShortcut {
    /// Shift+Insert — works in most Linux terminals as well as GTK/Qt/browser text fields.
    #[default]
    ShiftInsert,
    /// Ctrl+V — standard GUI paste shortcut.
    CtrlV,
    /// Ctrl+Shift+V — standard Linux terminal paste shortcut.
    CtrlShiftV,
}

impl PasteShortcut {
    /// Returns the Linux evdev `ydotool key` press/release sequence for this shortcut.
    pub fn ydotool_key_args(self) -> &'static [&'static str] {
        match self {
            // KEY_LEFTSHIFT (42) + KEY_INSERT (110)
            Self::ShiftInsert => &["42:1", "110:1", "110:0", "42:0"],
            // KEY_LEFTCTRL (29) + KEY_V (47)
            Self::CtrlV => &["29:1", "47:1", "47:0", "29:0"],
            // KEY_LEFTCTRL (29) + KEY_LEFTSHIFT (42) + KEY_V (47)
            Self::CtrlShiftV => &["29:1", "42:1", "47:1", "47:0", "42:0", "29:0"],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub language: String,
    pub model: String,
    pub output: OutputMode,
    pub threads: usize,
    pub beam: usize,
    pub low_cpu: bool,
    pub trailing_space: bool,
    pub notifications: bool,
    pub sound_cues: bool,
    pub ydotool_key_delay_ms: u32,
    pub ydotool_unicode_fallback: bool,
    pub paste_shortcut: PasteShortcut,
    pub audio_target: String,
    pub context_phrases: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: DEFAULT_LANGUAGE.to_string(),
            model: DEFAULT_MODEL.to_string(),
            output: OutputMode::Auto,
            threads: 0,
            beam: tinyasr::DEFAULT_BEAM,
            low_cpu: false,
            trailing_space: true,
            notifications: true,
            sound_cues: true,
            ydotool_key_delay_ms: 4,
            ydotool_unicode_fallback: true,
            paste_shortcut: PasteShortcut::ShiftInsert,
            audio_target: String::new(),
            context_phrases: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(custom_path: Option<&Path>) -> Result<Self> {
        let path = match custom_path {
            Some(p) => p.to_path_buf(),
            None => default_config_path()?,
        };

        if !path.exists() {
            if custom_path.is_some() {
                anyhow::bail!("config file not found: {}", path.display());
            }
            return Ok(Self::default());
        }

        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        let cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse config file {}", path.display()))?;
        Ok(cfg)
    }

    pub fn effective_threads(&self) -> usize {
        if self.threads > 0 {
            return self.threads;
        }
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2)
    }

    pub fn effective_beam(&self) -> usize {
        self.beam.max(1)
    }
}

pub fn home_dir() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .context("HOME environment variable is not set")
}

pub fn default_config_path() -> Result<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("tinydictate").join("config.toml"));
    }
    Ok(home_dir()?
        .join(".config")
        .join("tinydictate")
        .join("config.toml"))
}

pub fn default_models_dir() -> Result<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg).join("tinydictate").join("models"));
    }
    Ok(home_dir()?
        .join(".local")
        .join("share")
        .join("tinydictate")
        .join("models"))
}

pub fn default_socket_path() -> PathBuf {
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(runtime).join("tinydictate.sock");
    }
    let user = env::var("USER").unwrap_or_else(|_| "user".to_string());
    PathBuf::from(format!("/tmp/tinydictate-{user}.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_toml_uses_defaults() {
        let cfg: Config = toml::from_str(
            r#"
            language = "es"
            output = "paste"
            paste_shortcut = "ctrl-v"
            sound_cues = false
            context_phrases = ["kubectl", "Wayland"]
            "#,
        )
        .unwrap();

        assert_eq!(cfg.language, "es");
        assert_eq!(cfg.model, DEFAULT_MODEL);
        assert_eq!(cfg.output, OutputMode::Paste);
        assert_eq!(cfg.paste_shortcut, PasteShortcut::CtrlV);
        assert!(!cfg.sound_cues);
        assert!(cfg.ydotool_unicode_fallback);
        assert_eq!(cfg.beam, tinyasr::DEFAULT_BEAM);
        assert!(cfg.trailing_space);
        assert_eq!(cfg.ydotool_key_delay_ms, 4);
        assert_eq!(cfg.context_phrases, vec!["kubectl", "Wayland"]);
    }

    #[test]
    fn effective_threads_respects_override() {
        let mut cfg = Config::default();
        assert!((1..=4).contains(&cfg.effective_threads()));
        cfg.threads = 6;
        assert_eq!(cfg.effective_threads(), 6);
    }

    #[test]
    fn effective_beam_never_zero() {
        let cfg = Config {
            beam: 0,
            ..Config::default()
        };
        assert_eq!(cfg.effective_beam(), 1);
    }
}
