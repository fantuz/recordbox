//! Background work: analysis workers, file import, player loading and device export.

use crate::analysis::{analyze_file_bounded, AnalysisResult, AnalysisSettings};
use crate::audio::{decode_for_deck, Decoded};
use crate::model::Track;
use crossbeam_channel::{bounded, unbounded, Receiver, Sender, TryRecvError};
use eframe::egui;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

mod background_priority;
mod compute_pool;
#[cfg(any(test, target_os = "macos", feature = "directml"))]
pub(crate) use background_priority::{compute_origin, enter_compute};
pub(crate) use background_priority::{
    deck_compute, lower_background_priority, lower_compute_priority,
};
#[cfg(all(any(test, feature = "directml"), any(windows, target_os = "linux")))]
pub(crate) use compute_pool::compute_pool;
pub(crate) use compute_pool::{compute_pool_summary, init_compute_pool, lower_candle_workers_once};

pub struct AnalysisJob {
    pub track_id: i64,
    pub path: String,
    pub settings: AnalysisSettings,
    pub(crate) key_only: Option<KeyTiming>,
    pub duration: f64,
    pub sample_rate: u32,
}

#[derive(Clone)]
pub(crate) struct KeyTiming {
    pub grid: Option<Arc<crate::model::BeatGrid>>,
    pub bpm: f64,
    pub submitted: std::time::SystemTime,
    pub source: Arc<std::sync::OnceLock<(u64, std::time::SystemTime)>>,
}

impl KeyTiming {
    /// Stat removable media on the worker. A retry with a larger memory
    /// reservation must still use the same source as the first attempt.
    pub(crate) fn begin(&self, path: &str) -> anyhow::Result<()> {
        let stamp = crate::analysis::audio_identity(path)
            .ok_or_else(|| anyhow::anyhow!("Cannot identify the source audio"))?;
        anyhow::ensure!(
            stamp.1 <= self.submitted && *self.source.get_or_init(|| stamp) == stamp,
            "The audio file changed after key analysis was queued"
        );
        Ok(())
    }

    pub(crate) fn saved(&self) -> Option<(&crate::model::BeatGrid, f64)> {
        self.grid.as_deref().map(|g| (g, self.bpm))
    }
}

impl AnalysisJob {
    fn reservation(&self, budget: u64) -> u64 {
        if self.duration.is_finite() && self.duration > 0.0 {
            // Imported durations may be rounded; allow a little extra before
            // falling back to a second decode with the whole batch budget.
            self.settings
                .estimated_batch_bytes(self.duration * 1.05 + 2.0, self.sample_rate)
                .min(budget)
        } else {
            budget
        }
    }
}

#[derive(Default)]
struct AnalysisQueue {
    jobs: VecDeque<AnalysisJob>,
    active: usize,
    reserved: u64,
    budget: u64,
    cancel: Arc<AtomicBool>,
    playback_active: bool,
}

// Two completed results and one admitted/retrying save. Include allocated
// capacity, not only length. Producers blocked on this channel retain their
// normal working-memory reservation.
const MAX_ANALYSIS_RESULT_BYTES: usize = 32 * 1024 * 1024;

pub(crate) type AnalysisOutcome = (i64, Result<PreparedAnalysis, String>);

pub(crate) enum AnalysisData {
    Track {
        result: AnalysisResult,
        preview: Vec<u8>,
    },
    Key(i32),
}

pub(crate) struct PreparedAnalysis {
    pub(crate) data: AnalysisData,
    source: Option<AnalysisSource>,
}

struct AnalysisSource {
    path: String,
    identity: Option<(u64, std::time::SystemTime)>,
    generation: Arc<AtomicUsize>,
    submitted: usize,
}

impl PreparedAnalysis {
    pub(crate) fn new(result: AnalysisResult) -> Self {
        // The catalog table expects the original eight linear level bytes per
        // column; Waveform::preview_bytes encodes a different display format.
        let preview = result
            .wave
            .columns(400)
            .iter()
            .flat_map(|col| col.iter().copied())
            .collect();
        Self {
            data: AnalysisData::Track { result, preview },
            source: None,
        }
    }

    fn handoff_bytes(&self) -> usize {
        let mut bytes = std::mem::size_of::<Self>()
            .saturating_add(self.source.as_ref().map_or(0, |s| s.path.capacity()));
        if let AnalysisData::Track { result, preview } = &self.data {
            bytes = bytes
                .saturating_add(result.wave.frames.capacity().saturating_mul(8))
                .saturating_add(preview.capacity())
                .saturating_add(result.vocal.as_ref().map_or(0, Vec::capacity))
                .saturating_add(result.grid.as_ref().map_or(0, |grid| {
                    grid.anchors
                        .capacity()
                        .saturating_mul(std::mem::size_of::<crate::model::GridAnchor>())
                }));
        }
        bytes
    }

    fn bounded_result(self, limit: usize) -> anyhow::Result<Self> {
        anyhow::ensure!(
            self.handoff_bytes() <= limit,
            "Analysis result exceeds the save buffer limit"
        );
        Ok(self)
    }

    pub(crate) fn was_stopped(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.generation.load(Ordering::Acquire) != source.submitted)
    }

    pub(crate) fn source_path(&self) -> Option<&str> {
        self.source.as_ref().map(|source| source.path.as_str())
    }

    pub(crate) fn source_identity(&self) -> Option<(u64, std::time::SystemTime)> {
        self.source.as_ref().and_then(|source| source.identity)
    }

    pub(crate) fn with_source(
        mut self,
        path: String,
        identity: Option<(u64, std::time::SystemTime)>,
        generation: Arc<AtomicUsize>,
        submitted: usize,
    ) -> Self {
        self.source = Some(AnalysisSource {
            path,
            identity,
            generation,
            submitted,
        });
        self
    }
}

