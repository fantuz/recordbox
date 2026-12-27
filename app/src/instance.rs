//! One copy of recordbox per library (#95). The first copy holds an exclusive lock on
//! recordbox.instance.lock in the data folder for as long as it runs. The system releases the
//! lock when the process ends, after a crash too. A second copy on the same folder finds it
//! taken, says so and exits, so two copies never write the same library, preferences or stems
//! cache. Command-line probes that exit before the window opens do not take the lock.
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::sync::OnceLock;

const FILE: &str = "recordbox.instance.lock";
/// Held until the process ends.
static HELD: OnceLock<File> = OnceLock::new();

pub enum Claim {
    Acquired,
    /// Another copy runs with this data folder.
    Busy,
    /// The folder or the lock file cannot be used: recordbox starts without the guard.
    Unavailable(std::io::Error),
}

pub fn claim(data: &Path) -> Claim {
    let file = std::fs::create_dir_all(data).and_then(|()| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data.join(FILE))
    });
    let file = match file {
        Ok(file) => file,
        Err(error) => return Claim::Unavailable(error),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = HELD.set(file);
            Claim::Acquired
        }
        Err(TryLockError::Error(error)) => Claim::Unavailable(error),
        Err(_) => Claim::Busy,
    }
}

/// Started from Explorer or Finder a second copy has no console, so it says so in a dialog.
pub fn tell_already_running() {
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("recordbox")
        .set_description("recordbox is already running with this library. Switch to its window, or quit it before starting another copy.")
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_holder_of_the_folder_is_turned_away_until_the_first_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::create_dir_all(dir.path()).unwrap();
        let first = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        first.try_lock().unwrap();
        assert!(matches!(claim(dir.path()), Claim::Busy));
        drop(first);
        let other = tempfile::tempdir().unwrap();
        assert!(matches!(claim(&other.path().join("new")), Claim::Acquired));
    }
}
