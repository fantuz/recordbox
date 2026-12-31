//! The persistent app log (#94): logs/recordbox.log in the data folder, kept as five files of up
//! to 5 MB. The writer attempts to sync ordinary entries about once a second and warnings and
//! errors promptly when storage is healthy. Failed syncs are retried and reported after recovery;
//! what survives a crash or power loss still depends on the OS, filesystem and hardware.
//! Routine deck events use track IDs rather than paths or titles. Review diagnostics before sharing.
use crossbeam_channel::{bounded, RecvTimeoutError, Sender};
use parking_lot::Mutex;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const FILE: &str = "recordbox.log";
const MAX_BYTES: u64 = 5 * 1024 * 1024;
const MAX_MESSAGE_BYTES: usize = 16 * 1024;
/// The current file and four older ones.
const KEEP: usize = 5;
const SYNC_INTERVAL: Duration = Duration::from_secs(1);
const MEMORY_INTERVAL: Duration = Duration::from_secs(60);
/// Present while a session runs; a start that finds it knows the last one never closed (#94).
const SESSION_MARKER: &str = "session.open";

static LOG: OnceLock<Mutex<Log>> = OnceLock::new();
static PENDING_LOG: OnceLock<PendingLog> = OnceLock::new();
/// Where `init` opened the log, read by the interface without waiting on the writer's lock.
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

// Keep room for warnings and errors even when regular UI diagnostics arrive in bursts.
const INFO_LIMIT: usize = 64;

enum LogRequest {
    Line(&'static str, String),
    Close(Sender<()>),
}

struct PendingLog {
    sender: Sender<LogRequest>,
    info: std::sync::atomic::AtomicUsize,
    lost: AtomicU64,
}

impl PendingLog {
    fn new(sender: Sender<LogRequest>) -> Self {
        Self {
            sender,
            info: Default::default(),
            lost: AtomicU64::new(0),
        }
    }

    fn count_loss(&self, count: u64) {
        let _ = self
            .lost
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |lost| {
                Some(lost.saturating_add(count))
            });
    }

    fn send(&self, level: &'static str, message: String) {
        // Reserve before sending. A length check alone lets concurrent
        // producers all race for the last ordinary slot.
        if level == "INFO"
            && self
                .info
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < INFO_LIMIT).then_some(n + 1)
                })
                .is_err()
        {
            self.count_loss(1);
            return;
        }
        // Bound retained bytes as well as entry count without waiting on disk.
        const TRUNCATED: &str = " [truncated]";
        let message = if message.len() > MAX_MESSAGE_BYTES || message.capacity() > MAX_MESSAGE_BYTES
        {
            if message.len() > MAX_MESSAGE_BYTES {
                let end = message.floor_char_boundary(MAX_MESSAGE_BYTES - TRUNCATED.len());
                format!("{}{TRUNCATED}", &message[..end])
            } else {
                message.as_str().to_owned()
            }
        } else {
            message
        };
        if self
            .sender
            .try_send(LogRequest::Line(level, message))
            .is_err()
        {
            if level == "INFO" {
                self.info.fetch_sub(1, Ordering::Relaxed);
            }
            self.count_loss(1);
        }
    }

    // Queue a fence after every accepted event. Waiting here is limited to orderly
    // exit, with a shared deadline for a full queue and a stalled storage device.
    fn finish(&self, budget: Duration) {
        let deadline = Instant::now() + budget;
        let (done, wait) = bounded(1);
        if self
            .sender
            .send_deadline(LogRequest::Close(done), deadline)
            .is_ok()
        {
            let _ = wait.recv_deadline(deadline);
        }
    }

    fn handle(&self, log: &mut Log, request: LogRequest) {
        match request {
            LogRequest::Line(level, text) => {
                if level == "INFO" {
                    self.info.fetch_sub(1, Ordering::Relaxed);
                }
                log.write(level, &text);
            }
            LogRequest::Close(done) => {
                self.report(log);
                close_session(log);
                let _ = done.try_send(());
            }
        }
    }

    fn report(&self, log: &mut Log) {
        let lost = self.lost.swap(0, Ordering::Relaxed);
        if lost != 0
            && !log.write(
                "WARN",
                &format!(
                    "App log queue was full; dropped {lost} diagnostic {}",
                    if lost == 1 { "entry" } else { "entries" },
                ),
            )
        {
            // Disk/rotation failure must not erase the queue-loss count.
            self.count_loss(lost);
        }
    }
}

#[cfg(windows)]
static COMMIT_WARNING: AtomicBool = AtomicBool::new(false);
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
static GROWTH_WARNING: AtomicBool = AtomicBool::new(false);

struct Log {
    dir: PathBuf,
    file: File,
    size: u64,
    last_sync_attempt: Instant,
    dirty: bool,
    sync_failure: Option<SyncFailure>,
    dropped: u64,
    /// Several exit paths can reach close_session. Keep the final line unique
    /// even if a failed sync requires another attempt.
    closing: bool,
    closed: bool,
}

struct SyncFailure {
    attempts: u64,
    first_error: std::io::ErrorKind,
}

