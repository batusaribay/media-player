use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::config;
use crate::media::{self, Action};
use crate::player::Playback;
use crate::youtube;

// A Spotify playlist can carry thousands of tracks in one play_queue request.
const MAX_REQUEST_BYTES: u64 = 8 * 1024 * 1024;
static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub path: String,
    pub source: String,
    #[serde(default)]
    pub url: Option<String>,
    /// Search text used to resolve a track that has no local path yet.
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum LoopMode {
    #[default]
    Off,
    Track,
    Queue,
}

impl LoopMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Track => "track",
            Self::Queue => "queue",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub token: String,
    pub command: String,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub tracks: Option<Vec<Track>>,
    #[serde(default)]
    pub volume: Option<f32>,
    #[serde(default)]
    pub mode: Option<LoopMode>,
    #[serde(default)]
    pub position: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<Vec<Track>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loop_mode: Option<LoopMode>,
}

impl Response {
    fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Status {
    pub state: String,
    pub track: Option<Track>,
    pub position_ms: u64,
    pub volume: f32,
    pub loop_mode: LoopMode,
    pub queue_len: usize,
    pub queue_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StateFile {
    port: u16,
    token: String,
}

const QUEUE_STATE_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct QueueState {
    version: u32,
    queue: Vec<Track>,
    current: Option<usize>,
    position_ms: u64,
    loop_mode: LoopMode,
}

struct Prefetch {
    index: usize,
    generation: u64,
    receiver: Receiver<Result<Track>>,
}

struct Daemon {
    queue: Vec<Track>,
    current: Option<usize>,
    loop_mode: LoopMode,
    volume: f32,
    active: bool,
    playback: Option<Playback>,
    resume_position_ms: u64,
    dirty: bool,
    token: String,
    note: Option<String>,
    generation: u64,
    prefetch: Option<Prefetch>,
}

impl Daemon {
    fn new(volume: f32, token: String) -> Self {
        Self {
            queue: Vec::new(),
            current: None,
            loop_mode: LoopMode::Off,
            volume: volume.clamp(0.0, 1.0),
            active: false,
            playback: None,
            resume_position_ms: 0,
            dirty: false,
            token,
            note: None,
            generation: 0,
            prefetch: None,
        }
    }

    fn playback(&mut self) -> Result<&Playback> {
        if self.playback.is_none() {
            self.playback = Some(Playback::open(self.volume)?);
        }
        Ok(self.playback.as_ref().expect("playback was just created"))
    }

    fn play_index(&mut self, index: usize) -> Result<()> {
        let track = self
            .queue
            .get(index)
            .cloned()
            .ok_or_else(|| anyhow!("queue index {index} is out of range"))?;
        let track = if track.path.is_empty() {
            match self.take_prefetch(index) {
                Some(Ok(track)) => track,
                Some(Err(_)) | None => Self::resolve_lazy(&track)?,
            }
        } else {
            track
        };
        let volume = self.volume;
        {
            let playback = self.playback()?;
            playback.set_volume(volume);
            playback.play(Path::new(&track.path))?;
        }
        self.queue[index] = track;
        self.current = Some(index);
        self.active = true;
        self.resume_position_ms = 0;
        self.note = None;
        self.dirty = true;
        self.spawn_prefetch();
        Ok(())
    }

    /// Turn a track that only knows its search text into a downloaded file.
    fn resolve_lazy(track: &Track) -> Result<Track> {
        let query = track
            .query
            .as_deref()
            .ok_or_else(|| anyhow!("track has no playable path"))?;
        let results = youtube::search(query, 5)?;
        let remote = youtube::best_match(results, track.duration_ms)
            .ok_or_else(|| anyhow!("no YouTube match for \"{query}\""))?;
        let path = youtube::fetch(&remote)?;
        let mut resolved = track.clone();
        resolved.path = path.display().to_string();
        resolved.url = Some(remote.url);
        resolved.duration_ms = remote.duration_ms;
        resolved.source = "youtube".to_string();
        resolved.query = None;
        Ok(resolved)
    }

    /// Wait for the prefetch that is already working on this index, if any.
    fn take_prefetch(&mut self, index: usize) -> Option<Result<Track>> {
        let prefetch = self.prefetch.as_ref()?;
        if prefetch.index != index {
            return None;
        }
        let prefetch = self.prefetch.take()?;
        Some(
            prefetch
                .receiver
                .recv()
                .unwrap_or_else(|_| Err(anyhow!("prefetch stopped without a result"))),
        )
    }

    fn spawn_prefetch(&mut self) {
        if self.prefetch.is_some() {
            return;
        }
        let Some(index) = next_index(self.current, self.queue.len(), self.loop_mode) else {
            return;
        };
        let Some(track) = self.queue.get(index).cloned() else {
            return;
        };
        if !track.path.is_empty() || track.query.is_none() {
            return;
        }
        let generation = self.generation;
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(Self::resolve_lazy(&track));
        });
        self.prefetch = Some(Prefetch {
            index,
            generation,
            receiver,
        });
    }

