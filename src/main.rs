mod config;
mod daemon;
mod index;
mod matcher;
mod media;
mod output;
mod player;
mod playlist;
mod spotify;
mod video;
mod youtube;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use serde_json::json;

use crate::config::Config;
use crate::daemon::{LoopMode, Request, Response, Track as QueueTrack};
use crate::index::Track;
use crate::output::{Reporter, clean_line, format_duration};
use crate::youtube::Remote;

const EXIT_NO_MATCH: u8 = 1;
const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;

#[derive(Parser, Debug)]
#[command(
    name = "media-player",
    version,
    about = "A Rust CLI to play audio, video, and radio from local files or the web",
    styles = clap::builder::Styles::plain(),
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

    /// Maximum number of results (default: 10).
    #[arg(long, global = true, value_name = "LIMIT")]
    limit: Option<usize>,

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
    /// Play the best match, or resume when no query is given.
    Play {
        /// Song name, video URL or path, or search query.
        query: Option<String>,
        /// Play a video in mpv instead of audio.
        #[arg(long)]
        video: bool,
        /// Render the video in the terminal instead of an mpv window.
        #[arg(long, requires = "video")]
        terminal: bool,
        /// Start position for video: 30, 1:20, or 1:02:03.
        #[arg(
            long,
            value_name = "POS",
            requires = "video",
            allow_hyphen_values = true
        )]
        from: Option<String>,
        /// Do not resume video from the last position.
        #[arg(long, requires = "video")]
        no_resume: bool,
        /// Maximum video height, e.g. 720 or 1080.
        #[arg(
            long,
            value_name = "HEIGHT",
            requires = "video",
            value_parser = parse_quality
        )]
        quality: Option<u32>,
    },
    /// List ranked matches without playing.
    Search {
        /// Song name or search query.
        query: String,
    },
    /// List local music and videos.
    List {
        /// Only list local music.
        #[arg(long, conflicts_with = "video")]
        music: bool,
        /// Only list local videos.
        #[arg(long)]
        video: bool,
        /// Only entries whose title, artist, album, or path contains TEXT.
        #[arg(long, value_name = "TEXT")]
        filter: Option<String>,
        /// Print the file path after each entry.
        #[arg(long)]
        paths: bool,
    },
    /// Play from YouTube only.
    Youtube {
        /// Song name or search query.
        query: String,
    },
    /// Play an internet radio stream or a configured station.
    Radio {
        /// Station name from the config, or a stream URL.
        station: Option<String>,
        /// List configured stations.
        #[arg(long)]
        list: bool,
    },
    /// Save a YouTube track to the local library.
    Save {
        /// Song name or search query. Defaults to the current YouTube track.
        query: Option<String>,
        /// Directory to save into. Defaults to library.download_dir.
        #[arg(long, value_name = "DIR")]
        to: Option<PathBuf>,
        /// Download the video instead of the audio.
        #[arg(long)]
        video: bool,
        /// Maximum video height to save (default 1080).
        #[arg(long, value_name = "HEIGHT", requires = "video", value_parser = parse_quality)]
        quality: Option<u32>,
    },
    /// Manage the queue.
    Queue {
        #[command(subcommand)]
        command: QueueCommand,
    },
    /// Manage saved playlists.
    Playlist {
        #[command(subcommand)]
        command: PlaylistCommand,
    },
    /// Pause playback.
    Pause,
    /// Resume playback.
    Resume,
    /// Play the next track.
    Next,
    /// Play the previous track.
    #[command(alias = "prev")]
    Previous,
    /// Get or set the volume.
    Volume {
        #[arg(value_parser = parse_volume)]
        value: Option<f32>,
    },
    /// Show the player state.
    Status,
    /// Set or show the loop mode.
    Loop { mode: Option<LoopMode> },
    /// Seek within the current track.
    Seek {
        /// Position: 30, 1:20, 1:02:03, or relative +10 / -5.
        #[arg(allow_hyphen_values = true)]
        position: String,
    },
    /// Stop playback.
    Stop,
    /// Stop the daemon.
    Quit,
    /// Run the daemon in the foreground.
    Daemon,
    /// Rebuild the local index.
    Scan,
    /// Print the resolved config.
    Config,
}

#[derive(Subcommand, Debug)]
enum QueueCommand {
    /// Add a track to the queue.
    Add {
        /// Song name or search query.
        query: String,
    },
    /// List the queue.
    List,
    /// Shuffle the tracks after the current one.
    Shuffle,
}

#[derive(Subcommand, Debug)]
enum PlaylistCommand {
    /// List saved playlists.
    List,
    /// Show the entries of a playlist.
    Show { name: String },
    /// Replace the queue with a playlist.
    Play {
        name: String,
        /// Shuffle the entries before playing.
        #[arg(long)]
        shuffle: bool,
    },
    /// Save the current queue as a playlist.
    Save { name: String },
    /// Add a track to a playlist.
    Add { name: String, query: String },
    /// Remove an entry from a playlist by its 1-based index.
    Remove { name: String, index: usize },
    /// Delete a playlist.
    Delete { name: String },
    /// Import an m3u file into the playlist directory.
    Import { file: PathBuf },
    /// Write a playlist to an m3u file.
    Export { name: String, file: PathBuf },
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

fn parse_quality(value: &str) -> std::result::Result<u32, String> {
    let height = value
        .parse::<u32>()
        .map_err(|_| "must be a number such as 720".to_string())?;
    if (144..=4320).contains(&height) {
        Ok(height)
    } else {
        Err("must be between 144 and 4320".to_string())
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
                output::line(
                    json!({
                        "event": "error",
                        "code": failure.code,
                        "message": failure.message,
                    })
                    .to_string(),
                );
            }
            eprintln!("media-player: {}", clean_line(&failure.message));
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
        output::line("");
        return Ok(());
    }

    // Silently ignoring --duration would be surprising on commands that play
    // or download anyway.
    if cli.duration
        && !matches!(
            cli.command.as_ref(),
            None | Some(Command::Play { .. }) | Some(Command::Youtube { .. })
        )
    {
        return Err(Failure::usage(
            "--duration only applies to play, youtube, or a bare query",
        ));
    }

    let reporter = Reporter::new(cli.json);
    let config = Config::load().map_err(|error| contextual(EXIT_FAILURE, error))?;

