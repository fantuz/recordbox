//! Read-only, bounded evidence for the selected export. Model rows describe
//! documented catalog formats, not firmware, codecs, or physical playback.
use super::{anlz, pdb, usb, usb_target};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const SOURCE: &str = "https://alphatheta.com/en/information/important-notice-rekordbox-ver-7-3-0-automatically-sync-the-libraries-on-your-usb-storage-devices/";
const CLASSIC_MODELS: &[&str] = &[
    "CDJ-2000",
    "CDJ-2000NXS",
    "CDJ-2000NXS2",
    "CDJ-3000",
    // Original model predates the current compatibility notice. Pioneer DJ lists
    // rekordbox USB Export at https://www.pioneerdj.com/en/news/2014/xdj-1000/
    "XDJ-1000",
    "XDJ-1000MK2",
    "XDJ-700",
    "XDJ-XZ",
    "XDJ-RX3",
    "XDJ-RR",
];
const ONE_LIBRARY_MODELS: &[&str] = &[
    "CDJ-3000X",
    "CDJ-1500X",
    "OPUS-QUAD",
    "OMNIS-DUO",
    "XDJ-AZ",
    "XDJ-AN",
];

const TRACK_LIMIT: usize = 50_000;
const CLASSIC_CATALOG_BYTES: u64 = 128 * 1024 * 1024;
const ANLZ_FILE_BYTES: u64 = 4 * 1024 * 1024;
const ANLZ_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const TIME_BUDGET: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Absent,
    PresentUnchecked,
    Inspected,
    InspectionFailed,
}

impl Status {
    fn text(self) -> &'static str {
        match self {
            Self::Absent => "Required catalog not found",
            Self::PresentUnchecked => "Catalog detected; contents not checked",
            Self::Inspected => "Catalog readable by the checker",
            Self::InspectionFailed => "Catalog detected; inspection failed",
        }
    }
}

#[derive(Debug, Serialize)]
struct DeckRow {
    status: Status,
    models: &'static [&'static str],
}

