//! Standalone, input-only USB HID diagnostics for selected Pioneer DJ players.
use hidapi::{BusType, DeviceInfo, HidApi};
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
const PIONEER: u16 = 0x08e4;
const PIONEER_DJ: u16 = 0x2b73;
const USAGE_PAGE: u16 = 0xffa0;
const USAGE: u16 = 1;
const CAPTURE_MS: u32 = 5_000;
const MAX_REPORTS: usize = 128;
// A diagnostic safety bound, not a claim about the device's report format.
const MAX_REPORT_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Model {
    name: &'static str,
    vid: u16,
    pid: u16,
    interface: i32,
    header: &'static str,
}

const CDJ_2000: Model = Model {
    name: "CDJ-2000",
    vid: PIONEER,
    pid: 0x014a,
    interface: 1,
    header: "recordbox-cdj2000-input-v1 08e4:014a",
};
const CDJ_850: Model = Model {
    name: "CDJ-850",
    vid: PIONEER,
    pid: 0x0157,
    interface: 1,
    header: "recordbox-cdj850-input-v1 08e4:0157",
};
const CDJ_900: Model = Model {
    name: "CDJ-900",
    vid: PIONEER,
    pid: 0x014b,
    interface: 1,
    header: "recordbox-cdj900-input-v1 08e4:014b",
};
// Two NXS2 revisions in the device log on mixxxdj/mixxx#17220.
// node-hid/node-hid#366 independently reports the same VID, PID and interface.
const CDJ_2000NXS2: Model = Model {
    name: "CDJ-2000NXS2",
    vid: PIONEER_DJ,
    pid: 0x0005,
    interface: 4,
    header: "recordbox-cdj2000nxs2-input-v1 2b73:0005",
};
const MODELS: [Model; 4] = [CDJ_2000, CDJ_850, CDJ_900, CDJ_2000NXS2];

impl Model {
    fn selected(flag: Option<&OsStr>) -> Option<Self> {
        match flag {
            None => Some(CDJ_2000),
            Some(s) if s == "--cdj-850" => Some(CDJ_850),
            Some(s) if s == "--cdj-900" => Some(CDJ_900),
            Some(s) if s == "--cdj-2000nxs2" => Some(CDJ_2000NXS2),
            _ => None,
        }
    }

    fn allowed(self, c: Collection) -> bool {
        c.usb
            && c.has_path
            && c.vid == self.vid
            && c.pid == self.pid
            && c.page == USAGE_PAGE
            && c.usage == USAGE
            // Some stock backends, notably macOS, do not expose a USB interface number.
            && (c.interface == self.interface || c.interface == -1)
    }

    fn trace_limit(self) -> usize {
        self.header.len() + 1 + MAX_REPORTS * (4 + 1 + MAX_REPORT_BYTES * 2 + 1)
    }
}

// Keep paths, serial numbers and arbitrary device-supplied labels out of diagnostic output.
#[derive(Clone, Copy)]
struct Collection {
    usb: bool,
    has_path: bool,
    vid: u16,
    pid: u16,
    page: u16,
    usage: u16,
    interface: i32,
}

impl From<&DeviceInfo> for Collection {
    fn from(info: &DeviceInfo) -> Self {
        Self {
            usb: matches!(info.bus_type(), BusType::Usb),
            has_path: !info.path().to_bytes().is_empty(),
            vid: info.vendor_id(),
            pid: info.product_id(),
            page: info.usage_page(),
            usage: info.usage(),
            interface: info.interface_number(),
        }
    }
}

impl Collection {
    fn identity(self, product: Option<&str>) -> Option<(&'static str, &'static str)> {
        if !self.usb || !matches!(self.vid, PIONEER | PIONEER_DJ) {
            return None;
        }
        if let Some(model) = MODELS
            .iter()
            .find(|m| (m.vid, m.pid) == (self.vid, self.pid))
        {
            let status = if model.allowed(self) {
                "capture candidate"
            } else {
                "collection excluded"
            };
            return Some((model.name, status));
        }
        // The documented USB identities do not establish a HID collection or report schema.
        // https://github.com/nsaintot/cdj3k-emu/blob/1d5a1a073a7739b358494fa209c1da7d137a1e5a/docs/pc-link.md
        match (self.vid, self.pid) {
            // Two CDJ-2000nexus devices in VirtualDJ forum log 234669.
            (PIONEER, 0x0162) => return Some(("CDJ-2000NXS", "USB ID only")),
            // Community USB identities documented in docs/XDJ-PLAYERS.md. Neither
            // is evidence of a DJ-control report format or a capture candidate.
            (PIONEER_DJ, 0x0008) => return Some(("XDJ-700", "USB ID only")),
            (PIONEER_DJ, 0x0011) => return Some(("XDJ-1000MK2", "USB ID only")),
            (PIONEER_DJ, 0x002f) => return Some(("CDJ-3000", "USB ID only")),
            (PIONEER_DJ, 0x004e) => return Some(("CDJ-3000X", "USB ID only")),
            _ => {}
        }
        // Exact product names are leads for identifying missing collections. They can never
        // authorize capture, select a decoder, or supply text to print.
        let product = product?;
        [
            "CDJ-900NXS",
            "CDJ-900nexus",
            "CDJ-2000NXS",
            "CDJ-2000nexus",
            "CDJ-TOUR1",
            "XDJ-700",
            "XDJ-1000",
            "XDJ-1000MK2",
        ]
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(product))
        .map(|name| (name, "product name only"))
    }
}

