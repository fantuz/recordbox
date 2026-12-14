//! Opt-in PRO DJ LINK tempo input. Only accepts beat observations and never sends.
use crate::pro_link_packet::{decode, Event};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const BEAT_PORT: u16 = 50001;
const FRESH: Duration = Duration::from_secs(2);
const MIN_INTERVAL: Duration = Duration::from_millis(120);
const MAX_TEMPO_STEP: f64 = 0.01;
const MAX_TEMPO_RANGE: f64 = 0.10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    peer: Ipv4Addr,
    player: u8,
    deck: u8,
}

impl Config {
    pub(crate) fn from_args(args: &[String]) -> Result<Option<Self>, &'static str> {
        let mut options = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "--link-follow");
        let Some((index, _)) = options.next() else {
            return Ok(None);
        };
        if options.next().is_some() {
            return Err("--link-follow must be specified once");
        }
        let value = args
            .get(index + 1)
            .ok_or("expected IPv4:PLAYER:DECK after --link-follow")?;
        let mut parts = value.split(':');
        let peer: Ipv4Addr = parts
            .next()
            .and_then(|p| p.parse().ok())
            .ok_or("expected a player IPv4 address")?;
        let player = parts
            .next()
            .and_then(|p| p.parse().ok())
            .filter(|p| (1..=6).contains(p))
            .ok_or("player number must be 1–6")?;
        let deck: u8 = parts
            .next()
            .and_then(|p| p.parse().ok())
            .filter(|p| (1..=4).contains(p))
            .ok_or("deck number must be 1–4")?;
        if parts.next().is_some()
            || peer.is_unspecified()
            || peer.is_broadcast()
            || peer.is_multicast()
        {
            return Err("expected an individual player IPv4 address followed by :PLAYER:DECK");
        }
        Ok(Some(Self {
            peer,
            player,
            deck: deck - 1,
        }))
    }

    fn observed_tempo(self, source: SocketAddr, bytes: &[u8]) -> Option<f64> {
        if source.ip() != std::net::IpAddr::V4(self.peer) {
            return None;
        }
        let Event::Beat {
            name,
            number,
            effective_bpm,
            ..
        } = decode(BEAT_PORT, bytes)?
        else {
            return None;
        };
        // Beat Link's DeviceUpdate and Util.translateOpusPlayerNumbers document
        // 9..12 for OPUS-QUAD decks. Keep wire identity in the decoder and
        // never mask other devices (e.g. mixer 33 or software player 17).
        let deck_number = match (name, number) {
            ("OPUS-QUAD", 9..=12) => number - 8,
            _ => number,
        };
        (deck_number == self.player && valid_bpm(effective_bpm)).then_some(effective_bpm)
    }
}

pub(crate) fn may_drive(
    playing: bool,
    track_loaded: bool,
    local_sync: bool,
    transition_active: bool,
) -> bool {
    playing && track_loaded && !local_sync && !transition_active
}

fn valid_bpm(bpm: f64) -> bool {
    (40.0..=300.0).contains(&bpm)
}

/// Track and source rate must be plausible and within the chosen range.
/// The prototype is additionally capped to ±10%, and changes by at most 1% per observation.
pub(crate) fn adjustment(own: f64, source: f64, range: f64, current: f64) -> Option<f64> {
    if !valid_bpm(own)
        || !valid_bpm(source)
        || !range.is_finite()
        || range <= 0.0
        || !current.is_finite()
    {
        return None;
    }
    let range = range.min(MAX_TEMPO_RANGE);
    let goal = source / own - 1.0;
    if goal.abs() > range + f64::EPSILON || current.abs() > range + f64::EPSILON {
        return None;
    }
    Some((current + (goal - current).clamp(-MAX_TEMPO_STEP, MAX_TEMPO_STEP)).clamp(-range, range))
}

#[derive(Clone, Copy)]
struct Beat {
    at: Instant,
    bpm: f64,
}

/// Two spaced observations are required before publishing a tempo. No identity
/// claim or clock-master arbitration is inferred from the datagram.
fn stable(previous: Option<Instant>, current: Instant) -> bool {
    previous
        .and_then(|old| current.checked_duration_since(old))
        .is_some_and(|elapsed| (MIN_INTERVAL..=FRESH).contains(&elapsed))
}

type Signal = Arc<Mutex<Option<Beat>>>;

pub(crate) struct Follower {
    config: Config,
    signal: Signal,
    stop: Arc<AtomicBool>,
    armed_at: Option<Instant>,
    consumed: Option<Instant>,
}

