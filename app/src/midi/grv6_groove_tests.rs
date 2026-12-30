//! Replay published DDJ-GRV6 messages through the same CSV import and MIDI routing as a
//! connected controller. Read feedback from the port's queue before it reaches the OS.
use super::*;
use crate::groove::{Engine, GcClip};

const DEVICE: &str = "DDJ-GRV6";
const FIXTURE: &[u8] = include_bytes!("../../../docs/studies/DDJ-GRV6-groove-check.csv");

struct Replay {
    hub: Arc<Hub>,
    device: Arc<Device>,
    events: crossbeam_channel::Receiver<UiEvent>,
}

impl Replay {
    fn new() -> Self {
        Self::with_decks(std::array::from_fn(|_| {
            Arc::new(Mutex::new(PlayState::default()))
        }))
    }

    fn with_decks(decks: [Arc<Mutex<PlayState>>; 4]) -> Self {
        Self::with_map(decks, FIXTURE)
    }

    fn with_map(decks: [Arc<Mutex<PlayState>>; 4], csv: &[u8]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let (mut hub, events) = Hub::new(decks, tmp.path().into(), true);
        let setup = Arc::get_mut(&mut hub).unwrap();
        setup.factory_dirs.clear();
        setup.native_user_dirs.clear();
        hub.write_override(DEVICE, csv).unwrap();
        let (map, factory) = hub.load_map(DEVICE);
        assert!(!factory);
        assert_eq!(map.rejected, 0);
        let device = Device::mapped(DEVICE, DEVICE.to_owned(), map, factory, None);
        device
            .output_ready
            .store(true, std::sync::atomic::Ordering::Relaxed);
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 4;
        Self {
            hub,
            device,
            events,
        }
    }

    fn send(&self, bytes: [u8; 3]) {
        self.hub.input_message(&self.device, bytes, 0.0, 0, 0);
    }

    fn value(&self, expected: Act, deck: u8) -> Val {
        let Ok(UiEvent::Control {
            tag,
            deck: actual,
            val,
            ..
        }) = self.events.try_recv()
        else {
            panic!("missing {expected:?} for deck {deck}");
        };
        assert_eq!(registry().get(tag).unwrap().act, expected);
        assert_eq!(actual, deck);
        assert!(self.events.is_empty());
        val
    }

    fn feedback(&self, app: &mut App) -> Vec<[u8; 3]> {
        apply_pending(app, &self.hub);
        leds(app, &self.hub);
        let mut port = self.device.out.lock();
        std::iter::from_fn(|| port.queue.pop()).collect()
    }

    fn click(&self, app: &mut App, channel: u8, note: u8) -> Vec<[u8; 3]> {
        self.send([0x90 | channel, note, 127]);
        self.send([0x90 | channel, note, 0]);
        self.feedback(app)
    }
}

#[test]
fn published_groove_buttons_route_to_the_named_actions_on_each_deck() {
    let replay = Replay::new();
    for channel in 0..4 {
        let deck = channel + 1;
        let note_on = 0x90 | channel;
        for (note, action) in [
            (0x00, Act::DrumSwap(0)),
            (0x01, Act::DrumSwap(1)),
            (0x02, Act::DrumSwap(2)),
            (0x03, Act::DrumSwap(3)),
            (0x08, Act::DrumCapture),
            (0x24, Act::DrumRelease),
        ] {
            replay.send([note_on, note, 127]);
            assert_eq!(replay.value(action, deck), Val::On(true, 127));
            replay.send([note_on, note, 0]);
            assert_eq!(replay.value(action, deck), Val::On(false, 0));
        }
    }
    // Button feedback follows the resulting slot and capture state. A held lever has no LED.
    assert_eq!(replay.device.out.lock().queue.pop(), None);
}

