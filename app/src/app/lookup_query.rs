//! Keep the proposed network query separate from the library fields used to guard saved evidence.
use super::edition_title;
use crate::{
    model::Track,
    onetagger::{valid_query, MatchTags, Provider},
};
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LookupOrigin {
    Catalog,
    Saved,
    Manual,
    CombinedTitle,
    Filename,
    Embedded,
    Recognition,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LookupQuery {
    pub artist: String,
    pub title: String,
    pub origin: LookupOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LookupChoice {
    // Bind approval to the exact library row, including its location and mix.
    identity: (i64, String, String, String, String),
    pub query: LookupQuery,
}

impl LookupChoice {
    pub fn new(t: &Track, query: LookupQuery) -> Self {
        Self {
            identity: (
                t.id,
                t.path.clone(),
                t.artist.clone(),
                t.title.clone(),
                t.mix_name.clone(),
            ),
            query,
        }
    }
    pub fn applies(&self, t: &Track) -> bool {
        let (id, path, artist, title, mix) = &self.identity;
        *id == t.id
            && path == &t.path
            && artist == &t.artist
            && title == &t.title
            && mix == &t.mix_name
    }
}

impl LookupQuery {
    pub(crate) fn new(artist: &str, title: &str, mix: &str, origin: LookupOrigin) -> Option<Self> {
        let title = edition_title(title, mix);
        valid_query(artist, &title).then(|| Self {
            artist: artist.trim().to_owned(),
            title,
            origin,
        })
    }
}

/// Only one spaced, top-level dash can identify the boundary. Preserve edition text,
/// numeric suffixes and hyphens inside names. A download site's name is a poor artist credit.
fn split_pair(s: &str) -> Option<(&str, &str)> {
    if s.contains(['/', '\\']) || s.starts_with("._") || s.chars().any(char::is_control) {
        return None;
    }
    let mut closing = Vec::new();
    let mut separator = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' => closing.push(')'),
            '[' => closing.push(']'),
            ')' | ']' if closing.pop() != Some(c) => return None,
            '-' | '–' | '—'
                if closing.is_empty()
                    && s[..i].ends_with(' ')
                    && s[i + c.len_utf8()..].starts_with(' ') =>
            {
                if separator.replace((i, c.len_utf8())).is_some() {
                    return None;
                }
            }
            _ => {}
        }
    }
    if !closing.is_empty() {
        return None;
    }
    let (i, width) = separator?;
    let (a, t) = (s[..i].trim(), s[i + width..].trim());
    let host = !a.contains(char::is_whitespace)
        && a.rsplit_once('.').is_some_and(|(name, suffix)| {
            !name.is_empty() && suffix.len() >= 2 && suffix.bytes().all(|c| c.is_ascii_alphabetic())
        });
    (!host && a.chars().any(char::is_alphabetic) && valid_query(a, t)).then_some((a, t))
}

pub(crate) fn catalog_query(t: &Track) -> Result<LookupQuery, &'static str> {
    let (a, title) = (t.artist.trim(), t.title.trim());
    if !a.is_empty() && !title.is_empty() {
        return LookupQuery::new(a, title, &t.mix_name, LookupOrigin::Catalog)
            .ok_or("Artist or full title contains invalid text or exceeds 512 UTF-8 bytes.");
    }
    if a.is_empty() {
        if let Some((artist, song)) = split_pair(title) {
            return LookupQuery::new(artist, song, &t.mix_name, LookupOrigin::CombinedTitle)
                .ok_or("The suggested artist or full title exceeds the lookup limits.");
        }
    }
    // A catalog may contain a Windows path even when running on macOS or Linux.
    let name = t.file_name();
    let file = Path::new(&name);
    if crate::audio::has_audio_extension(file) {
        if let Some((artist, song)) = file
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(split_pair)
        {
            // A filename may fill an empty field only when it agrees with any existing credit.
            if (a.is_empty() || a.eq_ignore_ascii_case(artist))
                && (title.is_empty() || title.eq_ignore_ascii_case(song))
            {
                return LookupQuery::new(
                    if a.is_empty() { artist } else { a },
                    if title.is_empty() { song } else { title },
                    &t.mix_name,
                    LookupOrigin::Filename,
                )
                .ok_or("The suggested artist or full title exceeds the lookup limits.");
            }
        }
    }
    Err(match (a.is_empty(), title.is_empty()) {
        (true, true) => "Artist and Track Title are empty.",
        (true, false) => "Artist is empty.",
        _ => "Track Title is empty.",
    })
}

