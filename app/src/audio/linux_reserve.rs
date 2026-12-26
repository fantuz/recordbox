//! Linux exclusive mode (#296): reserve the sound card on the session D-Bus, then open it
//! directly.
//!
//! With **Preferences → Audio → Exclusive mode (direct to the sound card)** and a direct card
//! output (`hw:` or `plughw:`), Recordbox owns `org.freedesktop.ReserveDevice1.Audio<N>` for
//! card N while its output uses the card. WirePlumber (PipeWire) and PulseAudio own that name
//! for every card they manage and hand it over when asked, so the card is free when Recordbox
//! opens it; they take it back when Recordbox gives the name up. JACK keeps its cards.
//!
//! The protocol is the Device Reservation Spec 1.0 (`reserve.txt`, Lennart Poettering, 2009),
//! as `reserve.c` in JACK2 and PulseAudio and WirePlumber's `module-reserve-device` implement it:
//!
//! 1. `RequestName(DO_NOT_QUEUE | ALLOW_REPLACEMENT)`. `PRIMARY_OWNER` or `ALREADY_OWNER`: the
//!    card is ours.
//! 2. `EXISTS`: call `RequestRelease(priority) -> b` on the owner's object
//!    `/org/freedesktop/ReserveDevice1/Audio<N>`, interface `org.freedesktop.ReserveDevice1`.
//!    `false`, an error, no reply or a timeout are a refusal (reserve.c waits 5 s).
//! 3. `true`: `RequestName` again with `REPLACE_EXISTING` added. Anything but `PRIMARY_OWNER`
//!    means another contender got there first.
//!
//! While it owns the name, Recordbox exports that object with `RequestRelease` and the read-only
//! `Priority` (i), `ApplicationName` (s) and `ApplicationDeviceName` (s) properties. It refuses
//! every release request while its output is open or opening; with the output closed (Export
//! mode parks an idle output) it grants a strictly higher priority, as reserve.c does, and the
//! next open asks for the card again.
//!
//! [`PRIORITY`] is 10: PulseAudio owns its cards at priority 0 and releases only to a higher one
//! (reserve.c: `priority > d->priority`); WirePlumber owns them at -20 (`monitors/alsa.lua`:
//! `api.dbus.ReserveDevice1.Priority`) and refuses only a lower one (`reserve-device.c`:
//! `priority < self->priority`); JACK2 owns them at `INT32_MAX` without a release callback
//! (`dbus/audio_reserve.c`), so it never releases and Recordbox reports it as the holder.
//!
//! Only [`ZbusBus`] talks to D-Bus, behind [`ReserveBus`]; the protocol, the decisions about the
//! player's output and the messages are tested with a scripted bus on every platform. D-Bus work
//! runs on a short-lived worker the player waits for with a deadline, and on the connection's
//! own executor thread, never on the audio callback.

// Windows and macOS compile this module only for its tests.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::time::Duration;

use anyhow::anyhow;

/// Recordbox's reservation priority (see the module notes).
pub(crate) const PRIORITY: i32 = 10;
/// `ApplicationName` of Recordbox's reservations.
pub(crate) const APPLICATION_NAME: &str = "Recordbox";
pub(crate) const SERVICE_PREFIX: &str = "org.freedesktop.ReserveDevice1.";
pub(crate) const PATH_PREFIX: &str = "/org/freedesktop/ReserveDevice1/";
pub(crate) const INTERFACE: &str = "org.freedesktop.ReserveDevice1";
/// How the Audio page and the log name an output opened under a reservation.
pub(crate) const EXCLUSIVE_HOST: &str = "ALSA exclusive";

// ------------------------------------------------------------------ card names

/// The card part of an ALSA PCM name: an index (`CARD=1`, `hw:1`) or an id (`CARD=PCH`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CardRef {
    Index(u32),
    Id(String),
}

/// A direct card output: its card and PCM device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectPcm {
    pub(crate) card: CardRef,
    pub(crate) device: u32,
}

