use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use lofty::prelude::{Accessor, AudioFile, TaggedFileExt};
use serde::{Deserialize, Serialize};

use crate::config;

const CACHE_VERSION: u32 = 2;
const AUDIO_EXTENSIONS: [&str; 7] = ["aac", "flac", "m4a", "mp3", "mp4", "ogg", "wav"];
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub size: u64,
    pub mtime: u64,
}

pub struct Scan {
    pub tracks: Vec<Track>,
    pub probed: usize,
    pub reused: usize,
    pub skipped: usize,
    pub cache: PathBuf,
}

#[derive(Serialize, Deserialize)]
struct Cache {
    version: u32,
    entries: Vec<Track>,
}

pub fn load(roots: &[PathBuf], use_cache: bool) -> Result<Scan> {
    let cache_path = config::cache_dir().join("index.json");
    let cached = if use_cache {
        read_cache(&cache_path).unwrap_or_default()
    } else {
        HashMap::new()
    };
    let cached_len = cached.len();

    let mut files = Vec::new();
    for root in roots {
        if root.is_dir() {
            walk(root, &mut files);
        }
    }
    files.sort();
    files.dedup();

    let mut tracks = Vec::with_capacity(files.len());
    let mut probed = 0;
    let mut reused = 0;
    let mut skipped = 0;

    for path in files {
        let key = path.to_string_lossy().into_owned();
        let Ok(metadata) = fs::metadata(&path) else {
            skipped += 1;
            continue;
        };
        let size = metadata.len();
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0);

        if let Some(hit) = cached.get(&key)
            && hit.size == size
            && hit.mtime == mtime
        {
            tracks.push(hit.clone());
            reused += 1;
            continue;
        }

        tracks.push(probe(&path, size, mtime));
        probed += 1;
    }

    tracks.sort_by(|a, b| a.path.cmp(&b.path));

    if use_cache && (cached_len != tracks.len() || probed > 0) {
        write_cache(&cache_path, &tracks)?;
    }

    Ok(Scan {
        tracks,
        probed,
        reused,
        skipped,
        cache: cache_path,
    })
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if !is_hidden(&path) {
                walk(&path, files);
            }
        } else if file_type.is_file() && has_audio_extension(&path) {
            files.push(path);
        }
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

fn has_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| AUDIO_EXTENSIONS.contains(&ext.as_str()))
}

fn probe(path: &Path, size: u64, mtime: u64) -> Track {
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut duration_ms = 0;

    if let Ok(tagged) = lofty::read_from_path(path) {
        duration_ms = tagged.properties().duration().as_millis() as u64;
        if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
            title = tag
                .title()
                .map(|value| value.into_owned())
                .unwrap_or_default();
            artist = tag
                .artist()
                .map(|value| value.into_owned())
                .unwrap_or_default();
            album = tag
                .album()
                .map(|value| value.into_owned())
                .unwrap_or_default();
        }
    }

    title = title.trim().to_string();
    artist = artist.trim().to_string();
    album = album.trim().to_string();

    if title.is_empty() {
        let (file_artist, file_title) = split_filename(path);
        title = file_title;
        if artist.is_empty() {
            artist = file_artist;
        }
    }

    Track {
        path: path.to_string_lossy().into_owned(),
        title,
        artist,
        album,
        duration_ms,
        size,
        mtime,
    }
}

fn split_filename(path: &Path) -> (String, String) {
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("unknown");
    let stem = strip_track_number(stem);
    match stem.split_once(" - ") {
        Some((artist, title)) => (artist.trim().to_string(), title.trim().to_string()),
        None => (String::new(), stem.trim().to_string()),
    }
}

fn strip_track_number(name: &str) -> &str {
    let trimmed = name.trim_start();
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return trimmed;
    }
    let rest = trimmed[digits..].trim_start_matches(['.', '-', '_', ' ']);
    if rest.is_empty() { trimmed } else { rest }
}

fn read_cache(path: &Path) -> Result<HashMap<String, Track>> {
    let bytes = fs::read(path)?;
    let cache: Cache = serde_json::from_slice(&bytes)?;
    if cache.version != CACHE_VERSION {
        return Ok(HashMap::new());
    }
    Ok(cache
        .entries
        .into_iter()
        .map(|track| (track.path.clone(), track))
        .collect())
}

fn write_cache(path: &Path, tracks: &[Track]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let cache = Cache {
        version: CACHE_VERSION,
        entries: tracks.to_vec(),
    };
    let sequence = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("json.{}-{sequence}.tmp", std::process::id()));
    let bytes = serde_json::to_vec(&cache)?;
    if let Err(error) = fs::write(&temp, bytes) {
        fs::remove_file(&temp).ok();
        return Err(error).with_context(|| format!("failed to write {}", temp.display()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        fs::remove_file(&temp).ok();
        return Err(error).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_track_numbers() {
        assert_eq!(strip_track_number("01. Song"), "Song");
        assert_eq!(strip_track_number("01 - Song"), "Song");
        assert_eq!(strip_track_number("7_Song"), "Song");
        assert_eq!(strip_track_number("2001"), "2001");
    }

    #[test]
    fn splits_artist_and_title() {
        let (artist, title) = split_filename(Path::new("/music/01. Miles Davis - So What.flac"));
        assert_eq!(artist, "Miles Davis");
        assert_eq!(title, "So What");
    }

    #[test]
    fn falls_back_to_title_only() {
        let (artist, title) = split_filename(Path::new("/music/So What.mp3"));
        assert!(artist.is_empty());
        assert_eq!(title, "So What");
    }
}