    fn collect_prefetch(&mut self) {
        let Some(prefetch) = self.prefetch.take() else {
            return;
        };
        match prefetch.receiver.try_recv() {
            Ok(Ok(track)) => {
                if prefetch.generation == self.generation
                    && let Some(slot) = self.queue.get_mut(prefetch.index)
                {
                    *slot = track;
                    self.dirty = true;
                }
            }
            Ok(Err(_)) => {}
            Err(TryRecvError::Empty) => {
                self.prefetch = Some(prefetch);
                return;
            }
            Err(TryRecvError::Disconnected) => {}
        }
        self.spawn_prefetch();
    }

    /// Start at an index and skip tracks that cannot be resolved or played.
    fn play_from(&mut self, start: usize) -> Result<()> {
        let mut index = Some(start);
        let mut skipped: Vec<String> = Vec::new();
        let mut last_error = None;
        while let Some(candidate) = index {
            if candidate >= self.queue.len() || skipped.len() >= self.queue.len() {
                break;
            }
            let label = self
                .queue
                .get(candidate)
                .map(track_label)
                .unwrap_or_default();
            match self.play_index(candidate) {
                Ok(()) => {
                    if !skipped.is_empty() {
                        self.note = Some(skipped_note(&skipped));
                    }
                    return Ok(());
                }
                Err(error) => {
                    skipped.push(format!("{label}: {error}"));
                    last_error = Some(error);
                    self.current = Some(candidate);
                    index = next_index(Some(candidate), self.queue.len(), LoopMode::Off);
                }
            }
        }
        self.active = false;
        self.resume_position_ms = 0;
        self.dirty = true;
        if !skipped.is_empty() {
            self.note = Some(could_not_play_note(&skipped));
        }
        Err(last_error.unwrap_or_else(|| anyhow!("playlist is empty")))
    }

    fn start(&mut self, track: Track, volume: Option<f32>) -> Result<()> {
        self.play_queue(vec![track], volume)
    }

    fn play_queue(&mut self, tracks: Vec<Track>, volume: Option<f32>) -> Result<()> {
        if tracks.is_empty() {
            bail!("playlist is empty");
        }
        if let Some(volume) = volume {
            self.set_volume(volume)?;
        }
        self.queue = tracks;
        self.current = None;
        self.active = false;
        self.resume_position_ms = 0;
        self.note = None;
        self.generation += 1;
        self.prefetch = None;
        if let Some(playback) = &self.playback {
            playback.stop();
        }
        self.play_from(0)
    }

    fn add_many(&mut self, tracks: Vec<Track>) -> Result<()> {
        if tracks.is_empty() {
            bail!("queue_add needs a track");
        }
        let start = self.queue.len();
        self.queue.extend(tracks);
        self.generation += 1;
        self.prefetch = None;
        self.dirty = true;
        if !self.active {
            self.play_from(start)?;
        } else {
            self.spawn_prefetch();
        }
        Ok(())
    }

    fn shuffle(&mut self) -> Result<()> {
        if self.queue.len() < 2 {
            return Ok(());
        }
        let start = self.current.map(|index| index + 1).unwrap_or(0);
        if start < self.queue.len() {
            fastrand::shuffle(&mut self.queue[start..]);
            self.generation += 1;
            self.prefetch = None;
            self.dirty = true;
            self.spawn_prefetch();
        }
        Ok(())
    }

    fn pause(&mut self) -> Result<()> {
        if !self.active {
            bail!("nothing is playing");
        }
        let playback = self
            .playback
            .as_ref()
            .ok_or_else(|| anyhow!("nothing is playing"))?;
        playback.pause();
        self.dirty = true;
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        if self.active {
            if let Some(playback) = &self.playback {
                playback.resume();
            }
            self.dirty = true;
            return Ok(());
        }
        if let Some(index) = self.current {
            let position = self.resume_position_ms;
            self.play_index(index)?;
            if position > 0 {
                let _ = self.seek_position(Duration::from_millis(position));
            }
            return Ok(());
        }
        if !self.queue.is_empty() {
            return self.play_index(0);
        }
        bail!("queue is empty")
    }

