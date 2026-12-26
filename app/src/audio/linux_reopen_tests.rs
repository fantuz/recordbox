//! Reopening single-open outputs (#296): by name and through the player, with a scripted card
//! that refuses a second open as ALSA's `hw:` does.

use super::*;

fn never_inspected(_: &str) -> Option<bool> {
    None
}

fn no_probe(label: &str) -> Probe {
    panic!("{label} needs no test open")
}

#[test]
fn the_name_settles_direct_cards_and_sound_servers() {
    for single in [
        "hw:CARD=PCH,DEV=0",
        "hw:0",
        "plughw:CARD=USB,DEV=0",
        "plughw:1,0",
    ] {
        assert_eq!(sharing(single, None), Sharing::Single, "{single}");
        assert_eq!(
            sharing(single, Some(false)),
            Sharing::Single,
            "{single} inspected"
        );
    }
    for shared in [
        "pipewire",
        "pulse",
        "jack",
        "null",
        "dmix",
        "dmix:CARD=PCH,DEV=0",
    ] {
        assert_eq!(sharing(shared, None), Sharing::Shared, "{shared}");
    }
    // `default` goes through PipeWire or PulseAudio unless it was inspected as something else
    // (plain ALSA, where it can be a card without dmix).
    assert_eq!(sharing("default", None), Sharing::Shared);
    assert_eq!(sharing("default", Some(true)), Sharing::Shared);
    assert_eq!(sharing("default", Some(false)), Sharing::Ask);
    // Any inspected ioplug is a sound server, whatever its name.
    assert_eq!(sharing("my_pipewire_sink", Some(true)), Sharing::Shared);
    for card_config in [
        "sysdefault",
        "sysdefault:CARD=PCH",
        "front:CARD=PCH,DEV=0",
        "surround51:CARD=PCH,DEV=0",
        "iec958:CARD=PCH,DEV=0",
        "default:CARD=PCH",
    ] {
        assert_eq!(
            sharing(card_config, None),
            Sharing::Ask,
            "{card_config}: with or without dmix"
        );
    }
}

#[test]
fn a_direct_card_on_either_side_closes_the_current_stream_first() {
    let decide = |current, new| closes_current(current, new, never_inspected, no_probe);
    assert!(decide(Some("hw:CARD=PCH,DEV=0"), Some("hw:CARD=PCH,DEV=0")));
    assert!(decide(Some("plughw:CARD=PCH,DEV=0"), Some("pipewire")));
    assert!(decide(Some("pipewire"), Some("hw:CARD=USB,DEV=0")));
    assert!(
        decide(None, Some("hw:0")),
        "nothing known about the current output"
    );
    assert!(!decide(Some("pipewire"), Some("pipewire")));
    assert!(!decide(Some("default"), Some("pulse")));
    assert!(!decide(None, Some("default")));
    assert!(!decide(Some("dmix:CARD=PCH,DEV=0"), Some("default")));
}

#[test]
fn a_card_configuration_is_asked_whether_it_opens_twice() {
    // `front:` on a card without dmix: the current stream holds the card, so a test open is
    // refused.
    let mut asked = Vec::new();
    let busy = |label: &str| {
        asked.push(label.to_owned());
        Probe::Busy
    };
    assert!(closes_current(
        Some("front:CARD=PCH,DEV=0"),
        Some("front:CARD=PCH,DEV=0"),
        never_inspected,
        busy
    ));
    assert_eq!(
        asked,
        ["front:CARD=PCH,DEV=0"],
        "a busy current output settles it"
    );
    // `sysdefault` over dmix opens a second time: no gap.
    let mut asked = Vec::new();
    let opens = |label: &str| {
        asked.push(label.to_owned());
        Probe::Opened
    };
    assert!(!closes_current(
        Some("sysdefault:CARD=PCH"),
        Some("sysdefault:CARD=PCH"),
        never_inspected,
        opens
    ));
    assert_eq!(asked, ["sysdefault:CARD=PCH", "sysdefault:CARD=PCH"]);
    // An inconclusive test open changes nothing.
    assert!(!closes_current(
        Some("sysdefault"),
        Some("pipewire"),
        never_inspected,
        |_: &str| Probe::Failed
    ));
    // Plain ALSA `default` without a sound server is asked as well.
    let plain_alsa = |label: &str| (label == "default").then_some(false);
    assert!(closes_current(
        Some("default"),
        Some("default"),
        plain_alsa,
        |_: &str| Probe::Busy
    ));
    assert!(!closes_current(
        Some("default"),
        Some("default"),
        plain_alsa,
        |_: &str| Probe::Opened
    ));
}

