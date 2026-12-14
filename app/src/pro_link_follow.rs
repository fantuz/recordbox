//! Opt-in PRO DJ LINK observer. Only beats can drive tempo and nothing is sent.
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
const MIXER_NUMBER: u8 = 0x21;
const FRESH: Duration = Duration::from_secs(2);
// The CDJ-3000 normally sends position every 30 ms, including while paused.
const POSITION_FRESH: Duration = Duration::from_millis(500);
const MIN_INTERVAL: Duration = Duration::from_millis(120);
const MAX_TEMPO_STEP: f64 = 0.01;
const MAX_TEMPO_RANGE: f64 = 0.10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    peer: Ipv4Addr,
    source: Source,
    deck: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Player(u8),
    Mixer,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Report {
    Beat(f64),
    Position(Position),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Position {
    model: &'static str,
    playhead_ms: u32,
    length_s: u32,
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
            .ok_or("expected IPv4:SOURCE:DECK after --link-follow")?;
        let mut parts = value.split(':');
        let peer: Ipv4Addr = parts
            .next()
            .and_then(|p| p.parse().ok())
            .ok_or("expected a LINK source IPv4 address")?;
        let source = match parts.next() {
            Some("mixer") => Source::Mixer,
            value => Source::Player(
                value
                    .and_then(|p| p.parse().ok())
                    .filter(|p| (1..=6).contains(p))
                    .ok_or("LINK source must be a player number from 1–6 or mixer")?,
            ),
        };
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
            return Err("expected an individual LINK IPv4 address followed by :SOURCE:DECK");
        }
        Ok(Some(Self {
            peer,
            source,
            deck: deck - 1,
        }))
    }

    fn report(self, sender: SocketAddr, bytes: &[u8]) -> Option<Report> {
        if sender.ip() != std::net::IpAddr::V4(self.peer) {
            return None;
        }
        match decode(BEAT_PORT, bytes)? {
            Event::Beat {
                name,
                number,
                track_bpm,
                effective_bpm,
                ..
            } if valid_bpm(effective_bpm) => {
                // Beat Link's DeviceUpdate and Util.translateOpusPlayerNumbers document
                // 9..12 for OPUS-QUAD decks. Keep the original ID in the packet decoder.
                let matches = match self.source {
                    Source::Player(player) => {
                        let deck = match (name, number) {
                            ("OPUS-QUAD", 9..=12) => number - 8,
                            // The stock 1000s predate LINK. Do not confuse these
                            // labels with XDJ-1000 or authorize a retrofit by name.
                            ("CDJ-1000" | "CDJ-1000MK2" | "CDJ-1000MK3", _) => return None,
                            (
                                "CDJ-2000" | "CDJ-2000NXS" | "CDJ-2000nexus" | "CDJ-2000NXS2"
                                | "XDJ-700" | "XDJ-1000" | "XDJ-1000MK2",
                                5..=6,
                            ) => return None,
                            _ => number,
                        };
                        deck == player && !name.starts_with("DJM-")
                    }
                    // DJM clocks may keep running without any playing deck. Accept
                    // them only by explicit opt-in and only at unity pitch.
                    Source::Mixer => {
                        number == MIXER_NUMBER
                            && name.starts_with("DJM-")
                            && name.len() > 4
                            && track_bpm == effective_bpm
                    }
                };
                matches.then_some(Report::Beat(effective_bpm))
            }
            Event::Position {
                name,
                number,
                playhead_ms,
                length_s,
                ..
            } if self.source == Source::Player(number) => Some(Report::Position(Position {
                model: match name {
                    "CDJ-3000" => "CDJ-3000",
                    "CDJ-3000X" => "CDJ-3000X",
                    _ => return None,
                },
                playhead_ms,
                length_s,
            })),
            _ => None,
        }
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
// Keep higher-rate display updates off the lock polled during the control hand-off.
type PositionSignal = Arc<Mutex<Option<(Instant, Position)>>>;

pub(crate) struct Follower {
    config: Config,
    signal: Signal,
    position: PositionSignal,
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
        let position = PositionSignal::default();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_signal = signal.clone();
        let worker_position = position.clone();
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
                            match config.report(source, &buffer[..length]) {
                                Some(Report::Beat(bpm)) => {
                                    let at = Instant::now();
                                    if stable(previous, at) {
                                        if let Ok(mut latest) = worker_signal.lock() {
                                            *latest = Some(Beat { at, bpm });
                                        }
                                    }
                                    if previous
                                        .is_none_or(|old| at.duration_since(old) >= MIN_INTERVAL)
                                    {
                                        previous = Some(at);
                                    }
                                }
                                Some(Report::Position(position)) => {
                                    if let Ok(mut latest) = worker_position.lock() {
                                        *latest = Some((Instant::now(), position));
                                    }
                                }
                                None => {}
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
            position,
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
        self.source_label_at(Instant::now())
    }

    fn source_label_at(&self, now: Instant) -> String {
        let peer = self.config.peer;
        let Source::Player(player) = self.config.source else {
            return format!("{peer} · DJM mixer clock");
        };
        let position = self.position.try_lock().ok().and_then(|latest| *latest);
        if let Some((at, position)) = position {
            if now
                .checked_duration_since(at)
                .is_some_and(|age| age <= POSITION_FRESH)
            {
                let elapsed = position.playhead_ms / 1000;
                let length = position.length_s;
                return format!(
                    "{peer} · {} player {player} · {}:{:02} / {}:{:02}",
                    position.model,
                    elapsed / 60,
                    elapsed % 60,
                    length / 60,
                    length % 60
                );
            }
        }
        format!("{peer} · player {player}")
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
        named_beat("TEST", 3)
    }

    fn named_beat(name: &str, number: u8) -> [u8; 96] {
        let mut p = [0; 96];
        p[..10].copy_from_slice(crate::pro_link_packet::MAGIC);
        p[0x0a] = 0x28;
        p[0x0b..0x0b + name.len()].copy_from_slice(name.as_bytes());
        p[0x1f..0x24].copy_from_slice(&[1, 0, number, 0, 0x3c]);
        p[0x54..0x58].copy_from_slice(&0x0010_0000u32.to_be_bytes());
        p[0x5a..0x5c].copy_from_slice(&12_000u16.to_be_bytes());
        p[0x5c] = 1;
        p[0x5f] = number;
        p
    }

    #[test]
    fn all_in_one_beats_distinguish_decks_on_one_ip_and_keep_raw_player_ids() {
        let peer = "192.0.2.4:50001".parse().unwrap();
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
            let mut p = named_beat(name, raw);
            assert!(
                matches!(decode(BEAT_PORT, &p), Some(Event::Beat { number, .. }) if number == raw)
            );
            for player in 1..=6 {
                let c = Config {
                    source: Source::Player(player),
                    ..config()
                };
                assert_eq!(
                    c.report(peer, &p),
                    (Some(player) == expected).then_some(Report::Beat(120.0))
                );
                assert_eq!(c.report("192.0.2.5:50001".parse().unwrap(), &p), None);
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
            c.report("192.0.2.4:50001".parse().unwrap(), &p),
            Some(Report::Beat(120.0))
        );
        assert_eq!(c.report("192.0.2.5:50001".parse().unwrap(), &p), None);
        let mut other_player = p;
        other_player[0x21] = 4;
        other_player[0x5f] = 4;
        assert_eq!(
            c.report("192.0.2.4:50001".parse().unwrap(), &other_player),
            None
        );
        assert_eq!(c.report("192.0.2.4:50001".parse().unwrap(), &p[..20]), None);
        let mut stopped = p;
        stopped[0x54..0x58].fill(0);
        assert_eq!(c.report("192.0.2.4:50001".parse().unwrap(), &stopped), None);
    }

    #[test]
    fn djm_clock_needs_explicit_selection_device_number_and_unity_pitch() {
        let peer = "192.0.2.4:50001".parse().unwrap();
        let other = "192.0.2.5:50001".parse().unwrap();
        let c = Config::from_args(&["--link-follow".into(), "192.0.2.4:mixer:2".into()])
            .unwrap()
            .unwrap();
        assert_eq!((c.source, c.deck), (Source::Mixer, 1));
        for model in ["DJM-900NXS2", "DJM-A9", "DJM-V10", "DJM-V10-LF"] {
            let mut packet = named_beat(model, 33);
            assert_eq!(c.report(peer, &packet), Some(Report::Beat(120.0)));
            assert_eq!(c.report(other, &packet), None);
            assert_eq!(config().report(peer, &packet), None);
            assert_eq!(config().report(peer, &named_beat(model, 3)), None);
            assert_eq!(c.report(peer, &named_beat(model, 3)), None);
            packet[0x54..0x58].copy_from_slice(&0x10_8000u32.to_be_bytes());
            assert_eq!(c.report(peer, &packet), None);
        }
        for model in ["XDJ-XZ", "OPUS-QUAD", "CDJ-3000", "DJM-", "rekordbox"] {
            assert_eq!(c.report(peer, &named_beat(model, 33)), None);
        }
    }

    #[test]
    fn cdj_and_xdj_families_respect_source_numbers_and_reject_non_link_players() {
        let sender = "192.0.2.4:50001".parse().unwrap();
        for (name, players) in [
            ("CDJ-1000", 0),
            ("CDJ-1000MK2", 0),
            ("CDJ-1000MK3", 0),
            ("XDJ-700", 4),
            ("XDJ-1000", 4),
            ("XDJ-1000MK2", 4),
            ("CDJ-2000", 4),
            ("CDJ-2000NXS", 4),
            ("CDJ-2000nexus", 4),
            ("CDJ-2000NXS2", 4),
            ("CDJ-3000", 6),
            ("CDJ-3000X", 6),
        ] {
            for source in 1..=6 {
                let c = Config {
                    source: Source::Player(source),
                    ..config()
                };
                for number in 1..=6 {
                    let mut p = named_beat(name, number);
                    // 128 BPM at -6.25% is exactly 120 BPM.
                    p[0x54..0x58].copy_from_slice(&0x0f_0000u32.to_be_bytes());
                    p[0x5a..0x5c].copy_from_slice(&12_800u16.to_be_bytes());
                    assert_eq!(
                        c.report(sender, &p),
                        (source == number && number <= players).then_some(Report::Beat(120.0)),
                        "{name} player {number} to source {source}",
                    );
                    p[0x5f] = 0;
                    assert_eq!(c.report(sender, &p), None);
                }
            }
        }
    }

    #[test]
    fn xdj_players_follow_the_selected_peer_and_ignore_position_lookalikes() {
        let peer = "192.0.2.4:50001".parse().unwrap();
        let other = "192.0.2.5:50001".parse().unwrap();
        for name in ["XDJ-700", "XDJ-1000", "XDJ-1000MK2"] {
            for player in 1..=4 {
                let c = Config {
                    source: Source::Player(player),
                    ..config()
                };
                let mut p = named_beat(name, player);
                let pitch = (1.056 * f64::from(crate::pro_link_packet::UNITY_PITCH)).round() as u32;
                p[0x54..0x58].copy_from_slice(&pitch.to_be_bytes());
                p[0x5a..0x5c].copy_from_slice(&12_500u16.to_be_bytes());
                assert!(
                    matches!(c.report(peer, &p), Some(Report::Beat(bpm)) if (bpm - 132.0).abs() < 0.001)
                );
                assert_eq!(c.report(other, &p), None);
                assert_eq!(
                    Config {
                        source: Source::Mixer,
                        ..c
                    }
                    .report(peer, &p),
                    None
                );
                let mut position = cdj_position();
                position[0x0b..0x1f].fill(0);
                position[0x0b..0x0b + name.len()].copy_from_slice(name.as_bytes());
                position[0x21] = player;
                assert_eq!(c.report(peer, &position), None);
            }
        }
    }

    #[test]
    fn cdj_3000_players_five_and_six_follow_pitch_adjusted_beats_independently() {
        let peer = "192.0.2.4:50001".parse().unwrap();
        for player in [5, 6] {
            let source = format!("192.0.2.4:{player}:4");
            let c = Config::from_args(&["--link-follow".into(), source])
                .unwrap()
                .unwrap();
            assert_eq!(c.deck, 3);
            let mut beat = named_beat("CDJ-3000", player);
            beat[0x54..0x58].copy_from_slice(&0x10_8000u32.to_be_bytes());
            assert_eq!(c.report(peer, &beat), Some(Report::Beat(123.75)));
            assert_eq!(c.report(peer, &named_beat("CDJ-3000", 11 - player)), None);
        }
    }

    fn cdj_position() -> [u8; 60] {
        let mut p = [0; 60];
        p[..10].copy_from_slice(crate::pro_link_packet::MAGIC);
        p[0x0a] = 0x0b;
        p[0x0b..0x13].copy_from_slice(b"CDJ-3000");
        p[0x1f..0x24].copy_from_slice(&[2, 0, 3, 0, 0x18]);
        p[0x24..0x28].copy_from_slice(&245u32.to_be_bytes());
        p[0x28..0x2c].copy_from_slice(&62_800u32.to_be_bytes());
        p[0x38..0x3c].copy_from_slice(&1_202u32.to_be_bytes());
        p
    }

    #[test]
    fn cdj_3000x_position_is_scoped_to_one_player_and_never_supplies_a_beat() {
        let sender = "192.0.2.4:50001".parse().unwrap();
        let mut p = cdj_position();
        p[0x0b..0x14].copy_from_slice(b"CDJ-3000X");
        for player in 1..=6 {
            p[0x21] = player;
            for target in 1..=6 {
                let c = Config {
                    source: Source::Player(target),
                    ..config()
                };
                assert_eq!(
                    c.report(sender, &p),
                    (player == target).then_some(Report::Position(Position {
                        model: "CDJ-3000X",
                        playhead_ms: 62_800,
                        length_s: 245,
                    }))
                );
            }
        }
        p[0x21] = 3;
        p[0x14] = b'2';
        assert_eq!(config().report(sender, &p), None);
        p[0x14] = 0;
        p[0x23] = 0;
        assert_eq!(config().report(sender, &p), None);
    }

    #[test]
    fn cdj_position_display_rejects_unrelated_or_inconsistent_data() {
        let c = config();
        let peer = "192.0.2.4:50001".parse().unwrap();
        let mut p = cdj_position();
        let position = Some(Report::Position(Position {
            model: "CDJ-3000",
            playhead_ms: 62_800,
            length_s: 245,
        }));
        assert_eq!(c.report(peer, &p), position);
        p[0x38..0x3c].fill(0xff); // Unknown tempo never invalidates the display.
        assert_eq!(c.report(peer, &p), position);
        assert_eq!(c.report("192.0.2.5:50001".parse().unwrap(), &p), None);
        assert_eq!(
            Config {
                source: Source::Mixer,
                ..c
            }
            .report(peer, &p),
            None
        );
        p[0x21] = 4;
        assert_eq!(c.report(peer, &p), None);
        p[0x21] = 3;
        p[0x0b..0x13].copy_from_slice(b"CDJ-2000");
        assert_eq!(c.report(peer, &p), None);
        p[0x0b..0x13].copy_from_slice(b"CDJ-3000");
        p[0x28..0x2c].copy_from_slice(&246_000u32.to_be_bytes());
        assert_eq!(c.report(peer, &p), None);
    }

    #[test]
    fn cdj_position_on_loopback_cannot_prime_or_replace_beats() -> io::Result<()> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let destination = socket.local_addr()?;
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let c = Config {
            peer: Ipv4Addr::LOCALHOST,
            ..config()
        };
        let mut follower = Follower::start_socket(c, socket)?;
        follower.set_armed(true, Instant::now());
        let mut p = cdj_position();
        let mut last = None;
        for (round, model) in ["CDJ-3000", "CDJ-3000X", "CDJ-3000X"]
            .into_iter()
            .enumerate()
        {
            p[0x0b..0x0b + model.len()].copy_from_slice(model.as_bytes());
            if round == 2 {
                sender.send_to(&named_beat(model, 3), destination)?;
            }
            sender.send_to(&p, destination)?;
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let at = follower.position.lock().unwrap().map(|(at, _)| at);
                if at > last {
                    last = at;
                    break;
                }
                assert!(Instant::now() < deadline, "position packet timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
            let at = last.unwrap();
            assert_eq!(
                follower.source_label_at(at),
                format!("127.0.0.1 · {model} player 3 · 1:02 / 4:05")
            );
            assert_eq!(follower.observed_bpm(at), None);
            assert_eq!(follower.observation(at), None);
            assert_eq!(
                follower.source_label_at(at + Duration::from_secs(1)),
                "127.0.0.1 · player 3"
            );
            if round < 2 {
                std::thread::sleep(Duration::from_millis(150));
            }
        }
        Ok(())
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
            "192.0.2.2:7:1",
            "192.0.2.2:33:1",
            "192.0.2.2:mixer:0",
            "192.0.2.2:mixer:2:1",
            "0.0.0.0:mixer:1",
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
        follow_loopback(Source::Player(3), beat())
    }

    #[test]
    fn mixer_clock_loopback_uses_the_same_arming_and_spacing() -> io::Result<()> {
        follow_loopback(Source::Mixer, named_beat("DJM-A9", 33))
    }

    fn follow_loopback(source: Source, p: [u8; 96]) -> io::Result<()> {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let destination = socket.local_addr()?;
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        let c = Config {
            peer: Ipv4Addr::LOCALHOST,
            source,
            ..config()
        };
        let mut follower = Follower::start_socket(c, socket)?;
        assert_eq!(follower.observation(Instant::now()), None);
        follower.set_armed(true, Instant::now());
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
            position: PositionSignal::default(),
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
