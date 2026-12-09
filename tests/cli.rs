use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_media-player"))
}

fn run(args: &[&str]) -> Output {
    bin()
        .args(args)
        .output()
        .expect("failed to run media-player")
}

/// Keep the child away from the real config, cache, and music directories.
fn isolated(root: &Path) -> Command {
    let mut command = bin();
    command
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("XDG_CONFIG_HOME", root.join("xdg-config"))
        .env("XDG_CACHE_HOME", root.join("xdg-cache"))
        .env("APPDATA", root.join("appdata"))
        .env("LOCALAPPDATA", root.join("localappdata"));
    command
}

fn temp_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before the epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "media-player-{name}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("failed to create the test root");
    root
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_is_plain_and_successful() {
    let out = run(&["--help"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Usage: media-player"));
    assert!(text.contains("Commands:"));
    assert!(text.contains("radio"));
    assert!(!text.contains("Examples"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn version_matches_the_package() {
    let out = run(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        stdout(&out).trim(),
        format!("media-player {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn usage_errors_exit_with_two() {
    for args in [
        vec!["--bogus"],
        vec!["--volume", "2", "song"],
        vec!["play", "clip", "--from", "1:00"],
        vec!["save", "clip", "--quality", "720"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(stderr(&out).contains("error:"), "{args:?}");
    }

    let out = run(&["--duration", "list"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--duration"));
}

#[test]
fn json_errors_use_the_usage_code_and_stay_on_stdout() {
    let root = temp_root("empty-query");
    let out = isolated(&root)
        .args(["--json", "search", ""])
        .output()
        .expect("failed to run media-player");
    assert_eq!(out.status.code(), Some(2));
    assert!(!stdout(&out).contains('\u{1b}'));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&out).trim()).expect("valid error JSON");
    assert_eq!(value["event"], "error");
    assert_eq!(value["code"], 2);
    assert!(
        value["message"]
            .as_str()
            .is_some_and(|message| message.contains("empty query"))
    );
    fs::remove_dir_all(root).expect("failed to remove the test root");
}

#[test]
fn list_reports_the_scanned_library_as_json() {
    let root = temp_root("list");
    let music = root.join("music");
    let videos = root.join("videos");
    fs::create_dir_all(&music).expect("failed to create the music root");
    fs::create_dir_all(&videos).expect("failed to create the video root");
    let song = music.join("Artist - Song.mp3");
    fs::write(&song, b"not really audio").expect("failed to write the fake track");

    let config = format!(
        "[library]\nroots = [\"{}\"]\nvideo_dir = \"{}\"\n",
        music.to_string_lossy().replace('\\', "/"),
        videos.to_string_lossy().replace('\\', "/")
    );
    for home in [
        root.join("xdg-config"),
        root.join(".config"),
        root.join("appdata"),
    ] {
        let dir = home.join("media-player");
        fs::create_dir_all(&dir).expect("failed to create a config directory");
        fs::write(dir.join("config.toml"), &config).expect("failed to write the config");
    }

    let out = isolated(&root)
        .args(["list", "--json"])
        .output()
        .expect("failed to run media-player");
    assert!(out.status.success(), "{}", stderr(&out));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&out).trim()).expect("valid list JSON");
    assert_eq!(value["event"], "list");
    assert_eq!(value["music_count"], 1);
    assert_eq!(value["video_count"], 0);
    assert_eq!(value["music"][0]["title"], "Song");
    assert_eq!(value["music"][0]["artist"], "Artist");
    assert_eq!(
        Path::new(value["music"][0]["path"].as_str().expect("track path")),
        song.as_path()
    );
    fs::remove_dir_all(root).expect("failed to remove the test root");
}