impl Log {
    fn open(dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(FILE))?;
        let size = file.metadata()?.len();
        Ok(Self {
            dir: dir.to_path_buf(),
            file,
            size,
            last_sync_attempt: Instant::now(),
            dirty: false,
            sync_failure: None,
            dropped: 0,
            closing: false,
            closed: false,
        })
    }

    fn write(&mut self, level: &str, message: &str) -> bool {
        if self.closing {
            return false;
        }
        let end = message.floor_char_boundary(MAX_MESSAGE_BYTES.min(message.len()));
        // Preserve panic backtraces, but never let one unusually large message overrun a file.
        let suffix = if end < message.len() {
            " [truncated]"
        } else {
            ""
        };
        let line = format!(
            "{} {level} {}{suffix}\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z"),
            &message[..end],
        );
        let recovery = (self.dropped != 0).then(|| {
            format!(
                "{} WARN App log recovered after dropping {} entr{}\n",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z"),
                self.dropped,
                if self.dropped == 1 { "y" } else { "ies" },
            )
        });
        let needed = line.len() + recovery.as_ref().map_or(0, String::len);
        if self.size.saturating_add(needed as u64) > MAX_BYTES {
            if let Err(error) = self.rotate() {
                if self.dropped == 0 {
                    eprintln!("Could not rotate the app log: {error}");
                }
                self.dropped = self.dropped.saturating_add(1);
                return false;
            }
            if self.size.saturating_add(needed as u64) > MAX_BYTES {
                self.dropped = self.dropped.saturating_add(1);
                return false;
            }
        }
        if let Some(summary) = recovery.as_ref() {
            if !self.append(summary) {
                self.dropped = self.dropped.saturating_add(1);
                return false;
            }
            self.dropped = 0;
        }
        let written = self.append(&line);
        if !written {
            self.dropped = self.dropped.saturating_add(1);
        }
        let now = Instant::now();
        if level != "INFO" || now.saturating_duration_since(self.last_sync_attempt) >= SYNC_INTERVAL
        {
            self.sync_with(now, File::sync_data);
        }
        written
    }

    fn append(&mut self, line: &str) -> bool {
        self.dirty = true;
        match self.file.write_all(line.as_bytes()) {
            Ok(()) => {
                self.size += line.len() as u64;
                true
            }
            Err(error) => {
                // write_all can have written only a prefix (e.g. disk full).
                if let Ok(metadata) = self.file.metadata() {
                    self.size = metadata.len();
                }
                if self.dropped == 0 {
                    eprintln!("Could not write the app log: {error}");
                }
                false
            }
        }
    }

    /// Retain dirty state through a failed flush. While storage is failing, even a burst
    /// of warnings or rotation attempts may retry at most once per interval.
    fn sync_with(
        &mut self,
        now: Instant,
        sync_file: impl FnOnce(&File) -> std::io::Result<()>,
    ) -> bool {
        if !self.dirty {
            return true;
        }
        if self.sync_failure.is_some()
            && now.saturating_duration_since(self.last_sync_attempt) < SYNC_INTERVAL
        {
            return false;
        }
        self.last_sync_attempt = now;
        match sync_file(&self.file) {
            Ok(()) => {
                self.dirty = false;
                true
            }
            Err(error) => {
                if let Some(failure) = self.sync_failure.as_mut() {
                    failure.attempts = failure.attempts.saturating_add(1);
                } else {
                    eprintln!("Could not sync the app log; retrying in the background: {error}");
                    self.sync_failure = Some(SyncFailure {
                        attempts: 1,
                        first_error: error.kind(),
                    });
                }
                false
            }
        }
    }

    /// The existing log worker also runs this when idle, so retries and recovery notices
    /// do not need another entry or a new GUI call. Do not use write() for the notice:
    /// it would cause another immediate sync and could recursively interact with rotation.
    fn maintain(&mut self, now: Instant, sync_file: impl FnOnce(&File) -> std::io::Result<()>) {
        if self.closing || !self.sync_with(now, sync_file) {
            return;
        }
        let Some(failure) = &self.sync_failure else {
            return;
        };
        let summary = format!(
            "{} WARN App log sync recovered after {} failed sync attempt{} (first error: {:?}); earlier entries may not have reached storage before recovery\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f %z"),
            failure.attempts, if failure.attempts == 1 { "" } else { "s" }, failure.first_error,
        );
        if self.size.saturating_add(summary.len() as u64) > MAX_BYTES && self.rotate().is_err() {
            return;
        }
        if self.size.saturating_add(summary.len() as u64) <= MAX_BYTES && self.append(&summary) {
            self.sync_failure = None;
        }
    }

    fn name(index: usize) -> String {
        if index == 0 {
            FILE.to_string()
        } else {
            format!("recordbox.{index}.log")
        }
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

        if !self.sync_with(Instant::now(), File::sync_data) {
            return Err(std::io::Error::other("the app log has not yet synced"));
        }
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

/// Mark this session as running in the log folder. Returns the warning for the log when the
/// previous session never closed: a crash, a forced quit, or the computer stopping (#93).
fn begin_session(dir: &Path) -> Option<String> {
    let marker = dir.join(SESSION_MARKER);
    let warning = marker.exists().then(|| match last_entry_time(dir) {
        Some(at) => format!("The previous session did not close normally or could not finish writing its log; its last log entry is from {at}. If the computer crashed or lost power, the entries before it show what Recordbox was doing."),
        None => "The previous session did not close normally or could not finish writing its log.".to_owned(),
    });
    if warning.is_some() {
        // Reported once. This start marks its own session when its window opens.
        let _ = std::fs::remove_file(&marker);
        sync_folder(dir);
    }
    warning
}

/// Mark a running session in `dir`: written and synced, so a crash right after still finds it.
fn mark_session_started(dir: &Path) -> std::io::Result<()> {
    let mut file = File::create(dir.join(SESSION_MARKER))?;
    file.write_all(format!("{}\n", std::process::id()).as_bytes())?;
    file.sync_all()?;
    sync_folder(dir);
    Ok(())
}

/// Make a file's creation or removal in `dir` durable (Unix; Windows has no folder sync).
fn sync_folder(dir: &Path) {
    #[cfg(unix)]
    if let Ok(folder) = File::open(dir) {
        let _ = folder.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// The timestamp of the last complete entry in DIR/recordbox.log, read from its tail.
fn last_entry_time(dir: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 64 * 1024;
    const STAMP: usize = "2026-12-19 10:00:00.000 +0100".len();
    let mut file = File::open(dir.join(FILE)).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL)))
        .ok()?;
    let mut tail = Vec::new();
    file.take(TAIL).read_to_end(&mut tail).ok()?;
    let text = String::from_utf8_lossy(&tail);
    // The last line is complete only if the file ends with a newline.
    let complete = text.rfind('\n').map_or("", |end| &text[..end]);
    complete.lines().rev().find_map(|line| {
        let stamp = line.get(..STAMP)?;
        chrono::DateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.3f %z").ok()?;
        Some(stamp.to_owned())
    })
}