    match cli.command {
        Some(Command::Config) => {
            if reporter.is_json() {
                reporter.emit(config.to_json());
            } else {
                output::raw(&config.to_toml());
            }
            Ok(())
        }
        Some(Command::Scan) => scan(&config, &reporter, cli.no_cache),
        Some(Command::Search { query }) => search(
            &config,
            &reporter,
            &query,
            cli.source,
            cli.limit.unwrap_or(10),
            cli.no_cache,
        ),
        Some(Command::List {
            music,
            video,
            filter,
            paths,
        }) => list(
            &reporter,
            ListRequest {
                config: &config,
                music_only: music,
                video_only: video,
                filter: filter.as_deref(),
                paths,
                limit: cli.limit,
                no_cache: cli.no_cache,
            },
        ),
        Some(Command::Play {
            query,
            video,
            terminal,
            from,
            no_resume,
            quality,
        }) => {
            if video {
                let Some(query) = query.as_deref() else {
                    return Err(Failure::usage("--video needs a query or URL"));
                };
                if cli.duration {
                    return Err(Failure::usage("--duration does not apply to video"));
                }
                return play_video(
                    &reporter,
                    VideoRequest {
                        config: &config,
                        query,
                        source: cli.source,
                        start: from,
                        resume: !no_resume,
                        quality,
                        terminal,
                        volume: cli.volume,
                        no_cache: cli.no_cache,
                    },
                );
            }
            match query {
                Some(query) => play_query(
                    &config,
                    &reporter,
                    &query,
                    cli.source,
                    cli.volume,
                    cli.duration,
                    cli.no_cache,
                ),
                None => {
                    if cli.duration {
                        return Err(Failure::usage("--duration needs a query"));
                    }
                    send(&reporter, request("resume"))
                }
            }
        }
        Some(Command::Youtube { query }) => play_query(
            &config,
            &reporter,
            &query,
            Source::Youtube,
            cli.volume,
            cli.duration,
            cli.no_cache,
        ),
        Some(Command::Radio { station, list }) => {
            radio(&config, &reporter, station.as_deref(), list, cli.volume)
        }
        Some(Command::Save {
            query,
            to,
            video,
            quality,
        }) => save(
            &config,
            &reporter,
            SaveRequest {
                query,
                to,
                video,
                quality,
                source: cli.source,
                no_cache: cli.no_cache,
            },
        ),
        Some(Command::Queue { command }) => match command {
            QueueCommand::Add { query } => {
                queue_add(&config, &reporter, &query, cli.source, cli.no_cache)
            }
            QueueCommand::List => send(&reporter, request("queue_list")),
            QueueCommand::Shuffle => send(&reporter, request("shuffle")),
        },
        Some(Command::Playlist { command }) => playlist_command(
            &config,
            &reporter,
            command,
            cli.source,
            cli.volume,
            cli.no_cache,
        ),
        Some(Command::Pause) => send(&reporter, request("pause")),
        Some(Command::Resume) => send(&reporter, request("resume")),
        Some(Command::Next) => send(&reporter, request("next")),
        Some(Command::Previous) => send(&reporter, request("previous")),
        Some(Command::Volume { value }) => {
            let mut request = request("volume");
            request.volume = value.or(cli.volume);
            send(&reporter, request)
        }
        Some(Command::Status) => send(&reporter, request("status")),
        Some(Command::Loop { mode }) => {
            let mut request = request("loop");
            request.mode = mode;
            send(&reporter, request)
        }
        Some(Command::Seek { position }) => {
            let mut request = request("seek");
            request.position = Some(position);
            send(&reporter, request)
        }
        Some(Command::Stop) => send(&reporter, request("stop")),
        Some(Command::Quit) => send(&reporter, request("quit")),
        Some(Command::Daemon) => daemon::run().map_err(|error| contextual(EXIT_FAILURE, error)),
        None => {
            let query = cli.query.expect("query checked before config load");
            play_query(
                &config,
                &reporter,
                &query,
                cli.source,
                cli.volume,
                cli.duration,
                cli.no_cache,
            )
        }
    }
}

fn scan(config: &Config, reporter: &Reporter, no_cache: bool) -> Result<(), Failure> {
    let roots = config.roots();
    let tracks = index::load(&roots, !no_cache).map_err(|error| contextual(EXIT_FAILURE, error))?;
    let video_roots = config.video_roots();
    let videos = index::load_videos(&video_roots, !no_cache)
        .map_err(|error| contextual(EXIT_FAILURE, error))?;

    reporter.emit(json!({
        "event": "scan",
        "roots": roots.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "tracks": tracks.tracks.len(),
        "probed": tracks.probed,
        "reused": tracks.reused,
        "skipped": tracks.skipped,
        "cache": tracks.cache.display().to_string(),
        "video_roots": video_roots.iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "videos": videos.tracks.len(),
        "video_probed": videos.probed,
        "video_reused": videos.reused,
        "video_skipped": videos.skipped,
        "video_cache": videos.cache.display().to_string(),
    }));

    if !reporter.is_json() {
        output::line(format!(
            "Indexed {} tracks from {} roots ({} probed, {} reused, {} skipped)",
            tracks.tracks.len(),
            roots.len(),
            tracks.probed,
            tracks.reused,
            tracks.skipped
        ));
        output::line(format!(
            "Indexed {} videos from {} roots ({} probed, {} reused, {} skipped)",
            videos.tracks.len(),
            video_roots.len(),
            videos.probed,
            videos.reused,
            videos.skipped
        ));
        output::line(format!(
            "Cache: {}",
            clean_line(&tracks.cache.display().to_string())
        ));
        output::line(format!(
            "Video cache: {}",
            clean_line(&videos.cache.display().to_string())
        ));
    }
    Ok(())
}

struct ListRequest<'a> {
    config: &'a Config,
    music_only: bool,
    video_only: bool,
    filter: Option<&'a str>,
    paths: bool,
    limit: Option<usize>,
    no_cache: bool,
}

fn list(reporter: &Reporter, request: ListRequest<'_>) -> Result<(), Failure> {
    let ListRequest {
        config,
        music_only,
        video_only,
        filter,
        paths,
        limit,
        no_cache,
    } = request;
    let include_music = !video_only;
    let include_video = !music_only;
    let needle = filter
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(matcher::fold);

    let mut music = if include_music {
        local_tracks(config, no_cache)?
    } else {
        Vec::new()
    };
    let mut videos = if include_video {
        video_tracks(config, no_cache)?
    } else {
        Vec::new()
    };

    if let Some(needle) = &needle {
        music.retain(|track| matches_filter(track, needle));
        videos.retain(|track| matches_filter(track, needle));
    }

    music.sort_by(|a, b| {
        matcher::fold(&a.artist)
            .cmp(&matcher::fold(&b.artist))
            .then_with(|| matcher::fold(&a.album).cmp(&matcher::fold(&b.album)))
            .then_with(|| matcher::fold(&a.title).cmp(&matcher::fold(&b.title)))
            .then_with(|| a.path.cmp(&b.path))
    });
    videos.sort_by(|a, b| {
        matcher::fold(&a.title)
            .cmp(&matcher::fold(&b.title))
            .then_with(|| a.path.cmp(&b.path))
    });

    if let Some(limit) = limit {
        let limit = limit.max(1);
        music.truncate(limit);
        videos.truncate(limit);
    }

    reporter.emit(json!({
        "event": "list",
        "roots": config.roots().iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "video_roots": config.video_roots().iter().map(|path| path.display().to_string()).collect::<Vec<_>>(),
        "music_count": music.len(),
        "video_count": videos.len(),
        "music": music.iter().map(|track| track_json(track, "music")).collect::<Vec<_>>(),
        "videos": videos.iter().map(|track| track_json(track, "video")).collect::<Vec<_>>(),
    }));

    if !reporter.is_json() {
        let both = include_music && include_video;
        if both {
            if !music.is_empty() {
                output::line("Music");
                for track in &music {
                    print_list_entry(track, true, paths);
                }
            }
            if !videos.is_empty() {
                if !music.is_empty() {
                    output::line("");
                }
                output::line("Videos");
                for track in &videos {
                    print_list_entry(track, false, paths);
                }
            }
            if music.is_empty() && videos.is_empty() {
                output::line("No music or videos found.");
            }
        } else if include_music {
            if music.is_empty() {
                output::line("No music found.");
            }
            for track in &music {
                print_list_entry(track, true, paths);
            }
        } else {
            if videos.is_empty() {
                output::line("No videos found.");
            }
            for track in &videos {
                print_list_entry(track, false, paths);
            }
        }
    }
    Ok(())
}

