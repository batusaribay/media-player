use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_VOLUME: f32 = 1.0;
pub const DEFAULT_THRESHOLD: f32 = 0.55;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub library: Library,
    pub playback: Playback,
    pub network: Network,
    pub radio: Vec<Station>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Station {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Library {
    pub roots: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_dir: Option<String>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            roots: vec!["~/Music".to_string()],
            download_dir: None,
            video_dir: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Playback {
    pub volume: f32,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            volume: DEFAULT_VOLUME,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub enabled: bool,
    pub fallback_threshold: f32,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            enabled: true,
            fallback_threshold: DEFAULT_THRESHOLD,
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = config_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let legacy = legacy_config_path();
                match std::fs::read_to_string(&legacy) {
                    Ok(text) => text,
                    Err(legacy_error) if legacy_error.kind() == ErrorKind::NotFound => {
                        return Ok(Self::default());
                    }
                    Err(legacy_error) => {
                        return Err(legacy_error)
                            .with_context(|| format!("failed to read {}", legacy.display()));
                    }
                }
            }
            Err(error) => {
                return Err(error).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let config: Self =
            toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if !self.playback.volume.is_finite() || !(0.0..=1.0).contains(&self.playback.volume) {
            anyhow::bail!("playback.volume must be a finite number from 0.0 to 1.0");
        }
        if !self.network.fallback_threshold.is_finite() || self.network.fallback_threshold < 0.0 {
            anyhow::bail!("network.fallback_threshold must be a finite non-negative number");
        }
        if self
            .library
            .download_dir
            .as_deref()
            .is_some_and(|dir| dir.trim().is_empty())
        {
            anyhow::bail!("library.download_dir must not be empty");
        }
        if self
            .library
            .video_dir
            .as_deref()
            .is_some_and(|dir| dir.trim().is_empty())
        {
            anyhow::bail!("library.video_dir must not be empty");
        }
        let mut seen = std::collections::HashSet::new();
        for station in &self.radio {
            let name = station.name.trim();
            if name.is_empty() {
                anyhow::bail!("every radio station needs a name");
            }
            if !seen.insert(name.to_ascii_lowercase()) {
                anyhow::bail!("duplicate radio station '{name}'");
            }
            if !(station.url.starts_with("https://") || station.url.starts_with("http://")) {
                anyhow::bail!("radio station '{name}' needs an http or https URL");
            }
        }
        Ok(())
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        self.library.roots.iter().map(|root| expand(root)).collect()
    }

    /// Where `save` puts downloaded tracks. Falls back to the first library
    /// root so a saved track is indexed without extra configuration.
    pub fn download_dir(&self) -> PathBuf {
        match self.library.download_dir.as_deref() {
            Some(dir) => expand(dir),
            None => self
                .roots()
                .into_iter()
                .next()
                .unwrap_or_else(|| expand("~/Music")),
        }
    }

    /// Where `save --video` puts downloaded videos.
    pub fn video_dir(&self) -> PathBuf {
        match self.library.video_dir.as_deref() {
            Some(dir) => expand(dir),
            None => expand("~/Videos"),
        }
    }

    pub fn station(&self, name: &str) -> Option<&Station> {
        self.radio
            .iter()
            .find(|station| station.name.eq_ignore_ascii_case(name.trim()))
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "config_path": config_path().display().to_string(),
            "cache_dir": cache_dir().display().to_string(),
            "library": {
                "roots": self.roots().iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                "download_dir": self.download_dir().display().to_string(),
                "video_dir": self.video_dir().display().to_string(),
            },
            "playback": {
                "volume": self.playback.volume,
            },
            "network": {
                "enabled": self.network.enabled,
                "fallback_threshold": (self.network.fallback_threshold as f64 * 100.0).round() / 100.0,
            },
            "radio": self.radio.iter().map(|station| {
                serde_json::json!({"name": station.name, "url": station.url})
            }).collect::<Vec<_>>(),
        })
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

pub fn config_path() -> PathBuf {
    if let Some(path) =
        std::env::var_os("MEDIA_PLAYER_CONFIG").or_else(|| std::env::var_os("MUSIC_PLAYER_CONFIG"))
    {
        return PathBuf::from(path);
    }
    config_base().join("media-player").join("config.toml")
}

fn legacy_config_path() -> PathBuf {
    config_base().join("music-player").join("config.toml")
}

pub fn cache_dir() -> PathBuf {
    if let Some(path) =
        std::env::var_os("MEDIA_PLAYER_CACHE").or_else(|| std::env::var_os("MUSIC_PLAYER_CACHE"))
    {
        return PathBuf::from(path);
    }
    cache_base().join("media-player")
}

fn config_base() -> PathBuf {
    if cfg!(target_os = "macos") {
        return home_dir().join(".config");
    }
    dirs::config_dir().unwrap_or_else(|| home_dir().join(".config"))
}

fn cache_base() -> PathBuf {
    if cfg!(target_os = "macos") {
        return home_dir().join(".cache");
    }
    dirs::cache_dir().unwrap_or_else(|| home_dir().join(".cache"))
}

pub fn expand(path: &str) -> PathBuf {
    if path == "~" {
        return home_dir();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(path)
}

fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_home_prefix() {
        let expanded = expand("~/Music");
        assert!(expanded.is_absolute(), "{}", expanded.display());
        assert!(!expanded.to_string_lossy().contains('~'));
    }

    #[test]
    fn keeps_absolute_paths() {
        assert_eq!(expand("/srv/music"), PathBuf::from("/srv/music"));
    }

    #[test]
    fn default_config_is_stable() {
        let config = Config::default();
        assert_eq!(config.library.roots, vec!["~/Music"]);
        assert!(config.library.download_dir.is_none());
        assert!(config.library.video_dir.is_none());
        assert_eq!(config.download_dir(), expand("~/Music"));
        assert_eq!(config.video_dir(), expand("~/Videos"));
        assert!(config.network.enabled);
        assert_eq!(config.playback.volume, 1.0);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn unknown_settings_are_rejected() {
        assert!(toml::from_str::<Config>("[libary]\nroots = []").is_err());
        assert!(toml::from_str::<Config>("[playback]\nvolum = 0.5").is_err());
        assert!(toml::from_str::<Config>("[network]\nenable = false").is_err());
    }

    #[test]
    fn parses_radio_stations() {
        let config: Config =
            toml::from_str("[[radio]]\nname = \"groove\"\nurl = \"https://example.com/stream\"\n")
                .unwrap();
        config.validate().unwrap();
        assert_eq!(
            config.station("GROOVE").map(|station| station.url.as_str()),
            Some("https://example.com/stream")
        );

        for source in [
            "[[radio]]\nname = \"\"\nurl = \"https://example.com\"\n",
            "[[radio]]\nname = \"a\"\nurl = \"ftp://example.com\"\n",
            "[[radio]]\nname = \"a\"\nurl = \"https://example.com\"\n[[radio]]\nname = \"A\"\nurl = \"https://example.com\"\n",
        ] {
            let config: Config = toml::from_str(source).unwrap();
            assert!(config.validate().is_err(), "{source}");
        }
    }

    #[test]
    fn download_dir_defaults_to_the_first_root() {
        let mut config = Config::default();
        config.library.roots = vec!["/srv/music".to_string(), "/mnt/more".to_string()];
        assert_eq!(config.download_dir(), PathBuf::from("/srv/music"));
        config.library.download_dir = Some("~/Saved".to_string());
        assert_eq!(config.download_dir(), expand("~/Saved"));
    }

    #[test]
    fn rejects_non_finite_and_out_of_range_values() {
        let mut config = Config::default();
        config.playback.volume = f32::NAN;
        assert!(config.validate().is_err());
        config.playback.volume = 1.1;
        assert!(config.validate().is_err());
        config.playback.volume = 1.0;
        config.network.fallback_threshold = f32::INFINITY;
        assert!(config.validate().is_err());
        config.network.fallback_threshold = -0.1;
        assert!(config.validate().is_err());
        config.network.fallback_threshold = 0.5;
        config.library.download_dir = Some("   ".to_string());
        assert!(config.validate().is_err());
    }
}
