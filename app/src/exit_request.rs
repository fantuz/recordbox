//! Orderly exits the window does not see (#94).
//!
//! - **Windows ending the session** (sign-out, restart, shutdown): winit does not handle
//!   WM_QUERYENDSESSION or WM_ENDSESSION, so eframe's `on_exit` never runs and the process
//!   is ended after WM_ENDSESSION returns. The window's subclass (win_close.rs) calls
//!   `end_session` there, on the interface thread, and it does the final save itself: the
//!   latest preferences, a WAL checkpoint, and the app log's clean close. Nothing happens
//!   on WM_QUERYENDSESSION: another application can still cancel the sign-out.
//! - **SIGTERM and SIGHUP on Unix** (a logout, `systemctl stop`, `kill`): the signal asks the
//!   window to close, so the usual shutdown runs. If the window draws no frame within a few
//!   seconds (minimised on Wayland, or stalled), the final save runs from the signal's thread
//!   and the process exits. A second signal ends the process at once.
//!
//! The final save needs the library's path and the preferences last written; the interface
//! publishes both here (`set_library`, `prefs_written`).

use std::path::PathBuf;
use std::time::Duration;

/// What the final save needs, published by the interface thread.
#[derive(Clone, Debug, Default)]
pub(crate) struct FinalSave {
    pub(crate) library: Option<PathBuf>,
    pub(crate) prefs: Option<String>,
}

static FINAL: parking_lot::Mutex<FinalSave> = parking_lot::Mutex::new(FinalSave {
    library: None,
    prefs: None,
});

/// The library this session uses (App::new).
pub(crate) fn set_library(path: PathBuf) {
    FINAL.lock().library = Some(path);
}

/// The preferences the app last wrote or tried to write (App::write_preferences).
pub(crate) fn prefs_written(json: &str) {
    let mut state = FINAL.lock();
    if state.prefs.as_deref() != Some(json) {
        state.prefs = Some(json.to_owned());
    }
}

/// Write the preferences and checkpoint the WAL (TRUNCATE) through a connection of its own,
/// waiting at most `busy` for another writer. Returns what it did, for the log.
pub(crate) fn final_save(state: &FinalSave, busy: Duration) -> anyhow::Result<&'static str> {
    let Some(library) = state.library.as_deref() else {
        return Ok("nothing to save");
    };
    let conn = rusqlite::Connection::open_with_flags(
        library,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?;
    conn.busy_timeout(busy)?;
    if let Some(prefs) = &state.prefs {
        conn.execute(
            "INSERT OR REPLACE INTO settings(key,value) VALUES('prefs',?1)",
            [prefs],
        )?;
    }
    let busy_checkpoint: i64 =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    Ok(match (state.prefs.is_some(), busy_checkpoint == 0) {
        (true, true) => "saved the preferences and checkpointed the library",
        (true, false) => "saved the preferences; the library checkpoint was busy",
        (false, true) => "checkpointed the library",
        (false, false) => "the library checkpoint was busy",
    })
}

/// The final save and the app log's clean close, with `why` in the log.
#[cfg_attr(not(any(windows, unix)), allow(dead_code))]
fn final_close(why: &str) {
    let state = FINAL.lock().clone();
    match final_save(&state, Duration::from_secs(1)) {
        Ok(done) => crate::applog::info(format!("{why}: {done}")),
        Err(error) => crate::applog::warn(format!("{why}: the final save failed: {error:#}")),
    }
    crate::applog::session_closed();
}

/// What a window message asks for.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionMessage {
    /// WM_ENDSESSION with a nonzero wParam: the session is ending now.
    Ending,
    /// Anything else, WM_QUERYENDSESSION and a cancelled WM_ENDSESSION included.
    Other,
}

#[cfg(test)]
pub(crate) const WM_QUERYENDSESSION: u32 = 0x0011;
pub(crate) const WM_ENDSESSION: u32 = 0x0016;

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn classify(message: u32, wparam: usize) -> SessionMessage {
    if message == WM_ENDSESSION && wparam != 0 {
        SessionMessage::Ending
    } else {
        SessionMessage::Other
    }
}

/// Windows: the session is ending (called from the window's subclass on the interface thread).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn end_session() {
    final_close("Windows is ending the session");
}

