//! The reservation protocol and the player's decisions against a scripted session bus (#296).

use super::*;
use parking_lot::Mutex;
use std::collections::HashMap;

/// How the scripted application holding a card answers RequestRelease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Gives the name up and answers true (WirePlumber, PulseAudio).
    Release,
    /// Answers false (JACK).
    Refuse,
    /// Never answers in time.
    Silent,
    /// Answers true, but a third application takes the name first.
    ReleaseToThird,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Owner {
    Us,
    Other(&'static str, Answer),
    Third,
}

#[derive(Default)]
struct State {
    unavailable: Option<String>,
    owners: HashMap<String, Owner>,
    exported: HashMap<String, Arc<Holder>>,
    log: Vec<String>,
}

#[derive(Default)]
struct FakeBus {
    state: Mutex<State>,
}

impl FakeBus {
    fn new() -> Arc<FakeBus> {
        Arc::new(FakeBus::default())
    }

    fn held_by(self: &Arc<Self>, device: &str, name: &'static str, answer: Answer) -> Arc<Self> {
        self.state
            .lock()
            .owners
            .insert(device.to_owned(), Owner::Other(name, answer));
        Arc::clone(self)
    }

    fn without_bus(self: &Arc<Self>) -> Arc<Self> {
        self.state.lock().unavailable = Some("no session D-Bus (test)".to_owned());
        Arc::clone(self)
    }

    fn owner(&self, device: &str) -> Option<Owner> {
        self.state.lock().owners.get(device).cloned()
    }

    fn exported(&self, device: &str) -> bool {
        self.state.lock().exported.contains_key(device)
    }

    fn log(&self) -> Vec<String> {
        self.state.lock().log.clone()
    }

    /// Another application calls RequestRelease on Recordbox's object, as the zbus object
    /// would answer it: the name is given up on a grant.
    fn ask(&self, device: &str, priority: i32) -> Option<bool> {
        let holder = self.state.lock().exported.get(device).cloned()?;
        let granted = holder.request_release(priority);
        if granted {
            self.state.lock().owners.remove(device);
        }
        Some(granted)
    }

    fn dyn_bus(self: &Arc<Self>) -> Arc<dyn ReserveBus> {
        Arc::clone(self) as Arc<dyn ReserveBus>
    }
}

impl ReserveBus for FakeBus {
    fn export(&self, holder: Arc<Holder>) -> Result<(), BusError> {
        let mut state = self.state.lock();
        if let Some(reason) = &state.unavailable {
            return Err(BusError::Unavailable(reason.clone()));
        }
        state.log.push(format!("export {}", holder.device));
        state.exported.insert(holder.device.clone(), holder);
        Ok(())
    }

    fn unexport(&self, device: &str) {
        let mut state = self.state.lock();
        state.log.push(format!("unexport {device}"));
        state.exported.remove(device);
    }

    fn request_name(&self, device: &str, replace: bool) -> Result<NameReply, BusError> {
        let mut state = self.state.lock();
        if let Some(reason) = &state.unavailable {
            return Err(BusError::Unavailable(reason.clone()));
        }
        state
            .log
            .push(format!("request_name {device} replace={replace}"));
        match state.owners.get(device) {
            None => {
                state.owners.insert(device.to_owned(), Owner::Us);
                Ok(NameReply::PrimaryOwner)
            }
            Some(Owner::Us) => Ok(NameReply::AlreadyOwner),
            Some(_) => Ok(NameReply::Exists),
        }
    }

    fn release_name(&self, device: &str) {
        let mut state = self.state.lock();
        state.log.push(format!("release_name {device}"));
        if state.owners.get(device) == Some(&Owner::Us) {
            state.owners.remove(device);
        }
    }

    fn owns(&self, device: &str) -> bool {
        self.state.lock().owners.get(device) == Some(&Owner::Us)
    }

    fn request_release(&self, device: &str, priority: i32) -> Result<bool, BusError> {
        let mut state = self.state.lock();
        state
            .log
            .push(format!("request_release {device} priority={priority}"));
        match state.owners.get(device).cloned() {
            Some(Owner::Other(_, Answer::Release)) => {
                state.owners.remove(device);
                Ok(true)
            }
            Some(Owner::Other(_, Answer::ReleaseToThird)) => {
                state.owners.insert(device.to_owned(), Owner::Third);
                Ok(true)
            }
            Some(Owner::Other(_, Answer::Refuse)) => Ok(false),
            Some(Owner::Other(_, Answer::Silent)) => {
                Err(BusError::NoAnswer("timed out".to_owned()))
            }
            _ => Err(BusError::NoAnswer("no owner".to_owned())),
        }
    }

    fn holder_name(&self, device: &str) -> Option<String> {
        match self.state.lock().owners.get(device) {
            Some(Owner::Other(name, _)) => Some((*name).to_owned()),
            _ => None,
        }
    }
}

const PCM: &str = "hw:CARD=Audio,DEV=0";

// ------------------------------------------------------------------ card names

#[test]
fn direct_card_outputs_are_parsed_and_others_are_not() {
    let pcm = |card: CardRef, device| Some(DirectPcm { card, device });
    assert_eq!(
        direct_pcm("hw:CARD=PCH,DEV=0"),
        pcm(CardRef::Id("PCH".into()), 0)
    );
    assert_eq!(
        direct_pcm("plughw:CARD=Audio,DEV=1"),
        pcm(CardRef::Id("Audio".into()), 1)
    );
    assert_eq!(direct_pcm("hw:CARD=2,DEV=0"), pcm(CardRef::Index(2), 0));
    assert_eq!(direct_pcm("hw:1"), pcm(CardRef::Index(1), 0));
    assert_eq!(direct_pcm("hw:1,3"), pcm(CardRef::Index(1), 3));
    assert_eq!(direct_pcm("hw:PCH,2"), pcm(CardRef::Id("PCH".into()), 2));
    assert_eq!(
        direct_pcm("hw:CARD=\"Audio\""),
        pcm(CardRef::Id("Audio".into()), 0)
    );
    assert_eq!(
        direct_pcm("hw:DEV=1,CARD=Audio"),
        pcm(CardRef::Id("Audio".into()), 1)
    );
    for other in [
        "default",
        "pipewire",
        "pulse",
        "sysdefault:CARD=PCH",
        "dmix:CARD=PCH,DEV=0",
        "front:CARD=PCH,DEV=0",
        "hw:",
        "hw:CARD=",
        "hw:CARD=PCH,DEV=x",
        "null",
        "",
    ] {
        assert_eq!(direct_pcm(other), None, "{other}");
    }
}

#[test]
fn card_ids_resolve_to_the_index_in_the_reservation_name() {
    let cards = |id: &str| match id {
        "PCH" => Some(0),
        "Audio" => Some(3),
        _ => None,
    };
    assert_eq!(
        card_index(&CardRef::Index(5), |_| panic!("an index needs no lookup")),
        Some(5)
    );
    assert_eq!(card_index(&CardRef::Id("Audio".into()), cards), Some(3));
    assert_eq!(card_index(&CardRef::Id("Gone".into()), cards), None);
    assert_eq!(reservation_device(3), "Audio3");
}

#[test]
fn substream_status_names_the_process_holding_a_busy_card() {
    assert_eq!(parse_substream("closed\n"), Substream::Closed);
    let running = "state: RUNNING\nowner_pid   : 4242\ntrigger_time: 1.0\n";
    assert_eq!(
        parse_substream(running),
        Substream::Open { pid: Some(4242) }
    );
    assert_eq!(
        parse_substream("state: OPEN\n"),
        Substream::Open { pid: None }
    );
    let open = Substream::Open { pid: Some(7) };
    assert_eq!(busy_owner(&[]), None, "no ALSA status: assume free");
    assert_eq!(
        busy_owner(&[open, Substream::Closed]),
        None,
        "a free substream"
    );
    assert_eq!(busy_owner(&[open]), Some(Some(7)));
    assert_eq!(busy_owner(&[Substream::Open { pid: None }]), Some(None));
}

// ------------------------------------------------------------------ protocol

#[test]
fn a_free_card_is_reserved_without_asking_anyone() {
    let bus = FakeBus::new();
    let reservation = acquire(bus.dyn_bus(), 3, PCM).expect("free card");
    assert_eq!(reservation.card(), 3);
    assert!(!reservation.taken_over());
    assert_eq!(bus.owner("Audio3"), Some(Owner::Us));
    assert!(bus.exported("Audio3"));
    assert_eq!(
        bus.log(),
        ["export Audio3", "request_name Audio3 replace=false"],
        "the object is served before the name is taken"
    );
    let holder = bus.state.lock().exported["Audio3"].clone();
    assert_eq!(holder.application_device_name, PCM);
}

#[test]
fn a_sound_server_releases_the_card_at_recordboxs_priority() {
    let bus = FakeBus::new().held_by("Audio1", "WirePlumber", Answer::Release);
    let reservation = acquire(bus.dyn_bus(), 1, PCM).expect("WirePlumber releases");
    assert!(reservation.taken_over());
    assert_eq!(bus.owner("Audio1"), Some(Owner::Us));
    assert_eq!(
        bus.log(),
        [
            "export Audio1",
            "request_name Audio1 replace=false",
            "request_release Audio1 priority=10",
            "request_name Audio1 replace=true"
        ],
    );
}

#[test]
fn the_priority_is_above_both_sound_servers_and_below_jack() {
    // PulseAudio (reserve.c) releases only to a higher priority than its 0; WirePlumber refuses
    // only one below its -20; JACK2 holds INT32_MAX and never releases.
    const { assert!(PRIORITY > 0 && PRIORITY >= -20 && PRIORITY < i32::MAX) };
}

#[test]
fn a_refusing_owner_is_named_and_nothing_stays_served() {
    let bus = FakeBus::new().held_by("Audio2", "Jack audio server", Answer::Refuse);
    let refusal = acquire(bus.dyn_bus(), 2, PCM).err().expect("JACK refuses");
    assert_eq!(
        refusal,
        Refusal::Refused {
            card: 2,
            holder: Some("Jack audio server".into())
        }
    );
    assert!(
        refusal.message().starts_with(
            "Exclusive mode: Jack audio server is using sound card 2 and would not release it."
        ),
        "{}",
        refusal.message()
    );
    assert!(!bus.exported("Audio2"));
    assert_eq!(
        bus.owner("Audio2"),
        Some(Owner::Other("Jack audio server", Answer::Refuse))
    );
}

#[test]
fn an_owner_that_does_not_answer_counts_as_a_refusal() {
    let bus = FakeBus::new().held_by("Audio2", "Other DJ app", Answer::Silent);
    let refusal = acquire(bus.dyn_bus(), 2, PCM).err().expect("no answer");
    assert_eq!(
        refusal,
        Refusal::NoAnswer {
            card: 2,
            holder: Some("Other DJ app".into())
        }
    );
    assert!(refusal.message().contains("Other DJ app did not answer"));
    assert!(!bus.exported("Audio2"));
}

#[test]
fn a_contender_that_takes_the_released_card_first_wins() {
    let bus = FakeBus::new().held_by("Audio4", "WirePlumber", Answer::ReleaseToThird);
    let refusal = acquire(bus.dyn_bus(), 4, PCM).err().expect("race lost");
    assert_eq!(refusal, Refusal::Lost { card: 4 });
    assert!(!bus.exported("Audio4"));
    assert_eq!(bus.owner("Audio4"), Some(Owner::Third));
}

#[test]
fn without_a_session_bus_the_card_is_not_reserved() {
    let bus = FakeBus::new().without_bus();
    assert!(matches!(
        acquire(bus.dyn_bus(), 0, PCM),
        Err(Refusal::Unavailable(_))
    ));
}

#[test]
fn dropping_the_reservation_gives_the_card_back() {
    let bus = FakeBus::new();
    let reservation = acquire(bus.dyn_bus(), 3, PCM).unwrap();
    drop(reservation);
    assert_eq!(bus.owner("Audio3"), None);
    assert!(!bus.exported("Audio3"));
    assert_eq!(bus.log()[2..], ["release_name Audio3", "unexport Audio3"]);
}

#[test]
fn release_requests_are_refused_while_the_output_plays() {
    let bus = FakeBus::new();
    let reservation = acquire(bus.dyn_bus(), 1, PCM).unwrap();
    // Open or opening: nobody gets the card, not even JACK's INT32_MAX.
    assert_eq!(bus.ask("Audio1", i32::MAX), Some(false));
    assert_eq!(bus.ask("Audio1", -20), Some(false));
    assert_eq!(bus.owner("Audio1"), Some(Owner::Us));
    // Parked: a strictly higher priority gets it, an equal or lower one does not.
    reservation.pause();
    assert_eq!(bus.ask("Audio1", PRIORITY), Some(false));
    assert_eq!(bus.ask("Audio1", -20), Some(false));
    assert_eq!(bus.ask("Audio1", PRIORITY + 1), Some(true));
    assert!(
        !reservation.resume(),
        "given up: the next open must ask again"
    );
    drop(reservation);
    assert!(
        !bus.log().contains(&"release_name Audio1".to_owned()),
        "a given-up name is not released twice"
    );
    assert!(!bus.exported("Audio1"));
}

#[test]
fn a_parked_reservation_resumes_when_nobody_asked_for_it() {
    let bus = FakeBus::new();
    let reservation = acquire(bus.dyn_bus(), 1, PCM).unwrap();
    reservation.pause();
    assert!(reservation.resume());
    assert_eq!(bus.ask("Audio1", i32::MAX), Some(false), "in use again");
}

// ------------------------------------------------------------------ the player's output

fn lookup(id: &str) -> Option<u32> {
    (id == "Audio").then_some(1)
}

fn reserve_on(bus: &Arc<FakeBus>) -> impl FnOnce(u32, &str) -> Result<Reservation, Refusal> + '_ {
    move |card: u32, pcm: &str| acquire(bus.dyn_bus(), card, pcm)
}

