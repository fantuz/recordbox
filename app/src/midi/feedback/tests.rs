use super::*;
use crate::audio::Decoded;
use crate::midi::{leds, ports, snapshot, Device, Hub};
use crate::midi_csv::Opts;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

fn row(name: &str, kind: Kind, code: u16) -> Entry {
    Entry {
        name: name.into(),
        function: name.into(),
        kind,
        code,
        deck: 1,
        opts: Opts::default(),
        comment: String::new(),
        user: false,
    }
}

#[test]
fn xz_tempo_reset_and_load_lamps_follow_the_selected_deck() {
    let port = "MIDIIN (Pioneer DJ XDJ-XZ (1))";
    let codec = Codec::for_port(port);
    let map = MidiMap::load(
        port,
        Some(midi_csv::trial_profile(port).unwrap().csv()),
        None,
    )
    .unwrap();
    for d in 0..4u8 {
        for (note, name) in [(0x13, "TempoResetIndicator"), (0x51, "LoadedIndicator")] {
            let status = 0x90 + d;
            let mut e = map
                .outputs_at(u16::from_be_bytes([status, note]))
                .pop()
                .unwrap();
            assert_eq!(e.name, name);
            assert_eq!(e.deck, d + 1);
            assert!(codec.supports(&e));
            for (on, value) in [(true, 127), (false, 0)] {
                assert_eq!(
                    codec.messages(&e, codec.switch(&e, on)),
                    Some(([status, note, value], None))
                );
            }
            if name == "TempoResetIndicator" {
                assert!(!Codec::for_port("MIDIIN2 (XDJ-XZ)").supports(&e));
                e.deck = (d + 1) % 4 + 1;
                assert!(!codec.supports(&e));
            }
        }
    }
}

/// XDJ-XZ E3 sections 6-7: channel 12 carries the LOAD blink trigger and the on-jog
/// position bar and cue marker as 14-bit degrees (MSB + LSB 20h higher, 7F/7F hides).
#[test]
fn xz_channel_12_jog_display_and_load_trigger_use_the_e3_wire_format() {
    let port = "MIDIIN (Pioneer DJ XDJ-XZ (1))";
    let d = controller(port, midi_csv::trial_profile(port).unwrap().csv());
    let codec = d.feedback;
    {
        let map = d.map.lock();
        for deck in 0..4u8 {
            for (base, name) in [(0xbb00, "JogPlayPauseIndicator"), (0xbb04, "JogCueMarker")] {
                let e = map.outputs_at(base + u16::from(deck)).pop().unwrap();
                assert_eq!((e.name.as_str(), e.deck), (name, deck + 1));
                assert!(codec.supports(&e), "{name}");
                let data = (base & 0xff) as u8 + deck;
                assert_eq!(
                    codec.messages(&e, codec.jog(&e, Some(359))),
                    Some(([0xbb, data, 2], Some([0xbb, data + 0x20, 103])))
                );
                assert_eq!(
                    codec.messages(&e, codec.jog(&e, Some(0))),
                    Some(([0xbb, data, 0], Some([0xbb, data + 0x20, 0])))
                );
            }
            let cue = map.outputs_at(0xbb04 + u16::from(deck)).pop().unwrap();
            assert_eq!(
                codec.messages(&cue, codec.jog(&cue, None)),
                Some(([0xbb, 4 + deck, 127], Some([0xbb, 0x24 + deck, 127])))
            );
            let trigger = map.outputs_at(0x9b00 + u16::from(deck)).pop().unwrap();
            assert_eq!(
                (trigger.name.as_str(), trigger.deck),
                ("LoadIllumination", deck + 1)
            );
            assert!(codec.load_trigger(&trigger) && codec.supports(&trigger));
            // The LOAD lamp on the deck channel stays a plain lamp, not the trigger.
            let lamp = map
                .outputs_at(0x9051 + (u16::from(deck) << 8))
                .pop()
                .unwrap();
            assert!(!codec.load_trigger(&lamp));
        }
    }
    drain(&d);
    let at = Instant::now();
    let mut state = Deck::default();
    for deck in 1..=4 {
        d.load_illumination(deck, true, &state, at);
    }
    // A fresh connection starts every trigger dark; only a later load pulses.
    assert!(drain(&d).iter().all(|packet| packet[2] == 0));
    for deck in [1, 4, 2] {
        state.audio = Some(Arc::downgrade(&audio()));
        d.load_illumination(deck, true, &state, at);
        assert_eq!(drain(&d), vec![[0x9b, deck - 1, 127]]);
    }
    // A marker row addressed to another deck's channel-12 number keeps no degree format.
    let mut other = row("JogCueMarker", Kind::JogIndicatorHiRes, 0xbb04);
    other.deck = 2;
    assert!(!codec.supports(&other));
}

