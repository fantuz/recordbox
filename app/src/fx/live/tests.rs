use super::*;
use crate::mfx::Phase;

fn base() -> Route {
    Route {
        settings: [UnitParams::new(); 2],
        enabled: true,
        performance: true,
        color: [(0, 0.5, 0.5); 2],
        release: None,
        master_bpm: 120.0,
        pads: [PadSet::NONE; 4],
        pad_bpm: [120.0; 4],
        pad_quantize: [false; 4],
        merge: None,
        cancel: [0; 2],
        absorbed: Default::default(),
    }
}

fn submit(mail: &Mailbox, route: Route, rate: u32) {
    let result = mail.submit(
        route,
        None,
        route.pads.map(|p| p.any()),
        route.release.is_some(),
        rate,
        SampleUpdates::default(),
    );
    assert!(result.is_ok_and(|result| result.complete));
}

fn receive(mail: &Mailbox, live: &mut Option<Box<Rack>>) {
    let ((), traffic) = crate::rt_guard::forbid_alloc(|| mail.receive(live));
    assert_eq!(traffic, 0, "transfer allocated or freed memory");
}

#[test]
fn queued_rate_change_retires_old_rack_once_and_ui_collects_it() {
    let mail = Mailbox::new();
    let mut live = None;
    submit(&mail, base(), 48_000);
    receive(&mail, &mut live);
    let old = live.as_ref().unwrap().scratch[0].as_ptr();
    let mut next = base();
    next.release = Some((1, 0.5));
    submit(&mail, next, 48_000);
    // The stale press was for the old device. Two commands are queued for
    // the replacement before a single period is rendered.
    submit(&mail, base(), 96_000);
    next.release = Some((2, 1.0));
    submit(&mail, next, 96_000);
    receive(&mail, &mut live);
    let fresh = live.as_ref().unwrap().scratch[0].as_ptr();
    assert_ne!(fresh, old);
    assert_eq!(live.as_ref().unwrap().rate_capacity, 96_000);
    assert_eq!(live.as_ref().unwrap().master_release, None);
    receive(&mail, &mut live);
    assert_eq!(live.as_ref().unwrap().master_release, next.release);
    for _ in 0..64 {
        receive(&mail, &mut live);
    }
    assert_eq!(live.as_ref().unwrap().scratch[0].as_ptr(), fresh);
    assert_eq!(
        mail.stage
            .lock()
            .as_ref()
            .unwrap()
            .replacement
            .as_ref()
            .unwrap()
            .scratch[0]
            .as_ptr(),
        old
    );
    mail.collect();
    assert!(mail.stage.lock().as_ref().unwrap().replacement.is_none());
}

#[test]
fn a_superseded_rate_never_replaces_the_sounding_rack() {
    let mail = Mailbox::new();
    let mut live = None;
    submit(&mail, base(), 48_000);
    receive(&mail, &mut live);
    let original = live.as_ref().unwrap().scratch[0].as_ptr();
    live.as_mut().unwrap().scratch[0][0] = 0.75;
    let mut stale = base();
    stale.release = Some((2, 0.5));
    stale.settings[0].assign[1] = true;
    submit(&mail, stale, 96_000);
    let mut back = base();
    back.settings[1].assign[0] = true;
    submit(&mail, back, 48_000);
    receive(&mail, &mut live);
    let r = live.as_ref().unwrap();
    assert_eq!(r.scratch[0].as_ptr(), original);
    assert_eq!(r.scratch[0][0], 0.75);
    assert!(r.units[1].channels[0].is_some());
    assert!(r.units[0].channels[1].is_none());
    assert!(r.master_release.is_none());

    submit(&mail, stale, 96_000);
    let mut stage = mail.take().unwrap();
    assert!(!stage.prepare_at(&back, [false; 4], false, 192_000, Instant::now(), || None));
    stage.enqueue(Change::Route(back));
    mail.publish(stage);
    receive(&mail, &mut live);
    let r = live.as_ref().unwrap();
    assert_eq!(r.scratch[0].as_ptr(), original);
    assert_eq!(r.rate_capacity, 48_000);
    assert_eq!(r.rejected_rate, Some(192_000));
    assert!(r.master_release.is_none());
    assert!(!mail.pending.load(Acquire));
}

