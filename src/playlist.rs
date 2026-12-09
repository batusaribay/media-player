use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::config;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub location: String,
}

pub fn dir() -> PathBuf {
    config::config_dir().join("playlists")
}

pub fn path_for(name: &str) -> Result<PathBuf> {
    let name = normalize_name(name)?;
    Ok(dir().join(format!("{name}.m3u")))
}

fn normalize_name(name: &str) -> Result<String> {
    let name = name.trim();
    let name = name.strip_suffix(".m3u").unwrap_or(name).trim();
    if name.is_empty() {
        bail!("playlist name is empty");
    }
    if name == "." || name == ".." || name.contains(['/', '\\']) {
        bail!("invalid playlist name '{name}'");
    }
    Ok(name.to_string())
}

pub fn list() -> Result<Vec<String>> {
    let Ok(entries) = fs::read_dir(dir()) else {
        return Ok(Vec::new());
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            (path.extension().and_then(|ext| ext.to_str()) == Some("m3u"))
                .then(|| path.file_stem().and_then(|stem| stem.to_str()))
                .flatten()
                .map(str::to_string)
        })
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

pub fn read(path: &Path) -> Result<Vec<Entry>> {
    let text =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut entries = Vec::new();
    let mut pending: Option<(u64, String, String)> = None;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (duration, label) = rest.split_once(',').unwrap_or((rest, ""));
            let seconds = duration.trim().parse::<i64>().unwrap_or(-1);
            let duration_ms = if seconds >= 0 {
                u64::try_from(seconds).unwrap_or(0).saturating_mul(1000)
            } else {
                0
            };
            let (artist, title) = match label.split_once(" - ") {
                Some((artist, title)) => (artist.trim().to_string(), title.trim().to_string()),
                None => (String::new(), label.trim().to_string()),
            };
            pending = Some((duration_ms, title, artist));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let (duration_ms, title, artist) = pending.take().unwrap_or_default();
        let title = if title.is_empty() {
            Path::new(line)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(line)
                .to_string()
        } else {
            title
        };
        entries.push(Entry {
            title,
            artist,
            duration_ms,
            location: line.to_string(),
        });
    }
    Ok(entries)
}

pub fn write(path: &Path, entries: &[Entry]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let mut text = String::from("#EXTM3U\n");
    for entry in entries {
        let title = clean(&entry.title);
        let artist = clean(&entry.artist);
        let label = if artist.is_empty() || title.is_empty() {
            if title.is_empty() { artist } else { title }
        } else {
            format!("{artist} - {title}")
        };
        let location = entry.location.trim();
        if location.is_empty() {
            continue;
        }
        text.push_str(&format!(
            "#EXTINF:{},{label}\n{}\n",
            entry.duration_ms / 1000,
            clean(location)
        ));
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, text)
        .with_context(|| format!("failed to write {}", temporary.display()))?;
    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

pub fn import(source: &Path) -> Result<PathBuf> {
    let mut entries = read(source)?;
    let base = source
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let base = std::path::absolute(base).unwrap_or_else(|_| base.to_path_buf());
    // Relative m3u entries are relative to the file they came from, so they
    // must become absolute before the copy lives somewhere else.
    rebase(&mut entries, &base);
    let name = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| anyhow::anyhow!("playlist has no usable file name"))?;
    let target = path_for(name)?;
    write(&target, &entries)?;
    Ok(target)
}

fn rebase(entries: &mut [Entry], base: &Path) {
    for entry in entries {
        let location = entry.location.trim();
        if location.is_empty()
            || location.contains("://")
            || location.starts_with("spotify:")
            || !Path::new(location).is_relative()
        {
            continue;
        }
        entry.location = base.join(location).to_string_lossy().into_owned();
    }
}

pub fn export(name: &str, target: &Path) -> Result<()> {
    let entries = read(&path_for(name)?)?;
    write(target, &entries)
}

pub fn delete(name: &str) -> Result<PathBuf> {
    let path = path_for(name)?;
    fs::remove_file(&path).with_context(|| format!("failed to delete {}", path.display()))?;
    Ok(path)
}

pub fn remove_entry(name: &str, index: usize) -> Result<Entry> {
    let path = path_for(name)?;
    let mut entries = read(&path)?;
    if index == 0 || index > entries.len() {
        bail!("playlist entry {index} is out of range");
    }
    let removed = entries.remove(index - 1);
    write(&path, &entries)?;
    Ok(removed)
}

pub fn add_entry(name: &str, entry: Entry) -> Result<PathBuf> {
    add_entries(name, &[entry])
}

pub fn add_entries(name: &str, added: &[Entry]) -> Result<PathBuf> {
    let path = path_for(name)?;
    let mut entries = if path.is_file() {
        read(&path)?
    } else {
        Vec::new()
    };
    entries.extend_from_slice(added);
    write(&path, &entries)?;
    Ok(path)
}

fn clean(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_entries() {
        let entries = vec![
            Entry {
                title: "So What".to_string(),
                artist: "Miles Davis".to_string(),
                duration_ms: 545_000,
                location: "/music/so what.flac".to_string(),
            },
            Entry {
                title: "Live".to_string(),
                artist: String::new(),
                duration_ms: 0,
                location: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
            },
        ];
        let path = std::env::temp_dir().join(format!(
            "media-player-playlist-{}-{}.m3u",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        write(&path, &entries).unwrap();
        assert_eq!(read(&path).unwrap(), entries);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reads_plain_m3u_without_metadata() {
        let path = std::env::temp_dir().join(format!(
            "media-player-plain-{}-{}.m3u",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, "/music/one.mp3\n/music/two.mp3\n").unwrap();
        let entries = read(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "one");
        assert_eq!(entries[1].location, "/music/two.mp3");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn import_rebases_relative_entries_and_keeps_urls() {
        #[cfg(windows)]
        let absolute_local = r"C:\music\local.mp3";
        #[cfg(not(windows))]
        let absolute_local = "/music/local.mp3";
        let mut entries = vec![
            Entry {
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                duration_ms: 0,
                location: "Album/song.mp3".to_string(),
            },
            Entry {
                title: "Live".to_string(),
                artist: String::new(),
                duration_ms: 0,
                location: "https://example.com/live".to_string(),
            },
            Entry {
                title: "Local".to_string(),
                artist: String::new(),
                duration_ms: 0,
                location: absolute_local.to_string(),
            },
        ];
        let base = Path::new("/lists");
        rebase(&mut entries, base);
        assert_eq!(
            entries[0].location,
            base.join("Album/song.mp3").to_string_lossy()
        );
        assert_eq!(entries[1].location, "https://example.com/live");
        assert_eq!(entries[2].location, absolute_local);
    }

    #[test]
    fn huge_extinf_durations_saturate_instead_of_overflowing() {
        let path = std::env::temp_dir().join(format!(
            "media-player-huge-{}-{}.m3u",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&path, "#EXTINF:9223372036854775807,Huge\n/music/a.mp3\n").unwrap();
        let entries = read(&path).unwrap();
        assert_eq!(entries[0].duration_ms, u64::MAX);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn rejects_path_like_names() {
        assert!(normalize_name("../evil").is_err());
        assert!(normalize_name("a/b").is_err());
        assert!(normalize_name("  ").is_err());
        assert_eq!(normalize_name("chill.m3u").unwrap(), "chill");
    }
}
