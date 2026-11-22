# music-player

A Rust CLI to search and play music from a local library or YouTube

## Why this exists

Most players ask you to build a library, manage a queue, or keep a daemon running. This one takes a name. It scans your music folder once, caches the tags, ranks candidates with a forgiving matcher, and plays the best hit through rodio. If no local track is convincing, it asks YouTube through yt-dlp and caches the audio for the next play.

## How it works

1. `scan` walks every configured root, reads title, artist, album, and duration with lofty, and writes a cache keyed by path, size, and modification time. Unchanged files are reused on later runs.
2. Matching folds case, diacritics, and punctuation, drops noise words, and scores each query token against title, artist, album, and filename. Exact and prefix hits rank highest, then substrings, then edit-distance matches for typos.
3. Playback decodes the file with rodio and blocks until the track ends or you press Ctrl-C. Supported local formats are mp3, flac, m4a/mp4, ogg, wav, and aac.
4. With `--source auto`, a best local score below `network.fallback_threshold` falls through to `yt-dlp ytsearch`, downloads the audio once into the cache, and reuses it on later runs. webm and opus downloads are transcoded to m4a with ffmpeg.
5. Every command supports `--json` for machine-readable events on stdout. Human status goes to stderr, so pipelines stay clean.

Exit codes: 0 success, 1 no match, 2 usage or config error, 3 index error, 4 network or download error, 5 playback error.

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

Examples:

```text
music-player "bohemian rhapsody"
music-player search "kind of blue"
music-player youtube "lofi hip hop"
music-player --json --source youtube "blue in green"
```

## Notes

Running `music-player` with no arguments prints help and exits 0.

Config lives at `~/.config/music-player/config.toml` and is optional:

```toml
[library]
roots = ["~/Music"]

[playback]
volume = 1.0

[network]
enabled = true
fallback_threshold = 0.55
```

`network.enabled` gates only the automatic fallback. Explicit `youtube` or `--source youtube` requests always work. Set `MUSIC_PLAYER_CONFIG` or `MUSIC_PLAYER_CACHE` to override the config file or cache directory, which is useful for tests and portable setups.

The index is stored at `~/.cache/music-player/index.json`, and downloaded audio at `~/.cache/music-player/audio/`, one file per video id. Delete that directory to reclaim space; repeat plays will download again.

YouTube search and download need `yt-dlp` on `PATH`. ffmpeg is needed only when a download is not already m4a, mp3, flac, wav, or ogg. Downloading from YouTube is subject to its terms; this tool is intended for personal use.

## Install

**Requirements:** Rust 1.88+ and `git`.

```bash
cargo install --git https://github.com/batusaribay/music-player.git --locked
```

## License

This project is licensed under the [MIT License](LICENSE).