impl Follower {
    pub(crate) fn start(config: Config) -> io::Result<Self> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, BEAT_PORT))?;
        Self::start_socket(config, socket)
    }

    fn start_socket(config: Config, socket: UdpSocket) -> io::Result<Self> {
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let signal = Signal::default();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_signal = signal.clone();
        let worker_stop = stop.clone();
        std::thread::Builder::new()
            .name("pro-link-observer".into())
            .spawn(move || {
                // Read a complete UDP datagram. A short buffer can make Windows reject
                // otherwise irrelevant larger LINK packets with WSAEMSGSIZE.
                let mut buffer = [0; 65_536];
                let mut previous = None;
                while !worker_stop.load(Ordering::Relaxed) {
                    match socket.recv_from(&mut buffer) {
                        Ok((length, source)) => {
                            if let Some(bpm) = config.observed_tempo(source, &buffer[..length]) {
                                let at = Instant::now();
                                if stable(previous, at) {
                                    if let Ok(mut latest) = worker_signal.lock() {
                                        *latest = Some(Beat { at, bpm });
                                    }
                                }
                                if previous.is_none_or(|old| at.duration_since(old) >= MIN_INTERVAL)
                                {
                                    previous = Some(at);
                                }
                            }
                            // Bound processing on unrelated noisy traffic. Never sleep on an audio thread.
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock
                                    | io::ErrorKind::TimedOut
                                    | io::ErrorKind::Interrupted
                            ) => {}
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            config,
            signal,
            stop,
            armed_at: None,
            consumed: None,
        })
    }

    fn fresh_beat(&self, now: Instant) -> Option<Beat> {
        let beat = (*self.signal.try_lock().ok()?)?;
        (now.checked_duration_since(beat.at)? <= FRESH).then_some(beat)
    }

    pub(crate) fn observation(&mut self, now: Instant) -> Option<(u8, f64)> {
        let armed = self.armed_at?;
        let beat = self.fresh_beat(now)?;
        if beat.at <= armed || self.consumed.is_some_and(|at| beat.at <= at) {
            return None;
        }
        self.consumed = Some(beat.at);
        Some((self.config.deck, beat.bpm))
    }

    pub(crate) fn is_armed(&self) -> bool {
        self.armed_at.is_some()
    }

    pub(crate) fn set_armed(&mut self, armed: bool, now: Instant) {
        self.armed_at = armed.then_some(now);
        self.consumed = None;
    }

    pub(crate) fn deck(&self) -> u8 {
        self.config.deck
    }

    pub(crate) fn source_label(&self) -> String {
        format!("{} · player {}", self.config.peer, self.config.player)
    }

    pub(crate) fn observed_bpm(&self, now: Instant) -> Option<f64> {
        self.fresh_beat(now).map(|beat| beat.bpm)
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::from_args(&["--link-follow".into(), "192.0.2.4:3:2".into()])
            .unwrap()
            .unwrap()
    }

    fn beat() -> [u8; 96] {
        let mut p = [0; 96];
        p[..10].copy_from_slice(crate::pro_link_packet::MAGIC);
        p[0x0a] = 0x28;
        p[0x0b..0x0f].copy_from_slice(b"TEST");
        p[0x1f..0x24].copy_from_slice(&[1, 0, 3, 0, 0x3c]);
        p[0x54..0x58].copy_from_slice(&0x0010_0000u32.to_be_bytes());
        p[0x5a..0x5c].copy_from_slice(&12_000u16.to_be_bytes());
        p[0x5c] = 1;
        p[0x5f] = 3;
        p
    }

    #[test]
    fn all_in_one_beats_distinguish_decks_on_one_ip_and_keep_raw_player_ids() {
        let peer = "192.0.2.4:50001".parse().unwrap();
        let mut p = beat();
        for (name, raw, expected) in [
            ("OPUS-QUAD", 9, Some(1)),
            ("OPUS-QUAD", 10, Some(2)),
            ("OPUS-QUAD", 11, Some(3)),
            ("OPUS-QUAD", 12, Some(4)),
            ("OPUS-QUAD", 13, None),
            ("OPUS-QUAD", 17, None),
            ("OPUS-QUAD", 33, None),
            ("XDJ-XZ", 1, Some(1)),
            ("XDJ-XZ", 2, Some(2)),
            ("XDJ-XZ", 33, None),
            ("XDJ-AZ", 9, None),
            ("OPUS-QUAD2", 11, None),
        ] {
            p[0x0b..0x1f].fill(0);
            p[0x0b..0x0b + name.len()].copy_from_slice(name.as_bytes());
            p[0x21] = raw;
            p[0x5f] = raw;
            assert!(
                matches!(decode(BEAT_PORT, &p), Some(Event::Beat { number, .. }) if number == raw)
            );
            for player in 1..=6 {
                let c = Config { player, ..config() };
                assert_eq!(
                    c.observed_tempo(peer, &p),
                    (Some(player) == expected).then_some(120.0)
                );
                assert_eq!(
                    c.observed_tempo("192.0.2.5:50001".parse().unwrap(), &p),
                    None
                );
            }
            p[0x5f] ^= 8;
            assert_eq!(decode(BEAT_PORT, &p), None);
        }
    }

    #[test]
    fn pro_link_source_filter_uses_exact_ip_and_player_number() {
        let p = beat();
        let c = config();
        assert_eq!(c.deck, 1);
        assert_eq!(
            c.observed_tempo("192.0.2.4:50001".parse().unwrap(), &p),
            Some(120.0)
        );
        assert_eq!(
            c.observed_tempo("192.0.2.5:50001".parse().unwrap(), &p),
            None
        );
        let mut other_player = p;
        other_player[0x21] = 4;
        other_player[0x5f] = 4;
        assert_eq!(
            c.observed_tempo("192.0.2.4:50001".parse().unwrap(), &other_player),
            None
        );
        assert_eq!(
            c.observed_tempo("192.0.2.4:50001".parse().unwrap(), &p[..20]),
            None
        );
        let mut stopped = p;
        stopped[0x54..0x58].fill(0);
        assert_eq!(
            c.observed_tempo("192.0.2.4:50001".parse().unwrap(), &stopped),
            None
        );
    }

    #[test]
    fn pro_link_never_overrides_local_sync_or_an_active_transition() {
        assert!(may_drive(true, true, false, false));
        assert!(!may_drive(false, true, false, false));
        assert!(!may_drive(true, false, false, false));
        assert!(!may_drive(true, true, true, false));
        assert!(!may_drive(true, true, false, true));
    }

    #[test]
    fn pro_link_requires_explicit_unicast_source_and_target_deck() {
        assert_eq!(Config::from_args(&[]).unwrap(), None);
        for value in [
            "",
            "0.0.0.0:1:1",
            "239.1.1.1:1:1",
            "255.255.255.255:1:1",
            "192.0.2.2:0:1",
            "192.0.2.2:1:5",
            "192.0.2.2:1:1:1",
        ] {
            assert!(
                Config::from_args(&["--link-follow".into(), value.into()]).is_err(),
                "{value}"
            );
        }
    }

    #[test]
    fn pro_link_loopback_drives_only_after_arming_and_receiving_spaced_beats() -> io::Result<()> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let destination = socket.local_addr()?;
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let c = Config {
            peer: Ipv4Addr::LOCALHOST,
            ..config()
        };
        let mut follower = Follower::start_socket(c, socket)?;
        assert_eq!(follower.observation(Instant::now()), None);
        follower.armed_at = Some(Instant::now());
        let p = beat();
        for _ in 0..8 {
            sender.send_to(&p, destination)?;
            std::thread::sleep(Duration::from_millis(150));
            if let Some(observation) = follower.observation(Instant::now()) {
                assert_eq!(observation, (1, 120.0));
                return Ok(());
            }
        }
        panic!("timed out waiting for two spaced synthetic beats on loopback");
    }

    #[test]
    fn pro_link_tempo_motion_is_bounded_and_observations_expire() {
        let at = Instant::now();
        assert!(!stable(None, at));
        assert!(!stable(Some(at), at + Duration::from_millis(20)));
        assert!(stable(Some(at), at + Duration::from_millis(500)));
        assert!(!stable(Some(at), at + Duration::from_secs(3)));
        assert_eq!(adjustment(120.0, 126.0, 0.06, 0.0), Some(0.01));
        assert_eq!(adjustment(120.0, 126.0, 0.03, 0.0), None);
        assert_eq!(adjustment(120.0, 150.0, 1.0, 0.0), None);
        assert_eq!(adjustment(0.0, 120.0, 0.10, 0.0), None);
        assert_eq!(adjustment(120.0, f64::NAN, 0.10, 0.0), None);
        let live = Signal::default();
        let beat_at = at + Duration::from_millis(500);
        let mut follower = Follower {
            config: config(),
            signal: live.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            armed_at: None,
            consumed: None,
        };
        *live.lock().unwrap() = Some(Beat {
            at: beat_at,
            bpm: 120.0,
        });
        assert_eq!(follower.observation(beat_at), None, "disarmed by default");
        follower.armed_at = Some(beat_at);
        assert_eq!(
            follower.observation(beat_at),
            None,
            "pre-arm observations never apply"
        );
        follower.armed_at = Some(at);
        assert_eq!(follower.observation(beat_at + Duration::from_secs(3)), None);
        assert_eq!(follower.observation(beat_at), Some((1, 120.0)));
        assert_eq!(
            follower.observation(beat_at),
            None,
            "consume each beat once"
        );
    }
}