fn matches_filter(track: &Track, needle: &str) -> bool {
    let haystack = matcher::fold(&format!(
        "{} {} {} {}",
        track.title, track.artist, track.album, track.path
    ));
    haystack.contains(needle)
}

fn track_json(track: &Track, kind: &str) -> serde_json::Value {
    json!({
        "kind": kind,
        "title": &track.title,
        "artist": &track.artist,
        "album": &track.album,
        "duration_ms": track.duration_ms,
        "path": &track.path,
    })
}

fn print_list_entry(track: &Track, music: bool, paths: bool) {
    let entry = if music {
        describe(track)
    } else {
        clean_line(&track.title)
    };
    if paths {
        output::line(format!("{entry}  {}", clean_line(&track.path)));
    } else {
        output::line(entry);
    }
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
    if let Some(link) = spotify::parse(query) {
        return search_spotify(reporter, query, &link);
    }
    if spotify::looks_like_link(query) {
        return Err(spotify_link_error(query));
    }
    let limit = limit.max(1);
    let remote_allowed =
        matches!(source, Source::Youtube) || (source == Source::Auto && config.network.enabled);
    let local_allowed = matches!(source, Source::Auto | Source::Local);

    let mut local_hits = Vec::new();
    if local_allowed {
        let tracks = local_tracks(config, no_cache)?;
        local_hits = matcher::rank(tracks, query);
    }
    let confident = local_hits
        .first()
        .is_some_and(|hit| hit.score >= config.network.fallback_threshold);

    let mut remote_hits = Vec::new();
    let mut remote_error = None;
    if remote_allowed {
        match youtube::search(query, limit) {
            Ok(results) => remote_hits = results,
            Err(error) => remote_error = Some(error),
        }
    }

    if local_hits.is_empty() && remote_hits.is_empty() {
        return match remote_error {
            Some(error) => Err(contextual(EXIT_FAILURE, error)),
            None => Err(Failure::new(
                EXIT_NO_MATCH,
                format!("no match for \"{query}\""),
            )),
        };
    }
    if let Some(error) = &remote_error {
        reporter.note(&format!(
            "YouTube search failed, showing local results: {error:#}"
        ));
    }

    enum Entry<'a> {
        Local(&'a matcher::Ranked),
        Remote(&'a youtube::Remote),
    }

    // A confident local match comes first; otherwise show YouTube first and
    // keep local hits as a fallback, which is what makes a query like
    // "lofi live stream" return the stream instead of one loose local file.
    let mut entries = Vec::new();
    if confident {
        entries.extend(local_hits.iter().map(Entry::Local));
        entries.extend(remote_hits.iter().map(Entry::Remote));
    } else {
        entries.extend(remote_hits.iter().map(Entry::Remote));
        entries.extend(local_hits.iter().map(Entry::Local));
    }
    entries.truncate(limit);

    let has_local = entries.iter().any(|entry| matches!(entry, Entry::Local(_)));
    let has_remote = entries
        .iter()
        .any(|entry| matches!(entry, Entry::Remote(_)));
    let source_label = match (has_local, has_remote) {
        (true, true) => "mixed",
        (true, false) => "local",
        (false, true) => "youtube",
        (false, false) => "none",
    };

    let results: Vec<serde_json::Value> = entries
        .iter()
        .enumerate()
        .map(|(position, entry)| match entry {
            Entry::Local(hit) => json!({
                "rank": position + 1,
                "score": hit.score,
                "title": &hit.track.title,
                "artist": &hit.track.artist,
                "album": &hit.track.album,
                "duration_ms": hit.track.duration_ms,
                "path": &hit.track.path,
                "source": "local",
            }),
            Entry::Remote(remote) => json!({
                "rank": position + 1,
                "title": &remote.title,
                "artist": &remote.channel,
                "duration_ms": remote.duration_ms,
                "url": &remote.url,
                "id": &remote.id,
                "source": "youtube",
            }),
        })
        .collect();
    reporter.emit(json!({
        "event": "search",
        "query": query,
        "source": source_label,
        "results": results,
    }));

    if !reporter.is_json() {
        for (position, entry) in entries.iter().enumerate() {
            match entry {
                Entry::Local(hit) => output::line(format!(
                    "{}. {}  {}",
                    position + 1,
                    describe(&hit.track),
                    clean_line(&hit.track.path)
                )),
                Entry::Remote(remote) => output::line(format!(
                    "{}. {}  {}  {}",
                    position + 1,
                    clean_line(&remote.title),
                    format_duration(remote.duration_ms),
                    clean_line(&remote.url)
                )),
            }
        }
    }
    Ok(())
}

fn spotify_link_error(query: &str) -> Failure {
    Failure::usage(format!(
        "unsupported Spotify link \"{query}\"; paste the full open.spotify.com link for a track, album, playlist, or artist"
    ))
}

fn search_text(artist: &str, title: &str) -> String {
    let artist = artist.trim();
    let title = title.trim();
    if artist.is_empty() {
        title.to_string()
    } else if title.is_empty() {
        artist.to_string()
    } else {
        format!("{artist} {title}")
    }
}

fn describe_spotify_track(track: &spotify::Track) -> String {
    if track.artist.is_empty() {
        clean_line(&track.title)
    } else {
        clean_line(&format!("{} - {}", track.title, track.artist))
    }
}

fn describe_spotify(collection: &spotify::Collection) -> String {
    match collection.kind {
        spotify::Kind::Track => collection
            .tracks
            .first()
            .map(describe_spotify_track)
            .unwrap_or_default(),
        kind => format!(
            "Spotify {}: {} ({} tracks)",
            kind.label(),
            clean_line(&collection.name),
            collection.tracks.len()
        ),
    }
}

fn remote_allowed(source: Source, config: &Config) -> bool {
    matches!(source, Source::Youtube) || (source == Source::Auto && config.network.enabled)
}

fn local_tracks_for(
    config: &Config,
    source: Source,
    no_cache: bool,
) -> Result<Option<Vec<Track>>, Failure> {
    if matches!(source, Source::Auto | Source::Local) {
        Ok(Some(local_tracks(config, no_cache)?))
    } else {
        Ok(None)
    }
}

/// Turn a Spotify collection into queue entries. Local copies win when they are
/// confident, and the rest are resolved by the daemon when their turn comes.
fn spotify_tracks(
    config: &Config,
    collection: &spotify::Collection,
    local: Option<&[Track]>,
    source: Source,
) -> Vec<QueueTrack> {
    let remote = remote_allowed(source, config);
    let threshold = config.network.fallback_threshold;
    let album = if collection.kind == spotify::Kind::Album {
        collection.name.clone()
    } else {
        String::new()
    };
    let mut tracks = Vec::new();
    for item in &collection.tracks {
        if !item.playable {
            continue;
        }
        let query = search_text(&item.artist, &item.title);
        if let Some(local) = local
            && let Some((score, track)) = matcher::best(local, &query)
            && score >= threshold
        {
            tracks.push(local_queue_track(track));
            continue;
        }
        if remote {
            tracks.push(QueueTrack {
                title: item.title.clone(),
                artist: item.artist.clone(),
                album: album.clone(),
                duration_ms: item.duration_ms,
                path: String::new(),
                source: "spotify".to_string(),
                url: Some(item.url.clone()),
                query: Some(query),
            });
        }
    }
    tracks
}

struct Expanded {
    kind: Option<spotify::Kind>,
    name: String,
    tracks: Vec<QueueTrack>,
}

fn expand(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    no_cache: bool,
) -> Result<Expanded, Failure> {
    let Some(link) = spotify::parse(query) else {
        if spotify::looks_like_link(query) {
            return Err(spotify_link_error(query));
        }
        let track = resolve_track(config, reporter, query, source, no_cache, true)?;
        return Ok(Expanded {
            kind: None,
            name: String::new(),
            tracks: vec![track],
        });
    };

    let collection = spotify::fetch(&link).map_err(|error| contextual(EXIT_FAILURE, error))?;
    reporter.note(&describe_spotify(&collection));
    let local = local_tracks_for(config, source, no_cache)?;
    let tracks = spotify_tracks(config, &collection, local.as_deref(), source);
    if tracks.is_empty() {
        let message = if source == Source::Local {
            format!("no local match for this Spotify {}", link.kind.label())
        } else {
            format!("no playable tracks in this Spotify {}", link.kind.label())
        };
        return Err(Failure::new(EXIT_NO_MATCH, message));
    }
    Ok(Expanded {
        kind: Some(collection.kind),
        name: collection.name.clone(),
        tracks,
    })
}

fn search_spotify(reporter: &Reporter, query: &str, link: &spotify::Link) -> Result<(), Failure> {
    let collection = spotify::fetch(link).map_err(|error| contextual(EXIT_FAILURE, error))?;
    reporter.emit(json!({
        "event": "search",
        "query": query,
        "source": "spotify",
        "kind": collection.kind.label(),
        "name": &collection.name,
        "results": collection.tracks.iter().enumerate().map(|(position, track)| json!({
            "rank": position + 1,
            "title": &track.title,
            "artist": &track.artist,
            "duration_ms": track.duration_ms,
            "url": &track.url,
            "source": "spotify",
            "playable": track.playable,
        })).collect::<Vec<_>>(),
    }));
    if !reporter.is_json() {
        for (position, track) in collection.tracks.iter().enumerate() {
            let state = if track.playable { "" } else { "  unplayable" };
            output::line(format!(
                "{}. {}  {}  {}{state}",
                position + 1,
                describe_spotify_track(track),
                format_duration(track.duration_ms),
                clean_line(&track.url)
            ));
        }
    }
    Ok(())
}

fn play_query(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    volume: Option<f32>,
    duration_only: bool,
    no_cache: bool,
) -> Result<(), Failure> {
    let query = query.trim();
    if query.is_empty() {
        return Err(Failure::usage("empty query"));
    }

    let expanded = expand(config, reporter, query, source, no_cache)?;

    if duration_only {
        if expanded.tracks.len() == 1 {
            let track = &expanded.tracks[0];
            reporter.emit(json!({
                "event": "duration",
                "source": &track.source,
                "title": &track.title,
                "artist": &track.artist,
                "duration_ms": track.duration_ms,
                "path": &track.path,
                "url": &track.url,
            }));
            if !reporter.is_json() {
                output::line(format_duration(track.duration_ms));
            }
        } else {
            let duration_ms = total_duration(&expanded.tracks);
            reporter.emit(json!({
                "event": "duration",
                "source": "spotify",
                "kind": expanded.kind.map(|kind| kind.label()),
                "name": &expanded.name,
                "tracks": expanded.tracks.len(),
                "duration_ms": duration_ms,
            }));
            if !reporter.is_json() {
                output::line(format_duration(duration_ms));
            }
        }
        return Ok(());
    }

    let single = expanded.tracks.len() == 1;
    let mut request = request(if single { "play" } else { "play_queue" });
    if single {
        request.track = expanded.tracks.into_iter().next();
    } else {
        request.tracks = Some(expanded.tracks);
    }
    request.volume = volume;
    send(reporter, request)
}

fn queue_add(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    no_cache: bool,
) -> Result<(), Failure> {
    let query = query.trim();
    if query.is_empty() {
        return Err(Failure::usage("empty query"));
    }

    let expanded = expand(config, reporter, query, source, no_cache)?;
    let mut request = request("queue_add");
    request.tracks = Some(expanded.tracks);
    send(reporter, request)
}

fn playlist_command(
    config: &Config,
    reporter: &Reporter,
    command: PlaylistCommand,
    source: Source,
    volume: Option<f32>,
    no_cache: bool,
) -> Result<(), Failure> {
    match command {
        PlaylistCommand::List => {
            let names = playlist::list().map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_list",
                "playlists": &names,
            }));
            if !reporter.is_json() {
                if names.is_empty() {
                    output::line("No playlists.");
                }
                for name in &names {
                    output::line(clean_line(name));
                }
            }
            Ok(())
        }
        PlaylistCommand::Show { name } => {
            let path = playlist_file(&name)?;
            let entries = playlist::read(&path).map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist",
                "name": clean_line(&name),
                "path": path.display().to_string(),
                "entries": entries.iter().map(playlist_entry_json).collect::<Vec<_>>(),
            }));
            if !reporter.is_json() {
                if entries.is_empty() {
                    output::line("Playlist is empty.");
                }
                for (index, entry) in entries.iter().enumerate() {
                    output::line(format!(
                        "{}. {}  {}",
                        index + 1,
                        describe_playlist_entry(entry),
                        clean_line(&entry.location)
                    ));
                }
            }
            Ok(())
        }
        PlaylistCommand::Play { name, shuffle } => {
            let path = playlist_file(&name)?;
            let mut entries =
                playlist::read(&path).map_err(|error| contextual(EXIT_FAILURE, error))?;
            if shuffle {
                fastrand::shuffle(&mut entries);
            }
            let tracks = playlist_tracks(config, reporter, &path, entries, source, no_cache)?;
            let mut request = request("play_queue");
            request.tracks = Some(tracks);
            request.volume = volume;
            send(reporter, request)
        }
        PlaylistCommand::Save { name } => {
            let queue = daemon_queue()?;
            if queue.is_empty() {
                return Err(Failure::new(EXIT_NO_MATCH, "queue is empty"));
            }
            let entries: Vec<playlist::Entry> = queue
                .iter()
                .map(|track| playlist::Entry {
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    duration_ms: track.duration_ms,
                    location: match track.source.as_str() {
                        "youtube" | "spotify" => {
                            track.url.clone().unwrap_or_else(|| track.path.clone())
                        }
                        _ => track.path.clone(),
                    },
                })
                .collect();
            let path =
                playlist::path_for(&name).map_err(|error| contextual(EXIT_FAILURE, error))?;
            playlist::write(&path, &entries).map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_save",
                "name": clean_line(&name),
                "path": path.display().to_string(),
                "entries": entries.len(),
            }));
            if !reporter.is_json() {
                output::line(format!(
                    "Saved {} entries to {}",
                    entries.len(),
                    path.display()
                ));
            }
            Ok(())
        }
        PlaylistCommand::Add { name, query } => {
            if let Some(link) = spotify::parse(&query) {
                let collection =
                    spotify::fetch(&link).map_err(|error| contextual(EXIT_FAILURE, error))?;
                let entries: Vec<playlist::Entry> = collection
                    .tracks
                    .iter()
                    .filter(|track| track.playable)
                    .map(|track| playlist::Entry {
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                        duration_ms: track.duration_ms,
                        location: track.url.clone(),
                    })
                    .collect();
                if entries.is_empty() {
                    return Err(Failure::new(
                        EXIT_NO_MATCH,
                        format!("Spotify {} has no playable tracks", link.kind.label()),
                    ));
                }
                let path = playlist::add_entries(&name, &entries)
                    .map_err(|error| contextual(EXIT_FAILURE, error))?;
                reporter.emit(json!({
                    "event": "playlist_add",
                    "name": clean_line(&name),
                    "path": path.display().to_string(),
                    "entries": entries.len(),
                }));
                if !reporter.is_json() {
                    output::line(format!(
                        "Added {} track(s) from Spotify {} {} to {}",
                        entries.len(),
                        link.kind.label(),
                        clean_line(&collection.name),
                        path.display()
                    ));
                }
                return Ok(());
            }
            if spotify::looks_like_link(&query) {
                return Err(spotify_link_error(&query));
            }
            let resolved = resolve(config, reporter, &query, source, no_cache)?;
            let entry = match resolved {
                Resolved::Local(track) => playlist::Entry {
                    title: track.title,
                    artist: track.artist,
                    duration_ms: track.duration_ms,
                    location: track.path,
                },
                Resolved::Remote(remote) => playlist::Entry {
                    title: remote.title,
                    artist: remote.channel,
                    duration_ms: remote.duration_ms,
                    location: remote.url,
                },
            };
            let path = playlist::add_entry(&name, entry.clone())
                .map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_add",
                "name": clean_line(&name),
                "path": path.display().to_string(),
                "entry": playlist_entry_json(&entry),
            }));
            if !reporter.is_json() {
                output::line(format!(
                    "Added {} to {}",
                    describe_playlist_entry(&entry),
                    path.display()
                ));
            }
            Ok(())
        }
        PlaylistCommand::Remove { name, index } => {
            let removed = playlist::remove_entry(&name, index)
                .map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_remove",
                "name": clean_line(&name),
                "entry": playlist_entry_json(&removed),
            }));
            if !reporter.is_json() {
                output::line(format!("Removed {}", describe_playlist_entry(&removed)));
            }
            Ok(())
        }
        PlaylistCommand::Delete { name } => {
            let path = playlist::delete(&name).map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_delete",
                "name": clean_line(&name),
                "path": path.display().to_string(),
            }));
            if !reporter.is_json() {
                output::line(format!("Deleted {}", path.display()));
            }
            Ok(())
        }
        PlaylistCommand::Import { file } => {
            let path = playlist::import(&file).map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_import",
                "source": file.display().to_string(),
                "path": path.display().to_string(),
            }));
            if !reporter.is_json() {
                output::line(format!("Imported {}", path.display()));
            }
            Ok(())
        }
        PlaylistCommand::Export { name, file } => {
            playlist::export(&name, &file).map_err(|error| contextual(EXIT_FAILURE, error))?;
            reporter.emit(json!({
                "event": "playlist_export",
                "name": clean_line(&name),
                "path": file.display().to_string(),
            }));
            if !reporter.is_json() {
                output::line(format!("Exported {}", file.display()));
            }
            Ok(())
        }
    }
}