/// The window is about to open: mark the session, so that a crash from here on is reported
/// by the next start. `session_closed` clears it on every orderly exit: the end of `main`
/// (after the app is dropped), eframe's `on_exit` on macOS (whose Quit ends the process
/// without returning to `main`), the screenshot and idle-probe exits, the end of a Windows
/// session and a SIGTERM or SIGHUP (exit_request.rs). Not from `atexit`: by then the main
/// thread's thread-locals are gone, and the log's timestamp needs one.
pub fn session_started() {
    let Some(log) = LOG.get() else { return };
    let dir = log.lock().dir.clone();
    if let Err(error) = mark_session_started(&dir) {
        eprintln!("Could not mark the session in the app log folder: {error}");
    }
}

/// The window closed and recordbox is about to exit normally: say so and clear the marker.
pub fn session_closed() {
    if let Some(pending) = PENDING_LOG.get() {
        pending.finish(SYNC_INTERVAL);
    } else if let Some(mut log) = LOG.get().and_then(|log| log.try_lock_for(SYNC_INTERVAL)) {
        close_session(&mut log);
    }
}

/// Returns whether this call closed the session (an earlier orderly exit path may have).
fn close_session(log: &mut Log) -> bool {
    if log.closed {
        return false;
    }
    if !log.closing {
        log.closing = log.write("INFO", "recordbox closed normally");
    }
    if !log.closing || !log.sync_with(Instant::now(), File::sync_data) {
        // Keep the marker if storage failed. Another exit path may still retry.
        return false;
    }
    log.closed = true;
    let _ = std::fs::remove_file(log.dir.join(SESSION_MARKER));
    sync_folder(&log.dir);
    true
}

/// The log folder inside a data folder.
fn folder_in(data: &Path) -> PathBuf {
    data.join("logs")
}

/// The folder that holds recordbox.log, for **Help → Open the App Log Folder** and About
/// (#94): where this session opened its log, or where `init` opens it. That is the shared
/// data folder for every MP3 timeline: `--mp3-timeline rekordbox` moves the library into a
/// subfolder, not the log.
pub fn folder() -> PathBuf {
    LOG_DIR
        .get()
        .cloned()
        .unwrap_or_else(|| folder_in(&crate::db::shared_data_dir_for_inspection()))
}