#[test]
fn pad_merge_and_release_edges_survive_delayed_consumption_and_cancel_cleanly() {
    let mail = Mailbox::new();
    let mut live = None;
    submit(&mail, base(), 48_000);
    receive(&mail, &mut live);
    let mut on = base();
    on.release = Some((1, 0.5));
    on.pads[0].beat = Some(SlotParams {
        on: true,
        ..SlotParams::new(Kind::Echo)
    });
    let cmd = Cmd {
        on: true,
        cancel: 0,
        knob: 0.4,
        comps: [1, 23, 24, 23],
        deck: 0,
        bpm: 120.0,
        gain: 1.0,
        playing: true,
    };
    on.merge = Some([
        cmd,
        Cmd {
            on: false,
            deck: 1,
            ..cmd
        },
    ]);
    let mut off = base();
    off.merge = on
        .merge
        .map(|pair| pair.map(|cmd| Cmd { on: false, ..cmd }));
    submit(&mail, on, 48_000);
    submit(&mail, off, 48_000);
    // Still no callback. The UI can see stale idle feedback and select deck 3.
    let mut switched = off;
    switched.merge.as_mut().unwrap()[0].deck = 2;
    submit(&mail, switched, 48_000);
    for (held, phase) in [(true, Phase::Build), (false, Phase::Release)] {
        receive(&mail, &mut live);
        let r = live.as_mut().unwrap();
        assert_eq!(r.master_release.is_some(), held);
        assert_eq!(r.pad_set[0].any(), held);
        assert_eq!(
            r.pads[0].as_ref().unwrap().ch.slots[0].rev_needs(Kind::Echo, false),
            0
        );
        let mut block = [0.0; 384];
        let ((), traffic) = crate::rt_guard::forbid_alloc(|| {
            r.begin_period(192, 48_000);
            r.process(0, &mut block, 48_000);
            r.process(MASTER, &mut block, 48_000);
            mail.report(r);
        });
        assert_eq!(traffic, 0);
        assert_eq!(mail.status().unwrap().merge.unwrap().phase[0], phase);
    }
    receive(&mail, &mut live);
    let engine = live.as_ref().unwrap().merge.as_ref().unwrap();
    assert_eq!(engine.phase(0), Phase::Release);
    assert_eq!(engine.cmd[0].deck, 0);

    // Leaving Performance cancels even a pending press and a running drop.
    submit(&mail, on, 48_000);
    assert!(mail.idle(false, [1, 2], None));
    receive(&mail, &mut live);
    let r = live.as_ref().unwrap();
    assert!(!r.active());
    assert!(!r.merge.as_ref().unwrap().busy());
    assert_eq!(r.merge.as_ref().unwrap().cmd[1].cancel, 2);
    assert!(!mail.pending.load(Acquire));
}

#[test]
fn full_queue_resynchronizes_without_replaying_a_held_button_or_stale_knob() {
    let mail = Mailbox::new();
    let mut live = None;
    let mut held = base();
    held.settings[0].assign[0] = true;
    held.settings[0].one.on = true;
    held.settings[0].single = true;
    held.settings[0].one.kind = Kind::Echo;
    held.release = Some((1, 1.0));
    for i in 0..EDGES {
        held.settings[0].one.on = i % 2 == 1;
        submit(&mail, held, 48_000);
    }
    let mut released = held;
    released.release = None;
    released.settings[0].one.on = false;
    released.settings[0].one.kind = Kind::PitchEcho;
    submit(&mail, released, 48_000);
    released.settings[0].one.level = 0.625;
    assert!(mail.knobs(Knobs::read(&released.settings), None, Default::default()));
    receive(&mail, &mut live);
    let r = live.as_ref().unwrap();
    assert!(r.units[0].params == released.settings[0]);
    assert!(r.beat_fx_prepared(&released.settings));
    assert_eq!(r.master_release, None);
    assert!(!mail.pending.load(Acquire));
    // Fault recovery invalidates every unpublished command for the old DSP.
    submit(&mail, held, 48_000);
    mail.repaired(live.as_deref());
    receive(&mail, &mut live);
    assert_eq!(live.as_ref().unwrap().master_release, None);
    mail.collect();
    assert!(mail.stage.lock().as_ref().unwrap().additions.is_empty());
}