fn playlist_file(name: &str) -> Result<PathBuf, Failure> {
    if name.ends_with(".m3u") || name.contains(['/', '\\']) {
        let candidate = Path::new(name);
        if candidate.is_file() {
            return Ok(candidate.to_path_buf());
        }
    }
    playlist::path_for(name).map_err(|error| contextual(EXIT_FAILURE, error))
}

fn playlist_tracks(
    config: &Config,
    reporter: &Reporter,
    path: &Path,
    entries: Vec<playlist::Entry>,
    source: Source,
    no_cache: bool,
) -> Result<Vec<QueueTrack>, Failure> {
    let base = path.parent();
    let mut local: Option<Vec<Track>> = None;
    let mut tracks = Vec::new();
    for entry in entries {
        if let Some(link) = spotify::parse(&entry.location) {
            if local.is_none() && matches!(source, Source::Auto | Source::Local) {
                local = Some(local_tracks(config, no_cache)?);
            }
            let collection = if link.kind == spotify::Kind::Track
                && !entry.title.is_empty()
                && !entry.artist.is_empty()
            {
                // The m3u already carries what the embed would tell us, so a
                // saved track costs no request.
                spotify::Collection {
                    kind: spotify::Kind::Track,
                    name: entry.title.clone(),
                    tracks: vec![spotify::Track {
                        title: entry.title.clone(),
                        artist: entry.artist.clone(),
                        duration_ms: entry.duration_ms,
                        url: entry.location.clone(),
                        playable: true,
                    }],
                }
            } else {
                spotify::fetch(&link).map_err(|error| contextual(EXIT_FAILURE, error))?
            };
            let resolved = spotify_tracks(config, &collection, local.as_deref(), source);
            if resolved.is_empty() {
                reporter.note(&format!(
                    "Skipping Spotify {} with no playable tracks",
                    link.kind.label()
                ));
            }
            tracks.extend(resolved);
            continue;
        }
        if is_web_url(&entry.location) {
            let remote =
                youtube::info(&entry.location).map_err(|error| contextual(EXIT_FAILURE, error))?;
            let file = youtube::fetch(&remote).map_err(|error| contextual(EXIT_FAILURE, error))?;
            tracks.push(QueueTrack {
                title: remote.title,
                artist: remote.channel,
                album: String::new(),
                duration_ms: remote.duration_ms,
                path: file.display().to_string(),
                source: "youtube".to_string(),
                url: Some(remote.url),
                query: None,
            });
            continue;
        }

        let mut location = PathBuf::from(&entry.location);
        if location.is_relative()
            && let Some(base) = base
        {
            location = base.join(location);
        }
        if !location.is_file() {
            reporter.note(&format!(
                "Skipping missing playlist entry {}",
                location.display()
            ));
            continue;
        }
        match index::track_for_path(&location) {
            Some(track) => tracks.push(local_queue_track(&track)),
            None => reporter.note(&format!(
                "Skipping unreadable playlist entry {}",
                location.display()
            )),
        }
    }
    if tracks.is_empty() {
        return Err(Failure::new(
            EXIT_NO_MATCH,
            format!("playlist {} has no playable entries", path.display()),
        ));
    }
    Ok(tracks)
}