/// Start the log in DATA/logs, record panics there and sample memory every minute. If the
/// folder cannot be opened, recordbox runs as before with stderr only.
pub fn init(data: &Path) {
    let log = match Log::open(&folder_in(data)) {
        Ok(log) => log,
        Err(error) => {
            eprintln!("Could not open the app log: {error}");
            return;
        }
    };
    // Read before this session writes anything: the last entry is the previous session's.
    let previous = begin_session(&log.dir);
    let dir = log.dir.clone();
    if LOG.set(Mutex::new(log)).is_err() {
        return;
    }
    let _ = LOG_DIR.set(dir);
    install_panic_hook();
    if let Some(warning) = previous {
        warn(warning);
    }
    let (send, receive) = bounded(INFO_LIMIT + 16);
    let started = std::thread::Builder::new().name("app-log".into()).spawn(move || {
        let (cpu, ram_bytes) = crate::stems::log_inventory();
        write_direct("INFO", system_summary(cpu.as_deref(), ram_bytes, crate::package_advice::windows_build()));
        write_direct("INFO", crate::memory_budget::startup_line());
        let mut next_sample = Instant::now();
        let mut next_sync = next_sample;
        #[cfg(windows)]
        let mut commit = CommitPressure::default();
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        let mut growth = AllocationGrowth::default();
        loop {
            let now = Instant::now();
            if now >= next_sample {
                write_direct("INFO", memory());
                if let Some(report) = crate::gl_debug::take_report() {
                    write_direct("WARN", report);
                }
                next_sample = now + MEMORY_INTERVAL;
            }
            if now >= next_sync {
                #[cfg(windows)]
                check_system_commit(&mut commit, &mut growth, now);
                #[cfg(target_os = "linux")]
                check_anonymous_growth(&mut growth, now);
                #[cfg(target_os = "macos")]
                check_footprint_growth(&mut growth, now);
                if let Some(mut log) = LOG.get().and_then(|log| log.try_lock_for(SYNC_INTERVAL)) {
                    let oversized = crate::audio::OVERSIZED_OUTPUT_BUFFERS.swap(0, Ordering::Relaxed);
                    if oversized != 0 {
                        log.write("WARN", &format!("Silenced {oversized} output buffer(s) that exceeded the reserved workspace or did not match the configured channel layout."));
                    }
                    if let Some(pending) = PENDING_LOG.get() { pending.report(&mut log); }
                    log.maintain(Instant::now(), File::sync_data);
                }
                next_sync = Instant::now() + SYNC_INTERVAL;
            }
            let until_sync = next_sync.saturating_duration_since(Instant::now());
            match receive.recv_timeout(until_sync) {
                Ok(request) => {
                    // A producer can only send after both globals have been installed.
                    if let (Some(log), Some(pending)) = (LOG.get(), PENDING_LOG.get()) {
                        pending.handle(&mut log.lock(), request);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
    match started {
        Ok(_) => {
            let _ = PENDING_LOG.set(PendingLog::new(send));
        }
        Err(error) => eprintln!("Could not start the app log: {error}"),
    }
}

/// Record a UI transition through the log worker without waiting for disk or space in the queue.
pub fn try_info(message: String) {
    if let Some(pending) = PENDING_LOG.get() {
        pending.send("INFO", message);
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

/// Warn before global pressure if this process alone has been accumulating private memory
/// fast enough to consume the remaining system commit soon. A single track or model load
/// must not trip this: require three consecutive rising samples and use the slowest rate.
#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
#[derive(Default)]
struct AllocationGrowth {
    last: Option<(Instant, usize)>,
    steps: [usize; 3],
    count: usize,
    warned: bool,
}

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
impl AllocationGrowth {
    fn observe(&mut self, now: Instant, private: usize, headroom: usize) -> bool {
        const MIB: usize = 1 << 20;
        let Some((previous_time, previous)) = self.last.replace((now, private)) else {
            return false;
        };
        let elapsed_ms = now.saturating_duration_since(previous_time).as_millis();
        if !(750..=2500).contains(&elapsed_ms) || private <= previous {
            self.count = 0;
            // A genuine drop (e.g. after releasing a model) is a new episode.
            if previous.saturating_sub(private) >= 128 * MIB {
                self.warned = false;
            }
            return false;
        }
        let rate =
            usize::try_from((private - previous) as u128 * 1000 / elapsed_ms).unwrap_or(usize::MAX);
        if rate < 16 * MIB {
            self.count = 0;
            return false;
        }
        self.steps[self.count % self.steps.len()] = rate;
        self.count = (self.count + 1).min(self.steps.len());
        // Once full, shift the two newest rates into the prior slots for the next sample.
        let conservative_rate = *self.steps.iter().min().unwrap_or(&0);
        let imminently_low =
            self.count == self.steps.len() && headroom <= conservative_rate.saturating_mul(90);
        if self.count == self.steps.len() {
            self.steps.rotate_left(1);
            self.count -= 1;
        }
        if imminently_low && !self.warned {
            self.warned = true;
            true
        } else {
            false
        }
    }
}

#[cfg(windows)]
fn check_system_commit(pressure: &mut CommitPressure, growth: &mut AllocationGrowth, now: Instant) {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };

    // SAFETY: The API fills this plain-data structure of the supplied size.
    let mut memory: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    let bytes = std::mem::size_of_val(&memory) as u32;
    if unsafe { K32GetPerformanceInfo(&mut memory, bytes) } == 0 {
        return;
    }
    let available_bytes = memory
        .CommitLimit
        .saturating_sub(memory.CommitTotal)
        .saturating_mul(memory.PageSize);
    let process = process_memory();
    // The memory panel (Preferences > Audio > Memory) shows these; read here, off the frame.
    crate::memory_budget::publish_sample(
        process.as_ref().map(|p| p.PrivateUsage as u64),
        crate::jobs::interactive_available_bytes(),
    );
    if let Some(process) = process {
        if growth.observe(now, process.PrivateUsage, available_bytes) {
            GROWTH_WARNING.store(true, Ordering::Relaxed);
            warn(format!(
                "Recordbox private memory is growing quickly · {} MiB private · {} MiB system commit available",
                process.PrivateUsage >> 20,
                available_bytes >> 20,
            ));
        }
    }
    if pressure.observe(memory.CommitTotal, memory.CommitLimit) {
        let remaining = memory.CommitLimit.saturating_sub(memory.CommitTotal);
        let available_mib = remaining.saturating_mul(memory.PageSize) >> 20;
        COMMIT_WARNING.store(true, Ordering::Relaxed);
        warn(format!(
            "Windows system commit is nearly full · {available_mib} MiB available"
        ));
    }
}

#[cfg(windows)]
pub fn take_commit_warning() -> bool {
    COMMIT_WARNING.swap(false, Ordering::Relaxed)
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn take_growth_warning() -> bool {
    GROWTH_WARNING.swap(false, Ordering::Relaxed)
}

// File-backed library pages can grow during ordinary browsing. Count only
// anonymous resident memory and compare with the tightest cgroup or host limit.
#[cfg(any(target_os = "linux", test))]
fn anonymous_bytes(status: &str) -> Option<usize> {
    let mut fields = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"))?
        .split_whitespace();
    let kib = fields.next()?.parse::<usize>().ok()?;
    if fields.next()? != "kB" {
        return None;
    }
    kib.checked_mul(1024)
}

#[cfg(target_os = "linux")]
fn check_anonymous_growth(growth: &mut AllocationGrowth, now: Instant) {
    let bytes = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| anonymous_bytes(&s));
    let available = crate::jobs::linux_available_bytes();
    // The memory panel (Preferences > Audio > Memory) shows these; read here, off the frame.
    crate::memory_budget::publish_sample(bytes.map(|b| b as u64), available);
    let (Some(bytes), Some(available)) = (bytes, available) else {
        return;
    };
    if growth.observe(now, bytes, usize::try_from(available).unwrap_or(usize::MAX)) {
        GROWTH_WARNING.store(true, Ordering::Relaxed);
        warn(format!(
            "Recordbox anonymous memory is growing quickly · {} MiB resident · {} MiB available",
            bytes >> 20,
            available >> 20
        ));
    }
}

/// macOS: the process's physical footprint, the figure Activity Monitor's Memory column shows:
/// dirty and compressed memory this process is charged for, not file cache it can lose.
#[cfg(target_os = "macos")]
fn phys_footprint() -> Option<usize> {
    // SAFETY: rusage_info_v2 is plain data, and proc_pid_rusage fills the RUSAGE_INFO_V2 layout
    // it is given for this process (the binding types the buffer as `*mut rusage_info_t`).
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let read = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast::<libc::rusage_info_t>(),
        )
    };
    if read != 0 {
        return None;
    }
    usize::try_from(info.ri_phys_footprint).ok()
}

/// The same rising-growth warning as Windows and Linux, against what an interactive load may
/// count on (#110).
#[cfg(target_os = "macos")]
fn check_footprint_growth(growth: &mut AllocationGrowth, now: Instant) {
    let bytes = phys_footprint();
    let available = crate::jobs::interactive_available_bytes();
    // The memory panel (Preferences > Audio > Memory) shows these; read here, off the frame.
    crate::memory_budget::publish_sample(bytes.map(|b| b as u64), available);
    let (Some(bytes), Some(available)) = (bytes, available) else {
        return;
    };
    if growth.observe(now, bytes, usize::try_from(available).unwrap_or(usize::MAX)) {
        GROWTH_WARNING.store(true, Ordering::Relaxed);
        warn(format!(
            "Recordbox memory is growing quickly · {} MiB footprint · {} MiB available",
            bytes >> 20,
            available >> 20
        ));
    }
}

#[test]
fn linux_growth_ignores_file_cache_and_rejects_missing_or_unbounded_counts() {
    assert_eq!(
        anonymous_bytes("VmRSS: 888 kB\nRssAnon:\t20 kB\nRssFile: 868 kB"),
        Some(20 * 1024)
    );
    assert_eq!(anonymous_bytes("VmRSS: 2000 kB"), None);
    assert_eq!(anonymous_bytes("RssAnon: 1 MB"), None);
    assert_eq!(
        anonymous_bytes(&format!("RssAnon: {} kB", usize::MAX)),
        None
    );
}

fn system_summary(cpu: Option<&str>, memory: Option<u64>, build: Option<u32>) -> String {
    let processor = cpu
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(std::env::consts::ARCH);
    let ram = memory
        .filter(|&n| n != 0)
        .map_or_else(|| "unknown".to_owned(), |n| format!("{} MiB", n >> 20));
    let mut line = format!(
        "system: CPU {} · usable RAM {ram}",
        processor.replace(['\n', '\r'], " ")
    );
    if let Some(number) = build {
        line.push_str(&format!(" · Windows build {number}"));
    }
    line
}

fn source_revision(value: Option<&str>) -> &str {
    value
        .filter(|sha| sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or("unknown")
}

#[test]
fn diagnostic_inventory_handles_missing_values_without_fabricating_a_revision() {
    let sha = "1234567890abcdef1234567890abcdef12345678";
    assert_eq!(source_revision(Some(sha)), sha);
    assert_eq!(source_revision(Some("private path")), "unknown");
    assert_eq!(source_revision(None), "unknown");
    let line = system_summary(Some("Test\nCPU"), Some(16_u64 << 30), Some(26000));
    assert_eq!(
        line,
        "system: CPU Test CPU · usable RAM 16384 MiB · Windows build 26000"
    );
    assert!(system_summary(None, None, None).ends_with("usable RAM unknown"));
}

/// Session version, system, build features and option names.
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
        "recordbox {} started · {} {} · {} threads · features [{}] · options [{}] · source {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::thread::available_parallelism().map_or(0, |threads| threads.get()),
        features.join(", "),
        options.join(" "),
        source_revision(option_env!("GITHUB_SHA"))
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

/// During normal operation only the worker touches the file. A busy drive
/// must not hold up a redraw, controller input or a renderer error callback.
fn write_line(level: &'static str, message: impl std::fmt::Display) {
    if let Some(pending) = PENDING_LOG.get() {
        pending.send(level, message.to_string());
    } else {
        write_direct(level, message);
    }
}

// Before the worker starts, and for potentially fatal panics that may end
// the process before a queued entry can be synced. Never used by audio.
fn write_direct(level: &str, message: impl std::fmt::Display) {
    let Some(log) = LOG.get() else { return };
    let Some(mut log) = log.try_lock_for(Duration::from_secs(1)) else {
        return;
    };
    log.write(level, &message.to_string());
}

// Controller errors must unwind routing/deck locks before any diagnostic I/O.
thread_local! {
    static CONTROLLER_PANIC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn catch_controller_panic(work: impl FnOnce()) -> bool {
    let previous = CONTROLLER_PANIC.replace(true);
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err();
    CONTROLLER_PANIC.set(previous);
    failed
}

/// Run one interface frame and keep a panic inside it (#130). The hook still logs the
/// message and backtrace: the interface thread is not real time.
pub(crate) fn catch_ui_panic(work: impl FnOnce()) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err()
}

fn in_controller_handler() -> bool {
    CONTROLLER_PANIC
        .try_with(std::cell::Cell::get)
        .unwrap_or(false)
}

/// At most one full panic backtrace per interval; repeats get one line each.
const PANIC_TRACE_INTERVAL_MS: u64 = 10_000;
/// When the last full backtrace was logged (ms since the process started, +1; 0 = never).
static LAST_PANIC_TRACE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn process_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Whether a full backtrace is due at `now_ms`, claiming the slot if so.
fn trace_due(last: &std::sync::atomic::AtomicU64, now_ms: u64, interval_ms: u64) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let stamp = now_ms.saturating_add(1);
    let previous = last.load(Relaxed);
    if previous != 0 && stamp.saturating_sub(previous) < interval_ms {
        return false;
    }
    last.compare_exchange(previous, stamp, Relaxed, Relaxed)
        .is_ok()
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if crate::audio::in_output_callback() || in_controller_handler() {
            // The containing handler reports this after unwind. Do not format,
            // symbolize, lock the log, perform I/O or call the default hook here.
            return;
        }
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        // A frame that panics every frame must not symbolise and sync a full backtrace
        // each time (#130): one per interval, then one line per panic.
        if trace_due(&LAST_PANIC_TRACE_MS, process_ms(), PANIC_TRACE_INTERVAL_MS) {
            write_direct(
                "ERROR",
                format!(
                    "panic on thread {name}: {info}\n{}",
                    std::backtrace::Backtrace::force_capture()
                ),
            );
        } else {
            write_direct(
                "ERROR",
                format!(
                    "panic on thread {name}: {info} (backtrace logged in the last {} s)",
                    PANIC_TRACE_INTERVAL_MS / 1000
                ),
            );
        }
        previous(info);
    }));
}

/// This process's memory, for the samples that show growth over a session (#97).
#[cfg(windows)]
fn process_memory() -> Option<windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS_EX>
{
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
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
    (read != 0).then_some(counters)
}

#[cfg(windows)]
fn memory() -> String {
    const MB: usize = 1 << 20;
    let Some(counters) = process_memory() else {
        return "memory: unavailable".into();
    };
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
    format!(
        "memory: resident {} · anonymous {}",
        field("VmRSS:"),
        field("RssAnon:")
    )
}

#[cfg(target_os = "macos")]
fn memory() -> String {
    // SAFETY: getrusage only fills the struct it is given.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let peak = if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
        Some(usage.ru_maxrss >> 20)
    } else {
        None
    };
    match (phys_footprint(), peak) {
        // macOS counts ru_maxrss in bytes.
        (Some(footprint), Some(peak)) => format!(
            "memory: footprint {} MB · peak resident {peak} MB",
            footprint >> 20
        ),
        (Some(footprint), None) => format!("memory: footprint {} MB", footprint >> 20),
        (None, Some(peak)) => format!("memory: peak resident {peak} MB"),
        (None, None) => "memory: unavailable".into(),
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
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
    fn a_panic_every_frame_logs_one_full_backtrace_per_interval() {
        // Review of #258: a UI frame that panics every frame symbolised and synced a full
        // backtrace each time.
        let last = std::sync::atomic::AtomicU64::new(0);
        assert!(
            trace_due(&last, 5, 10_000),
            "the first panic gets its backtrace"
        );
        let repeats = (1..600)
            .filter(|frame| trace_due(&last, 5 + frame * 16, 10_000))
            .count();
        assert_eq!(
            repeats, 0,
            "frames within the interval logged {repeats} more backtraces"
        );
        assert!(
            trace_due(&last, 10_006, 10_000),
            "the next interval gets one again"
        );
        assert!(!trace_due(&last, 10_020, 10_000));
    }

    #[test]
    fn controller_hook_path_is_light_only_inside_the_containing_scope() {
        assert!(!in_controller_handler());
        assert!(catch_controller_panic(|| {
            assert!(in_controller_handler());
            assert!(!catch_controller_panic(|| assert!(in_controller_handler())));
            assert!(in_controller_handler());
            panic!("injected fault");
        }));
        assert!(!in_controller_handler());
    }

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
        assert!(
            current.ends_with(" WARN second\n") && !current.contains("first"),
            "{current}"
        );
        for _ in 0..6 {
            log.size = MAX_BYTES;
            log.write("INFO", "again");
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "recordbox.1.log",
                "recordbox.2.log",
                "recordbox.3.log",
                "recordbox.4.log",
                "recordbox.log"
            ]
        );
    }

    #[test]
    fn writes_rotate_before_crossing_the_limit_and_bound_utf8_messages() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        let prefill = MAX_BYTES - 1;
        log.file.set_len(prefill).unwrap();
        log.size = prefill;

        log.write("INFO", &format!("test {}", "🎵".repeat(MAX_MESSAGE_BYTES)));
        assert_eq!(
            std::fs::metadata(dir.path().join(Log::name(1)))
                .unwrap()
                .len(),
            prefill
        );
        let line = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(line.ends_with(" [truncated]\n"));
        assert_eq!(
            line.matches('🎵').count(),
            (MAX_MESSAGE_BYTES - "test ".len()) / '🎵'.len_utf8()
        );
        assert_eq!(log.size, line.len() as u64);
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
        log.write("INFO", "also dropped");
        assert_eq!(log.dropped, 2);
        assert_eq!(log.size, MAX_BYTES);
        assert!(std::fs::read_to_string(dir.path().join(FILE))
            .unwrap()
            .ends_with(" INFO first\n"));

        std::fs::remove_dir(conflict).unwrap();
        log.write("WARN", "second");
        assert_eq!(log.dropped, 0);
        let current = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(current.contains("WARN App log recovered after dropping 2 entries\n"));
        assert!(current.ends_with(" WARN second\n"));
        assert!(std::fs::read_to_string(dir.path().join(Log::name(1)))
            .unwrap()
            .ends_with(" INFO first\n"));
    }

    fn fail_sync(_: &File) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    }

    #[test]
    fn idle_worker_retries_failed_sync_and_records_one_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        assert!(log.write("INFO", "before storage trouble"));
        let now = Instant::now();
        log.maintain(now, fail_sync);
        assert!(log.dirty);
        assert_eq!(log.sync_failure.as_ref().unwrap().attempts, 1);
        log.maintain(now + SYNC_INTERVAL / 2, |_| {
            panic!("sync retried before its next interval")
        });
        assert_eq!(log.sync_failure.as_ref().unwrap().attempts, 1);

        log.maintain(now + SYNC_INTERVAL, fail_sync);
        assert!(log.dirty);
        assert_eq!(log.sync_failure.as_ref().unwrap().attempts, 2);

        log.maintain(now + SYNC_INTERVAL * 2, File::sync_data);
        assert!(log.sync_failure.is_none());
        assert!(
            log.dirty,
            "the newly appended notice is flushed on the next worker tick"
        );
        log.maintain(now + SYNC_INTERVAL * 3, File::sync_data);
        assert!(!log.dirty);
        log.maintain(now + SYNC_INTERVAL * 4, |_| {
            panic!("a clean log must not sync")
        });
        let contents = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(contents.contains("INFO before storage trouble"));
        assert_eq!(contents.matches("App log sync recovered after 2 failed sync attempts (first error: PermissionDenied)").count(), 1);
    }

    #[test]
    fn failed_sync_throttles_warnings_and_blocks_rotation_until_clean() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        assert!(log.write("INFO", "original entry"));
        // Hold a simulated time on the failure interval even on a slow CI runner.
        let now = Instant::now() + Duration::from_secs(60);
        log.maintain(now, fail_sync);
        assert!(log.write("WARN", "first warning during outage"));
        assert!(log.write("ERROR", "second warning during outage"));
        assert!(log.dirty);
        assert_eq!(log.sync_failure.as_ref().unwrap().attempts, 1);
        assert!(log.rotate().is_err());
        assert!(!dir.path().join(Log::name(1)).exists());

        log.maintain(now + SYNC_INTERVAL, File::sync_data);
        let contents = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(contents.contains("original entry"));
        assert!(contents.contains("second warning during outage"));
        assert_eq!(
            contents
                .matches("App log sync recovered after 1 failed sync attempt (")
                .count(),
            1
        );
    }

    #[test]
    fn recovery_notice_waits_for_room_without_overrunning_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        assert!(log.write("INFO", "in the old file"));
        log.file.set_len(MAX_BYTES).unwrap();
        log.size = MAX_BYTES;
        let conflict = dir.path().join(Log::name(KEEP - 1));
        std::fs::create_dir(&conflict).unwrap();

        let now = Instant::now();
        log.maintain(now, fail_sync);
        log.maintain(now + SYNC_INTERVAL, File::sync_data);
        assert!(!log.dirty);
        assert!(
            log.sync_failure.is_some(),
            "a failed rotation must not lose the pending notice"
        );
        assert_eq!(
            std::fs::metadata(dir.path().join(FILE)).unwrap().len(),
            MAX_BYTES
        );

        std::fs::remove_dir(conflict).unwrap();
        log.maintain(now + SYNC_INTERVAL * 2, File::sync_data);
        log.maintain(now + SYNC_INTERVAL * 3, File::sync_data);
        assert!(log.sync_failure.is_none());
        assert!(!log.dirty);
        assert_eq!(
            std::fs::metadata(dir.path().join(Log::name(1)))
                .unwrap()
                .len(),
            MAX_BYTES
        );
        let contents = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(
            contents
                .matches("App log sync recovered after 1 failed sync attempt (")
                .count(),
            1
        );
    }

    #[test]
    fn full_info_queue_is_counted_without_blocking_or_repeating_the_report() {
        let (tx, rx) = bounded(1);
        let pending = PendingLog::new(tx);
        pending.send("INFO", "first".to_owned());
        pending.send("INFO", "missed one".to_owned());
        pending.send("INFO", "missed two".to_owned());
        assert!(
            matches!(rx.try_recv(), Ok(LogRequest::Line("INFO", message)) if message == "first")
        );
        assert!(rx.try_recv().is_err());

        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        pending.report(&mut log);
        pending.report(&mut log);
        let contents = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(
            contents
                .matches("queue was full; dropped 2 diagnostic entries")
                .count(),
            1
        );
        assert!(!log.dirty, "the overflow warning is synced");
    }

    #[test]
    fn queue_loss_is_retried_after_rotation_unblocks_and_payloads_remain_bounded() {
        let (tx, rx) = bounded(1);
        let pending = PendingLog::new(tx);
        pending.send("INFO", "🎵".repeat(MAX_MESSAGE_BYTES));
        pending.send("INFO", "missed".into());
        let LogRequest::Line("INFO", message) = rx.try_recv().unwrap() else {
            panic!("expected a log entry")
        };
        assert!(message.len() <= MAX_MESSAGE_BYTES && message.ends_with(" [truncated]"));

        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        log.size = MAX_BYTES;
        let conflict = dir.path().join(Log::name(KEEP - 1));
        std::fs::create_dir(&conflict).unwrap();
        pending.report(&mut log);
        assert_eq!(pending.lost.load(Ordering::Relaxed), 1);

        std::fs::remove_dir(conflict).unwrap();
        pending.report(&mut log);
        assert_eq!(pending.lost.load(Ordering::Relaxed), 0);
        let contents = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(contents.contains("queue was full; dropped 1 diagnostic entry"));
    }

    #[test]
    fn concurrent_diagnostics_cannot_take_warning_slots_and_drain_restores_capacity() {
        let (tx, rx) = bounded(INFO_LIMIT + 16);
        let pending = PendingLog::new(tx);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..INFO_LIMIT {
                        pending.send("INFO", "meter".into());
                    }
                });
            }
        });
        assert_eq!(rx.len(), INFO_LIMIT);
        assert_eq!(
            pending.lost.load(Ordering::Relaxed),
            (7 * INFO_LIMIT) as u64
        );
        for _ in 0..16 {
            pending.send("WARN", "device".into());
        }
        assert!(rx.is_full());
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        for line in rx.try_iter() {
            pending.handle(&mut log, line);
        }
        assert_eq!(pending.info.load(Ordering::Relaxed), 0);
        pending.send("INFO", "recovered".into());
        assert_eq!(rx.len(), 1);
    }

    #[test]
    fn queued_warnings_survive_an_info_burst_and_close_drains_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        mark_session_started(dir.path()).unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        let (tx, rx) = bounded(INFO_LIMIT + 2);
        let pending = PendingLog::new(tx);
        for n in 0..INFO_LIMIT {
            pending.send("INFO", format!("FX setting {n}"));
        }
        pending.send("INFO", "overflow".into());
        pending.send("ERROR", "audio output lost".into());
        // No writer has run yet. Closing must wait for the ERROR and the loss report.
        std::thread::scope(|scope| {
            let finish = scope.spawn(|| pending.finish(Duration::from_secs(5)));
            for _ in 0..INFO_LIMIT + 2 {
                let request = rx.recv_timeout(Duration::from_secs(5)).unwrap();
                pending.handle(&mut log, request);
            }
            finish.join().unwrap();
        });
        assert!(log.closed && !log.dirty);
        assert!(!dir.path().join(SESSION_MARKER).exists());
        assert!(!log.write("INFO", "late diagnostic"));
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(text.contains("INFO FX setting 63"));
        assert!(!text.contains("overflow"));
        assert!(text.contains("ERROR audio output lost"));
        assert!(text.contains("queue was full; dropped 1 diagnostic entry"));
        assert!(text.ends_with(" INFO recordbox closed normally\n"));
    }

    #[test]
    fn a_failed_final_sync_keeps_the_session_marker_for_recovery() {
        let dir = tempfile::tempdir().unwrap();
        mark_session_started(dir.path()).unwrap();
        let mut log = Log::open(dir.path()).unwrap();
        log.dirty = true;
        assert!(!log.sync_with(Instant::now(), |_| Err(std::io::ErrorKind::Other.into())));
        assert!(!close_session(&mut log));
        assert!(dir.path().join(SESSION_MARKER).exists());
        log.last_sync_attempt = Instant::now() - SYNC_INTERVAL;
        assert!(close_session(&mut log));
        assert!(!dir.path().join(SESSION_MARKER).exists());
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert_eq!(text.matches("recordbox closed normally").count(), 1);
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
    fn detects_sustained_private_growth_but_not_a_load_spike_or_large_headroom() {
        let mut growth = AllocationGrowth::default();
        let start = Instant::now();
        let sample =
            |state: &mut AllocationGrowth, seconds, private_mib: usize, free_mib: usize| {
                state.observe(
                    start + Duration::from_secs(seconds),
                    private_mib << 20,
                    free_mib << 20,
                )
            };
        assert!(!sample(&mut growth, 0, 512, 2000));
        assert!(!sample(&mut growth, 1, 1024, 2000));
        assert!(!sample(&mut growth, 2, 1024, 2000));
        assert!(!sample(&mut growth, 3, 1056, 9000));
        assert!(!sample(&mut growth, 4, 1088, 9000));
        assert!(!sample(&mut growth, 5, 1120, 9000));
        assert!(sample(&mut growth, 6, 1152, 2000));
        assert!(!sample(&mut growth, 7, 1184, 2000));
        assert!(!sample(&mut growth, 8, 960, 2000));
        assert!(!sample(&mut growth, 9, 992, 2000));
        assert!(!sample(&mut growth, 10, 1024, 2000));
        assert!(sample(&mut growth, 11, 1056, 2000));
    }

    #[test]
    fn a_start_after_a_crash_names_the_last_entry_and_a_clean_close_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            begin_session(dir.path()),
            None,
            "the first start has nothing to report"
        );
        assert!(
            !dir.path().join(SESSION_MARKER).exists(),
            "no marker until the window opens"
        );
        mark_session_started(dir.path()).unwrap();
        assert!(dir.path().join(SESSION_MARKER).exists());
        let mut log = Log::open(dir.path()).unwrap();
        log.write("INFO", "deck load: track 7");
        log.write("INFO", "Beat FX 1: ECHO on");
        let last = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        let stamp = last.lines().last().unwrap()[..29].to_owned();
        // The process ends here without closing, as in a power cut.
        let warning = begin_session(dir.path()).expect("the unclosed session is reported");
        assert!(warning.contains("did not close normally"), "{warning}");
        assert!(
            warning.contains(&stamp),
            "{warning} names the last entry {stamp}"
        );
        assert!(
            !dir.path().join(SESSION_MARKER).exists(),
            "reported once, then cleared"
        );
        assert_eq!(
            begin_session(dir.path()),
            None,
            "an exit before the window opens is not a crash"
        );

        mark_session_started(dir.path()).unwrap();
        assert!(close_session(&mut log));
        assert!(
            !close_session(&mut log),
            "a second orderly exit path writes nothing more"
        );
        assert!(!dir.path().join(SESSION_MARKER).exists());
        let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(
            text.ends_with(" INFO recordbox closed normally\n"),
            "{text}"
        );
        assert_eq!(text.matches("closed normally").count(), 1);
        assert_eq!(
            begin_session(dir.path()),
            None,
            "a clean close leaves nothing to report"
        );
    }

    #[test]
    fn the_last_entry_is_found_in_the_tail_of_a_large_log_and_partial_lines_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(last_entry_time(dir.path()), None);
        let mut text = String::new();
        for i in 0..20_000 {
            text.push_str(&format!(
                "2026-12-19 10:{:02}:{:02}.000 +0100 INFO line {i}\n",
                (i / 60) % 60,
                i % 60
            ));
        }
        text.push_str(
            "2026-12-19 11:59:59.123 +0100 INFO the last whole line\n2026-12-19 12:00:00.0",
        );
        std::fs::write(dir.path().join(FILE), text).unwrap();
        assert_eq!(
            last_entry_time(dir.path()).as_deref(),
            Some("2026-12-19 11:59:59.123 +0100")
        );
        std::fs::write(dir.path().join(FILE), "not a log line\n").unwrap();
        assert_eq!(last_entry_time(dir.path()), None);
    }

    #[test]
    fn memory_samples_name_their_numbers() {
        assert!(memory().starts_with("memory: "));
    }

    #[test]
    fn the_log_folder_users_open_is_where_the_log_is_written_with_either_mp3_timeline() {
        // #94: Help → Open the App Log Folder opened the collection folder. The opt-in
        // rekordbox MP3 timeline keeps its library in a subfolder, while the log stays in the
        // shared data folder, so the menu opened an empty folder. The timeline is chosen once
        // per process, so the rekordbox side runs in a child.
        const CHILD: &str = "RECORDBOX_TEST_APPLOG_TIMELINE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            crate::audio::Mp3Timeline::Rekordbox.initialize();
            let root = PathBuf::from(std::env::var_os("PREPDECK_DATA").unwrap());
            // What main passes to init.
            let written = Log::open(&folder_in(&crate::db::shared_data_dir()))
                .unwrap()
                .dir;
            assert_eq!(written, root.join("logs"));
            assert_eq!(folder(), written);
            assert!(written.join(FILE).exists());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "applog::tests::the_log_folder_users_open_is_where_the_log_is_written_with_either_mp3_timeline",
                "--nocapture",
            ])
            .env("PREPDECK_DATA", dir.path())
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