struct Batch {
    workers: rayon::ThreadPool,
    queue: Mutex<AnalysisQueue>,
    results: Sender<AnalysisOutcome>,
    pending: Arc<AtomicUsize>,
    save_generation: Arc<AtomicUsize>,
    ctx: egui::Context,
}

impl Batch {
    fn schedule(self: &Arc<Self>) {
        // Only start work that fits. Never block a Rayon thread waiting for a
        // reservation: that thread may be needed for a running track's DSP.
        let mut q = self.queue.lock();
        let workers = self.workers.current_num_threads();
        let limit = if q.playback_active {
            workers.min(2)
        } else {
            workers
        };
        // During playback, each new job stays on one worker instead of enlisting the pool for DSP passes.
        let parallel = !q.playback_active;
        while q.active < limit {
            let Some(job) = q.jobs.front() else { break };
            let bytes = job.reservation(q.budget);
            if bytes > q.budget - q.reserved {
                break;
            }
            let job = q.jobs.pop_front().unwrap();
            q.active += 1;
            q.reserved += bytes;
            let cancel = Arc::clone(&q.cancel);
            let batch = Arc::clone(self);
            let save_generation = self.save_generation.load(Ordering::Relaxed);
            self.workers
                .spawn_fifo(move || batch.run(job, bytes, cancel, parallel, save_generation));
        }
    }

    fn run(
        self: &Arc<Self>,
        mut job: AnalysisJob,
        bytes: u64,
        cancel: Arc<AtomicBool>,
        parallel: bool,
        save_generation: usize,
    ) {
        let stopped = || cancel.load(Ordering::Relaxed);
        // Capture precise identity before decoding. Re-stat on the save worker,
        // before opening its transaction, including after a busy retry.
        let identity = if job.key_only.is_none() && !stopped() {
            crate::analysis::audio_identity(&job.path)
        } else {
            None
        };
        let result = std::panic::catch_unwind(|| match &job.key_only {
            Some(timing) => {
                anyhow::ensure!(!stopped(), "stopped");
                timing.begin(&job.path)?;
                crate::analysis::analyze_key_bounded(
                    &job.path,
                    &job.settings,
                    bytes,
                    stopped,
                    timing.saved(),
                )
                .map(|key| PreparedAnalysis {
                    data: AnalysisData::Key(key),
                    source: None,
                })
            }
            None => analyze_file_bounded(&job.path, &job.settings, bytes, parallel, stopped)
                .map(PreparedAnalysis::new),
        })
        .unwrap_or_else(|_| Err(anyhow::anyhow!("track analysis panicked")));

        if result
            .as_ref()
            .is_err_and(|e| e.is::<crate::analysis::AnalysisMemoryLimit>())
        {
            let mut q = self.queue.lock();
            if !stopped() && bytes < q.budget {
                // The actual track outgrew its library hint. Retry once alone;
                // the decoder already dropped its PCM on returning the error.
                job.duration = 0.0;
                q.jobs.push_front(job);
                q.reserved -= bytes;
                q.active -= 1;
                drop(q);
                self.schedule();
                return;
            }
        }

        let outcome = if stopped() {
            Err("stopped".into())
        } else {
            result
                .map(|prepared| {
                    prepared.with_source(
                        job.path,
                        identity,
                        self.save_generation.clone(),
                        save_generation,
                    )
                })
                .and_then(|prepared| prepared.bounded_result(MAX_ANALYSIS_RESULT_BYTES))
                .map_err(|error| error.to_string())
        };
        // Retain the reservation until the bounded UI channel accepts the result.
        // This also bounds completed waveforms when the UI isn't draining them.
        self.ctx.request_repaint();
        let _ = self.results.send((job.track_id, outcome));
        {
            let mut q = self.queue.lock();
            q.active -= 1;
            q.reserved -= bytes;
            self.pending.fetch_sub(1, Ordering::Release);
        }
        self.ctx.request_repaint();
        self.schedule();
    }
}

pub struct AnalysisPool {
    batch: Arc<Batch>,
    results: Receiver<AnalysisOutcome>,
    stopped: Mutex<VecDeque<i64>>,
    pub pending: Arc<AtomicUsize>,
    pub available_cpus: usize,
    pub(crate) automatic_limit: usize,
    desired_workers: usize,
    playback_active: bool,
}

fn analysis_threads(requested: usize, available: usize) -> usize {
    let limit = available.clamp(1, 12);
    if requested == 0 {
        available.saturating_sub(1).clamp(1, limit)
    } else {
        requested.min(limit)
    }
}

/// Size Automatic for a typical four-minute, 48 kHz analysis job. Actual jobs still
/// reserve their measured duration/rate and share the batch's live memory ceiling.
pub(crate) fn automatic_workers(cpus: usize, analysis_bytes: u64) -> usize {
    let per_track = crate::analysis::estimated_working_bytes(240.0, 48_000);
    let memory_limit = usize::try_from(analysis_bytes / per_track)
        .unwrap_or(usize::MAX)
        .max(1);
    analysis_threads(0, cpus).min(memory_limit)
}

fn build_workers(count: usize) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(count)
        .thread_name(|i| format!("rb-analysis-{i}"))
        .start_handler(|_| lower_compute_priority())
        .build()
        .expect("start analysis workers")
}

#[cfg(windows)]
fn batch_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // Windows can exhaust its commit limit even with physical RAM available.
    (unsafe { GlobalMemoryStatusEx(&mut mem) } != 0)
        .then(|| mem.ullAvailPhys.min(mem.ullAvailPageFile) / 2)
}

#[cfg(target_os = "linux")]
fn batch_memory_bytes() -> Option<u64> {
    linux_available_bytes().map(|bytes| bytes / 2)
}

#[cfg(target_os = "linux")]
pub(crate) fn linux_available_bytes() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let available = info
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemAvailable:")?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })?
        .saturating_mul(1024);
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let headroom = linux_headroom(std::path::Path::new("/sys/fs/cgroup"), &groups, available);
    Some(headroom)
}