#[derive(Debug, Serialize)]
pub(crate) struct DeckCompatibility {
    classic: DeckRow,
    one_library: DeckRow,
    source: &'static str,
    hardware_playback_verified: bool,
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub(crate) struct CueEvidence {
    pub(crate) present: usize,
    pub(crate) none: usize,
    pub(crate) unknown: usize,
    pub(crate) missing_analysis: usize,
    pub(crate) not_checked: usize,
}

impl CueEvidence {
    fn line(&self, label: &str) -> String {
        let missing = if self.missing_analysis > 0 {
            format!(", {} missing analysis", self.missing_analysis)
        } else {
            String::new()
        };
        format!(
            "{label}: {} tracks with cues, {} with empty cue lists, {} unknown{missing}, {} not checked",
            self.present, self.none, self.unknown, self.not_checked
        )
    }
}

#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub(crate) struct AudioEvidence {
    pub(crate) readable_nonempty: usize,
    pub(crate) missing: usize,
    pub(crate) invalid: usize,
    pub(crate) not_checked: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct ClassicAudio {
    pub(crate) tracks: usize,
    pub(crate) reported_issues: usize,
    /// Hidden findings can include audio errors. No positive count in that case.
    pub(crate) readable_nonempty: Option<usize>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct FileEvidence {
    pub(crate) classic_audio: Option<ClassicAudio>,
    pub(crate) cue_sidecars: Option<CueEvidence>,
    pub(crate) one_library_audio: Option<AudioEvidence>,
    pub(crate) one_library_cues: Option<CueEvidence>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Readiness {
    deck_compatibility: DeckCompatibility,
    file_evidence: FileEvidence,
    #[serde(skip)]
    classic_cue_note: Option<&'static str>,
    #[serde(skip)]
    one_library_note: Option<&'static str>,
}

impl Readiness {
    pub(crate) fn check(
        root: &Path,
        classic_present: bool,
        one_present: bool,
        classic_audio: Option<ClassicAudio>,
        use_one_reader: bool,
    ) -> Self {
        let classic_status = match (classic_present, classic_audio.is_some()) {
            (false, _) => Status::Absent,
            (true, false) => Status::InspectionFailed,
            (true, true) => Status::Inspected,
        };
        let (cue_sidecars, classic_cue_note) = match &classic_audio {
            Some(audio) => match classic_cues(root, audio.tracks) {
                Ok(cues) => (Some(cues), None),
                Err(_) => (
                    None,
                    Some(
                        "Classic cue sidecars could not be checked. Use a closed export and retry.",
                    ),
                ),
            },
            None => (None, None),
        };
        let mut one_library_status = if one_present {
            Status::PresentUnchecked
        } else {
            Status::Absent
        };
        let mut one_note = one_present.then_some("OneLibrary contents need the optional pinned reader. The classic result does not apply to OneLibrary.");
        let (mut one_library_audio, mut one_library_cues) = (None, None);
        if one_present && use_one_reader {
            match crate::onelibrary::usb_payload_if_configured(root) {
                Ok(Some(payload)) => {
                    let (audio, cues) = modern_evidence(root, &payload);
                    one_library_audio = Some(audio);
                    one_library_cues = Some(cues);
                    one_library_status = Status::Inspected;
                    one_note = (payload.orphan_cues > 0)
                        .then_some("Some OneLibrary cue rows refer to tracks outside its catalog.");
                }
                Ok(None) => {}
                Err(_) => {
                    one_library_status = Status::InspectionFailed;
                    one_note = Some(
                        "The optional reader could not inspect OneLibrary. Use a closed export and check the reader setup.",
                    );
                }
            }
        }
        Self {
            deck_compatibility: DeckCompatibility {
                classic: DeckRow {
                    status: classic_status,
                    models: CLASSIC_MODELS,
                },
                one_library: DeckRow {
                    status: one_library_status,
                    models: ONE_LIBRARY_MODELS,
                },
                source: SOURCE,
                hardware_playback_verified: false,
            },
            file_evidence: FileEvidence {
                classic_audio,
                cue_sidecars,
                one_library_audio,
                one_library_cues,
            },
            classic_cue_note,
            one_library_note: one_note,
        }
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (format, row) in [
            ("Classic Device Library", &self.deck_compatibility.classic),
            ("OneLibrary", &self.deck_compatibility.one_library),
        ] {
            lines.push(format!(
                "{format} decks ({}): {}",
                row.models.join(", "),
                row.status.text()
            ));
        }
        if let Some(audio) = &self.file_evidence.classic_audio {
            lines.push(match audio.readable_nonempty {
                Some(n) => format!(
                    "Classic audio: {n}/{} referenced files readable and nonempty",
                    audio.tracks
                ),
                None => format!(
                    "Classic audio: {} issues listed; some findings may be hidden",
                    audio.reported_issues
                ),
            });
        }
        if let Some(cues) = &self.file_evidence.cue_sidecars {
            lines.push(cues.line("Classic cue sidecars"));
        }
        if let Some(audio) = &self.file_evidence.one_library_audio {
            lines.push(format!("OneLibrary audio: {} readable and nonempty, {} missing, {} invalid, {} not checked",
                audio.readable_nonempty, audio.missing, audio.invalid, audio.not_checked));
        }
        if let Some(cues) = &self.file_evidence.one_library_cues {
            lines.push(cues.line("OneLibrary catalog cues"));
        }
        lines.extend(
            [self.classic_cue_note, self.one_library_note]
                .into_iter()
                .flatten()
                .map(str::to_owned),
        );
        lines
    }
}

// Resolve exactly as the current file system does. Never guess a different name
// from a listing or follow a symlink/junction to satisfy a catalog reference.
fn confined_file(root: &Path, path: &Path) -> Result<File> {
    usb_target::confined(root, path)?;
    let metadata = fs::symlink_metadata(path)?;
    ensure!(metadata.is_file(), "not a regular export file");
    let file = File::open(path)?;
    ensure!(file.metadata()?.is_file(), "not a regular export file");
    Ok(file)
}

fn bounded_read(root: &Path, path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = confined_file(root, path)?;
    let size = file.metadata()?.len();
    ensure!(
        size > 0 && size <= limit,
        "export file exceeds read limit or is empty"
    );
    let mut result = Vec::new();
    file.take(limit + 1).read_to_end(&mut result)?;
    ensure!(
        size == result.len() as u64,
        "export file changed while reading"
    );
    Ok(result)
}

fn catalog_path(root: &Path, reference: &str) -> Result<PathBuf> {
    // Native device catalogs use slash-rooted paths; rbox also exposes
    // backslash separators. A doubled separator or colon still fails.
    let reference = reference.replace('\\', "/");
    ensure!(
        pdb::device_relative_path(&reference),
        "invalid export reference"
    );
    Ok(root.join(
        reference
            .strip_prefix('/')
            .context("missing catalog root")?,
    ))
}

fn missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|err| err.kind() == io::ErrorKind::NotFound)
}

fn modern_evidence(
    root: &Path,
    payload: &crate::onelibrary::UsbPayload,
) -> (AudioEvidence, CueEvidence) {
    let mut audio = AudioEvidence::default();
    let mut cues = CueEvidence::default();
    let deadline = Instant::now() + TIME_BUDGET;
    for track in &payload.tracks {
        if track.cues > 0 {
            cues.present += 1;
        } else if track.unknown_cues > 0 {
            cues.unknown += 1;
        } else {
            cues.none += 1;
        }
        if Instant::now() >= deadline {
            audio.not_checked += 1;
            continue;
        }
        match catalog_path(root, &track.path).and_then(|path| confined_file(root, &path)) {
            Ok(mut file) => match file.read(&mut [0u8; 1]) {
                Ok(1) => audio.readable_nonempty += 1,
                _ => audio.invalid += 1,
            },
            Err(error) if missing(&error) => audio.missing += 1,
            Err(_) => audio.invalid += 1,
        }
    }
    (audio, cues)
}

fn classic_cues(root: &Path, expected_tracks: usize) -> Result<CueEvidence> {
    let catalog = usb_target::Catalogs::inspect(root)?
        .main
        .context("No classic catalog")?;
    let library = usb::parse_pdb(bounded_read(root, &catalog, CLASSIC_CATALOG_BYTES)?)?;
    ensure!(
        library.tracks.len() == expected_tracks,
        "Catalog changed while checking the export"
    );
    let mut evidence = CueEvidence::default();
    let deadline = Instant::now() + TIME_BUDGET;
    let mut budget = ANLZ_TOTAL_BYTES;
    for (index, track) in library.tracks.values().enumerate() {
        if index >= TRACK_LIMIT || budget == 0 || Instant::now() >= deadline {
            evidence.not_checked = expected_tracks - index;
            break;
        }
        match classic_track_cues(root, track, &mut budget) {
            Some(Analysis::Present) => evidence.present += 1,
            Some(Analysis::NoCues) => evidence.none += 1,
            Some(Analysis::Missing) => evidence.missing_analysis += 1,
            None => evidence.unknown += 1,
        }
    }
    Ok(evidence)
}

enum Analysis {
    Present,
    NoCues,
    Missing,
}

fn classic_track_cues(root: &Path, track: &usb::DevTrack, budget: &mut u64) -> Option<Analysis> {
    let mut referenced = track.analyze_path.replace('\\', "/");
    if referenced.is_empty() {
        return Some(Analysis::Missing);
    }
    let base = usb::anlz_base(&referenced)?;
    let mut checked = false;
    let mut unreadable = false;
    let mut dat_missing = false;
    for (ext, tag) in [(false, "PCOB"), (true, "PCO2")] {
        if ext {
            referenced = format!("{base}.EXT");
        }
        let path = catalog_path(root, &referenced).ok()?;
        let bytes = match bounded_read(root, &path, (*budget).min(ANLZ_FILE_BYTES)) {
            Ok(bytes) => bytes,
            Err(e) if missing(&e) => {
                dat_missing |= !ext;
                continue;
            }
            Err(_) => {
                unreadable = true;
                continue;
            }
        };
        *budget -= bytes.len() as u64;
        if anlz::validate(&bytes).is_err() {
            unreadable = true;
            continue;
        }
        let sections = anlz::section_list(&bytes);
        let mut paths = sections.iter().filter(|(t, _)| t == "PPTH");
        if paths
            .next()
            .and_then(|(_, section)| anlz::parse_ppth(section))
            .is_none_or(|p| usb::path_key(&p) != usb::path_key(&track.file_path))
            || paths.next().is_some()
        {
            unreadable = true;
            continue;
        }
        let mut count = 0;
        for (_, section) in sections.iter().filter(|(t, _)| t == tag) {
            match count_cue_entries(section, ext) {
                Some(n) => {
                    count += n;
                    checked = true;
                }
                None => unreadable = true,
            }
        }
        if count > 0 {
            return Some(Analysis::Present);
        }
    }
    if dat_missing {
        Some(Analysis::Missing)
    } else if checked && !unreadable {
        Some(Analysis::NoCues)
    } else {
        None
    }
}

/// Count framing-valid supported cue entries, not arbitrary PMAI sections.
fn count_cue_entries(section: &[u8], extended: bool) -> Option<usize> {
    let be32 = |bytes: &[u8], offset: usize| -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
    };
    let declared = if extended { 16 } else { 18 };
    let count = u16::from_be_bytes(section.get(declared..declared + 2)?.try_into().ok()?) as usize;
    let header_min = if extended { 20 } else { 24 };
    let header = be32(section, 4)?;
    if header < header_min {
        return None;
    }
    let mut entries = section.get(header..)?;
    let mut observed = 0;
    while !entries.is_empty() {
        let total = be32(entries, 8)?;
        let header = be32(entries, 4)?;
        let minimum = if extended { 44 } else { 40 };
        if total < minimum || header < 12 || header > total {
            return None;
        }
        let entry = entries.get(..total)?;
        let (expected, kind, time) = if extended {
            (b"PCP2", 16, 20)
        } else {
            (b"PCPT", 28, 32)
        };
        let start = be32(entry, time)?;
        if &entry[..4] != expected || !matches!(entry[kind], 1 | 2) || start == u32::MAX as usize {
            return None;
        }
        let end = be32(entry, time + 4)?;
        if entry[kind] == 2 && (end == u32::MAX as usize || end <= start) {
            return None;
        }
        if extended {
            let comment_len = be32(entry, 40)?;
            if comment_len % 2 != 0 || comment_len > entry.len() - 44 {
                return None;
            }
        }
        observed += 1;
        entries = entries.get(total..)?;
    }
    (observed == count).then_some(observed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cue, CueKind, Waveform};

