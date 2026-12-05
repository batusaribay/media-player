use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use lofty::prelude::{Accessor, AudioFile, TaggedFileExt};
use serde::{Deserialize, Serialize};

use crate::config;

const CACHE_VERSION: u32 = 3;
const AUDIO_EXTENSIONS: [&str; 7] = ["aac", "flac", "m4a", "mp3", "mp4", "ogg", "wav"];
const VIDEO_EXTENSIONS: [&str; 6] = ["avi", "m4v", "mkv", "mov", "mp4", "webm"];
const AUDIO_CACHE: &str = "index.json";
const VIDEO_CACHE: &str = "video-index.json";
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
    scan(
        roots,
        use_cache,
        &AUDIO_EXTENSIONS,
        AUDIO_CACHE,
        Kind::Audio,
    )
}

pub fn load_videos(roots: &[PathBuf], use_cache: bool) -> Result<Scan> {
    scan(
        roots,
        use_cache,
        &VIDEO_EXTENSIONS,
        VIDEO_CACHE,
        Kind::Video,
    )
}

#[derive(Copy, Clone)]
enum Kind {
    Audio,
    Video,
}

fn scan(
    roots: &[PathBuf],
    use_cache: bool,
    extensions: &[&str],
    cache_name: &str,
    kind: Kind,
) -> Result<Scan> {
    let cache_path = config::cache_dir().join(cache_name);
    let cached = if use_cache {
        read_cache(&cache_path).unwrap_or_default()
    } else {
        HashMap::new()
    };
    let cached_len = cached.len();

    let mut files = Vec::new();
    for root in roots {
        if root.is_dir() {
            walk(root, &mut files, extensions);
        }
    }
    files.sort();
    files.dedup();

    // Track paths are stored as UTF-8 strings. Skip names that cannot be
    // represented instead of caching a lossy path that cannot be opened.
    let before_filter = files.len();
    files.retain(|path| path.to_str().is_some());
    let non_utf8 = before_filter - files.len();

    let mut tracks = Vec::with_capacity(files.len());
    let mut probed = 0;
    let mut reused = 0;
    let mut skipped = non_utf8;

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

        tracks.push(match kind {
            Kind::Audio => probe(&path, size, mtime),
            Kind::Video => probe_video(&path, size, mtime),
        });
        probed += 1;
    }

    tracks.sort_by(|a, b| a.path.cmp(&b.path));

    if use_cache && (cached_len != tracks.len() || probed > 0) {
        // The index cache is an optimisation: a read-only or full cache
        // directory must not stop playback or search.
        let _ = write_cache(&cache_path, &tracks);
    }

    Ok(Scan {
        tracks,
        probed,
        reused,
        skipped,
        cache: cache_path,
    })
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>, extensions: &[&str]) {
    let mut seen = std::collections::HashSet::new();
    walk_inner(dir, files, extensions, &mut seen);
}

fn walk_inner(
    dir: &Path,
    files: &mut Vec<PathBuf>,
    extensions: &[&str],
    seen: &mut std::collections::HashSet<PathBuf>,
) {
    // Follow directory symlinks, but visit each real directory once so a link
    // cycle cannot hang the scan.
    let Ok(canonical) = fs::canonicalize(dir) else {
        return;
    };
    if !seen.insert(canonical) {
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.is_dir() {
            if !is_hidden(&path) {
                walk_inner(&path, files, extensions, seen);
            }
        } else if metadata.is_file() && has_extension(&path, extensions) {
            files.push(path);
        }
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with('.'))
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| extensions.contains(&ext.as_str()))
}

fn probe_video(path: &Path, size: u64, mtime: u64) -> Track {
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("unknown");
    Track {
        path: path.to_string_lossy().into_owned(),
        title: strip_track_number(stem).trim().to_string(),
        artist: String::new(),
        album: String::new(),
        duration_ms: 0,
        size,
        mtime,
    }
}

/// Read one audio file for a playlist entry that may sit outside the library.
pub fn track_for_path(path: &Path) -> Option<Track> {
    let metadata = fs::metadata(path).ok()?;
    let size = metadata.len();
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    Some(probe(path, size, mtime))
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

    if title.is_empty() || artist.is_empty() {
        let (file_artist, file_title) = split_filename(path);
        if title.is_empty() {
            title = file_title;
        }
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
    let rest = &trimmed[digits..];
    let after_space = rest.trim_start();
    let after_separator = after_space.trim_start_matches(['.', '-', '_']);
    let explicit_separator = after_separator.len() != after_space.len();
    // Zero-padded numbers are almost always track numbers; a bare number is
    // only a track number when an explicit separator follows. This keeps
    // titles such as "7 Rings", "24K Magic", and "99 Luftballons".
    let zero_padded = digits > 1 && trimmed.starts_with('0');
    if explicit_separator || zero_padded {
        let rest = after_separator.trim_start();
        if !rest.is_empty() {
            return rest;
        }
    }
    trimmed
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
    // Windows does not rename over an existing file.
    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(path);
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
        assert_eq!(strip_track_number("7 Rings"), "7 Rings");
        assert_eq!(strip_track_number("24K Magic"), "24K Magic");
        assert_eq!(strip_track_number("99 Luftballons"), "99 Luftballons");
        assert_eq!(strip_track_number("07 Rings"), "Rings");
        assert_eq!(strip_track_number("2 - Song"), "Song");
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

    #[test]
    fn video_extensions_are_recognized() {
        assert!(has_extension(Path::new("/v/Talk.MKV"), &VIDEO_EXTENSIONS));
        assert!(has_extension(Path::new("/v/Talk.mp4"), &VIDEO_EXTENSIONS));
        assert!(!has_extension(Path::new("/v/Talk.txt"), &VIDEO_EXTENSIONS));
    }

    #[test]
    fn videos_take_their_title_from_the_filename() {
        let track = probe_video(Path::new("/videos/01. A Talk.mp4"), 10, 20);
        assert_eq!(track.title, "A Talk");
        assert_eq!(track.artist, "");
        assert_eq!(track.duration_ms, 0);
    }

    #[test]
    fn video_titles_keep_the_whole_stem() {
        let track = probe_video(Path::new("/videos/Channel - A Talk.mkv"), 10, 20);
        assert_eq!(track.title, "Channel - A Talk");
        assert_eq!(track.artist, "");
    }
}