/// The card and PCM device of a direct card output: `hw:` or `plughw:` with `CARD=…,DEV=…`, as
/// CPAL lists them (`hw:CARD=PCH,DEV=0`, `hw:CARD=0,DEV=0`), or positional (`hw:0`, `hw:PCH,1`).
/// Everything else (`default`, `pipewire`, `pulse`, `dmix:…`, `front:…`) goes through a plugin
/// or a sound server and is not a direct card output.
pub(crate) fn direct_pcm(pcm: &str) -> Option<DirectPcm> {
    let (prefix, args) = pcm.trim().split_once(':')?;
    if prefix != "hw" && prefix != "plughw" {
        return None;
    }
    let mut card = None;
    let mut device = 0;
    for (position, arg) in args.split(',').enumerate() {
        let arg = arg.trim();
        let (key, value) = match arg.split_once('=') {
            Some((key, value)) => (key.trim().to_ascii_uppercase(), value.trim()),
            None => (
                ["CARD", "DEV", "SUBDEV"]
                    .get(position)
                    .copied()
                    .unwrap_or("")
                    .to_owned(),
                arg,
            ),
        };
        let value = value.trim_matches(|c| c == '"' || c == '\'');
        match key.as_str() {
            "CARD" if !value.is_empty() => {
                card = Some(
                    value
                        .parse()
                        .map_or_else(|_| CardRef::Id(value.to_owned()), CardRef::Index),
                );
            }
            "DEV" => device = value.parse().ok()?,
            _ => {}
        }
    }
    Some(DirectPcm {
        card: card?,
        device,
    })
}

/// The card's index: given, or looked up from its id (`snd_card_get_index`, as PulseAudio
/// derives its reservation names).
pub(crate) fn card_index(card: &CardRef, lookup: impl FnOnce(&str) -> Option<u32>) -> Option<u32> {
    match card {
        CardRef::Index(index) => Some(*index),
        CardRef::Id(id) => lookup(id),
    }
}

/// The reservation device name of card `index`: `Audio<N>`, as WirePlumber, PulseAudio and
/// JACK name it.
pub(crate) fn reservation_device(index: u32) -> String {
    format!("Audio{index}")
}

/// One playback substream in `/proc/asound/card<N>/pcm<D>p/sub<S>/status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Substream {
    Closed,
    Open { pid: Option<u32> },
}

pub(crate) fn parse_substream(status: &str) -> Substream {
    if status.trim() == "closed" {
        return Substream::Closed;
    }
    let pid = status.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "owner_pid")
            .then(|| value.trim().parse().ok())
            .flatten()
    });
    Substream::Open { pid }
}

/// The process holding a PCM device open, when every substream is taken: None when one is free
/// or ALSA does not say.
pub(crate) fn busy_owner(substreams: &[Substream]) -> Option<Option<u32>> {
    if substreams.is_empty() || substreams.contains(&Substream::Closed) {
        return None;
    }
    Some(substreams.iter().find_map(|sub| match sub {
        Substream::Open { pid } => *pid,
        Substream::Closed => None,
    }))
}

// ------------------------------------------------------------------ the bus

/// RequestName's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameReply {
    PrimaryOwner,
    AlreadyOwner,
    Exists,
    InQueue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BusError {
    /// No session bus, or one Recordbox may not use: the card opens without a reservation.
    Unavailable(String),
    /// The owner answered RequestRelease with an error, or not in time: a refusal.
    NoAnswer(String),
}

/// What the reservation needs from the session bus. [`ZbusBus`] on Linux; scripted in tests.
pub(crate) trait ReserveBus: Send + Sync {
    /// Serve `holder` at `/org/freedesktop/ReserveDevice1/<device>`.
    fn export(&self, holder: Arc<Holder>) -> Result<(), BusError>;
    fn unexport(&self, device: &str);
    /// RequestName with DO_NOT_QUEUE and ALLOW_REPLACEMENT, plus REPLACE_EXISTING if `replace`.
    fn request_name(&self, device: &str, replace: bool) -> Result<NameReply, BusError>;
    fn release_name(&self, device: &str);
    /// Whether this connection owns the name now.
    fn owns(&self, device: &str) -> bool;
    /// RequestRelease(priority) on the name's owner.
    fn request_release(&self, device: &str, priority: i32) -> Result<bool, BusError>;
    /// Who owns the name, for messages: its ApplicationName, or its process.
    fn holder_name(&self, device: &str) -> Option<String>;
}

