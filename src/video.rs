use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

pub struct WatchOptions {
    pub start: Option<String>,
    pub resume: bool,
    pub quality: Option<u32>,
    pub volume: Option<f32>,
    pub watch_later: PathBuf,
}

/// Arguments for mpv. Kept separate so the command line can be tested.
pub fn mpv_args(url: &str, options: &WatchOptions) -> Vec<String> {
    let mut args = vec![
        "--no-terminal".to_string(),
        "--force-window=yes".to_string(),
    ];
    if options.resume {
        args.push("--save-position-on-quit".to_string());
        args.push(format!(
            "--watch-later-directory={}",
            options.watch_later.display()
        ));
    } else {
        args.push("--no-resume-playback".to_string());
    }
    if let Some(start) = &options.start {
        args.push(format!("--start={start}"));
    }
    if let Some(quality) = options.quality {
        args.push(format!(
            "--ytdl-format=bestvideo[height<=?{quality}]+bestaudio/best"
        ));
    }
    if let Some(volume) = options.volume {
        args.push(format!("--volume={}", (volume * 100.0).round() as u32));
    }
    args.push(url.to_string());
    args
}

pub fn play(url: &str, options: &WatchOptions) -> Result<()> {
    std::fs::create_dir_all(&options.watch_later)
        .with_context(|| format!("failed to create {}", options.watch_later.display()))?;
    let status = Command::new("mpv")
        .args(mpv_args(url, options))
        .status()
        .context("failed to run mpv, install it to watch video")?;
    if !status.success() {
        bail!("mpv exited with {status}");
    }
    Ok(())
}

/// Arguments for an audio-only live stream.
pub fn radio_args(url: &str, volume: Option<f32>) -> Vec<String> {
    let mut args = vec![
        "--no-terminal".to_string(),
        "--no-video".to_string(),
        "--force-window=no".to_string(),
    ];
    if let Some(volume) = volume {
        args.push(format!("--volume={}", (volume * 100.0).round() as u32));
    }
    args.push(url.to_string());
    args
}

pub fn play_radio(url: &str, volume: Option<f32>) -> Result<()> {
    let status = Command::new("mpv")
        .args(radio_args(url, volume))
        .status()
        .context("failed to run mpv, install it to play radio")?;
    if !status.success() {
        bail!("mpv exited with {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(resume: bool) -> WatchOptions {
        WatchOptions {
            start: None,
            resume,
            quality: None,
            volume: None,
            watch_later: PathBuf::from("/tmp/media-player/watch_later"),
        }
    }

    #[test]
    fn resume_uses_a_private_watch_later_directory() {
        let args = mpv_args("https://example.com/v", &options(true));
        assert!(args.contains(&"--save-position-on-quit".to_string()));
        assert!(
            args.contains(&"--watch-later-directory=/tmp/media-player/watch_later".to_string())
        );
        assert!(args.contains(&"https://example.com/v".to_string()));
        assert!(!args.contains(&"--no-resume-playback".to_string()));
    }

    #[test]
    fn no_resume_disables_resume_playback() {
        let args = mpv_args("https://example.com/v", &options(false));
        assert!(args.contains(&"--no-resume-playback".to_string()));
        assert!(!args.contains(&"--save-position-on-quit".to_string()));
    }

    #[test]
    fn start_quality_and_volume_are_passed_to_mpv() {
        let mut watch = options(true);
        watch.start = Some("12:30".to_string());
        watch.quality = Some(720);
        watch.volume = Some(0.6);
        let args = mpv_args("https://example.com/v", &watch);
        assert!(args.contains(&"--start=12:30".to_string()));
        assert!(args.iter().any(|arg| arg.contains("height<=?720")));
        assert!(args.contains(&"--volume=60".to_string()));
    }

    #[test]
    fn radio_args_are_audio_only() {
        let args = radio_args("https://example.com/stream", Some(0.5));
        assert!(args.contains(&"--no-video".to_string()));
        assert!(args.contains(&"--no-terminal".to_string()));
        assert!(args.contains(&"--volume=50".to_string()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://example.com/stream")
        );
    }
}