    fn classic_catalog(root: &Path) -> Result<()> {
        let mut tracks = std::collections::BTreeMap::new();
        let cue = Cue {
            id: 0,
            track_id: 1,
            kind: CueKind::Hot,
            slot: 0,
            start: 1.0,
            end: None,
            color: 0,
            comment: String::new(),
            active_loop: false,
        };
        for id in 1..=5 {
            let file_path = format!("/Contents/Café {id}.mp3");
            let analyze_path = format!("/PIONEER/USBANLZ/A/B/ANLZ{id:04}.DAT");
            let track = usb::DevTrack {
                id,
                title: format!("Track {id}"),
                file_path: file_path.clone(),
                analyze_path: analyze_path.clone(),
                file_type: 1,
                ..Default::default()
            };
            tracks.insert(id, track);
            if id == 3 {
                continue; // File referenced but absent.
            }
            let stored = if id == 4 {
                "/Contents/unrelated.mp3"
            } else {
                &file_path
            };
            let cues = if id == 1 {
                std::slice::from_ref(&cue)
            } else {
                &[]
            };
            let files = anlz::build(stored, &[], &Waveform::default(), cues, 0, 44100);
            let dat = root.join(&analyze_path[1..]);
            fs::create_dir_all(dat.parent().unwrap())?;
            fs::write(
                &dat,
                if id == 5 {
                    b"PMAI".as_slice()
                } else {
                    &files.dat
                },
            )?;
            if id != 5 {
                fs::write(dat.with_extension("EXT"), &files.ext)?;
            }
        }
        let catalog = root.join("PIONEER/rekordbox/export.pdb");
        fs::create_dir_all(catalog.parent().unwrap())?;
        fs::write(
            catalog,
            usb::try_build_export_pdb(&usb::DeviceLibrary {
                tracks,
                ..Default::default()
            })?,
        )?;
        Ok(())
    }

