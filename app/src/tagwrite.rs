//! Write library edits back to the audio files' tags (#84). Opt-in: Track > Write Tag Edits
//! to Files. Track > Write Tags to Files writes every supported field of the selection.
//!
//! One worker thread writes the files in order, so two quick edits of the same track never
//! write the file at the same time. After a write, the track's media stamp (size and
//! modification time) is refreshed; otherwise the next library load would take the tag
//! change for replaced audio and measure the waveform again.
use crate::app::{App, Col};
use crate::model::Track;
use crossbeam_channel::{unbounded, Receiver, Sender};
use lofty::config::WriteOptions;
use lofty::file::TaggedFileExt;
use lofty::prelude::{Accessor, ItemKey, TagExt};
use lofty::tag::Tag;
use std::path::Path;

/// Columns whose value is written to the file.
pub const FIELDS: [Col; 18] = [
    Col::Title,
    Col::Artist,
    Col::Album,
    Col::AlbumArtist,
    Col::Genre,
    Col::Comments,
    Col::Composer,
    Col::Label,
    Col::Remixer,
    Col::OriginalArtist,
    Col::Lyricist,
    Col::Grouping,
    Col::MixName,
    Col::Year,
    Col::TrackNumber,
    Col::DiscNumber,
    Col::Bpm,
    Col::Key,
];

pub fn writable(c: Col) -> bool {
    FIELDS.contains(&c)
}

fn bpm_text(bpm: f64) -> String {
    if bpm <= 0.0 || !bpm.is_finite() {
        return String::new();
    }
    let s = format!("{bpm:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The text written for a field (empty: the frame is removed).
pub fn value(t: &Track, c: Col, alnum: bool) -> String {
    let num = |n: i32| if n > 0 { n.to_string() } else { String::new() };
    match c {
        Col::Title => t.title.clone(),
        Col::Artist => t.artist.clone(),
        Col::Album => t.album.clone(),
        Col::AlbumArtist => t.album_artist.clone(),
        Col::Genre => t.genre.clone(),
        Col::Comments => t.comment.clone(),
        Col::Composer => t.composer.clone(),
        Col::Label => t.label.clone(),
        Col::Remixer => t.remixer.clone(),
        Col::OriginalArtist => t.original_artist.clone(),
        Col::Lyricist => t.lyricist.clone(),
        Col::Grouping => t.grouping.clone(),
        Col::MixName => t.mix_name.clone(),
        Col::Year => num(t.year),
        Col::TrackNumber => num(t.track_no),
        Col::DiscNumber => num(t.disc_no),
        Col::Bpm => bpm_text(t.bpm),
        Col::Key => crate::model::key_name(t.key, alnum),
        _ => String::new(),
    }
}

/// Supported fields whose written value differs between two versions of a track.
pub fn changed(a: &Track, b: &Track, alnum: bool) -> Vec<Col> {
    FIELDS
        .into_iter()
        .filter(|c| value(a, *c, alnum) != value(b, *c, alnum))
        .collect()
}

fn set(tag: &mut Tag, c: Col, v: &str) {
    let v = v.trim();
    let n = || v.parse::<u32>().ok().filter(|n| *n > 0);
    let text = |tag: &mut Tag, key: ItemKey| {
        if v.is_empty() {
            tag.remove_key(&key);
        } else {
            tag.insert_text(key, v.to_string());
        }
    };
    match c {
        Col::Title if v.is_empty() => tag.remove_title(),
        Col::Title => tag.set_title(v.to_string()),
        Col::Artist if v.is_empty() => tag.remove_artist(),
        Col::Artist => tag.set_artist(v.to_string()),
        Col::Album if v.is_empty() => tag.remove_album(),
        Col::Album => tag.set_album(v.to_string()),
        Col::Genre if v.is_empty() => tag.remove_genre(),
        Col::Genre => tag.set_genre(v.to_string()),
        Col::Comments if v.is_empty() => tag.remove_comment(),
        Col::Comments => tag.set_comment(v.to_string()),
        Col::Year => match n() {
            Some(y) => tag.set_year(y),
            None => tag.remove_year(),
        },
        Col::TrackNumber => match n() {
            Some(x) => tag.set_track(x),
            None => tag.remove_track(),
        },
        Col::DiscNumber => match n() {
            Some(x) => tag.set_disk(x),
            None => tag.remove_disk(),
        },
        Col::AlbumArtist => text(tag, ItemKey::AlbumArtist),
        Col::Composer => text(tag, ItemKey::Composer),
        Col::Label => text(tag, ItemKey::Label),
        Col::Remixer => text(tag, ItemKey::Remixer),
        Col::OriginalArtist => text(tag, ItemKey::OriginalArtist),
        Col::Lyricist => text(tag, ItemKey::Lyricist),
        Col::Grouping => text(tag, ItemKey::ContentGroup),
        Col::MixName => text(tag, ItemKey::TrackSubtitle),
        Col::Bpm => {
            // ID3v2 holds the tempo only as a whole number (TBPM); MP4 and Vorbis comments
            // also take a decimal BPM.
            tag.remove_key(&ItemKey::Bpm);
            tag.remove_key(&ItemKey::IntegerBpm);
            if let Ok(b) = v.parse::<f64>() {
                if !tag.insert_text(ItemKey::Bpm, v.to_string()) {
                    tag.insert_text(ItemKey::IntegerBpm, format!("{}", b.round() as i64));
                }
            }
        }
        Col::Key => text(tag, ItemKey::InitialKey),
        _ => {}
    }
}

/// Write fields into the file's main tag (the one the importer reads), creating it when the
/// file has none. Returns the file's new media stamp.
pub fn write(path: &Path, fields: &[(Col, String)]) -> Result<(i64, i64), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if crate::rbimport::discovery::cloud::is_online_only_metadata(&meta) {
        return Err(format!(
            "{} is only stored online; download it first.",
            path.display()
        ));
    }
    if meta.permissions().readonly() {
        return Err(format!("{} is read-only.", path.display()));
    }
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("{}: {e}", path.display()))?;
    // Same choice as the importer: the primary tag, else the first one present.
    let kind = tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .map(|t| t.tag_type())
        .unwrap_or_else(|| tagged.primary_tag_type());
    if tagged.tag(kind).is_none() {
        tagged.insert_tag(Tag::new(kind));
    }
    let tag = tagged
        .tag_mut(kind)
        .ok_or_else(|| format!("{}: this file type can't hold tags.", path.display()))?;
    for (c, v) in fields {
        set(tag, *c, v);
    }
    tag.save_to_path(path, WriteOptions::default())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let after = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(crate::app::media_stamp(&after))
}

