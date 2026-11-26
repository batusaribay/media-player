mod config;
mod index;
mod matcher;
mod output;
mod player;
mod youtube;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::json;

use crate::config::Config;
use crate::index::Track;
use crate::matcher::Ranked;
use crate::output::{Reporter, clean_line, format_duration};

const EXIT_NO_MATCH: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_INDEX: u8 = 3;
const EXIT_NETWORK: u8 = 4;
const EXIT_PLAYBACK: u8 = 5;

#[derive(Parser, Debug)]
#[command(
    name = "music-player",
    version,
    about = "A Rust CLI to search and play music from a local library or YouTube",
    styles = clap::builder::Styles::plain(),
    after_help = "Examples:\n  music-player \"bohemian rhapsody\"\n  music-player search \"kind of blue\"\n  music-player youtube \"lofi hip hop\"\n  music-player --json --source youtube \"blue in green\""
)]
struct Cli {
    /// Song name or search query.
    query: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,

    /// Emit JSON to stdout.
    #[arg(long, global = true)]
    json: bool,

    /// Where to look for the song.
    #[arg(long, global = true, value_enum, default_value_t = Source::Auto)]
    source: Source,

    /// Maximum number of results.
    #[arg(long, global = true, default_value_t = 10)]
    limit: usize,

    /// Playback volume from 0.0 to 1.0.
    #[arg(long, global = true, value_parser = parse_volume)]
    volume: Option<f32>,

    /// Bypass the index cache for this run.
    #[arg(long, global = true)]
    no_cache: bool,

    /// Print the duration without playing.
    #[arg(long, global = true)]
    duration: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
enum Source {
    Auto,
    Local,
    Youtube,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Play the best match.
    Play {
        /// Song name or search query.
        query: String,
    },
    /// List ranked matches without playing.
    Search {
        /// Song name or search query.
        query: String,
    },
    /// Play from YouTube only.
    Youtube {
        /// Song name or search query.
        query: String,
    },
    /// Rebuild the local index.
    Scan,
    /// Print the resolved config.
    Config,
}

fn parse_volume(value: &str) -> std::result::Result<f32, String> {
    let volume = value
        .parse::<f32>()
        .map_err(|_| "must be a number".to_string())?;
    if volume.is_finite() && (0.0..=1.0).contains(&volume) {
        Ok(volume)
    } else {
        Err("must be a finite number from 0.0 to 1.0".to_string())
    }
}

struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn usage(message: impl Into<String>) -> Self {
        Self::new(EXIT_USAGE, message)
    }
}

fn contextual(code: u8, error: anyhow::Error) -> Failure {
    Failure::new(code, format!("{error:#}"))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if json {
                println!(
                    "{}",
                    json!({
                        "event": "error",
                        "code": failure.code,
                        "message": failure.message,
                    })
                );
            }
            eprintln!("music-player: {}", clean_line(&failure.message));
            ExitCode::from(failure.code)
        }
    }
}

fn run(cli: Cli) -> Result<(), Failure> {
    if cli.command.is_none() && cli.query.is_none() {
        let mut command = Cli::command();
        command
            .print_help()
            .map_err(|error| contextual(EXIT_USAGE, error.into()))?;
        println!();
        return Ok(());
    }

    let reporter = Reporter::new(cli.json);
    let config = Config::load().map_err(|error| contextual(EXIT_USAGE, error))?;
    let volume = cli.volume.unwrap_or(config.playback.volume);

    match cli.command {
        Some(Command::Config) => {
            if reporter.is_json() {
                reporter.emit(config.to_json());
            } else {
                print!("{}", config.to_toml());
            }
            Ok(())
        }
        Some(Command::Scan) => scan(&config, &reporter, cli.no_cache),
        Some(Command::Search { query }) => search(
            &config,
            &reporter,
            &query,
            cli.source,
            cli.limit,
            cli.no_cache,
        ),
        Some(Command::Play { query }) => play(
            &config,
            &reporter,
            &query,
            cli.source,
            cli.limit,
            volume,
            cli.duration,
            cli.no_cache,
        ),
        Some(Command::Youtube { query }) => {
            youtube_play(&config, &reporter, &query, volume, cli.duration)
        }
        None => {
            let query = cli.query.expect("query checked before config load");
            play(
                &config,
                &reporter,
                &query,
                cli.source,
                cli.limit,
                volume,
                cli.duration,
                cli.no_cache,
            )
        }
    }
}