/// XDJ-AZ E1: deck select is an input whose lamp the unit owns, 9D00-9D03 blink LOAD and
/// the jog display takes 14-bit degrees on BD00-BD07.
#[test]
fn az_profile_reports_deck_select_and_blinks_load_on_its_own_trigger_notes() {
    let port = "XDJ-AZ";
    let profile = midi_csv::trial_profile(port).unwrap();
    let d = controller(port, profile.csv());
    {
        let mut map = d.map.lock();
        map.tag_inputs(|name| crate::midi::registry().tag(name));
        for deck in 0..4u8 {
            let select = 0x9015 + (u16::from(deck) << 8);
            let [status, note] = select.to_be_bytes();
            let event = map.handle(&[status, note, 127], 1.0).unwrap();
            assert_eq!(
                (event.tag, event.deck),
                (crate::midi::registry().tag("DeckState"), deck + 1)
            );
            assert!(map.outputs_at(select).is_empty(), "the AZ owns the lamp");
            let trigger = map.outputs_at(0x9d00 + u16::from(deck)).pop().unwrap();
            assert_eq!(
                (trigger.name.as_str(), trigger.deck),
                ("LoadIllumination", deck + 1)
            );
            assert!(d.feedback.load_trigger(&trigger));
            for (base, name) in [(0xbd00, "JogPlayPauseIndicator"), (0xbd04, "JogCueMarker")] {
                let e = map.outputs_at(base + u16::from(deck)).pop().unwrap();
                assert_eq!((e.name.as_str(), e.deck), (name, deck + 1));
                assert!(d.feedback.supports(&e), "{name}");
                let data = (base & 0xff) as u8 + deck;
                assert_eq!(
                    d.feedback.messages(&e, d.feedback.jog(&e, Some(150))),
                    Some(([0xbd, data, 1], Some([0xbd, data + 0x20, 22])))
                );
            }
            let cue = map.outputs_at(0xbd04 + u16::from(deck)).pop().unwrap();
            assert_eq!(
                d.feedback.messages(&cue, d.feedback.jog(&cue, None)),
                Some(([0xbd, 4 + deck, 127], Some([0xbd, 0x24 + deck, 127])))
            );
        }
    }
    drain(&d);
    let at = Instant::now();
    let mut state = Deck::default();
    for deck in 1..=4 {
        d.load_illumination(deck, true, &state, at);
    }
    // A fresh connection starts every trigger dark; only a later load pulses.
    assert!(drain(&d).iter().all(|packet| packet[2] == 0));
    for deck in [3, 1] {
        state.audio = Some(Arc::downgrade(&audio()));
        d.load_illumination(deck, true, &state, at);
        assert_eq!(drain(&d), vec![[0x9d, deck - 1, 127]]);
    }
}

#[test]
fn opus_tempo_and_reverse_lamps_require_the_addressed_deck() {
    for port in [
        "OPUS-QUAD",
        "MIDIIN (OPUS-QUAD MIDI)",
        "OPUS-QUAD:OPUS-QUAD MIDI 1 24:0",
    ] {
        let codec = Codec::for_port(port);
        let map = MidiMap::load(port, Some(TrialProfile::OpusQuad.csv()), None).unwrap();
        let mut misplaced = MidiMap::new(port);
        for deck in 1..=4u8 {
            let status = 0x90 + deck - 1;
            for (note, name) in [(0x13, "TempoResetIndicator"), (0x21, "ReverseIndicator")] {
                let code = u16::from_be_bytes([status, note]);
                let mut lamp = map.outputs_at(code).pop().unwrap();
                let mut button = map.input_at(code).unwrap().clone();
                assert_eq!(lamp.name, name);
                assert_eq!(lamp.deck, deck);
                assert!(codec.supports(&lamp));
                assert_eq!(codec.named_alias(&button), Some(name));
                assert!(!Codec::for_port("MIDIIN2 (OPUS-QUAD)").supports(&lamp));
                assert!(!Codec::for_port("XDJ-RX3").supports(&lamp));
                for (on, value) in [(true, 127), (false, 0)] {
                    assert_eq!(
                        codec.messages(&lamp, codec.switch(&lamp, on)),
                        Some(([status, note, value], None))
                    );
                }

                for other in (0..=4).filter(|&d| d != deck) {
                    lamp.deck = other;
                    button.deck = other;
                    assert!(!codec.supports(&lamp));
                    assert_eq!(codec.named_alias(&button), None);
                    misplaced.outputs.push(lamp.clone());
                }
            }
        }
        assert!(
            codec.reset_rows(&misplaced).is_empty(),
            "wrong-deck lamps must not be reset"
        );
    }
}

#[test]
fn meter_calibration_and_fx_display_match_the_published_steps() {
    let mut e = row("ChannelLevel", Kind::Indicator, 0xb302);
    let rx = Codec::for_port("MIDIIN (XDJ-RX3)");
    let grv = Codec::for_port("DDJ-GRV6:MIDI 1 134:0");
    let mut prior = 0;
    for (db, display) in [
        (-24, 60),
        (-15, 65),
        (-9, 70),
        (-6, 75),
        (-3, 79),
        (0, 84),
        (3, 89),
        (6, 94),
        (9, 99),
        (12, 104),
        (15, 109),
    ] {
        let peak = 10.0_f32.powf(db as f32 / 20.0);
        assert_eq!(rx.meter(&e, peak * 0.9999), prior, "{db} dB lower edge");
        assert_eq!(rx.meter(&e, peak), display, "{db} dB");
        prior = display;
    }
    let mut prior = 0;
    for code in [0x26, 0x41, 0x57, 0x65, 0x77] {
        assert_eq!(grv.meter(&e, (code - 1) as f32 / 127.0), prior);
        assert_eq!(grv.meter(&e, code as f32 / 127.0), code);
        prior = code;
    }
    for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!((rx.meter(&e, invalid), grv.meter(&e, invalid)), (0, 0));
    }
    assert_eq!(Codec::for_port("MIDIIN2 (XDJ-RX3)").meter(&e, 1.0), 100);
    e.code = 0xb303;
    assert_eq!(rx.meter(&e, 1.0), 100, "user-assigned meter CC");
    let mut fx = crate::ui_fx::FxUi::new();
    for (beat, code) in [
        (0.25, 3),
        (0.5, 4),
        (0.75, 0x21),
        (1.0, 5),
        (2.0, 6),
        (4.0, 7),
        (8.0, 8),
        (16.0, 9),
        (32.0, 10),
        (0.125, 0),
        (64.0, 0),
    ] {
        let kind = if beat == 0.75 {
            crate::fx::Kind::Delay
        } else {
            crate::fx::Kind::Flanger
        };
        fx.set_kind(0, kind);
        fx.set_index(
            0,
            crate::fx::beat_table(kind)
                .0
                .iter()
                .position(|v| *v == beat)
                .unwrap(),
        );
        assert_eq!(grv6_fx_beat(&fx.params), code);
    }
    fx.params.single = true;
    fx.set_kind(3, crate::fx::Kind::Reverb);
    fx.set_index(3, 0);
    assert_eq!(fx.params.one.value, 1.0);
    assert_eq!(grv6_fx_beat(&fx.params), 0, "one percent is not one beat");
    fx.set_kind(3, crate::fx::Kind::Delay);
    fx.set_index(3, 5);
    assert_eq!(grv6_fx_beat(&fx.params), 5);
    fx.params.one.time_ms = Some(250.0);
    assert_eq!(grv6_fx_beat(&fx.params), 0, "fixed milliseconds");
}

