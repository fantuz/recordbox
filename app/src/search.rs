//! Browser search queries (#82): plain words plus field conditions such as `bpm:120-128`,
//! `key:~8A`, `rating:>=4`, `-genre:house` and `"quoted phrase"`, all combined with AND.
//!
//! Plain words are matched against each track's cached, folded search text (see
//! `App::rebuild_list`), so a keystroke no longer re-normalises every track.
use crate::model::{parse_key, Track};
use crate::smart::fold;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextField {
    Title,
    Artist,
    Album,
    Genre,
    Label,
    Remixer,
    Comment,
    Tag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumField {
    Bpm,
    Rating,
    Year,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    /// Folded text that must occur in the track's search text.
    Word(String),
    /// Folded text that must occur in one field.
    Text(TextField, String),
    /// Inclusive range.
    Num(NumField, f64, f64),
    /// Key index (0–23); `true`: harmonically compatible keys also pass.
    Key(i32, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    pub cond: Cond,
    pub negated: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub terms: Vec<Term>,
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }
    /// Whether any term needs the cached search text.
    pub fn uses_words(&self) -> bool {
        self.terms.iter().any(|t| matches!(t.cond, Cond::Word(_)))
    }
}

fn text_field(name: &str) -> Option<TextField> {
    Some(match name {
        "title" | "t" => TextField::Title,
        "artist" | "a" => TextField::Artist,
        "album" => TextField::Album,
        "genre" | "g" => TextField::Genre,
        "label" => TextField::Label,
        "remixer" => TextField::Remixer,
        "comment" | "comments" => TextField::Comment,
        "tag" | "mytag" => TextField::Tag,
        _ => return None,
    })
}

fn num_field(name: &str) -> Option<NumField> {
    Some(match name {
        "bpm" => NumField::Bpm,
        "rating" | "stars" => NumField::Rating,
        "year" => NumField::Year,
        _ => return None,
    })
}

fn num(s: &str) -> Option<f64> {
    let v: f64 = s.trim().replace(',', ".").parse().ok()?;
    v.is_finite().then_some(v)
}

/// `126`, `120-128`, `>=124`, `>124`, `<=130`, `<130`. A single BPM allows ±0.5; a single
/// rating or year is exact.
fn range(field: NumField, s: &str) -> Option<(f64, f64)> {
    let step = if field == NumField::Bpm { 0.01 } else { 1.0 };
    if let Some(r) = s.strip_prefix(">=") {
        return Some((num(r)?, f64::INFINITY));
    }
    if let Some(r) = s.strip_prefix("<=") {
        return Some((f64::NEG_INFINITY, num(r)?));
    }
    if let Some(r) = s.strip_prefix('>') {
        return Some((num(r)? + step, f64::INFINITY));
    }
    if let Some(r) = s.strip_prefix('<') {
        return Some((f64::NEG_INFINITY, num(r)? - step));
    }
    if let Some((lo, hi)) = s.split_once('-').filter(|(lo, _)| !lo.is_empty()) {
        let (a, b) = (num(lo)?, num(hi)?);
        return Some((a.min(b), a.max(b)));
    }
    let v = num(s)?;
    Some(if field == NumField::Bpm {
        (v - 0.5, v + 0.5)
    } else {
        (v, v)
    })
}

/// Split on whitespace, keeping `"quoted phrases"` (also after a `field:` or `-`) together.
fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Parse the search box. Anything that is not a recognised `field:value` stays a plain
/// word, so ordinary searches such as `12:00` or `feat.` behave as before.
pub fn parse(input: &str) -> Query {
    let mut terms = Vec::new();
    for raw in tokens(input) {
        let (negated, body) = match raw.strip_prefix('-') {
            Some(rest) if !rest.is_empty() => (true, rest),
            _ => (false, raw.as_str()),
        };
        let field_cond = body.split_once(':').and_then(|(name, value)| {
            let name = name.to_ascii_lowercase();
            if value.is_empty() {
                return None;
            }
            if let Some(f) = num_field(&name) {
                let (lo, hi) = range(f, value)?;
                return Some(Cond::Num(f, lo, hi));
            }
            if name == "key" {
                let (compat, k) = match value.strip_prefix('~') {
                    Some(k) => (true, k),
                    None => (false, value),
                };
                let key = parse_key(k);
                return (key >= 0).then_some(Cond::Key(key, compat));
            }
            text_field(&name).map(|f| Cond::Text(f, fold(value)))
        });
        let cond = match field_cond {
            Some(c) => c,
            None => {
                let w = fold(body);
                if w.is_empty() {
                    continue;
                }
                // A quoted phrase was kept as one token; a plain token never has spaces.
                Cond::Word(w)
            }
        };
        terms.push(Term { cond, negated });
    }
    Query { terms }
}

/// The folded text plain words are matched against, for a search scope (see
/// `app::SEARCH_SCOPES`). `tags` is the track's My Tag names, comma-separated.
pub fn haystack(t: &Track, scope: u8, alnum: bool, tags: &str) -> String {
    match scope {
        1 => fold(&t.display_title()),
        2 => fold(&format!("{} {} {}", t.artist, t.remixer, t.original_artist)),
        3 => fold(&t.album),
        4 => fold(&t.genre),
        5 => fold(&t.label),
        6 => fold(&t.comment),
        7 => fold(tags),
        _ => fold(&format!(
            "{} {} {} {} {} {} {} {} {} {} {} {}",
            t.display_title(),
            t.artist,
            t.album,
            t.genre,
            t.label,
            t.remixer,
            t.comment,
            t.composer,
            t.mix_name,
            t.key_label(alnum),
            crate::model::key_name(t.key, alnum),
            tags
        )),
    }
}

/// Whether a track passes every term. `hay` is the track's search text (only read when the
/// query has plain words); `tags` gives its My Tag names on demand.
pub fn matches(q: &Query, t: &Track, hay: &str, tags: impl Fn() -> String) -> bool {
    q.terms.iter().all(|term| {
        let hit = match &term.cond {
            Cond::Word(w) => hay.contains(w.as_str()),
            Cond::Text(f, w) => {
                let field = match f {
                    TextField::Title => fold(&t.display_title()),
                    TextField::Artist => fold(&format!("{} {}", t.artist, t.original_artist)),
                    TextField::Album => fold(&t.album),
                    TextField::Genre => fold(&t.genre),
                    TextField::Label => fold(&t.label),
                    TextField::Remixer => fold(&t.remixer),
                    TextField::Comment => fold(&t.comment),
                    TextField::Tag => fold(&tags()),
                };
                field.contains(w.as_str())
            }
            Cond::Num(f, lo, hi) => {
                let v = match f {
                    NumField::Bpm => t.bpm,
                    NumField::Rating => f64::from(t.rating),
                    NumField::Year => f64::from(t.year),
                };
                // An unknown BPM or year never satisfies a range.
                let known = match f {
                    NumField::Bpm => v > 0.0,
                    NumField::Year => v > 0.0,
                    NumField::Rating => true,
                };
                known && v >= *lo - 1e-9 && v <= *hi + 1e-9
            }
            Cond::Key(k, compat) => {
                if *compat {
                    crate::app::compatible_key(*k, t.key)
                } else {
                    t.key == *k
                }
            }
        };
        hit != term.negated
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(
        title: &str,
        artist: &str,
        genre: &str,
        bpm: f64,
        key: &str,
        rating: u8,
        year: i32,
    ) -> Track {
        Track {
            title: title.into(),
            artist: artist.into(),
            genre: genre.into(),
            bpm,
            key: parse_key(key),
            rating,
            year,
            ..Default::default()
        }
    }

    fn hit(q: &str, t: &Track) -> bool {
        let query = parse(q);
        matches(&query, t, &haystack(t, 0, true, "Warmup"), || {
            "Warmup".into()
        })
    }

    #[test]
    fn parses_fields_ranges_negation_and_phrases() {
        let q = parse(r#"bpm:120-128 key:~8A -genre:house "deep cut" rating:>=4 12:00"#);
        assert_eq!(q.terms.len(), 6);
        assert_eq!(q.terms[0].cond, Cond::Num(NumField::Bpm, 120.0, 128.0));
        assert_eq!(q.terms[1].cond, Cond::Key(parse_key("8A"), true));
        assert!(q.terms[2].negated);
        assert_eq!(
            q.terms[2].cond,
            Cond::Text(TextField::Genre, "house".into())
        );
        assert_eq!(q.terms[3].cond, Cond::Word("deep cut".into()));
        assert_eq!(
            q.terms[4].cond,
            Cond::Num(NumField::Rating, 4.0, f64::INFINITY)
        );
        // Not a field: stays a plain word.
        assert_eq!(q.terms[5].cond, Cond::Word("12:00".into()));
        assert!(parse("   ").is_empty());
        assert_eq!(
            parse("-").terms,
            vec![Term {
                cond: Cond::Word("-".into()),
                negated: false
            }]
        );
    }

    #[test]
    fn matches_like_the_filter_panel() {
        let t = track("Night Drive", "Ané", "Techno", 126.0, "8A", 4, 2019);
        assert!(hit("ane drive", &t), "plain words are folded");
        assert!(hit("bpm:126", &t) && hit("bpm:125.6", &t) && !hit("bpm:127", &t));
        assert!(hit("bpm:120-128 rating:>=4 year:2018-2020", &t));
        assert!(!hit("bpm:>126", &t) && hit("bpm:>=126", &t));
        assert!(hit("key:8A", &t) && hit("key:Am", &t) && !hit("key:9A", &t));
        assert!(hit("key:~9A", &t) && hit("key:~8B", &t) && !hit("key:~10A", &t));
        assert!(hit("-genre:house", &t) && !hit("-genre:techno", &t));
        assert!(hit("tag:warm", &t) && !hit("-tag:warm", &t));
        assert!(!hit("-drive", &t));
        assert!(hit("\"night drive\"", &t) && !hit("\"drive night\"", &t));
        let unknown = track("Intro", "", "", 0.0, "", 0, 0);
        assert!(
            !hit("bpm:<200", &unknown),
            "an unanalysed BPM is not in any range"
        );
        assert!(hit("rating:0", &unknown));
    }

    /// Per-keystroke cost with the cached search text: `cargo test --release search::tests::bench -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_100k_tracks() {
        let tracks: Vec<Track> = (0..100_000)
            .map(|i| {
                track(
                    &format!("Track {i} Extended Mix"),
                    &format!("Artist {}", i % 997),
                    "Tech House",
                    118.0 + (i % 20) as f64,
                    "8A",
                    (i % 6) as u8,
                    2000 + i % 25,
                )
            })
            .collect();
        let t0 = std::time::Instant::now();
        let hay: Vec<String> = tracks.iter().map(|t| haystack(t, 0, true, "")).collect();
        let build = t0.elapsed();
        for q in ["artist 99", "bpm:124-126 key:~8A", "extended -house"] {
            let query = parse(q);
            let t1 = std::time::Instant::now();
            let n = tracks
                .iter()
                .zip(&hay)
                .filter(|(t, h)| matches(&query, t, h, String::new))
                .count();
            eprintln!(
                "{q:?}: {n} hits in {:?} (cache built once in {build:?})",
                t1.elapsed()
            );
        }
    }
}
