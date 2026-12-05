//! The persistent app log (#94): logs/recordbox.log in the data folder, kept as five files of up
//! to 5 MB. Each line is written at once and reaches the disk within a second, warnings and
//! errors at once, so a system crash or a power cut leaves a record of what recordbox was doing.
//! Lines name versions, devices, track ids and settings, never file paths or track titles.
use parking_lot::Mutex;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const FILE: &str = "recordbox.log";
const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// The current file and four older ones.
const KEEP: usize = 5;
const SYNC_INTERVAL: Duration = Duration::from_secs(1);
const MEMORY_INTERVAL: Duration = Duration::from_secs(60);

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();
static PENDING_INFO: OnceLock<SyncSender<String>> = OnceLock::new();

#[cfg(windows)]
static COMMIT_WARNING: AtomicBool = AtomicBool::new(false);

struct Log {
    dir: PathBuf,
    file: File,
    size: u64,
    synced: Instant,
    dirty: bool,
}

impl Log {
    fn open(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let file = OpenOptions::new().create(true).append(true).open(dir.join(FILE))?;
        let size = file.metadata()?.len();
        Ok(Self { dir: dir.to_path_buf(), file, size, synced: Instant::now(), dirty: false })
    }

    fn write(&mut self, level: &str, message: &str) {
        if self.size >= MAX_BYTES {
            if let Err(error) = self.rotate() {
                eprintln!("Could not rotate the app log: {error}");
                return;
            }
        }
        let line = format!("{} {level} {message}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z"));
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.size += line.len() as u64;
            self.dirty = true;
        }
        if level != "INFO" || self.synced.elapsed() >= SYNC_INTERVAL {
            let _ = self.sync();
        }
    }

    /// Hand what was written to the disk, not only to the system's cache.
    fn sync(&mut self) -> std::io::Result<()> {
        self.synced = Instant::now();
        if self.dirty {
            self.file.sync_data()?;
            self.dirty = false;
        }
        Ok(())
    }

    fn name(index: usize) -> String {
        if index == 0 { FILE.to_string() } else { format!("recordbox.{index}.log") }
    }

    /// recordbox.log becomes recordbox.1.log and so on; the oldest goes. The standard library
    /// opens files so that Windows lets them be renamed while open.
    fn rotate(&mut self) -> std::io::Result<()> {
        fn allow_missing(result: std::io::Result<()>) -> std::io::Result<()> {
            result.or_else(|error| {
                if error.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(error)
                }
            })
        }

        self.sync()?;
        let current = self.dir.join(FILE);
        // If the previous rotation renamed the file but opening its replacement failed,
        // retry opening the current file without moving the archives again.
        if current.try_exists()? {
            allow_missing(std::fs::remove_file(self.dir.join(Self::name(KEEP - 1))))?;
            for index in (0..KEEP - 1).rev() {
                allow_missing(std::fs::rename(
                    self.dir.join(Self::name(index)),
                    self.dir.join(Self::name(index + 1)),
                ))?;
            }
        }
        let replacement = OpenOptions::new().create(true).append(true).open(current)?;
        self.size = replacement.metadata()?.len();
        self.file = replacement;
        Ok(())
    }
}

