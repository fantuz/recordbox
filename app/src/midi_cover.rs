//! Read-only coverage of the inputs and outputs declared in one controller CSV.

use crate::midi::{input_acts, mapped_input_acts, mapped_output_acts, registry};
use crate::midi_csv::{self, Kind, Row};
use crate::midi_map::NO_FUNCTION;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

pub fn cli() -> bool {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|arg| arg == "--midi-coverage-summary") {
        if args.len() < 2
            || args[0] != "--midi-coverage-summary"
            || args[1..]
                .iter()
                .any(|a| a.is_empty() || a.to_string_lossy().starts_with("--"))
        {
            eprintln!("Usage: recordbox --midi-coverage-summary FILE [FILE ...]");
            std::process::exit(2);
        }
        let mut results = Vec::new();
        let mut failed = false;
        for file in &args[1..] {
            match inspect(Path::new(file), io::sink()) {
                Ok(summary) => results.push(summary),
                Err(error) => {
                    eprintln!("MIDI coverage failed for {file:?}: {error}");
                    failed = true;
                }
            }
        }
        let mut stdout = io::BufWriter::new(io::stdout().lock());
        if serde_json::to_writer_pretty(&mut stdout, &results).is_err()
            || writeln!(stdout).and_then(|_| stdout.flush()).is_err()
            || failed
        {
            std::process::exit(1);
        }
        return true;
    }
    match requested_file(&args) {
        Ok(Some(file)) => {
            if let Err(error) = report(file, io::BufWriter::new(io::stdout().lock())) {
                eprintln!("MIDI coverage failed for {file:?}: {error}");
                std::process::exit(1);
            }
            true
        }
        Err(usage) => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
        Ok(None) => false,
    }
}

fn requested_file(args: &[OsString]) -> Result<Option<&Path>, &'static str> {
    const FLAG: &str = "--midi-coverage";
    if !args.iter().any(|arg| arg == FLAG) {
        return Ok(None);
    }
    match args {
        [flag, file]
            if flag == FLAG && !file.is_empty() && !file.to_string_lossy().starts_with("--") =>
        {
            Ok(Some(Path::new(file)))
        }
        _ => Err("Usage: recordbox --midi-coverage FILE"),
    }
}

#[derive(Default, serde::Serialize)]
struct Counts {
    supported: usize,
    unsupported: usize,
    disabled: usize,
}

impl Counts {
    fn classify(&mut self, name: &str, supported: bool) -> &'static str {
        if name == NO_FUNCTION {
            self.disabled += 1;
            "disabled"
        } else if supported {
            self.supported += 1;
            "supported"
        } else {
            self.unsupported += 1;
            "unsupported"
        }
    }

    fn write(&self, out: &mut impl Write, label: &str) -> io::Result<()> {
        writeln!(
            out,
            "{label}: {} supported, {} unsupported, {} disabled",
            self.supported, self.unsupported, self.disabled
        )
    }
}

// Names come from the file and can contain terminal control characters.
fn display_field(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

#[derive(serde::Serialize)]
struct UnsupportedRow {
    line: usize,
    name: String,
    direction: &'static str,
    reason: &'static str,
}

fn unsupported_reason(device: &str, row: &Row, direction: &str) -> &'static str {
    match (direction, row.name.as_str()) {
        ("setting", "JogRatency") => "reserved by the device mapping",
        ("setting", _) => "device parameter is not used",
        ("input", "GridAdjust" | "GridSlide") => "needs a held jog mode and an edit on release",
        ("input", "ShiftWeGO4") => "needs the WeGO4 shifted control layer",
        ("input", "BrowseLineNumber" | "SortType" | "ScrollBarControl") => {
            "needs a browser control with verified value meanings"
        }
        ("input", "TransitionFX" | "PhraseSync")
            if midi_csv::imported_model(device) == Some("DDJ-200")
                && matches!(row.input[0], Some(0x9659 | 0x965a)) =>
        {
            "the DDJ-200 operating instructions list this control as unused with rekordbox dj"
        }
        ("output", "CaptureValidCondition" | "BrowseLineNumber") => {
            "needs verified feedback state and value encoding"
        }
        ("output", _) => "no feedback implementation for this function and row type on this device",
        _ if registry().by_name(&row.name).is_some() => {
            "function does not accept this input row type"
        }
        _ => "no registered action for this function on this device",
    }
}