fn audio() -> Arc<Decoded> {
    Arc::new(Decoded {
        sr: 1000,
        samples: vec![0.0; 8000],
        raw_frames: 4000,
        damaged: 0,
        truncated: false,
    })
}

#[test]
fn visible_feedback_reuses_only_the_last_confirmed_audio() {
    let (hub, _) = Hub::new(
        std::array::from_fn(|_| Arc::default()),
        Default::default(),
        false,
    );
    let track = audio();
    let snap = *hub.snap.lock();
    let sample = crate::audio::FeedbackSample {
        audio: Arc::as_ptr(&track) as usize,
        seconds: 1.25,
        tempo: 1.0,
        level: 0.375,
        playing: true,
        looping: false,
        slipping: false,
        original_tempo: true,
        reverse: true,
        slip_enabled: true,
        searching: -1,
        stem_on: [true, false, true, false],
        pad_detail: false,
    };
    let mut held = hub.decks[0].lock();
    held.audio = Some(track);
    assert!(hub.feedback_from_sample(0, &snap, &sample).is_none());
    hub.locked_feedback(&held, &snap, 0);
    // The callback sample can serve the UI even while the deck is busy.
    let (deck, transport) = hub.feedback_from_sample(0, &snap, &sample).unwrap();
    assert!(deck.playing && deck.reverse);
    assert_eq!((deck.level, transport.seconds), (0.375, 1.25));
    held.audio = Some(audio());
    hub.locked_feedback(&held, &snap, 0);
    assert!(hub.feedback_from_sample(0, &snap, &sample).is_none());
}

#[test]
fn native_jog_addresses_wrap_and_load_triggers_follow_replacements() {
    let rx = Codec::for_port("XDJ-RX3");
    let op = Codec::for_port("OPUS-QUAD");
    let plain = Codec::for_port("XDJ-RX2");
    for deck in 0..4 {
        let mut cue = row("JogCueMarker", Kind::JogIndicatorHiRes, 0xbb04 + deck);
        cue.deck = deck as u8 + 1;
        let data = 4 + deck as u8;
        assert_eq!(
            rx.messages(&cue, rx.jog(&cue, Some(359))),
            Some(([0xbb, data, 2], Some([0xbb, data + 0x20, 103])))
        );
        assert_eq!(
            rx.messages(&cue, rx.jog(&cue, None)),
            Some(([0xbb, data, 127], Some([0xbb, data + 0x20, 127])))
        );
        assert!(!plain.supports(&cue));
        let other = row(
            "JogPlayPauseIndicator",
            Kind::JogIndicatorHiRes,
            0xbb08 + deck,
        );
        assert_eq!(
            rx.messages(&other, 359),
            Some((
                [0xbb, 8 + deck as u8, 2],
                Some([0xbb, 0x18 + deck as u8, 103])
            ))
        );
        let mut short = row("JogCueMarker", Kind::JogIndicator, 0xbb04 + deck);
        short.deck = cue.deck;
        assert_eq!(
            [None, Some(0), Some(359)].map(|angle| op.jog(&short, angle)),
            [0, 1, 72]
        );
        let mut loaded = row("LoadedIndicator", Kind::Indicator, 0x9051 + (deck << 8));
        loaded.deck = cue.deck;
        assert_eq!(
            [rx.switch(&loaded, true), op.switch(&loaded, true)],
            [127, 1]
        );
        let mut imported = row("LoadedIndicator", Kind::Indicator, 0x9f00 + deck);
        imported.deck = deck as u8 + 1;
        assert!(Codec::for_port("DDJ-GRV6").load_trigger(&imported));
        assert!(!rx.load_trigger(&imported));
    }
    assert_eq!(
        [angle(1.8, false), angle(2.0, true), angle(0.5, false)],
        [Some(0), Some(180), Some(100)]
    );
    assert_eq!(angle(f64::NAN, true), None);
    let (a, b, c) = (
        Arc::downgrade(&audio()),
        Arc::downgrade(&audio()),
        Arc::downgrade(&audio()),
    );
    let mut pulse = LoadPulse::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    assert_eq!(
        pulse.update(true, Some(&a), start),
        Some(0),
        "attach to loaded deck"
    );
    assert_eq!(pulse.update(true, Some(&a), at(10)), None);
    assert_eq!(pulse.update(true, Some(&b), at(20)), Some(127));
    assert_eq!(
        pulse.update(true, Some(&c), at(30)),
        Some(0),
        "edge for a rapid second load"
    );
    assert_eq!(pulse.update(true, Some(&c), at(79)), None);
    assert_eq!(pulse.update(true, Some(&c), at(80)), Some(127));
    assert_eq!(pulse.update(true, Some(&c), at(230)), Some(0));
    assert_eq!(pulse.update(false, None, at(240)), Some(0));
    assert_eq!(
        pulse.update(true, Some(&c), at(250)),
        Some(0),
        "restored display"
    );
    assert_eq!(pulse.update(true, None, at(260)), Some(0));
    assert_eq!(pulse.update(true, Some(&a), at(270)), Some(127));
}