#[test]
fn reservation_failure_throttles_retries_while_releases_still_reach_audio() {
    let mut stage = Stage::default();
    let now = Instant::now();
    let pads = [false; 4];
    assert!(!stage.prepare_at(&base(), pads, false, 96_000, now, || None));
    assert!(
        !stage.prepare_at(&base(), pads, false, 96_000, now, || panic!(
            "immediate retry"
        ))
    );
    assert!(
        stage.prepare_at(&base(), pads, false, 48_000, now, || Some(Box::new(
            Rack::new()
        )))
    );
    let mut live = None;
    stage.install(&mut live);
    live.as_mut().unwrap().master_release = Some((1, 0.5));
    let mut stale = base();
    stale.release = Some((2, 1.0));
    stage.enqueue(Change::Route(stale));
    assert!(!stage.prepare_at(&base(), pads, false, 96_000, now, || None));
    assert!(
        !stage.prepare_at(&base(), pads, false, 96_000, now, || panic!(
            "immediate retry"
        ))
    );
    assert!(stage.edges.is_empty(), "stale ON from the previous device");
    let mail = Mailbox::new();
    stage.enqueue(Change::Route(base()));
    mail.publish(stage);
    receive(&mail, &mut live);
    let r = live.as_ref().unwrap();
    assert_eq!(r.master_release, None);
    assert_eq!(
        r.capacity_reduction(),
        CapacityReduction::new(96_000, 48_000)
    );
    let mut stage = mail.take().unwrap();
    assert!(stage.prepare_at(
        &base(),
        pads,
        false,
        96_000,
        now + Duration::from_secs(6),
        || Some(Box::new(Rack::new_at(96_000)))
    ));
}

#[test]
fn repeated_frames_of_a_hold_leave_room_for_the_release() {
    let mut stage = Stage::default();
    let mut press = base();
    press.pads[0].release = Some((1, 0.5));
    for i in 0..(EDGES * 16) {
        press.settings[0].one.level = 0.25 + 0.01 * (i % 8) as f32;
        press.settings[0].bpm[0] += 0.1;
        stage.enqueue(Change::Route(press));
    }
    stage.enqueue(Change::Route(base()));
    assert_eq!(stage.edges.len(), 2);
    assert!(
        matches!(stage.edges.front(),Some(Change::Route(r)) if r.pads[0].any() && r.settings == press.settings)
    );
    assert!(matches!(stage.edges.back(),Some(Change::Route(r)) if !r.pads[0].any()));
}

#[test]
fn idle_keeps_space_tails_audible_on_master_and_sampler() {
    let mail = Mailbox::new();
    let mut live = None;
    let mut route = base();
    route.color = [(5, 0.85, 0.5); 2];
    submit(&mail, route, 48_000);
    receive(&mail, &mut live);
    let mut tone = [0.0; 512];
    for i in 0..40 {
        for (j, pair) in tone.chunks_exact_mut(2).enumerate() {
            pair.fill(
                0.5 * (std::f32::consts::TAU * 330.0 * (256 * i + j) as f32 / 48_000.0).sin(),
            );
        }
        for ch in [MASTER, SAMPLER] {
            let mut block = tone;
            live.as_mut().unwrap().process(ch, &mut block, 48_000);
        }
    }
    assert!(mail.idle(true, [0; 2], None));
    receive(&mail, &mut live);
    let r = live.as_mut().unwrap();
    assert!(!r.enabled && r.active() && r.sampler_in_use());
    for ch in [MASTER, SAMPLER] {
        let mut silent = [0.0; 512];
        r.process(ch, &mut silent, 48_000);
        assert!(
            silent.iter().any(|x| x.abs() > 1e-5),
            "lost tail on bus {ch}"
        );
    }
}
