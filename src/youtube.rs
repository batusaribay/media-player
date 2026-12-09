use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::prelude::Accessor;
use lofty::tag::Tag;
use serde::Serialize;

use crate::config;

const PLAYABLE_EXTENSIONS: [&str; 6] = ["m4a", "mp4", "mp3", "flac", "wav", "ogg"];
const DEFAULT_VIDEO_HEIGHT: u32 = 1080;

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

    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_remote)
        .collect())
}

/// Pick the result whose length is closest to a known duration, falling back to
/// the first result when nothing is within five seconds.
pub fn best_match(results: Vec<Remote>, duration_ms: u64) -> Option<Remote> {
    const TOLERANCE_MS: u64 = 5_000;
    let fallback = results.first().cloned();
    if duration_ms == 0 {
        return fallback;
    }
    let mut best: Option<(u64, Remote)> = None;
    for remote in results {
        if remote.duration_ms == 0 {
            continue;
        }
        let delta = remote.duration_ms.abs_diff(duration_ms);
        if delta <= TOLERANCE_MS && best.as_ref().is_none_or(|(current, _)| delta < *current) {
            best = Some((delta, remote));
        }
    }
    best.map(|(_, remote)| remote).or(fallback)
}

/// Metadata for one video URL, without searching for the URL text.
pub fn info(url: &str) -> Result<Remote> {
    let output = Command::new("yt-dlp")
        .args([
            "--no-playlist",
            "--skip-download",
            "--no-warnings",
            "--print",
            "%(id)s\t%(title)s\t%(duration)s\t%(channel)s",
        ])
        .arg(url)
        .output()
        .context("failed to run yt-dlp, install it to read YouTube metadata")?;

    if !output.status.success() {
        return Err(anyhow!(
            "yt-dlp metadata failed: {}",
            stderr_tail(&output.stderr)
        ));
    }

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(parse_remote)
        .ok_or_else(|| anyhow!("yt-dlp returned an invalid video id"))
}

fn parse_remote(line: &str) -> Option<Remote> {
    let mut fields = line.splitn(4, '\t');
    let id = fields.next().filter(|id| valid_id(id))?;
    let title = clean(fields.next().unwrap_or_default());
    let duration_ms = fields.next().and_then(duration_ms).unwrap_or(0);
    let channel = clean(fields.next().unwrap_or_default());
    Some(Remote {
        id: id.to_string(),
        title,
        channel,
        duration_ms,
        url: format!("https://www.youtube.com/watch?v={id}"),
    })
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

pub struct Saved {
    pub path: PathBuf,
    pub created: bool,
}

pub fn save(remote: &Remote, dir: &Path) -> Result<Saved> {
    let source = fetch(remote)?;
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let dir =
        fs::canonicalize(dir).with_context(|| format!("failed to resolve {}", dir.display()))?;

    let extension = source
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|extension| PLAYABLE_EXTENSIONS.contains(&extension.as_str()))
        .ok_or_else(|| anyhow!("downloaded audio has an unsupported format"))?;
    let target = dir.join(format!("{}.{extension}", save_name(remote)));
    if target.parent() != Some(dir.as_path()) {
        bail!("refusing to save outside the target directory");
    }

    let created = install(&source, &target)?;
    if created {
        // Tags are cosmetic: the file name already carries artist and title for
        // the index, so a tag failure must not lose the saved track.
        let _ = write_tags(&target, &remote.title, &remote.channel);
    }
    Ok(Saved {
        path: target,
        created,
    })
}

const VIDEO_EXTENSIONS: [&str; 4] = ["mp4", "mkv", "webm", "mov"];

/// Download the video with yt-dlp, merging the best video and audio streams.
fn video_format(height: u32) -> String {
    format!("bestvideo[height<=?{height}]+bestaudio/best[height<=?{height}]")
}