/// A service or an ancestor slice can have less headroom than the host.
/// Compare each memory.current with its own memory.max (siblings count). cgroup v1 and hybrid
/// hierarchies are not read: there the host figure applies.
#[cfg(any(target_os = "linux", test))]
fn linux_headroom(root: &std::path::Path, groups: &str, mut available: u64) -> u64 {
    use std::path::{Component, Path};
    let mut dir = root.to_owned();
    if let Some(relative) = groups.lines().find_map(|line| line.strip_prefix("0::/")) {
        let path = Path::new(relative);
        if path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            dir.push(path);
        }
    }
    for group in dir.ancestors().take_while(|path| path.starts_with(root)) {
        let read = |name: &str| {
            std::fs::read_to_string(group.join(name))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        };
        if let Some(limit) = read("memory.max") {
            // The kernel reclaims the group's inactive page cache under its limit (kubelet's
            // working set does the same).
            let inactive_file = std::fs::read_to_string(group.join("memory.stat"))
                .ok()
                .and_then(|stat| {
                    stat.lines().find_map(|line| {
                        line.strip_prefix("inactive_file ")?
                            .trim()
                            .parse::<u64>()
                            .ok()
                    })
                })
                .unwrap_or(0);
            let used = read("memory.current")
                .unwrap_or(0)
                .saturating_sub(inactive_file);
            available = available.min(limit.saturating_sub(used));
        }
    }
    available
}

#[test]
fn page_cache_does_not_count_against_a_cgroup_limit() {
    // As kubelet's working set: memory.current includes the group's page cache, which the
    // kernel reclaims under its limit, so inactive_file is not taken as used.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let service = root.join("player");
    std::fs::create_dir_all(&service).unwrap();
    std::fs::write(service.join("memory.max"), "1000\n").unwrap();
    std::fs::write(service.join("memory.current"), "990\n").unwrap();
    std::fs::write(
        service.join("memory.stat"),
        "anon 300\nfile 690\nactive_file 90\ninactive_file 600\n",
    )
    .unwrap();
    assert_eq!(linux_headroom(root, "0::/player\n", 5000), 610);
    std::fs::write(service.join("memory.stat"), "anon 990\n").unwrap();
    assert_eq!(
        linux_headroom(root, "0::/player\n", 5000),
        10,
        "no inactive_file line: nothing subtracted"
    );
    std::fs::write(service.join("memory.stat"), "inactive_file 5000\n").unwrap();
    assert_eq!(
        linux_headroom(root, "0::/player\n", 5000),
        1000,
        "never more than the limit"
    );
}

#[test]
fn analysis_and_usb_respect_nested_linux_memory_limits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let slice = root.join("session");
    let service = slice.join("player");
    std::fs::create_dir_all(&service).unwrap();
    std::fs::write(root.join("memory.max"), "max\n").unwrap();
    let groups = "1:cpu:/other\n0::/session/player\n";
    assert_eq!(linux_headroom(root, groups, 900), 900);
    std::fs::write(slice.join("memory.max"), "1000").unwrap();
    std::fs::write(slice.join("memory.current"), "800").unwrap();
    std::fs::write(service.join("memory.max"), "600").unwrap();
    std::fs::write(service.join("memory.current"), "100").unwrap();
    assert_eq!(linux_headroom(root, groups, 900), 200);
    assert_eq!(linux_headroom(root, groups, 50), 50);
    std::fs::write(service.join("memory.current"), "610").unwrap();
    assert_eq!(linux_headroom(root, groups, 900), 0);
    assert_eq!(linux_headroom(root, "0::/../session", 900), 900);
}

#[cfg(target_os = "macos")]
fn batch_memory_bytes() -> Option<u64> {
    let mut bytes = 0u64;
    let mut len = std::mem::size_of::<u64>();
    // Darwin counts reclaimable memory differently. Reserve a conservative
    // share of installed memory for batch analysis.
    let ok = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut bytes as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (ok == 0 && len == std::mem::size_of::<u64>()).then_some(bytes / 4)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn batch_memory_bytes() -> Option<u64> {
    None
}

/// Available memory as the OS's own monitor shows it, for interactive loads
/// (memory_budget.rs): no halving, which is the batch rule above.
#[cfg(windows)]
pub(crate) fn interactive_available_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // Task Manager's Available, or the remaining commit when that is smaller (no pagefile).
    (unsafe { GlobalMemoryStatusEx(&mut mem) } != 0)
        .then(|| mem.ullAvailPhys.min(mem.ullAvailPageFile))
}

#[cfg(target_os = "linux")]
pub(crate) fn interactive_available_bytes() -> Option<u64> {
    linux_available_bytes()
}

/// The page counts macOS reports (`host_statistics64`), in pages.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MacPages {
    pub free: u64,
    pub inactive: u64,
    pub speculative: u64,
    pub purgeable: u64,
    /// File-backed pages (active or inactive).
    pub external: u64,
}

/// `kern.memorystatus_vm_pressure_level`: 1 normal, 2 warning, 4 critical.
#[cfg(any(target_os = "macos", test))]
pub(crate) const MAC_PRESSURE_NORMAL: i32 = 1;