const IDLE: u8 = 0;
const IN_USE: u8 = 1;
const RELEASED: u8 = 2;

/// Recordbox's side of one reservation, shared with the exported object.
pub(crate) struct Holder {
    /// `Audio<N>`.
    pub(crate) device: String,
    /// `ApplicationDeviceName`: the PCM Recordbox opens.
    pub(crate) application_device_name: String,
    state: AtomicU8,
}

impl Holder {
    fn new(device: String, application_device_name: String) -> Holder {
        Holder {
            device,
            application_device_name,
            state: AtomicU8::new(IN_USE),
        }
    }

    /// Another application's RequestRelease. Refused while Recordbox's output is open or
    /// opening; otherwise granted to a strictly higher priority, as reserve.c does. A grant
    /// marks the reservation given up, so the output cannot reopen on it.
    pub(crate) fn request_release(&self, priority: i32) -> bool {
        priority > PRIORITY
            && self
                .state
                .compare_exchange(IDLE, RELEASED, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }

    fn in_use(&self) -> bool {
        match self
            .state
            .compare_exchange(IDLE, IN_USE, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(state) => state == IN_USE,
        }
    }

    fn idle(&self) {
        let _ = self
            .state
            .compare_exchange(IN_USE, IDLE, Ordering::AcqRel, Ordering::Acquire);
    }
}

/// A card reservation, kept with the output that uses the card. Dropping it gives the name up,
/// and the sound server that held the card takes it back.
pub(crate) struct Reservation {
    bus: Arc<dyn ReserveBus>,
    holder: Arc<Holder>,
    card: u32,
    /// The application that released the card to Recordbox, if one did.
    taken_from: Option<String>,
}

impl Reservation {
    pub(crate) fn card(&self) -> u32 {
        self.card
    }

    /// Whether the card was taken over from another application (which may still be closing it).
    pub(crate) fn taken_over(&self) -> bool {
        self.taken_from.is_some()
    }

    /// Use the reservation again for an output that reopens on the card. False when it was
    /// given up while the output was closed, or lost: it must be acquired again.
    pub(crate) fn resume(&self) -> bool {
        self.holder.in_use() && self.bus.owns(&self.holder.device)
    }

    /// The output closed (parked, lost or retired): release requests from a higher priority are
    /// granted until it reopens.
    pub(crate) fn pause(&self) {
        self.holder.idle();
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        // No grant can follow: the state stays out of IDLE until the object is gone.
        let given_up = self.holder.state.swap(RELEASED, Ordering::AcqRel) == RELEASED;
        if !given_up {
            self.bus.release_name(&self.holder.device);
        }
        self.bus.unexport(&self.holder.device);
    }
}

/// Why the card could not be reserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No usable session bus: the card opens without a reservation.
    Unavailable(String),
    /// The application holding the card would not release it.
    Refused { card: u32, holder: Option<String> },
    /// It did not answer the release request in time.
    NoAnswer { card: u32, holder: Option<String> },
    /// Another application took the card between its release and Recordbox's request.
    Lost { card: u32 },
}

impl Refusal {
    pub(crate) fn message(&self) -> String {
        let who = |holder: &Option<String>| {
            holder
                .clone()
                .unwrap_or_else(|| "Another application".to_owned())
        };
        match self {
            Refusal::Unavailable(reason) => format!("Exclusive mode could not reserve the sound card: {reason}"),
            Refusal::Refused { card, holder } => format!(
                "Exclusive mode: {} is using sound card {card} and would not release it. Close it or stop its use of the card, then try again.",
                who(holder),
            ),
            Refusal::NoAnswer { card, holder } => format!(
                "Exclusive mode: {} did not answer the request to release sound card {card}. Close it, then try again.",
                who(holder),
            ),
            Refusal::Lost { card } => format!("Exclusive mode: another application took sound card {card} first. Try again."),
        }
    }
}