/// Whether the signal's fallback should run: no frame was drawn since the request, for
/// `wait` or longer.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn fallback_due(
    frames_at_request: u64,
    frames_now: u64,
    elapsed: Duration,
    wait: Duration,
) -> bool {
    frames_now == frames_at_request && elapsed >= wait
}

/// Frames the interface has drawn (Gui::update), for `fallback_due`.
pub(crate) static FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How long a signal waits for the window before the fallback.
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) const SIGNAL_WAIT: Duration = Duration::from_secs(4);

#[cfg(unix)]
mod signals {
    use std::os::fd::{FromRawFd, OwnedFd, RawFd};
    use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

    /// The pipe's write end, for the handler (-1 until installed).
    static WRITE_END: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn on_signal(signal: libc::c_int) {
        let fd = WRITE_END.load(Relaxed);
        if fd >= 0 {
            let byte = signal as u8;
            // SAFETY: write(2) is async-signal-safe; the pipe lives for the whole process.
            unsafe { libc::write(fd, (&byte as *const u8).cast(), 1) };
        }
    }

    /// Install SIGTERM and SIGHUP handlers that pass the signal to a thread, which calls
    /// `request` once, then `fallback` if `stalled` says the window did not respond.
    pub(crate) fn install(
        request: Box<dyn Fn() + Send>,
        stalled: Box<dyn Fn(std::time::Duration) -> bool + Send>,
        fallback: Box<dyn Fn() + Send>,
        wait: std::time::Duration,
    ) -> std::io::Result<()> {
        let mut fds = [0 as RawFd; 2];
        // SAFETY: pipe fills the two descriptors it is given.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: both descriptors were just created and are owned here.
        let (read, _write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), fds[1]) };
        WRITE_END.store(fds[1], Relaxed);
        std::thread::Builder::new()
            .name("exit-request".into())
            .spawn(move || {
                let mut file = std::fs::File::from(read);
                let mut byte = [0u8; 1];
                if std::io::Read::read_exact(&mut file, &mut byte).is_err() {
                    return;
                }
                crate::applog::info(format!(
                    "signal {}: closing the window as an orderly exit",
                    byte[0]
                ));
                request();
                let started = std::time::Instant::now();
                std::thread::sleep(wait);
                if stalled(started.elapsed()) {
                    fallback();
                }
            })?;
        for signal in [libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: a zeroed sigaction with a plain handler; SA_RESETHAND restores the
            // default, so a second signal ends the process at once.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
                action.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
        }
        Ok(())
    }
}