    fn next(&mut self) -> Result<()> {
        let index = next_index(self.current, self.queue.len(), self.loop_mode)
            .ok_or_else(|| anyhow!("end of queue"))?;
        self.play_from(index)
    }

    fn previous(&mut self) -> Result<()> {
        let index = previous_index(self.current, self.queue.len(), self.loop_mode)
            .ok_or_else(|| anyhow!("start of queue"))?;
        self.play_index(index)
    }

    fn stop(&mut self) {
        self.resume_position_ms = self.position_ms();
        if let Some(playback) = &self.playback {
            playback.stop();
        }
        self.active = false;
        self.dirty = true;
    }

    fn position_ms(&self) -> u64 {
        if self.active {
            self.playback
                .as_ref()
                .map(|playback| playback.position().as_millis() as u64)
                .unwrap_or(0)
        } else {
            self.resume_position_ms
        }
    }

    fn restore(&mut self, state: QueueState) {
        if state.version != QUEUE_STATE_VERSION {
            return;
        }
        self.queue = state.queue;
        self.current = state
            .current
            .filter(|index| *index < self.queue.len())
            .or_else(|| (!self.queue.is_empty()).then_some(0));
        self.resume_position_ms = state.position_ms;
        self.loop_mode = state.loop_mode;
        self.active = false;
        self.generation += 1;
        self.prefetch = None;
    }

    fn save_queue_state(&mut self) -> Result<()> {
        let state = QueueState {
            version: QUEUE_STATE_VERSION,
            queue: self.queue.clone(),
            current: self.current,
            position_ms: self.position_ms(),
            loop_mode: self.loop_mode,
        };
        write_queue_state(&state)?;
        self.dirty = false;
        Ok(())
    }

    fn seek(&mut self, value: &str) -> Result<()> {
        if !self.active {
            bail!("nothing is playing");
        }
        let target = parse_seek(value)?;
        let position = match target {
            SeekTarget::Absolute(position) => position,
            SeekTarget::Offset(millis) => {
                let current = self.position_ms() as i64;
                Duration::from_millis(current.saturating_add(millis).max(0) as u64)
            }
        };
        self.seek_position(position)
    }

    fn seek_position(&mut self, position: Duration) -> Result<()> {
        let playback = self
            .playback
            .as_ref()
            .ok_or_else(|| anyhow!("nothing is playing"))?;
        playback.seek(position)?;
        self.dirty = true;
        Ok(())
    }

    fn set_volume(&mut self, volume: f32) -> Result<()> {
        if !volume.is_finite() || !(0.0..=1.0).contains(&volume) {
            bail!("volume must be a finite number from 0.0 to 1.0");
        }
        self.volume = volume;
        if let Some(playback) = &self.playback {
            playback.set_volume(volume);
        }
        Ok(())
    }

    fn apply_media_action(&mut self, action: Action) -> bool {
        let result = match action {
            Action::Play => self.resume(),
            Action::Pause => self.pause(),
            Action::Toggle => {
                if self.active && self.is_paused() {
                    self.resume()
                } else if self.active {
                    self.pause()
                } else {
                    self.resume()
                }
            }
            Action::Next => self.next(),
            Action::Previous => self.previous(),
            Action::Stop => {
                self.stop();
                Ok(())
            }
            Action::SeekBy(millis) => self.seek_relative(millis),
            Action::SeekTo(millis) => self.seek_to(millis),
            Action::SetVolume(volume) => self.set_volume(volume),
            Action::Quit => {
                self.stop();
                return true;
            }
        };
        if let Err(error) = result {
            eprintln!("media-player daemon: {error:#}");
        }
        false
    }