fn never(_: u32, _: &str) -> Result<Reservation, Refusal> {
    panic!("no reservation expected")
}

#[test]
fn exclusive_mode_off_or_an_indirect_output_reserves_nothing() {
    let mut held = None;
    for (label, requested) in [
        (Some(PCM), false),
        (Some("pipewire"), true),
        (Some("default"), true),
        (None, true),
    ] {
        let claim = Claim::prepare(label, requested, &mut held, lookup, never).unwrap();
        assert!(!claim.closes_current(), "{label:?}");
    }
}

#[test]
fn a_direct_card_is_reserved_and_kept_with_the_output() {
    let bus = FakeBus::new().held_by("Audio1", "WirePlumber", Answer::Release);
    let mut held = None;
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus)).unwrap();
    assert!(claim.closes_current());
    let mut waited = None;
    claim.current_closed_with(|card, device| waited = Some((card, device)));
    assert_eq!(
        waited,
        Some((1, 0)),
        "WirePlumber gets time to close the card it handed over"
    );
    let mut path = crate::audio::OutputPath {
        host: "ALSA".into(),
        exclusive_fallback: None,
        ..Default::default()
    };
    assert_eq!(
        claim.log_line().as_deref(),
        Some("Exclusive mode: reserved sound card 1 (Audio1) from WirePlumber")
    );
    claim.finish(&mut path, &mut held);
    assert_eq!(path.host, EXCLUSIVE_HOST);
    assert!(matches!(&held, Some(Hold::Reserved(r)) if r.card() == 1));
    assert_eq!(bus.owner("Audio1"), Some(Owner::Us));
}

