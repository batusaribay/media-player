use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_VOLUME: f32 = 1.0;
pub const DEFAULT_THRESHOLD: f32 = 0.55;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub library: Library,
    pub playback: Playback,
    pub network: Network,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub roots: Vec<String>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            roots: vec!["~/Music".to_string()],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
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
#[serde(default)]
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
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn roots(&self) -> Vec<PathBuf> {
        self.library.roots.iter().map(|root| expand(root)).collect()
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "config_path": config_path().display().to_string(),
            "cache_dir": cache_dir().display().to_string(),
            "library": {
                "roots": self.roots().iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            },
            "playback": {
                "volume": self.playback.volume,
            },
            "network": {
                "enabled": self.network.enabled,
                "fallback_threshold": (self.network.fallback_threshold as f64 * 100.0).round() / 100.0,
            },
        })
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

pub fn config_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MUSIC_PLAYER_CONFIG") {
        return PathBuf::from(path);
    }
    base_dir(dirs::config_dir())
        .join("music-player")
        .join("config.toml")
}

pub fn cache_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("MUSIC_PLAYER_CACHE") {
        return PathBuf::from(path);
    }
    base_dir(dirs::cache_dir()).join("music-player")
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

fn base_dir(dir: Option<PathBuf>) -> PathBuf {
    dir.unwrap_or_else(|| home_dir().join(".local").join("share"))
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
        assert!(config.network.enabled);
        assert_eq!(config.playback.volume, 1.0);
    }
}