    fn is_paused(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|playback| playback.is_paused())
    }

    fn seek_relative(&mut self, millis: i64) -> Result<()> {
        if !self.active {
            bail!("nothing is playing");
        }
        let current = self.position_ms() as i64;
        let target = current.saturating_add(millis).max(0) as u64;
        self.seek_position(Duration::from_millis(target))
    }

    fn seek_to(&mut self, millis: u64) -> Result<()> {
        if self.active {
            return self.seek_position(Duration::from_millis(millis));
        }
        self.resume_position_ms = millis;
        self.dirty = true;
        Ok(())
    }

    fn ended(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        if self.loop_mode == LoopMode::Track
            && let Some(index) = self.current
        {
            return self.play_index(index);
        }
        let attempts = self.queue.len().max(1);
        let mut index = self.current;
        let mut skipped: Vec<String> = Vec::new();
        for _ in 0..attempts {
            let Some(next) = next_index(index, self.queue.len(), self.loop_mode) else {
                break;
            };
            let label = self.queue.get(next).map(track_label).unwrap_or_default();
            match self.play_index(next) {
                Ok(()) => {
                    if !skipped.is_empty() {
                        self.note = Some(skipped_note(&skipped));
                    }
                    return Ok(());
                }
                Err(error) => {
                    skipped.push(format!("{label}: {error}"));
                    self.current = Some(next);
                    index = Some(next);
                }
            }
        }
        self.active = false;
        self.resume_position_ms = 0;
        self.dirty = true;
        if !skipped.is_empty() {
            self.note = Some(could_not_play_note(&skipped));
        }
        Ok(())
    }

    fn status(&self) -> Status {
        let track = self
            .current
            .and_then(|index| self.queue.get(index))
            .cloned();
        let paused = self
            .playback
            .as_ref()
            .is_some_and(|playback| playback.is_paused());
        let state = if self.active {
            if paused { "paused" } else { "playing" }
        } else {
            "stopped"
        };
        let position_ms = self.position_ms();
        Status {
            state: state.to_string(),
            track,
            position_ms,
            volume: self.volume,
            loop_mode: self.loop_mode,
            queue_len: self.queue.len(),
            queue_index: self.current,
            note: self.note.clone(),
        }
    }

    fn handle(&mut self, request: Request) -> (Response, bool) {
        if request.token != self.token {
            return (Response::error("unauthorized"), false);
        }

        let command = request.command.as_str();
        let result: Result<bool> = match command {
            "play" => request
                .track
                .ok_or_else(|| anyhow!("play needs a track"))
                .and_then(|track| self.start(track, request.volume))
                .map(|()| false),
            "play_queue" => {
                let tracks = request.tracks.unwrap_or_default();
                self.play_queue(tracks, request.volume).map(|()| false)
            }
            "queue_add" => {
                let tracks = match (request.tracks, request.track) {
                    (Some(tracks), _) => tracks,
                    (None, Some(track)) => vec![track],
                    (None, None) => Vec::new(),
                };
                self.add_many(tracks).map(|()| false)
            }
            "shuffle" => self.shuffle().map(|()| false),
            "pause" => self.pause().map(|()| false),
            "resume" => self.resume().map(|()| false),
            "next" => self.next().map(|()| false),
            "previous" => self.previous().map(|()| false),
            "volume" => match request.volume {
                Some(volume) => self.set_volume(volume).map(|()| false),
                None => Ok(false),
            },
            "loop" => {
                if let Some(mode) = request.mode {
                    self.loop_mode = mode;
                    self.dirty = true;
                }
                Ok(false)
            }
            "seek" => request
                .position
                .as_deref()
                .ok_or_else(|| anyhow!("seek needs a position"))
                .and_then(|position| self.seek(position))
                .map(|()| false),
            "status" => Ok(false),
            "queue_list" => Ok(false),
            "stop" => {
                self.stop();
                Ok(false)
            }
            "quit" => {
                self.stop();
                Ok(true)
            }
            other => Err(anyhow!("unknown command: {other}")),
        };

        match result {
            Ok(quit) => {
                let mut response = Response {
                    ok: true,
                    status: Some(self.status()),
                    volume: Some(self.volume),
                    loop_mode: Some(self.loop_mode),
                    ..Response::default()
                };
                if command == "queue_list" || command == "shuffle" {
                    response.queue = Some(self.queue.clone());
                }
                (response, quit)
            }
            Err(error) => (Response::error(format!("{error:#}")), false),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SeekTarget {
    Absolute(Duration),
    Offset(i64),
}

fn parse_seek(value: &str) -> Result<SeekTarget> {
    let value = value.trim();
    if value.is_empty() {
        bail!("seek needs a position");
    }
    let (sign, rest) = if let Some(rest) = value.strip_prefix('+') {
        (1, rest)
    } else if let Some(rest) = value.strip_prefix('-') {
        (-1, rest)
    } else {
        (0, value)
    };
    let duration = parse_position(rest)?;
    if sign == 0 {
        Ok(SeekTarget::Absolute(duration))
    } else {
        let millis = i64::try_from(duration.as_millis()).unwrap_or(i64::MAX);
        Ok(SeekTarget::Offset(sign * millis))
    }
}

fn parse_position(value: &str) -> Result<Duration> {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        bail!("invalid position: {value}");
    }
    let numbers: Vec<u64> = parts
        .iter()
        .map(|part| {
            part.parse::<u64>()
                .map_err(|_| anyhow!("invalid position: {value}"))
        })
        .collect::<Result<_>>()?;
    let total = match numbers.as_slice() {
        [seconds] => *seconds,
        [minutes, seconds] if *seconds < 60 => minutes
            .checked_mul(60)
            .and_then(|value| value.checked_add(*seconds))
            .ok_or_else(|| anyhow!("invalid position: {value}"))?,
        [hours, minutes, seconds] if *minutes < 60 && *seconds < 60 => hours
            .checked_mul(3600)
            .and_then(|value| value.checked_add(minutes * 60))
            .and_then(|value| value.checked_add(*seconds))
            .ok_or_else(|| anyhow!("invalid position: {value}"))?,
        _ => bail!("invalid position: {value}"),
    };
    Ok(Duration::from_secs(total))
}

pub fn next_index(current: Option<usize>, len: usize, mode: LoopMode) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match current {
        None => Some(0),
        Some(index) if index + 1 < len => Some(index + 1),
        Some(_) if mode == LoopMode::Queue => Some(0),
        Some(_) => None,
    }
}