pub fn save_video(remote: &Remote, dir: &Path, quality: Option<u32>) -> Result<Saved> {
    if !valid_id(&remote.id) {
        bail!("yt-dlp returned an invalid video id");
    }
    fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let dir =
        fs::canonicalize(dir).with_context(|| format!("failed to resolve {}", dir.display()))?;
    let name = save_name(remote);
    let format = video_format(quality.unwrap_or(DEFAULT_VIDEO_HEIGHT));

    for extension in VIDEO_EXTENSIONS {
        let target = dir.join(format!("{name}.{extension}"));
        if is_saved(&target) {
            return Ok(Saved {
                path: target,
                created: false,
            });
        }
    }

    let template = dir.join(format!("{}.%(ext)s", escape_template(&name)));
    let output = Command::new("yt-dlp")
        .args([
            "-f",
            &format,
            "--merge-output-format",
            "mp4",
            "--no-playlist",
            "--no-warnings",
            "--no-progress",
            "-o",
        ])
        .arg(&template)
        .arg(&remote.url)
        .output()
        .with_context(|| "failed to run yt-dlp, install it to download video")?;
    if !output.status.success() {
        bail!(
            "yt-dlp video download failed: {}",
            stderr_tail(&output.stderr)
        );
    }

    for extension in VIDEO_EXTENSIONS {
        let target = dir.join(format!("{name}.{extension}"));
        if is_saved(&target) {
            let canonical = fs::canonicalize(&target).unwrap_or(target);
            if canonical.parent() != Some(dir.as_path()) {
                bail!("refusing to save outside the target directory");
            }
            return Ok(Saved {
                path: canonical,
                created: true,
            });
        }
    }
    bail!("yt-dlp finished but no video file was created")
}

/// yt-dlp treats `%` in an output template as the start of a placeholder, so a
/// title such as `100% (live)` must be escaped or the file lands under a
/// different name than the one the caller looks for.
fn escape_template(name: &str) -> String {
    name.replace('%', "%%")
}

fn install(source: &Path, target: &Path) -> Result<bool> {
    if is_saved(target) {
        return Ok(false);
    }
    let parent = target
        .parent()
        .ok_or_else(|| anyhow!("save target has no parent directory"))?;
    let temp = parent.join(format!(".media-player-{}.tmp", std::process::id()));
    if let Err(error) = fs::copy(source, &temp) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("failed to copy {}", source.display()));
    }
    if let Err(error) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("failed to create {}", target.display()));
    }
    Ok(true)
}

fn is_saved(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
}

fn write_tags(path: &Path, title: &str, artist: &str) -> Result<()> {
    let mut tagged = lofty::read_from_path(path)?;
    if tagged.primary_tag().is_none() {
        let tag_type = tagged.primary_tag_type();
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| anyhow!("cannot create an audio tag"))?;
    if !title.is_empty() {
        tag.set_title(title.to_string());
    }
    if !artist.is_empty() {
        tag.set_artist(artist.to_string());
    }
    tagged.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

fn save_name(remote: &Remote) -> String {
    let title = sanitize_component(&remote.title);
    let artist = sanitize_component(&remote.channel);
    let stem = if artist.is_empty() || title.is_empty() {
        if title.is_empty() { artist } else { title }
    } else {
        format!("{artist} - {title}")
    };
    let mut stem: String = stem.chars().take(160).collect();
    while stem.len() > 160 {
        stem.pop();
    }
    let stem = stem.trim_matches(|character: char| character == ' ' || character == '.');
    if stem.is_empty() {
        remote.id.clone()
    } else {
        stem.to_string()
    }
}

fn sanitize_component(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len());
    let mut pending_space = false;
    for character in value.chars() {
        let character = if character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            ) {
            ' '
        } else {
            character
        };
        if character.is_whitespace() {
            pending_space = !cleaned.is_empty();
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(character);
    }
    cleaned
        .trim_matches(|character: char| character == ' ' || character == '.')
        .chars()
        .take(80)
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_string()
}

pub fn id_from_url(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    let id = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("v="))
        .filter(|id| valid_id(id))?;
    Some(id.to_string())
}

