//! A preparation check reads the selected library snapshot without holding the deck UI.
use crate::db::Db;
use eframe::egui::{Context, ViewportId};
use rusqlite::{Connection, OpenFlags};
use std::{collections::HashSet, path::Path, sync::mpsc};

type Missing = Result<HashSet<i64>, String>;

#[derive(Default)]
pub(super) enum GridReview {
    #[default]
    Unchecked,
    Reading(mpsc::Receiver<Missing>),
    Checked(Missing),
}

fn read(path: &Path, ids: &[i64]) -> anyhow::Result<HashSet<i64>> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    Ok(Db { conn }.missing_grids(ids)?.into_iter().collect())
}

impl GridReview {
    pub(super) fn check(&mut self, db: &Db, ids: &[i64], ctx: &Context) {
        if matches!(self, Self::Reading(_)) {
            return;
        }
        let Some(path) = db
            .conn
            .path()
            .filter(|p| !p.is_empty())
            .map(std::path::PathBuf::from)
        else {
            *self = Self::Checked(Err(
                "The active library has no readable database path.".into()
            ));
            return;
        };
        let ids = ids.to_vec();
        let (tx, rx) = mpsc::channel();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        *self = match std::thread::Builder::new()
            .name("review-beat-grids".into())
            .spawn(move || {
                let result = read(&path, &ids).map_err(|e| e.to_string());
                let _ = tx.send(result);
                ctx.request_repaint_of(viewport);
                ctx.request_repaint_of(ViewportId::ROOT);
            }) {
            Ok(_) => Self::Reading(rx),
            Err(e) => Self::Checked(Err(e.to_string())),
        };
    }

    pub(super) fn poll(&mut self) {
        if let Self::Reading(rx) = self {
            *self = match rx.try_recv() {
                Ok(result) => Self::Checked(result),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Self::Checked(Err("Grid check stopped.".into()))
                }
                Err(mpsc::TryRecvError::Empty) => return,
            };
        }
    }

    pub(super) fn status(&self, id: i64) -> &'static str {
        match self {
            Self::Checked(Ok(missing)) if missing.contains(&id) => "missing or unreadable",
            Self::Checked(Ok(_)) => "anchors present",
            Self::Checked(Err(_)) => "unavailable",
            Self::Unchecked => "unchecked",
            Self::Reading(_) => "checking",
        }
    }
}
