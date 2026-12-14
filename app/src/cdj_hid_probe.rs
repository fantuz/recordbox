//! Standalone, input-only USB HID diagnostics for selected original Pioneer CDJs.
use hidapi::{BusType, HidApi};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsStr,
    io::{self, Read, Write},
    process::ExitCode,
    time::Instant,
};

// USB collection identifiers from Ilkka Tuohela's Mixxx manifest:
// https://github.com/mixxxdj/mixxx/blob/25d57b59dff3947212909634864dd82365c9606b/res/controllers/Pioneer%20CDJ%20HID.hid.xml#L9-L14
// A common collection type does not establish a shared control report layout.
const VID: u16 = 0x08e4;
const USAGE_PAGE: u16 = 0xffa0;
const USAGE: u16 = 1;
const INTERFACE: i32 = 1;
const CAPTURE_MS: u32 = 5_000;
const MAX_REPORTS: usize = 128;
// A diagnostic safety bound, not a claim about the device's report format.
const MAX_REPORT_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Model {
    name: &'static str,
    pid: u16,
    header: &'static str,
}

const CDJ_2000: Model = Model {
    name: "CDJ-2000",
    pid: 0x014a,
    header: "recordbox-cdj2000-input-v1 08e4:014a",
};
const CDJ_850: Model = Model {
    name: "CDJ-850",
    pid: 0x0157,
    header: "recordbox-cdj850-input-v1 08e4:0157",
};
const CDJ_900: Model = Model {
    name: "CDJ-900",
    pid: 0x014b,
    header: "recordbox-cdj900-input-v1 08e4:014b",
};

impl Model {
    fn selected(flag: Option<&OsStr>) -> Option<Self> {
        match flag {
            None => Some(CDJ_2000),
            Some(s) if s == "--cdj-850" => Some(CDJ_850),
            Some(s) if s == "--cdj-900" => Some(CDJ_900),
            _ => None,
        }
    }

    fn allowed(self, vid: u16, pid: u16, page: u16, usage: u16, interface: i32) -> bool {
        vid == VID
            && pid == self.pid
            && page == USAGE_PAGE
            && usage == USAGE
            // Some stock backends, notably macOS, do not expose a USB interface number.
            && matches!(interface, INTERFACE | -1)
    }

    fn trace_limit(self) -> usize {
        self.header.len() + 1 + MAX_REPORTS * (4 + 1 + MAX_REPORT_BYTES * 2 + 1)
    }
}

fn capture(model: Model, mut out: impl Write) -> io::Result<()> {
    let api = HidApi::new().map_err(|_| io::Error::other("could not initialize native HID"))?;
    let mut matches = api.device_list().filter(|info| {
        matches!(info.bus_type(), BusType::Usb)
            && !info.path().to_bytes().is_empty()
            && model.allowed(
                info.vendor_id(),
                info.product_id(),
                info.usage_page(),
                info.usage(),
                info.interface_number(),
            )
    });
    let info = matches.next().ok_or_else(|| {
        io::Error::other(format!(
            "no eligible original {} HID input collection found",
            model.name
        ))
    })?;
    if matches.next().is_some() {
        return Err(io::Error::other(format!(
            "multiple eligible input collections. Connect only one original {}",
            model.name
        )));
    }

    // Open only this exact enumerated path. Never fall back to VID/PID alone.
    // HIDAPI may require a read/write-capable handle internally, but this
    // program never requests device output or feature reports.
    let device = api.open_path(info.path()).map_err(|_| {
        io::Error::other(
            "could not open the native HID input; check device access and close other DJ software",
        )
    })?;
    writeln!(out, "{}", model.header)?;
    let start = Instant::now();
    // The extra byte makes saturation distinguishable from an accepted report.
    let mut buffer = [0u8; MAX_REPORT_BYTES + 1];
    for _ in 0..MAX_REPORTS {
        loop {
            let elapsed = start.elapsed().as_millis() as u32;
            if elapsed >= CAPTURE_MS {
                return out.flush();
            }
            let size = device
                .read_timeout(&mut buffer, (CAPTURE_MS - elapsed).min(100) as i32)
                .map_err(|_| io::Error::other("HID input read failed; the trace may be partial"))?;
            let elapsed = start.elapsed().as_millis() as u32;
            if elapsed >= CAPTURE_MS {
                return out.flush();
            }
            if size != 0 {
                write_report(&mut out, elapsed, &buffer[..size.min(buffer.len())])?;
                break;
            }
        }
    }
    out.flush()
}