/// Reserve card `card` for the direct output `pcm` (steps 1–3 in the module notes).
pub(crate) fn acquire(
    bus: Arc<dyn ReserveBus>,
    card: u32,
    pcm: &str,
) -> Result<Reservation, Refusal> {
    let device = reservation_device(card);
    let holder = Arc::new(Holder::new(device.clone(), pcm.to_owned()));
    // The object is served before the name is taken, so a release request that follows the
    // name always finds it (WirePlumber exports first too).
    bus.export(Arc::clone(&holder))
        .map_err(|error| Refusal::Unavailable(error.reason()))?;
    let fail = |refusal: Refusal| {
        bus.unexport(&device);
        Err(refusal)
    };
    match bus.request_name(&device, false) {
        Ok(NameReply::PrimaryOwner | NameReply::AlreadyOwner) => {
            return Ok(Reservation {
                bus,
                holder,
                card,
                taken_from: None,
            });
        }
        Ok(NameReply::Exists) => {}
        Ok(NameReply::InQueue) => {
            // DO_NOT_QUEUE was asked for; leave the queue rather than own the card later.
            bus.release_name(&device);
            return fail(Refusal::Lost { card });
        }
        Err(error) => return fail(Refusal::Unavailable(error.reason())),
    }
    let holder_name = bus.holder_name(&device);
    match bus.request_release(&device, PRIORITY) {
        Ok(true) => {}
        Ok(false) => {
            return fail(Refusal::Refused {
                card,
                holder: holder_name,
            })
        }
        Err(BusError::NoAnswer(_)) => {
            return fail(Refusal::NoAnswer {
                card,
                holder: holder_name,
            })
        }
        Err(BusError::Unavailable(reason)) => return fail(Refusal::Unavailable(reason)),
    }
    match bus.request_name(&device, true) {
        Ok(NameReply::PrimaryOwner | NameReply::AlreadyOwner) => Ok(Reservation {
            bus,
            holder,
            card,
            taken_from: Some(holder_name.unwrap_or_else(|| "another application".to_owned())),
        }),
        Ok(NameReply::InQueue) => {
            bus.release_name(&device);
            fail(Refusal::Lost { card })
        }
        Ok(NameReply::Exists) => fail(Refusal::Lost { card }),
        Err(error) => fail(Refusal::Unavailable(error.reason())),
    }
}

impl BusError {
    fn reason(self) -> String {
        match self {
            BusError::Unavailable(reason) | BusError::NoAnswer(reason) => reason,
        }
    }
}

// ------------------------------------------------------------------ the player's output

/// What exclusive mode holds for the open output, kept next to its stream.
pub(crate) enum Hold {
    /// The card is reserved on the session bus.
    Reserved(Reservation),
    /// Exclusive mode opened the card without a reservation; why. `backoff`: the card whose
    /// reservation is not asked for again (its holder did not answer, or it stayed busy after
    /// a takeover) until the output changes or exclusive mode is turned off and on.
    Direct {
        reason: String,
        backoff: Option<u32>,
    },
}

/// Pause the open output's reservation when its stream closes (see [`Reservation::pause`]).
pub(crate) fn pause(hold: &Option<Hold>) {
    if let Some(Hold::Reserved(reservation)) = hold {
        reservation.pause();
    }
}

/// Exclusive mode's part in opening one output: prepared before the current output closes, so a
/// refusal keeps that output playing.
pub(crate) struct Claim {
    /// What the new output keeps.
    next: Option<Hold>,
    /// The current output's hold, given up once that output has closed.
    previous: Option<Hold>,
    /// `next` is the current output's own reservation, reused.
    reused: bool,
    /// The card index and PCM device exclusive mode applies to.
    target: Option<(u32, u32)>,
}