fn daemon_queue() -> Result<Vec<QueueTrack>, Failure> {
    let response =
        daemon::request(request("queue_list")).map_err(|error| contextual(EXIT_FAILURE, error))?;
    if !response.ok {
        return Err(Failure::new(
            EXIT_FAILURE,
            response
                .error
                .unwrap_or_else(|| "the daemon rejected the command".to_string()),
        ));
    }
    Ok(response.queue.unwrap_or_default())
}

fn playlist_entry_json(entry: &playlist::Entry) -> serde_json::Value {
    json!({
        "title": clean_line(&entry.title),
        "artist": clean_line(&entry.artist),
        "duration_ms": entry.duration_ms,
        "location": clean_line(&entry.location),
    })
}

fn describe_playlist_entry(entry: &playlist::Entry) -> String {
    let description = if entry.artist.is_empty() {
        entry.title.clone()
    } else {
        format!("{} - {}", entry.title, entry.artist)
    };
    clean_line(&description)
}

fn resolve_track(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    no_cache: bool,
    fetch: bool,
) -> Result<QueueTrack, Failure> {
    match resolve(config, reporter, query, source, no_cache)? {
        Resolved::Local(track) => Ok(local_queue_track(&track)),
        Resolved::Remote(remote) => {
            let path = if fetch {
                youtube::fetch(&remote)
                    .map_err(|error| contextual(EXIT_FAILURE, error))?
                    .display()
                    .to_string()
            } else {
                String::new()
            };
            Ok(QueueTrack {
                title: remote.title,
                artist: remote.channel,
                album: String::new(),
                duration_ms: remote.duration_ms,
                path,
                source: "youtube".to_string(),
                url: Some(remote.url),
                query: None,
            })
        }
    }
}