/// What an interactive load may count on (#110). macOS keeps little memory free: it caches
/// files and compresses and swaps idle memory before it refuses any. So the figure is the
/// memory it can hand out without that: free, speculative, purgeable, inactive and file-backed
/// pages, at most the installed memory. While the system reports normal pressure, at least a
/// quarter of installed memory counts as available: the compressor absorbs that much without
/// the user noticing. Under warning or critical pressure, only the page figure counts.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn mac_available(pages: MacPages, page_size: u64, installed: u64, pressure: i32) -> u64 {
    let handed_out =
        pages.free + pages.inactive + pages.speculative + pages.purgeable + pages.external;
    let figure = handed_out.saturating_mul(page_size).min(installed);
    if pressure == MAC_PRESSURE_NORMAL {
        figure.max(installed / 4)
    } else {
        figure
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn interactive_available_bytes() -> Option<u64> {
    let mut installed = 0u64;
    let mut len = std::mem::size_of::<u64>();
    let mut pressure: libc::c_int = 0;
    let mut pressure_len = std::mem::size_of::<libc::c_int>();
    // SAFETY: each call writes at most `len` bytes into the variable it is given.
    let read = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut installed as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        ) == 0
    };
    if !read || installed == 0 {
        return None;
    }
    // SAFETY: as above.
    let pressure_read = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&mut pressure as *mut libc::c_int).cast(),
            &mut pressure_len,
            std::ptr::null_mut(),
            0,
        ) == 0
    };
    // An unknown level is treated as warning: only the page figure counts.
    let pressure = if pressure_read { pressure } else { 2 };
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: host_statistics64 fills at most `count` integers of the structure it is given
    // and sets `count` to what it wrote. mach_host_self returns this task's host port.
    #[allow(deprecated)]
    let status = unsafe {
        libc::host_statistics64(
            libc::mach_host_self(),
            libc::HOST_VM_INFO64,
            (&mut stats as *mut libc::vm_statistics64).cast(),
            &mut count,
        )
    };
    if status != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: vm_page_size is a constant the system sets before main.
    let page_size = unsafe { libc::vm_page_size } as u64;
    let pages = MacPages {
        free: u64::from(stats.free_count),
        inactive: u64::from(stats.inactive_count),
        speculative: u64::from(stats.speculative_count),
        purgeable: u64::from(stats.purgeable_count),
        external: u64::from(stats.external_page_count),
    };
    Some(mac_available(pages, page_size, installed, pressure))
}

#[test]
fn an_8_gb_mac_under_normal_pressure_loads_a_track_and_its_stems() {
    use crate::memory_budget::{deck_estimate, stems_bytes, Ledger, Load};
    const GIB: u64 = 1 << 30;
    let installed = 8 * GIB;
    // A busy browser: 16 KiB pages, little free, some cache.
    let busy = MacPages {
        free: 6_000,
        inactive: 30_000,
        speculative: 2_000,
        purgeable: 3_000,
        external: 40_000,
    };
    let normal = mac_available(busy, 16_384, installed, MAC_PRESSURE_NORMAL);
    assert!(normal >= installed / 4, "{normal}");
    let ledger = Ledger::new();
    let deck = ledger.admit(Load::Deck, deck_estimate(420.0, 44_100), Some(normal));
    assert!(
        deck.is_ok(),
        "{}",
        deck.as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    );
    let stems = ledger.admit(Load::StemsCache, stems_bytes(420), Some(normal));
    assert!(
        stems.is_ok(),
        "{}",
        stems
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default()
    );
    drop((deck, stems));

    // Under warning or critical pressure only the pages macOS can hand out count.
    let page_figure = (6_000 + 30_000 + 2_000 + 3_000 + 40_000) * 16_384;
    assert_eq!(mac_available(busy, 16_384, installed, 2), page_figure);
    assert_eq!(mac_available(busy, 16_384, installed, 4), page_figure);
    // A large cache under normal pressure counts in full, up to the installed memory.
    let cached = MacPages {
        free: 100_000,
        inactive: 200_000,
        speculative: 0,
        purgeable: 0,
        external: 300_000,
    };
    assert_eq!(
        mac_available(cached, 16_384, installed, MAC_PRESSURE_NORMAL),
        installed
    );
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn interactive_available_bytes() -> Option<u64> {
    None
}

/// Share the same available-memory policy between library jobs and USB preparation.
pub(crate) fn analysis_memory_budget() -> u64 {
    batch_memory_bytes().unwrap_or(512 * 1024 * 1024)
}

impl AnalysisPool {
    pub fn new(ctx: egui::Context, requested: usize) -> AnalysisPool {
        let available = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1);
        let automatic_limit = automatic_workers(available, analysis_memory_budget());
        let count = analysis_threads(
            if requested == 0 {
                automatic_limit
            } else {
                requested
            },
            available,
        );
        // At most two finished results wait in this channel. Lightweight IDs
        // cancelled on the UI thread travel separately so Stop never blocks.
        let (tx, results) = bounded(2);
        let pending = Arc::<AtomicUsize>::default();
        let batch = Arc::new(Batch {
            workers: build_workers(count),
            queue: Mutex::default(),
            results: tx,
            pending: pending.clone(),
            save_generation: Arc::new(AtomicUsize::new(0)),
            ctx,
        });
        AnalysisPool {
            batch,
            results,
            stopped: Default::default(),
            pending,
            available_cpus: available,
            automatic_limit,
            desired_workers: count,
            playback_active: false,
        }
    }

    pub(crate) fn reset_for_library_replacement(&mut self) {
        // Close the old result channel as well as cancelling the batch. An
        // already completed result must not match a restored track by reuse
        // of its ID and path, or remain queued behind work for the new catalog.
        let mut fresh = Self::new(self.batch.ctx.clone(), self.desired_workers);
        fresh.automatic_limit = self.automatic_limit;
        fresh.set_playback_active(self.playback_active);
        *self = fresh;
    }

    pub fn thread_count(&self) -> usize {
        self.batch.workers.current_num_threads()
    }

    /// Working memory reserved by analysis jobs running now, for the memory panel. `None`
    /// rather than wait while a worker holds the queue.
    pub(crate) fn reserved_bytes(&self) -> Option<u64> {
        self.batch.queue.try_lock().map(|q| q.reserved)
    }

    pub fn set_threads(&mut self, requested: usize) {
        self.desired_workers = analysis_threads(
            if requested == 0 {
                self.automatic_limit
            } else {
                requested
            },
            self.available_cpus,
        );
        self.apply_thread_change();
    }

    pub(crate) fn configure_automatic(&mut self, limit: usize, requested: usize) {
        self.automatic_limit = limit.clamp(1, analysis_threads(0, self.available_cpus));
        self.set_threads(requested);
    }

    pub(crate) fn set_playback_active(&mut self, active: bool) {
        if self.playback_active == active {
            return;
        }
        self.playback_active = active;
        self.batch.queue.lock().playback_active = active;
        if !active {
            self.batch.schedule();
        }
    }

    pub(crate) fn apply_thread_change(&mut self) {
        let count = self.desired_workers;
        if count != self.thread_count() && self.pending.load(Ordering::Acquire) == 0 {
            // A just-completed worker may still be exiting. Keep its pool until
            // the last task drops it; preserve results already sent to the UI.
            self.batch = Arc::new(Batch {
                workers: build_workers(count),
                results: self.batch.results.clone(),
                pending: self.pending.clone(),
                save_generation: self.batch.save_generation.clone(),
                ctx: self.batch.ctx.clone(),
                queue: Mutex::new(AnalysisQueue {
                    playback_active: self.playback_active,
                    cancel: self.cancellation(),
                    ..Default::default()
                }),
            });
        }
    }

    pub fn submit(&self, job: AnalysisJob) {
        self.submit_with_budget(job, analysis_memory_budget);
    }

    fn submit_with_budget(&self, job: AnalysisJob, memory_budget: impl FnOnce() -> u64) {
        {
            let mut q = self.batch.queue.lock();
            if self.pending.fetch_add(1, Ordering::Relaxed) == 0 {
                q.budget = memory_budget();
            }
            q.jobs.push_back(job);
        }
        self.batch.schedule();
    }

    pub(crate) fn try_recv(&self) -> Result<AnalysisOutcome, TryRecvError> {
        self.results.try_recv().or_else(|error| {
            self.stopped
                .lock()
                .pop_front()
                .map(|id| (id, Err("stopped".into())))
                .ok_or(error)
        })
    }

    pub(crate) fn cancellation(&self) -> Arc<AtomicBool> {
        self.batch.queue.lock().cancel.clone()
    }

    pub fn stop(&self) {
        let mut q = self.batch.queue.lock();
        q.cancel.store(true, Ordering::Relaxed);
        self.batch.save_generation.fetch_add(1, Ordering::Release);
        q.cancel = Arc::default();
        let waiting = std::mem::take(&mut q.jobs);
        self.pending.fetch_sub(waiting.len(), Ordering::Release);
        drop(q);
        self.stopped
            .lock()
            .extend(waiting.into_iter().map(|j| j.track_id));
        self.batch.ctx.request_repaint();
    }
}

