//! Wire formats on the original Hercules controllers. Channel and controller
//! numbers identify the physical encoder even when a user changes its assignment.
use crate::midi_csv::TrialProfile;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Model {
    ConsoleRmx,
    InstinctP8,
    Inpulse200,
}

impl Model {
    pub(crate) fn from_profile(profile: Option<TrialProfile>) -> Option<Self> {
        match profile {
            Some(TrialProfile::ConsoleRmx) => Some(Self::ConsoleRmx),
            Some(TrialProfile::InstinctP8) => Some(Self::InstinctP8),
            Some(TrialProfile::Inpulse200) => Some(Self::Inpulse200),
            _ => None,
        }
    }

    /// Hercules documents the original Rmx wheels as Bx 2F / Bx 30.
    /// The control panel can change x; it does not change the value format.
    pub(crate) fn rmx_wheel(self, code: u16) -> bool {
        self == Self::ConsoleRmx && matches!(code.to_be_bytes(), [0xb0..=0xbf, 0x2f | 0x30])
    }

    /// The manufacturer charts specify 01..3F clockwise and 7F..40 counterclockwise.
    /// Unlisted CCs retain the encoding chosen by the mapping row.
    pub(crate) fn relative(self, code: u16, byte: u8) -> Option<i32> {
        let encoder = match (self, code.to_be_bytes()) {
            (Self::ConsoleRmx, _) => self.rmx_wheel(code),
            (Self::InstinctP8, [0xb0, 0x30..=0x39 | 0x57..=0x59 | 0x60..=0x6c]) => true,
            (Self::Inpulse200, [0xb1 | 0xb2 | 0xb4 | 0xb5, 0x09 | 0x0a]) => true,
            (Self::Inpulse200, [0xb0, 0x01 | 0x02] | [0xb3, 0x01]) => true,
            _ => false,
        };
        encoder.then(|| {
            if byte < 64 {
                i32::from(byte)
            } else {
                i32::from(byte) - 128
            }
        })
    }

    /// The Rmx manual (p. 25) puts zero at full clockwise on the rotary pots
    /// and at full down on the pitch sliders. In Recordbox both ends mean maximum.
    pub(crate) fn absolute(self, code: u16, value: u8) -> u8 {
        match (self, code) {
            // Treat either middle value of the 7-bit pitch range as neutral.
            (Self::ConsoleRmx, 0xb131 | 0xb13b) if matches!(value, 63 | 64) => 64,
            (Self::ConsoleRmx, 0xb131 | 0xb133..=0xb136 | 0xb13a..=0xb13b | 0xb13d..=0xb140) => {
                127 - value
            }
            _ => value,
        }
    }

    pub(crate) fn sampler_led(self, loaded: bool, (playing, queued): (bool, bool)) -> super::Led {
        use super::Led;
        match self {
            Self::InstinctP8 if queued => Led::Value(0x7f),
            Self::InstinctP8 if loaded => Led::Value(0x7e),
            Self::Inpulse200 if playing => Led::On,
            _ => Led::Off,
        }
    }

