use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

const EMBED: &str = "https://open.spotify.com/embed";
const ID_LENGTH: usize = 22;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Track,
    Album,
    Playlist,
    Artist,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Album => "album",
            Self::Playlist => "playlist",
            Self::Artist => "artist",
        }
    }

    fn path(self) -> &'static str {
        self.label()
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "track" => Some(Self::Track),
            "album" => Some(Self::Album),
            "playlist" => Some(Self::Playlist),
            "artist" => Some(Self::Artist),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: Kind,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub url: String,
    pub playable: bool,
}

#[derive(Debug, Clone)]
pub struct Collection {
    pub kind: Kind,
    pub name: String,
    pub tracks: Vec<Track>,
}

pub fn parse(input: &str) -> Option<Link> {
    let input = input.trim();
    if let Some(rest) = input.strip_prefix("spotify:") {
        let mut parts = rest.split(':');
        let kind = Kind::from_name(parts.next()?)?;
        let id = parts.next()?;
        if parts.next().is_some() || !valid_id(id) {
            return None;
        }
        return Some(Link {
            kind,
            id: id.to_string(),
        });
    }

    let rest = input
        .strip_prefix("https://")
        .or_else(|| input.strip_prefix("http://"))?;
    let (host, rest) = rest.split_once('/')?;
    let host = host.split(':').next()?;
    if !matches!(
        host,
        "open.spotify.com" | "www.open.spotify.com" | "play.spotify.com"
    ) {
        return None;
    }
    let path = rest.split(['?', '#']).next()?;
    let mut segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    while matches!(segments.first(), Some(part) if part.starts_with("intl-") || *part == "embed") {
        segments.remove(0);
    }
    let [kind, id, ..] = segments.as_slice() else {
        return None;
    };
    let kind = Kind::from_name(kind)?;
    if !valid_id(id) {
        return None;
    }
    Some(Link {
        kind,
        id: (*id).to_string(),
    })
}

pub fn looks_like_link(input: &str) -> bool {
    let input = input.trim();
    input.starts_with("spotify:")
        || input.contains("open.spotify.com/")
        || input.contains("spotify.link/")
        || input.contains("spotify.app.link/")
}

pub fn fetch(link: &Link) -> Result<Collection> {
    let url = format!("{EMBED}/{}/{}", link.kind.path(), link.id);
    let body = http_get(&url)?;
    parse_embed(&body, link)
}

fn http_get(url: &str) -> Result<String> {
    // One request, so curl keeps the dependency tree small and works on every
    // platform the player already supports.
    let output = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-time",
            "20",
            "--user-agent",
            concat!("media-player/", env!("CARGO_PKG_VERSION")),
            url,
        ])
        .output()
        .context("failed to run curl, install it to resolve Spotify links")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("curl failed");
        bail!("failed to fetch Spotify metadata: {reason}");
    }
    String::from_utf8(output.stdout).context("Spotify returned invalid UTF-8")
}

fn parse_embed(body: &str, link: &Link) -> Result<Collection> {
    let json = next_data(body)?;
    let props = json
        .get("props")
        .and_then(|value| value.get("pageProps"))
        .ok_or_else(|| anyhow!("Spotify returned an unexpected page"))?;
    if let Some(status) = props.get("status").and_then(Value::as_u64)
        && status != 200
    {
        let title = props
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("not found");
        bail!("Spotify {} {}: {}", link.kind.label(), link.id, title);
    }
    let entity = props
        .pointer("/state/data/entity")
        .filter(|value| value.is_object())
        .ok_or_else(|| anyhow!("Spotify returned no data for this link"))?;

    let name = clean(entity.get("name").and_then(Value::as_str).unwrap_or(""));
    let tracks = match link.kind {
        Kind::Track => vec![track_from_entity(entity)],
        _ => entity
            .get("trackList")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(track_from_entry).collect())
            .unwrap_or_default(),
    };
    let tracks: Vec<Track> = tracks
        .into_iter()
        .filter(|track| !track.title.is_empty() && !track.url.is_empty())
        .collect();
    if tracks.is_empty() {
        bail!(
            "Spotify {} {} has no playable tracks",
            link.kind.label(),
            link.id
        );
    }
    Ok(Collection {
        kind: link.kind,
        name,
        tracks,
    })
}

fn next_data(body: &str) -> Result<Value> {
    let marker = body
        .find("__NEXT_DATA__")
        .ok_or_else(|| anyhow!("Spotify changed its page format"))?;
    let start = marker
        + body[marker..]
            .find('>')
            .ok_or_else(|| anyhow!("Spotify changed its page format"))?
        + 1;
    let end = start
        + body[start..]
            .find("</script>")
            .ok_or_else(|| anyhow!("Spotify changed its page format"))?;
    serde_json::from_str(&body[start..end]).context("Spotify changed its page format")
}

fn track_from_entity(entity: &Value) -> Track {
    Track {
        title: clean(entity.get("name").and_then(Value::as_str).unwrap_or("")),
        artist: artists(entity),
        duration_ms: entity.get("duration").and_then(Value::as_u64).unwrap_or(0),
        url: track_url(entity),
        playable: entity
            .get("isPlayable")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    }
}

fn track_from_entry(entity: &Value) -> Option<Track> {
    Some(Track {
        title: clean(entity.get("title").and_then(Value::as_str)?),
        artist: clean(entity.get("subtitle").and_then(Value::as_str).unwrap_or("")),
        duration_ms: entity.get("duration").and_then(Value::as_u64).unwrap_or(0),
        url: track_url(entity),
        playable: entity
            .get("isPlayable")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    })
}