    #[test]
    fn usb_readiness_distinguishes_named_model_catalogs() -> Result<()> {
        let root = tempfile::tempdir()?;
        let report = Readiness::check(root.path(), false, true, None, false);
        assert_eq!(report.deck_compatibility.classic.status, Status::Absent);
        assert_eq!(
            report.deck_compatibility.one_library.status,
            Status::PresentUnchecked
        );
        for model in CLASSIC_MODELS {
            assert!(!ONE_LIBRARY_MODELS.contains(model));
        }
        assert!(CLASSIC_MODELS.contains(&"CDJ-3000") && !CLASSIC_MODELS.contains(&"CDJ-3000X"));
        for player in [
            "XDJ-700",
            "XDJ-1000",
            "XDJ-1000MK2",
            "XDJ-XZ",
            "XDJ-RX3",
            "XDJ-RR",
        ] {
            assert!(report.deck_compatibility.classic.models.contains(&player));
        }
        assert!(
            report
                .deck_compatibility
                .one_library
                .models
                .contains(&"XDJ-AZ")
        );
        assert!(
            ONE_LIBRARY_MODELS.contains(&"CDJ-3000X") && ONE_LIBRARY_MODELS.contains(&"CDJ-1500X")
        );
        assert!(!report.deck_compatibility.hardware_playback_verified);
        assert!(
            report
                .lines()
                .join("\n")
                .contains("The classic result does not apply")
        );
        let report = Readiness::check(root.path(), true, false, None, false);
        assert_eq!(
            report.deck_compatibility.classic.status,
            Status::InspectionFailed
        );
        assert_eq!(report.deck_compatibility.one_library.status, Status::Absent);
        Ok(())
    }

