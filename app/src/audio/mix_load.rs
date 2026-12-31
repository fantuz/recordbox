//! Library pressure for the unattended mix. This worker analyses decoded PCM
//! and exercises the catalog writes directly, without a UI or import queue.
use crate::analysis::{analyze_decoded, AnalysisSettings};
use crate::audio::Decoded;
use crate::db::Db;
use crate::model::Track;
use anyhow::{ensure, Context, Result};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::thread::{self, JoinHandle};

#[must_use]
pub(super) struct Load {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<usize>>>,
}

pub(super) fn start(tracks: &[Arc<Decoded>]) -> Load {
    assert!((1..=4).contains(&tracks.len()));
    let tracks = tracks.to_vec();
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = stop.clone();
    let (ready, started) = mpsc::sync_channel(1);
    let worker = thread::Builder::new()
        .name("mix-library".into())
        .spawn(move || exercise(&tracks, &cancel, ready))
        .unwrap();
    let load = Load {
        stop,
        worker: Some(worker),
    };
    if started.recv().is_err() {
        load.finish(); // Surface the worker's actual startup failure.
        panic!("library worker exited before signalling readiness");
    }
    load
}

impl Load {
    pub(super) fn finish(mut self) {
        self.stop.store(true, Ordering::Release);
        let count = self.worker.take().unwrap().join().unwrap().unwrap();
        assert!(count > 0, "no library pass finished during playback");
        println!("MIX_LIBRARY committed_and_verified={count} reopen=ok");
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        // A failed render must not leave the worker or its database behind.
        if let Some(worker) = self.worker.take() {
            self.stop.store(true, Ordering::Release);
            let _ = worker.join();
        }
    }
}

fn exercise(
    tracks: &[Arc<Decoded>],
    stop: &AtomicBool,
    ready: mpsc::SyncSender<()>,
) -> Result<usize> {
    crate::jobs::lower_compute_priority();
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("library.db");
    let db = Db::open(&path)?;
    let reader = Db::open_import_worker(&path)?;
    let mut inputs = Vec::new();
    for (index, source) in tracks.iter().enumerate() {
        // Bound both memory and shutdown latency to one short analysis pass.
        ensure!((8_000..=192_000).contains(&source.sr) && source.frames() > 0);
        let frames = source.frames().min(12 * source.sr as usize);
        let clip = Decoded {
            sr: source.sr,
            samples: source.samples[..frames * 2].to_vec(),
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        };
        let mut track = Track {
            path: format!("mix-{index}.wav"),
            key: -1,
            ..Track::default()
        };
        track.id = db.insert_track(&track)?;
        inputs.push((track, clip));
    }
    let settings = AnalysisSettings {
        model_grid_mode: 0,
        ..Default::default()
    };
    let mut verified = 0;
    ready.send(())?;
    while !stop.load(Ordering::Acquire) {
        let (track, clip) = &mut inputs[verified % tracks.len()];
        let analysis = analyze_decoded(clip, &settings);
        let id = track.id;
        track.duration = analysis.duration;
        track.raw_samples = analysis.raw_samples;
        track.sample_rate = analysis.sample_rate;
        track.bpm = analysis.bpm;
        track.gain_db = analysis.gain_db;
        track.set_key(analysis.key);
        track.analyzed = 1;
        let preview = analysis.wave.preview_bytes(400);
        let tx = db.conn.unchecked_transaction()?;
        db.save_analysis_metadata(track)?;
        db.set_peak(id, analysis.peak)?;
        db.save_wave(id, &analysis.wave, &preview)?;
        if let Some(grid) = &analysis.grid {
            db.save_grid(id, grid)?;
        }
        tx.commit()?;

        let row = reader.track_checked(id)?.context("missing analysis")?;
        ensure!(
            row.analyzed == 1
                && row.sample_rate == clip.sr
                && row.raw_samples == clip.raw_frames as u64
        );
        ensure!(row.key == analysis.key && row.bpm == analysis.bpm);
        ensure!(reader.peak(id) == Some(analysis.peak));
        ensure!(reader.grid_checked(id)?.is_some() == analysis.grid.is_some());
        ensure!(reader.wave(id).context("missing waveform")?.frames == analysis.wave.frames);
        ensure!(reader.previews()?.get(&id) == Some(&preview));
        // Exclude any pass completed only while the caller was joining us.
        if !stop.load(Ordering::Acquire) {
            verified += 1;
        }
    }
    drop(reader);
    drop(db);
    let reopened = Db::open_import_worker(&path)?;
    let status: String = reopened
        .conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(status == "ok");
    ensure!(reopened.previews()?.len() >= verified.min(tracks.len()));
    drop(reopened);
    temp.close()?;
    Ok(verified)
}