pub fn previous_index(current: Option<usize>, len: usize, mode: LoopMode) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match current {
        None => Some(0),
        Some(index) if index > 0 => Some(index - 1),
        Some(_) if mode == LoopMode::Queue => Some(len - 1),
        Some(_) => None,
    }
}

fn track_label(track: &Track) -> String {
    if track.artist.is_empty() {
        track.title.clone()
    } else {
        format!("{} - {}", track.title, track.artist)
    }
}

fn skipped_note(skipped: &[String]) -> String {
    format!(
        "skipped {} track(s), last error: {}",
        skipped.len(),
        skipped.last().map(String::as_str).unwrap_or_default()
    )
}

fn could_not_play_note(skipped: &[String]) -> String {
    format!(
        "could not play {} track(s), last error: {}",
        skipped.len(),
        skipped.last().map(String::as_str).unwrap_or_default()
    )
}

pub fn run() -> Result<()> {
    STOP.store(false, Ordering::SeqCst);
    if let Err(error) = ctrlc::set_handler(|| STOP.store(true, Ordering::SeqCst)) {
        eprintln!("media-player daemon: cannot handle Ctrl-C: {error}");
    }
    let config = config::Config::load()?;
    let state_path = state_path();

    if let Some(state) = read_state()
        && responds(state.port, &state.token)
    {
        bail!("daemon already running on 127.0.0.1:{}", state.port);
    }

    if let Some(parent) = state_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).context("failed to bind the daemon socket")?;
    listener
        .set_nonblocking(true)
        .context("failed to configure the daemon socket")?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    write_state(
        &state_path,
        &StateFile {
            port,
            token: token.clone(),
        },
    )?;

    eprintln!("media-player daemon: 127.0.0.1:{port}");
    let mut daemon = Daemon::new(config.playback.volume, token);
    if let Some(state) = load_queue_state() {
        daemon.restore(state);
    }
    let (media_sender, media_receiver) = std::sync::mpsc::channel();
    let mut media = media::MediaSession::attach(media_sender);
    if let Some(session) = &mut media {
        session.update(&daemon.status());
    }
    let mut last_save = Instant::now();

    loop {
        if STOP.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if serve(&mut daemon, stream) {
                    break;
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => eprintln!("media-player daemon: accept: {error}"),
        }

        daemon.collect_prefetch();

        if daemon.active
            && daemon
                .playback
                .as_ref()
                .is_some_and(|playback| playback.empty())
            && let Err(error) = daemon.ended()
        {
            eprintln!("media-player daemon: {error:#}");
            daemon.active = false;
        }

        media::pump();
        let mut quit = false;
        while let Ok(action) = media_receiver.try_recv() {
            if daemon.apply_media_action(action) {
                quit = true;
                break;
            }
        }
        if quit {
            break;
        }
        if let Some(session) = &mut media {
            session.update(&daemon.status());
        }

        if daemon.dirty || (daemon.active && last_save.elapsed() >= Duration::from_secs(2)) {
            let _ = daemon.save_queue_state();
            last_save = Instant::now();
        }

        sleep(Duration::from_millis(100));
    }

    let _ = daemon.save_queue_state();
    daemon.stop();
    let _ = fs::remove_file(&state_path);
    Ok(())
}