fn controller(name: &str, profile: &[u8]) -> Arc<Device> {
    let map = MidiMap::load(name, Some(profile), None).unwrap();
    let d = Device::mapped(name, name.into(), map, true, None);
    d.seed_output(ports::Endpoint {
        name: name.into(),
        id: "fixture".into(),
    });
    d
}

fn drain(dev: &Device) -> Vec<[u8; 3]> {
    let mut out = dev.out.lock();
    std::iter::from_fn(|| out.queue.pop()).collect()
}

#[test]
fn flx_track_load_is_a_single_trigger_on_the_addressed_deck_only() {
    for port in [
        "MIDIIN (AlphaTheta DDJ-FLX2)",
        "Pioneer DJ DDJ-FLX4:DDJ-FLX4 MIDI 1 24:0",
    ] {
        let profile = midi_csv::trial_profile(port).unwrap();
        let d = controller(port, profile.csv());
        drain(&d);
        let at = Instant::now();
        let mut state = Deck::default();
        for deck in 1..=2 {
            d.load_illumination(deck, true, &state, at);
        }
        assert!(drain(&d).is_empty());
        for deck in [1, 2, 2, 1] {
            state.audio = Some(Arc::downgrade(&audio()));
            d.load_illumination(deck, true, &state, at);
            d.load_illumination(deck, true, &state, at);
            assert_eq!(drain(&d), vec![[0x9f, deck - 1, 127]], "{port}");
            d.load_illumination(deck, true, &state, at + Duration::from_millis(151));
            assert!(drain(&d).is_empty(), "no undocumented lamp-off command");
        }
        let mut other = row("LoadIllumination", Kind::Indicator, 0x9f02);
        other.deck = 3;
        assert!(!d.feedback.supports(&other));
        assert!(d
            .out
            .lock()
            .clear_on_close
            .keys()
            .all(|k| !matches!(*k, 0x9f00 | 0x9f01)));
    }
}

#[test]
fn flx_meters_use_five_bands_only_on_matching_physical_channels() {
    for (port, channels) in [
        ("Pioneer DJ DDJ-FLX4", 2),
        ("DDJ-FLX6", 4),
        ("MIDIIN (Pioneer DJ DDJ-FLX6-GT)", 4),
    ] {
        let codec = Codec::for_port(port);
        let csv = midi_csv::trial_profile(port).unwrap().csv();
        let map = MidiMap::load(port, Some(csv), None).unwrap();
        for d in 0..channels {
            let code = 0xb002 + (d << 8);
            let mut e = map.outputs_at(code).pop().unwrap();
            assert_eq!((e.name.as_str(), e.deck), ("ChannelLevel", d as u8 + 1));
            let mut prior = 0;
            for threshold in [0x26, 0x41, 0x57, 0x65, 0x77] {
                assert_eq!(codec.meter(&e, (threshold - 1) as f32 / 127.0), prior);
                assert_eq!(codec.meter(&e, threshold as f32 / 127.0), threshold);
                prior = threshold;
            }
            for level in [-1.0, 0.0, f32::INFINITY, f32::NAN] {
                assert_eq!(codec.meter(&e, level), 0);
            }
            e.user = true;
            assert_eq!(codec.meter(&e, 1.0), 100);
            e.user = false;
            e.deck = 1 + e.deck % 4;
            assert_eq!(codec.meter(&e, 1.0), 100);
        }
    }
}

#[test]
fn flx10_tempo_reset_lamp_follows_the_engine_after_button_release() {
    let port = "MIDIIN (Pioneer DJ DDJ-FLX10)";
    let csv = midi_csv::trial_profile(port).unwrap().csv();
    let map = MidiMap::load(port, Some(csv), None).unwrap();
    let dev = controller(port, csv);
    for d in 0..4u8 {
        let code = u16::from_be_bytes([0x90 + d, 0x41]);
        assert_eq!(map.input_at(code).unwrap().name, "TempoReset");
        let mut lamp = map.outputs_at(code).pop().unwrap();
        assert_eq!(lamp.name, "TempoResetIndicator");
        assert_eq!(lamp.deck, d + 1);
        assert!(dev.feedback.supports(&lamp));
        assert!(!Codec::for_port("DDJ-FLX6").supports(&lamp));
        assert!(!Codec::for_port("MIDIIN2 (DDJ-FLX10)").supports(&lamp));
        lamp.deck = (d + 1) % 4 + 1;
        assert!(!dev.feedback.supports(&lamp));
    }

    let (hub, _events) = Hub::new(
        std::array::from_fn(|_| Arc::default()),
        Default::default(),
        false,
    );
    hub.devices.lock().push(dev.clone());
    hub.routing.lock().performance = true;
    hub.snap.lock().count = 4;
    hub.decks[3].lock().audio = Some(audio());
    // Use this hub's engine snapshot directly, independent of the global audio callback.
    let refresh = |tempo| {
        hub.decks[3].lock().tempo = tempo;
        let snap = *hub.snap.lock();
        Hub::send_engine_outputs(std::slice::from_ref(&dev), &snap, |n| {
            let state = Hub::copy_engine_feedback(&hub.decks[n].lock(), &snap, n);
            Some(hub.engine_feedback(n, state, &snap))
        });
        drain(&dev)
            .into_iter()
            .filter(|m| m[0] == 0x93 && m[1] == 0x41)
            .collect::<Vec<_>>()
    };
    assert_eq!(refresh(1.05), [[0x93, 0x41, 0]]);
    hub.input_message(&dev, [0x93, 0x41, 127], 0.0, 0, 0);
    assert_eq!(refresh(1.0), [[0x93, 0x41, 127]]);
    hub.input_message(&dev, [0x83, 0x41, 64], 1.0, 0, 0);
    assert!(
        refresh(1.0).is_empty(),
        "release must not extinguish the lamp"
    );
    assert_eq!(refresh(0.97), [[0x93, 0x41, 0]]);
}

