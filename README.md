# music-player

A Rust CLI to search and play music from a local library or YouTube

![music-player in a terminal](preview.png)

## Why this exists

Most players ask you to build a library, manage a queue, or keep a daemon running. This one takes a name. It scans your music folder once, caches the tags, ranks candidates with a forgiving matcher, and plays the best hit through rodio. If no local track is convincing, it asks YouTube through yt-dlp and caches the audio for the next play.

## How it works

1. `scan` walks every configured root, reads title, artist, album, and duration with lofty, and writes a cache keyed by path, size, and modification time. Unchanged files are reused on later runs.
2. Matching folds case, diacritics, and punctuation, drops noise words, and scores each query token against title, artist, album, and filename. Exact and prefix hits rank highest, then substrings, then edit-distance matches for typos.
3. Playback decodes the file with rodio and blocks until the track ends or you press Ctrl-C. Supported local formats are mp3, flac, m4a/mp4, ogg, wav, and aac.
4. With `--source auto`, a best local score below `network.fallback_threshold` falls through to `yt-dlp ytsearch`, downloads the audio once into the cache, and reuses it on later runs. webm and opus downloads are transcoded to m4a with ffmpeg.
5. Every command supports `--json` for machine-readable events on stdout. Human status goes to stderr, so pipelines stay clean.

## Usage

```text
music-player [OPTIONS] [QUERY] [COMMAND]

Commands:
  play     Play the best match
  search   List ranked matches without playing
  youtube  Play from YouTube only
  scan     Rebuild the local index
  config   Print the resolved config
  help     Print this message or the help of the given subcommand(s)

Arguments:
  [QUERY]  Song name or search query

Options:
      --json             Emit JSON to stdout
      --source <SOURCE>  Where to look for the song [default: auto] [possible values: auto, local, youtube]
      --limit <LIMIT>    Maximum number of results [default: 10]
      --volume <VOLUME>  Playback volume from 0.0 to 1.0
      --no-cache         Bypass the index cache for this run
      --duration         Print the duration without playing
  -h, --help             Print help
  -V, --version          Print version
```

```text
music-player "bohemian rhapsody"
music-player search "kind of blue"
music-player youtube "lofi hip hop"
music-player --json --source youtube "blue in green"
```

## Notes

`network.enabled` gates only the automatic fallback; an explicit `youtube`
request always works. The index and downloaded audio are cached under
`~/.cache/music-player`, so deleting that directory reclaims space and causes
later plays to rebuild or download again.

## Config

Optional. Reads `~/.config/music-player/config.toml` if present. Flags override the file; defaults apply otherwise.

```toml
[library]
roots = ["~/Music"]

[playback]
volume = 1.0

[network]
enabled = true
fallback_threshold = 0.55
```

## Install

**Requirements:** Rust 1.88+, `git`, `yt-dlp`, `ffmpeg`, and on Linux a working
ALSA installation. `yt-dlp` is required for YouTube, not for local playback.

```bash
cargo install --git https://github.com/batusaribay/music-player.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