fn list(mut out: impl Write) -> io::Result<()> {
    let api = HidApi::new().map_err(|_| io::Error::other("could not initialize native HID"))?;
    let mut found = false;
    for info in api.device_list() {
        let c = Collection::from(info);
        if let Some((name, status)) = c.identity(info.product_string()) {
            found = true;
            writeln!(
                out,
                "{name} {:04x}:{:04x} usage {:04x}:{:04x} interface {} ({status})",
                c.vid, c.pid, c.page, c.usage, c.interface
            )?;
        }
    }
    if !found {
        writeln!(out, "No recognized player USB HID collections found.")?;
    }
    Ok(())
}

fn capture(model: Model, mut out: impl Write) -> io::Result<()> {
    let api = HidApi::new().map_err(|_| io::Error::other("could not initialize native HID"))?;
    let mut matches = api
        .device_list()
        .filter(|info| model.allowed(Collection::from(*info)));
    let info = matches.next().ok_or_else(|| {
        io::Error::other(format!(
            "no eligible {} HID input collection found",
            model.name
        ))
    })?;
    if matches.next().is_some() {
        return Err(io::Error::other(format!(
            "multiple eligible input collections. Connect only one {}",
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
    changes: BTreeMap<usize, Changes>,
}

#[derive(Default)]
struct Changes {
    pairs: usize,
    by_offset: Vec<usize>,
}

impl Summary {
    fn observe(&mut self, prior: Option<&str>, hex: &str) {
        let len = hex.len() / 2;
        self.count += 1;
        *self.lengths.entry(len).or_default() += 1;
        let Some(prior) = prior.filter(|p| p.len() == hex.len()) else {
            return;
        };
        let changes = self.changes.entry(len).or_default();
        changes.pairs += 1;
        changes.by_offset.resize(len, 0);
        // Replay validates canonical lowercase hex. Compare whole bytes, including any
        // possible report ID, and never try to align frames across a length change.
        for (i, (a, b)) in prior
            .as_bytes()
            .chunks_exact(2)
            .zip(hex.as_bytes().chunks_exact(2))
            .enumerate()
        {
            if a != b {
                changes.by_offset[i] += 1;
            }
        }
    }

    fn write_changes(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "{} reports, zero-based byte offsets", self.count)?;
        for (&len, &count) in &self.lengths {
            let changes = self.changes.get(&len);
            let pairs = changes.map_or(0, |c| c.pairs);
            writeln!(out, "bytes={len} reports={count} adjacent_pairs={pairs}")?;
            if let Some(changes) = changes {
                for (offset, &n) in changes.by_offset.iter().enumerate() {
                    if n > 0 {
                        writeln!(out, "  offset {offset} changed in {n}/{pairs} pairs")?;
                    }
                }
            }
        }
        Ok(())
    }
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
    let mut prior = None;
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
        summary.observe(prior, hex);
        prior = Some(hex);
    }
    Ok(summary)
}

const USAGE_TEXT: &str = concat!(
    "Usage: recordbox-cdj-hid-probe list\n",
    "       recordbox-cdj-hid-probe capture [MODEL] > trace.txt\n",
    "       recordbox-cdj-hid-probe replay [MODEL] < trace.txt\n",
    "       recordbox-cdj-hid-probe changes [MODEL] < trace.txt\n",
    "MODEL is --cdj-850, --cdj-900 or --cdj-2000nxs2.\n",
    "Capture and offline analysis default to the original CDJ-2000."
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
        "list" if flag.is_none() => list(io::stdout().lock()),
        "capture" => capture(model, io::stdout().lock()),
        "changes" => replay(model, io::stdin().lock())
            .and_then(|summary| summary.write_changes(io::stdout().lock())),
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

    fn collection(vid: u16, pid: u16, interface: i32) -> Collection {
        Collection {
            usb: true,
            has_path: true,
            vid,
            pid,
            page: 0xffa0,
            usage: 1,
            interface,
        }
    }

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
        assert_eq!(
            Model::selected(Some(OsStr::new("--cdj-2000nxs2"))),
            Some(CDJ_2000NXS2)
        );
        for unknown in [
            "",
            "cdj-900",
            "--cdj-900nxs",
            "--cdj-2000nxs",
            "--cdj-3000",
            "--cdj-3000x",
            "--all",
        ] {
            assert_eq!(Model::selected(Some(OsStr::new(unknown))), None);
        }
    }

    #[test]
    fn selected_model_and_collection_only() {
        for (model, c) in [
            (CDJ_2000, collection(0x08e4, 0x014a, 1)),
            (CDJ_850, collection(0x08e4, 0x0157, 1)),
            (CDJ_900, collection(0x08e4, 0x014b, 1)),
            (CDJ_2000NXS2, collection(0x2b73, 0x0005, 4)),
        ] {
            assert_eq!(c.identity(None), Some((model.name, "capture candidate")));
            assert!(model.allowed(Collection { interface: -1, ..c }));
            assert!(!model.allowed(Collection { vid: 0xdead, ..c }));
            assert!(!model.allowed(Collection { page: 0, ..c }));
            assert!(!model.allowed(Collection { usage: 0, ..c }));
            assert!(!model.allowed(Collection { interface: 0, ..c }));
            assert!(!model.allowed(Collection { interface: -2, ..c }));
            assert!(!model.allowed(Collection { usb: false, ..c }));
            assert!(!model.allowed(Collection {
                has_path: false,
                ..c
            }));
            for other in MODELS {
                assert_eq!(other.allowed(c), model == other);
            }
        }
    }

    #[test]
    fn nxs2_requires_its_own_vendor_interface_and_trace() {
        assert_eq!(
            CDJ_2000NXS2.header,
            "recordbox-cdj2000nxs2-input-v1 2b73:0005"
        );
        for c in [
            collection(0x08e4, 0x0005, 4),
            collection(0x2b73, 0x0005, 1),
            collection(0x2b73, 0x014a, 4),
        ] {
            assert!(MODELS.iter().all(|m| !m.allowed(c)));
        }
        assert_eq!(
            collection(0x2b73, 0x0005, 1).identity(Some("CDJ-2000")),
            Some(("CDJ-2000NXS2", "collection excluded"))
        );
        let trace = b"recordbox-cdj2000nxs2-input-v1 08e4:014a\n0 aa\n";
        assert!(replay(CDJ_2000NXS2, trace.as_slice()).is_err());
    }

    #[test]
    fn cdj_1000_is_not_an_xdj_and_nexus_id_is_inventory_only() {
        for interface in [-1, 1, 4] {
            let nxs = collection(PIONEER, 0x0162, interface);
            for label in [None, Some("PIONEER CDJ-2000nexus"), Some("CDJ-2000")] {
                assert_eq!(nxs.identity(label), Some(("CDJ-2000NXS", "USB ID only")));
            }
            assert!(MODELS.iter().all(|m| !m.allowed(nxs)));
            assert_eq!(
                Collection {
                    vid: PIONEER_DJ,
                    ..nxs
                }
                .identity(None),
                None
            );
        }
        let other = collection(PIONEER, 0xffff, 1);
        for label in ["CDJ-1000", "CDJ-1000MK2", "CDJ-1000MK3"] {
            assert_eq!(other.identity(Some(label)), None);
        }
        for label in ["XDJ-1000", "XDJ-1000MK2"] {
            assert_eq!(
                other.identity(Some(label)),
                Some((label, "product name only"))
            );
        }
    }

    #[test]
    fn inventory_only_identities_never_authorize_capture() {
        for (pid, name) in [
            (0x0008, "XDJ-700"),
            (0x0011, "XDJ-1000MK2"),
            (0x002f, "CDJ-3000"),
            (0x004e, "CDJ-3000X"),
        ] {
            for interface in [-1, 1, 4] {
                let c = collection(0x2b73, pid, interface);
                assert_eq!(c.identity(None), Some((name, "USB ID only")));
                assert_eq!(c.identity(Some("CDJ-2000")), Some((name, "USB ID only")));
                assert!(MODELS.iter().all(|m| !m.allowed(c)));
                assert_eq!(Collection { usb: false, ..c }.identity(None), None);
                assert_eq!(Collection { vid: 0x08e4, ..c }.identity(None), None);
            }
        }
        let unknown = collection(0x08e4, 0xffff, 1);
        assert!(MODELS.iter().all(|m| !m.allowed(unknown)));
        for name in [
            "CDJ-900NXS",
            "CDJ-2000nexus",
            "CDJ-TOUR1",
            "XDJ-700",
            "XDJ-1000MK2",
        ] {
            assert_eq!(
                unknown.identity(Some(name)),
                Some((name, "product name only"))
            );
        }
        for label in [
            "CDJ-2000NXS2",
            "CDJ-2000NXS\n",
            "XDJ-1000MK20",
            "XDJ-700 MIDI",
        ] {
            assert_eq!(unknown.identity(Some(label)), None);
        }
        assert_eq!(
            collection(0xdead, 0xffff, 1).identity(Some("XDJ-700")),
            None
        );
    }

    #[test]
    fn changes_compare_only_adjacent_equal_lengths_and_hide_report_values() {
        let trace = format!(
            "{}\n0 aa11ff\n1 bb11ff\n1 0012ff\n2 fe\n3 2211ff\n4 2211ff\n",
            CDJ_2000NXS2.header
        );
        let summary = replay(CDJ_2000NXS2, trace.as_bytes()).unwrap();
        let mut out = Vec::new();
        summary.write_changes(&mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            concat!(
                "6 reports, zero-based byte offsets\n",
                "bytes=1 reports=1 adjacent_pairs=0\n",
                "bytes=3 reports=5 adjacent_pairs=3\n",
                "  offset 0 changed in 2/3 pairs\n",
                "  offset 1 changed in 1/3 pairs\n",
            )
        );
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