fn write_report(mut out: impl Write, ms: u32, bytes: &[u8]) -> io::Result<()> {
    if ms >= CAPTURE_MS || bytes.is_empty() || bytes.len() > MAX_REPORT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HID input exceeds the diagnostic limits; the trace may be partial",
        ));
    }
    let mut hex = String::with_capacity(2 * bytes.len());
    use std::fmt::Write as _;
    for byte in bytes {
        write!(hex, "{byte:02x}").expect("writing to String cannot fail");
    }
    writeln!(out, "{ms} {hex}")
}

#[derive(Default)]
struct Summary {
    count: usize,
    lengths: BTreeMap<usize, usize>,
}

// Replay validates and summarizes the capture offline. Report bytes never
// become application actions, and this path never initializes HIDAPI.
fn replay(model: Model, source: impl Read) -> io::Result<Summary> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid {} trace", model.name),
        )
    };
    let limit = model.trace_limit();
    let mut bytes = Vec::new();
    source.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit || !bytes.ends_with(b"\n") {
        return Err(invalid());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let mut lines = text.split_terminator('\n');
    if lines.next() != Some(model.header) {
        return Err(invalid());
    }
    let mut previous = 0;
    let mut summary = Summary::default();
    for line in lines {
        let (ms, hex) = line.split_once(' ').ok_or_else(invalid)?;
        if summary.count >= MAX_REPORTS
            || !(1..=4).contains(&ms.len())
            || !ms.bytes().all(|byte| byte.is_ascii_digit())
            || !(2..=MAX_REPORT_BYTES * 2).contains(&hex.len())
            || hex.len() % 2 != 0
            || !hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid());
        }
        let ms: u32 = ms.parse().map_err(|_| invalid())?;
        if ms < previous || ms >= CAPTURE_MS {
            return Err(invalid());
        }
        previous = ms;
        summary.count += 1;
        *summary.lengths.entry(hex.len() / 2).or_default() += 1;
    }
    Ok(summary)
}