#[test]
fn flx_jog_rings_and_degree_displays_use_different_wire_formats() {
    for model in ["DDJ-FLX6", "DDJ-FLX6-GT", "DDJ-FLX10"] {
        let port = format!("MIDIIN (Pioneer DJ {model})");
        let codec = Codec::for_port(&port);
        let csv = midi_csv::trial_profile(&port).unwrap().csv();
        let map = MidiMap::load(&port, Some(csv), None).unwrap();
        for d in 0..4u8 {
            if model != "DDJ-FLX10" {
                let jog = &map.outputs_at(0xbb00 + u16::from(d))[0];
                assert_eq!(jog.deck, d + 1);
                for (angle, value) in [(None, 0), (Some(0), 1), (Some(5), 2), (Some(359), 72)] {
                    assert_eq!(
                        codec.messages(jog, codec.jog(jog, angle)),
                        Some(([0xbb, d, value], None))
                    );
                }
                continue;
            }
            for base in [0x10, 0x1c] {
                let key = base + d;
                let e = &map.outputs_at(0xbf00 + u16::from(key))[0];
                assert_eq!(e.deck, d + 1);
                assert!(codec.supports(e));
                let hi = [0xbf, key, 2];
                assert_eq!(codec.paired_lsb(hi), Some(key + 32));
                assert_eq!(
                    codec.messages(e, codec.jog(e, Some(359))),
                    Some((hi, Some([0xbf, key + 32, 103])))
                );
                let idle = if base == 0x1c { 127 } else { 0 };
                assert_eq!(
                    codec.messages(e, codec.jog(e, None)),
                    Some(([0xbf, key, idle], Some([0xbf, key + 32, idle])))
                );
            }
        }
    }
    for wrong in [
        "MIDIIN2 (DDJ-FLX10)",
        "DDJ-FLX10:MIDI 2 24:1",
        "DDJ-FLX6-GT",
    ] {
        assert_eq!(Codec::for_port(wrong).paired_lsb([0xbf, 0x1c, 0]), None);
    }
}

#[test]
fn az_imports_keep_their_declared_jog_resolution_and_an_uses_its_own_map() {
    let files = tempfile::tempdir().unwrap();
    let (hub, _) = Hub::new(
        std::array::from_fn(|_| Arc::default()),
        files.path().join("overrides"),
        true,
    );
    let mut hub = Arc::try_unwrap(hub).ok().unwrap();
    hub.native_user_dirs.clear();
    hub.factory_dirs = vec![files.path().to_owned()];
    for (label, note) in [
        ("XDJ-AZ", "9008"),
        ("XDJ-AZ MIDI", "9018"),
        ("XDJ-AN", "9028"),
    ] {
        let file = format!("@file,1,{label}\nPlayPause,Test,Button,,{note},,,,,,,,,,\n");
        std::fs::write(files.path().join(format!("{label}.midi.csv")), file).unwrap();
    }
    for (port, code) in [
        ("XDJ-AZ", 0x9008),
        ("MIDIIN (XDJ-AZ MIDI)", 0x9018),
        ("XDJ-AZ:XDJ-AZ MIDI 24:0", 0x9018),
        ("MIDIIN (XDJ-AN)", 0x9028),
    ] {
        let (map, factory) = hub.load_map(port);
        assert!(factory && map.input_at(code).is_some(), "{port}");
    }
    for port in [
        "MIDIIN2 (XDJ-AZ MIDI)",
        "XDJ-AZ:MIDI 2 24:1",
        "XDJ-AZ MIDI 2",
        "XDJ-AN Plus",
    ] {
        assert!(!hub.load_map(port).1, "{port}");
    }
    assert!(!midi_csv::device_matches("XDJ-AN", "XDJ-AZ"));
    let az = Codec::for_port("MIDIIN (XDJ-AZ MIDI)");
    for deck in 1..=4 {
        let mut marker = row(
            "JogCurrentCueIndicator",
            Kind::JogIndicator,
            0xbd03 + u16::from(deck),
        );
        marker.deck = deck;
        let data = 3 + deck;
        assert!(az.supports(&marker));
        assert_eq!(az.named_alias(&marker), Some("JogCueMarker"));
        assert_eq!(
            az.messages(&marker, az.jog(&marker, Some(150))),
            Some(([0xbd, data, 31], None))
        );
        assert_eq!(
            az.messages(&marker, az.jog(&marker, None)),
            Some(([0xbd, data, 0], None))
        );
        marker.kind = Kind::JogIndicatorHiRes;
        assert!(az.supports(&marker));
        assert_eq!(
            az.messages(&marker, az.jog(&marker, Some(150))),
            Some(([0xbd, data, 1], Some([0xbd, data + 32, 22])))
        );
        assert_eq!(
            az.messages(&marker, az.jog(&marker, None)),
            Some(([0xbd, data, 127], Some([0xbd, data + 32, 127])))
        );
        let mut trigger = row(
            "LoadedIndicator",
            Kind::Indicator,
            0x9d00 + u16::from(deck - 1),
        );
        trigger.deck = deck;
        assert_eq!(az.named_alias(&trigger), Some("LoadIllumination"));
        assert!(!Codec::for_port("XDJ-AN").supports(&marker));
        let select = Entry {
            name: "DeckState".into(),
            kind: Kind::Button,
            deck,
            code: 0x9015 + (u16::from(deck - 1) << 8),
            ..marker
        };
        assert!(!az.supports(&select), "the AZ owns the deck-select lamp");
    }
}

