use std::cmp::Ordering;

use crate::index::Track;

pub struct Ranked {
    pub score: f32,
    pub track: Track,
}

const STOPWORDS: [&str; 12] = [
    "the", "a", "an", "in", "of", "on", "and", "to", "for", "with", "by", "at",
];

struct Query {
    folded: String,
    compact: String,
    tokens: Vec<String>,
}

fn prepare(query: &str) -> Option<Query> {
    let folded = fold(query);
    if folded.is_empty() {
        return None;
    }
    let mut tokens: Vec<String> = folded
        .split(' ')
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect();
    if tokens.len() > 1 {
        let filtered: Vec<String> = tokens
            .iter()
            .filter(|token| !STOPWORDS.contains(&token.as_str()))
            .cloned()
            .collect();
        if !filtered.is_empty() {
            tokens = filtered;
        }
    }
    let compact: String = folded.split(' ').collect();
    Some(Query {
        folded,
        compact,
        tokens,
    })
}

pub fn rank(tracks: Vec<Track>, query: &str) -> Vec<Ranked> {
    let Some(query) = prepare(query) else {
        return Vec::new();
    };

    let mut ranked: Vec<Ranked> = tracks
        .into_iter()
        .filter_map(|track| {
            let score = score(&query, &track);
            (score > 0.0).then_some(Ranked { score, track })
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.track.title.cmp(&b.track.title))
            .then_with(|| a.track.path.cmp(&b.track.path))
    });
    ranked
}

/// Best local match for a query without cloning the whole library.
pub fn best<'a>(tracks: &'a [Track], query: &str) -> Option<(f32, &'a Track)> {
    let query = prepare(query)?;
    let mut best: Option<(f32, &Track)> = None;
    for track in tracks {
        let score = score(&query, track);
        if score > 0.0 && best.is_none_or(|(current, _)| score > current) {
            best = Some((score, track));
        }
    }
    best
}

fn score(query: &Query, track: &Track) -> f32 {
    let title = fold(&track.title);
    let artist = fold(&track.artist);
    let album = fold(&track.album);
    let file = fold(file_name(&track.path));

    let mut haystack: Vec<&str> = Vec::new();
    for field in [&title, &artist, &album, &file] {
        haystack.extend(field.split(' ').filter(|token| !token.is_empty()));
    }

    let mut total = 0.0;
    for token in &query.tokens {
        let mut best = 0.0f32;
        for candidate in &haystack {
            best = best.max(token_score(token, candidate));
        }
        total += best;
    }
    let mut score = total / query.tokens.len() as f32;

    let title_compact: String = title.split(' ').collect();
    let title_tokens: Vec<&str> = title.split(' ').filter(|token| !token.is_empty()).collect();

    if title == query.folded {
        score += 0.5;
    } else if title.starts_with(&query.folded) || title_compact == query.compact {
        score += 0.3;
    } else if !query.compact.is_empty() && title_compact.contains(&query.compact) {
        score += 0.2;
    } else if query.tokens.iter().all(|token| {
        title_tokens
            .iter()
            .any(|title| title.starts_with(token.as_str()))
    }) {
        score += 0.1;
    }

    score.max(0.0)
}