impl Drop for AnalysisPool {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn spawn_import(paths: Vec<std::path::PathBuf>, ctx: egui::Context) -> Receiver<Option<Track>> {
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        #[cfg(any(windows, target_os = "linux"))]
        lower_background_priority();
        let files = crate::importer::collect_audio(&paths);
        for f in files {
            let t = crate::importer::read_track(&f);
            if tx.send(Some(t)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        let _ = tx.send(None);
        ctx.request_repaint();
    });
    rx
}

pub struct LoadedTrack {
    pub audio: Arc<Decoded>,
    pub native_base: Option<PathBuf>,
    pub native_wave: Option<Arc<(Vec<[u8; 3]>, Vec<[u8; 3]>)>>,
    pub native_vocal: Option<Arc<(f64, Vec<u8>)>>,
}

fn rb_waveform_columns(section: &[u8]) -> Option<Vec<[u8; 3]>> {
    let header = u32::from_be_bytes(section.get(4..8)?.try_into().ok()?) as usize;
    let count = u32::from_be_bytes(section.get(16..20)?.try_into().ok()?) as usize;
    let end = header.checked_add(count.checked_mul(3)?)?;
    let body = section.get(header..end)?;
    Some(body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
}

// Admission runs on deck workers, never on the UI/audio callback (memory_budget.rs, tested
// there). The deck promises its estimated decoded size; the decoder notes what it has written,
// which the OS figure then already counts.

/// Decode a deck track on a worker. `estimate` is `memory_budget::deck_estimate` of the track's
/// duration and rate; the decode may grow to the memory that was free when it was admitted.
pub fn spawn_load(
    track_id: i64,
    path: String,
    estimate: u64,
    native_base: Option<PathBuf>,
    ctx: egui::Context,
    cancel: Arc<AtomicBool>,
) -> Receiver<(i64, Result<LoadedTrack, String>)> {
    let (tx, rx) = bounded(1);
    std::thread::spawn(move || {
        use crate::memory_budget::{available_now, deck_ceiling, Load, LOADS};
        // "Longest track a deck may load" as Preferences say now, for this whole load.
        let ceiling = usize::try_from(deck_ceiling()).unwrap_or(usize::MAX);
        let admitted = LOADS.admit(Load::Deck, estimate, available_now());
        let r = admitted
            .map_err(anyhow::Error::new)
            .and_then(|admission| {
                let _noted = admission.on_this_thread();
                let room = usize::try_from(admission.room).unwrap_or(usize::MAX);
                decode_for_deck(&path, room, ceiling, || cancel.load(Ordering::Relaxed))
            })
            .map(|audio| {
                // Preferences > Audio > Memory, "Keep loaded tracks in memory": best effort, before
                // the deck can play it. A refusal is logged once and never stops the load.
                crate::memory_pin::pin(&audio.samples);
                // The same .2EX contains both waveforms and vocals. Keep its read and parsing off the UI thread.
                let sections = native_base
                    .as_ref()
                    .filter(|_| !cancel.load(Ordering::Relaxed))
                    .map(|base| crate::export::anlz::read_sections(&base.with_extension("2EX")))
                    .unwrap_or_default();
                let columns = |tag| sections.get(tag).and_then(|s| rb_waveform_columns(s));
                LoadedTrack {
                    audio: Arc::new(audio),
                    native_base,
                    native_wave: columns("PWV7").zip(columns("PWV6")).map(Arc::new),
                    native_vocal: sections
                        .get("PVDI")
                        .and_then(|s| crate::export::anlz::parse_pvdi(s)),
                }
            })
            .map_err(|e| e.to_string());
        let _ = tx.send((track_id, r));
        // The root frame drains deck results even when the library is detached or closing.
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    });
    rx
}

pub struct ExportJob {
    pub rx: Receiver<crate::export::usb::Progress>,
    pub cancel: Arc<AtomicBool>,
    pub last: (usize, usize, String),
}

// A stale progress label can be superseded. Results and terminal messages
// must be delivered in order, even after a long library operation.
fn deliver_export(tx: &Sender<crate::export::usb::Progress>, p: crate::export::usb::Progress) {
    if matches!(p, crate::export::usb::Progress::Step { .. }) {
        let _ = tx.try_send(p);
    } else {
        let _ = tx.send(p);
    }
}

#[cfg(test)]
#[test]
fn delayed_usb_consumer_receives_every_analysis_result_before_completion() {
    use crate::export::usb::Progress;
    let (tx, rx) = bounded(2);
    let producer = std::thread::spawn(move || {
        for id in 1..=12 {
            deliver_export(
                &tx,
                Progress::Analyzed(id, String::new(), None, Box::new(Err("fixture".into()))),
            );
            deliver_export(
                &tx,
                Progress::Step {
                    done: id as usize,
                    total: 12,
                    text: String::new(),
                },
            );
        }
        deliver_export(&tx, Progress::Finished(Ok(String::new())));
    });
    let mut next = 1;
    loop {
        match rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("missing export progress")
        {
            Progress::Analyzed(id, ..) => {
                assert_eq!(id, next);
                next += 1;
            }
            Progress::Step { .. } => {}
            Progress::Finished(Ok(_)) => break,
            _ => panic!("unexpected export progress"),
        }
    }
    assert_eq!(next, 13);
    producer.join().unwrap();
}

pub fn spawn_export(req: crate::export::usb::ExportRequest, ctx: egui::Context) -> ExportJob {
    // A desktop write may delay the UI's consumption of waveform results.
    // Bound the queue and apply backpressure only to this export worker.
    let (tx, rx) = bounded(4);
    let cancel = Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        // USB export can run an entire track analysis on this thread.
        #[cfg(any(windows, target_os = "linux"))]
        lower_background_priority();
        let tx2 = tx.clone();
        let ctx2 = ctx.clone();
        let progress = move |p: crate::export::usb::Progress| {
            deliver_export(&tx2, p);
            ctx2.request_repaint();
        };
        // A panic anywhere in the export is reported as a failed export, not a hung window.
        let r =
            crate::export::usb::run_guarded(|| crate::export::usb::run_export(req, &progress, &c2));
        let _ = tx.send(crate::export::usb::Progress::Finished(r));
        ctx.request_repaint();
    });
    ExportJob {
        rx,
        cancel,
        last: (0, 0, String::new()),
    }
}