fn serve(daemon: &mut Daemon, stream: TcpStream) -> bool {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    {
        let mut request = reader.by_ref().take(MAX_REQUEST_BYTES + 1);
        if request.read_line(&mut line).is_err() {
            return false;
        }
    }
    if line.len() as u64 > MAX_REQUEST_BYTES {
        write_response(
            reader.get_mut(),
            &Response::error("bad request: message too large"),
        );
        return false;
    }
    if line.trim().is_empty() {
        return false;
    }

    let request: Request = match serde_json::from_str(&line) {
        Ok(request) => request,
        Err(error) => {
            write_response(
                reader.get_mut(),
                &Response::error(format!("bad request: {error}")),
            );
            return false;
        }
    };
    let (response, quit) = daemon.handle(request);
    write_response(reader.get_mut(), &response);
    quit
}

fn write_response(stream: &mut TcpStream, response: &Response) {
    let Ok(text) = serde_json::to_string(response) else {
        return;
    };
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.write_all(b"\n");
    let _ = stream.flush();
}

pub fn request(mut request: Request) -> Result<Response> {
    let mut last_error = None;
    for attempt in 0..2 {
        let (port, token) = ensure_daemon()?;
        request.token = token.clone();
        match exchange(port, &request) {
            Ok(response) => return Ok(response),
            Err(error) => {
                // A stale state file can point at a port that now belongs to
                // another program. A timeout is different: the daemon may just
                // be busy downloading, so keep its state.
                if attempt == 0 && !timed_out(&error) && !responds(port, &token) {
                    discard_state(port, &token);
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("daemon did not respond")))
}

fn timed_out(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock))
}

/// Whether the daemon named by a state file answers a status request. A
/// timeout counts as alive so a busy daemon is not replaced by a second one.
fn responds(port: u16, token: &str) -> bool {
    let request = Request {
        token: token.to_string(),
        command: "status".to_string(),
        ..Request::default()
    };
    match exchange_with_timeout(port, &request, Duration::from_secs(2)) {
        Ok(response) => response.ok,
        Err(error) => timed_out(&error),
    }
}

fn discard_state(port: u16, token: &str) {
    if let Some(state) = read_state()
        && state.port == port
        && state.token == token
    {
        let _ = fs::remove_file(state_path());
    }
}

fn exchange(port: u16, request: &Request) -> Result<Response> {
    exchange_with_timeout(port, request, Duration::from_secs(60))
}

fn exchange_with_timeout(port: u16, request: &Request, timeout: Duration) -> Result<Response> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
        .context("cannot reach daemon")?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;

    let text = serde_json::to_string(request)?;
    stream.write_all(text.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if line.trim().is_empty() {
        bail!("daemon closed the connection");
    }
    serde_json::from_str(&line).context("invalid daemon response")
}

fn ensure_daemon() -> Result<(u16, String)> {
    if let Some(state) = read_state()
        && can_connect(state.port)
    {
        return Ok((state.port, state.token));
    }

    let _lock = match acquire_start_lock() {
        Some(lock) => lock,
        None => return wait_for_daemon(),
    };

    if let Some(state) = read_state()
        && can_connect(state.port)
    {
        return Ok((state.port, state.token));
    }

    let _ = fs::remove_file(state_path());
    spawn_daemon()?;
    wait_for_daemon()
}

fn wait_for_daemon() -> Result<(u16, String)> {
    for _ in 0..100 {
        sleep(Duration::from_millis(50));
        if let Some(state) = read_state()
            && can_connect(state.port)
        {
            return Ok((state.port, state.token));
        }
    }
    bail!("daemon did not start")
}

struct StartLock {
    path: PathBuf,
    _file: fs::File,
}

impl Drop for StartLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn acquire_start_lock() -> Option<StartLock> {
    let path = config::cache_dir().join("daemon.lock");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok()?;
    }
    for attempt in 0..2 {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => {
                return Some(StartLock { path, _file: file });
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists && attempt == 0 => {
                let stale = match fs::metadata(&path) {
                    Ok(metadata) => metadata
                        .modified()
                        .ok()
                        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                        .is_some_and(|age| age > Duration::from_secs(10)),
                    Err(error) if error.kind() == ErrorKind::NotFound => true,
                    Err(_) => false,
                };
                if stale {
                    let _ = fs::remove_file(&path);
                    continue;
                }
                return None;
            }
            Err(_) => return None,
        }
    }
    None
}

