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
YouTube audio into the cache. Music is indexed from `library.roots` by tags,
while videos are indexed from `library.video_dir` by filename. `save` copies a
downloaded track into the library with an `Artist - Title` name and tags, so it
plays offline like any local file; `save --video` downloads a merged video with
yt-dlp, capped at 1080p unless `--quality` is given.

Audio goes to a loopback daemon over a small JSON protocol. The daemon owns
rodio playback, the queue, loop mode, and volume, so the command exits and the
music continues; `next`, `pause`, `queue add`, and `loop` operate on it. It
starts on first use and exits with `quit`; `daemon` runs it in the foreground,
where Ctrl-C stops it cleanly and removes its state file. The queue, current
track, and position are saved to `~/.cache/media-player/queue.json`, so a
restart resumes the session. `queue shuffle` randomizes the tracks after the
current one. The daemon listens only on loopback and requires the token in
`~/.cache/media-player/daemon.json`.

While audio plays, the daemon publishes a media session: MPRIS on Linux, SMTC
on Windows, and Now Playing on macOS. Media keys, the lock screen, desktop
media widgets, and `playerctl` can see the track and control play, pause, next,
previous, stop, seek, and volume. If the platform service is unavailable,
playback continues without it.

`play` replaces the queue with the best match, while `queue add` appends and
starts playback when nothing is playing. `search --source auto` puts a confident
local match first and otherwise leads with YouTube, so a loose local file cannot
hide live streams. There is no autoplay or recommendation engine.

Playlists are m3u files under `~/.config/media-player/playlists`. They import
and export with mpv and VLC; local entries store paths, while YouTube and
Spotify entries store URLs, which are downloaded when the playlist plays.
`playlist save` writes the current queue, and `playlist play --shuffle` loads
one shuffled.

Spotify links are a way to name music, not a Spotify client: Spotify audio is
DRM protected, so the player reads the link's metadata with `curl` from
Spotify's public embed page and then plays it like any other query. A confident
local copy wins, otherwise the daemon matches a YouTube result by artist, title,
and duration.
Album, playlist, and artist links expand to their tracks, which is the full
album, the tracks Spotify exposes for a playlist, and the top tracks for an
artist. Those tracks are resolved when their turn comes, so a long list starts
after the first download while the next track downloads during the current one.
`search <link>` lists what a link contains without playing it, `--duration`
sums the list, and `playlist add <link>` stores the tracks for later. With
`--source local` the link is still read over the network, but only a local copy
can play.

`play --video` resolves a URL, a local video path, a name in the video index, or
the best YouTube match and runs mpv with a private watch-later directory, so
closing the window resumes where you stopped; `--no-resume` starts over and
`--from` starts at a given time. `--terminal` renders through mpv in the
terminal instead of a window. Local videos are tried first, and
`--source youtube` skips them. `radio` plays an Icecast, Shoutcast, HLS, or
YouTube live URL through mpv in audio-only mode, with named stations from the
config. The index cache, downloaded audio, video resume state, and daemon state
live under the platform cache directory, `~/.cache/media-player` on Linux.
Commands that return data support `--json`; diagnostics go to stderr.

## Usage

```text
media-player [OPTIONS] [QUERY] [COMMAND]

Commands:
  play      Play the best match, or resume when no query is given
  search    List ranked matches without playing
  list      List local music and videos
  youtube   Play from YouTube only
  radio     Play an internet radio stream or a configured station
  save      Save a YouTube track or video to the local library
  queue     Manage the queue
  playlist  Manage saved playlists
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
  help      Print this message or the help of the given subcommand(s)

Arguments:
  [QUERY]  Song name or search query

Options:
      --json             Emit JSON to stdout
      --source <SOURCE>  Where to look for the song [default: auto] [possible values: auto, local, youtube]
      --limit <LIMIT>    Maximum number of results (default: 10)
      --volume <VOLUME>  Playback volume from 0.0 to 1.0
      --no-cache         Bypass the index cache for this run
      --duration         Print the duration without playing
  -h, --help             Print help
  -V, --version          Print version
```

```bash
media-player "bohemian rhapsody"
media-player search "lofi live stream"
media-player list
media-player list --music
media-player list --video
media-player list --filter miles
media-player list --paths
media-player radio groove
media-player radio https://ice1.somafm.com/groovesalad-128-mp3
media-player radio --list
media-player play --video "a video essay"
media-player play --video ~/Videos/talk.mp4
media-player play --video https://www.youtube.com/watch?v=... --quality 720
media-player play --video "a long talk" --from 12:30
media-player play --video "a long talk" --terminal
media-player save "kind of blue"
media-player save --video "a documentary"
media-player save --video "a documentary" --quality 720
media-player save --to ~/Music/Jazz
media-player queue add "kind of blue"
media-player queue list
media-player queue shuffle
media-player playlist save chill
media-player playlist play chill --shuffle
media-player playlist list
media-player playlist import ~/Music/lists/roadtrip.m3u
media-player play https://open.spotify.com/track/...
media-player play https://open.spotify.com/album/...
media-player queue add https://open.spotify.com/playlist/...
media-player search https://open.spotify.com/artist/...
media-player playlist add roadtrip https://open.spotify.com/playlist/...
media-player --duration https://open.spotify.com/playlist/...
media-player loop queue
media-player status
media-player seek 1:20
media-player pause
media-player next
media-player volume 0.6
media-player quit
```

## Config

**Path:** `~/.config/media-player/config.toml` (`%APPDATA%\media-player` on
Windows)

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

**Requirements:** Rust 1.88+, `git`, `yt-dlp`, `ffmpeg`, and `curl` for Spotify
links, mpv for `play --video` and `radio`, and on Linux a working ALSA
installation with its development headers (`libasound2-dev` and `pkg-config`
on Debian and Ubuntu). `yt-dlp` is required for YouTube, not for local
playback.

```bash
cargo install --git https://github.com/batusaribay/media-player.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
