use super::*;
use crate::phrase::{AnalysisJob, Phrase, Structure};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn wait_for_phrases(app: &mut App) {
    let start = Instant::now();
    while app.deck.phrase_job.is_some() {
        app.poll_phrases();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn deck_load_prefers_native_waveforms_and_vocals_with_local_fallback() -> anyhow::Result<()> {
    super::hot_cue_persistence_tests::isolated(
        concat!(
            module_path!(),
            "::deck_load_prefers_native_waveforms_and_vocals_with_local_fallback"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: false,
                },
            );
            app.prefs.stems_auto_separate = false;
            app.prefs.vocal_analysis = false;
            app.prefs.phrase_analysis = false;
            let path = dir.join("native-tone.wav");
            let samples = 44_100;
            crate::demo::write_wav(&path, 44_100, &vec![0.1; samples * 2])?;
            let path = path.to_str().unwrap();
            let id = app.db.insert_track(&Track {
                path: path.into(),
                duration: 1.0,
                analyzed: 1,
                ..Default::default()
            })?;
            app.db.save_vocal(id, &[3, 4])?;
            let base = dir.join("ANLZ0000");
            app.db.set_rb_analysis_base(path, Some(&base))?;
            let overrides = crate::export::anlz::Overrides {
                sections: Default::default(),
                grid_same: false,
                pssi: None,
                device: Default::default(),
                pvdi: Some(crate::export::anlz::pvdi(&[0, 1, 2])),
            };
            let native = crate::export::anlz::build_with(
                "/Contents/native-tone.wav",
                &[],
                &Waveform::default(),
                &[],
                samples as u64,
                44_100,
                Some(&overrides),
            );
            let sidecar = base.with_extension("2EX");
            std::fs::write(&sidecar, native.ex2)?;
            assert!(app.reload_tracks());

            app.load_track_here(id);
            app.shot_wait_load();
            assert!(app.deck.audio.is_some());
            let (detail, overview) = app
                .deck
                .rb_wave
                .as_deref()
                .expect("native detail and overview");
            assert!(!detail.is_empty());
            assert_eq!(overview.len(), 1200);
            assert_eq!(app.deck.vocal.as_ref().unwrap().1, [0, 1, 2]);

            std::fs::write(&sidecar, b"invalid ANLZ")?;
            app.load_track_here(id);
            app.shot_wait_load();
            assert!(app.deck.audio.is_some());
            assert!(app.deck.rb_wave.is_none());
            assert_eq!(app.deck.vocal.as_ref().unwrap().1, [3, 4]);
            Ok(())
        },
    )
}

#[test]
fn changed_grid_replaces_native_and_pending_phrases_but_preserves_a_dj_edit() -> anyhow::Result<()>
{
    super::hot_cue_persistence_tests::isolated(
        concat!(
            module_path!(),
            "::changed_grid_replaces_native_and_pending_phrases_but_preserves_a_dj_edit"
        ),
        |dir| {
            let mut app = App::open_library(
                &Default::default(),
                None,
                crate::DeckOptions {
                    disable_play: true,
                    disable_load: true,
                },
            );
            app.prefs.phrase_analysis = true;
            app.prefs.classic_phrase_estimator = true;
            let path = dir.join("phrase-tone.wav");
            let path = path.to_str().unwrap();
            let id = app.db.insert_track(&Track {
                path: path.into(),
                duration: 40.0,
                analyzed: 1,
                ..Default::default()
            })?;
            app.reload_tracks();
            let rate = 8000u32;
            let frames = rate as usize * 40;
            let audio = Arc::new(Decoded {
                sr: rate,
                samples: vec![0.1; frames * 2],
                raw_frames: frames,
                damaged: 0,
                truncated: false,
            });
            app.deck.track = Some(id);
            app.deck.duration = audio.duration();
            app.deck.audio = Some(audio.clone());
            let original = BeatGrid::constant(0.1, 120.0, 1);
            app.set_deck_grid(original.clone(), false);
            let source = Structure {
                mood: 3,
                phrases: vec![Phrase { beat: 9, kind: 8 }],
                end_beat: 80,
                rb: None,
            };
            let overrides = crate::export::anlz::Overrides {
                sections: Default::default(),
                grid_same: false,
                pssi: Some(crate::phrase::pssi(&source)),
                device: Default::default(),
                pvdi: None,
            };
            let native = crate::export::anlz::build_with(
                "/Contents/phrase-tone.wav",
                &app.deck.beats,
                &Waveform::default(),
                &[],
                0,
                rate,
                Some(&overrides),
            );
            let base = dir.join("ANLZ0000");
            std::fs::write(base.with_extension("DAT"), native.dat)?;
            std::fs::write(base.with_extension("EXT"), native.ext)?;
            app.db.set_rb_analysis_base(path, Some(&base))?;
            app.start_deck_phrases(audio, Db::rb_analysis_base);
            wait_for_phrases(&mut app);
            assert_eq!(app.deck.phrases.as_ref(), Some(&source));

            // Simulate an old result queued immediately before replacing the interior timing.
            let install_old_job = |app: &mut App| {
                let (tx, rx) = crossbeam_channel::bounded(1);
                tx.send((id, Some(source.clone()))).unwrap();
                let cancel = Arc::new(AtomicBool::new(false));
                app.deck.phrase_job = Some(AnalysisJob::Running {
                    result: rx,
                    cancel: cancel.clone(),
                });
                cancel
            };
            let canceled = install_old_job(&mut app);
            let mut revised = original.clone();
            revised.anchors.extend([
                GridAnchor {
                    time: 8.14,
                    bpm: 120.0,
                    beat: 1,
                },
                GridAnchor {
                    time: 16.1,
                    bpm: 120.0,
                    beat: 1,
                },
            ]);
            app.set_deck_grid(revised.clone(), true);
            assert!(canceled.load(Ordering::Relaxed));
            assert!(app.deck.phrases.is_none());
            wait_for_phrases(&mut app);
            let inferred = app
                .deck
                .phrases
                .clone()
                .expect("replacement grid received phrases");
            assert_eq!(inferred.mood, 1);
            assert!(!app.deck.x.phrases_edited);

            let canceled = install_old_job(&mut app);
            let edited = Structure {
                mood: 2,
                phrases: vec![Phrase { beat: 5, kind: 9 }],
                end_beat: 80,
                rb: None,
            };
            app.store_phrases(id, Some(edited.clone()));
            assert!(canceled.load(Ordering::Relaxed));
            app.set_deck_grid(original, true);
            app.poll_phrases();
            assert!(app.deck.phrase_job.is_none() && app.deck.x.phrases_edited);
            assert_eq!(app.deck.phrases.as_ref(), Some(&edited));
            assert_eq!(app.stored_phrases(id), Some(edited));
            Ok(())
        },
    )
}