#[cfg(test)]
mod throughput_probe {
    /// Opt-in: PREPDECK_PATHS=<file with one audio path per line> PREPDECK_N=<workers>.
    /// Add PREPDECK_PRECISE=1 to measure high-precision grid analysis on the same files.
    /// Prints how long analysing those files takes with that many workers.
    #[test]
    #[ignore]
    fn analysis_workers() {
        let paths: Vec<String> = std::fs::read_to_string(std::env::var("PREPDECK_PATHS").unwrap())
            .unwrap()
            .lines()
            .map(|s| s.to_string())
            .collect();
        let n = std::env::var("PREPDECK_N")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let high_precision = std::env::var("PREPDECK_PRECISE").as_deref() == Ok("1");
        let settings = super::AnalysisSettings {
            high_precision,
            ..Default::default()
        };
        let pool = super::AnalysisPool::new(eframe::egui::Context::default(), n);
        let jobs: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let track = crate::importer::read_track(std::path::Path::new(path));
                super::AnalysisJob {
                    key_only: None,
                    track_id: i as i64,
                    path: track.path,
                    settings: settings.clone(),
                    duration: track.duration,
                    sample_rate: track.sample_rate,
                }
            })
            .collect();
        let start = std::time::Instant::now();
        for job in jobs {
            pool.submit(job);
        }
        for _ in &paths {
            pool.results.recv().unwrap().1.unwrap();
        }
        eprintln!(
            "{} files, {} workers: {:.3} s",
            paths.len(),
            pool.thread_count(),
            start.elapsed().as_secs_f64()
        );
    }
}