    /// On P8 cue pads purple means defined. On sample pads red means loaded
    /// and purple means waiting for a quantized start.
    pub(crate) fn pad_lamp(self, code: u16, value: u8, lit: bool) -> Option<u8> {
        let on = match (self, code.to_be_bytes()) {
            (Self::InstinctP8, [0x90, 0x01..=0x08 | 0x31..=0x38]) => 0x7f,
            (Self::InstinctP8, [0x90, 0x11..=0x18 | 0x41..=0x48]) => {
                return Some(match value {
                    0x7e | 0x7f => value,
                    _ if lit => 0x7e,
                    _ => 0,
                });
            }
            (
                Self::Inpulse200,
                [0x96 | 0x97, 0x00..=0x03 | 0x10..=0x13 | 0x20..=0x23 | 0x30..=0x33],
            ) => 0x7f,
            _ => return None,
        };
        Some(if lit { on } else { 0 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::*;
    use crate::midi_csv::{CsvFile, TrialProfile::*};
    use std::collections::HashSet;

    fn port(model: TrialProfile) -> String {
        format!("{}:{} MIDI 1 31:0", model.model(), model.model())
    }

    #[test]
    fn both_profiles_own_only_documented_wires_and_use_their_own_lamp_values() {
        for model in [InstinctP8, Inpulse200] {
            let input = port(model);
            let csv = CsvFile::parse(model.csv()).unwrap();
            let map = MidiMap::load(&input, None, Some(model.csv())).unwrap();
            assert_eq!(map.rejected, 0);
            for row in csv.rows() {
                assert!(mapped_input_acts(&input, row), "{model:?}: {}", row.name);
                assert!(mapped_output_acts(&input, row), "{model:?}: {}", row.name);
            }
            let mut seen = HashSet::new();
            for row in &map.outputs {
                let [status, key] = row.code.to_be_bytes();
                let allowed = match model {
                    InstinctP8 => {
                        status == 0x90
                            && matches!(key, 1..=8 | 0x11..=0x18 | 0x21..=0x23 | 0x26 | 0x2d
                            | 0x31..=0x38 | 0x41..=0x48 | 0x51..=0x53 | 0x56 | 0x5b | 0x5c)
                    }
                    Inpulse200 => matches!((status, key), (0x91 | 0x92, 3 | 5..=7 | 9 | 10 | 12)
                            | (0x96 | 0x97, 0..=3 | 0x10..=0x13 | 0x20..=0x23 | 0x30..=0x33)),
                    _ => unreachable!(),
                };
                assert!(
                    allowed && seen.insert(row.code),
                    "{model:?}: {:04x} {}",
                    row.code,
                    row.name
                );
                assert_eq!(map.led_message(row, 0), [status, key, 0]);
            }
            let cue = map
                .outputs
                .iter()
                .find(|e| e.deck == 2 && e.name == "PAD4_HotCue")
                .unwrap();
            let sample = map
                .outputs
                .iter()
                .find(|e| e.deck == 1 && e.name == "PAD1_Sampler")
                .unwrap();
            match model {
                InstinctP8 => {
                    assert_eq!(map.led_message(cue, 9), [0x90, 0x34, 127]);
                    assert_eq!(map.led_message(sample, 126), [0x90, 0x11, 126]);
                    assert_eq!(map.led_message(sample, 127), [0x90, 0x11, 127]);
                    assert_eq!(
                        Model::InstinctP8.sampler_led(true, (false, false)),
                        Led::Value(126)
                    );
                    assert_eq!(
                        Model::InstinctP8.sampler_led(true, (false, true)),
                        Led::Value(127)
                    );
                }
                Inpulse200 => {
                    assert_eq!(map.led_message(cue, 9), [0x97, 3, 127]);
                    assert_eq!(map.led_message(sample, 127), [0x96, 0x30, 127]);
                    assert_eq!(
                        Model::Inpulse200.sampler_led(true, (false, false)),
                        Led::Off
                    );
                    assert_eq!(Model::Inpulse200.sampler_led(true, (true, false)), Led::On);
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn chart_signed_encoders_touch_and_paired_analog_values_decode_per_deck() {
        for (model, edge, top, touch, browser) in [
            (InstinctP8, 0xb032u16, 0xb06bu16, 0x9062u16, 0xb038u16),
            (Inpulse200, 0xb209, 0xb20a, 0x9208, 0xb001),
        ] {
            let mut m = MidiMap::load(&port(model), Some(model.csv()), None).unwrap();
            for code in [edge, top] {
                let [s, k] = code.to_be_bytes();
                for (value, step) in [(1, 1), (0x3f, 63), (0x40, -64), (0x7f, -1), (0, 0)] {
                    let event = m.handle(&[s, k, value], 20.).unwrap();
                    assert_eq!(
                        (event.deck, event.val),
                        (
                            2,
                            Val::Jog {
                                delta: step,
                                t_ms: 20.
                            }
                        )
                    );
                }
                assert!(m.handle(&[s, k, 128], 21.).is_none());
            }
            let [s, k] = browser.to_be_bytes();
            assert_eq!(m.handle(&[s, k, 0x3f], 1.).unwrap().val, Val::Rel(63));
            assert_eq!(m.handle(&[s, k, 0x41], 2.).unwrap().val, Val::Rel(-63));
            let [s, k] = touch.to_be_bytes();
            assert_eq!(m.handle(&[s, k, 127], 1.).unwrap().val, Val::On(true, 127));
            assert_eq!(
                m.handle(&[s - 16, k, 34], 2.).unwrap().val,
                Val::On(false, 0)
            );
            if model == Inpulse200 {
                assert!(m.handle(&[0xb2, 8, 43], 1.).is_none());
                let v = m.handle(&[0xb2, 0x28, 26], 2.).unwrap();
                assert_eq!(v.deck, 2);
                assert_eq!(
                    v.val,
                    Val::Abs {
                        v: 43 * 128 + 26,
                        lo: 0,
                        mid: 8192,
                        hi: 16383
                    }
                );
                assert_eq!(jog_counts(&port(model)), 248.0);
            }
        }
        let source = b"@file,1,Other\nJogPitchBend,,JogRotate,,B209,,,,,,,,,RO;,\n";
        let mut other = MidiMap::load("Other", Some(source), None).unwrap();
        assert_eq!(
            other.handle(&[0xb2, 9, 65], 1.).unwrap().val,
            Val::Jog { delta: 1, t_ms: 1. }
        );
    }

    #[test]
    fn trial_routes_transport_and_lamps_then_restores_previous_map_without_a_probe() {
        fn packets(dev: &Device) -> Vec<[u8; 3]> {
            let mut out = dev.out.lock();
            std::iter::from_fn(|| out.queue.pop()).collect()
        }
        for (model, status, key) in [
            (InstinctP8, 0x90, 0x51),
            (Inpulse200, 0x92, 7),
            (ConsoleRmx, 0xb1, 0x23),
        ] {
            let name = port(model);
            let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
            let (hub, _events) = Hub::new(decks, PathBuf::new(), true);
            hub.routing.lock().performance = true;
            hub.snap.lock().count = 2;
            let dev = Device::mapped(&name, name.clone(), MidiMap::new(&name), false, None);
            dev.seed_output(ports::Endpoint {
                name: name.clone(),
                id: "synthetic".into(),
            });
            hub.devices.lock().push(dev.clone());
            hub.set_profile_trial(&dev, true);
            assert!(dev.profile_trial_active());
            assert!(packets(&dev).iter().all(|p| p[0] >> 4 == status >> 4));
            hub.decks[1].lock().audio = Some(Arc::new(crate::audio::Decoded {
                sr: 1000,
                raw_frames: 2000,
                samples: vec![0.25; 4000],
                damaged: 0,
                truncated: false,
            }));
            hub.input_message(
                &dev,
                [status, key, 127],
                1.,
                0,
                dev.input_epoch.load(Relaxed),
            );
            assert!(hub.decks[1].lock().playing);
            assert!(!hub.decks[0].lock().playing);
            hub.engine_outputs();
            assert!(packets(&dev).contains(&[status, key, 127]));
            hub.set_profile_trial(&dev, false);
            assert!(!dev.profile_trial_active());
            assert!(dev
                .map
                .lock()
                .input_at(u16::from_be_bytes([status, key]))
                .is_none());
            let reset = packets(&dev);
            assert!(reset.iter().all(|p| p[0] >> 4 == status >> 4 && p[2] == 0));
            assert!(reset.contains(&[status, key, 0]));
        }
    }

    #[test]
    fn rmx_factory_channel_controls_and_lamps() {
        let csv = CsvFile::parse(ConsoleRmx.csv()).unwrap();
        let name = "MIDIIN (Hercules DJ Console Rmx MIDI)";
        let mut map = MidiMap::load(name, None, Some(ConsoleRmx.csv())).unwrap();
        assert_eq!(map.rejected, 0);
        for row in csv.rows() {
            assert!(mapped_input_acts(name, row), "{}", row.name);
            assert!(mapped_output_acts(name, row), "{}", row.name);
        }
        assert_eq!(map.outputs.len(), 10);
        for row in &map.outputs {
            let [status, key] = row.code.to_be_bytes();
            assert_eq!(status, 0xb1);
            assert!(matches!(
                (row.deck, key),
                (1, 7 | 8 | 0x0b | 0x0c | 0x14) | (2, 0x1f | 0x15 | 0x23 | 0x24 | 0x18)
            ));
            assert_eq!(map.led_message(row, 127), [status, key, 127]);
            assert_eq!(map.led_message(row, 0), [status, key, 0]);
        }
        for (id, deck) in [(0x2f, 1), (0x30, 2)] {
            for (b, delta) in [(0, 0), (1, 1), (0x3f, 63), (0x40, -64), (0x7f, -1)] {
                let ev = map.handle(&[0xb1, id, b], 12.).unwrap();
                assert_eq!((ev.deck, ev.val), (deck, Val::Jog { delta, t_ms: 12. }));
            }
        }
        assert_eq!(jog_counts(name), 128.0);
        for cc in [0x31, 0x3b] {
            for (byte, expected) in [(0, 16383), (63, 8192), (64, 8192), (127, 0)] {
                let event = map.handle(&[0xb1, cc, byte], 13.).unwrap();
                assert_eq!(event.val.position14(), Some(expected));
            }
        }
        // The gain/EQ and monitor mix knobs increase clockwise; faders increase upwards.
        for cc in [0x33, 0x34, 0x35, 0x36, 0x3a, 0x3d, 0x3e, 0x3f, 0x40] {
            assert_eq!(
                map.handle(&[0xb1, cc, 0], 14.).unwrap().val.unit(),
                Some(1.0)
            );
            assert_eq!(
                map.handle(&[0xb1, cc, 127], 15.).unwrap().val.unit(),
                Some(0.0)
            );
        }
        for cc in [0x32, 0x38, 0x39, 0x3c] {
            assert_eq!(
                map.handle(&[0xb1, cc, 0], 16.).unwrap().val.unit(),
                Some(0.0)
            );
            assert_eq!(
                map.handle(&[0xb1, cc, 127], 17.).unwrap().val.unit(),
                Some(1.0)
            );
        }
        assert!(map.handle(&[0xb0, 0x0b, 127], 18.).is_none());
        assert!(map.handle(&[0xb1, 0x29, 127], 19.).is_none());
    }

    #[test]
    fn rmx_stop_preserves_position_and_cue_across_presses_and_preview_release() {
        let name = ConsoleRmx.model();
        let decks = std::array::from_fn(|_| Arc::new(Mutex::new(PlayState::default())));
        let (hub, _events) = Hub::new(decks, PathBuf::new(), true);
        hub.routing.lock().performance = true;
        hub.snap.lock().count = 2;
        hub.snap.lock().decks[1].cue_point = 0.25;
        let dev = Device::mapped(
            name,
            name.into(),
            MidiMap::load(name, Some(ConsoleRmx.csv()), None).unwrap(),
            true,
            None,
        );
        let input = |cc, byte| hub.input_message(&dev, [0xb1, cc, byte], 1.0, 0, 0);
        hub.decks[0].lock().playing = true;
        {
            let mut right = hub.decks[1].lock();
            right.audio = Some(Arc::new(crate::audio::Decoded {
                sr: 1000,
                raw_frames: 2000,
                samples: vec![0.0; 4000],
                damaged: 0,
                truncated: false,
            }));
            right.pos = 250.0;
        }
        input(0x24, 127); // Cue preview on deck B.
        assert!(hub.decks[1].lock().playing);
        {
            let mut right = hub.decks[1].lock();
            right.pos = 700.0;
            right.search = 3.0;
            right.dk.jog = crate::deck::Jog::Speed(1.0);
            right.dk.jog_left = Some(80.0);
        }
        input(0x25, 127); // Stop, release, and press again while already stopped.
        input(0x25, 0);
        input(0x25, 127);
        input(0x24, 0); // Releasing the old cue cannot rewind.
        let right = hub.decks[1].lock();
        assert!(!right.playing);
        assert_eq!(right.pos, 700.0);
        assert_eq!(right.search, 0.0);
        assert_eq!(right.dk.jog, crate::deck::Jog::None);
        assert_eq!(right.dk.jog_left, None);
        assert_eq!(hub.snap.lock().decks[1].cue_point, 0.25);
        assert!(hub.decks[0].lock().playing);
    }

    #[test]
    fn inpulse_roll_pads_release_to_the_advancing_audio_playhead() {
        const NAME: &str =
            "midi::hercules::tests::inpulse_roll_pads_release_to_the_advancing_audio_playhead";
        if std::env::var_os("RECORDBOX_TEST_INPULSE_ROLL").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env("RECORDBOX_TEST_INPULSE_ROLL", "1")
                .env("PREPDECK_DATA", dir.path())
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        let mut app = App::open_library(
            &Default::default(),
            None,
            crate::DeckOptions {
                disable_load: false,
                disable_play: true,
            },
        );
        app.deck_options.disable_play = false;
        app.prefs.app_mode = 1;
        app.prefs.quantize = false;
        let (hub, events) = Hub::new(app.player.decks.clone(), PathBuf::new(), true);
        app.midi.rx = Some(events);
        hub.routing.lock().performance = true;
        let model = Inpulse200;
        let name = port(model);
        let dev = Device::mapped(
            &name,
            name.clone(),
            MidiMap::load(&name, Some(model.csv()), None).unwrap(),
            true,
            None,
        );
        hub.devices.lock().push(dev.clone());
        let track = Arc::new(crate::audio::Decoded {
            sr: 8000,
            raw_frames: 32000,
            samples: vec![0.3; 64000],
            damaged: 0,
            truncated: false,
        });
        app.deck_of_mut(1).audio = Some(track.clone());
        let player = app.player.decks[1].clone();
        player.lock().audio = Some(track);
        for (i, divisor) in [16, 8, 4, 2].into_iter().enumerate() {
            let key = 0x10 + i as u8;
            {
                let mut s = player.lock();
                s.pos = 8000.0;
                s.playing = true;
            }
            hub.input_message(&dev, [0x97, key, 127], 20., 0, 0);
            apply_pending(&mut app, &hub);
            let mut s = player.lock();
            let (a, b) = s.loop_range.expect("right-deck Roll press");
            assert!(((b - a) - 0.5 / f64::from(divisor)).abs() < 0.0002);
            assert!(s.slip_loop_held() && !s.slip);
            crate::audio::render_deck(&mut s, &mut vec![0.; 4800], 2, 8000);
            drop(s);
            assert!(hub.decks[0].lock().loop_range.is_none());
            hub.input_message(&dev, [0x87, key, 70], 45., 0, 0);
            apply_pending(&mut app, &hub);
            let mut s = player.lock();
            crate::audio::render_deck(&mut s, &mut [0.; 2], 2, 8000);
            assert!(s.loop_range.is_none() && s.slip_pos.is_none());
            assert!((s.pos - 10401.).abs() < 2., "{divisor}: position {}", s.pos);
        }
    }
}
