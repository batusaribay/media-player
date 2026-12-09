use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};

pub struct WatchOptions {
    pub start: Option<String>,
    pub resume: bool,
    pub quality: Option<u32>,
    pub terminal: bool,
    pub volume: Option<f32>,
    pub watch_later: PathBuf,
}

/// Arguments for mpv. Kept separate so the command line can be tested.
pub fn mpv_args(url: &str, options: &WatchOptions) -> Vec<String> {
    let mut args = vec!["--msg-level=all=error".to_string()];
    if options.terminal {
        args.push("--force-window=no".to_string());
        args.push("--input-terminal=yes".to_string());
        args.push(format!("--vo={}", terminal_output()));
    } else {
        args.push("--force-window=yes".to_string());
    }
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
    if options.resume
        && let Err(error) = std::fs::create_dir_all(&options.watch_later)
    {
        // A read-only cache should cost the resume position, not the video.
        eprintln!(
            "media-player: cannot store video positions in {}: {error}",
            options.watch_later.display()
        );
    }
    let args = mpv_args(url, options);
    if options.terminal {
        run_mpv_terminal(&args, "watch video")
    } else {
        run_mpv(&args, "watch video")
    }
}

/// Pick the best mpv video output the current terminal is likely to support.
fn terminal_output() -> &'static str {
    if std::env::var_os("KITTY_WINDOW_ID").is_some() {
        return "kitty";
    }
    match std::env::var("TERM_PROGRAM") {
        Ok(program)
            if program.eq_ignore_ascii_case("ghostty")
                || program.eq_ignore_ascii_case("wezterm") =>
        {
            return "kitty";
        }
        _ => {}
    }
    match std::env::var("TERM") {
        Ok(term) if term.contains("foot") => "sixel",
        _ => "tct",
    }
}

fn run_mpv(args: &[String], action: &str) -> Result<()> {
    let output = Command::new("mpv")
        .args(args)
        .output()
        .with_context(|| format!("failed to run mpv, install it to {action}"))?;
    if !output.status.success() {
        let mut diagnostics = output.stdout;
        diagnostics.extend_from_slice(&output.stderr);
        bail!("{}", mpv_failure(&output.status, &diagnostics));
    }
    Ok(())
}

/// Terminal video output must write to the real terminal and read keys from
/// it, so only stderr is captured for diagnostics.
fn run_mpv_terminal(args: &[String], action: &str) -> Result<()> {
    let output = Command::new("mpv")
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("failed to run mpv, install it to {action}"))?;
    if !output.status.success() {
        bail!("{}", mpv_failure(&output.status, &output.stderr));
    }
    Ok(())
}

fn mpv_failure(status: &ExitStatus, stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let detail = summarize_stderr(&stderr);
    let mut message = format!("mpv exited with {status}");
    if !detail.is_empty() {
        message.push_str(&format!(": {detail}"));
    }
    if stream_refused(&stderr) {
        message.push_str(
            " YouTube refused the stream. Retry, or save it first with `media-player save --video <query>` and open the file.",
        );
    }
    message
}

fn summarize_stderr(stderr: &str) -> String {
    let mut lines: Vec<String> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.contains("://"))
        .map(|line| {
            if line.chars().count() > 160 {
                let mut short: String = line.chars().take(157).collect();
                short.push_str("...");
                short
            } else {
                line.to_string()
            }
        })
        .collect();
    if lines.len() > 4 {
        lines = lines.split_off(lines.len() - 4);
    }
    lines.join(" | ")
}

fn stream_refused(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    stderr.contains("403") || stderr.contains("forbidden") || stderr.contains("googlevideo")
}

/// Arguments for an audio-only live stream.
pub fn radio_args(url: &str, volume: Option<f32>) -> Vec<String> {
    let mut args = vec![
        "--msg-level=all=error".to_string(),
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
    run_mpv(&radio_args(url, volume), "play radio")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(resume: bool) -> WatchOptions {
        WatchOptions {
            start: None,
            resume,
            quality: None,
            terminal: false,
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
    fn terminal_mode_uses_a_terminal_video_output() {
        let mut watch = options(true);
        watch.terminal = true;
        let args = mpv_args("https://example.com/v", &watch);
        assert!(args.contains(&"--force-window=no".to_string()));
        assert!(args.contains(&"--input-terminal=yes".to_string()));
        assert!(args.iter().any(|arg| arg.starts_with("--vo=")));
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
    fn stderr_summaries_keep_the_last_four_short_lines() {
        assert_eq!(summarize_stderr("a\n b \n\nc\nd\ne"), "b | c | d | e");
        assert_eq!(
            summarize_stderr("Failed to open https://example.com/v\nNo streams"),
            "No streams"
        );
        let long = "x".repeat(200);
        let summary = summarize_stderr(&long);
        assert_eq!(summary.chars().count(), 160);
        assert!(summary.ends_with("..."));
    }

    #[test]
    fn detects_refused_streams() {
        assert!(stream_refused("[ffmpeg] https: HTTP error 403 Forbidden"));
        assert!(stream_refused(
            "Failed to open https://rr2---sn-x.googlevideo.com/videoplayback"
        ));
        assert!(!stream_refused("No video or audio streams selected."));
    }

    #[test]
    fn radio_args_are_audio_only() {
        let args = radio_args("https://example.com/stream", Some(0.5));
        assert!(args.contains(&"--no-video".to_string()));
        assert!(args.contains(&"--msg-level=all=error".to_string()));
        assert!(args.contains(&"--volume=50".to_string()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://example.com/stream")
        );
    }
}