fn can_connect(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok()
}

fn spawn_daemon() -> Result<()> {
    let executable = std::env::current_exe().context("cannot find the media-player executable")?;
    let mut command = Command::new(executable);
    command
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x00000008 | 0x08000000);
    }
    command.spawn().context("failed to start the daemon")?;
    Ok(())
}

pub fn state_path() -> PathBuf {
    config::cache_dir().join("daemon.json")
}

fn queue_state_path() -> PathBuf {
    config::cache_dir().join("queue.json")
}

fn load_queue_state() -> Option<QueueState> {
    let text = fs::read_to_string(queue_state_path()).ok()?;
    let state: QueueState = serde_json::from_str(&text).ok()?;
    (state.version == QUEUE_STATE_VERSION).then_some(state)
}

fn write_queue_state(state: &QueueState) -> Result<()> {
    let path = queue_state_path();
    let text = serde_json::to_string(state)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("failed to create {}", parent.display()))?;
    let tmp = parent.join(format!(".queue.json.tmp.{}", std::process::id()));
    fs::write(&tmp, text).with_context(|| format!("failed to write {}", tmp.display()))?;

    // Windows does not rename over an existing file.
    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

fn read_state() -> Option<StateFile> {
    let text = fs::read_to_string(state_path()).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_state(path: &Path, state: &StateFile) -> Result<()> {
    let text = serde_json::to_string(state)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("failed to create {}", parent.display()))?;
    let tmp = parent.join(format!(".daemon.json.tmp.{}", std::process::id()));

    let mut options = fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> Result<()> {
        let mut file = options
            .open(&tmp)
            .with_context(|| format!("failed to create {}", tmp.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        file.flush()?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }

    #[cfg(windows)]
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

fn new_token() -> String {
    format!("{:016x}{:016x}", fastrand::u64(..), fastrand::u64(..))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_wraps_only_for_queue_loop() {
        assert_eq!(next_index(None, 3, LoopMode::Off), Some(0));
        assert_eq!(next_index(Some(0), 3, LoopMode::Off), Some(1));
        assert_eq!(next_index(Some(2), 3, LoopMode::Off), None);
        assert_eq!(next_index(Some(2), 3, LoopMode::Track), None);
        assert_eq!(next_index(Some(2), 3, LoopMode::Queue), Some(0));
        assert_eq!(next_index(None, 0, LoopMode::Queue), None);
    }

    #[test]
    fn previous_wraps_only_for_queue_loop() {
        assert_eq!(previous_index(None, 3, LoopMode::Off), Some(0));
        assert_eq!(previous_index(Some(2), 3, LoopMode::Off), Some(1));
        assert_eq!(previous_index(Some(0), 3, LoopMode::Off), None);
        assert_eq!(previous_index(Some(0), 3, LoopMode::Track), None);
        assert_eq!(previous_index(Some(0), 3, LoopMode::Queue), Some(2));
        assert_eq!(previous_index(None, 0, LoopMode::Queue), None);
    }

    #[test]
    fn parses_absolute_and_relative_seek_positions() {
        assert_eq!(
            parse_seek("30").unwrap(),
            SeekTarget::Absolute(Duration::from_secs(30))
        );
        assert_eq!(
            parse_seek("1:20").unwrap(),
            SeekTarget::Absolute(Duration::from_secs(80))
        );
        assert_eq!(
            parse_seek("1:02:03").unwrap(),
            SeekTarget::Absolute(Duration::from_secs(3723))
        );
        assert_eq!(parse_seek("+10").unwrap(), SeekTarget::Offset(10_000));
        assert_eq!(parse_seek("-5").unwrap(), SeekTarget::Offset(-5_000));
        assert!(parse_seek("").is_err());
        assert!(parse_seek("1:60").is_err());
        assert!(parse_seek("1:2:3:4").is_err());
        assert!(parse_seek("abc").is_err());
    }

    #[test]
    fn old_queue_tracks_load_without_a_query() {
        let track: Track = serde_json::from_str(
            r#"{"title":"a","artist":"b","album":"c","duration_ms":1,"path":"/tmp/a.mp3","source":"local"}"#,
        )
        .unwrap();
        assert!(track.query.is_none());
    }

    #[test]
    fn loop_mode_labels() {
        assert_eq!(LoopMode::Off.label(), "off");
        assert_eq!(LoopMode::Track.label(), "track");
        assert_eq!(LoopMode::Queue.label(), "queue");
    }

    #[test]
    fn tokens_are_random_and_hex() {
        let first = new_token();
        let second = new_token();
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn request_cap_accepts_a_large_playlist() {
        let request = Request {
            token: "token".to_string(),
            command: "play_queue".to_string(),
            tracks: Some(vec![track("song"); 2_000]),
            ..Request::default()
        };
        let bytes = serde_json::to_string(&request).unwrap();
        assert!(
            (bytes.len() as u64) < MAX_REQUEST_BYTES,
            "{} bytes",
            bytes.len()
        );
    }

    fn respond_once(reply: &'static [u8]) -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut line = String::new();
            let _ = BufReader::new(stream.try_clone().unwrap()).read_line(&mut line);
            let _ = stream.write_all(reply);
            let _ = stream.flush();
        });
        port
    }

    #[test]
    fn validates_the_state_file_against_a_live_daemon() {
        assert!(responds(respond_once(b"{\"ok\":true}\n"), "token"));
        assert!(!responds(
            respond_once(b"{\"ok\":false,\"error\":\"unauthorized\"}\n"),
            "token"
        ));
        assert!(!responds(respond_once(b"not json\n"), "token"));
        assert!(!responds(respond_once(b""), "token"));
    }

    fn track(title: &str) -> Track {
        Track {
            title: title.to_string(),
            artist: String::new(),
            album: String::new(),
            duration_ms: 1000,
            path: format!("/tmp/{title}.mp3"),
            source: "local".to_string(),
            url: None,
            query: None,
        }
    }

    #[test]
    fn shuffle_keeps_the_current_track_and_its_prefix() {
        let mut daemon = Daemon::new(1.0, "token".to_string());
        daemon.queue = vec![track("a"), track("b"), track("c"), track("d")];
        daemon.current = Some(1);
        daemon.shuffle().unwrap();
        assert_eq!(daemon.queue[0].title, "a");
        assert_eq!(daemon.queue[1].title, "b");
        let mut rest: Vec<&str> = daemon.queue[2..]
            .iter()
            .map(|track| track.title.as_str())
            .collect();
        rest.sort();
        assert_eq!(rest, vec!["c", "d"]);
    }

    #[test]
    fn restores_a_saved_queue_and_position() {
        let mut daemon = Daemon::new(1.0, "token".to_string());
        daemon.restore(QueueState {
            version: QUEUE_STATE_VERSION,
            queue: vec![track("a"), track("b")],
            current: Some(1),
            position_ms: 42_000,
            loop_mode: LoopMode::Queue,
        });
        assert_eq!(daemon.queue.len(), 2);
        assert_eq!(daemon.current, Some(1));
        assert_eq!(daemon.position_ms(), 42_000);
        assert_eq!(daemon.loop_mode, LoopMode::Queue);
    }

    #[test]
    fn restore_repairs_an_out_of_range_current_index() {
        let mut daemon = Daemon::new(1.0, "token".to_string());
        daemon.restore(QueueState {
            version: QUEUE_STATE_VERSION,
            queue: vec![track("a")],
            current: Some(9),
            position_ms: 0,
            loop_mode: LoopMode::Off,
        });
        assert_eq!(daemon.current, Some(0));
    }

    #[test]
    fn queue_state_round_trips_through_json() {
        let state = QueueState {
            version: QUEUE_STATE_VERSION,
            queue: vec![track("a")],
            current: Some(0),
            position_ms: 1500,
            loop_mode: LoopMode::Track,
        };
        let text = serde_json::to_string(&state).unwrap();
        let parsed: QueueState = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.version, QUEUE_STATE_VERSION);
        assert_eq!(parsed.queue[0].title, "a");
        assert_eq!(parsed.position_ms, 1500);
        assert_eq!(parsed.loop_mode, LoopMode::Track);
    }

    #[test]
    fn media_seek_while_inactive_updates_the_resume_position() {
        let mut daemon = Daemon::new(1.0, "token".to_string());
        daemon.queue = vec![track("a")];
        daemon.current = Some(0);
        daemon.seek_to(5_000).unwrap();
        assert_eq!(daemon.position_ms(), 5_000);
    }

    #[test]
    fn media_quit_stops_and_signals_the_loop() {
        let mut daemon = Daemon::new(1.0, "token".to_string());
        assert!(daemon.apply_media_action(Action::Quit));
        assert!(!daemon.active);
    }
}