fn write_coverage(
    out: &mut impl Write,
    gaps: &mut Vec<UnsupportedRow>,
    direction: &'static str,
    state: &str,
    device: &str,
    line: usize,
    row: &Row,
) -> io::Result<()> {
    write!(out, "  {direction} {state}")?;
    if state == "unsupported" {
        let reason = unsupported_reason(device, row, direction);
        gaps.push(UnsupportedRow {
            line,
            name: row.name.clone(),
            direction,
            reason,
        });
        write!(out, " ({reason})")?;
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct Summary {
    file: std::path::PathBuf,
    device: String,
    rows: usize,
    unassigned: usize,
    reserved_indicators: usize,
    unnamed_controls: usize,
    inputs: Counts,
    outputs: Counts,
    settings: Counts,
    unsupported_rows: Vec<UnsupportedRow>,
}

pub fn report(file: &Path, out: impl Write) -> io::Result<()> {
    inspect(file, out).map(|_| ())
}

fn inspect(file: &Path, out: impl Write) -> io::Result<Summary> {
    let csv = midi_csv::parse_mapping(&midi_csv::read_file(file)?)?;
    inspect_csv(file, csv, out)
}

fn inspect_csv(file: &Path, csv: midi_csv::CsvFile, mut out: impl Write) -> io::Result<Summary> {
    writeln!(out, "MIDI mapping: {}", display_field(&csv.device))?;
    writeln!(
        out,
        "Coverage counts each declared row once per direction, across all deck codes."
    )?;

    let (mut inputs, mut outputs, mut settings) =
        (Counts::default(), Counts::default(), Counts::default());
    let mut rows = 0;
    let mut unassigned = 0;
    let mut unsupported_rows = Vec::new();
    for (i, line) in csv.lines.iter().enumerate() {
        let Some(row) = &line.row else { continue };
        rows += 1;
        let declared_type = row.cells[2].trim();
        let kind = row.kind.text();
        let type_label = if declared_type.is_empty() || declared_type == kind {
            kind.to_owned()
        } else {
            format!("{} (read as {kind})", display_field(declared_type))
        };
        write!(
            out,
            "Line {}  {} [{}]",
            i + 1,
            display_field(&row.name),
            type_label
        )?;
        if row.kind == Kind::Parameter {
            let state = settings.classify(&row.name, input_acts(&row.name, row.kind));
            write_coverage(
                &mut out,
                &mut unsupported_rows,
                "setting",
                state,
                &csv.device,
                i + 1,
                row,
            )?;
            writeln!(out)?;
            continue;
        }
        let has_input = row.input.iter().any(Option::is_some);
        let has_output = row.output.iter().any(Option::is_some);
        if has_input {
            let state = inputs.classify(&row.name, mapped_input_acts(&csv.device, row));
            write_coverage(
                &mut out,
                &mut unsupported_rows,
                "input",
                state,
                &csv.device,
                i + 1,
                row,
            )?;
        }
        if has_output {
            let state = outputs.classify(&row.name, mapped_output_acts(&csv.device, row));
            write_coverage(
                &mut out,
                &mut unsupported_rows,
                "output",
                state,
                &csv.device,
                i + 1,
                row,
            )?;
            if row.name == "DeckState"
                && midi_csv::imported_model(&csv.device) == Some("XDJ-AZ")
                && row.output.iter().any(|code| *code == Some(0x9015))
            {
                write!(
                    out,
                    "  (XDJ-AZ controls its own deck-select lamp, per the E1 MIDI list)"
                )?;
            }
        }
        if crate::midi_csv::trial_profile(&csv.device) == Some(crate::midi_csv::TrialProfile::Grv6)
        {
            match row.name.as_str() {
                "DrumRelease+Shift" => write!(out, "  (the published MIDI table assigns no action to this lever direction with Shift)")?,
                "DemoModeSetting" | "AutoStandbySetting" => write!(out, "  (incoming hardware value in MIDI diagnostics; device preference writes unavailable)")?,
                "CustomPartLayout" | "SlipModeFlashingSetting" | "SlipButtonFlashingSetting" | "FaderStartSetting" |
                "CrossFaderCutLagSetting" | "MicBoothOutputSetting" | "HeadphoneMonoSplitSetting" |
                "MicRecOutSetting" | "BackSpinLengthSetting" => write!(out, "  (hardware preference; output values require a verified device specification)")?,
                _ => {}
            }
        }
        if !has_input && !has_output {
            unassigned += 1;
            write!(out, "  no assigned codes")?;
        }
        writeln!(out)?;
    }
    writeln!(out, "Mapping rows: {rows}, unassigned: {unassigned}")?;
    inputs.write(&mut out, "Input rows")?;
    outputs.write(&mut out, "Output rows")?;
    settings.write(&mut out, "Device settings")?;
    let reserved_indicators = csv
        .lines
        .iter()
        .filter(|l| l.row.is_none() && midi_csv::reserved_indicator(&l.raw))
        .count();
    if reserved_indicators > 0 {
        writeln!(
            out,
            "Reserved output slots without a function: {reserved_indicators}"
        )?;
    }
    let unnamed_controls = csv
        .lines
        .iter()
        .filter(|l| l.row.is_none() && midi_csv::unnamed_control(&l.raw))
        .count();
    if unnamed_controls > 0 {
        writeln!(
            out,
            "Controls without a name, not bound: {unnamed_controls}"
        )?;
    }
    out.flush()?;
    Ok(Summary {
        file: file.into(),
        device: csv.device,
        rows,
        unassigned,
        reserved_indicators,
        unnamed_controls,
        inputs,
        outputs,
        settings,
        unsupported_rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_csv::{Opts, TrialProfile};

    #[test]
    fn flx6_anonymous_indicator_slots_round_trip_without_feedback() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("controller.csv");
        let reserved = ",,Indicator,,,,,,B420,,,,,RO;Priority=99,";
        let bytes = format!("@file,1,DDJ-FLX6\r\n{reserved}\r\n");
        std::fs::write(&path, bytes.as_bytes()).unwrap();
        let summary = inspect(&path, io::sink()).unwrap();
        assert_eq!(
            (
                summary.reserved_indicators,
                summary.rows,
                summary.outputs.supported
            ),
            (1, 0, 0)
        );
        let map = midi_csv::parse_mapping(bytes.as_bytes()).unwrap();
        assert_eq!(map.to_bytes(), bytes.as_bytes());
        for invalid in [
            reserved.replace("RO;", ""),
            reserved.replace("B420", "BAD!"),
            reserved.replacen("Indicator,", "Button,", 1),
        ] {
            let err = midi_csv::parse_mapping(format!("@file,1,DDJ-FLX6\n{invalid}").as_bytes())
                .err()
                .unwrap();
            assert!(err.to_string().contains("line 2"));
        }
    }

    #[test]
    fn controls_without_a_name_are_counted_and_not_bound() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("controller.csv");
        std::fs::write(
            &path,
            "@file,1,Test\r\n,Example,Button,9001,0,1,2,3,,,,,,,\r\n",
        )
        .unwrap();
        let mut result = Vec::new();
        let summary = inspect(&path, &mut result).unwrap();
        assert_eq!(
            (
                summary.unnamed_controls,
                summary.rows,
                summary.inputs.supported
            ),
            (1, 0, 0)
        );
        assert!(String::from_utf8(result)
            .unwrap()
            .contains("Controls without a name, not bound: 1"));
    }

    #[test]
    fn requires_one_explicit_file_for_coverage() {
        let args = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(requested_file(&args(&["--stems-status"])), Ok(None));
        assert_eq!(
            requested_file(&args(&["--midi-coverage", "My Deck.csv"])),
            Ok(Some(Path::new("My Deck.csv")))
        );
        for invalid in [
            vec!["--midi-coverage"],
            vec!["--midi-coverage", "--midi-coverage"],
            vec!["--midi-coverage", "one", "two"],
            vec!["--stems-status", "--midi-coverage", "one"],
        ] {
            assert!(requested_file(&args(&invalid)).is_err());
        }
    }

    #[test]
    fn reports_declared_directions_types_and_deactivated_codes() {
        let both_decks = [None, Some(0x9001), Some(0x9101), None, None];
        let one = [Some(0x9002), None, None, None, None];
        let none = [None; 5];
        let row = |name, kind, ins, outs| {
            Row::new(name, name, kind, ins, outs, Opts::default(), "").line()
        };
        let csv = [
            "@file,1,Test deck".into(),
            row("PlayPause", Kind::Button, both_decks, both_decks),
            row("PlayPause", Kind::KnobSlider, one, none),
            row("MissingAction", Kind::Button, one, both_decks),
            row(NO_FUNCTION, Kind::Button, both_decks, none),
            row("ChannelLevel", Kind::Indicator, none, one),
            row("Unassigned", Kind::Button, none, none),
            row("MidiOutInterval", Kind::Parameter, one, none),
            row("JogRatency", Kind::Parameter, one, none),
            row("JogTimestamp", Kind::JogTimestamp, one, none),
        ]
        .join("\r\n");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mapping.csv");
        std::fs::write(&path, &csv).unwrap();
        let mut result = Vec::new();
        report(&path, &mut result).unwrap();
        let result = String::from_utf8(result).unwrap();
        for expected in [
            "Line 2  PlayPause [Button]  input supported  output supported",
            "Line 3  PlayPause [KnobSlider]  input unsupported",
            "function does not accept this input row type",
            "no registered action for this function on this device",
            "Line 6  ChannelLevel [Indicator]  output supported",
            "Mapping rows: 9, unassigned: 1",
            "Input rows: 2 supported, 2 unsupported, 1 disabled",
            "Output rows: 2 supported, 1 unsupported, 0 disabled",
            "Device settings: 1 supported, 1 unsupported",
        ] {
            assert!(result.contains(expected), "missing {expected} in {result}");
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), csv);
    }

    #[test]
    fn every_bundled_profile_lists_unsupported_rows_by_direction() {
        for profile in TrialProfile::ALL {
            let csv = midi_csv::parse_mapping(profile.csv()).unwrap();
            let summary = inspect_csv(Path::new(profile.model()), csv, io::sink()).unwrap();
            for (direction, counts) in [
                ("input", summary.inputs),
                ("output", summary.outputs),
                ("setting", summary.settings),
            ] {
                assert_eq!(
                    counts.unsupported,
                    summary
                        .unsupported_rows
                        .iter()
                        .filter(|row| row.direction == direction)
                        .count(),
                    "{} {direction}",
                    profile.model(),
                );
            }
            assert!(summary
                .unsupported_rows
                .iter()
                .all(|row| row.line > 1 && !row.name.is_empty() && !row.reason.is_empty()));
        }
    }

    #[test]
    fn empty_valid_mapping_and_malformed_input_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.csv");
        assert!(report(&path, Vec::new()).is_err());
        std::fs::write(&path, "@file,1,Deck\r\n# empty mapping\r\n").unwrap();
        let mut output = Vec::new();
        report(&path, &mut output).unwrap();
        assert!(String::from_utf8(output)
            .unwrap()
            .contains("Mapping rows: 0, unassigned: 0"));
        for invalid in ["", "@file,1,Deck\ninvalid", "@file,1,Deck\n@file,1,Second"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(report(&path, Vec::new()).is_err());
        }
    }
}