#[test]
fn reopening_on_the_same_card_reuses_the_reservation() {
    let bus = FakeBus::new();
    let mut held = Some(Hold::Reserved(acquire(bus.dyn_bus(), 1, PCM).unwrap()));
    pause(&held); // the stream closed (retired or parked)
    let mut claim = Claim::prepare(
        Some("plughw:CARD=Audio,DEV=0"),
        true,
        &mut held,
        lookup,
        never,
    )
    .unwrap();
    assert!(held.is_none());
    assert!(claim.closes_current());
    claim.current_closed_with(|_, _| panic!("no takeover to wait for"));
    assert_eq!(claim.log_line(), None);
    assert_eq!(
        bus.ask("Audio1", i32::MAX),
        Some(false),
        "in use again for the reopened output"
    );
    claim.finish(&mut crate::audio::OutputPath::default(), &mut held);
    assert_eq!(
        bus.log()
            .iter()
            .filter(|line| line.starts_with("request_name"))
            .count(),
        1
    );
}

#[test]
fn a_card_given_up_while_parked_is_asked_for_again() {
    let bus = FakeBus::new();
    let mut held = Some(Hold::Reserved(acquire(bus.dyn_bus(), 1, PCM).unwrap()));
    pause(&held);
    assert_eq!(
        bus.ask("Audio1", i32::MAX),
        Some(true),
        "JACK took the parked card"
    );
    bus.state.lock().owners.insert(
        "Audio1".into(),
        Owner::Other("Jack audio server", Answer::Refuse),
    );
    let error = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus))
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("Jack audio server is using sound card 1"),
        "{error}"
    );
    assert!(held.is_none(), "the given-up reservation is gone");
}

