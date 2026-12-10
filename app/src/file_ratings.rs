//! Read-only file-rating proposals. A proposal is not a library edit until reviewed.
use anyhow::{Context, Result, bail, ensure};
use lofty::{
    config::ParseOptions,
    file::{AudioFile, FileType},
    flac::FlacFile,
    id3::v2::{Frame, Id3v2Tag},
    iff::{aiff::AiffFile, wav::WavFile},
    mp4::{AtomData, AtomIdent, Ilst, Mp4File},
    mpeg::MpegFile,
    ogg::{OpusFile, VorbisComments, VorbisFile},
    probe::Probe,
};
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    collections::HashSet,
    fs::{File, Metadata},
    io::BufReader,
    path::Path,
    time::{Duration, SystemTime},
};

pub(crate) const MAX_SELECTION: usize = 50;
const ONETAGGER_OWNER: &str = "no@email";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Format {
    Popm,
    Vorbis,
    Mp4,
}

impl Format {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Popm => "ID3 POPM (no@email)",
            Self::Vorbis => "Vorbis RATING",
            Self::Mp4 => "MP4 rate",
        }
    }

    fn step(self) -> u8 {
        match self {
            Self::Popm => 51,
            Self::Vorbis | Self::Mp4 => 20,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Rating {
    pub(crate) format: Format,
    pub(crate) raw: u8,
    pub(crate) stars: u8,
    pub(crate) other_owners: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Reading {
    Value(Rating),
    NoRating,
    Unrated,
    Ambiguous,
    OtherOwner,
    Unsupported,
}

fn rating(format: Format, values: impl Iterator<Item = Option<u8>>, other_owners: bool) -> Reading {
    let mut found = None;
    for v in values {
        let Some(v) = v.filter(|v| v.is_multiple_of(format.step()) && v / format.step() <= 5)
        else {
            return Reading::Ambiguous;
        };
        if found.replace(v).is_some_and(|p| p != v) {
            return Reading::Ambiguous;
        }
    }
    match found {
        Some(0) => Reading::Unrated, // Import never clears an existing library rating.
        Some(raw) => Reading::Value(Rating {
            format,
            raw,
            stars: raw / format.step(),
            other_owners,
        }),
        None if other_owners => Reading::OtherOwner,
        None => Reading::NoRating,
    }
}

fn popm(tag: Option<&Id3v2Tag>) -> Reading {
    let frames = tag
        .into_iter()
        .flat_map(IntoIterator::into_iter)
        .filter_map(|f| {
            if let Frame::Popularimeter(frame) = f {
                Some(frame)
            } else {
                None
            }
        });
    let foreign = frames.clone().any(|p| p.email != ONETAGGER_OWNER);
    rating(
        Format::Popm,
        frames
            .filter(|p| p.email == ONETAGGER_OWNER)
            .map(|p| Some(p.rating)),
        foreign,
    )
}

fn decimal(value: &str) -> Option<u8> {
    let value = value.trim();
    if value.is_empty() || value.len() > 3 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn vorbis(tag: Option<&VorbisComments>) -> Reading {
    rating(
        Format::Vorbis,
        tag.into_iter()
            .flat_map(|t| t.get_all("RATING"))
            .map(decimal),
        false,
    )
}

fn mp4(tag: Option<&Ilst>) -> Reading {
    let values = tag
        .into_iter()
        .flat_map(IntoIterator::into_iter)
        .filter(|a| *a.ident() == AtomIdent::Fourcc(*b"rate"))
        .flat_map(|a| a.data())
        .map(|data| match data {
            AtomData::UTF8(v) | AtomData::UTF16(v) => decimal(v),
            AtomData::SignedInteger(v) => u8::try_from(*v).ok(),
            AtomData::UnsignedInteger(v) => u8::try_from(*v).ok(),
            _ => None,
        });
    rating(Format::Mp4, values, false)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
}

fn stamp(m: &Metadata) -> Result<Stamp> {
    ensure!(m.is_file(), "Not a regular audio file");
    Ok(Stamp {
        size: m.len(),
        modified: m.modified()?,
        #[cfg(unix)]
        identity: {
            use std::os::unix::fs::MetadataExt;
            (m.dev(), m.ino())
        },
    })
}

fn path_stamp(path: &Path) -> Result<Stamp> {
    let m = crate::rbimport::discovery::plain_entry(path)?.context("Audio file is missing")?;
    stamp(&m)
}

fn inspect(path: &Path) -> Result<(Reading, Stamp)> {
    let initial = path_stamp(path)?;
    let file = File::open(path)?;
    ensure!(
        stamp(&file.metadata()?)? == initial,
        "Audio file changed before reading"
    );
    let mut reader = BufReader::new(file);
    let kind = Probe::new(&mut reader).guess_file_type()?.file_type();
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    let result = match kind {
        Some(FileType::Mpeg) => popm(MpegFile::read_from(&mut reader, options)?.id3v2()),
        Some(FileType::Wav) => popm(WavFile::read_from(&mut reader, options)?.id3v2()),
        Some(FileType::Aiff) => popm(AiffFile::read_from(&mut reader, options)?.id3v2()),
        Some(FileType::Flac) => {
            vorbis(FlacFile::read_from(&mut reader, options)?.vorbis_comments())
        }
        Some(FileType::Vorbis) => vorbis(Some(
            <VorbisFile as AudioFile>::read_from(&mut reader, options)?.vorbis_comments(),
        )),
        Some(FileType::Opus) => vorbis(Some(
            <OpusFile as AudioFile>::read_from(&mut reader, options)?.vorbis_comments(),
        )),
        Some(FileType::Mp4) => mp4(Mp4File::read_from(&mut reader, options)?.ilst()),
        _ => Reading::Unsupported,
    };
    ensure!(
        stamp(&reader.get_ref().metadata()?)? == initial && path_stamp(path)? == initial,
        "Audio file changed during review"
    );
    Ok((result, initial))
}

#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub(crate) id: i64,
    pub(crate) path: String,
    pub(crate) title: String,
    pub(crate) before: u8,
    pub(crate) native_baseline: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Proposal {
    pub(crate) target: Target,
    pub(crate) rating: Rating,
    stamp: Stamp,
}

pub(crate) fn scan(target: Target) -> std::result::Result<Proposal, (Target, String)> {
    let checked = match inspect(Path::new(&target.path)) {
        Ok((Reading::Value(r), stamp)) => {
            return Ok(Proposal {
                target,
                rating: r,
                stamp,
            });
        }
        Ok((Reading::NoRating, _)) => "No supported rating tag".into(),
        Ok((Reading::Unrated, _)) => "Unrated file; cannot clear library stars here".into(),
        Ok((Reading::Ambiguous, _)) => "Conflicting or unknown rating scale".into(),
        Ok((Reading::OtherOwner, _)) => {
            "ID3 rating belongs to another player; scale not assumed".into()
        }
        Ok((Reading::Unsupported, _)) => "Audio format is not supported by rating import".into(),
        Err(e) => format!("{e:#}"),
    };
    Err((target, checked))
}

/// Re-read the exact same path and rating at confirmation, off the UI thread.
pub(crate) fn validate(proposals: Vec<Proposal>) -> Result<Validated> {
    let mut ids = HashSet::new();
    ensure!(
        !proposals.is_empty() && proposals.len() <= MAX_SELECTION,
        "Invalid review selection"
    );
    for p in &proposals {
        ensure!(ids.insert(p.target.id), "Track selected more than once");
        let (reading, current) = inspect(Path::new(&p.target.path))
            .with_context(|| format!("Rechecking {}", p.target.title))?;
        ensure!(
            p.stamp == current && reading == Reading::Value(p.rating),
            "The file rating changed for {}. Review again before applying.",
            p.target.title
        );
    }
    Ok(Validated(proposals))
}

#[derive(Debug)]
pub(crate) struct Validated(Vec<Proposal>);

pub(crate) fn has_native_rating_baseline(conn: &Connection, id: i64, path: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM native_edit_baseline WHERE track_id=?1 AND field='Rating' AND path=?2 COLLATE BINARY)",
        params![id, path], |r| r.get(0),
    )?)
}

/// A later native track edit must not erase a still-current approved file rating.
/// Once the user changes/undoes the value or relocates the path this guard is inactive.
pub(crate) fn is_reviewed_local_rating(
    conn: &Connection,
    id: i64,
    path: &str,
    stars: u8,
) -> Result<bool> {
    Ok(conn
        .prepare_cached(
            "SELECT COALESCE((SELECT path=?2 COLLATE BINARY AND imported_rating=?3
            FROM file_rating_history WHERE track_id=?1 ORDER BY id DESC LIMIT 1),0)",
        )?
        .query_row(params![id, path, stars], |r| r.get(0))?)
}