/// Unix: SIGTERM and SIGHUP close the window as an orderly exit (see the module comment).
#[cfg(unix)]
pub(crate) fn install_signal_handlers(ctx: eframe::egui::Context) {
    use std::sync::atomic::Ordering::Relaxed;
    // Rebind the existing signal relay when the window is replaced. Never
    // install a second set of signal handlers or leave a pipe reader behind.
    static DISPLAY: parking_lot::Mutex<Option<eframe::egui::Context>> =
        parking_lot::Mutex::new(None);
    if DISPLAY.lock().replace(ctx).is_some() {
        return;
    }
    let at_request = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let seen = std::sync::Arc::clone(&at_request);
    let installed = signals::install(
        Box::new(move || {
            seen.store(FRAMES.load(Relaxed), Relaxed);
            let Some(ctx) = DISPLAY.lock().clone() else {
                return;
            };
            ctx.send_viewport_cmd_to(
                eframe::egui::ViewportId::ROOT,
                eframe::egui::ViewportCommand::Close,
            );
            ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);
        }),
        Box::new(move |elapsed| {
            fallback_due(
                at_request.load(Relaxed),
                FRAMES.load(Relaxed),
                elapsed,
                SIGNAL_WAIT,
            )
        }),
        Box::new(|| {
            final_close("The window did not close after the signal");
            std::process::exit(0);
        }),
        SIGNAL_WAIT,
    );
    if let Err(error) = installed {
        *DISPLAY.lock() = None;
        crate::applog::warn(format!(
            "could not handle SIGTERM and SIGHUP as an orderly exit: {error}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_session_that_is_really_ending_triggers_the_final_save() {
        assert_eq!(classify(WM_ENDSESSION, 1), SessionMessage::Ending);
        assert_eq!(
            classify(WM_ENDSESSION, 0),
            SessionMessage::Other,
            "the sign-out was cancelled"
        );
        assert_eq!(
            classify(WM_QUERYENDSESSION, 0),
            SessionMessage::Other,
            "another app can still cancel it"
        );
        assert_eq!(
            classify(0x0010, 0),
            SessionMessage::Other,
            "WM_CLOSE takes the usual path"
        );
    }

    #[test]
    fn the_final_save_writes_the_last_preferences_and_checkpoints_the_wal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = crate::db::Db::open(&path).unwrap();
        db.set_setting_checked("prefs", "{\"old\":true}").unwrap();
        // Leave something in the WAL, as a running session does.
        for i in 0..50 {
            db.set_setting_checked(&format!("filler{i}"), &"x".repeat(1000))
                .unwrap();
        }
        let state = FinalSave {
            library: Some(path.clone()),
            prefs: Some("{\"new\":true}".into()),
        };
        let done = final_save(&state, Duration::from_millis(200)).unwrap();
        assert!(
            done.contains("preferences") && done.contains("checkpoint"),
            "{done}"
        );
        assert_eq!(db.setting("prefs").as_deref(), Some("{\"new\":true}"));
        drop(db);
        let wal = std::fs::metadata(dir.path().join("library.db-wal")).map_or(0, |m| m.len());
        assert_eq!(wal, 0, "the WAL was checkpointed and truncated");

        assert_eq!(
            final_save(&FinalSave::default(), Duration::ZERO).unwrap(),
            "nothing to save"
        );
        let prefs_only = FinalSave {
            library: None,
            prefs: Some("{}".into()),
        };
        assert_eq!(
            final_save(&prefs_only, Duration::ZERO).unwrap(),
            "nothing to save",
            "no library known yet"
        );
    }

    #[test]
    fn a_busy_library_fails_the_final_save_within_its_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let db = crate::db::Db::open(&path).unwrap();
        db.conn
            .execute_batch(
                "BEGIN IMMEDIATE; INSERT OR REPLACE INTO settings(key,value) VALUES('held','1');",
            )
            .unwrap();
        let started = std::time::Instant::now();
        let state = FinalSave {
            library: Some(path),
            prefs: Some("{}".into()),
        };
        assert!(final_save(&state, Duration::from_millis(200)).is_err());
        assert!(started.elapsed() < Duration::from_secs(3));
        db.conn.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn the_signal_fallback_waits_for_a_window_that_draws_no_frame() {
        let wait = Duration::from_secs(4);
        assert!(
            !fallback_due(10, 10, Duration::from_secs(1), wait),
            "too early"
        );
        assert!(
            fallback_due(10, 10, Duration::from_secs(4), wait),
            "no frame since the request"
        );
        assert!(
            !fallback_due(10, 11, Duration::from_secs(9), wait),
            "the window is closing itself"
        );
    }

    #[test]
    fn prefs_are_kept_as_last_written() {
        prefs_written("{\"a\":1}");
        prefs_written("{\"a\":2}");
        assert_eq!(FINAL.lock().prefs.as_deref(), Some("{\"a\":2}"));
    }

    /// Runs in a child process: SIGTERM must reach the request, then the fallback.
    #[cfg(unix)]
    #[test]
    fn sigterm_requests_an_orderly_close_then_falls_back() {
        const CHILD: &str = "RECORDBOX_EXIT_REQUEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            signals::install(
                Box::new(|| println!("close requested")),
                Box::new(|_| true),
                Box::new(|| {
                    println!("fallback ran");
                    std::process::exit(0);
                }),
                Duration::from_millis(200),
            )
            .unwrap();
            // SAFETY: raise only delivers a signal to this process.
            unsafe { libc::raise(libc::SIGTERM) };
            std::thread::sleep(Duration::from_secs(10));
            panic!("the fallback did not run");
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "exit_request::tests::sigterm_requests_an_orderly_close_then_falls_back",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let requested = stdout.find("close requested").expect("the request ran");
        let fallback = stdout.find("fallback ran").expect("the fallback ran");
        assert!(requested < fallback, "{stdout}");
    }
}
