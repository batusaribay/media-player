# media-player

A Rust CLI to play audio and video from local files or YouTube

![media-player in a terminal](preview.png)

## Why this exists

A player is not a one-shot command. This one keeps a small daemon in the
background, so `media-player play` returns immediately and the music keeps
going. The queue, loop mode, and volume stay in the daemon; the CLI stays
scriptable and works from any terminal. `watch` hands video to mpv, which keeps
its own resume positions.

## How it works

1. The CLI resolves the query against the local index or YouTube and downloads
   YouTube audio into the cache.
2. `save` copies a downloaded track into the library with an
   `Artist - Title` name and tags, so it plays offline like any local file.
   `save --video` downloads a merged video with yt-dlp instead.
3. Audio goes to a loopback daemon over a small JSON protocol. The daemon owns
   rodio playback, so the command exits and the music continues.
4. The daemon holds the queue, loop mode, and volume. `next`, `pause`, `queue
   add`, and `loop` operate on it. It starts on first use and exits with
   `quit`.
5. `watch` resolves a URL or the best YouTube match and runs mpv with a private
   watch-later directory, so closing the window resumes where you stopped next
   time.
6. The index cache, downloaded audio, video resume state, and daemon state live
   under the platform cache directory, `~/.cache/media-player` on Linux.
7. Commands that return data support `--json`; diagnostics go to stderr.

## Usage

```text
media-player [OPTIONS] [QUERY] [COMMAND]

Commands:
  play      Play the best match, or resume when no query is given
  search    List ranked matches without playing
  youtube   Play from YouTube only
  watch     Watch a video in mpv, resuming where you stopped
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
media-player watch "a video essay"
media-player watch https://www.youtube.com/watch?v=... --quality 720
media-player watch "a long talk" --from 12:30
media-player save "kind of blue"
media-player save --video "a documentary"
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

* `play` replaces the queue with the best match. `queue add` appends; if
  nothing is playing, it starts playback.
* `save` downloads the best YouTube match into `library.download_dir` as
  `Artist - Title.m4a`, writes title and artist tags, and leaves the file
  where `scan` will index it. `save --video` writes a merged video into
  `library.video_dir` instead. Both always search YouTube, so a similar local
  track does not block saving a variant; pass `--source local` to check the
  library instead. Passing no query saves the current YouTube track. Saving
  the same name twice keeps the existing file.
* `watch` accepts a URL or a search query. It resumes from the last position by
  default; `--no-resume` starts from the beginning and `--from` starts at a
  given time.
* `seek` accepts seconds, `mm:ss`, or `hh:mm:ss`, and relative forms such as
  `+10` or `-5`. It moves inside the current track without changing tracks.
* `loop` accepts `off`, `track`, or `queue`. `loop queue` repeats the whole
  queue forever.
* The daemon starts automatically on the first command that needs it. `daemon`
  runs it in the foreground, `stop` stops playback, and `quit` exits the
  daemon.
* The audio queue is in memory. Quitting the daemon clears it. Video resume
  positions are kept by mpv in the cache directory.
* There is no autoplay or recommendation engine. The queue is what you add to
  it.
* The daemon listens only on loopback and requires the token in
  `~/.cache/media-player/daemon.json`.

## Config

Optional. Reads `~/.config/media-player/config.toml` if present, or
`%APPDATA%\media-player\config.toml` on Windows. The old `music-player` config
is used when the new one does not exist. Flags override the file; defaults
apply otherwise.

```toml
[library]
roots = ["~/Music"]
download_dir = "~/Music"
video_dir = "~/Videos"

[playback]
volume = 1.0

[network]
enabled = true
fallback_threshold = 0.55
```

`download_dir` defaults to the first entry of `roots`, and `video_dir`
defaults to `~/Videos`.

## Installation

**Requirements:** Rust 1.88+, `git`, `yt-dlp`, `ffmpeg`, mpv for `watch`, and
on Linux a working ALSA installation. `yt-dlp` is required for YouTube, not for
local playback.

```bash
cargo install --git https://github.com/batusaribay/music-player.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
