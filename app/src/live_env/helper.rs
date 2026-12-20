//! Supervise the sleep helper independently of drawing and session D-Bus.
//! The OS also releases both helpers on abrupt application exit.
use super::{requests, AwakeStatus};
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::time::Duration;

pub(super) fn request(on: bool) -> bool {
    static WORKER: OnceLock<Option<requests::Sender>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = requests::channel();
        std::thread::Builder::new()
            .name("sleep-inhibit".into())
            .spawn(move || {
                serve(&rx, spawn, Duration::from_secs(5), |status| {
                    crate::applog::try_info(status.message().into());
                });
            })
            .ok()
            .map(|_| tx)
    });
    worker.as_ref().is_some_and(|tx| tx.send(on).is_ok())
}

#[cfg(target_os = "macos")]
fn spawn() -> std::io::Result<Child> {
    Command::new("/usr/bin/caffeinate")
        .args(["-d", "-i", "-w", &std::process::id().to_string()])
        .spawn()
}

#[cfg(target_os = "linux")]
fn spawn() -> std::io::Result<Child> {
    use std::process::Stdio;
    // The only write end belongs to this process. Closing it ends cat even
    // if the wrapper is killed. A tail watching our PID could outlive every
    // change back to Export mode and accumulate until Recordbox exited.
    Command::new("systemd-inhibit")
        .args([
            "--what=idle:sleep",
            "--who=Recordbox",
            "--why=Performance mode",
            "--mode=block",
            "/bin/cat",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

fn release(helper: &mut Option<Child>) -> Option<AwakeStatus> {
    let child = helper.as_mut()?;
    if child.stdin.take().is_some() {
        // Give the wrapper a chance to reap its own child after EOF.
        for _ in 0..20 {
            if !matches!(child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    if !matches!(child.try_wait(), Ok(Some(_))) && (child.kill().is_err() || child.wait().is_err())
    {
        // Keep ownership until a later probe confirms exit. Never launch a
        // second helper while the old one might still hold an inhibition.
        return Some(AwakeStatus::ReleaseUnconfirmed);
    }
    *helper = None;
    Some(AwakeStatus::Released)
}

fn serve(
    rx: &requests::Receiver,
    mut launch: impl FnMut() -> std::io::Result<Child>,
    interval: Duration,
    mut report: impl FnMut(AwakeStatus),
) {
    let mut helper: Option<Child> = None;
    let mut on = false;
    let mut retry = false;
    let mut startup = false;
    let mut delay = None;
    while let Ok(request) = rx.wait(delay) {
        if let Some(next) = request {
            if on == next {
                continue;
            }
            on = next;
            retry = on;
        }
        if !on {
            let status = release(&mut helper);
            if let Some(status) = status {
                report(status);
            }
            delay = None;
            continue;
        }
        // Check early refusal after startup, then keep checking for a
        // late exit even while the UI is hidden. Log only transitions.
        delay = Some(interval);
        if let Some(child) = helper.as_mut() {
            match child.try_wait() {
                Ok(None) => {
                    if startup {
                        report(AwakeStatus::BestEffort);
                        startup = false;
                    }
                    continue;
                }
                Ok(Some(_)) => helper = None,
                Err(_) => {
                    report(AwakeStatus::Unavailable);
                    delay = None;
                    continue;
                }
            }
        } else if let Ok(child) = launch() {
            helper = Some(child);
            startup = true;
            delay = Some(Duration::from_millis(250));
            continue;
        }
        // One delayed retry per Performance session. Never spin on missing
        // tools or a desktop that refuses the request.
        report(AwakeStatus::Unavailable);
        delay = retry.then_some(interval);
        retry = false;
    }
    if let Some(status) = release(&mut helper) {
        report(status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Stdio;
    use AwakeStatus::*;

    fn sleeper() -> std::io::Result<Child> {
        Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
    }

    #[test]
    fn missing_tool_followed_by_an_early_exit_does_not_loop() {
        let (tx, rx) = requests::channel();
        let (send, reports) = crossbeam_channel::unbounded();
        let worker = std::thread::spawn(move || {
            let mut attempts = 0;
            serve(
                &rx,
                || {
                    attempts += 1;
                    match attempts {
                        1 => Err(std::io::ErrorKind::NotFound.into()),
                        2 => {
                            let mut child =
                                Command::new("/bin/sh").args(["-c", "exit 1"]).spawn()?;
                            child.wait()?;
                            Ok(child)
                        }
                        _ => sleeper(),
                    }
                },
                Duration::from_millis(10),
                |status| send.send(status).unwrap(),
            );
            attempts
        });
        let next = || reports.recv_timeout(Duration::from_secs(5)).unwrap();
        tx.send(true).unwrap();
        assert_eq!(next(), Unavailable);
        assert_eq!(next(), Unavailable);
        assert!(reports.recv_timeout(Duration::from_millis(350)).is_err());
        tx.send(false).unwrap();
        drop(tx);
        assert_eq!(worker.join().unwrap(), 2);
    }

    #[test]
    fn late_exit_is_detected_without_another_ui_frame() {
        let (tx, rx) = requests::channel();
        let (send, reports) = crossbeam_channel::unbounded();
        let (input_tx, input_rx) = crossbeam_channel::bounded(1);
        let worker = std::thread::spawn(move || {
            let mut first = true;
            serve(
                &rx,
                || {
                    let mut child = sleeper()?;
                    if first {
                        first = false;
                        input_tx.send(child.stdin.take().unwrap()).unwrap();
                    }
                    Ok(child)
                },
                Duration::from_millis(10),
                |s| send.send(s).unwrap(),
            );
        });
        let next = || reports.recv_timeout(Duration::from_secs(5)).unwrap();
        tx.send(true).unwrap();
        assert_eq!(next(), BestEffort);
        // The pipe closes *after* the startup check. The second launch
        // must happen with no UI requests, even while the window is hidden.
        drop(input_rx.try_recv().unwrap());
        assert_eq!(next(), Unavailable);
        assert_eq!(next(), BestEffort);
        drop(tx);
        worker.join().unwrap();
        assert_eq!(next(), Released);
    }

    #[test]
    fn helper_releases_on_mode_change_and_on_worker_shutdown() {
        let (tx, rx) = requests::channel();
        let (send, reports) = crossbeam_channel::unbounded();
        let worker = std::thread::spawn(move || {
            serve(&rx, sleeper, Duration::from_millis(10), |s| {
                send.send(s).unwrap()
            });
        });
        let next = || reports.recv_timeout(Duration::from_secs(5)).unwrap();
        for leave in [true, false] {
            tx.send(true).unwrap();
            assert_eq!(next(), BestEffort);
            if leave {
                tx.send(false).unwrap();
                assert_eq!(next(), Released);
            }
        }
        drop(tx);
        worker.join().unwrap();
        assert_eq!(next(), Released);
        assert!(reports.is_empty());
    }

    #[test]
    fn helper_without_an_input_pipe_is_reaped() {
        let mut helper = Some(Command::new("/bin/sleep").arg("30").spawn().unwrap());
        assert_eq!(release(&mut helper), Some(Released));
        assert!(helper.is_none());
        assert_eq!(release(&mut helper), None);
    }
}