#[test]
fn gain_joins_the_two_published_ccs_independently_on_all_four_channels() {
    let replay = Replay::new();
    let cases = [
        (0x00, 0x00, 0),
        (0x40, 0x00, 8192),
        (0x7f, 0x7f, 16383),
        (0x28, 0x13, 5139),
    ];
    for round in 0..4 {
        // Leave a different MSB pending on each deck, then deliver the LSBs in reverse order.
        for channel in 0..4u8 {
            let (msb, _, _) = cases[(round + usize::from(channel)) % cases.len()];
            replay.send([0xB0 | channel, 0x12, msb]);
        }
        assert!(replay.events.is_empty());
        for channel in (0..4u8).rev() {
            let (_, lsb, raw) = cases[(round + usize::from(channel)) % cases.len()];
            replay.send([0xB0 | channel, 0x32, lsb]);
            let val = replay.value(Act::DrumGain, channel + 1);
            assert_eq!(
                val,
                Val::Abs {
                    v: raw,
                    lo: 0,
                    mid: 8192,
                    hi: 16383
                }
            );
            match raw {
                0 => assert_eq!(val.unit(), Some(0.0)),
                8192 => assert_eq!(val.unit(), Some(0.5)),
                16383 => assert_eq!(val.unit(), Some(1.0)),
                _ => {}
            }
        }
    }
}

#[test]
fn groove_packets_update_app_gain_slots_capture_and_led_feedback() {
    // A fresh process isolates the library, engine globals and settings from other tests.
    const TEST: &str =
        "midi::grv6_groove_tests::groove_packets_update_app_gain_slots_capture_and_led_feedback";
    const CHILD: &str = "RECORDBOX_GRV6_TEST_PROFILE";
    let Some(profile) = std::env::var_os(CHILD) else {
        let tmp = tempfile::tempdir().unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(CHILD, tmp.path())
            .env("PREPDECK_DATA", tmp.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    };
    assert_eq!(std::env::var_os("PREPDECK_DATA"), Some(profile.clone()));
    let mut app = App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: false,
        },
    );
    // The Player was constructed without opening an audio stream. Enable the UI commands
    // without starting the player, MIDI scanner, UI poll loop or model-download services.
    app.deck_options.disable_play = false;
    app.prefs.app_mode = 1;
    app.prefs.perf_four = true;
    app.prefs.show_stems = true;
    app.prefs.groove.enable = true;
    app.prefs.groove.panel = true;
    app.prefs.groove.auto_import = false;
    app.prefs.groove.capture_dir = Path::new(&profile)
        .join("captures")
        .to_string_lossy()
        .into_owned();

    let replay = Replay::with_decks(app.player.decks.clone());
    replay.hub.devices.lock().push(replay.device.clone());
    app.midi.rx = Some(replay.events.clone());
    let startup = replay.feedback(&mut app);
    assert_eq!(startup.len(), 4 * 5);
    assert!(startup.iter().all(|msg| msg[2] == 0));
    for (n, engine) in crate::groove::ENGINES.iter().enumerate() {
        *engine.lock() = Some(Box::new(Engine::new(n)));
    }
    app.groove_poll();

    let clip = GcClip {
        audio: Arc::new(crate::audio::Decoded {
            sr: 44100,
            samples: vec![0.0; 256],
            raw_frames: 128,
            damaged: 0,
            truncated: false,
        }),
        bpm: 120.0,
        gain: 1.0,
        first_beat: 0.0,
    };
    for channel in 0..4u8 {
        let n = usize::from(channel);
        let bank = n % 2;
        app.gc.set.decks[n].bank = bank as u8;
        {
            let mut engine = crate::groove::ENGINES[n].lock();
            for row in 0..4 {
                engine
                    .as_mut()
                    .unwrap()
                    .set_clip(row, bank, Some(clip.clone()));
                app.gc.wave[n][4 * bank + row] = Some(vec![0; 16]);
            }
        }
        for (msb, lsb, percent) in [
            (0, 0, 0.0),
            (64, 0, 50.0),
            (40, 19, 50.0 * 5139.0 / 8192.0),
            (127, 127, 100.0),
        ] {
            let old = app.gc.gain;
            replay.send([0xb0 | channel, 0x12, msb]);
            assert!(replay.feedback(&mut app).is_empty());
            assert_eq!(app.gc.gain, old);
            replay.send([0xb0 | channel, 0x32, lsb]);
            assert!(replay.feedback(&mut app).is_empty());
            let mut wanted = old;
            wanted[n] = percent;
            assert_eq!(app.gc.gain, wanted);
            app.groove_poll();
            assert_eq!(
                crate::groove::ENGINES[n].lock().as_ref().unwrap().gain,
                crate::groove::knob_gain(percent)
            );
        }
        for note in 0..4u8 {
            let slot = bank * 4 + usize::from(note);
            assert_eq!(
                replay.click(&mut app, channel, note),
                [[0x90 | channel, note, 127]]
            );
            assert!(app.groove_is_played(n, slot));
            assert!(!app.groove_is_played(n, (slot + 4) % 8));
            assert_eq!(
                replay.click(&mut app, channel, 0x08),
                [[0x90 | channel, 0x08, 127]]
            );
            assert_eq!(app.gc.capture_on, Some(channel));
            // A rejected capture (no source track) must not toggle the running drum loop.
            assert!(replay.click(&mut app, channel, note).is_empty());
            assert!(app.groove_is_played(n, slot));
            assert_eq!(
                replay.click(&mut app, channel, 0x08),
                [[0x90 | channel, 0x08, 0]]
            );
            assert_eq!(app.gc.capture_on, None);
            assert_eq!(
                replay.click(&mut app, channel, note),
                [[0x90 | channel, note, 0]]
            );
            assert!(!app.groove_is_played(n, slot));
        }
    }
    assert_eq!(replay.click(&mut app, 3, 0x08), [[0x93, 0x08, 127]]);
    app.prefs.perf_four = false;
    app.groove_poll();
    assert_eq!(app.gc.capture_on, None);
    assert_eq!(replay.feedback(&mut app), [[0x93, 0x08, 0]]);
    app.deck_options.disable_load = true;
    assert!(replay.click(&mut app, 0, 0x08).is_empty());
    assert_eq!(app.gc.capture_on, None);
    app.deck_options.disable_play = true;
    assert!(replay.click(&mut app, 0, 0x00).is_empty());
    assert!(!app.groove_is_played(0, 0));
    assert!(!Path::new(&app.prefs.groove.capture_dir).exists());
    check_successful_capture(&mut app, &replay, Path::new(&profile));
    check_new_groove_controls(&mut app);
}

