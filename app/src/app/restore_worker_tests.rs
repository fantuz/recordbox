//! File > Library > Restore Library puts the backup in place on a worker with its own
//! connection (#65). The interface connection runs none of it, refuses writes while the worker
//! replaces the library, and takes edits again once the restored library is loaded.
use super::hot_cue_persistence_tests::isolated;
use super::App;
use anyhow::{ensure, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn open() -> App {
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: true,
        },
    );
    app.prefs.auto_analysis = false;
    app
}

fn track(dir: &std::path::Path, title: &str) -> crate::model::Track {
    crate::model::Track {
        path: dir
            .join(format!("{title}.wav"))
            .to_string_lossy()
            .into_owned(),
        title: title.into(),
        ..Default::default()
    }
}

fn titles(app: &App) -> Result<Vec<String>> {
    let mut statement = app
        .db
        .conn
        .prepare("SELECT title FROM tracks ORDER BY title")?;
    let titles = statement
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(titles)
}

/// Poll as the frame does until the restore has finished, calling `each` after every poll.
fn finish(app: &mut App, mut each: impl FnMut(&mut App) -> Result<()>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.dialogs.ext.backup_job.is_some() {
        ensure!(Instant::now() < deadline, "the restore did not finish");
        crate::backup::poll(app);
        each(app)?;
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

#[test]
fn restore_replaces_the_library_on_a_worker_connection() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::restore_replaces_the_library_on_a_worker_connection"
        ),
        |dir| {
            let mut app = open();
            app.db.insert_track(&track(dir, "Backed up"))?;
            let library = std::path::PathBuf::from(app.db.active_library_path());
            let archive = dir.join("backup.zip");
            crate::backup::write_backup(
                &library,
                &crate::db::artwork_dir(),
                &archive,
                false,
                &|_, _, _| {},
                &AtomicBool::new(false),
            )?;
            app.db.insert_track(&track(dir, "Added after the backup"))?;

            // Every statement the interface connection runs from here on.
            let statements = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
            let seen = Arc::clone(&statements);
            app.db.conn.trace_v2(
                rusqlite::trace::TraceEventCodes::SQLITE_TRACE_STMT,
                Some(move |event: rusqlite::trace::TraceEvent<'_>| {
                    if let rusqlite::trace::TraceEvent::Stmt(_, sql) = event {
                        seen.lock().push(sql.to_owned());
                    }
                }),
            )?;
            app.dialogs.ext.backup_job =
                Some(crate::backup::start_restore(app.ctx.clone(), archive));
            finish(&mut app, |_| Ok(()))?;
            let done = app.dialogs.ext.backup_done.clone().unwrap_or_default().1;
            ensure!(done.starts_with("Collection was restored."), "{done}");
            let heavy: Vec<String> = statements
                .lock()
                .iter()
                .filter(|sql| sql.to_ascii_uppercase().contains("VACUUM"))
                .cloned()
                .collect();
            ensure!(
                heavy.is_empty(),
                "the interface connection ran the restore's copy itself: {heavy:?}"
            );
            ensure!(
                titles(&app)? == vec!["Backed up".to_owned()],
                "{:?}",
                titles(&app)?
            );
            ensure!(app.tracks.len() == 1, "the collection view was reloaded");
            let query_only: bool = app
                .db
                .conn
                .query_row("PRAGMA query_only", [], |r| r.get(0))?;
            ensure!(!query_only, "edits are accepted again");
            app.db.set_setting_checked("after_restore", "1")?;
            let kept = std::fs::read_dir(crate::db::data_dir().join("backups"))?.count();
            ensure!(kept == 1, "one copy of the library as it was: {kept}");
            Ok(())
        },
    )
}

#[test]
fn the_interface_refuses_writes_while_the_worker_replaces_the_library() -> Result<()> {
    isolated(
        concat!(
            module_path!(),
            "::the_interface_refuses_writes_while_the_worker_replaces_the_library"
        ),
        |dir| {
            let mut app = open();
            app.db.insert_track(&track(dir, "Backed up"))?;
            let library = std::path::PathBuf::from(app.db.active_library_path());
            let archive = dir.join("backup.zip");
            crate::backup::write_backup(
                &library,
                &crate::db::artwork_dir(),
                &archive,
                false,
                &|_, _, _| {},
                &AtomicBool::new(false),
            )?;
            app.db.insert_track(&track(dir, "Present"))?;

            // First pass: another connection's write holds the worker's replacement back; cancel it
            // meanwhile. Until the interface has taken the outcome, its connection writes nothing.
            let blocker = rusqlite::Connection::open(&library)?;
            blocker.execute_batch("BEGIN IMMEDIATE;")?;
            app.dialogs.ext.backup_job = Some(crate::backup::start_restore(
                app.ctx.clone(),
                archive.clone(),
            ));
            let mut held = false;
            finish(&mut app, |app| {
                if let Some(job) = app
                    .dialogs
                    .ext
                    .backup_job
                    .as_ref()
                    .filter(|job| job.applying)
                {
                    held = true;
                    job.cancel.store(true, Ordering::Relaxed);
                    let query_only: bool = app
                        .db
                        .conn
                        .query_row("PRAGMA query_only", [], |r| r.get(0))?;
                    ensure!(
                        query_only,
                        "the interface connection is query-only during the replacement"
                    );
                    ensure!(
                        app.db.set_setting_checked("during_restore", "1").is_err(),
                        "a write was accepted"
                    );
                    ensure!(
                        app.library_write_pause.is_some(),
                        "queued edits and saves are held"
                    );
                }
                Ok(())
            })?;
            blocker.execute_batch("ROLLBACK;")?;
            drop(blocker);
            ensure!(held, "the restore went through the worker phase");
            let done = app.dialogs.ext.backup_done.clone().unwrap_or_default().1;
            ensure!(
                done.contains("The present library was not changed"),
                "{done}"
            );
            let mut names = titles(&app)?;
            names.sort();
            ensure!(
                names == vec!["Backed up".to_owned(), "Present".to_owned()],
                "{names:?}"
            );
            ensure!(app.db.setting_checked("during_restore")?.is_none());
            let query_only: bool = app
                .db
                .conn
                .query_row("PRAGMA query_only", [], |r| r.get(0))?;
            ensure!(
                !query_only,
                "edits are accepted again after a cancelled restore"
            );
            app.db.set_setting_checked("after_cancel", "1")?;
            app.refresh_library_writer();
            ensure!(
                app.library_write_pause.is_none(),
                "the write pause ends with the restore"
            );

            // Second pass completes.
            app.dialogs.ext.backup_job =
                Some(crate::backup::start_restore(app.ctx.clone(), archive));
            finish(&mut app, |_| Ok(()))?;
            ensure!(
                titles(&app)? == vec!["Backed up".to_owned()],
                "{:?}",
                titles(&app)?
            );
            Ok(())
        },
    )
}