impl Claim {
    /// Decide for an output named `label`. `held` is the current output's hold: it stays in
    /// place when the card is refused (the error is the message for the user), and otherwise
    /// moves into the claim.
    pub(crate) fn prepare(
        label: Option<&str>,
        requested: bool,
        held: &mut Option<Hold>,
        lookup: impl FnOnce(&str) -> Option<u32>,
        acquire: impl FnOnce(u32, &str) -> Result<Reservation, Refusal>,
    ) -> anyhow::Result<Claim> {
        let pcm = label
            .filter(|_| requested)
            .and_then(|label| Some((label, direct_pcm(label)?)));
        let Some((label, pcm)) = pcm else {
            // Exclusive mode is off or does not apply: the current hold goes with its output.
            return Ok(Claim {
                next: None,
                previous: held.take(),
                reused: false,
                target: None,
            });
        };
        let Some(card) = card_index(&pcm.card, lookup) else {
            let reason = format!(
                "ALSA does not know the card of {label}, so it opens without a reservation."
            );
            return Ok(Claim {
                next: Some(Hold::Direct {
                    reason,
                    backoff: None,
                }),
                previous: held.take(),
                reused: false,
                target: None,
            });
        };
        let target = Some((card, pcm.device));
        // A holder that did not answer, or a card that stayed busy after a takeover: asking
        // again would block the window at every reopen and recovery retry.
        if let Some(Hold::Direct {
            backoff: Some(backoff),
            ..
        }) = held.as_ref()
        {
            if *backoff == card {
                return Ok(Claim {
                    next: held.take(),
                    previous: None,
                    reused: true,
                    target,
                });
            }
        }
        if let Some(Hold::Reserved(current)) = held.as_ref() {
            if current.card() == card {
                if current.resume() {
                    return Ok(Claim {
                        next: held.take(),
                        previous: None,
                        reused: true,
                        target,
                    });
                }
                // Given up or lost: drop it before the same object path is served again.
                *held = None;
            }
        }
        match acquire(card, label) {
            Ok(reservation) => Ok(Claim {
                next: Some(Hold::Reserved(reservation)),
                previous: held.take(),
                reused: false,
                target,
            }),
            Err(Refusal::Unavailable(reason)) => {
                let reason = format!("The card opened without a reservation, so sound servers were not asked to release it: {reason}");
                Ok(Claim {
                    next: Some(Hold::Direct {
                        reason,
                        backoff: None,
                    }),
                    previous: held.take(),
                    reused: false,
                    target,
                })
            }
            Err(Refusal::NoAnswer { card, holder }) => {
                let reason = format!(
                    "{} did not answer the request to release sound card {card}, so the card opened without a \
                     reservation. Recordbox asks again when you choose another output or turn exclusive mode off and on.",
                    holder.unwrap_or_else(|| "The application holding it".to_owned())
                );
                Ok(Claim {
                    next: Some(Hold::Direct {
                        reason,
                        backoff: Some(card),
                    }),
                    previous: held.take(),
                    reused: false,
                    target,
                })
            }
            Err(refusal) => Err(anyhow!(refusal.message())),
        }
    }

    /// Whether the current output must close before the new one opens: either is exclusive.
    pub(crate) fn closes_current(&self) -> bool {
        self.next.is_some() || self.previous.is_some()
    }

    /// The current output has closed, or there was none: give up what it held. When the card was
    /// just taken over, `wait` gets its index and PCM device to let the previous owner close it.
    pub(crate) fn current_closed_with(&mut self, wait: impl FnOnce(u32, u32)) {
        self.previous = None;
        let taken_over = matches!(&self.next, Some(Hold::Reserved(reservation)) if reservation.taken_over() && !self.reused);
        if let (true, Some((card, device))) = (taken_over, self.target) {
            wait(card, device);
        }
    }

    /// The new output did not open. A reused reservation stays with the player (paused) for the
    /// settings that come back or for recovery; a new one is given up. When `user` names a
    /// process still holding the card, the message says so.
    pub(crate) fn failed_with(
        &mut self,
        error: anyhow::Error,
        held: &mut Option<Hold>,
        user: impl FnOnce(u32, u32) -> Option<String>,
    ) -> anyhow::Error {
        let new_reservation = !self.reused && matches!(self.next, Some(Hold::Reserved(_)));
        let backoff = matches!(
            self.next,
            Some(Hold::Direct {
                backoff: Some(_),
                ..
            })
        );
        if self.reused || backoff {
            pause(&self.next);
            *held = self.next.take();
        }
        self.next = None;
        let Some((card, user)) = self
            .target
            .and_then(|(card, device)| Some((card, user(card, device)?)))
        else {
            return error;
        };
        if new_reservation {
            // Each takeover waits for the card; don't take it over again at every retry.
            *held = Some(Hold::Direct {
                reason: format!(
                    "Sound card {card} stayed in use by {user} after Recordbox reserved it, so it opens without a \
                     reservation until you choose another output or turn exclusive mode off and on."
                ),
                backoff: Some(card),
            });
        }
        anyhow!("Exclusive mode: sound card {card} is still in use by {user}. Close it, or turn exclusive mode off. ({error})")
    }