#[test]
fn a_refused_card_leaves_the_current_output_and_its_hold_alone() {
    let bus = FakeBus::new();
    let mut held = Some(Hold::Reserved(
        acquire(bus.dyn_bus(), 0, "hw:CARD=PCH,DEV=0").unwrap(),
    ));
    bus.state.lock().owners.insert(
        "Audio1".into(),
        Owner::Other("Jack audio server", Answer::Refuse),
    );
    let error = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus))
        .err()
        .expect("refused");
    assert!(
        error
            .to_string()
            .starts_with("Exclusive mode: Jack audio server"),
        "{error}"
    );
    assert!(
        matches!(&held, Some(Hold::Reserved(r)) if r.card() == 0),
        "card 0 stays reserved for the output that keeps playing"
    );
    assert_eq!(bus.owner("Audio0"), Some(Owner::Us));
}

#[test]
fn another_card_is_reserved_before_the_previous_one_is_given_up() {
    let bus = FakeBus::new();
    let mut held = Some(Hold::Reserved(
        acquire(bus.dyn_bus(), 0, "hw:CARD=PCH,DEV=0").unwrap(),
    ));
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus)).unwrap();
    assert_eq!(
        bus.owner("Audio0"),
        Some(Owner::Us),
        "the playing output still holds its card"
    );
    assert_eq!(bus.owner("Audio1"), Some(Owner::Us));
    claim.current_closed_with(|_, _| {});
    assert_eq!(bus.owner("Audio0"), None, "given up once its output closed");
    claim.finish(&mut crate::audio::OutputPath::default(), &mut held);
    assert!(matches!(&held, Some(Hold::Reserved(r)) if r.card() == 1));
}