const USAGE_TEXT: &str = concat!(
    "Usage: recordbox-cdj-hid-probe capture [--cdj-850 | --cdj-900] > trace.txt\n",
    "       recordbox-cdj-hid-probe replay [--cdj-850 | --cdj-900] < trace.txt\n",
    "Without a model flag both commands select only the original CDJ-2000."
);

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let arg = args.next();
    let flag = args.next();
    let (command, model) = match (
        arg.as_deref().and_then(OsStr::to_str),
        Model::selected(flag.as_deref()),
        args.next(),
    ) {
        (Some(command), Some(model), None) => (command, model),
        _ => {
            eprintln!("{USAGE_TEXT}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        "capture" => capture(model, io::stdout().lock()),
        "replay" => replay(model, io::stdin().lock()).and_then(|summary| {
            let mut out = io::stdout().lock();
            writeln!(
                out,
                "{} input reports; transport only, no controls decoded",
                summary.count
            )?;
            if model != CDJ_2000 {
                // Report the observed sizes without guessing the presence of a report ID.
                for (len, count) in summary.lengths {
                    writeln!(out, "{} {len} bytes, {count} reports", model.name)?;
                }
            }
            Ok(())
        }),
        "-h" | "--help" if flag.is_none() => {
            println!("{USAGE_TEXT}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE_TEXT}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODELS: [Model; 3] = [CDJ_2000, CDJ_850, CDJ_900];

    #[test]
    fn selection_never_falls_back_to_another_model() {
        assert_eq!(Model::selected(None), Some(CDJ_2000));
        assert_eq!(
            Model::selected(Some(OsStr::new("--cdj-850"))),
            Some(CDJ_850)
        );
        assert_eq!(
            Model::selected(Some(OsStr::new("--cdj-900"))),
            Some(CDJ_900)
        );
        for unknown in ["", "cdj-900", "--cdj-900nxs", "--cdj-2000nxs2", "--all"] {
            assert_eq!(Model::selected(Some(OsStr::new(unknown))), None);
        }
    }

    #[test]
    fn selected_model_and_collection_only() {
        for (model, pid) in [(CDJ_2000, 0x014a), (CDJ_850, 0x0157), (CDJ_900, 0x014b)] {
            assert!(model.allowed(0x08e4, pid, 0xffa0, 1, 1));
            assert!(model.allowed(VID, pid, USAGE_PAGE, USAGE, -1));
            assert!(!model.allowed(0xdead, pid, USAGE_PAGE, USAGE, INTERFACE));
            assert!(!model.allowed(VID, pid, 0, USAGE, INTERFACE));
            assert!(!model.allowed(VID, pid, USAGE_PAGE, 0, INTERFACE));
            assert!(!model.allowed(VID, pid, USAGE_PAGE, USAGE, 0));
            for other in MODELS {
                assert_eq!(
                    other.allowed(VID, pid, USAGE_PAGE, USAGE, INTERFACE),
                    model == other
                );
            }
        }
    }

    #[test]
    fn trace_identity_and_observed_report_lengths_are_preserved() {
        assert_eq!(CDJ_2000.header, "recordbox-cdj2000-input-v1 08e4:014a");
        for model in MODELS {
            let trace = format!("{}\n1 0000\n2 80ff\n3 00\n", model.header);
            let summary = replay(model, trace.as_bytes()).unwrap();
            assert_eq!(summary.count, 3);
            assert_eq!(summary.lengths, BTreeMap::from([(1, 1), (2, 2)]));
            for other in MODELS {
                if model != other {
                    assert!(replay(other, trace.as_bytes()).is_err());
                }
            }
        }
    }

    #[test]
    fn synthetic_reports_round_trip_at_exact_limits() {
        for model in MODELS {
            let mut trace = format!("{}\n", model.header).into_bytes();
            assert_eq!(replay(model, trace.as_slice()).unwrap().count, 0);
            for _ in 0..MAX_REPORTS {
                write_report(&mut trace, CAPTURE_MS - 1, &[0x42; MAX_REPORT_BYTES]).unwrap();
            }
            assert_eq!(trace.len(), model.trace_limit());
            assert_eq!(replay(model, trace.as_slice()).unwrap().count, MAX_REPORTS);
            trace.push(b'\n');
            assert!(replay(model, trace.as_slice()).is_err());
        }
    }

    #[test]
    fn replay_rejects_corrupt_or_out_of_scope_traces() {
        let header = CDJ_2000.header;
        for body in [
            "0\n",
            "0 \n",
            "0 0\n",
            "0 GG\n",
            "0 0a ff\n",
            "0 ff",
            "0 ff\r\n",
            "5000 ff\n",
            "-1 00\n",
            "00123 00\n",
            "2 aa\n1 bb\n",
            "\n",
        ] {
            assert!(
                replay(CDJ_2000, format!("{header}\n{body}").as_bytes()).is_err(),
                "{body:?}"
            );
        }
        assert!(replay(CDJ_2000, b"wrong-header\n0 aa\n".as_slice()).is_err());
        assert!(replay(
            CDJ_2000,
            format!("{header}\n{}", "0 aa\n".repeat(MAX_REPORTS + 1)).as_bytes()
        )
        .is_err());
        assert!(replay(
            CDJ_2000,
            format!("{header}\n0 {}\n", "aa".repeat(MAX_REPORT_BYTES + 1)).as_bytes()
        )
        .is_err());
    }

    #[test]
    fn rejects_empty_oversized_or_late_input_before_writing() {
        let mut out = Vec::new();
        assert!(write_report(&mut out, 0, &[]).is_err());
        assert!(write_report(&mut out, 0, &[0; MAX_REPORT_BYTES + 1]).is_err());
        assert!(write_report(&mut out, CAPTURE_MS, &[0]).is_err());
        assert!(out.is_empty());
    }
}