/// The player against a scripted card that holds one stream at a time.
#[cfg(target_os = "linux")]
mod player {
    use crate::audio::exclusive::tests_support::{scripted_card, scripted_device};
    use crate::audio::Player;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const CARD: &str = "hw:CARD=Test,DEV=0";

    /// The Audio page's stream options: a rate (0: the device's) and a buffer (0: the
    /// device's), exclusive mode off.
    fn options(rate: u32, buffer: u32) {
        let prefs = crate::app::Prefs {
            audio_rate: rate,
            audio_buffer: buffer,
            audio_exclusive: false,
            audio_low_latency_shared: false,
            ..crate::app::Prefs::default()
        };
        crate::prefs_ext::set_stream_opts(&prefs);
    }

    fn player() -> Player {
        // A named route defers opening, so no system device is touched.
        Player::with_device(Some("scripted output"), true)
    }

    fn card() -> (Arc<AtomicUsize>, cpal::Device) {
        let hardware = Arc::new(AtomicUsize::new(0));
        let device = scripted_card(CARD, hardware.clone(), None);
        (hardware, device)
    }

    fn holders(hardware: &AtomicUsize) -> usize {
        hardware.load(Ordering::Acquire)
    }

    #[test]
    fn a_new_buffer_size_reopens_a_direct_card() {
        let (hardware, device) = card();
        let mut player = player();
        options(0, 256);
        player.open_resolved_output(device.clone()).unwrap();
        assert_eq!(player.requested_buffer_frames, Some(256));
        assert_eq!(holders(&hardware), 1);
        options(0, 512);
        player
            .open_resolved_output(device.clone())
            .expect("the card reopens at the new size once the old stream let go");
        assert_eq!(player.requested_buffer_frames, Some(512));
        assert_eq!(holders(&hardware), 1, "exactly one stream holds the card");
        drop(player);
        assert_eq!(holders(&hardware), 0);
    }

    #[test]
    fn a_new_rate_reopens_a_direct_card() {
        let hardware = Arc::new(AtomicUsize::new(0));
        let device = scripted_card("plughw:CARD=Test,DEV=0", hardware.clone(), None);
        let mut player = player();
        options(48_000, 256);
        player.open_resolved_output(device.clone()).unwrap();
        assert_eq!(player.device_rate, 48_000);
        options(44_100, 256);
        player
            .open_resolved_output(device.clone())
            .expect("the card reopens at the new rate");
        assert_eq!(player.device_rate, 44_100);
        assert_eq!(holders(&hardware), 1);
    }

    #[test]
    fn a_direct_card_closes_before_a_sound_server_that_needs_it_opens() {
        // PipeWire can only start on the card once Recordbox's direct stream let go.
        let (hardware, device) = card();
        let pipewire = scripted_card("pipewire", hardware.clone(), None);
        let mut player = player();
        options(0, 256);
        player.open_resolved_output(device).unwrap();
        player
            .open_resolved_output(pipewire)
            .expect("the direct card closed first");
        assert_eq!(holders(&hardware), 1);
    }