fn scan(config: &Config, reporter: &Reporter, no_cache: bool) -> Result<(), Failure> {
    let roots = config.roots();
    let scan = index::load(&roots, !no_cache).map_err(|error| contextual(EXIT_INDEX, error))?;

    reporter.emit(json!({
        "event": "scan",
        "roots": roots.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "tracks": scan.tracks.len(),
        "probed": scan.probed,
        "reused": scan.reused,
        "skipped": scan.skipped,
        "cache": scan.cache.display().to_string(),
    }));

    if !reporter.is_json() {
        println!(
            "Indexed {} tracks from {} roots ({} probed, {} reused, {} skipped)",
            scan.tracks.len(),
            roots.len(),
            scan.probed,
            scan.reused,
            scan.skipped
        );
        println!("Cache: {}", clean_line(&scan.cache.display().to_string()));
    }
    Ok(())
}

fn search(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    limit: usize,
    no_cache: bool,
) -> Result<(), Failure> {
    let query = query.trim();
    if query.is_empty() {
        return Err(Failure::usage("empty query"));
    }
    let limit = limit.max(1);

    if matches!(source, Source::Auto | Source::Local) {
        let tracks = local_tracks(config, no_cache)?;
        let ranked = matcher::rank(tracks, query);
        if !ranked.is_empty() {
            let results: Vec<serde_json::Value> = ranked
                .iter()
                .take(limit)
                .enumerate()
                .map(|(position, hit)| {
                    json!({
                        "rank": position + 1,
                        "score": hit.score,
                        "title": &hit.track.title,
                        "artist": &hit.track.artist,
                        "album": &hit.track.album,
                        "duration_ms": hit.track.duration_ms,
                        "path": &hit.track.path,
                        "source": "local",
                    })
                })
                .collect();
            reporter.emit(json!({
                "event": "search",
                "query": query,
                "source": "local",
                "results": results,
            }));
            if !reporter.is_json() {
                for (position, hit) in ranked.iter().take(limit).enumerate() {
                    println!(
                        "{}. {}  {}",
                        position + 1,
                        describe(&hit.track),
                        clean_line(&hit.track.path)
                    );
                }
            }
            return Ok(());
        }
    }

    if matches!(source, Source::Auto | Source::Youtube) {
        let results =
            youtube::search(query, limit).map_err(|error| contextual(EXIT_NETWORK, error))?;
        if results.is_empty() {
            return Err(Failure::new(
                EXIT_NO_MATCH,
                format!("no YouTube match for \"{query}\""),
            ));
        }
        reporter.emit(json!({
            "event": "search",
            "query": query,
            "source": "youtube",
            "results": results.iter().enumerate().map(|(position, remote)| json!({
                "rank": position + 1,
                "title": &remote.title,
                "artist": &remote.channel,
                "duration_ms": remote.duration_ms,
                "url": &remote.url,
                "id": &remote.id,
                "source": "youtube",
            })).collect::<Vec<_>>(),
        }));
        if !reporter.is_json() {
            for (position, remote) in results.iter().enumerate() {
                println!(
                    "{}. {}  {}  {}",
                    position + 1,
                    clean_line(&remote.title),
                    format_duration(remote.duration_ms),
                    clean_line(&remote.url)
                );
            }
        }
        return Ok(());
    }

    Err(Failure::new(
        EXIT_NO_MATCH,
        format!("no match for \"{query}\""),
    ))
}

#[allow(clippy::too_many_arguments)]
fn play(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    _limit: usize,
    volume: f32,
    duration_only: bool,
    no_cache: bool,
) -> Result<(), Failure> {
    let query = query.trim();
    if query.is_empty() {
        return Err(Failure::usage("empty query"));
    }

    let remote_allowed =
        matches!(source, Source::Youtube) || (source == Source::Auto && config.network.enabled);
    let local_allowed = matches!(source, Source::Auto | Source::Local);

    if local_allowed {
        let tracks = local_tracks(config, no_cache)?;
        let ranked = matcher::rank(tracks, query);
        if let Some(top) = ranked.first() {
            let confident = top.score >= config.network.fallback_threshold;
            if confident || source == Source::Local || !remote_allowed {
                return play_local(reporter, top, duration_only, volume);
            }
            reporter.note(&format!(
                "No confident local match for \"{query}\", trying YouTube."
            ));
        } else if source == Source::Local || !remote_allowed {
            return Err(Failure::new(
                EXIT_NO_MATCH,
                format!("no local match for \"{query}\""),
            ));
        }
    }

    if !remote_allowed {
        return Err(Failure::new(
            EXIT_NO_MATCH,
            format!("no match for \"{query}\""),
        ));
    }

    let results = youtube::search(query, 1).map_err(|error| contextual(EXIT_NETWORK, error))?;
    let Some(remote) = results.into_iter().next() else {
        return Err(Failure::new(
            EXIT_NO_MATCH,
            format!("no YouTube match for \"{query}\""),
        ));
    };

    if duration_only {
        reporter.emit(json!({
            "event": "duration",
            "query": query,
            "source": "youtube",
            "title": &remote.title,
            "artist": &remote.channel,
            "duration_ms": remote.duration_ms,
            "url": &remote.url,
        }));
        if !reporter.is_json() {
            println!("{}", format_duration(remote.duration_ms));
        }
        return Ok(());
    }

    let path = youtube::fetch(&remote).map_err(|error| contextual(EXIT_NETWORK, error))?;
    reporter.emit(json!({
        "event": "play",
        "query": query,
        "source": "youtube",
        "id": &remote.id,
        "title": &remote.title,
        "artist": &remote.channel,
        "duration_ms": remote.duration_ms,
        "url": &remote.url,
        "path": path.display().to_string(),
    }));
    reporter.note(&format!(
        "Playing from YouTube: {} ({})",
        remote.title,
        format_duration(remote.duration_ms)
    ));
    player::play(&path, volume).map_err(|error| contextual(EXIT_PLAYBACK, error))
}