fn token_score(query: &str, candidate: &str) -> f32 {
    if query == candidate {
        return 1.0;
    }
    if candidate.starts_with(query) {
        return 0.85;
    }
    if query.len() >= 3
        && (candidate.contains(query) || (candidate.len() >= 3 && query.contains(candidate)))
    {
        return 0.7;
    }
    if query.len() >= 4 {
        match edit_distance(query, candidate) {
            0 => return 1.0,
            1 => return 0.8,
            2 if query.len() >= 7 => return 0.6,
            _ => {}
        }
    }
    if query.len() >= 3 && is_subsequence(query, candidate) {
        return 0.5;
    }
    0.0
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 2 {
        return 3;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, left) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let cost = usize::from(left != right);
            current[j + 1] = (previous[j + 1] + 1)
                .min(current[j] + 1)
                .min(previous[j] + cost);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle.chars().all(|target| chars.any(|c| c == target))
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

pub fn fold(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for ch in input.chars() {
        for lower in deaccent(ch).to_lowercase() {
            if lower.is_alphanumeric() {
                if pending_space && !out.is_empty() {
                    out.push(' ');
                }
                pending_space = false;
                out.push(lower);
            } else {
                pending_space = true;
            }
        }
    }
    out
}

fn deaccent(ch: char) -> char {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å'
        | 'Ā' | 'Ă' | 'Ą' => 'a',
        'ç' | 'ć' | 'č' | 'Ç' | 'Ć' | 'Č' => 'c',
        'ď' | 'Ď' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' | 'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę'
        | 'Ě' => 'e',
        'ğ' | 'ģ' | 'Ğ' | 'Ģ' => 'g',
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'Į' => 'i',
        'ĺ' | 'ľ' | 'ł' | 'Ĺ' | 'Ľ' | 'Ł' => 'l',
        'ñ' | 'ń' | 'ň' | 'Ñ' | 'Ń' | 'Ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō'
        | 'Ő' => 'o',
        'ŕ' | 'ř' | 'Ŕ' | 'Ř' => 'r',
        'ś' | 'š' | 'ş' | 'Ś' | 'Š' | 'Ş' => 's',
        'ť' | 'ţ' | 'Ť' | 'Ţ' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' => {
            'u'
        }
        'ý' | 'ÿ' | 'Ý' | 'Ÿ' => 'y',
        'ź' | 'ż' | 'ž' | 'Ź' | 'Ż' | 'Ž' => 'z',
        'æ' | 'Æ' => 'e',
        'œ' | 'Œ' => 'o',
        'ß' => 's',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str) -> Track {
        Track {
            path: format!("/music/{artist} - {title}.mp3"),
            title: title.to_string(),
            artist: artist.to_string(),
            album: String::new(),
            duration_ms: 0,
            size: 0,
            mtime: 0,
        }
    }

    fn tracks() -> Vec<Track> {
        vec![
            track("Bohemian Rhapsody", "Queen"),
            track("Yesterday", "The Beatles"),
            track("So What", "Miles Davis"),
            track("Blue in Green", "Miles Davis"),
        ]
    }

    #[test]
    fn exact_title_wins() {
        let ranked = rank(tracks(), "bohemian rhapsody");
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].track.title, "Bohemian Rhapsody");
        assert!(ranked[0].score > 0.5);
    }

    #[test]
    fn best_matches_without_taking_ownership() {
        let library = tracks();
        let (score, track) = best(&library, "bohemian rhapsody").unwrap();
        assert!(score > 0.5);
        assert_eq!(track.title, "Bohemian Rhapsody");
        assert!(best(&library, "zzzz qqqq").is_none());
        assert!(best(&library, "").is_none());
    }

    #[test]
    fn prefix_query_matches() {
        let ranked = rank(tracks(), "yester");
        assert_eq!(ranked[0].track.title, "Yesterday");
    }

    #[test]
    fn artist_query_matches() {
        let ranked = rank(tracks(), "miles davis");
        assert_eq!(ranked.len(), 2);
        assert!(ranked.iter().all(|hit| hit.track.artist == "Miles Davis"));
    }

    #[test]
    fn typo_still_matches() {
        let ranked = rank(tracks(), "bohemain rhapsody");
        assert_eq!(ranked[0].track.title, "Bohemian Rhapsody");
        assert!(
            ranked[0].score >= 0.55,
            "unexpected score {}",
            ranked[0].score
        );
    }

    #[test]
    fn edit_distance_counts_typos() {
        assert_eq!(edit_distance("bohemian", "bohemain"), 2);
        assert_eq!(edit_distance("yesterday", "yesterdey"), 1);
        assert_eq!(edit_distance("cat", "dog"), 3);
    }

    #[test]
    fn ignores_diacritics_and_punctuation() {
        assert_eq!(fold("Björk: Jóga!"), "bjork joga");
        assert_eq!(fold("  AC/DC  "), "ac dc");
    }

    #[test]
    fn short_tokens_do_not_match_inside_words() {
        assert_eq!(token_score("in", "kind"), 0.0);
    }

    #[test]
    fn partial_album_match_stays_below_threshold() {
        let mut so_what = track("So What", "Miles Davis");
        so_what.album = "Kind of Blue".to_string();
        let ranked = rank(vec![so_what], "blue in green");
        let best = ranked.first().map(|hit| hit.score).unwrap_or(0.0);
        assert!(best < 0.55, "unexpected score {best}");
    }

    #[test]
    fn album_query_matches() {
        let mut so_what = track("So What", "Miles Davis");
        so_what.album = "Kind of Blue".to_string();
        let ranked = rank(vec![so_what], "kind of blue");
        assert_eq!(ranked[0].track.title, "So What");
    }

    #[test]
    fn unrelated_query_returns_nothing() {
        assert!(rank(tracks(), "zzzz qqqq").is_empty());
    }
}