fn check_successful_capture(app: &mut App, replay: &Replay, profile: &Path) {
    const RATE: usize = 8000;
    const START: usize = 1024;
    const FRAMES: usize = 2 * RATE; // Four beats at 120 BPM.
    app.deck_options = crate::DeckOptions::default();
    app.prefs.groove.capture_stem = 2; // Capture the full mix from the armed deck.
    for (n, title, sign) in [(0, "Decoy", -1.0), (1, "Source", 1.0)] {
        let path = profile.join(format!("{title}.wav"));
        let stereo: Vec<f32> = (0..3 * RATE)
            .flat_map(|frame| {
                let level = sign * (0.25 + (frame % 257) as f32 / 1024.0);
                [level, -level / 2.0]
            })
            .collect();
        crate::demo::write_wav(&path, RATE as u32, &stereo).unwrap();
        let audio = Arc::new(crate::audio::decode_file(path.to_str().unwrap()).unwrap());
        let id = app
            .db
            .insert_track(&Track {
                title: title.into(),
                path: path.to_str().unwrap().into(),
                duration: audio.duration(),
                ..Default::default()
            })
            .unwrap();
        let deck = app.deck_of_mut(n);
        deck.track = Some(id);
        deck.duration = audio.duration();
        deck.audio = Some(audio.clone());
        let mut player = app.player.decks[usize::from(n)].lock();
        player.audio = Some(audio);
        player.pos = START as f64;
    }
    app.reload_tracks();
    let dir = Path::new(&app.prefs.groove.capture_dir).to_owned();
    {
        let mut src = app.player.decks[1].lock();
        src.pos = (START + 400) as f64;
        src.loop_range = Some((START as f64 / RATE as f64, 1.5));
    }
    // The playhead and loop change before the UI drains the MIDI press.
    replay.send([0x91, 0x08, 127]);
    replay.send([0x81, 0x08, 0]);
    {
        let mut src = app.player.decks[1].lock();
        src.pos = (START + RATE) as f64;
        src.loop_range = None;
    }
    assert_eq!(replay.feedback(app), [[0x91, 0x08, 127]]);
    assert_eq!(
        app.groove_capture_span(1).unwrap().0,
        START as f64 / RATE as f64
    );
    assert_eq!(replay.click(app, 0, 0x02), [[0x90, 0x02, 127]]);
    assert!(app.groove_is_played(0, 2));
    assert_eq!(app.gc.capture_on, Some(1));
    assert!(!dir.exists());

    app.prefs.groove.load_lock = false;
    app.groove_slot_play(1, 6);
    assert!(app.groove_is_played(1, 6));
    replay.feedback(app);
    assert!(replay.click(app, 1, 0x02).is_empty());
    assert_eq!(app.gc.capture_on, Some(1));
    assert!(
        !dir.exists(),
        "a playing slot cannot be replaced with a capture"
    );
    app.groove_slot_play(1, 6);
    replay.feedback(app);
    assert_eq!(replay.click(app, 1, 0x02), [[0x91, 0x08, 0]]);
    assert_eq!(app.gc.capture_on, None);
    let path = dir.join("Source_capture.wav");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let captured = crate::audio::decode_file(path.to_str().unwrap()).unwrap();
    assert_eq!((captured.sr, captured.frames()), (RATE as u32, FRAMES));
    let source = crate::audio::decode_file(profile.join("Source.wav").to_str().unwrap()).unwrap();
    // Check the exact source window on both channels, including the 1 ms
    // taper. Dither can move a rounded PCM16 value by one code in either direction.
    let window = &source.samples[2 * START..2 * (START + FRAMES)];
    assert_eq!(&captured.samples[..2], &[0.0; 2]);
    assert_eq!(&captured.samples[2 * (FRAMES - 1)..], &[0.0; 2]);
    let fade = RATE / 1000;
    let mut dithered = false;
    for (i, (&actual, &original)) in captured.samples.iter().zip(window).enumerate() {
        let frame = i / 2;
        let edge = frame.min(FRAMES - 1 - frame);
        let t = edge.min(fade) as f32 / fade as f32;
        let gain = t * t * (3.0 - 2.0 * t);
        let expected = (original * gain * 32767.0).round() / 32768.0;
        dithered |= edge >= fade && actual != expected;
        assert!(
            (actual - expected).abs() <= 1.0 / 32768.0,
            "sample {i}: {actual} vs {expected}"
        );
    }
    assert!(dithered, "the saved loop should include PCM16 dither");
    // Only deck 2, bank B, slot 3 gains an assignment, including after reading the saved XML.
    let saved = crate::groove::Settings::load();
    let assigned: Vec<_> = saved
        .decks
        .iter()
        .enumerate()
        .flat_map(|(n, deck)| {
            deck.slots
                .iter()
                .enumerate()
                .filter_map(move |(i, slot)| slot.as_ref().map(|info| (n, i, info)))
        })
        .collect();
    assert_eq!(assigned.len(), 1);
    let (deck, slot, info) = assigned[0];
    assert_eq!((deck, slot, info.length), (1, 6, FRAMES as i64));
    assert_eq!(Path::new(&info.url), path);
    assert_eq!(app.groove_slot(1, 6).unwrap().url, info.url);

    // The second deck may opt in as a destination without changing which deck supplies audio.
    app.prefs.groove.midi_capture_across_decks = true;
    app.player.decks[1].lock().pos = START as f64;
    let dest_bank = usize::from(app.gc.set.decks[0].bank);
    assert_eq!(replay.click(app, 1, 0x08), [[0x91, 0x08, 127]]);
    assert_eq!(replay.click(app, 0, 0x01), [[0x91, 0x08, 0]]);
    assert_eq!(app.gc.capture_on, None);
    let info = app.groove_slot(0, dest_bank * 4 + 1).unwrap();
    assert_eq!(Path::new(&info.url), dir.join("Source_capture(1).wav"));
    assert_eq!(info.length, FRAMES as i64);
    assert!(!app.groove_is_played(0, dest_bank * 4 + 1));

    // A different controller can learn a relative encoder without changing GRV6 factory bytes.
    let ctl = Replay::with_map(
        app.player.decks.clone(),
        b"@file,1,DDJ-GRV6\nDrumSwapCaptureLengthStep,,Rotary,B015,0,1,2,3,,,,,,,\n",
    );
    app.midi.rx = Some(ctl.events.clone());
    ctl.send([0xb0, 0x15, 127]);
    ctl.feedback(app);
    assert_eq!(app.gc.capture_len, 32);
    ctl.send([0xb0, 0x15, 1]);
    ctl.feedback(app);
    assert_eq!(app.gc.capture_len, 4);
}