    /// The new output opened: name its path and keep its hold.
    pub(crate) fn finish(self, path: &mut super::OutputPath, held: &mut Option<Hold>) {
        match &self.next {
            Some(Hold::Reserved(_)) => {
                path.host = EXCLUSIVE_HOST.to_owned();
                path.exclusive_fallback = None;
            }
            Some(Hold::Direct { reason, .. }) => path.exclusive_fallback = Some(reason.clone()),
            None => {}
        }
        *held = self.next;
    }

    /// A line for the log about the reservation this claim made, if it made one.
    pub(crate) fn log_line(&self) -> Option<String> {
        match &self.next {
            Some(Hold::Reserved(reservation)) if !self.reused => {
                Some(match &reservation.taken_from {
                    Some(from) => format!(
                        "Exclusive mode: reserved sound card {} ({}) from {from}",
                        reservation.card, reservation.holder.device
                    ),
                    None => format!(
                        "Exclusive mode: reserved sound card {} ({})",
                        reservation.card, reservation.holder.device
                    ),
                })
            }
            Some(Hold::Direct { reason, .. }) => Some(format!("Exclusive mode: {reason}")),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ Linux

/// The owner gets this long to answer a call (reserve.c waits 5 s for RequestRelease).
#[cfg(target_os = "linux")]
const METHOD_TIMEOUT: Duration = Duration::from_secs(3);
/// The player waits this long for the whole reservation, connection included.
#[cfg(target_os = "linux")]
const ACQUIRE_TIMEOUT: Duration = Duration::from_millis(3_500);
/// After a takeover, how long the previous owner gets to close the card.
#[cfg(target_os = "linux")]
const CLOSE_WAIT: Duration = Duration::from_millis(750);

#[cfg(target_os = "linux")]
impl Claim {
    /// [`Claim::prepare`] for `device` with the Audio page's exclusive setting.
    pub(crate) fn for_output(
        device: &cpal::Device,
        held: &mut Option<Hold>,
    ) -> anyhow::Result<Claim> {
        let label = super::device_label(device);
        Claim::prepare(
            label.as_deref(),
            crate::prefs_ext::exclusive_requested(),
            held,
            alsa_card_index,
            |card, pcm| acquire_within(card, pcm, ACQUIRE_TIMEOUT),
        )
    }

    pub(crate) fn current_closed(&mut self) {
        self.current_closed_with(|card, device| wait_for_card(card, device, CLOSE_WAIT));
    }

    pub(crate) fn opened<T>(
        &mut self,
        result: anyhow::Result<T>,
        held: &mut Option<Hold>,
    ) -> anyhow::Result<T> {
        result.map_err(|error| self.failed_with(error, held, card_user))
    }
}

#[cfg(target_os = "linux")]
fn alsa_card_index(id: &str) -> Option<u32> {
    let id = std::ffi::CString::new(id).ok()?;
    alsa::card::Card::from_str(&id)
        .ok()
        .and_then(|card| u32::try_from(card.get_index()).ok())
}

#[cfg(target_os = "linux")]
fn substreams(card: u32, device: u32) -> Vec<Substream> {
    let Ok(entries) = std::fs::read_dir(format!("/proc/asound/card{card}/pcm{device}p")) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("sub"))
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("status")).ok())
        .map(|status| parse_substream(&status))
        .collect()
}

#[cfg(target_os = "linux")]
fn process_name(pid: u32) -> String {
    match std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        Ok(name) if !name.trim().is_empty() => format!("{} (process {pid})", name.trim()),
        _ => format!("process {pid}"),
    }
}

/// Who holds the card's PCM device open, when it is taken.
#[cfg(target_os = "linux")]
fn card_user(card: u32, device: u32) -> Option<String> {
    Some(
        busy_owner(&substreams(card, device))?
            .map_or_else(|| "another application".to_owned(), process_name),
    )
}