fn artists(entity: &Value) -> String {
    entity
        .get("artists")
        .and_then(Value::as_array)
        .map(|artists| {
            artists
                .iter()
                .filter_map(|artist| artist.get("name").and_then(Value::as_str))
                .map(clean)
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn track_url(entity: &Value) -> String {
    entity
        .get("uri")
        .and_then(Value::as_str)
        .and_then(|uri| uri.strip_prefix("spotify:track:"))
        .filter(|id| valid_id(id))
        .map(|id| format!("https://open.spotify.com/track/{id}"))
        .unwrap_or_default()
}

fn valid_id(id: &str) -> bool {
    id.len() == ID_LENGTH && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn clean(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACK_ID: &str = "7qiZfU4dY1lWllzX7mPBI3";

    fn page(entity: &str) -> String {
        let prefix = r#"<html><script id="__NEXT_DATA__" type="application/json">{"props":{"pageProps":{"state":{"data":{"entity":"#;
        let suffix = r#"}}}}}</script></html>"#;
        format!("{prefix}{entity}{suffix}")
    }

    #[test]
    fn parses_links_in_every_supported_form() {
        let id = TRACK_ID;
        for input in [
            format!("https://open.spotify.com/track/{id}"),
            format!("https://open.spotify.com/track/{id}?si=abc123"),
            format!("https://open.spotify.com/intl-de/track/{id}"),
            format!("https://open.spotify.com/embed/track/{id}"),
            format!("http://play.spotify.com/track/{id}"),
            format!("spotify:track:{id}"),
        ] {
            let link = parse(&input).unwrap_or_else(|| panic!("did not parse {input}"));
            assert_eq!(link.kind, Kind::Track);
            assert_eq!(link.id, id);
        }
        assert_eq!(
            parse(&format!("https://open.spotify.com/album/{id}"))
                .unwrap()
                .kind,
            Kind::Album
        );
        assert_eq!(
            parse(&format!("spotify:playlist:{id}")).unwrap().kind,
            Kind::Playlist
        );
        assert_eq!(
            parse(&format!("spotify:artist:{id}")).unwrap().kind,
            Kind::Artist
        );
    }

    #[test]
    fn rejects_other_hosts_and_bad_ids() {
        assert!(parse("https://example.com/track/7qiZfU4dY1lWllzX7mPBI3").is_none());
        assert!(parse("https://open.spotify.com/track/short").is_none());
        assert!(parse("https://open.spotify.com/track/7qiZfU4dY1lWllzX7mPBI!").is_none());
        assert!(parse("https://open.spotify.com/collection/tracks").is_none());
        assert!(parse("spotify:track:7qiZfU4dY1lWllzX7mPBI3:extra").is_none());
        assert!(parse("bohemian rhapsody").is_none());
    }

    #[test]
    fn recognizes_spotify_looking_input() {
        assert!(looks_like_link("https://open.spotify.com/track/x"));
        assert!(looks_like_link("spotify.link/abc"));
        assert!(looks_like_link("spotify:track:x"));
        assert!(!looks_like_link("https://youtu.be/x"));
    }

    #[test]
    fn reads_a_track_with_its_artists() {
        let entity = format!(
            "{{\"type\":\"track\",\"name\":\"Shape of You\",\"uri\":\"spotify:track:{TRACK_ID}\",\"artists\":[{{\"name\":\"Ed Sheeran\"}},{{\"name\":\"Guest\"}}],\"duration\":233712,\"isPlayable\":true}}"
        );
        let link = parse(&format!("https://open.spotify.com/track/{TRACK_ID}")).unwrap();
        let collection = parse_embed(&page(&entity), &link).unwrap();
        assert_eq!(collection.name, "Shape of You");
        assert_eq!(collection.tracks.len(), 1);
        let track = &collection.tracks[0];
        assert_eq!(track.artist, "Ed Sheeran, Guest");
        assert_eq!(track.duration_ms, 233_712);
        assert_eq!(
            track.url,
            format!("https://open.spotify.com/track/{TRACK_ID}")
        );
        assert!(track.playable);
    }

    #[test]
    fn reads_album_and_playlist_track_lists() {
        let entity = format!(
            "{{\"type\":\"album\",\"name\":\"Divide\",\"trackList\":[{{\"title\":\"Eraser\",\"subtitle\":\"Ed Sheeran\",\"duration\":227426,\"uri\":\"spotify:track:{TRACK_ID}\",\"isPlayable\":true}},{{\"title\":\"Locked\",\"subtitle\":\"Someone\",\"duration\":1000,\"uri\":\"spotify:track:{TRACK_ID}\",\"isPlayable\":false}}]}}"
        );
        for kind in ["album", "playlist", "artist"] {
            let link = parse(&format!("https://open.spotify.com/{kind}/{TRACK_ID}")).unwrap();
            let collection = parse_embed(&page(&entity), &link).unwrap();
            assert_eq!(collection.name, "Divide");
            assert_eq!(collection.tracks.len(), 2);
            assert_eq!(collection.tracks[0].title, "Eraser");
            assert_eq!(collection.tracks[0].artist, "Ed Sheeran");
            assert!(!collection.tracks[1].playable);
        }
    }

    #[test]
    fn reports_missing_tracks_from_the_page() {
        let body = "<script id=\"__NEXT_DATA__\">{\"props\":{\"pageProps\":{\"status\":404,\"title\":\"Page not found\"}}}</script>";
        let link = parse(&format!("https://open.spotify.com/track/{TRACK_ID}")).unwrap();
        let error = parse_embed(body, &link).unwrap_err().to_string();
        assert!(error.contains("not found"), "unexpected error: {error}");
    }

    #[test]
    fn rejects_pages_without_next_data() {
        let link = parse(&format!("https://open.spotify.com/track/{TRACK_ID}")).unwrap();
        assert!(parse_embed("<html>hello</html>", &link).is_err());
    }
}