fn active_drum_pad(n: usize) -> Option<crate::groove::DrumBeat> {
    crate::groove::ENGINES[n]
        .lock()
        .as_deref()
        .and_then(Engine::beat_fx)
}

fn check_rendered_deck(app: &mut App, replay: &Replay) {
    const RATE: u32 = 44100;
    let frames = 2 * RATE as usize;
    let stereo = |left: f32, right: f32| {
        Arc::new(crate::audio::Decoded {
            sr: RATE,
            samples: [left, right].repeat(frames),
            raw_frames: frames,
            damaged: 0,
            truncated: false,
        })
    };
    let mut parts = Vec::with_capacity(frames * 8);
    for (left, right) in [(0.16, -0.08), (0.08, -0.09), (0.11, -0.04), (0.13, -0.15)] {
        parts.extend(vec![left; frames]);
        parts.extend(vec![right; frames]);
    }
    let stems = Arc::new(crate::stems::Stems {
        len: frames,
        data: parts,
    });
    let progressive = crate::stems::Live::test_prefix(frames, &stems.data, 16384);
    let track = stereo(0.48, -0.36);
    let mut deck = PlayState::default();
    deck.deck_no = 1;
    deck.playing = true;
    deck.volume = 1.0;
    deck.stems = Some(stems);
    deck.audio = Some(track.clone());
    let mut other = PlayState::default();
    other.deck_no = 3;
    other.playing = true;
    other.volume = 1.0;
    other.audio = Some(track);
    let render = |s: &mut PlayState, n: usize| {
        let mut out = vec![0.0; n * 2];
        for block in out.chunks_mut(256 * 2) {
            crate::audio::render_deck(s, block, 2, RATE);
        }
        out
    };
    let expect = |out: &[f32], k: usize, l: f32, r: f32| {
        assert!(
            (out[k * 2] - l).abs() < 0.002 && (out[k * 2 + 1] - r).abs() < 0.002,
            "frame {k}: {:?} vs {l},{r}",
            &out[k * 2..k * 2 + 2]
        );
    };

    // One deck has four distinct stereo stems and an extra stereo swap. The neighbour plays only its original.
    app.groove_set_multi(1, true);
    app.groove_set_deck_gain(1, 50.0); // Unity after the earlier hardware gain sweep.
    let mut engine = Engine::new(1);
    engine.prepare_fx();
    engine.set_clip(
        0,
        0,
        Some(GcClip {
            audio: stereo(0.09, -0.12),
            bpm: 120.0,
            gain: 1.0,
            first_beat: 0.0,
        }),
    );
    *crate::groove::ENGINES[1].lock() = Some(Box::new(engine));
    app.groove_poll();
    crate::groove::ENGINES[1]
        .lock()
        .as_mut()
        .unwrap()
        .launch(0, 0);
    expect(&render(&mut deck, 1024), 900, 0.57, -0.48);
    replay.send([0x91, 0x31, 127]); // 1/4 beat at 120 BPM = 5512.5 output frames.
    let out = render(&mut deck, 8000);
    expect(&out, 1378, 0.57, -0.48);
    expect(&out, 4134, 0.32, -0.28); // Bass, instruments and vocals survive the closed gate.
    expect(&out, 6890, 0.57, -0.48);
    let untouched = render(&mut other, 8000);
    expect(&untouched, 1378, 0.48, -0.36);
    expect(&untouched, 4134, 0.48, -0.36);
    replay.send([0x81, 0x31, 49]);
    expect(&render(&mut deck, 1024), 900, 0.57, -0.48);
    assert_eq!(deck.pos, 10048.0);

    crate::groove::ENGINES[1]
        .lock()
        .as_mut()
        .unwrap()
        .stop_all();
    render(&mut deck, 512);
    deck.stems = None;
    replay.send([0x91, 0x30, 127]);
    let out = render(&mut deck, 5500);
    for k in [600, 2100, 3700, 4850] {
        expect(&out, k, 0.48, -0.36);
    }
    // While the pad stays down, a completed region of a progressive separation can supply drums.
    deck.stem_preview = Some(progressive);
    deck.pos = 4096.0;
    let out = render(&mut deck, 5000);
    expect(&out, 600, 0.48, -0.36);
    expect(&out, 2100, 0.32, -0.28);
    deck.pos = 26000.0; // Outside the published prefix.
    let out = render(&mut deck, 5000);
    expect(&out, 600, 0.48, -0.36);
    expect(&out, 2100, 0.48, -0.36);
    replay.send([0x91, 0x30, 0]);
    replay.feedback(app);
}