fn valid_id(id: &str) -> bool {
    id.len() == 11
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
    fn names_saved_tracks_from_artist_and_title() {
        let first = remote("Live/Take", "AC/DC: 1979");
        assert_eq!(save_name(&first), "AC DC 1979 - Live Take");

        let control = remote("safe\u{1b}[31m", "artist\nname");
        assert!(!save_name(&control).chars().any(char::is_control));

        let long = remote(&"t".repeat(500), &"a".repeat(500));
        assert_eq!(save_name(&long).chars().count(), 160);
    }

    #[test]
    fn saved_names_fall_back_to_the_video_id() {
        let mut fallback = remote("", "");
        assert_eq!(save_name(&fallback), "dQw4w9WgXcQ");
        fallback.channel = "Artist".to_string();
        assert_eq!(save_name(&fallback), "Artist");
        fallback.channel = String::new();
        fallback.title = "Title".to_string();
        assert_eq!(save_name(&fallback), "Title");
    }

    #[test]
    fn reads_video_ids_from_urls() {
        assert_eq!(
            id_from_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(
            id_from_url("https://www.youtube.com/watch?list=x&v=dQw4w9WgXcQ"),
            Some("dQw4w9WgXcQ".to_string())
        );
        assert_eq!(id_from_url("https://www.youtube.com/watch?v=../evil"), None);
        assert_eq!(id_from_url("https://www.youtube.com"), None);
    }

    #[test]
    fn install_never_overwrites_an_existing_file() {
        let root = std::env::temp_dir().join(format!(
            "media-player-save-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.m4a");
        fs::write(&source, b"new").unwrap();

        let target = root.join("target.m4a");
        fs::write(&target, b"old").unwrap();
        assert!(!install(&source, &target).unwrap());
        assert_eq!(fs::read(&target).unwrap(), b"old");

        let fresh = root.join("fresh.m4a");
        assert!(install(&source, &fresh).unwrap());
        assert_eq!(fs::read(&fresh).unwrap(), b"new");

        fs::remove_dir_all(root).unwrap();
    }

    fn remote(title: &str, channel: &str) -> Remote {
        Remote {
            id: "dQw4w9WgXcQ".to_string(),
            title: title.to_string(),
            channel: channel.to_string(),
            duration_ms: 0,
            url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_string(),
        }
    }

    #[test]
    fn picks_the_closest_duration_but_falls_back_to_the_first() {
        let mut long = remote("Long", "Artist");
        long.duration_ms = 300_000;
        let mut close = remote("Close", "Artist");
        close.duration_ms = 203_000;
        let mut wrong = remote("Wrong", "Artist");
        wrong.duration_ms = 60_000;

        let picked = best_match(vec![long.clone(), close.clone(), wrong.clone()], 200_000).unwrap();
        assert_eq!(picked.title, "Close");
        let picked = best_match(vec![long.clone(), wrong.clone()], 200_000).unwrap();
        assert_eq!(picked.title, "Long");
        let picked = best_match(vec![long.clone()], 0).unwrap();
        assert_eq!(picked.title, "Long");
        assert!(best_match(Vec::new(), 200_000).is_none());
    }

    #[test]
    fn validates_ids_and_durations() {
        assert!(valid_id("dQw4w9WgXcQ"));
        assert!(!valid_id("UCDKTjYg0GfYcnsu9sbfY-XQ"));
        assert!(!valid_id("dQw4w9WgXc"));
        assert!(!valid_id("dQw4w9WgXcQQ"));
        assert!(!valid_id("../outside"));
        assert!(!valid_id("id/with/slash"));
        assert!(!valid_id(""));
        assert_eq!(duration_ms("1.2345"), Some(1_235));
        assert_eq!(duration_ms("NaN"), None);
        assert_eq!(duration_ms("inf"), None);
        assert_eq!(duration_ms("-1"), None);
    }

    #[test]
    fn output_templates_escape_user_percents() {
        assert_eq!(escape_template("100% (live)"), "100%% (live)");
        assert_eq!(escape_template("100%%"), "100%%%%");
        assert_eq!(escape_template("%(title)s"), "%%(title)s");
    }

    #[test]
    fn video_saves_cap_the_height() {
        assert_eq!(
            video_format(1080),
            "bestvideo[height<=?1080]+bestaudio/best[height<=?1080]"
        );
        assert_eq!(
            video_format(720),
            "bestvideo[height<=?720]+bestaudio/best[height<=?720]"
        );
    }

    #[test]
    fn parses_one_remote_per_line_and_drops_channels() {
        let remote = parse_remote("fhsAiQTsw40\tTitle\t2581\tChannel").unwrap();
        assert_eq!(remote.id, "fhsAiQTsw40");
        assert_eq!(remote.title, "Title");
        assert_eq!(remote.channel, "Channel");
        assert_eq!(remote.duration_ms, 2_581_000);
        assert_eq!(remote.url, "https://www.youtube.com/watch?v=fhsAiQTsw40");
        assert!(parse_remote("UCDKTjYg0GfYcnsu9sbfY-XQ\tChannel\tNA\tChannel").is_none());
    }

    #[test]
    fn downloads_must_stay_in_the_cache_and_be_nonempty() {
        let root = std::env::temp_dir().join(format!(
            "media-player-youtube-test-{}-{:?}",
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