    #[test]
    fn each_step_of_the_guided_buffer_check_reopens_a_direct_card() {
        use crate::audio::buffer_check::{
            Action, BufferCheck, Counters, Reading, Start, SETTLE_TIME, STEP_TIME,
        };
        use std::time::{Duration, Instant};
        let (hardware, device) = card();
        let mut player = player();
        options(0, 512);
        player.open_resolved_output(device.clone()).unwrap();
        let start = Start {
            setting: 512,
            open_frames: Some(512),
            delivered: Some(512),
            range: None,
        };
        let mut now = Instant::now();
        let mut check = BufferCheck::plan(start, now).unwrap();
        let mut reopened = Vec::new();
        let mut restored = false;
        for _ in 0..1_000 {
            if check.over() && !check.restore_pending() {
                break;
            }
            let reading = Reading {
                open_frames: player.requested_buffer_frames,
                counters: Counters::default(),
                peak_load_pct: 20.0,
                delivered: None,
            };
            match check.tick(now, Some(reading)) {
                Action::Open(frames) => {
                    // The page reopens through `switch_device` as the slider does.
                    options(0, frames);
                    let opened = player.open_resolved_output(device.clone());
                    let accepted = opened.is_ok() && player.requested_buffer_frames == Some(frames);
                    assert!(accepted, "{frames} frames: {opened:?}");
                    assert_eq!(holders(&hardware), 1);
                    reopened.push(frames);
                    check.opened(now, accepted);
                }
                Action::Restore => {
                    options(0, 512);
                    player
                        .open_resolved_output(device.clone())
                        .expect("the size Preferences holds comes back");
                    restored = true;
                    check.restored();
                }
                Action::Wait => {}
            }
            now += SETTLE_TIME.min(STEP_TIME) / 2 + Duration::from_millis(1);
        }
        assert_eq!(reopened, [256, 128, 64], "every smaller size was measured");
        assert!(restored);
        assert!(check.steps().iter().all(|step| !step.refused));
        assert_eq!(player.requested_buffer_frames, Some(512));
        assert_eq!(holders(&hardware), 1);
    }

    #[test]
    fn a_refused_reopen_after_closing_hands_over_to_recovery_and_the_working_settings_come_back() {
        use std::sync::atomic::Ordering::Acquire;
        let (hardware, device) = card();
        let refusing = scripted_card(
            CARD,
            hardware.clone(),
            Some(cpal::ErrorKind::UnsupportedConfig),
        );
        let mut player = player();
        options(0, 256);
        player.open_resolved_output(device.clone()).unwrap();
        options(0, 128);
        let error = player
            .open_resolved_output(refusing)
            .expect_err("the card refuses the new setting");
        assert!(
            !error.to_string().contains("in use by another application"),
            "the card was free when it refused: {error}"
        );
        assert!(player.stream.is_none(), "the old stream closed first");
        assert_eq!(holders(&hardware), 0);
        assert!(
            player.lost.load(Acquire) && player.invalidated.load(Acquire),
            "recovery reopens the selected output"
        );
        // Preferences puts the working setting back (`settle_audio`).
        options(0, 256);
        player.open_resolved_output(device).unwrap();
        assert!(!player.lost.load(Acquire));
        assert_eq!(player.requested_buffer_frames, Some(256));
        assert_eq!(holders(&hardware), 1);
    }

    #[test]
    fn a_shared_output_keeps_playing_while_its_replacement_is_refused() {
        use std::sync::atomic::Ordering::Acquire;
        let shared = scripted_device("pipewire");
        let refusing = scripted_card(
            "pipewire",
            Arc::new(AtomicUsize::new(0)),
            Some(cpal::ErrorKind::UnsupportedConfig),
        );
        let mut player = player();
        options(0, 256);
        player.open_resolved_output(shared).unwrap();
        options(0, 128);
        assert!(player.open_resolved_output(refusing).is_err());
        assert!(
            player.stream.is_some(),
            "the replacement opens before the current stream closes"
        );
        assert!(!player.lost.load(Acquire));
        assert_eq!(player.requested_buffer_frames, Some(256));
    }
}