#[cfg(target_os = "linux")]
fn wait_for_card(card: u32, device: u32, limit: Duration) {
    let start = std::time::Instant::now();
    while busy_owner(&substreams(card, device)).is_some() && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// [`acquire`] on the session bus, on a worker the caller waits for at most `limit`. A
/// reservation that arrives after the caller stopped waiting is dropped, which releases it.
#[cfg(target_os = "linux")]
fn acquire_within(card: u32, pcm: &str, limit: Duration) -> Result<Reservation, Refusal> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let pcm = pcm.to_owned();
    let worker = std::thread::Builder::new()
        .name("card-reserve".into())
        .spawn(move || {
            let result = session_bus()
                .map_err(Refusal::Unavailable)
                .and_then(|bus| acquire(bus, card, &pcm));
            let _ = tx.send(result);
        });
    if let Err(error) = worker {
        return Err(Refusal::Unavailable(format!(
            "no reservation worker: {error}"
        )));
    }
    rx.recv_timeout(limit)
        .unwrap_or(Err(Refusal::NoAnswer { card, holder: None }))
}

/// The value in `slot`, made by `connect` when there is none yet.
pub(crate) fn cached<T: Clone>(
    slot: &parking_lot::Mutex<Option<T>>,
    connect: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if let Some(value) = slot.lock().clone() {
        return Ok(value);
    }
    // Connecting can hang on a bus that does not answer: no lock is held meanwhile, so the
    // next reservation does not queue behind it. The first connection made is the one kept.
    let value = connect()?;
    Ok(slot.lock().get_or_insert(value).clone())
}

/// One session-bus connection for every reservation, so its owned names stay consistent.
#[cfg(target_os = "linux")]
fn session_bus() -> Result<Arc<dyn ReserveBus>, String> {
    static SESSION: parking_lot::Mutex<Option<Arc<ZbusBus>>> = parking_lot::Mutex::new(None);
    cached(&SESSION, || ZbusBus::session().map(Arc::new)).map(|bus| bus as Arc<dyn ReserveBus>)
}

/// The reservation protocol over a zbus connection.
#[cfg(target_os = "linux")]
pub(crate) struct ZbusBus {
    connection: zbus::blocking::Connection,
}

#[cfg(target_os = "linux")]
impl ZbusBus {
    pub(crate) fn session() -> Result<ZbusBus, String> {
        let builder = zbus::blocking::connection::Builder::session()
            .map_err(|error| format!("no session D-Bus ({error})"))?;
        Self::build(builder)
    }

    /// A connection to the bus at `address` (tests use a private bus).
    #[cfg(test)]
    pub(crate) fn at(address: &str) -> Result<ZbusBus, String> {
        let builder = zbus::blocking::connection::Builder::address(address)
            .map_err(|error| error.to_string())?;
        Self::build(builder)
    }

    fn build(builder: zbus::blocking::connection::Builder<'_>) -> Result<ZbusBus, String> {
        builder
            .method_timeout(METHOD_TIMEOUT)
            .build()
            .map(|connection| ZbusBus { connection })
            .map_err(|error| format!("no session D-Bus ({error})"))
    }

    /// A call to the bus itself, without a proxy's property cache and signal matches.
    fn ask_bus<R: serde::de::DeserializeOwned + zbus::zvariant::Type>(
        &self,
        method: &str,
        name: &str,
    ) -> Option<R> {
        self.connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                method,
                &(name,),
            )
            .ok()?
            .body()
            .deserialize::<R>()
            .ok()
    }
}

#[cfg(target_os = "linux")]
fn service(device: &str) -> String {
    format!("{SERVICE_PREFIX}{device}")
}

#[cfg(target_os = "linux")]
fn object_path(device: &str) -> String {
    format!("{PATH_PREFIX}{device}")
}

#[cfg(target_os = "linux")]
impl ReserveBus for ZbusBus {
    fn export(&self, holder: Arc<Holder>) -> Result<(), BusError> {
        let path = object_path(&holder.device);
        let object = ReserveObject {
            service: service(&holder.device),
            holder,
        };
        let server = self.connection.object_server();
        // An object left at the path would answer for a reservation that is gone.
        let _ = server.remove::<ReserveObject, _>(path.as_str());
        server
            .at(path.as_str(), object)
            .map(drop)
            .map_err(|error| BusError::Unavailable(error.to_string()))
    }

