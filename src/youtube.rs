use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::config;

const PLAYABLE_EXTENSIONS: [&str; 6] = ["m4a", "mp4", "mp3", "flac", "wav", "ogg"];

#[derive(Debug, Clone, Serialize)]
pub struct Remote {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub duration_ms: u64,
    pub url: String,
}

pub fn search(query: &str, limit: usize) -> Result<Vec<Remote>> {
    let limit = limit.max(1);
    let target = format!("ytsearch{limit}:{query}");
    let output = Command::new("yt-dlp")
        .args([
            "--flat-playlist",
            "--skip-download",
            "--no-warnings",
            "--ignore-errors",
            "--print",
            "%(id)s\t%(title)s\t%(duration)s\t%(channel)s",
        ])
        .arg(&target)
        .output()
        .context("failed to run yt-dlp, install it to search YouTube")?;

    if !output.status.success() {
        return Err(anyhow!(
            "yt-dlp search failed: {}",
            stderr_tail(&output.stderr)
        ));
    }

    let mut results = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut fields = line.splitn(4, '\t');
        let Some(id) = fields.next().filter(|id| valid_id(id)) else {
            continue;
        };
        let title = clean(fields.next().unwrap_or_default());
        let duration_ms = fields.next().and_then(duration_ms).unwrap_or(0);
        let channel = clean(fields.next().unwrap_or_default());
        results.push(Remote {
            id: id.to_string(),
            title,
            channel,
            duration_ms,
            url: format!("https://www.youtube.com/watch?v={id}"),
        });
    }
    Ok(results)
}

pub fn fetch(remote: &Remote) -> Result<PathBuf> {
    if !valid_id(&remote.id) {
        bail!("yt-dlp returned an invalid video id");
    }
    let dir = config::cache_dir().join("audio");
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;

    for ext in PLAYABLE_EXTENSIONS {
        if let Some(cached) = cache_file(&dir, &remote.id, ext) {
            return Ok(cached);
        }
    }

    let template = dir.join("%(id)s.%(ext)s");
    let output = Command::new("yt-dlp")
        .args([
            "-f",
            "bestaudio[ext=m4a]/bestaudio",
            "--no-playlist",
            "--no-warnings",
            "--no-progress",
            "-q",
            "--print",
            "after_move:filepath",
            "-o",
        ])
        .arg(&template)
        .arg(&remote.url)
        .output()
        .context("failed to run yt-dlp, install it to download audio")?;

    if !output.status.success() {
        return Err(anyhow!(
            "yt-dlp download failed: {}",
            stderr_tail(&output.stderr)
        ));
    }

    let path = reported_download(&String::from_utf8_lossy(&output.stdout), &dir, &remote.id)?;
    ensure_decodable(path, &dir, &remote.id)
}

fn ensure_decodable(path: PathBuf, dir: &Path, id: &str) -> Result<PathBuf> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if PLAYABLE_EXTENSIONS.contains(&extension.as_str()) {
        return Ok(path);
    }

    // rodio cannot decode webm/opus, so transcode those to AAC in MP4.
    let output = dir.join(format!("{id}.m4a"));
    match fs::remove_file(&output) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("failed to replace {}", output.display()));
        }
    }
    let status = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-loglevel", "error", "-i"])
        .arg(&path)
        .args(["-vn", "-c:a", "aac", "-b:a", "192k"])
        .arg(&output)
        .status()
        .context("failed to run ffmpeg, install it to play this format")?;

    if !status.success() {
        return Err(anyhow!("ffmpeg failed to convert {}", path.display()));
    }

    let converted = cache_file(dir, id, "m4a")
        .ok_or_else(|| anyhow!("ffmpeg did not create a valid cached audio file"))?;
    fs::remove_file(&path).ok();
    Ok(converted)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn duration_ms(value: &str) -> Option<u64> {
    let seconds = value.trim().parse::<f64>().ok()?;
    let milliseconds = seconds * 1000.0;
    (seconds.is_finite() && seconds >= 0.0 && milliseconds <= u64::MAX as f64)
        .then_some(milliseconds.round() as u64)
}

fn cache_file(dir: &Path, id: &str, extension: &str) -> Option<PathBuf> {
    if !valid_id(id)
        || extension.is_empty()
        || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    let candidate = dir.join(format!("{id}.{extension}"));
    let canonical_dir = fs::canonicalize(dir).ok()?;
    let canonical = fs::canonicalize(candidate).ok()?;
    if canonical.parent() != Some(&canonical_dir)
        || !canonical.is_file()
        || fs::metadata(&canonical).ok()?.len() == 0
    {
        return None;
    }
    Some(canonical)
}

fn reported_download(stdout: &str, dir: &Path, id: &str) -> Result<PathBuf> {
    let reported = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| anyhow!("yt-dlp did not report a downloaded file"))?;
    let path = PathBuf::from(reported);
    if path.file_stem().and_then(|stem| stem.to_str()) != Some(id) {
        bail!("yt-dlp reported an unexpected file name");
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .ok_or_else(|| anyhow!("yt-dlp reported a file without an extension"))?;
    let cached = cache_file(dir, id, extension).ok_or_else(|| {
        anyhow!("yt-dlp reported a file outside the audio cache or an empty download")
    })?;
    if fs::canonicalize(&path).ok().as_ref() != Some(&cached) {
        bail!("yt-dlp reported an unexpected download path");
    }
    Ok(cached)
}

fn clean(value: &str) -> String {
    if value.trim().is_empty() || value.trim() == "NA" {
        String::new()
    } else {
        value.trim().to_string()
    }
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let tail: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    tail.last().map(|line| line.to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ids_and_durations() {
        assert!(valid_id("dQw4w9WgXcQ"));
        assert!(!valid_id("../outside"));
        assert!(!valid_id("id/with/slash"));
        assert!(!valid_id(""));
        assert_eq!(duration_ms("1.2345"), Some(1_235));
        assert_eq!(duration_ms("NaN"), None);
        assert_eq!(duration_ms("inf"), None);
        assert_eq!(duration_ms("-1"), None);
    }

    #[test]
    fn downloads_must_stay_in_the_cache_and_be_nonempty() {
        let root = std::env::temp_dir().join(format!(
            "music-player-youtube-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let cache = root.join("audio");
        fs::create_dir_all(&cache).unwrap();
        let id = "dQw4w9WgXcQ";
        let downloaded = cache.join(format!("{id}.webm"));
        fs::write(&downloaded, b"audio").unwrap();
        let reported = format!("{}\n", downloaded.display());
        assert_eq!(
            reported_download(&reported, &cache, id).unwrap(),
            fs::canonicalize(&downloaded).unwrap()
        );

        let outside = root.join(format!("{id}.webm"));
        fs::write(&outside, b"outside").unwrap();
        let reported = format!("{}\n", outside.display());
        assert!(reported_download(&reported, &cache, id).is_err());

        fs::write(&downloaded, b"").unwrap();
        assert!(cache_file(&cache, id, "webm").is_none());
        assert!(reported_download(&reported, &cache, id).is_err());

        fs::remove_dir_all(root).unwrap();
    }
}