/// Start the log in DATA/logs, record panics there and sample memory every minute. If the
/// folder cannot be opened, recordbox runs as before with stderr only.
pub fn init(data: &Path) {
    let log = match Log::open(&data.join("logs")) {
        Ok(log) => log,
        Err(error) => {
            eprintln!("Could not open the app log: {error}");
            return;
        }
    };
    if LOG.set(Mutex::new(log)).is_err() {
        return;
    }
    install_panic_hook();
    let (send, receive) = mpsc::sync_channel(64);
    let started = std::thread::Builder::new().name("app-log".into()).spawn(move || {
        let mut next_sample = Instant::now();
        let mut next_sync = next_sample;
        #[cfg(windows)]
        let mut commit = CommitPressure::default();
        loop {
            let now = Instant::now();
            if now >= next_sample {
                info(memory());
                next_sample = now + MEMORY_INTERVAL;
            }
            if now >= next_sync {
                #[cfg(windows)]
                check_system_commit(&mut commit);
                if let Some(mut log) = LOG.get().and_then(|log| log.try_lock_for(SYNC_INTERVAL)) {
                    let _ = log.sync();
                }
                next_sync = Instant::now() + SYNC_INTERVAL;
            }
            let until_sync = next_sync.saturating_duration_since(Instant::now());
            match receive.recv_timeout(until_sync) {
                Ok(message) => info(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    match started {
        Ok(_) => {
            let _ = PENDING_INFO.set(send);
        }
        Err(error) => eprintln!("Could not start the app log: {error}"),
    }
}

/// Record a UI transition through the log worker without waiting for disk or space in the queue.
pub fn try_info(message: String) {
    if let Some(send) = PENDING_INFO.get() {
        let _ = send.try_send(message);
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct CommitPressure {
    low: bool,
}

#[cfg(any(windows, test))]
impl CommitPressure {
    fn observe(&mut self, committed: usize, limit: usize) -> bool {
        if limit == 0 {
            return false;
        }
        let available = limit.saturating_sub(committed);
        if self.low {
            if available >= limit.saturating_mul(15) / 100 {
                self.low = false;
            }
            false
        } else if available <= limit / 10 {
            self.low = true;
            true
        } else {
            false
        }
    }
}

#[cfg(windows)]
fn check_system_commit(pressure: &mut CommitPressure) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetPerformanceInfo, PERFORMANCE_INFORMATION};

    // SAFETY: The API fills this plain-data structure of the supplied size.
    let mut memory: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    let bytes = std::mem::size_of_val(&memory) as u32;
    if unsafe { K32GetPerformanceInfo(&mut memory, bytes) } == 0 {
        return;
    }
    if pressure.observe(memory.CommitTotal, memory.CommitLimit) {
        let remaining = memory.CommitLimit.saturating_sub(memory.CommitTotal);
        let available_mib = remaining.saturating_mul(memory.PageSize) >> 20;
        COMMIT_WARNING.store(true, Ordering::Relaxed);
        warn(format!("Windows system commit is nearly full · {available_mib} MiB available"));
    }
}

#[cfg(windows)]
pub fn take_commit_warning() -> bool {
    COMMIT_WARNING.swap(false, Ordering::Relaxed)
}

/// The first line of a session: version, system, build features and the options given.
pub fn startup(args: &[String]) {
    let features: Vec<&str> = [
        ("cuda12", cfg!(feature = "cuda12")),
        ("directml", cfg!(feature = "directml")),
        ("winml", cfg!(feature = "winml")),
        ("vulkan", cfg!(feature = "vulkan")),
        ("asio", cfg!(feature = "asio")),
        ("rmx-hid", cfg!(feature = "rmx-hid")),
        ("x1-usb", cfg!(feature = "x1-usb")),
    ]
    .into_iter()
    .filter_map(|(name, on)| on.then_some(name))
    .collect();
    // Option names only: a value can be a path.
    let options: Vec<&str> = args
        .iter()
        .filter(|arg| arg.starts_with("--"))
        .map(|arg| arg.split('=').next().unwrap_or(arg.as_str()))
        .collect();
    info(format!(
        "recordbox {} started · {} {} · {} threads · features [{}] · options [{}]",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(0, |threads| threads.get()),
        features.join(", "),
        options.join(" ")
    ));
}

pub fn info(message: impl std::fmt::Display) {
    write_line("INFO", message);
}

pub fn warn(message: impl std::fmt::Display) {
    write_line("WARN", message);
}

pub fn error(message: impl std::fmt::Display) {
    write_line("ERROR", message);
}

/// Without init (tests, command-line tools) this does nothing. A line that cannot get the log
/// within a second is dropped rather than block its thread, a panicking one included.
fn write_line(level: &str, message: impl std::fmt::Display) {
    let Some(log) = LOG.get() else { return };
    let Some(mut log) = log.try_lock_for(Duration::from_secs(1)) else { return };
    log.write(level, &message.to_string());
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        error(format!("panic on thread {name}: {info}\n{}", std::backtrace::Backtrace::force_capture()));
        previous(info);
    }));
}

/// This process's memory, for the samples that show growth over a session (#97).
#[cfg(windows)]
fn memory() -> String {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const MB: usize = 1 << 20;
    // SAFETY: the counters are plain data sized by cb, and GetCurrentProcess returns this
    // process's pseudo handle, which needs no closing.
    let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let read = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    if read == 0 {
        return "memory: unavailable".into();
    }
    format!(
        "memory: private {} MB · working set {} MB · peak working set {} MB",
        counters.PrivateUsage / MB,
        counters.WorkingSetSize / MB,
        counters.PeakWorkingSetSize / MB
    )
}

#[cfg(target_os = "linux")]
fn memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map_or_else(|| "?".to_string(), |rest| rest.trim().to_string())
    };
    format!("memory: resident {} · anonymous {}", field("VmRSS:"), field("RssAnon:"))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn memory() -> String {
    // SAFETY: getrusage only fills the struct it is given.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return "memory: unavailable".into();
    }
    // macOS counts bytes.
    format!("memory: peak resident {} MB", usage.ru_maxrss >> 20)
}

#[cfg(not(any(windows, unix)))]
fn memory() -> String {
    "memory: unavailable".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_rotates_into_five_files_and_keeps_writing() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        log.write("INFO", "first");
        log.size = MAX_BYTES;
        log.write("WARN", "second");
        assert!(!log.dirty, "a warning reaches the disk at once");
        assert!(dir.path().join("recordbox.1.log").exists());
        let current = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(current.ends_with(" WARN second\n") && !current.contains("first"), "{current}");
        for _ in 0..6 {
            log.size = MAX_BYTES;
            log.write("INFO", "again");
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["recordbox.1.log", "recordbox.2.log", "recordbox.3.log", "recordbox.4.log", "recordbox.log"]);
    }

    #[test]
    fn failed_rotation_keeps_the_current_log_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        log.write("INFO", "first");
        log.size = MAX_BYTES;
        let conflict = dir.path().join(Log::name(KEEP - 1));
        std::fs::create_dir(&conflict).unwrap();
        assert!(log.rotate().is_err());
        log.write("WARN", "held while rotation is blocked");
        assert_eq!(log.size, MAX_BYTES);
        assert!(std::fs::read_to_string(dir.path().join(FILE))
            .unwrap()
            .ends_with(" INFO first\n"));

        std::fs::remove_dir(conflict).unwrap();
        log.write("WARN", "second");
        assert!(std::fs::read_to_string(dir.path().join(FILE))
            .unwrap()
            .ends_with(" WARN second\n"));
        assert!(std::fs::read_to_string(dir.path().join(Log::name(1)))
            .unwrap()
            .ends_with(" INFO first\n"));
    }

    #[test]
    fn commit_warning_fires_once_until_headroom_recovers() {
        let mut pressure = CommitPressure::default();
        assert!(!pressure.observe(99, 0));
        assert!(!pressure.observe(89, 100));
        assert!(pressure.observe(90, 100));
        assert!(!pressure.observe(105, 100));
        assert!(!pressure.observe(87, 100));
        assert!(!pressure.observe(94, 100));
        assert!(!pressure.observe(85, 100));
        assert!(pressure.observe(92, 100));
    }

    #[test]
    fn memory_samples_name_their_numbers() {
        assert!(memory().starts_with("memory: "));
    }
}