fn play_local(
    reporter: &Reporter,
    ranked: &Ranked,
    duration_only: bool,
    volume: f32,
) -> Result<(), Failure> {
    let track = &ranked.track;

    reporter.emit(json!({
        "event": if duration_only { "duration" } else { "play" },
        "source": "local",
        "title": &track.title,
        "artist": &track.artist,
        "album": &track.album,
        "duration_ms": track.duration_ms,
        "path": &track.path,
        "score": ranked.score,
    }));

    if duration_only {
        if !reporter.is_json() {
            println!("{}", format_duration(track.duration_ms));
        }
        return Ok(());
    }

    reporter.note(&format!("Playing: {}", describe(track)));
    player::play(Path::new(&track.path), volume).map_err(|error| contextual(EXIT_PLAYBACK, error))
}

fn youtube_play(
    _config: &Config,
    reporter: &Reporter,
    query: &str,
    volume: f32,
    duration_only: bool,
) -> Result<(), Failure> {
    let query = query.trim();
    if query.is_empty() {
        return Err(Failure::usage("empty query"));
    }

    let results = youtube::search(query, 1).map_err(|error| contextual(EXIT_NETWORK, error))?;
    let Some(remote) = results.into_iter().next() else {
        return Err(Failure::new(
            EXIT_NO_MATCH,
            format!("no YouTube match for \"{query}\""),
        ));
    };

    if duration_only {
        reporter.emit(json!({
            "event": "duration",
            "query": query,
            "source": "youtube",
            "title": &remote.title,
            "artist": &remote.channel,
            "duration_ms": remote.duration_ms,
            "url": &remote.url,
        }));
        if !reporter.is_json() {
            println!("{}", format_duration(remote.duration_ms));
        }
        return Ok(());
    }

    let path = youtube::fetch(&remote).map_err(|error| contextual(EXIT_NETWORK, error))?;
    reporter.emit(json!({
        "event": "play",
        "query": query,
        "source": "youtube",
        "id": &remote.id,
        "title": &remote.title,
        "artist": &remote.channel,
        "duration_ms": remote.duration_ms,
        "url": &remote.url,
        "path": path.display().to_string(),
    }));
    reporter.note(&format!(
        "Playing from YouTube: {} ({})",
        remote.title,
        format_duration(remote.duration_ms)
    ));
    player::play(&path, volume).map_err(|error| contextual(EXIT_PLAYBACK, error))
}

fn local_tracks(config: &Config, no_cache: bool) -> Result<Vec<Track>, Failure> {
    let roots: Vec<PathBuf> = config.roots();
    let scan = index::load(&roots, !no_cache).map_err(|error| contextual(EXIT_INDEX, error))?;
    Ok(scan.tracks)
}

fn describe(track: &Track) -> String {
    let duration = format_duration(track.duration_ms);
    let description = if track.artist.is_empty() {
        format!("{} ({duration})", track.title)
    } else {
        format!("{} - {} ({duration})", track.title, track.artist)
    };
    clean_line(&description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_volume_without_accepting_nan() {
        assert_eq!(parse_volume("0.5").unwrap(), 0.5);
        assert!(parse_volume("NaN").is_err());
        assert!(parse_volume("inf").is_err());
        assert!(parse_volume("-0.1").is_err());
        assert!(parse_volume("1.1").is_err());
        assert!(Cli::try_parse_from(["music-player", "--volume", "NaN", "song"]).is_err());
    }

    #[test]
    fn descriptions_cannot_inject_terminal_controls() {
        let track = Track {
            path: "/music/song.mp3".to_string(),
            title: "safe\u{1b}[31m".to_string(),
            artist: "artist\nname".to_string(),
            album: String::new(),
            duration_ms: 1_000,
            size: 0,
            mtime: 0,
        };
        let description = describe(&track);
        assert!(!description.chars().any(char::is_control));
        assert!(!description.contains('\u{1b}'));
    }
}
