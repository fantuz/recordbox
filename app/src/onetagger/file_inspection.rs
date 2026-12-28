//! Read-only file inspection by the user-selected OneTagger CLI.
use super::{bounded_output, cli_command, MAX_REPLY_BYTES, MAX_TEXT_BYTES};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Deserializer, Serialize};
use std::io::{Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

// A closed dialog can still be reaping its last child when another opens.
static SHAZAM_INSPECTION: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InspectionOptions {
    pub recognize: bool,
    pub check_audio: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FileIdentity {
    pub artist: Option<String>,
    pub title: Option<String>,
    pub isrc: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct RecognitionMatch {
    #[serde(flatten)]
    pub identity: FileIdentity,
    #[serde(default, deserialize_with = "shazam_primary_genre")]
    pub primary_genre: Option<String>,
    #[serde(default, deserialize_with = "shazam_track_url")]
    pub track_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EmbeddedTags {
    #[serde(flatten)]
    pub identity: FileIdentity,
    pub version: Option<String>,
    #[serde(default)]
    pub version_conflict: bool,
    pub bpm: Option<String>,
    pub key: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Embedded {
    Read(EmbeddedTags),
    Unreadable,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum Recognition {
    NotRequested,
    Matched(RecognitionMatch),
    NoMatch,
    Unavailable,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum AudioCheck {
    NotChecked,
    Decoded {
        frames: u64,
        sample_rate: u32,
        channels: u32,
        checksum_verified: bool,
    },
    Failed {
        detail: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
pub(crate) struct InspectionReport {
    schema: u32,
    pub embedded: Embedded,
    pub recognition: Recognition,
    pub audio: AudioCheck,
}

impl FileIdentity {
    fn validate(&self) -> Result<()> {
        for field in [&self.artist, &self.title, &self.isrc] {
            validate_text(field)?;
        }
        Ok(())
    }
}

fn shazam_primary_genre<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    // A malformed optional field must not hide the artist and title.
    let serde_json::Value::String(genre) = serde_json::Value::deserialize(input)? else {
        return Ok(None);
    };
    let valid = genre.len() <= 128
        && !genre.trim().is_empty()
        && !genre.chars().any(|ch| {
            ch.is_control() || matches!(ch,
                '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        });
    Ok(valid.then_some(genre))
}

fn shazam_track_url<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let serde_json::Value::String(url) = serde_json::Value::deserialize(input)? else {
        return Ok(None);
    };
    let valid = url
        .strip_prefix("https://www.shazam.com/song/")
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(id, slug)| {
            !id.starts_with('0')
                && id.bytes().all(|b| b.is_ascii_digit())
                && id.parse::<u64>().is_ok()
                && slug.len() <= 200
                && slug
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                && slug.bytes().any(|b| b.is_ascii_alphanumeric())
        });
    Ok(valid.then_some(url))
}

fn validate_text(value: &Option<String>) -> Result<()> {
    ensure!(
        value
            .as_deref()
            .is_none_or(|s| s.len() <= MAX_TEXT_BYTES && !s.chars().any(char::is_control)),
        "OneTagger returned invalid file inspection text"
    );
    Ok(())
}

fn decode(bytes: &[u8], options: InspectionOptions) -> Result<InspectionReport> {
    ensure!(
        bytes.len() <= MAX_REPLY_BYTES,
        "OneTagger file inspection reply exceeds 64 KiB"
    );
    let report: InspectionReport =
        serde_json::from_slice(bytes).context("Invalid OneTagger file inspection reply")?;
    ensure!(
        report.schema == 1,
        "Unsupported OneTagger file inspection schema"
    );
    ensure!(
        options.recognize != matches!(report.recognition, Recognition::NotRequested)
            && options.check_audio != matches!(report.audio, AudioCheck::NotChecked),
        "OneTagger file inspection reply does not match the requested checks"
    );
    if let Embedded::Read(tags) = &report.embedded {
        tags.identity.validate()?;
        for field in [&tags.version, &tags.bpm, &tags.key] {
            validate_text(field)?;
        }
    }
    if let Recognition::Matched(hit) = &report.recognition {
        let identity = &hit.identity;
        identity.validate()?;
        ensure!(
            identity
                .artist
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                && identity
                    .title
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
            "OneTagger returned an incomplete Shazam match"
        );
    }
    match &report.audio {
        AudioCheck::Decoded {
            frames,
            sample_rate,
            channels,
            ..
        } => {
            ensure!(
                *frames > 0 && *sample_rate > 0 && *channels > 0,
                "OneTagger returned invalid decoded audio measurements"
            );
        }
        AudioCheck::Failed { detail } => ensure!(
            detail
                .as_deref()
                .is_none_or(|s| s.chars().count() <= 256 && !s.chars().any(char::is_control)),
            "OneTagger returned an invalid audio check failure detail"
        ),
        AudioCheck::NotChecked => {}
    }
    Ok(report)
}

#[derive(Serialize)]
struct FileRequest<'a> {
    path: &'a Path,
}

pub(crate) fn inspect_file(
    cli: &Path,
    path: &Path,
    options: InspectionOptions,
    cancel: &AtomicBool,
) -> Result<InspectionReport> {
    let timeout = if options.check_audio {
        Duration::from_secs(300)
    } else {
        Duration::from_secs(75)
    };
    inspect_with_timeout(cli, path, options, cancel, timeout)
}

fn inspect_with_timeout(
    cli: &Path,
    path: &Path,
    options: InspectionOptions,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<InspectionReport> {
    ensure!(!cancel.load(Ordering::Acquire), "File inspection cancelled");
    ensure!(
        !path.as_os_str().is_empty(),
        "The track has no audio file path"
    );
    // The player opens relative paths in recordbox's working directory. Resolve them
    // before starting the CLI in its own empty directory.
    let path = std::path::absolute(path).context("Could not resolve the audio file path")?;
    let dir = tempfile::tempdir()?;
    let mut input = tempfile::tempfile_in(dir.path())?;
    serde_json::to_writer(&mut input, &FileRequest { path: &path })?;
    input.write_all(b"\n")?;
    input.rewind()?;
    let mut command = cli_command(cli)?;
    command
        .current_dir(dir.path())
        .stdin(input)
        .args(["inspect-file", "--json"]);
    if options.recognize {
        command.arg("--recognize");
    }
    if options.check_audio {
        command.arg("--check-audio");
    }
    let _recognition_slot = if options.recognize {
        Some(
            SHAZAM_INSPECTION
                .lock()
                .map_err(|_| anyhow::anyhow!("Shazam inspection stopped unexpectedly"))?,
        )
    } else {
        None
    };
    ensure!(!cancel.load(Ordering::Acquire), "File inspection cancelled");
    let (status, bytes) = bounded_output(command, cancel, timeout)?;
    if status.code() == Some(2) {
        bail!("This OneTagger CLI does not support the requested file inspection");
    }
    ensure!(
        status.success(),
        "OneTagger could not inspect this audio file. Check that its location is accessible."
    );
    decode(&bytes, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn tags_only() -> Value {
        json!({"schema":1, "embedded":{"status":"read","artist":"DJ 夏","version":"Club Mix","bpm":"122.00","key":"9A"},
            "recognition":{"status":"not_requested"}, "audio":{"status":"not_checked"}})
    }

    #[cfg(unix)]
    fn fake_cli(dir: &Path, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let cli = dir.join("inspect cli");
        std::fs::write(&cli, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        cli
    }

    #[test]
    fn validates_components_independently_and_requires_complete_decoded_measurements() {
        let mut reply = tags_only();
        let parse = |value: &Value, opts| decode(&serde_json::to_vec(value).unwrap(), opts);
        let local = InspectionOptions::default();
        let all = InspectionOptions {
            recognize: true,
            check_audio: true,
        };
        assert!(matches!(
            parse(&reply, local).unwrap().embedded,
            Embedded::Read(EmbeddedTags {
                identity: FileIdentity { title: None, .. },
                ..
            })
        ));
        assert!(parse(&reply, all).is_err());
        reply["embedded"] = json!({"status":"unreadable"});
        reply["recognition"] = json!({"status":"matched","artist":"A","title":"T"});
        reply["audio"] = json!({"status":"decoded","frames":44100,"sample_rate":44100,"channels":2,"checksum_verified":false});
        assert!(matches!(
            parse(&reply, all).unwrap().audio,
            AudioCheck::Decoded {
                frames: 44100,
                checksum_verified: false,
                ..
            }
        ));
        assert!(parse(&reply, local).is_err());
        for field in ["frames", "sample_rate", "channels", "checksum_verified"] {
            let mut missing = reply.clone();
            missing["audio"].as_object_mut().unwrap().remove(field);
            assert!(parse(&missing, all).is_err(), "{field}");
        }
        reply["audio"]["frames"] = json!(0);
        assert!(parse(&reply, all).is_err());
        reply["audio"] = json!({"status":"failed","detail":"Corrupt frame"});
        assert!(matches!(
            parse(&reply, all).unwrap().audio,
            AudioCheck::Failed { .. }
        ));
        reply["recognition"]["artist"] = json!("  ");
        assert!(parse(&reply, all).is_err());
        for status in ["no_match", "unavailable"] {
            reply["recognition"] = json!({"status":status});
            assert!(parse(&reply, all).is_ok());
        }
        reply["schema"] = json!(2);
        assert!(parse(&reply, all).is_err());
    }

    #[test]
    fn optional_shazam_evidence_keeps_legacy_matches_and_filters_each_field() {
        let options = InspectionOptions {
            recognize: true,
            check_audio: false,
        };
        let mut reply = tags_only();
        reply["recognition"] = json!({"status":"matched","artist":"A","title":"T"});
        let parse = |reply: &Value| {
            let report = decode(&serde_json::to_vec(reply).unwrap(), options).unwrap();
            let Recognition::Matched(hit) = report.recognition else {
                panic!("Missing Shazam match");
            };
            assert_eq!(hit.identity.artist.as_deref(), Some("A"));
            assert_eq!(hit.identity.title.as_deref(), Some("T"));
            hit
        };

        let legacy = parse(&reply);
        assert!(legacy.primary_genre.is_none());
        assert!(legacy.track_url.is_none());

        let genre = "é".repeat(64);
        let link = "https://www.shazam.com/song/18446744073709551615/example-track_2";
        reply["recognition"]["primary_genre"] = json!(genre);
        reply["recognition"]["track_url"] = json!(link);
        let valid = parse(&reply);
        assert_eq!(valid.primary_genre.as_deref(), Some(genre.as_str()));
        assert_eq!(valid.track_url.as_deref(), Some(link));

        for optional_genre in [
            json!("é".repeat(65)),
            json!("Dance\tPop"),
            json!("Dance\u{202e}"),
            json!("  "),
            json!(["Dance"]),
        ] {
            reply["recognition"]["primary_genre"] = optional_genre;
            let hit = parse(&reply);
            assert!(hit.primary_genre.is_none());
            assert_eq!(hit.track_url.as_deref(), Some(link));
        }
        reply["recognition"]["primary_genre"] = json!("Dance");
        for invalid in [
            "http://www.shazam.com/song/1/slug",
            "https://shazam.com/song/1/slug",
            "https://www.shazam.com.example/song/1/slug",
            "https://user@www.shazam.com/song/1/slug",
            "https://www.shazam.com:443/song/1/slug",
            "https://www.shazam.com/track/1/slug",
            "https://www.shazam.com/song//slug",
            "https://www.shazam.com/song/0/slug",
            "https://www.shazam.com/song/01/slug",
            "https://www.shazam.com/song/+1/slug",
            "https://www.shazam.com/song/１/slug",
            "https://www.shazam.com/song/18446744073709551616/slug",
            "https://www.shazam.com/song/1/",
            "https://www.shazam.com/song/1/___-",
            "https://www.shazam.com/song/1/slug/extra",
            "https://www.shazam.com/song/1/sl%75g",
            "https://www.shazam.com/song/1/slug?source=lookup",
            "https://www.shazam.com/song/1/slug#details",
            "https://www.shazam.com/song/1/slug\n",
        ] {
            reply["recognition"]["track_url"] = json!(invalid);
            let hit = parse(&reply);
            assert!(hit.track_url.is_none(), "accepted {invalid:?}");
            assert_eq!(hit.primary_genre.as_deref(), Some("Dance"));
        }
        reply["recognition"]["track_url"] =
            json!(format!("https://www.shazam.com/song/1/{}", "a".repeat(201)));
        assert!(parse(&reply).track_url.is_none());
        reply["recognition"]["track_url"] = json!({"id":1});
        assert!(parse(&reply).track_url.is_none());
    }

    #[test]
    fn checks_utf8_byte_limits_for_identity_and_unicode_scalar_limits_for_failure_details() {
        let opts = InspectionOptions {
            recognize: true,
            check_audio: true,
        };
        let mut reply = tags_only();
        reply["recognition"] =
            json!({"status":"matched", "artist":"é".repeat(256), "title":"Title"});
        reply["audio"] = json!({"status":"failed", "detail":"曲".repeat(256)});
        let parse = |r: &Value| decode(&serde_json::to_vec(r).unwrap(), opts);
        assert!(parse(&reply).is_ok());
        for obj in ["embedded", "recognition"] {
            let mut too_long = reply.clone();
            too_long[obj]["artist"] = json!("é".repeat(257));
            assert!(parse(&too_long).is_err());
        }
        reply["audio"]["detail"] = json!("曲".repeat(257));
        assert!(parse(&reply).is_err());
        reply["audio"]["detail"] = json!("Unexpected\nline");
        assert!(parse(&reply).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn sends_only_the_absolute_file_path_and_the_opted_in_flags() {
        let dir = tempfile::tempdir().unwrap();
        let relative = Path::new("collection/$(title); 音楽.flac");
        for recognize in [false, true] {
            for check_audio in [false, true] {
                let opts = InspectionOptions {
                    recognize,
                    check_audio,
                };
                let mut reply = tags_only();
                let mut flags = vec!["inspect-file", "--json"];
                if recognize {
                    flags.push("--recognize");
                    reply["recognition"] = json!({"status":"no_match"});
                }
                if check_audio {
                    flags.push("--check-audio");
                    reply["audio"] = json!({"status":"failed","detail":"Truncated audio"});
                }
                let body = format!("test \"$#\" = {} && test \"$*\" = '{}' || exit 2\ncat > \"$0.input\"\necho '{}'", flags.len(), flags.join(" "), reply);
                let cli = fake_cli(dir.path(), &body);
                inspect_file(&cli, relative, opts, &AtomicBool::new(false)).unwrap();
                let input = std::fs::read(dir.path().join("inspect cli.input")).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&input).unwrap(),
                    json!({"path": std::path::absolute(relative).unwrap()})
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancels_running_processes_and_bounds_time_and_output() {
        use super::super::tests::{cancel_when_cli_is_ready, STALLED_CLI};

        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let run = |body, timeout| {
            let cli = fake_cli(dir.path(), body);
            inspect_with_timeout(
                &cli,
                Path::new("audio.flac"),
                InspectionOptions::default(),
                &cancel,
                timeout,
            )
            .unwrap_err()
            .to_string()
        };
        assert!(run("yes x | head -c 70000", Duration::from_secs(10)).contains("64 KiB"));
        assert!(run("exec sleep 30", Duration::from_millis(100)).contains("timed out"));
        let cli = fake_cli(dir.path(), STALLED_CLI);
        std::thread::scope(|scope| {
            scope.spawn(|| cancel_when_cli_is_ready(&cli, &cancel));
            let error = inspect_with_timeout(
                &cli,
                Path::new("audio.flac"),
                InspectionOptions::default(),
                &cancel,
                Duration::from_secs(20),
            )
            .unwrap_err();
            assert!(error.to_string().contains("cancelled"), "{error}");
        });
    }
}