#[test]
fn a_faulty_lamp_mapping_only_pauses_its_own_feedback() {
    let csv = b"@file,1,Test\nChannelLevel,ChannelLevel,Indicator,,,,,,B003,0,1,,,RO;,\n";
    let devices = [controller("Test", csv), controller("Test", csv)];
    let mut seen = Vec::new();
    for now in [10, 11, 1009, 1010] {
        let errors = crate::midi::refresh_feedback_at(&devices, now, |dev| {
            let first = Arc::ptr_eq(dev, &devices[0]);
            seen.push((now, first));
            if first && now == 10 {
                let _rows = dev.named.lock();
                panic!("injected lamp calculation failure");
            }
            assert!(dev.named.try_lock().is_some());
        });
        assert_eq!(errors, u64::from(now == 10));
    }
    assert_eq!(
        seen,
        [
            (10, true),
            (10, false),
            (11, false),
            (1009, false),
            (1010, true),
            (1010, false)
        ]
    );
}

/// #128: the wire MIDI feedback worker (`midi-out`) restarts after a contained panic, sends the
/// newest lamp state rather than replaying the packet that failed, and stops retrying a fault
/// that repeats. The X1 and Rmx lamp workers share `guard_feedback`, but their tests need the
/// optional `x1-usb` and `rmx-hid` features; this one runs in every build.
#[test]
fn a_panicking_midi_out_worker_restarts_without_replaying_and_gives_up_on_a_persistent_fault() {
    let dev = controller(
        "Test",
        b"@file,1,Test\nChannelLevel,ChannelLevel,Indicator,,,,,,B003,0,1,,,RO;,\n",
    );
    dev.out.lock().queue = Default::default();
    dev.out.lock().queue.push([0x90, 0x0b, 0], 0);
    let before = crate::midi::CONTROLLER_PANICS.load(Relaxed);
    let (mut attempts, mut waits, mut sent) = (0, 0, Vec::new());
    dev.guard_feedback(
        || {
            attempts += 1;
            let first = attempts == 1;
            dev.run_output_with_pacing(
                |packet| {
                    if first {
                        // A newer state for the same lamp is queued while this send fails.
                        dev.out.lock().queue.push([0x90, 0x0b, 127], 0);
                        panic!("injected midi-out fault");
                    }
                    sent.push(*packet);
                    // Unplugged after the send: the worker ends normally.
                    dev.alive.store(false, Relaxed);
                    dev.out.lock().clear_on_close.clear();
                    Ok(())
                },
                |_| {},
            );
        },
        |_| waits += 1,
    );
    assert_eq!((attempts, waits), (2, 1), "one restart after one fault");
    assert_eq!(sent, [[0x90, 0x0b, 127]], "newest state, no replay");
    assert!(crate::midi::CONTROLLER_PANICS.load(Relaxed) > before);

    // A fault on every attempt: eight tries, then the worker stops and says so once.
    dev.alive.store(true, Relaxed);
    let (mut attempts, mut waits) = (0, 0);
    dev.guard_feedback(
        || {
            attempts += 1;
            panic!("persistent midi-out fault")
        },
        |_| waits += 1,
    );
    assert_eq!((attempts, waits), (8, 7));
    assert!(crate::midi::FEEDBACK_STOPPED.swap(false, Relaxed));

    // An unplugged controller is never retried.
    dev.alive.store(false, Relaxed);
    dev.guard_feedback(
        || panic!("injected fault after unplug"),
        |_| panic!("retried after unplug"),
    );
}

#[test]
fn a_busy_deck_does_not_delay_the_other_decks_feedback() {
    let dev = controller(
        "Test",
        b"@file,1,Test\nChannelLevel,ChannelLevel,Indicator,,,,,,B003,0,1,,,RO;,\n",
    );
    let (hub, _) = Hub::new(
        std::array::from_fn(|_| Arc::default()),
        Default::default(),
        false,
    );
    hub.devices.lock().push(dev.clone());
    for (deck, level) in hub.decks.iter().zip([0.5, 0.75]) {
        let mut state = deck.lock();
        state.audio = Some(audio());
        state.peak = [level; 2];
    }

    let busy = hub.decks[0].lock();
    let sent_while_busy = std::thread::scope(|scope| {
        let (done, finished) = crossbeam_channel::bounded(1);
        let hub = &hub;
        scope.spawn(move || {
            hub.engine_outputs();
            let _ = done.send(());
        });
        let result = finished.recv_timeout(Duration::from_secs(5));
        drop(busy);
        result
    });
    assert!(sent_while_busy.is_ok(), "feedback waited on the busy deck");
    assert_eq!(drain(&dev), [[0xb1, 0x03, 75]]);

    hub.engine_outputs();
    assert_eq!(drain(&dev), [[0xb0, 0x03, 50]]);
}

