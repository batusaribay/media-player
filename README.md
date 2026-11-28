# music-player

A Rust CLI to search and play music from a local library or YouTube

![music-player in a terminal](preview.png)

## Why this exists

A player is not a one-shot command. This one keeps a small daemon in the
background, so `music-player play` returns immediately and the music keeps
going. The queue, loop mode, and volume stay in the daemon; the CLI stays
scriptable and works from any terminal.

## How it works

1. The CLI resolves the query against the local index or YouTube and downloads
   YouTube audio into the cache.
2. It sends the track to a loopback daemon over a small JSON protocol. The
   daemon owns rodio playback, so the command exits and the music continues.
3. The daemon holds the queue, loop mode, and volume. `next`, `pause`, `queue
   add`, and `loop` operate on it. It starts on first use and exits with
   `quit`.
4. The index cache, downloaded audio, and daemon state live under
   `~/.cache/music-player`.
5. Commands that return data support `--json`; diagnostics go to stderr.

## Usage

```text
music-player [OPTIONS] [QUERY] [COMMAND]

Commands:
  play      Play the best match, or resume when no query is given
  search    List ranked matches without playing
  youtube   Play from YouTube only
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
music-player "bohemian rhapsody"
music-player queue add "kind of blue"
music-player queue list
music-player loop queue
music-player status
music-player seek 1:20
music-player pause
music-player next
music-player volume 0.6
music-player quit
```

## Notes

* `play` replaces the queue with the best match. `queue add` appends; if
  nothing is playing, it starts playback.
* `seek` accepts seconds, `mm:ss`, or `hh:mm:ss`, and relative forms such as
  `+10` or `-5`. It moves inside the current track without changing tracks.
* `loop` accepts `off`, `track`, or `queue`. `loop queue` repeats the whole
  queue forever.
* The daemon starts automatically on the first command that needs it. `daemon`
  runs it in the foreground, `stop` stops playback, and `quit` exits the
  daemon.
* The queue is in memory. Quitting the daemon clears it.
* There is no autoplay or recommendation engine. The queue is what you add to
  it.
* The daemon listens only on loopback and requires the token in
  `~/.cache/music-player/daemon.json`.

## Config

Optional. Reads `~/.config/music-player/config.toml` if present, or
`%APPDATA%\music-player\config.toml` on Windows. Flags override the file;
defaults apply otherwise.

```toml
[library]
roots = ["~/Music"]

[playback]
volume = 1.0

[network]
enabled = true
fallback_threshold = 0.55
```

## Installation

**Requirements:** Rust 1.88+, `git`, `yt-dlp`, `ffmpeg`, and on Linux a working
ALSA installation. `yt-dlp` is required for YouTube, not for local playback.

```bash
cargo install --git https://github.com/batusaribay/music-player.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