#[test]
fn turning_exclusive_mode_off_gives_the_card_up_after_the_output_closes() {
    let bus = FakeBus::new();
    let mut held = Some(Hold::Reserved(acquire(bus.dyn_bus(), 1, PCM).unwrap()));
    let mut claim = Claim::prepare(Some(PCM), false, &mut held, lookup, never).unwrap();
    assert!(
        claim.closes_current(),
        "the exclusive stream closes before the card reopens"
    );
    assert_eq!(bus.owner("Audio1"), Some(Owner::Us));
    claim.current_closed_with(|_, _| panic!("nothing to wait for"));
    assert_eq!(bus.owner("Audio1"), None);
    let mut path = crate::audio::OutputPath {
        host: "ALSA".into(),
        exclusive_fallback: None,
        ..Default::default()
    };
    claim.finish(&mut path, &mut held);
    assert!(held.is_none());
    assert_eq!(path.host, "ALSA");
}

#[test]
fn without_a_session_bus_the_card_opens_directly_and_says_why() {
    let bus = FakeBus::new().without_bus();
    let mut held = None;
    let claim = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus)).unwrap();
    assert!(claim.closes_current());
    let mut path = crate::audio::OutputPath {
        host: "ALSA".into(),
        exclusive_fallback: None,
        ..Default::default()
    };
    claim.finish(&mut path, &mut held);
    assert_eq!(path.host, "ALSA");
    let reason = path.exclusive_fallback.expect("the reason is shown");
    assert!(
        reason.starts_with("The card opened without a reservation"),
        "{reason}"
    );
    assert!(matches!(held, Some(Hold::Direct { .. })));
}