impl Validated {
    pub(crate) fn proposals(&self) -> &[Proposal] {
        &self.0
    }
}

/// Change only local Rating and provenance in the same transaction. Source files
/// and the native Rekordbox association/baseline are not changed here.
pub(crate) fn apply(conn: &Connection, changes: &Validated) -> Result<()> {
    // This short transaction runs on the UI thread. Return a busy error instead of
    // waiting on another writer with the normal connection-wide timeout.
    let previous: u32 = conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
    conn.busy_timeout(Duration::ZERO)?;
    let result = apply_transaction(conn, changes);
    // SQLite's busy_timeout API doesn't alter data and normally cannot fail.
    // Don't report failure to save if the transaction already committed.
    if let Err(e) = conn.busy_timeout(Duration::from_millis(u64::from(previous))) {
        eprintln!("Could not restore Recordbox busy timeout after rating review: {e}");
    }
    result
}

fn apply_transaction(conn: &Connection, changes: &Validated) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for p in changes.proposals() {
        ensure!(
            (1..=5).contains(&p.rating.stars) && p.rating.stars != p.target.before,
            "Invalid or unchanged rating"
        );
        if tx.execute(
            "UPDATE tracks SET rating=?1 WHERE id=?2 AND path=?3 COLLATE BINARY AND rating=?4",
            params![p.rating.stars, p.target.id, p.target.path, p.target.before],
        )? != 1
        {
            bail!(
                "The library track or rating changed for {}. Review again before applying.",
                p.target.title
            );
        }
        tx.execute(
            "INSERT INTO file_rating_history(track_id,path,previous_rating,imported_rating,source,raw_value,other_owners)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![p.target.id, p.target.path, p.target.before, p.rating.stars,
                    p.rating.format.label(), p.rating.raw, p.rating.other_owners],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lofty::{config::WriteOptions, id3::v2::PopularimeterFrame, mp4::Atom, tag::TagExt};

    fn frame(owner: &str, value: u8) -> Frame<'static> {
        Frame::Popularimeter(PopularimeterFrame::new(owner.to_string(), value, 7))
    }

    pub(crate) fn waveform(path: &Path) -> Result<()> {
        let mut data = Vec::new();
        data.extend(b"RIFF");
        data.extend(196u32.to_le_bytes());
        data.extend(b"WAVEfmt ");
        data.extend(16u32.to_le_bytes());
        data.extend(1u16.to_le_bytes()); // PCM
        data.extend(1u16.to_le_bytes()); // mono
        data.extend(8_000u32.to_le_bytes());
        data.extend(16_000u32.to_le_bytes());
        data.extend(2u16.to_le_bytes());
        data.extend(16u16.to_le_bytes());
        data.extend(b"data");
        data.extend(160u32.to_le_bytes());
        data.extend([0; 160]);
        std::fs::write(path, data)?;
        Ok(())
    }

    pub(crate) fn write_popm(path: &Path, value: u8) -> Result<()> {
        let mut tag = Id3v2Tag::new();
        tag.insert(frame("other@example.org", 255));
        tag.insert(frame(ONETAGGER_OWNER, value));
        tag.save_to_path(path, WriteOptions::default())?;
        Ok(())
    }

    #[test]
    fn maps_known_scales_and_never_guesses_or_clears() {
        for format in [Format::Popm, Format::Vorbis, Format::Mp4] {
            assert_eq!(rating(format, [].into_iter(), false), Reading::NoRating);
            assert_eq!(
                rating(format, [Some(0)].into_iter(), false),
                Reading::Unrated
            );
            assert_eq!(
                rating(format, [Some(1)].into_iter(), false),
                Reading::Ambiguous
            );
            for stars in 1..=5 {
                let raw = stars * format.step();
                assert_eq!(
                    rating(format, [Some(raw); 2].into_iter(), false),
                    Reading::Value(Rating {
                        format,
                        raw,
                        stars,
                        other_owners: false
                    })
                );
                assert_eq!(
                    rating(format, [Some(raw), Some(0)].into_iter(), false),
                    Reading::Ambiguous
                );
            }
        }
        assert!(
            [
                decimal("2.0"),
                decimal("-1"),
                decimal("1000"),
                decimal("5 stars")
            ]
            .iter()
            .all(Option::is_none)
        );
        let mut tag = Id3v2Tag::new();
        tag.insert(frame("external@example.net", 255));
        assert_eq!(popm(Some(&tag)), Reading::OtherOwner);
        for (rating, expected) in [
            (0, Reading::Unrated),
            (
                204,
                Reading::Value(Rating {
                    format: Format::Popm,
                    raw: 204,
                    stars: 4,
                    other_owners: true,
                }),
            ),
        ] {
            for reverse in [false, true] {
                let mut tag = Id3v2Tag::new();
                let mut frames = [frame(ONETAGGER_OWNER, rating), frame("foreign@player", 255)];
                if reverse {
                    frames.reverse();
                }
                for frame in frames {
                    tag.insert(frame);
                }
                assert_eq!(popm(Some(&tag)), expected);
            }
        }
    }

    #[test]
    fn typed_vorbis_and_mp4_read_only_the_intended_fields() {
        let mut tag = VorbisComments::new();
        tag.push("RATING WMP".into(), "255".into());
        assert_eq!(vorbis(Some(&tag)), Reading::NoRating);
        tag.push("rating".into(), "80".into());
        assert!(matches!(
            vorbis(Some(&tag)),
            Reading::Value(Rating { stars: 4, .. })
        ));
        tag.push("RATING".into(), "100".into());
        assert_eq!(vorbis(Some(&tag)), Reading::Ambiguous);

        let mut tag = Ilst::new();
        tag.insert(Atom::new(
            AtomIdent::Fourcc(*b"rtng"),
            AtomData::SignedInteger(80),
        ));
        assert_eq!(mp4(Some(&tag)), Reading::NoRating);
        tag.insert(Atom::new(
            AtomIdent::Fourcc(*b"rate"),
            AtomData::UTF8("80".into()),
        ));
        assert!(matches!(
            mp4(Some(&tag)),
            Reading::Value(Rating { stars: 4, .. })
        ));
    }

    fn proposal(path: &Path, id: i64, before: u8) -> Result<Proposal> {
        scan(Target {
            id,
            path: path.display().to_string(),
            title: "Test title".into(),
            before,
            native_baseline: false,
        })
        .map_err(|(_, e)| anyhow::anyhow!("{e}"))
    }

    #[test]
    fn stale_audio_rating_cannot_be_approved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let wav = dir.path().join("DJ with spaces.wav");
        waveform(&wav)?;
        write_popm(&wav, 204)?;
        let p = proposal(&wav, 1, 2)?;
        assert_eq!(
            (p.rating.stars, p.rating.raw, p.rating.other_owners),
            (4, 204, true)
        );
        write_popm(&wav, 102)?;
        assert!(
            validate(vec![p])
                .unwrap_err()
                .to_string()
                .contains("changed")
        );
        write_popm(&wav, 0)?;
        assert!(
            proposal(&wav, 1, 2)
                .unwrap_err()
                .to_string()
                .contains("cannot clear")
        );
        Ok(())
    }

    #[test]
    fn transaction_keeps_original_baseline_and_audio_and_rolls_back_conflicts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let wav = dir.path().join("first.wav");
        let other = dir.path().join("second.wav");
        for p in [&wav, &other] {
            waveform(p)?;
            write_popm(p, 204)?;
        }
        let audio = std::fs::read(&wav)?;
        let audio_other = std::fs::read(&other)?;
        let library = crate::db::Db::open(&dir.path().join("library.db"))?;
        let conn = &library.conn;
        for (id, p) in [(1, &wav), (2, &other)] {
            conn.execute(
                "INSERT INTO tracks(id,path,rating,title) VALUES(?1,?2,2,'Test title')",
                params![id, p.to_str().unwrap()],
            )?;
            conn.execute("INSERT INTO native_edit_baseline VALUES(?1,'Rating','source','8','uuid',?2,'2','2')",
                         params![id, p.to_str().unwrap()])?;
        }
        let field = |sql| -> Result<i64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
        let p1 = proposal(&wav, 1, 2)?;
        let p2 = proposal(&other, 2, 2)?;
        assert!(validate(vec![p1.clone(), p1.clone()]).is_err());
        let reviewed = validate(vec![p1.clone(), p2])?;
        conn.busy_timeout(Duration::from_secs(5))?;
        {
            let other_conn = Connection::open(dir.path().join("library.db"))?;
            other_conn.execute_batch("BEGIN IMMEDIATE")?;
            let start = std::time::Instant::now();
            assert!(
                matches!(apply(conn, &reviewed).unwrap_err().downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::DatabaseBusy)
            );
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "review was blocked by a writer"
            );
            assert_eq!(field("PRAGMA busy_timeout")?, 5000);
        }
        conn.execute("UPDATE tracks SET rating=5 WHERE id=2", [])?;
        assert!(apply(conn, &reviewed).is_err());
        assert_eq!(field("SELECT rating FROM tracks WHERE id=1")?, 2);
        assert_eq!(field("SELECT count(*) FROM file_rating_history")?, 0);
        apply(conn, &validate(vec![p1])?)?;
        assert_eq!(field("SELECT rating FROM tracks WHERE id=1")?, 4);
        assert_eq!(field("SELECT rating FROM tracks WHERE id=2")?, 5);
        assert_eq!(
            field("SELECT CAST(value AS INTEGER) FROM native_edit_baseline WHERE track_id=1")?,
            2
        );
        assert_eq!(
            field("SELECT raw_value FROM file_rating_history WHERE track_id=1")?,
            204
        );
        assert_eq!(
            field("SELECT previous_rating FROM file_rating_history WHERE track_id=1")?,
            2
        );
        assert_eq!(std::fs::read(wav)?, audio);
        assert_eq!(std::fs::read(other)?, audio_other);
        Ok(())
    }
}