    fn unexport(&self, device: &str) {
        let _ = self
            .connection
            .object_server()
            .remove::<ReserveObject, _>(object_path(device).as_str());
    }

    fn request_name(&self, device: &str, replace: bool) -> Result<NameReply, BusError> {
        use zbus::fdo::{RequestNameFlags, RequestNameReply};
        let mut flags = RequestNameFlags::DoNotQueue | RequestNameFlags::AllowReplacement;
        if replace {
            flags |= RequestNameFlags::ReplaceExisting;
        }
        match self
            .connection
            .request_name_with_flags(service(device).as_str(), flags)
        {
            Ok(RequestNameReply::PrimaryOwner) => Ok(NameReply::PrimaryOwner),
            Ok(RequestNameReply::AlreadyOwner) => Ok(NameReply::AlreadyOwner),
            Ok(RequestNameReply::InQueue) => Ok(NameReply::InQueue),
            Ok(RequestNameReply::Exists) | Err(zbus::Error::NameTaken) => Ok(NameReply::Exists),
            Err(error) => Err(BusError::Unavailable(error.to_string())),
        }
    }

    fn release_name(&self, device: &str) {
        let _ = self.connection.release_name(service(device).as_str());
    }

    fn owns(&self, device: &str) -> bool {
        let Some(unique) = self.connection.unique_name() else {
            return false;
        };
        self.ask_bus::<String>("GetNameOwner", &service(device))
            .is_some_and(|owner| owner == unique.as_str())
    }

    fn request_release(&self, device: &str, priority: i32) -> Result<bool, BusError> {
        let service = service(device);
        let reply = self
            .connection
            .call_method(
                Some(service.as_str()),
                object_path(device).as_str(),
                Some(INTERFACE),
                "RequestRelease",
                &(priority,),
            )
            .map_err(|error| BusError::NoAnswer(error.to_string()))?;
        reply
            .body()
            .deserialize::<bool>()
            .map_err(|error| BusError::NoAnswer(error.to_string()))
    }

    fn holder_name(&self, device: &str) -> Option<String> {
        let service = service(device);
        let named = self
            .connection
            .call_method(
                Some(service.as_str()),
                object_path(device).as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(INTERFACE, "ApplicationName"),
            )
            .ok()
            .and_then(|reply| {
                reply
                    .body()
                    .deserialize::<zbus::zvariant::OwnedValue>()
                    .ok()
            })
            .and_then(|value| String::try_from(value).ok())
            .filter(|name| !name.trim().is_empty());
        named.or_else(|| {
            Some(process_name(
                self.ask_bus::<u32>("GetConnectionUnixProcessID", &service)?,
            ))
        })
    }
}

/// The object Recordbox serves while it owns a card's name.
#[cfg(target_os = "linux")]
struct ReserveObject {
    holder: Arc<Holder>,
    service: String,
}

#[cfg(target_os = "linux")]
#[zbus::interface(name = "org.freedesktop.ReserveDevice1")]
impl ReserveObject {
    async fn request_release(
        &self,
        priority: i32,
        #[zbus(connection)] connection: &zbus::Connection,
    ) -> bool {
        if !self.holder.request_release(priority) {
            return false;
        }
        // A reserve.c requester takes the name with REPLACE_EXISTING after `true`; giving it up
        // first, as WirePlumber does, also serves one that waits for the name to vanish.
        let _ = connection.release_name(self.service.as_str()).await;
        true
    }

    #[zbus(property)]
    fn priority(&self) -> i32 {
        PRIORITY
    }

    #[zbus(property)]
    fn application_name(&self) -> String {
        APPLICATION_NAME.to_owned()
    }

    #[zbus(property)]
    fn application_device_name(&self) -> String {
        self.holder.application_device_name.clone()
    }
}

#[cfg(test)]
#[path = "linux_reserve_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "linux_reserve_bus_tests.rs"]
mod bus_tests;