#[test]
fn an_unknown_card_id_opens_directly() {
    let mut held = None;
    let claim = Claim::prepare(Some("hw:CARD=Gone,DEV=0"), true, &mut held, lookup, never).unwrap();
    let mut path = crate::audio::OutputPath::default();
    claim.finish(&mut path, &mut held);
    assert!(path
        .exclusive_fallback
        .unwrap()
        .contains("ALSA does not know the card of hw:CARD=Gone,DEV=0"));
}

#[test]
fn a_card_still_busy_after_the_reservation_names_the_process_and_gives_it_back() {
    let bus = FakeBus::new().held_by("Audio1", "WirePlumber", Answer::Release);
    let mut held = None;
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus)).unwrap();
    claim.current_closed_with(|_, _| {});
    let error = claim.failed_with(
        anyhow!("The output is in use by another application."),
        &mut held,
        |card, device| {
            assert_eq!((card, device), (1, 0));
            Some("aplay (process 4242)".to_owned())
        },
    );
    let message = error.to_string();
    assert!(
        message
            .starts_with("Exclusive mode: sound card 1 is still in use by aplay (process 4242)."),
        "{message}"
    );
    assert!(
        message.ends_with("(The output is in use by another application.)"),
        "{message}"
    );
    drop(claim);
    assert!(
        matches!(
            &held,
            Some(Hold::Direct {
                backoff: Some(1),
                ..
            })
        ),
        "not taken over again at the next retry"
    );
    assert_eq!(
        bus.owner("Audio1"),
        None,
        "the new reservation is given back, so the sound server can take the card again"
    );
}

#[test]
fn a_reused_reservation_survives_a_refused_setting() {
    let bus = FakeBus::new();
    let mut held = Some(Hold::Reserved(acquire(bus.dyn_bus(), 1, PCM).unwrap()));
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, never).unwrap();
    claim.current_closed_with(|_, _| {});
    let error = claim.failed_with(anyhow!("unsupported buffer size"), &mut held, |_, _| None);
    assert_eq!(
        error.to_string(),
        "unsupported buffer size",
        "a free card adds nothing to the message"
    );
    drop(claim);
    assert!(
        matches!(&held, Some(Hold::Reserved(r)) if r.card() == 1),
        "kept for the settings that come back"
    );
    assert_eq!(bus.owner("Audio1"), Some(Owner::Us));
    assert_eq!(
        bus.ask("Audio1", PRIORITY + 1),
        Some(true),
        "paused while no output is open"
    );
}

// ------------------------------------------------------------------ no repeated freezes

fn release_requests(bus: &FakeBus) -> usize {
    bus.log()
        .iter()
        .filter(|line| line.starts_with("request_release"))
        .count()
}