enum Resolved {
    Local(Track),
    Remote(Remote),
}

fn resolve(
    config: &Config,
    reporter: &Reporter,
    query: &str,
    source: Source,
    no_cache: bool,
) -> Result<Resolved, Failure> {
    let mut duration_hint = None;
    let query = match spotify::parse(query) {
        Some(link) if link.kind == spotify::Kind::Track => {
            let collection =
                spotify::fetch(&link).map_err(|error| contextual(EXIT_FAILURE, error))?;
            let item = collection
                .tracks
                .into_iter()
                .find(|track| track.playable)
                .ok_or_else(|| Failure::new(EXIT_NO_MATCH, "this Spotify track is not playable"))?;
            duration_hint = (item.duration_ms > 0).then_some(item.duration_ms);
            reporter.note(&format!("Spotify track: {}", describe_spotify_track(&item)));
            search_text(&item.artist, &item.title)
        }
        Some(link) => {
            return Err(Failure::usage(format!(
                "{} links need play, queue add, or playlist add; save takes one track",
                link.kind.label()
            )));
        }
        None => {
            if spotify::looks_like_link(query) {
                return Err(spotify_link_error(query));
            }
            query.to_string()
        }
    };
    let query = query.as_str();

    let remote_allowed = remote_allowed(source, config);
    let local_allowed = matches!(source, Source::Auto | Source::Local);

    if remote_allowed && is_web_url(query) {
        let remote = youtube::info(query).map_err(|error| contextual(EXIT_FAILURE, error))?;
        return Ok(Resolved::Remote(remote));
    }

    if local_allowed {
        let tracks = local_tracks(config, no_cache)?;
        let ranked = matcher::rank(tracks, query);
        if let Some(top) = ranked.first() {
            let confident = top.score >= config.network.fallback_threshold;
            if confident || source == Source::Local || !remote_allowed {
                return Ok(Resolved::Local(top.track.clone()));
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

    let limit = if duration_hint.is_some() { 5 } else { 1 };
    let results = youtube::search(query, limit).map_err(|error| contextual(EXIT_FAILURE, error))?;
    let remote = match duration_hint {
        Some(duration_ms) => youtube::best_match(results, duration_ms),
        None => results.into_iter().next(),
    }
    .ok_or_else(|| Failure::new(EXIT_NO_MATCH, format!("no YouTube match for \"{query}\"")))?;
    Ok(Resolved::Remote(remote))
}

fn radio(
    config: &Config,
    reporter: &Reporter,
    station: Option<&str>,
    list: bool,
    volume: Option<f32>,
) -> Result<(), Failure> {
    if list {
        if reporter.is_json() {
            let stations: Vec<_> = config
                .radio
                .iter()
                .map(|station| serde_json::json!({"name": station.name, "url": station.url}))
                .collect();
            reporter.emit(serde_json::json!({
                "event": "radio_list",
                "stations": stations,
            }));
        } else if config.radio.is_empty() {
            output::line("No radio stations configured.");
        } else {
            for station in &config.radio {
                output::line(format!("{}  {}", clean_line(&station.name), station.url));
            }
        }
        return Ok(());
    }

    let Some(station) = station else {
        return Err(Failure::usage(
            "radio needs a station name or URL; run `media-player radio --list`",
        ));
    };
    let station = station.trim();
    if spotify::looks_like_link(station) {
        return Err(Failure::usage("Spotify links are not radio streams"));
    }
    let (name, url) = if let Some(saved) = config.station(station) {
        (saved.name.clone(), saved.url.clone())
    } else if station.starts_with("http://") || station.starts_with("https://") {
        (String::new(), station.to_string())
    } else {
        return Err(Failure::new(
            EXIT_NO_MATCH,
            format!("no radio station named \"{station}\"; run `media-player radio --list`"),
        ));
    };

    reporter.emit(serde_json::json!({
        "event": "radio",
        "station": &name,
        "url": &url,
    }));
    if !reporter.is_json() {
        let label = if name.is_empty() { &url } else { &name };
        reporter.note(&format!("Playing {label} with mpv"));
    }
    video::play_radio(&url, volume).map_err(|error| contextual(EXIT_FAILURE, error))
}

fn is_web_url(query: &str) -> bool {
    query.starts_with("http://") || query.starts_with("https://")
}

fn direct_video_source(query: &str) -> Option<String> {
    if is_web_url(query) || query.starts_with("file://") {
        return Some(query.to_string());
    }
    let path = Path::new(query);
    path.is_file().then(|| {
        path.canonicalize()
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .into_owned()
    })
}

struct VideoRequest<'a> {
    config: &'a Config,
    query: &'a str,
    source: Source,
    start: Option<String>,
    resume: bool,
    quality: Option<u32>,
    terminal: bool,
    volume: Option<f32>,
    no_cache: bool,
}

fn play_video(reporter: &Reporter, request: VideoRequest<'_>) -> Result<(), Failure> {
    let VideoRequest {
        config,
        query,
        source,
        start,
        resume,
        quality,
        terminal,
        volume,
        no_cache,
    } = request;
    let query = query.trim();
    if query.is_empty() {
        return Err(Failure::usage("empty query"));
    }
    if spotify::looks_like_link(query) {
        return Err(Failure::usage(
            "--video takes a video URL or path, not a Spotify link",
        ));
    }

    let (url, title) = if let Some(url) = direct_video_source(query) {
        (url, String::new())
    } else {
        let local_allowed = matches!(source, Source::Auto | Source::Local);
        let remote_allowed =
            matches!(source, Source::Youtube) || (source == Source::Auto && config.network.enabled);

        let mut local = None;
        if local_allowed {
            let ranked = matcher::rank(video_tracks(config, no_cache)?, query);
            if let Some(top) = ranked.first() {
                let confident = top.score >= config.network.fallback_threshold;
                if confident || source == Source::Local || !remote_allowed {
                    local = Some(top.track.clone());
                } else {
                    reporter.note(&format!(
                        "No confident local video match for \"{query}\", trying YouTube."
                    ));
                }
            } else if source == Source::Local || !remote_allowed {
                return Err(Failure::new(
                    EXIT_NO_MATCH,
                    format!("no local video match for \"{query}\""),
                ));
            }
        }

        if let Some(track) = local {
            (track.path, track.title)
        } else if remote_allowed {
            let remote = youtube::search(query, 1)
                .map_err(|error| contextual(EXIT_FAILURE, error))?
                .into_iter()
                .next()
                .ok_or_else(|| {
                    Failure::new(EXIT_NO_MATCH, format!("no YouTube match for \"{query}\""))
                })?;
            (remote.url, remote.title)
        } else {
            return Err(Failure::new(
                EXIT_NO_MATCH,
                format!("no video match for \"{query}\""),
            ));
        }
    };

    let options = video::WatchOptions {
        start,
        resume,
        quality,
        terminal,
        volume,
        watch_later: config::cache_dir().join("watch_later"),
    };

    reporter.emit(json!({
        "event": "play",
        "kind": "video",
        "url": &url,
        "title": &title,
        "resume": resume,
        "quality": quality,
    }));
    if !reporter.is_json() {
        let label = if title.is_empty() { &url } else { &title };
        reporter.note(&format!("Playing {label} with mpv"));
    }

    video::play(&url, &options).map_err(|error| contextual(EXIT_FAILURE, error))
}

struct SaveRequest {
    query: Option<String>,
    to: Option<PathBuf>,
    video: bool,
    quality: Option<u32>,
    source: Source,
    no_cache: bool,
}

fn save(config: &Config, reporter: &Reporter, request: SaveRequest) -> Result<(), Failure> {
    // Saving is a download command. A fuzzy local match must not block fetching
    // a YouTube variant, so auto resolves to YouTube here.
    let source = save_source(request.source);
    let remote = match request.query.as_deref() {
        Some(query) => {
            let query = query.trim();
            if query.is_empty() {
                return Err(Failure::usage("empty query"));
            }
            match resolve(config, reporter, query, source, request.no_cache)? {
                Resolved::Remote(remote) => remote,
                Resolved::Local(track) => {
                    return Err(Failure::new(
                        EXIT_NO_MATCH,
                        format!("already in the local library: {}", track.path),
                    ));
                }
            }
        }
        None => current_remote()?,
    };

    let dir = request
        .to
        .map(|path| config::expand_path(&path))
        .unwrap_or_else(|| {
            if request.video {
                config.video_dir()
            } else {
                config.download_dir()
            }
        });
    let saved = if request.video {
        youtube::save_video(&remote, &dir, request.quality)
    } else {
        youtube::save(&remote, &dir)
    }
    .map_err(|error| contextual(EXIT_FAILURE, error))?;
    let path = saved.path.display().to_string();

    reporter.emit(json!({
        "event": "save",
        "kind": if request.video { "video" } else { "audio" },
        "title": &remote.title,
        "artist": &remote.channel,
        "path": &path,
        "created": saved.created,
        "source": "youtube",
    }));
    if !reporter.is_json() {
        let path = clean_line(&path);
        if saved.created {
            output::line(format!("Saved {path}"));
        } else {
            output::line(format!("Already saved: {path}"));
        }
    }
    Ok(())
}

fn save_source(source: Source) -> Source {
    match source {
        Source::Auto => Source::Youtube,
        other => other,
    }
}

fn current_remote() -> Result<Remote, Failure> {
    let response =
        daemon::request(request("status")).map_err(|error| contextual(EXIT_FAILURE, error))?;
    if !response.ok {
        return Err(Failure::new(
            EXIT_FAILURE,
            response
                .error
                .unwrap_or_else(|| "the daemon rejected the command".to_string()),
        ));
    }
    let track = response
        .status
        .and_then(|status| status.track)
        .ok_or_else(|| Failure::new(EXIT_NO_MATCH, "nothing is playing"))?;
    if track.source != "youtube" {
        return Err(Failure::new(
            EXIT_NO_MATCH,
            "the current track is already in the local library",
        ));
    }
    let url = track
        .url
        .ok_or_else(|| Failure::new(EXIT_FAILURE, "the current track has no YouTube URL"))?;
    let id = youtube::id_from_url(&url)
        .ok_or_else(|| Failure::new(EXIT_FAILURE, "cannot read the current YouTube video id"))?;
    Ok(Remote {
        id,
        title: track.title,
        channel: track.artist,
        duration_ms: track.duration_ms,
        url,
    })
}

fn local_queue_track(track: &Track) -> QueueTrack {
    QueueTrack {
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        duration_ms: track.duration_ms,
        path: track.path.clone(),
        source: "local".to_string(),
        url: None,
        query: None,
    }
}

fn request(command: &str) -> Request {
    Request {
        token: String::new(),
        command: command.to_string(),
        track: None,
        tracks: None,
        volume: None,
        mode: None,
        position: None,
    }
}

fn send(reporter: &Reporter, request: Request) -> Result<(), Failure> {
    let response = daemon::request(request).map_err(|error| contextual(EXIT_FAILURE, error))?;
    if !response.ok {
        return Err(Failure::new(
            EXIT_FAILURE,
            response
                .error
                .unwrap_or_else(|| "the daemon rejected the command".to_string()),
        ));
    }

    if reporter.is_json() {
        let value = serde_json::to_value(&response).unwrap_or_else(|_| json!({"ok": true}));
        reporter.emit(value);
    } else {
        print_response(&response);
    }
    Ok(())
}

fn print_response(response: &Response) {
    if let Some(note) = response
        .status
        .as_ref()
        .and_then(|status| status.note.as_deref())
    {
        output::line(format!("note: {}", clean_line(note)));
    }
    if let Some(queue) = &response.queue {
        if queue.is_empty() {
            output::line("Queue is empty");
            return;
        }
        let current = response
            .status
            .as_ref()
            .and_then(|status| status.queue_index);
        for (index, track) in queue.iter().enumerate() {
            let marker = if Some(index) == current { ">" } else { " " };
            output::line(format!(
                "{marker} {}. {}  {}",
                index + 1,
                describe_queue_track(track),
                format_duration(track.duration_ms)
            ));
        }
        return;
    }

    let Some(status) = &response.status else {
        return;
    };
    let volume = status.volume;
    let loop_label = status.loop_mode.label();
    match &status.track {
        Some(track) => {
            let position = format_duration(status.position_ms);
            let duration = format_duration(track.duration_ms);
            let index = status.queue_index.map(|index| index + 1).unwrap_or(0);
            output::line(format!(
                "{}: {}  {} / {}  volume {:.2}  loop {}  queue {}/{}",
                status.state,
                describe_queue_track(track),
                position,
                duration,
                volume,
                loop_label,
                index,
                status.queue_len
            ));
        }
        None => {
            output::line(format!(
                "{}: no track  volume {:.2}  loop {}  queue {}",
                status.state, volume, loop_label, status.queue_len
            ));
        }
    }
}

fn total_duration(tracks: &[QueueTrack]) -> u64 {
    tracks
        .iter()
        .fold(0u64, |total, track| total.saturating_add(track.duration_ms))
}

fn describe_queue_track(track: &QueueTrack) -> String {
    let description = if track.artist.is_empty() {
        track.title.clone()
    } else {
        format!("{} - {}", track.title, track.artist)
    };
    clean_line(&description)
}

fn local_tracks(config: &Config, no_cache: bool) -> Result<Vec<Track>, Failure> {
    let roots: Vec<PathBuf> = config.roots();
    let scan = index::load(&roots, !no_cache).map_err(|error| contextual(EXIT_FAILURE, error))?;
    Ok(scan.tracks)
}

fn video_tracks(config: &Config, no_cache: bool) -> Result<Vec<Track>, Failure> {
    let roots = config.video_roots();
    let scan =
        index::load_videos(&roots, !no_cache).map_err(|error| contextual(EXIT_FAILURE, error))?;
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
    fn expands_spotify_collections_into_lazy_tracks() {
        let collection = spotify::Collection {
            kind: spotify::Kind::Album,
            name: "Divide".to_string(),
            tracks: vec![
                spotify::Track {
                    title: "Eraser".to_string(),
                    artist: "Ed Sheeran".to_string(),
                    duration_ms: 227_426,
                    url: "https://open.spotify.com/track/7qiZfU4dY1lWllzX7mPBI3".to_string(),
                    playable: true,
                },
                spotify::Track {
                    title: "Unavailable".to_string(),
                    artist: "Ed Sheeran".to_string(),
                    duration_ms: 1000,
                    url: "https://open.spotify.com/track/7qiZfU4dY1lWllzX7mPBI4".to_string(),
                    playable: false,
                },
            ],
        };
        let config = Config::default();
        let tracks = spotify_tracks(&config, &collection, None, Source::Auto);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].source, "spotify");
        assert_eq!(tracks[0].album, "Divide");
        assert_eq!(tracks[0].query.as_deref(), Some("Ed Sheeran Eraser"));
        assert!(tracks[0].path.is_empty());
        assert_eq!(
            tracks[0].url.as_deref(),
            Some("https://open.spotify.com/track/7qiZfU4dY1lWllzX7mPBI3")
        );
    }

    #[test]
    fn spotify_tracks_prefer_a_confident_local_copy() {
        let collection = spotify::Collection {
            kind: spotify::Kind::Playlist,
            name: "Mix".to_string(),
            tracks: vec![spotify::Track {
                title: "So What".to_string(),
                artist: "Miles Davis".to_string(),
                duration_ms: 545_000,
                url: "https://open.spotify.com/track/7qiZfU4dY1lWllzX7mPBI3".to_string(),
                playable: true,
            }],
        };
        let local = vec![Track {
            path: "/music/miles.mp3".to_string(),
            title: "So What".to_string(),
            artist: "Miles Davis".to_string(),
            album: "Kind of Blue".to_string(),
            duration_ms: 545_000,
            size: 1,
            mtime: 1,
        }];
        let config = Config::default();
        let tracks = spotify_tracks(&config, &collection, Some(&local), Source::Auto);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].source, "local");
        assert_eq!(tracks[0].path, "/music/miles.mp3");
        assert!(tracks[0].query.is_none());
    }

    #[test]
    fn builds_search_text_from_artist_and_title() {
        assert_eq!(
            search_text("Ed Sheeran", "Shape of You"),
            "Ed Sheeran Shape of You"
        );
        assert_eq!(search_text("", "Shape of You"), "Shape of You");
        assert_eq!(search_text("Ed Sheeran", ""), "Ed Sheeran");
    }

    #[test]
    fn validates_volume_without_accepting_nan() {
        assert_eq!(parse_volume("0.5").unwrap(), 0.5);
        assert!(parse_volume("NaN").is_err());
        assert!(parse_volume("inf").is_err());
        assert!(parse_volume("-0.1").is_err());
        assert!(parse_volume("1.1").is_err());
        assert!(Cli::try_parse_from(["media-player", "--volume", "NaN", "song"]).is_err());
    }

    #[test]
    fn parses_daemon_commands() {
        let cli = Cli::try_parse_from(["media-player", "queue", "add", "song"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Queue {
                command: QueueCommand::Add { .. }
            })
        ));
        let cli = Cli::try_parse_from(["media-player", "loop", "queue"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Loop {
                mode: Some(LoopMode::Queue)
            })
        ));
        let cli = Cli::try_parse_from(["media-player", "play"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Play {
                query: None,
                video: false,
                ..
            })
        ));
        let cli = Cli::try_parse_from(["media-player", "save"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Save {
                query: None,
                to: None,
                video: false,
                quality: None,
            })
        ));
        let cli =
            Cli::try_parse_from(["media-player", "save", "song", "--to", "/srv/music"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Save {
                query: Some(query),
                to: Some(to),
                video: false,
                quality: None,
            }) if query == "song" && to.as_path().to_str() == Some("/srv/music")
        ));
        let cli = Cli::try_parse_from(["media-player", "save", "clip", "--video"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Save { video: true, .. })
        ));
        let cli = Cli::try_parse_from([
            "media-player",
            "save",
            "clip",
            "--video",
            "--quality",
            "720",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Save {
                quality: Some(720),
                ..
            })
        ));
        assert!(Cli::try_parse_from(["media-player", "save", "clip", "--quality", "720"]).is_err());
        let cli = Cli::try_parse_from([
            "media-player",
            "play",
            "--video",
            "a video",
            "--from",
            "1:20",
            "--quality",
            "720",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Play {
                video: true,
                from: Some(from),
                quality: Some(720),
                no_resume: false,
                ..
            }) if from == "1:20"
        ));
        assert!(
            Cli::try_parse_from(["media-player", "play", "x", "--video", "--quality", "1"])
                .is_err()
        );
        assert!(Cli::try_parse_from(["media-player", "play", "x", "--from", "1:00"]).is_err());
        let cli = Cli::try_parse_from([
            "media-player",
            "list",
            "--video",
            "--filter",
            "talk",
            "--paths",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::List {
                music: false,
                video: true,
                filter: Some(filter),
                paths: true,
            }) if filter == "talk"
        ));
        let cli = Cli::try_parse_from(["media-player", "list", "--music"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::List { music: true, .. })
        ));
        let cli = Cli::try_parse_from(["media-player", "queue", "shuffle"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Queue {
                command: QueueCommand::Shuffle
            })
        ));
        let cli = Cli::try_parse_from(["media-player", "playlist", "play", "chill", "--shuffle"])
            .unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Playlist {
                command: PlaylistCommand::Play { name, shuffle: true }
            }) if name == "chill"
        ));
        let cli =
            Cli::try_parse_from(["media-player", "play", "clip", "--video", "--terminal"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Play {
                video: true,
                terminal: true,
                ..
            })
        ));
        let cli = Cli::try_parse_from(["media-player", "seek", "1:20"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Seek { position }) if position == "1:20"
        ));
        let cli = Cli::try_parse_from(["media-player", "seek", "-5"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Seek { position }) if position == "-5"
        ));
        let cli = Cli::try_parse_from(["media-player", "radio", "groove"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Radio {
                station: Some(station),
                list: false,
            }) if station == "groove"
        ));
        let cli = Cli::try_parse_from(["media-player", "radio", "--list"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Radio { list: true, .. })
        ));
    }

    #[test]
    fn total_duration_saturates() {
        let mut first = QueueTrack {
            title: "a".to_string(),
            artist: String::new(),
            album: String::new(),
            duration_ms: u64::MAX,
            path: String::new(),
            source: "local".to_string(),
            url: None,
            query: None,
        };
        let second = first.clone();
        assert_eq!(total_duration(&[first.clone(), second]), u64::MAX);
        first.duration_ms = 1_500;
        assert_eq!(total_duration(&[first]), 1_500);
    }

    #[test]
    fn saving_defaults_to_youtube() {
        assert_eq!(save_source(Source::Auto), Source::Youtube);
        assert_eq!(save_source(Source::Local), Source::Local);
        assert_eq!(save_source(Source::Youtube), Source::Youtube);
    }

    #[test]
    fn validates_quality_heights() {
        assert_eq!(parse_quality("720").unwrap(), 720);
        assert!(parse_quality("1").is_err());
        assert!(parse_quality("4321").is_err());
        assert!(parse_quality("high").is_err());
    }

    #[test]
    fn direct_video_sources_cover_urls_and_local_files() {
        assert_eq!(
            direct_video_source("https://example.com/v"),
            Some("https://example.com/v".to_string())
        );
        assert_eq!(
            direct_video_source("file:///tmp/v.mp4"),
            Some("file:///tmp/v.mp4".to_string())
        );
        assert_eq!(direct_video_source("no such video"), None);

        let directory = std::env::temp_dir().join(format!(
            "media-player-video-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("clip.mp4");
        std::fs::write(&path, b"not really a video").unwrap();
        let direct = direct_video_source(path.to_str().unwrap()).unwrap();
        assert!(Path::new(&direct).is_absolute());
        assert_eq!(
            Path::new(&direct).canonicalize().unwrap(),
            path.canonicalize().unwrap()
        );
        std::fs::remove_dir_all(directory).unwrap();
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
