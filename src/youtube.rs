use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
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
        let Some(id) = fields.next().filter(|id| !id.is_empty() && *id != "NA") else {
            continue;
        };
        let title = clean(fields.next().unwrap_or_default());
        let duration = fields
            .next()
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);
        let channel = clean(fields.next().unwrap_or_default());
        results.push(Remote {
            id: id.to_string(),
            title,
            channel,
            duration_ms: (duration * 1000.0) as u64,
            url: format!("https://www.youtube.com/watch?v={id}"),
        });
    }
    Ok(results)
}

pub fn fetch(remote: &Remote) -> Result<PathBuf> {
    let dir = config::cache_dir().join("audio");
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;

    for ext in PLAYABLE_EXTENSIONS {
        let cached = dir.join(format!("{}.{ext}", remote.id));
        if cached.is_file() {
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

    let path = String::from_utf8_lossy(&output.stdout)
        .lines()
        .last()
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .ok_or_else(|| anyhow!("yt-dlp did not report a downloaded file"))?;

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

    fs::remove_file(&path).ok();
    Ok(output)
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
