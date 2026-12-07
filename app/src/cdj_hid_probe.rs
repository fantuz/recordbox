//! Standalone, input-only USB HID diagnostics for the original Pioneer CDJ-2000.
use hidapi::{BusType, HidApi};
use std::{
    env,
    io::{self, Read, Write},
    process::ExitCode,
    time::Instant,
};

const VID: u16 = 0x08e4;
const PID: u16 = 0x014a;
const USAGE_PAGE: u16 = 0xffa0;
const USAGE: u16 = 1;
const INTERFACE: i32 = 1;
const CAPTURE_MS: u32 = 5_000;
const MAX_REPORTS: usize = 128;
// A diagnostic safety bound, not a claim about the device's report format.
const MAX_REPORT_BYTES: usize = 1024;
const HEADER: &str = "recordbox-cdj2000-input-v1 08e4:014a";
const MAX_TRACE_BYTES: usize = HEADER.len() + 1 + MAX_REPORTS * (4 + 1 + MAX_REPORT_BYTES * 2 + 1);

fn allowed(vid: u16, pid: u16, page: u16, usage: u16, interface: i32) -> bool {
    vid == VID
        && pid == PID
        && page == USAGE_PAGE
        && usage == USAGE
        // Some stock backends, notably macOS, do not expose a USB interface number.
        && matches!(interface, INTERFACE | -1)
}

fn capture(mut out: impl Write) -> io::Result<()> {
    let api = HidApi::new().map_err(|_| io::Error::other("could not initialize native HID"))?;
    let mut matches = api.device_list().filter(|info| {
        matches!(info.bus_type(), BusType::Usb)
            && !info.path().to_bytes().is_empty()
            && allowed(
                info.vendor_id(),
                info.product_id(),
                info.usage_page(),
                info.usage(),
                info.interface_number(),
            )
    });
    let info = matches.next().ok_or_else(|| {
        io::Error::other("no eligible original CDJ-2000 HID input collection found")
    })?;
    if matches.next().is_some() {
        return Err(io::Error::other(
            "multiple eligible input collections; connect only one original CDJ-2000",
        ));
    }

    // Open only this exact enumerated path. Never fall back to VID/PID alone.
    // HIDAPI may require a read/write-capable handle internally, but this
    // program never requests device output or feature reports.
    let device = api.open_path(info.path()).map_err(|_| {
        io::Error::other(
            "could not open the native HID input; check device access and close other DJ software",
        )
    })?;
    writeln!(out, "{HEADER}")?;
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

// Replay validates and summarizes the capture offline; report bytes never
// become application actions, and this path never initializes HIDAPI.
fn replay(source: impl Read) -> io::Result<usize> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid CDJ-2000 trace");
    let mut bytes = Vec::new();
    source
        .take((MAX_TRACE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_TRACE_BYTES || !bytes.ends_with(b"\n") {
        return Err(invalid());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let mut lines = text.split_terminator('\n');
    if lines.next() != Some(HEADER) {
        return Err(invalid());
    }
    let mut previous = 0;
    let mut count = 0;
    for line in lines {
        count += 1;
        let (ms, hex) = line.split_once(' ').ok_or_else(invalid)?;
        if count > MAX_REPORTS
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
    }
    Ok(count)
}

const USAGE_TEXT: &str =
    "Usage: recordbox-cdj-hid-probe capture > trace.txt\n       recordbox-cdj-hid-probe replay < trace.txt";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let arg = args.next();
    let command = match (arg.as_deref().and_then(|value| value.to_str()), args.next()) {
        (Some(command), None) => command,
        _ => {
            eprintln!("{USAGE_TEXT}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        "capture" => capture(io::stdout().lock()),
        "replay" => replay(io::stdin().lock()).and_then(|count| {
            writeln!(
                io::stdout().lock(),
                "{count} input reports; transport only, no controls decoded"
            )
        }),
        "-h" | "--help" => {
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

    #[test]
    fn original_model_and_collection_only() {
        assert!(allowed(VID, PID, USAGE_PAGE, USAGE, INTERFACE));
        assert!(allowed(VID, PID, USAGE_PAGE, USAGE, -1));
        assert!(!allowed(0xdead, PID, USAGE_PAGE, USAGE, INTERFACE));
        assert!(!allowed(VID, 0x014b, USAGE_PAGE, USAGE, INTERFACE)); // CDJ-900
        assert!(!allowed(VID, PID, 0, USAGE, INTERFACE));
        assert!(!allowed(VID, PID, USAGE_PAGE, 0, INTERFACE));
        assert!(!allowed(VID, PID, USAGE_PAGE, USAGE, 0));
    }

    #[test]
    fn synthetic_reports_round_trip_at_exact_limits() {
        let mut trace = format!("{HEADER}\n").into_bytes();
        assert_eq!(replay(trace.as_slice()).unwrap(), 0);
        for _ in 0..MAX_REPORTS {
            write_report(&mut trace, CAPTURE_MS - 1, &[0x42; MAX_REPORT_BYTES]).unwrap();
        }
        assert_eq!(trace.len(), MAX_TRACE_BYTES);
        assert_eq!(replay(trace.as_slice()).unwrap(), MAX_REPORTS);
        trace.push(b'\n');
        assert!(replay(trace.as_slice()).is_err());
    }

    #[test]
    fn replay_rejects_corrupt_or_out_of_scope_traces() {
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
                replay(format!("{HEADER}\n{body}").as_bytes()).is_err(),
                "{body:?}"
            );
        }
        assert!(replay(b"wrong-header\n0 aa\n".as_slice()).is_err());
        assert!(
            replay(format!("{HEADER}\n{}", "0 aa\n".repeat(MAX_REPORTS + 1)).as_bytes()).is_err()
        );
        assert!(
            replay(format!("{HEADER}\n0 {}\n", "aa".repeat(MAX_REPORT_BYTES + 1)).as_bytes())
                .is_err()
        );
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