#[derive(Debug)]
pub(crate) enum SkipLookup {
    Fields(&'static str),
    Conflict,
    Suggestion(LookupQuery),
    Cached,
    Removed,
}

#[derive(Default)]
pub(crate) struct LookupCounts {
    pub ready: usize,
    pub fields: usize,
    pub conflicts: usize,
    pub suggestions: usize,
    pub cached: usize,
    pub removed: usize,
}

impl LookupCounts {
    pub fn record<T>(&mut self, result: &Result<T, SkipLookup>) {
        match result {
            Ok(_) => self.ready += 1,
            Err(SkipLookup::Fields(_)) => self.fields += 1,
            Err(SkipLookup::Conflict) => self.conflicts += 1,
            Err(SkipLookup::Suggestion(_)) => self.suggestions += 1,
            Err(SkipLookup::Cached) => self.cached += 1,
            Err(SkipLookup::Removed) => self.removed += 1,
        }
    }
    pub fn total(&self) -> usize {
        self.ready + self.fields + self.conflicts + self.suggestions + self.cached + self.removed
    }
    pub fn summary(&self) -> String {
        let total = self.total();
        let mut parts = vec![format!(
            "{} of {total} selected for catalog lookup",
            self.ready
        )];
        for (count, description) in [
            (self.fields, "with missing or invalid fields"),
            (self.conflicts, "with conflicting saved identity"),
            (self.suggestions, "with unapproved suggestions"),
            (self.cached, "already cached for all selected services"),
            (self.removed, "no longer in this library"),
        ] {
            if count > 0 {
                parts.push(format!("{count} {description}"));
            }
        }
        parts.join(" · ")
    }
}

fn same_text(a: &str, b: &str) -> bool {
    let normalize = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    normalize(a) == normalize(b)
}

pub(super) fn agrees_with_evidence(
    saved: &[MatchTags],
    artist: &str,
    title: &str,
    catalog_artist: &str,
    catalog_title: &str,
    mix: &str,
) -> bool {
    saved.iter().all(|hit| {
        if hit.has_verified_identity() {
            same_text(&hit.matched_artist, artist) && same_text(&hit.matched_title, title)
        } else {
            // Earlier releases only accepted the unmodified catalog pair.
            same_text(catalog_artist, artist)
                && same_text(&edition_title(catalog_title, mix), title)
        }
    })
}

pub(crate) fn review_query(
    t: Option<&Track>,
    sources: &[Provider],
    saved: &[MatchTags],
    choice: Option<&LookupChoice>,
) -> Result<LookupQuery, SkipLookup> {
    let t = t.ok_or(SkipLookup::Removed)?;
    if let Some(choice) = choice.filter(|choice| choice.applies(t)) {
        if !agrees_with_evidence(
            saved,
            &choice.query.artist,
            &choice.query.title,
            &t.artist,
            &t.title,
            &t.mix_name,
        ) {
            return Err(SkipLookup::Conflict);
        }
    }
    if !sources.is_empty()
        && sources
            .iter()
            .all(|p| saved.iter().any(|hit| hit.provider == p.name()))
    {
        return Err(SkipLookup::Cached);
    }
    if let Some(choice) = choice.filter(|c| c.applies(t)) {
        return Ok(choice.query.clone());
    }
    if let Some(hit) = saved.iter().find(|hit| hit.has_verified_identity()) {
        if let Some(query) = LookupQuery::new(
            &hit.matched_artist,
            &hit.matched_title,
            "",
            LookupOrigin::Saved,
        ) {
            return Ok(query);
        }
    }
    let query = catalog_query(t).map_err(SkipLookup::Fields)?;
    if query.origin == LookupOrigin::Catalog {
        Ok(query)
    } else {
        Err(SkipLookup::Suggestion(query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(artist: &str, title: &str, path: &str) -> Track {
        Track {
            id: 7,
            artist: artist.into(),
            title: title.into(),
            path: path.into(),
            ..Track::default()
        }
    }

    #[test]
    fn combined_title_needs_approval_and_keeps_the_edition() {
        let t = track("", "Chris Stussy - Evening Drive (PIVADE002)", "/demo.mp3");
        let services = [Provider::Itunes];
        let Err(SkipLookup::Suggestion(q)) = review_query(Some(&t), &services, &[], None) else {
            panic!("unapproved pair reached a provider")
        };
        assert_eq!(
            (q.artist.as_str(), q.title.as_str()),
            ("Chris Stussy", "Evening Drive (PIVADE002)")
        );
        let approved = LookupChoice::new(&t, q.clone());
        assert_eq!(
            review_query(Some(&t), &services, &[], Some(&approved)).unwrap(),
            q
        );
        let mut edited = t;
        edited.path = "/different.mp3".into();
        assert!(matches!(
            review_query(Some(&edited), &services, &[], Some(&approved)),
            Err(SkipLookup::Suggestion(_))
        ));
    }

    #[test]
    fn filename_uses_only_the_basename_and_excludes_download_wrappers() {
        let t = track("", "", r"C:\Users\DJ\Music\Bellaire - Paris City Jazz.flac");
        let q = catalog_query(&t).unwrap();
        assert_eq!(
            (q.artist.as_str(), q.title.as_str(), q.origin),
            ("Bellaire", "Paris City Jazz", LookupOrigin::Filename)
        );
        for name in [
            "y2mate.is - A remix",
            "A - B - C",
            "102948 - Some Song",
            "A - Song (one",
            "._A - Track",
        ] {
            assert!(
                catalog_query(&track("", name, r"C:\Private - Folder\sample.wav")).is_err(),
                "{name}"
            );
        }
        let t = track("Gotye", "", "/Other - Tune.mp3");
        assert!(catalog_query(&t).is_err());
        let t = track("Original Artist", "Song - Live", "Download - Different.mp3");
        assert_eq!(catalog_query(&t).unwrap().origin, LookupOrigin::Catalog);
    }

    #[test]
    fn selected_counts_and_prior_identity_explain_each_skip() {
        let t = track("", "Bellaire - Paris City Jazz", "/mix");
        let sources = [Provider::Itunes, Provider::Deezer];
        let apple = MatchTags {
            matched_artist: "Bellaire".into(),
            matched_title: "Paris City Jazz".into(),
            provider: "iTunes".into(),
            track_id: "1753987284".into(),
            release_id: "1753987282".into(),
            genre_scope: "track".into(),
            ..Default::default()
        };
        let saved = [apple];
        assert_eq!(
            review_query(Some(&t), &sources, &saved, None)
                .unwrap()
                .origin,
            LookupOrigin::Saved
        );
        let wrong = LookupChoice::new(
            &t,
            LookupQuery::new("Another", "Edition", "", LookupOrigin::Manual).unwrap(),
        );
        assert!(matches!(
            review_query(Some(&t), &sources, &saved, Some(&wrong)),
            Err(SkipLookup::Conflict)
        ));
        let mut counts = LookupCounts::default();
        counts.record(&review_query(Some(&t), &sources, &saved, None));
        counts.record(&review_query(Some(&t), &[Provider::Itunes], &saved, None));
        counts.record(&review_query(Some(&t), &sources, &[], None));
        counts.record(&review_query(
            Some(&track("", "HORN", "/1")),
            &sources,
            &[],
            None,
        ));
        counts.record(&review_query(None, &sources, &[], None));
        assert_eq!(
            (
                counts.ready,
                counts.suggestions,
                counts.fields,
                counts.cached,
                counts.removed,
                counts.total()
            ),
            (1, 1, 1, 1, 1, 5)
        );
    }
}