#[test]
fn native_profiles_follow_ui_cue_edits_fx_and_audio_then_clear_on_detach() {
    const CHILD: &str = "RECORDBOX_FEEDBACK_TEST";
    if std::env::var_os(CHILD).is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let test = std::thread::current();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.name().unwrap(), "--nocapture"])
            .env(CHILD, "1")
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
    }
    let mut app = crate::app::App::open_library(
        &Default::default(),
        None,
        crate::DeckOptions {
            disable_play: true,
            disable_load: false,
        },
    );
    app.prefs.app_mode = 1;
    app.prefs.perf_four = true;
    app.prefs.quantize = false;
    app.prefs.rb.smart_cue = false;
    let rx = controller("XDJ-RX3", include_bytes!("../profiles/XDJ-RX3.csv"));
    let op = controller("OPUS-QUAD", include_bytes!("../profiles/OPUS-QUAD.csv"));
    let grv = controller("DDJ-GRV6", include_bytes!("../profiles/DDJ-GRV6.csv"));
    let ddj800 = controller("DDJ-800", include_bytes!("../profiles/DDJ-800.csv"));
    let ddj1000 = controller("DDJ-1000", include_bytes!("../profiles/DDJ-1000.csv"));
    let (hub, events) = Hub::new(app.player.decks.clone(), crate::db::data_dir(), false);
    hub.devices.lock().extend([
        rx.clone(),
        op.clone(),
        grv.clone(),
        ddj800.clone(),
        ddj1000.clone(),
    ]);
    let tick = |app: &mut crate::app::App| {
        *hub.snap.lock() = snapshot(app);
        leds(app, &hub);
        [drain(&rx), drain(&op), drain(&grv)]
    };
    let [rx_empty, _, _] = tick(&mut app);
    assert!(rx_empty
        .windows(2)
        .any(|w| w == [[0xbb, 4, 127], [0xbb, 0x24, 127]]));
    for device in [&ddj800, &ddj1000] {
        let out = drain(device);
        assert!(out.contains(&[0x90, 0x5b, 0]));
        assert!(out.contains(&[0x90 + app.px.master, 0x59, 127]));
    }
    let decoded = audio();
    app.deck.track = Some(
        app.db
            .insert_track(&crate::model::Track {
                path: "cue-tone.wav".into(),
                duration: 4.0,
                ..Default::default()
            })
            .unwrap(),
    );
    app.deck.duration = 4.0;
    app.deck.audio = Some(decoded.clone());
    app.player.decks[0].lock().audio = Some(decoded);
    app.player.decks[0].lock().peak = [0.1, 1.0];
    app.set_hot_cue_at(0, 0.5);
    let mut cue = app.deck.cues[0].clone();
    cue.color = 32;
    app.update_cue(cue);
    app.set_cue_at(0.75);
    app.seek(1.5);
    app.px.fx[0].set_kind(0, crate::fx::Kind::Delay);
    app.px.fx[0].set_index(0, 4); // 3/4 beats
    let [r, o, g] = tick(&mut app);
    for device in [&ddj800, &ddj1000] {
        let out = drain(device);
        assert!(out
            .windows(2)
            .any(|p| p == [[0xb0, 0x14, 2], [0xb0, 0x34, 44]]));
        assert!(out
            .windows(2)
            .any(|p| p == [[0xb0, 0x17, 1], [0xb0, 0x37, 22]]));
        assert!(
            out.contains(&[0x90, 0x5b, 1])
                && out.contains(&[0x97, 0, 34])
                && out.contains(&[0x98, 0, 34])
        );
    }
    for pair in [
        [[0xbb, 0, 2], [0xbb, 0x20, 44]],
        [[0xbb, 4, 1], [0xbb, 0x24, 22]],
    ] {
        assert!(r.windows(2).any(|w| w == pair), "missing RX3 pair {pair:?}");
    }
    for (messages, expected) in [
        (
            &r,
            vec![
                [0xb0, 2, 84],
                [0x95, 0, 34],
                [0x95, 8, 34],
                [0x90, 0x51, 127],
                [0x9b, 0, 127],
            ],
        ),
        (
            &o,
            vec![
                [0xbb, 0, 61],
                [0xbb, 4, 31],
                [0x90, 8, 34],
                [0x90, 10, 34],
                [0x90, 0x51, 1],
                [0x9b, 4, 127],
                [0x90, 0x13, 127],
            ],
        ),
        (
            &g,
            vec![
                [0xbf, 0, 61],
                [0xb0, 2, 0x77],
                [0xb4, 0x64, 0x21],
                [0x97, 0, 127],
                [0x98, 0, 127],
                [0x9f, 0, 127],
            ],
        ),
    ] {
        for packet in expected {
            assert!(
                messages.contains(&packet),
                "missing {packet:?} in {messages:?}"
            );
        }
    }
    // No wall-clock sleep: force the next position to land inside the throttle interval.
    for dev in [&rx, &op, &grv] {
        let mut named = dev.named.lock();
        named.jog_interval = Duration::from_secs(30);
        named.last_ring[1] = Some(Instant::now());
    }
    app.seek(0.25);
    app.tempo_step(1);
    app.reverse_toggle(false);
    let [r, o, _] = tick(&mut app);
    assert!(r.iter().all(|p| p[0] != 0xbb), "position throttled");
    assert!(o.contains(&[0x90, 0x13, 0]) && o.contains(&[0x90, 0x21, 127]));
    app.tempo_reset();
    app.reverse_off();
    app.clear_hot_cue(0);
    let [r, o, g] = tick(&mut app);
    assert!(r.contains(&[0x95, 0, 0]) && o.contains(&[0x90, 8, 0]) && g.contains(&[0x97, 0, 0]));
    assert!(o.contains(&[0x90, 0x13, 127]) && o.contains(&[0x90, 0x21, 0]));
    let [r, o, g] = tick(&mut app);
    for packets in [r, o, g] {
        assert!(
            packets.iter().all(|p| matches!(p, [0x9b | 0x9f, _, 0])),
            "unchanged state re-sent {packets:?}"
        );
    }
    app.toggle_beat_sync();
    leds(&mut app, &hub);
    for device in [&ddj800, &ddj1000] {
        assert!(drain(device).contains(&[0x90, 0x5a, if app.deck.x.beat_sync { 127 } else { 0 }]));
    }
    // Use the same retiring-worker path as a physical endpoint, with a CPU-only sink.
    rx.alive.store(false, Relaxed);
    let mut closing = Vec::new();
    rx.run_output(|p| {
        closing.push(*p);
        Ok(())
    });
    assert!(closing
        .windows(2)
        .any(|w| w == [[0xbb, 4, 127], [0xbb, 0x24, 127]]));
    assert!(closing
        .windows(2)
        .any(|w| w == [[0xbb, 0, 0], [0xbb, 0x20, 0]]));
    assert!(closing.contains(&[0xb0, 2, 0]) && closing.contains(&[0x90, 0x51, 0]));
    app.unload_track();
    let [_, o, g] = tick(&mut app);
    assert!(o.contains(&[0xbb, 4, 0]) && o.contains(&[0xbb, 0, 0]) && o.contains(&[0x90, 0x51, 0]));
    assert!(g.contains(&[0xbf, 0, 0]) && g.contains(&[0xb0, 2, 0]));
    for device in [&ddj800, &ddj1000] {
        let out = drain(device);
        assert!(out.contains(&[0x90, 0x5b, 0]));
        assert!(out
            .windows(2)
            .any(|p| p == [[0xb0, 0x17, 127], [0xb0, 0x37, 127]]));
    }

    // The AN export requests a browser refresh by a CC press. Refresh the current
    // library view, keeping the other deck mappings and stored catalog intact.
    let map = MidiMap::load(
        "XDJ-AN",
        Some(b"@file,1,XDJ-AN\nBrowseRefresh,Refresh,,BB50,,,,,,,,,,,\n"),
        None,
    )
    .unwrap();
    let an = Device::mapped("XDJ-AN", "fixture".into(), map, true, None);
    hub.devices.lock().push(an.clone());
    hub.routing.lock().performance = true;
    app.midi.rx = Some(events);
    app.reload_tracks();
    app.set_view(crate::app::View::Collection);
    app.search.clear();
    app.rebuild_list();
    assert_eq!(app.list.len(), 1);
    app.search = "absent track".into();
    hub.input_message(&an, [0xbb, 0x50, 0], 0.0, 0, 0);
    crate::midi::apply_pending(&mut app, &hub);
    assert_eq!(app.list.len(), 1, "release");
    hub.input_message(&an, [0xbb, 0x50, 127], 1.0, 0, 0);
    crate::midi::apply_pending(&mut app, &hub);
    assert!(app.list.is_empty());
    assert_eq!(app.db.all_tracks().unwrap().len(), 1);
}

