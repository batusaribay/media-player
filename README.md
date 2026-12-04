# media-player

A Rust CLI to play audio, video, and radio from local files or the web

![media-player in a terminal](preview.png)

## Why this exists

A player is not a one-shot command. This one keeps a small daemon in the
background, so `media-player play` returns immediately and the music keeps
going. The queue, loop mode, and volume stay in the daemon; the CLI stays
scriptable and works from any terminal. `play --video` hands video to mpv,
which keeps its own resume positions.

## How it works

The CLI resolves the query against the local index or YouTube, then downloads
YouTube audio into the cache. `save` copies a downloaded track into the library
with an `Artist - Title` name and tags, so it plays offline like any local file;
`save --video` downloads a merged video with yt-dlp, capped at 1080p unless
`--quality` is given.

Audio goes to a loopback daemon over a small JSON protocol. The daemon owns
rodio playback, the queue, loop mode, and volume, so the command exits and the
music continues; `next`, `pause`, `queue add`, and `loop` operate on it. It
starts on first use and exits with `quit`.

`play --video` resolves a URL, a local video path, or the best YouTube match and
runs mpv with a private watch-later directory, so closing the window resumes
where you stopped next time. The index cache, downloaded audio, video resume state, and daemon
state live under the platform cache directory, `~/.cache/media-player` on
Linux. Commands that return data support `--json`; diagnostics go to stderr.

## Usage

```text
media-player [OPTIONS] [QUERY] [COMMAND]

Commands:
  play      Play the best match, or resume when no query is given
  search    List ranked matches without playing
  youtube   Play from YouTube only
  radio     Play an internet radio stream or a configured station
  save      Save a YouTube track or video to the local library
  queue     Manage the queue
  pause     Pause playback
  resume    Resume playback
  next      Play the next track
  previous  Play the previous track
  volume    Get or set the volume
  status    Show the player state
  seek      Seek within the current track
  loop      Set or show the loop mode
  stop      Stop playback
  quit      Stop the daemon
  daemon    Run the daemon in the foreground
  scan      Rebuild the local index
  config    Print the resolved config

Options:
      --json             Emit JSON to stdout
      --source <SOURCE>  Where to look for the song [default: auto]
      --limit <LIMIT>    Maximum number of results [default: 10]
      --volume <VOLUME>  Playback volume from 0.0 to 1.0
      --no-cache         Bypass the index cache for this run
      --duration         Print the duration without playing
  -h, --help             Print help
  -V, --version          Print version
```

```bash
media-player "bohemian rhapsody"
media-player search "lofi live stream"
media-player radio groove
media-player radio https://ice1.somafm.com/groovesalad-128-mp3
media-player radio --list
media-player play --video "a video essay"
media-player play --video ~/Videos/talk.mp4
media-player play --video https://www.youtube.com/watch?v=... --quality 720
media-player play --video "a long talk" --from 12:30
media-player save "kind of blue"
media-player save --video "a documentary"
media-player save --video "a documentary" --quality 720
media-player save --to ~/Music/Jazz
media-player queue add "kind of blue"
media-player queue list
media-player loop queue
media-player status
media-player seek 1:20
media-player pause
media-player next
media-player volume 0.6
media-player quit
```

## Notes

`play` replaces the queue with the best match. `queue add` appends; if nothing
is playing, it starts playback.

`search` with `--source auto` shows both local and YouTube results, putting a
confident local match first and otherwise leading with YouTube, so a loose local
file cannot hide live streams or remote matches.

`save` downloads the best YouTube match into `library.download_dir` as
`Artist - Title.m4a`, writes title and artist tags, and leaves the file where
`scan` will index it. `save --video` writes a merged video into
`library.video_dir` instead. Both always search YouTube, so a similar local
track does not block saving a variant; pass `--source local` to check the
library instead. Passing no query saves the current YouTube track. Saving the
same name twice keeps the existing file.

`play --video` accepts a URL or a search query. It resumes from the last
position by default; `--no-resume` starts from the beginning and `--from` starts
at a given time.

`radio` plays an Icecast, Shoutcast, HLS, or YouTube live URL through mpv in
audio-only mode. Named stations come from the config; `--list` prints them. A
live stream has no seek or resume.

`seek` accepts seconds, `mm:ss`, or `hh:mm:ss`, and relative forms such as `+10`
or `-5`. It moves inside the current track without changing tracks.

`loop` accepts `off`, `track`, or `queue`. `loop queue` repeats the whole queue
forever.

The daemon starts automatically on the first command that needs it. `daemon`
runs it in the foreground, `stop` stops playback, and `quit` exits the daemon.
The audio queue is in memory, so quitting the daemon clears it; video resume
positions are kept by mpv in the cache directory.

There is no autoplay or recommendation engine. The queue is what you add to it.

The daemon listens only on loopback and requires the token in
`~/.cache/media-player/daemon.json`.

The old `music-player` config is used when `media-player` has none, so an
existing setup keeps working after the rename.

## Config

Optional. Reads `~/.config/media-player/config.toml` if present, or
`%APPDATA%\media-player\config.toml` on Windows. The old `music-player` config
is used when the new one does not exist. Flags override the file; defaults
apply otherwise.

```toml
[library]
roots = ["~/Music"]
download_dir = "~/Music"  # defaults to the first root
video_dir = "~/Videos"

[playback]
volume = 1.0

[network]
enabled = true
fallback_threshold = 0.55

[[radio]]
name = "groove"
url = "https://ice1.somafm.com/groovesalad-128-mp3"

[[radio]]
name = "lofi"
url = "https://www.youtube.com/watch?v=jfKfPfyJRdk"
```

## Installation

**Requirements:** Rust 1.88+, `git`, `yt-dlp`, `ffmpeg`, mpv for `play --video`
and `radio`, and on Linux a working ALSA installation. `yt-dlp` is required for
YouTube, not for local playback.

```bash
cargo install --git https://github.com/batusaribay/media-player.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