struct Job {
    id: i64,
    path: String,
    fields: Vec<(Col, String)>,
}

type Done = (i64, Result<(i64, i64), String>);

#[derive(Default)]
pub struct TagWriter {
    jobs: Option<Sender<Job>>,
    done: Option<Receiver<Done>>,
    pending: usize,
    failed: usize,
    first_error: Option<String>,
}

impl TagWriter {
    pub fn busy(&self) -> bool {
        self.pending > 0
    }
    fn send(&mut self, ctx: &eframe::egui::Context, job: Job) -> Result<(), String> {
        if self.jobs.is_none() {
            let (jtx, jrx) = unbounded::<Job>();
            let (dtx, drx) = unbounded::<Done>();
            let ctx = ctx.clone();
            std::thread::Builder::new()
                .name("rb-tag-write".into())
                .spawn(move || {
                    for job in jrx {
                        let r = write(Path::new(&job.path), &job.fields);
                        if dtx.send((job.id, r)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .map_err(|e| e.to_string())?;
            self.jobs = Some(jtx);
            self.done = Some(drx);
        }
        self.jobs
            .as_ref()
            .unwrap()
            .send(job)
            .map_err(|e| e.to_string())?;
        self.pending += 1;
        Ok(())
    }
}

/// Queue writing `cols` of these tracks (their current library values).
pub fn queue(app: &mut App, ids: &[i64], cols: &[Col]) {
    let cols: Vec<Col> = cols.iter().copied().filter(|c| writable(*c)).collect();
    if cols.is_empty() {
        return;
    }
    let alnum = app.prefs.key_alnum;
    let mut skipped = 0;
    let jobs: Vec<Job> = ids
        .iter()
        .filter_map(|id| app.track(*id))
        .filter(|t| {
            let ok = !t.missing && !t.path.is_empty();
            skipped += usize::from(!ok);
            ok
        })
        .map(|t| Job {
            id: t.id,
            path: t.path.clone(),
            fields: cols.iter().map(|c| (*c, value(t, *c, alnum))).collect(),
        })
        .collect();
    for job in jobs {
        let ctx = app.ctx.clone();
        if let Err(e) = app.ext.tag_writer.send(&ctx, job) {
            app.toast_err(format!("Could not start writing tags: {e}"));
            return;
        }
    }
    if skipped > 0 {
        app.toast(format!("{skipped} missing track(s) were not written."));
    }
}

/// The library value of a field changed through recordbox: write it when the option is on.
pub fn after_edit(app: &mut App, ids: &[i64], cols: &[Col]) {
    if app.prefs.write_tags_to_files {
        queue(app, ids, cols);
    }
}

/// Called once per frame.
pub fn poll(app: &mut App) {
    let Some(rx) = app.ext.tag_writer.done.clone() else {
        return;
    };
    while let Ok((id, r)) = rx.try_recv() {
        app.ext.tag_writer.pending = app.ext.tag_writer.pending.saturating_sub(1);
        match r {
            Ok(stamp) => {
                crate::db::logged(app.db.refresh_media_stamp(id, stamp), "refresh_media_stamp");
            }
            Err(e) => {
                app.ext.tag_writer.failed += 1;
                app.ext.tag_writer.first_error.get_or_insert(e);
            }
        }
    }
    let w = &mut app.ext.tag_writer;
    if w.pending == 0 && w.failed > 0 {
        let n = w.failed;
        let first = w.first_error.take().unwrap_or_default();
        w.failed = 0;
        app.toast_err(format!("Could not write tags to {n} file(s). {first}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_changes() {
        let a = Track {
            title: "A".into(),
            bpm: 126.0,
            key: crate::model::parse_key("8A"),
            year: 2020,
            ..Default::default()
        };
        assert_eq!(value(&a, Col::Bpm, true), "126");
        assert_eq!(
            value(
                &Track {
                    bpm: 125.504,
                    ..Default::default()
                },
                Col::Bpm,
                true
            ),
            "125.5"
        );
        assert_eq!(value(&a, Col::Key, true), "8A");
        assert_eq!(value(&a, Col::Key, false), "Am");
        assert_eq!(value(&Track::default(), Col::Year, true), "");
        let b = Track {
            genre: "Techno".into(),
            ..a.clone()
        };
        assert_eq!(changed(&a, &b, true), vec![Col::Genre]);
        assert!(!writable(Col::Rating));
    }

    /// A minimal 16-bit mono WAV that lofty can tag.
    fn wav(path: &Path) {
        let data = vec![0u8; 400];
        let mut f = Vec::new();
        f.extend(b"RIFF");
        f.extend(((36 + data.len()) as u32).to_le_bytes());
        f.extend(b"WAVEfmt ");
        f.extend(16u32.to_le_bytes());
        f.extend(1u16.to_le_bytes());
        f.extend(1u16.to_le_bytes());
        f.extend(44100u32.to_le_bytes());
        f.extend((44100u32 * 2).to_le_bytes());
        f.extend(2u16.to_le_bytes());
        f.extend(16u16.to_le_bytes());
        f.extend(b"data");
        f.extend((data.len() as u32).to_le_bytes());
        f.extend(data);
        std::fs::write(path, f).unwrap();
    }

    #[test]
    fn writes_fields_the_importer_reads_back() {
        let dir = std::env::temp_dir().join(format!("rb-tagwrite-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        wav(&p);
        let fields = vec![
            (Col::Title, "Night Drive".to_string()),
            (Col::Artist, "Ané".to_string()),
            (Col::Genre, "Techno".to_string()),
            (Col::Label, "Label X".to_string()),
            (Col::Year, "2019".to_string()),
            (Col::Bpm, "126".to_string()),
            (Col::Key, "8A".to_string()),
        ];
        let stamp = write(&p, &fields).unwrap();
        assert_eq!(
            stamp,
            crate::app::media_stamp(&std::fs::metadata(&p).unwrap())
        );
        let t = crate::importer::read_track(&p);
        assert_eq!(
            (
                t.title.as_str(),
                t.artist.as_str(),
                t.genre.as_str(),
                t.label.as_str()
            ),
            ("Night Drive", "Ané", "Techno", "Label X")
        );
        assert_eq!(
            (t.year, t.bpm, t.key),
            (2019, 126.0, crate::model::parse_key("8A"))
        );
        // Clearing a field removes it.
        write(&p, &[(Col::Label, String::new())]).unwrap();
        let t = crate::importer::read_track(&p);
        assert_eq!(t.label, "");
        assert_eq!(t.genre, "Techno");
        // The audio is still decodable.
        assert!(t.duration > 0.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