#[test]
fn an_owner_that_does_not_answer_is_not_asked_again_until_the_choice_changes() {
    // Waiting for its answer blocks the window; recovery retries every 2 s.
    let bus = FakeBus::new().held_by("Audio1", "Stuck app", Answer::Silent);
    let mut held = None;
    let claim = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus))
        .expect("the card opens without a reservation instead");
    let mut path = crate::audio::OutputPath::default();
    claim.finish(&mut path, &mut held);
    let reason = path.exclusive_fallback.expect("the reason is shown");
    assert!(reason.contains("Stuck app did not answer"), "{reason}");
    assert!(matches!(
        &held,
        Some(Hold::Direct {
            backoff: Some(1),
            ..
        })
    ));
    // A reopen (recovery, a new buffer size) does not ask again, even after a failed open.
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, never).unwrap();
    assert!(claim.closes_current());
    claim.current_closed_with(|_, _| panic!("nothing was taken over"));
    let _ = claim.failed_with(anyhow!("busy"), &mut held, |_, _| None);
    assert!(matches!(
        &held,
        Some(Hold::Direct {
            backoff: Some(1),
            ..
        })
    ));
    let claim = Claim::prepare(Some(PCM), true, &mut held, lookup, never).unwrap();
    claim.finish(&mut crate::audio::OutputPath::default(), &mut held);
    assert_eq!(release_requests(&bus), 1);
    // Turning exclusive mode off and on (or another output) asks again.
    let claim = Claim::prepare(Some(PCM), false, &mut held, lookup, never).unwrap();
    let mut claim = claim;
    claim.current_closed_with(|_, _| {});
    claim.finish(&mut crate::audio::OutputPath::default(), &mut held);
    assert!(held.is_none());
    let _ = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus)).unwrap();
    assert_eq!(release_requests(&bus), 2);
}

#[test]
fn a_card_still_busy_after_a_takeover_is_not_taken_over_again() {
    // Each takeover waits up to 750 ms for the card; a process holding it without a
    // reservation would make every retry wait again.
    let bus = FakeBus::new().held_by("Audio1", "WirePlumber", Answer::Release);
    let mut held = None;
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, reserve_on(&bus)).unwrap();
    claim.current_closed_with(|_, _| {});
    let error = claim.failed_with(anyhow!("busy"), &mut held, |_, _| {
        Some("aplay (process 4242)".to_owned())
    });
    assert!(error.to_string().contains("aplay (process 4242)"));
    drop(claim);
    assert_eq!(bus.owner("Audio1"), None, "the reservation went back");
    let Some(Hold::Direct { reason, backoff }) = &held else {
        panic!("the card is not reserved again")
    };
    assert_eq!(*backoff, Some(1));
    assert!(reason.contains("aplay (process 4242)"), "{reason}");
    let mut claim = Claim::prepare(Some(PCM), true, &mut held, lookup, never).unwrap();
    claim.current_closed_with(|_, _| panic!("no takeover to wait for"));
    assert_eq!(release_requests(&bus), 1);
    // Another card is asked for normally.
    let mut held = Some(Hold::Direct {
        reason: "busy".into(),
        backoff: Some(1),
    });
    let bus = FakeBus::new();
    let claim = Claim::prepare(
        Some("hw:CARD=2,DEV=0"),
        true,
        &mut held,
        lookup,
        reserve_on(&bus),
    )
    .unwrap();
    assert!(claim.closes_current());
    assert_eq!(bus.owner("Audio2"), Some(Owner::Us));
}

#[test]
fn a_slow_connection_does_not_hold_up_the_next_reservation() {
    use std::time::Duration;
    let slot = Arc::new(Mutex::new(None::<u32>));
    let (started_tx, started_rx) = crossbeam_channel::bounded::<()>(1);
    let (release_tx, release_rx) = crossbeam_channel::bounded::<()>(0);
    let stuck = {
        let slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            cached(&slot, || {
                let _ = started_tx.send(());
                let _ = release_rx.recv();
                Ok(1)
            })
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the first connection started");
    let (done_tx, done_rx) = crossbeam_channel::bounded(1);
    let next = {
        let slot = Arc::clone(&slot);
        std::thread::spawn(move || {
            let _ = done_tx.send(cached(&slot, || Ok(2)));
        })
    };
    let answer = done_rx.recv_timeout(Duration::from_millis(500));
    let _ = release_tx.send(());
    let stuck = stuck.join().unwrap();
    next.join().unwrap();
    assert_eq!(
        answer,
        Ok(Ok(2)),
        "the next reservation connects instead of waiting"
    );
    assert_eq!(stuck, Ok(2), "the first connection made is the one shared");
    assert_eq!(*slot.lock(), Some(2));
}