#[cfg(test)]
mod analysis_pool_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn worker_budget_reserves_a_processor_and_caps_live_decodes() {
        for (cpus, automatic) in [(1, 1), (2, 1), (4, 3), (8, 7), (13, 12), (64, 12)] {
            assert_eq!(analysis_threads(0, cpus), automatic);
            assert_eq!(analysis_threads(1, cpus), 1);
            assert_eq!(analysis_threads(99, cpus), cpus.min(12));
        }
    }

    #[test]
    fn playback_limits_new_dispatches_and_idle_resumes_waiting_work() {
        let mut pool = AnalysisPool::new(egui::Context::default(), 1);
        pool.available_cpus = 4;
        pool.set_threads(4);
        // Hold the workers so counts reflect dispatch decisions, independent of decode speed.
        let (entered, wait_entered) = bounded(4);
        let (release, wait_release) = bounded::<()>(4);
        for _ in 0..4 {
            let entered = entered.clone();
            let wait = wait_release.clone();
            pool.batch.workers.spawn(move || {
                let _ = entered.send(());
                let _ = wait.recv();
            });
        }
        for _ in 0..4 {
            wait_entered.recv_timeout(Duration::from_secs(10)).unwrap();
        }

        pool.set_playback_active(true);
        for id in 1..=5 {
            pool.submit_with_budget(
                AnalysisJob {
                    key_only: None,
                    track_id: id,
                    path: "/missing/fixture.wav".into(),
                    settings: Default::default(),
                    duration: 1.0,
                    sample_rate: 44100,
                },
                || u64::MAX,
            );
        }
        let counts = |pool: &AnalysisPool| {
            let q = pool.batch.queue.lock();
            (q.active, q.jobs.len())
        };
        assert_eq!(counts(&pool), (2, 3));
        pool.set_playback_active(false);
        assert_eq!(counts(&pool), (4, 1));
        // A transition to playback lets dispatched jobs finish on the same pool.
        pool.set_playback_active(true);
        assert_eq!(counts(&pool), (4, 1));
        assert_eq!(pool.thread_count(), 4);

        for _ in 0..4 {
            release.send(()).unwrap();
        }
        let mut completed = Vec::new();
        for _ in 0..5 {
            let (id, outcome) = pool.results.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(!outcome.is_err_and(|error| error == "stopped"));
            completed.push(id);
        }
        completed.sort_unstable();
        assert_eq!(completed, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn completed_analysis_handoff_limits_both_count_and_allocated_bytes() {
        let pool = AnalysisPool::new(Default::default(), 1);
        let result = || {
            PreparedAnalysis::new(AnalysisResult {
                wave: crate::model::Waveform {
                    frames: Vec::with_capacity(1_000),
                },
                vocal: Some(Vec::with_capacity(250)),
                grid: None,
                duration: 1.0,
                raw_samples: 0,
                sample_rate: 44_100,
                bpm: 120.0,
                key: -1,
                peak: 0.0,
                gain_db: 0.0,
            })
        };
        let bytes = result().handoff_bytes();
        assert!(bytes >= 8_250);
        assert!(result().bounded_result(bytes - 1).is_err());
        assert!(result().bounded_result(bytes).is_ok());
        for id in [1, 2] {
            assert!(pool.batch.results.try_send((id, Ok(result()))).is_ok());
        }
        assert!(pool
            .batch
            .results
            .try_send((3, Ok(result())))
            .unwrap_err()
            .is_full());
        pool.stop();
        assert_eq!(pool.try_recv().unwrap().0, 1);
        assert!(pool.batch.results.try_send((3, Ok(result()))).is_ok());
    }

    #[test]
    fn stopping_queued_work_does_not_cancel_the_next_submission() {
        let ctx = egui::Context::default();
        let pool = AnalysisPool::new(ctx, 1);
        let (entered, wait_entered) = crossbeam_channel::bounded(0);
        let (release, wait_release) = crossbeam_channel::bounded(0);
        pool.batch.workers.spawn(move || {
            entered.send(()).unwrap();
            wait_release.recv().unwrap();
        });
        wait_entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let job = |track_id| AnalysisJob {
            key_only: None,
            track_id,
            path: "/missing/synthetic.wav".into(),
            settings: Default::default(),
            duration: 1.0,
            sample_rate: 44100,
        };
        for id in 1..=3 {
            pool.submit(job(id));
        }
        pool.stop();
        pool.submit(job(4));
        release.send(()).unwrap();
        let mut finished = Vec::new();
        for _ in 0..4 {
            let (id, result) = pool
                .try_recv()
                .or_else(|_| pool.results.recv_timeout(Duration::from_secs(10)))
                .unwrap();
            assert_eq!(result.err().unwrap() == "stopped", id < 4);
            finished.push(id);
        }
        finished.sort_unstable();
        assert_eq!(finished, [1, 2, 3, 4]);
    }

    #[test]
    fn batch_budget_bounds_active_tracks_independently_of_dsp_threads() {
        let mut pool = AnalysisPool::new(egui::Context::default(), 1);
        pool.available_cpus = 3;
        pool.set_threads(3);
        let (entered, wait_entered) = bounded(3);
        let (release, wait_release) = bounded(3);
        for _ in 0..3 {
            let entered = entered.clone();
            let wait = wait_release.clone();
            pool.batch.workers.spawn(move || {
                entered.send(()).unwrap();
                wait.recv().unwrap();
            });
        }
        for _ in 0..3 {
            wait_entered.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        let job = |id, duration| AnalysisJob {
            key_only: None,
            track_id: id,
            path: "/missing/fixture.wav".into(),
            duration,
            sample_rate: 44100,
            settings: Default::default(),
        };
        let bytes = job(0, 60.0).reservation(u64::MAX);
        let budget = 2 * bytes;
        for id in 1..=3 {
            pool.submit_with_budget(job(id, 60.0), || budget);
        }
        pool.submit_with_budget(job(4, 0.0), || budget);
        {
            let q = pool.batch.queue.lock();
            assert_eq!(
                (pool.thread_count(), q.active, q.reserved, q.jobs.len()),
                (3, 2, budget, 2)
            );
            assert_eq!(q.jobs.back().unwrap().reservation(budget), budget);
        }
        for _ in 0..3 {
            release.send(()).unwrap();
        }
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(
                pool.results
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .0,
            );
        }
        ids.sort_unstable();
        assert_eq!(ids, [1, 2, 3, 4]);
    }

    #[test]
    fn dropping_a_pool_with_a_full_result_channel_retires_pending_jobs() {
        let pool = AnalysisPool::new(egui::Context::default(), 1);
        let pending = pool.pending.clone();
        for id in 0..10 {
            pool.submit_with_budget(
                AnalysisJob {
                    key_only: None,
                    track_id: id,
                    path: "/missing/synthetic.wav".into(),
                    settings: Default::default(),
                    duration: 1.0,
                    sample_rate: 44100,
                },
                || 0,
            );
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !pool.results.is_full() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(pool.results.is_full());
        // Even when the operating system reported zero available memory, the
        // next job gets an actionable error, without opening its missing path.
        assert!(pool
            .results
            .recv()
            .unwrap()
            .1
            .err()
            .unwrap()
            .contains("analysis memory budget"));
        while !pool.results.is_full() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(pool.results.is_full());
        let (done, waited) = bounded(1);
        std::thread::spawn(move || {
            drop(pool);
            done.send(()).unwrap();
        });
        waited.recv_timeout(Duration::from_secs(10)).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while pending.load(Ordering::Acquire) != 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(pending.load(Ordering::Acquire), 0);
    }

    #[test]
    fn underestimated_duration_retries_once_and_oversize_tracks_report_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("four_seconds.wav");
        let rate = 8000;
        crate::demo::write_wav(&path, rate, &vec![0.125; 4 * rate as usize * 2]).unwrap();
        let job = |id| AnalysisJob {
            key_only: None,
            track_id: id,
            path: path.to_string_lossy().into_owned(),
            duration: 0.1,
            sample_rate: rate,
            settings: AnalysisSettings {
                do_key: false,
                do_grid: false,
                ..Default::default()
            },
        };
        let pool = AnalysisPool::new(egui::Context::default(), 1);
        let budget = crate::analysis::estimated_working_bytes(4.0, rate);
        assert!(job(1).reservation(budget) < budget);
        pool.submit_with_budget(job(1), || budget);
        let (id, result) = pool.results.recv_timeout(Duration::from_secs(10)).unwrap();
        let AnalysisData::Track { result, .. } = result.unwrap().data else {
            panic!("expected a full track")
        };
        assert_eq!((id, result.raw_samples), (1, 32_000));
        // A separate batch with less than four seconds of room must report a
        // failed whole track; no waveform, BPM or key is derived from a prefix.
        let pool = AnalysisPool::new(egui::Context::default(), 1);
        pool.submit_with_budget(job(2), || budget - 1);
        assert!(pool
            .results
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .1
            .err()
            .unwrap()
            .contains("analysis memory budget"));
    }

    #[test]
    fn saved_grid_steers_key_passes_and_cannot_replace_library_timing() {
        use crate::analysis::{
            analyze_file_bounded_with_grid, analyze_key_bounded, valid_saved_grid,
        };
        use crate::model::BeatGrid;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key.wav");
        let audio: Vec<f32> = (0..88_200)
            .flat_map(|i| {
                let v = (std::f32::consts::TAU * 330.0 * i as f32 / 44_100.0).sin() * 0.4;
                [v, v]
            })
            .collect();
        crate::demo::write_wav(&path, 44_100, &audio).unwrap();
        let path = path.to_str().unwrap();
        let settings = AnalysisSettings::default();
        let saved = BeatGrid::constant(0.125, 126.0, 3);
        let timing = Some((&saved, 129.5));
        let budget = crate::analysis::estimated_working_bytes(3.0, 44_100);
        let key = analyze_key_bounded(path, &settings, budget, || false, timing).unwrap();
        let full = analyze_file_bounded_with_grid(path, &settings, budget, false, || false, timing)
            .unwrap();
        assert!(full.grid.is_none() && !full.wave.frames.is_empty());
        assert!((0..24).contains(&key));
        assert_eq!((full.bpm, full.key), (129.5, key));
        assert_eq!(
            analyze_key_bounded(path, &settings, budget, || true, timing)
                .unwrap_err()
                .to_string(),
            "stopped"
        );
        assert!(analyze_key_bounded(path, &settings, 1, || false, timing)
            .unwrap_err()
            .is::<crate::analysis::AnalysisMemoryLimit>());
        assert!(!valid_saved_grid(&BeatGrid::default()));
        assert!(!valid_saved_grid(&BeatGrid::constant(0.0, 0.0, 1)));
        assert!(!valid_saved_grid(&BeatGrid::constant(f64::NAN, 120.0, 1)));
        assert!(!valid_saved_grid(&BeatGrid::constant(-1.0e30, 120.0, 1)));
        assert!(!valid_saved_grid(&BeatGrid::constant(0.0, 120.0, 5)));
        let mut duplicate = saved.clone();
        duplicate.anchors.push(saved.anchors[0]);
        assert!(!valid_saved_grid(&duplicate));
    }

    #[test]
    fn parallel_analysis_matches_serial_for_normal_dynamic_and_disabled_passes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pulse.wav");
        let sr = 22050;
        let samples: Vec<f32> = (0..sr * 10)
            .flat_map(|i| {
                let beat = if i % (sr / 2) < 200 { 0.55 } else { 0.03 };
                let v = beat * (std::f32::consts::TAU * 220.0 * i as f32 / sr as f32).sin();
                [v, v * 0.8]
            })
            .collect();
        crate::demo::write_wav(&path, sr, &samples).unwrap();
        let path = path.to_str().unwrap();
        let workers = build_workers(3);
        for (dynamic, high_precision, do_grid, do_key) in [
            (false, false, true, true),
            (true, false, true, true),
            (false, true, true, true),
            (true, true, true, true),
            (false, true, false, false),
        ] {
            let settings = AnalysisSettings {
                dynamic,
                high_precision,
                do_grid,
                do_key,
                ..Default::default()
            };
            let a = crate::analysis::analyze_file(path, &settings).unwrap();
            let b = workers
                .install(|| analyze_file_bounded(path, &settings, 512 << 20, true, || false))
                .unwrap();
            assert_eq!(
                (
                    a.duration.to_bits(),
                    a.raw_samples,
                    a.sample_rate,
                    a.bpm.to_bits(),
                    a.key
                ),
                (
                    b.duration.to_bits(),
                    b.raw_samples,
                    b.sample_rate,
                    b.bpm.to_bits(),
                    b.key
                )
            );
            assert_eq!(
                serde_json::to_value(a.grid).unwrap(),
                serde_json::to_value(b.grid).unwrap()
            );
            assert_eq!(a.wave.frames, b.wave.frames);
            assert_eq!(
                (a.gain_db.to_bits(), a.peak.to_bits()),
                (b.gain_db.to_bits(), b.peak.to_bits())
            );
        }
    }
}