    #[test]
    fn usb_readiness_reports_linked_empty_missing_and_corrupt_classic_cues() -> Result<()> {
        let root = tempfile::tempdir()?;
        classic_catalog(root.path())?;
        let catalog = root.path().join("PIONEER/rekordbox/export.pdb");
        let before = fs::read(&catalog)?;
        let report = Readiness::check(
            root.path(),
            true,
            false,
            Some(ClassicAudio {
                tracks: 5,
                reported_issues: 1,
                readable_nonempty: Some(4),
            }),
            false,
        );
        assert_eq!(report.deck_compatibility.classic.status, Status::Inspected);
        assert_eq!(
            report.file_evidence.cue_sidecars,
            Some(CueEvidence {
                present: 1,
                none: 1,
                missing_analysis: 1,
                unknown: 2,
                not_checked: 0,
            })
        );
        assert_eq!(fs::read(catalog)?, before);
        Ok(())
    }

    #[test]
    fn usb_readiness_keeps_modern_audio_and_cues_independent() -> Result<()> {
        let root = tempfile::tempdir()?;
        let contents = root.path().join("Contents");
        fs::create_dir(&contents)?;
        fs::write(contents.join("Café.mp3"), b"not decoded")?;
        fs::write(contents.join("empty.mp3"), b"")?;
        let payload = serde_json::from_value(serde_json::json!({
            "tracks": [
                {"path": "/Contents/Café.mp3", "cues": 0, "unknown_cues": 0},
                {"path": "/Contents/missing.mp3", "cues": 1, "unknown_cues": 0},
                {"path": "/Contents/empty.mp3", "cues": 0, "unknown_cues": 2},
                {"path": "/Contents/../outside.mp3", "cues": 1, "unknown_cues": 0}
            ],
            "orphan_cues": 0
        }))?;
        let (audio, cues) = modern_evidence(root.path(), &payload);
        assert_eq!(
            audio,
            AudioEvidence {
                readable_nonempty: 1,
                missing: 1,
                invalid: 2,
                not_checked: 0
            }
        );
        assert_eq!(
            cues,
            CueEvidence {
                present: 2,
                none: 1,
                unknown: 1,
                ..Default::default()
            }
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn usb_readiness_will_not_follow_linked_audio() -> Result<()> {
        let root = tempfile::tempdir()?;
        let unrelated = tempfile::NamedTempFile::new()?;
        std::os::unix::fs::symlink(unrelated.path(), root.path().join("linked.flac"))?;
        let path = catalog_path(root.path(), "/linked.flac")?;
        assert!(confined_file(root.path(), &path).is_err());
        Ok(())
    }

    #[test]
    fn usb_readiness_malformed_nested_cue_is_not_empty() {
        let mut section = vec![0u8; 32];
        section[..4].copy_from_slice(b"PCO2");
        section[4..8].copy_from_slice(&20u32.to_be_bytes());
        section[8..12].copy_from_slice(&32u32.to_be_bytes());
        section[16..18].copy_from_slice(&1u16.to_be_bytes());
        assert_eq!(count_cue_entries(&section, true), None);
        assert_eq!(count_cue_entries(&section[..20], true), None);
    }
}