/// Track end warning (#322): `EndWarningIndicator` lights while a playing deck is within the
/// set time of its end, and goes out on a seek back, a stop, a new track and with the
/// setting off. The audio callback's published sample gives the same state.
#[test]
fn end_warning_lamp_follows_a_playing_deck_near_its_end() {
    let name = "End warning test";
    let csv = format!("@file,1,{name}\nEndWarningIndicator,End,Indicator,,,,,,,9B40,9B41,,,,\n");
    assert!(crate::midi::output_acts(
        "EndWarningIndicator",
        Kind::Indicator
    ));
    let d = controller(name, csv.as_bytes());
    let (hub, _) = Hub::new(
        std::array::from_fn(|_| Arc::default()),
        Default::default(),
        true,
    );
    hub.devices.lock().push(d.clone());
    hub.routing.lock().performance = true;
    hub.snap.lock().end_warning_secs = 1;
    // Four seconds of audio at 1 kHz.
    let track = audio();
    let set = |pos: f64, playing: bool, audio: &Arc<Decoded>| {
        let mut s = hub.decks[0].lock();
        s.audio = Some(audio.clone());
        s.pos = pos * 1000.0;
        s.playing = playing;
    };
    let lamp = || {
        hub.engine_outputs();
        drain(&d)
            .into_iter()
            .filter(|p| p[..2] == [0x9b, 0x40])
            .map(|p| p[2])
            .collect::<Vec<_>>()
    };
    set(2.5, true, &track);
    assert_eq!(lamp(), [0], "1.5 s left: dark");
    set(3.2, true, &track);
    assert_eq!(lamp(), [127], "0.8 s left while playing: lit");
    assert!(lamp().is_empty(), "sent once");
    set(1.0, true, &track);
    assert_eq!(lamp(), [0], "a seek back clears it");
    set(3.5, true, &track);
    assert_eq!(lamp(), [127]);
    set(3.5, false, &track);
    assert_eq!(lamp(), [0], "a stop clears it");
    set(3.6, true, &track);
    assert_eq!(lamp(), [127]);
    set(0.0, true, &audio());
    assert_eq!(lamp(), [0], "a new track clears it");
    set(3.9, true, &track);
    assert_eq!(lamp(), [127]);
    hub.snap.lock().end_warning_secs = 0;
    assert_eq!(lamp(), [0], "the setting off clears it");

    // The published sample of the same deck.
    hub.snap.lock().end_warning_secs = 1;
    let snap = *hub.snap.lock();
    let held = hub.decks[0].lock();
    hub.locked_feedback(&held, &snap, 0);
    let mut sample = crate::audio::FeedbackSample {
        audio: Arc::as_ptr(&track) as usize,
        seconds: 3.25,
        tempo: 1.0,
        level: 0.0,
        playing: true,
        looping: false,
        slipping: false,
        original_tempo: true,
        reverse: false,
        slip_enabled: false,
        searching: 0,
        stem_on: [true; 4],
        pad_detail: false,
    };
    assert!(
        hub.feedback_from_sample(0, &snap, &sample)
            .unwrap()
            .0
            .end_warning
    );
    sample.seconds = 2.0;
    assert!(
        !hub.feedback_from_sample(0, &snap, &sample)
            .unwrap()
            .0
            .end_warning
    );
    sample.seconds = 3.25;
    sample.playing = false;
    assert!(
        !hub.feedback_from_sample(0, &snap, &sample)
            .unwrap()
            .0
            .end_warning
    );
}