fn check_new_groove_controls(app: &mut App) {
    use crate::groove::DrumBeat::{Roll, Trans};
    // Replay the bundled Groove rows, and compare their behavior against the published wire notes.
    let rows = include_str!("profiles/DDJ-GRV6.csv")
        .lines()
        .filter(|row| row.starts_with("@file") || row.starts_with("Drum"))
        .collect::<Vec<_>>()
        .join("\n");
    let replay = Replay::with_map(app.player.decks.clone(), rows.as_bytes());
    replay.hub.devices.lock().push(replay.device.clone());
    app.midi.rx = Some(replay.events.clone());
    app.prefs.perf_four = true;
    for n in 0..4 {
        app.groove_set_bank(n, 0);
        app.groove_set_multi(n, false);
    }
    app.groove_poll();
    let initial = replay.feedback(app);
    for ch in 0..4u8 {
        let n = usize::from(ch);
        let on = 0x90 | ch;
        assert!(initial.contains(&[on, 0x2c, 127]) && initial.contains(&[on, 0x2e, 127]));
        for (selected, other, bank, multi) in [
            (0x2d, 0x2c, 1, false),
            (0x2f, 0x2e, 1, true),
            (0x2c, 0x2d, 0, true),
            (0x2e, 0x2f, 0, false),
        ] {
            let changes = replay.click(app, ch, selected);
            assert!(changes.contains(&[on, selected, 127]) && changes.contains(&[on, other, 0]));
            assert_eq!(
                (app.gc.set.decks[n].bank, app.gc.set.decks[n].multi),
                (bank, multi)
            );
        }
        for length in [8, 16, 32, 4] {
            replay.send([on, 0x2b, 127]);
            assert_eq!(replay.feedback(app), [[on, 0x2b, 127]]);
            assert_eq!(app.gc.capture_len, length);
            replay.send([0x80 | ch, 0x2b, 55]);
            assert_eq!(replay.feedback(app), [[on, 0x2b, 0]]);
        }
        for (offset, denominator) in [8, 4, 2, 1].into_iter().enumerate() {
            for (note, beat) in [
                (0x04 + offset as u8, Roll(denominator)),
                (0x30 + offset as u8, Trans(denominator)),
            ] {
                replay.send([on, note, 127]);
                assert_eq!(
                    active_drum_pad(n),
                    Some(beat),
                    "Fast press must reach audio before the UI polls"
                );
                assert_eq!(replay.feedback(app), [[on, note, 127]]);
                replay.send([0x80 | ch, note, 46]);
                assert_eq!(active_drum_pad(n), None);
                assert_eq!(replay.feedback(app), [[on, note, 0]]);
            }
        }
        for kind in [1, 2, 0] {
            assert!(
                replay.click(app, ch, 0x27).is_empty(),
                "lever select has no MIDI output"
            );
            assert_eq!(app.gc.set.decks[n].fx_type, kind);
            replay.send([on, 0x24, 127]);
            assert_eq!(
                crate::groove::ENGINES[n]
                    .lock()
                    .as_ref()
                    .unwrap()
                    .release
                    .map(|p| p.0),
                Some(kind)
            );
            replay.send([on, 0x24, 0]);
            assert!(crate::groove::ENGINES[n]
                .lock()
                .as_ref()
                .unwrap()
                .release
                .is_none());
            assert!(replay.feedback(app).is_empty());
        }
        replay.send([on, 0x26, 127]);
        assert!(
            replay.events.is_empty(),
            "Shift + push lever is reserved, per the MIDI table"
        );
    }

    // A plain custom binding can queue a press/release before a Fast pad delivers its new press.
    let slow_map = MidiMap::load(
        "Plain",
        None,
        Some(b"@file,1,Plain\nDrumRoll1_8,,Button,9047,0,1,2,3,,,,,,,\n"),
    )
    .unwrap();
    let slow = Device::mapped("Plain", "Plain".into(), slow_map, false, None);
    let plain = |down| {
        replay
            .hub
            .input_message(&slow, [0x90, 0x47, if down { 127 } else { 0 }], 0.0, 0, 0)
    };
    plain(true);
    plain(false);
    replay.send([0x90, 0x04, 127]);
    replay.feedback(app);
    assert_eq!(
        active_drum_pad(0),
        Some(Roll(8)),
        "queued edges must not cancel a newer fast press"
    );
    replay.send([0x90, 0x04, 0]);
    replay.feedback(app);

    replay.send([0x90, 0x04, 127]);
    replay.send([0x90, 0x33, 127]);
    replay.send([0x93, 0x06, 127]);
    assert_eq!(active_drum_pad(0), Some(Trans(1)));
    assert_eq!(active_drum_pad(3), Some(Roll(2)));
    replay.feedback(app);
    replay.send([0x90, 0x33, 0]);
    assert_eq!(
        active_drum_pad(0),
        Some(Roll(8)),
        "the earlier held pad resumes"
    );
    let lights = replay.feedback(app);
    assert!(lights.contains(&[0x90, 0x33, 0]) && lights.contains(&[0x90, 0x04, 127]));
    app.prefs.perf_four = false;
    replay.hub.release_hidden_decks(2);
    app.groove_poll();
    assert_eq!(active_drum_pad(3), None);
    assert_eq!(active_drum_pad(0), Some(Roll(8)));
    replay.hub.release_device(&replay.device);
    assert_eq!(active_drum_pad(0), None);
    replay.feedback(app);
    check_rendered_deck(app, &replay);

    replay.send([0x91, 0x31, 127]);
    replay.feedback(app);
    app.prefs.groove.panel = false;
    app.groove_poll();
    assert_eq!(active_drum_pad(1), None);
    assert!(replay.feedback(app).contains(&[0x91, 0x31, 0]));
}

#[test]
fn coverage_counts_seven_groove_inputs_and_five_feedback_rows() {
    let file =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/studies/DDJ-GRV6-groove-check.csv");
    let mut output = Vec::new();
    crate::midi_cover::report(&file, &mut output).unwrap();
    let report = std::str::from_utf8(&output).unwrap();
    for line in [
        "Mapping rows: 7, unassigned: 0",
        "Input rows: 7 supported, 0 unsupported, 0 disabled, 0 not applicable",
        "Output rows: 5 supported, 0 unsupported, 0 disabled, 0 not applicable",
    ] {
        assert!(report.lines().any(|l| l == line), "{report}");
    }
}
