//! Authenticated, one-way stereo PCM for an explicitly started wired LAN session.
//! The socket worker owns framing, packet ordering and rate correction. It exchanges
//! interleaved stereo with the callback through the bounded audio bridge.

use super::{bridge::AudioBridge, Role, PACKET_FRAMES};
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"RBM1";
const HEADER: usize = 4 + 1 + 16 + 16 + 8;
const TAG: usize = 32;
const RATE: usize = 48_000; // Fixed for the RBM1 wire format.
const FRAMES: usize = PACKET_FRAMES;
const SAMPLES: usize = FRAMES * 2;
const MAX_PACKET: usize = HEADER + SAMPLES * 2 + TAG;
const _: () = assert!(MAX_PACKET < 1200);
const WINDOW: usize = 16;
const PING_EVERY: Duration = Duration::from_millis(100);
const TIMEOUT: Duration = Duration::from_millis(650);
const REORDER_WAIT: Duration = Duration::from_millis(6);
type Nonce = [u8; 16];
type Key = [u8; 16];
type PacketMac = Hmac<Sha256>;
const ZERO_NONCE: Nonce = [0; 16];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Phase {
    Waiting,
    Pairing,
    Connected,
    Stopped,
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Status {
    pub(crate) phase: Phase,
    pub(crate) previously_connected: bool,
    pub(crate) unverified_hello: bool,
    pub(crate) route_unavailable: bool,
    /// PCM frames already queued at the host. This excludes device latency.
    pub(crate) buffered_ms: u32,
    pub(crate) lost_packets: u64,
    pub(crate) round_trip_ms: Option<u32>,
}

struct Shared {
    stop: AtomicBool,
    phase: AtomicU8,
    previously_connected: AtomicBool,
    unverified_hello: AtomicBool,
    route_unavailable: AtomicBool,
    buffered_ms: AtomicU32,
    lost_packets: AtomicU64,
    // Measured locally with a monotonic clock. Zero means no measurement.
    rtt_us: AtomicU32,
}

impl Shared {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            phase: AtomicU8::new(Phase::Waiting as u8),
            previously_connected: AtomicBool::new(false),
            unverified_hello: AtomicBool::new(false),
            route_unavailable: AtomicBool::new(false),
            buffered_ms: AtomicU32::new(0),
            lost_packets: AtomicU64::new(0),
            rtt_us: AtomicU32::new(0),
        }
    }

    fn set_phase(&self, phase: Phase) {
        self.phase.store(phase as u8, Ordering::Release);
    }

    fn status(&self) -> Status {
        let phase = match self.phase.load(Ordering::Acquire) {
            n if n == Phase::Waiting as u8 => Phase::Waiting,
            n if n == Phase::Pairing as u8 => Phase::Pairing,
            n if n == Phase::Connected as u8 => Phase::Connected,
            n if n == Phase::Stopped as u8 => Phase::Stopped,
            _ => Phase::Failed,
        };
        let rtt_us = self.rtt_us.load(Ordering::Relaxed);
        Status {
            phase,
            previously_connected: self.previously_connected.load(Ordering::Relaxed),
            unverified_hello: self.unverified_hello.load(Ordering::Relaxed),
            route_unavailable: self.route_unavailable.load(Ordering::Relaxed),
            buffered_ms: self.buffered_ms.load(Ordering::Relaxed),
            lost_packets: self.lost_packets.load(Ordering::Relaxed),
            round_trip_ms: (rtt_us != 0).then_some(rtt_us.div_ceil(1000)),
        }
    }
}

pub(crate) struct Session {
    address: SocketAddrV4,
    code: Option<String>,
    shared: Arc<Shared>,
    worker: JoinHandle<()>,
}

impl Session {
    pub(crate) fn host(bind: SocketAddrV4, bridge: Arc<AudioBridge>) -> io::Result<Self> {
        validate_ip(*bind.ip())?;
        let key = fresh_nonce()?;
        let code = key.iter().map(|n| format!("{n:02x}")).collect();
        Self::start(bind, None, key, Some(code), bridge)
    }

    pub(crate) fn guest(
        ipv4_override: Option<Ipv4Addr>,
        host: SocketAddrV4,
        code: &str,
        bridge: Arc<AudioBridge>,
    ) -> io::Result<Self> {
        validate_ip(*host.ip())?;
        if host.port() == 0 {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "Enter the host's UDP port",
            ));
        }
        let key = parse_code(code)?;
        let address = match ipv4_override {
            Some(address) => address,
            None => routed_ipv4(host)?,
        };
        validate_ip(address)?;
        Self::start(SocketAddrV4::new(address, 0), Some(host), key, None, bridge)
    }

    fn start(
        bind: SocketAddrV4,
        host: Option<SocketAddrV4>,
        key: Key,
        code: Option<String>,
        bridge: Arc<AudioBridge>,
    ) -> io::Result<Self> {
        let socket = UdpSocket::bind(bind).map_err(|error| {
            let message = match error.kind() {
                ErrorKind::AddrNotAvailable => {
                    "The local IPv4 address is unavailable. Check this computer’s LAN adapter."
                }
                ErrorKind::AddrInUse => "The UDP port is in use. Choose a different listen port.",
                ErrorKind::PermissionDenied => {
                    "The operating system denied access to the LAN socket."
                }
                _ => return error,
            };
            io::Error::new(error.kind(), message)
        })?;
        socket.set_nonblocking(true)?;
        let SocketAddr::V4(address) = socket.local_addr()? else {
            return Err(io::Error::other("LAN mix needs an IPv4 adapter"));
        };
        let shared = Arc::new(Shared::new());
        let state = Arc::clone(&shared);
        let role = if host.is_some() {
            Role::Guest
        } else {
            Role::Host
        };
        let worker = thread::Builder::new()
            .name("recordbox-lan-mix".into())
            .spawn(move || {
                crate::applog::info(format!("LAN Mix {role:?}: session started"));
                let network = Network {
                    socket,
                    key,
                    bridge: &bridge,
                    shared: &state,
                    role,
                };
                let result = if let Some(host) = host {
                    let result = Guest::new(host).and_then(|guest| network.run(guest));
                    bridge.set_transmit(false);
                    result
                } else {
                    let result = network.run(Host::new());
                    bridge.flush_received();
                    result
                };
                state.buffered_ms.store(0, Ordering::Relaxed);
                state.rtt_us.store(0, Ordering::Relaxed);
                match result {
                    Ok(()) => {
                        state.set_phase(Phase::Stopped);
                        crate::applog::info(format!("LAN Mix {role:?}: session ended"));
                    }
                    Err(error) => {
                        state.set_phase(Phase::Failed);
                        crate::applog::warn(format!(
                            "LAN Mix {role:?}: session failed ({:?})",
                            error.kind()
                        ));
                    }
                }
            })?;
        Ok(Self {
            address,
            code,
            shared,
            worker,
        })
    }

    pub(crate) fn local_addr(&self) -> SocketAddrV4 {
        self.address
    }

    pub(crate) fn pairing_code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    pub(crate) fn status(&self) -> Status {
        self.shared.status()
    }
}

fn routed_ipv4(host: SocketAddrV4) -> io::Result<Ipv4Addr> {
    // UDP connect only asks the operating system for a route. This probe socket
    // sends no data and is discarded before the session binds its actual port.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    probe.connect(host).map_err(|error| {
        io::Error::new(error.kind(), "Could not choose a route to the host. Check the host address and LAN adapter, or choose the guest address manually.")
    })?;
    match probe.local_addr()? {
        SocketAddr::V4(address) if validate_ip(*address.ip()).is_ok() => Ok(*address.ip()),
        _ => Err(io::Error::new(
            ErrorKind::AddrNotAvailable,
            "No private guest IPv4 address selected. Choose the guest’s LAN address manually.",
        )),
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
        // The worker owns the socket and will close it after its bounded polling step.
        // Dropping the join handle never holds up the UI or an audio device change.
    }
}

fn validate_ip(ip: Ipv4Addr) -> io::Result<()> {
    if ip.is_private() || ip.is_link_local() || (cfg!(test) && ip.is_loopback()) {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Enter a private or link-local IPv4 address on the LAN",
        ))
    }
}

fn fresh_nonce() -> io::Result<Nonce> {
    let mut nonce = ZERO_NONCE;
    OsRng.try_fill_bytes(&mut nonce).map_err(io::Error::other)?;
    if nonce == ZERO_NONCE {
        return Err(io::Error::other(
            "Could not create a LAN session identifier",
        ));
    }
    Ok(nonce)
}

fn parse_code(code: &str) -> io::Result<Key> {
    fn invalid() -> io::Error {
        io::Error::new(
            ErrorKind::InvalidInput,
            "Enter the 32-character host pairing code",
        )
    }
    let code = code.trim();
    if code.len() != 32 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let mut key = [0; 16];
    for (n, out) in key.iter_mut().enumerate() {
        *out = u8::from_str_radix(&code[n * 2..n * 2 + 2], 16).map_err(|_| invalid())?;
    }
    Ok(key)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Kind {
    Hello = 1,
    Challenge,
    Ready,
    Accepted,
    Audio,
    Ping,
    Pong,
    Bye,
}

impl Kind {
    fn decode(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::Hello,
            2 => Self::Challenge,
            3 => Self::Ready,
            4 => Self::Accepted,
            5 => Self::Audio,
            6 => Self::Ping,
            7 => Self::Pong,
            8 => Self::Bye,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ids {
    guest: Nonce,
    host: Nonce,
}

struct Packet<'a> {
    kind: Kind,
    ids: Ids,
    number: u64,
    audio: &'a [u8],
}

impl<'a> Packet<'a> {
    fn read(input: &'a [u8], key: &Key) -> Option<Self> {
        if input.len() < HEADER + TAG || &input[..4] != MAGIC {
            return None;
        }
        let kind = Kind::decode(input[4])?;
        let end = HEADER + if kind == Kind::Audio { SAMPLES * 2 } else { 0 };
        if input.len() != end + TAG {
            return None;
        }
        let mut mac = PacketMac::new_from_slice(key).expect("valid HMAC key");
        mac.update(&input[..end]);
        mac.verify_slice(&input[end..]).ok()?;
        let ids = Ids {
            guest: input[5..21].try_into().ok()?,
            host: input[21..37].try_into().ok()?,
        };
        if ids.guest == ZERO_NONCE || (ids.host == ZERO_NONCE) != (kind == Kind::Hello) {
            return None;
        }
        Some(Self {
            kind,
            ids,
            number: u64::from_be_bytes(input[37..HEADER].try_into().ok()?),
            audio: &input[HEADER..end],
        })
    }

    fn write(
        out: &mut [u8; MAX_PACKET],
        key: &Key,
        kind: Kind,
        ids: Ids,
        number: u64,
        samples: &[f32],
    ) -> usize {
        out[..4].copy_from_slice(MAGIC);
        out[4] = kind as u8;
        out[5..21].copy_from_slice(&ids.guest);
        out[21..37].copy_from_slice(&ids.host);
        out[37..HEADER].copy_from_slice(&number.to_be_bytes());
        let end = HEADER + samples.len() * 2;
        for (sample, bytes) in samples.iter().zip(out[HEADER..end].chunks_exact_mut(2)) {
            let pcm = (*sample * 32_768.0).round() as i16;
            bytes.copy_from_slice(&pcm.to_be_bytes());
        }
        let mut mac = PacketMac::new_from_slice(key).expect("valid HMAC key");
        mac.update(&out[..end]);
        out[end..end + TAG].copy_from_slice(&mac.finalize().into_bytes());
        end + TAG
    }
}

struct Network<'a> {
    socket: UdpSocket,
    key: Key,
    bridge: &'a AudioBridge,
    shared: &'a Shared,
    role: Role,
}

impl Network<'_> {
    fn connected(&self) {
        let again = self
            .shared
            .previously_connected
            .swap(true, Ordering::Relaxed);
        self.shared.set_phase(Phase::Connected);
        let label = if again { "reconnected" } else { "paired" };
        crate::applog::info(format!("LAN Mix {:?}: {label}", self.role));
    }

    fn wait_for_peer(&self, reason: &str) {
        if self
            .shared
            .phase
            .swap(Phase::Waiting as u8, Ordering::AcqRel)
            == Phase::Connected as u8
        {
            crate::applog::info(format!(
                "LAN Mix {:?}: {reason}; waiting for the peer",
                self.role
            ));
        }
    }

    fn run(&self, mut peer: impl Worker) -> io::Result<()> {
        let mut input = [0; MAX_PACKET + 1];
        while !self.shared.stop.load(Ordering::Acquire) {
            // Bound work per wake even when an interface is busy.
            for _ in 0..32 {
                match self.socket.recv_from(&mut input) {
                    Ok((len, SocketAddr::V4(from))) if validate_ip(*from.ip()).is_ok() => {
                        if let Some(packet) = Packet::read(&input[..len], &self.key) {
                            peer.receive(self, from, packet, Instant::now())?;
                        } else if self.role == Role::Host
                            && len == HEADER + TAG
                            && &input[..4] == MAGIC
                            && input[4] == Kind::Hello as u8
                        {
                            // A local hint only. Never send a reply or expose details
                            // about a packet that failed the normal authentication.
                            self.shared.unverified_hello.store(true, Ordering::Relaxed);
                        }
                    }
                    Ok(_) => {}
                    // Windows reports an oversized UDP datagram as WSAEMSGSIZE.
                    Err(error) if cfg!(windows) && error.raw_os_error() == Some(10040) => {}
                    Err(error) if transient(&error) => break,
                    Err(error) => return Err(error),
                }
            }
            peer.tick(self, Instant::now())?;
            let connected = self.shared.phase.load(Ordering::Relaxed) == Phase::Connected as u8;
            thread::park_timeout(Duration::from_millis(if connected { 1 } else { 10 }));
        }
        peer.shutdown(self);
        Ok(())
    }

    fn send(
        &self,
        address: SocketAddrV4,
        kind: Kind,
        ids: Ids,
        number: u64,
        samples: &[f32],
    ) -> io::Result<()> {
        let mut out = [0; MAX_PACKET];
        let size = Packet::write(&mut out, &self.key, kind, ids, number, samples);
        match self.socket.send_to(&out[..size], address) {
            Ok(n) if n == size => {
                if self.role == Role::Guest && kind != Kind::Audio {
                    self.shared
                        .route_unavailable
                        .store(false, Ordering::Relaxed);
                }
                Ok(())
            }
            Ok(_) => Err(io::Error::new(
                ErrorKind::WriteZero,
                "Incomplete LAN audio datagram",
            )),
            Err(error) if transient(&error) => {
                if self.role == Role::Guest
                    && matches!(
                        error.kind(),
                        ErrorKind::NetworkDown
                            | ErrorKind::HostUnreachable
                            | ErrorKind::NetworkUnreachable
                    )
                {
                    self.shared.route_unavailable.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

fn transient(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock
            | ErrorKind::Interrupted
            | ErrorKind::TimedOut
            | ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::NetworkDown
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
    )
}

trait Worker {
    fn receive(
        &mut self,
        net: &Network<'_>,
        from: SocketAddrV4,
        packet: Packet<'_>,
        now: Instant,
    ) -> io::Result<()>;
    fn tick(&mut self, net: &Network<'_>, now: Instant) -> io::Result<()>;
    fn shutdown(&self, net: &Network<'_>);
}

struct Candidate {
    from: SocketAddrV4,
    ids: Ids,
    created: Instant,
}

struct Connection {
    from: SocketAddrV4,
    ids: Ids,
    last_seen: Instant,
    last_ping: u64,
}

struct Host {
    pending: Option<Candidate>,
    connected: Option<Connection>,
    jitter: Jitter,
}

impl Host {
    fn new() -> Self {
        Host {
            pending: None,
            connected: None,
            jitter: Jitter::new(),
        }
    }

    fn disconnect(&mut self, net: &Network<'_>, reason: &str) {
        if self.connected.take().is_some() {
            self.jitter.reset(0);
            net.bridge.flush_received();
            net.shared.buffered_ms.store(0, Ordering::Relaxed);
            net.wait_for_peer(reason);
        }
    }

    fn connect_if_ready(
        &mut self,
        net: &Network<'_>,
        from: SocketAddrV4,
        packet: &Packet<'_>,
        now: Instant,
    ) -> io::Result<()> {
        if self.pending.as_ref().is_some_and(|pending| {
            pending.from == from
                && pending.ids == packet.ids
                && now.duration_since(pending.created) < TIMEOUT
        }) {
            self.pending = None;
            self.connected = Some(Connection {
                from,
                ids: packet.ids,
                last_seen: now,
                last_ping: 0,
            });
            net.connected();
            net.send(from, Kind::Accepted, packet.ids, 0, &[])?;
        }
        Ok(())
    }
}

impl Worker for Host {
    fn receive(
        &mut self,
        net: &Network<'_>,
        from: SocketAddrV4,
        packet: Packet<'_>,
        now: Instant,
    ) -> io::Result<()> {
        if self
            .connected
            .as_ref()
            .is_some_and(|peer| now.duration_since(peer.last_seen) >= TIMEOUT)
        {
            self.disconnect(net, "guest timed out");
        }
        if let Some(peer) = &mut self.connected {
            if peer.from != from || peer.ids != packet.ids {
                return Ok(());
            }
            match packet.kind {
                Kind::Ready => net.send(from, Kind::Accepted, peer.ids, 0, &[])?,
                Kind::Audio if self.jitter.insert(&packet, now, net) => peer.last_seen = now,
                Kind::Ping if packet.number > peer.last_ping => {
                    peer.last_ping = packet.number;
                    peer.last_seen = now;
                    net.send(from, Kind::Pong, peer.ids, packet.number, &[])?;
                }
                Kind::Bye if packet.number > peer.last_ping => {
                    self.disconnect(net, "guest ended the connection")
                }
                _ => {}
            }
            return Ok(());
        }
        match packet.kind {
            Kind::Hello => {
                net.shared.unverified_hello.store(false, Ordering::Relaxed);
                let active = self
                    .pending
                    .as_ref()
                    .filter(|p| now.duration_since(p.created) < TIMEOUT);
                if let Some(candidate) = active {
                    if candidate.from != from || candidate.ids.guest != packet.ids.guest {
                        return Ok(());
                    }
                } else {
                    self.pending = Some(Candidate {
                        from,
                        ids: Ids {
                            guest: packet.ids.guest,
                            host: fresh_nonce()?,
                        },
                        created: now,
                    });
                }
                if let Some(pending) = &self.pending {
                    net.shared.set_phase(Phase::Pairing);
                    net.send(from, Kind::Challenge, pending.ids, 0, &[])?;
                }
            }
            Kind::Ready => self.connect_if_ready(net, from, &packet, now)?,
            _ => {}
        }
        Ok(())
    }

    fn tick(&mut self, net: &Network<'_>, now: Instant) -> io::Result<()> {
        if self
            .connected
            .as_ref()
            .is_some_and(|peer| now.duration_since(peer.last_seen) >= TIMEOUT)
        {
            self.disconnect(net, "guest timed out");
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|candidate| now.duration_since(candidate.created) >= TIMEOUT)
        {
            self.pending = None;
            net.wait_for_peer("pairing timed out");
        }
        if self.connected.is_some() {
            self.jitter.drain(net, now);
            let buffered_ms = (net.bridge.received_samples() / 2 * 1000 / RATE) as u32;
            net.shared.buffered_ms.store(buffered_ms, Ordering::Relaxed);
        }
        Ok(())
    }

    fn shutdown(&self, net: &Network<'_>) {
        if let Some(peer) = &self.connected {
            let _ = net.send(peer.from, Kind::Bye, peer.ids, peer.last_ping, &[]);
        }
    }
}

struct Guest {
    host: SocketAddrV4,
    ids: Ids,
    accepted: bool,
    last_reply: Instant,
    send_after: Instant,
    heartbeat: u64,
    pending_ping: Option<(u64, Instant)>,
    number: u64,
    samples: [f32; SAMPLES],
    filled: usize,
}

impl Guest {
    fn new(host: SocketAddrV4) -> io::Result<Self> {
        let now = Instant::now();
        Ok(Self {
            host,
            ids: Ids {
                guest: fresh_nonce()?,
                host: ZERO_NONCE,
            },
            accepted: false,
            last_reply: now,
            send_after: now,
            heartbeat: 0,
            pending_ping: None,
            number: 0,
            samples: [0.0; SAMPLES],
            filled: 0,
        })
    }

    fn restart(&mut self, net: &Network<'_>, reason: &str) -> io::Result<()> {
        net.bridge.set_transmit(false);
        *self = Self::new(self.host)?;
        net.shared.rtt_us.store(0, Ordering::Relaxed);
        net.wait_for_peer(reason);
        Ok(())
    }
}

impl Worker for Guest {
    fn receive(
        &mut self,
        net: &Network<'_>,
        from: SocketAddrV4,
        packet: Packet<'_>,
        now: Instant,
    ) -> io::Result<()> {
        if from != self.host || packet.ids.guest != self.ids.guest {
            return Ok(());
        }
        if packet.kind == Kind::Challenge && !self.accepted {
            if self.ids.host == ZERO_NONCE || self.ids.host == packet.ids.host {
                self.ids = packet.ids;
                self.send_after = now;
                net.shared.set_phase(Phase::Pairing);
            }
            return Ok(());
        }
        if packet.ids != self.ids {
            return Ok(());
        }
        match packet.kind {
            Kind::Accepted if !self.accepted => {
                self.accepted = true;
                self.last_reply = now;
                self.send_after = now;
                net.bridge.set_transmit(true);
                net.connected();
            }
            Kind::Pong if self.accepted => {
                if let Some((number, sent)) = self.pending_ping {
                    if number == packet.number {
                        self.pending_ping = None;
                        self.last_reply = now;
                        let elapsed = now.duration_since(sent).as_micros();
                        net.shared
                            .rtt_us
                            .store(elapsed.clamp(1, u32::MAX as u128) as u32, Ordering::Relaxed);
                    }
                }
            }
            Kind::Bye if self.accepted => self.restart(net, "host ended the connection")?,
            _ => {}
        }
        Ok(())
    }

    fn tick(&mut self, net: &Network<'_>, now: Instant) -> io::Result<()> {
        if now.duration_since(self.last_reply) >= TIMEOUT {
            self.restart(net, "host timed out")?;
        }
        if now >= self.send_after {
            let kind = match (self.accepted, self.ids.host == ZERO_NONCE) {
                (true, _) => {
                    self.heartbeat += 1;
                    self.pending_ping = Some((self.heartbeat, now));
                    Kind::Ping
                }
                (false, true) => Kind::Hello,
                (false, false) => Kind::Ready,
            };
            self.send_after = now + PING_EVERY;
            net.send(self.host, kind, self.ids, self.heartbeat, &[])?;
        }
        // The audio device drives pacing. Never send a backlog that accumulated before pairing.
        for _ in 0..4 {
            let read = net.bridge.pop_sent(&mut self.samples[self.filled..]);
            if !self.accepted {
                if read == 0 {
                    break;
                }
                continue;
            }
            self.filled += read;
            if self.filled < SAMPLES {
                break;
            }
            net.send(self.host, Kind::Audio, self.ids, self.number, &self.samples)?;
            self.number += 1;
            self.filled = 0;
        }
        Ok(())
    }

    fn shutdown(&self, net: &Network<'_>) {
        if self.accepted {
            let _ = net.send(self.host, Kind::Bye, self.ids, self.heartbeat + 1, &[]);
        }
    }
}

struct Block {
    number: u64,
    samples: [f32; SAMPLES],
}

struct Jitter {
    next: u64,
    slots: [Option<Block>; WINDOW],
    stored: usize,
    wait_started: Option<Instant>,
    last_frame: [f32; 2],
    concealed: bool,
    ratio_error: f64,
    accumulated: f64,
}

impl Jitter {
    fn new() -> Self {
        Self {
            next: 0,
            slots: std::array::from_fn(|_| None),
            stored: 0,
            wait_started: None,
            last_frame: [0.0; 2],
            concealed: false,
            ratio_error: 0.0,
            accumulated: 0.0,
        }
    }

    fn reset(&mut self, next: u64) {
        *self = Self::new();
        self.next = next;
    }

    fn insert(&mut self, packet: &Packet<'_>, now: Instant, net: &Network<'_>) -> bool {
        if packet.number == u64::MAX {
            return false;
        }
        let Some(ahead) = packet.number.checked_sub(self.next) else {
            return false;
        };
        if ahead >= WINDOW as u64 {
            net.shared
                .lost_packets
                .fetch_add(ahead - self.stored as u64, Ordering::Relaxed);
            self.reset(packet.number);
            net.bridge.flush_received();
        }
        let slot = &mut self.slots[(packet.number % WINDOW as u64) as usize];
        if slot.is_some() {
            return false;
        }
        let mut samples = [0.0; SAMPLES];
        for (out, src) in samples.iter_mut().zip(packet.audio.chunks_exact(2)) {
            *out = f32::from(i16::from_be_bytes([src[0], src[1]])) * (1.0 / 32_768.0);
        }
        *slot = Some(Block {
            number: packet.number,
            samples,
        });
        self.stored += 1;
        self.wait_started.get_or_insert(now);
        true
    }

    fn drain(&mut self, net: &Network<'_>, now: Instant) {
        let target_frames = net.bridge.target_frames();
        for _ in 0..4 {
            let output_frames = net.bridge.received_samples() / 2;
            if output_frames >= target_frames || self.stored == 0 {
                break;
            }
            let slot = (self.next % WINDOW as u64) as usize;
            let queued = self.slots[slot]
                .as_ref()
                .is_some_and(|b| b.number == self.next);
            if !queued
                && self
                    .wait_started
                    .is_none_or(|at| now.duration_since(at) < REORDER_WAIT)
            {
                break;
            }
            let mut samples = [0.0; SAMPLES];
            if let Some(block) = self.slots[slot].as_ref() {
                samples.copy_from_slice(&block.samples);
            }
            // When a packet is missing, ease the last valid frame to zero. Resume
            // gradually from zero on the next valid packet.
            const FADE: usize = 48;
            if !queued || self.concealed {
                for (i, pair) in samples.chunks_exact_mut(2).take(FADE).enumerate() {
                    let gain = (i + 1) as f32 / FADE as f32;
                    if queued {
                        pair[0] *= gain;
                        pair[1] *= gain;
                    } else {
                        pair[0] = self.last_frame[0] * (1.0 - gain);
                        pair[1] = self.last_frame[1] * (1.0 - gain);
                    }
                }
            }
            let frames = self.frames_for(output_frames, target_frames);
            let mut adjusted = [0.0; SAMPLES + 2];
            let output = if frames == FRAMES {
                &samples[..]
            } else {
                adapt_frames(&samples, &mut adjusted[..frames * 2]);
                &adjusted[..frames * 2]
            };
            if !net.bridge.push_received(output) {
                break;
            }
            self.last_frame = [samples[SAMPLES - 2], samples[SAMPLES - 1]];
            self.concealed = !queued;
            if queued {
                self.slots[slot] = None;
                self.stored -= 1;
            } else {
                net.shared.lost_packets.fetch_add(1, Ordering::Relaxed);
            }
            self.next += 1;
            self.wait_started = (self.stored > 0).then_some(now);
        }
    }

    /// Host output consumes at its own device clock. Trim or add occasional frames
    /// to keep the FIFO near its target on independently clocked audio devices.
    fn frames_for(&mut self, output_frames: usize, target_frames: usize) -> usize {
        let available = (output_frames + self.stored * FRAMES) as f64;
        let target = (target_frames + FRAMES / 2) as f64;
        self.ratio_error += (available - target - self.ratio_error) * 0.02;
        self.accumulated += (-self.ratio_error * 0.000003).clamp(-0.002, 0.002) * FRAMES as f64;
        if self.accumulated >= 1.0 {
            self.accumulated -= 1.0;
            FRAMES + 1
        } else if self.accumulated <= -1.0 {
            self.accumulated += 1.0;
            FRAMES - 1
        } else {
            FRAMES
        }
    }
}

fn adapt_frames(input: &[f32; SAMPLES], output: &mut [f32]) {
    let scale = (FRAMES - 1) as f32 / (output.len() / 2 - 1) as f32;
    for (frame, pair) in output.chunks_exact_mut(2).enumerate() {
        let position = frame as f32 * scale;
        let left = position.floor() as usize;
        let right = (left + 1).min(FRAMES - 1);
        let fraction = position - left as f32;
        for channel in 0..2 {
            let from = input[2 * left + channel];
            pair[channel] = from + (input[2 * right + channel] - from) * fraction;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lan_mix::ReceiveBuffer;

    fn local() -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)
    }

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(4);
        while !ready() {
            assert!(Instant::now() < until, "LAN test condition timed out");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn input_signal() -> [f32; SAMPLES] {
        let mut result = [0.0; SAMPLES];
        for pair in result.chunks_exact_mut(2) {
            pair.copy_from_slice(&[0.35, -0.55]);
        }
        result
    }

    fn observed_audio(guest: &AudioBridge, host: &AudioBridge, host_report: &Session) -> Duration {
        let signal = input_signal();
        let start = Instant::now();
        let mut next = start;
        while start.elapsed() < Duration::from_secs(1) {
            guest.tap_guest(&signal);
            let mut output = [0.0; SAMPLES];
            host.mix_received(&mut output);
            if let Some(pair) = output.chunks_exact(2).find(|frame| frame[0] > 0.20) {
                assert!(pair[1] < -0.30, "stereo channel identity was lost");
                let elapsed = start.elapsed();
                eprintln!(
                    "LAN loopback first sample above 0.20: {} ms; host queue {} ms",
                    elapsed.as_millis(),
                    host_report.status().buffered_ms
                );
                assert!(
                    elapsed < Duration::from_millis(500),
                    "loopback transport stalled"
                );
                return elapsed;
            }
            next += Duration::from_millis(5);
            thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        panic!("host never played the guest's stereo feed");
    }

    #[test]
    fn accepts_only_exact_authenticated_packet_lengths_and_audio() {
        let ids = Ids {
            guest: [1; 16],
            host: [2; 16],
        };
        let key = [3; 16];
        let mut bytes = [0; MAX_PACKET];
        let audio = input_signal();
        let size = Packet::write(&mut bytes, &key, Kind::Audio, ids, 123, &audio);
        let read = Packet::read(&bytes[..size], &key).unwrap();
        assert_eq!(read.kind, Kind::Audio);
        assert_eq!(read.ids, ids);
        assert_eq!(read.number, 123);
        let left = i16::from_be_bytes(read.audio[..2].try_into().unwrap());
        assert!((f32::from(left) / 32_768.0 - audio[0]).abs() < 0.0001);
        assert!(Packet::read(&bytes[..size - 1], &key).is_none());
        assert!(Packet::read(&bytes[..size], &[4; 16]).is_none());
        bytes[HEADER] ^= 1;
        assert!(Packet::read(&bytes[..size], &key).is_none());
        assert!(parse_code("not a key").is_err());
        assert!(validate_ip(Ipv4Addr::UNSPECIFIED).is_err());
        assert!(validate_ip(Ipv4Addr::new(203, 0, 113, 1)).is_err());
    }

    #[test]
    fn clock_correction_is_bounded_and_preserves_the_ends_of_stereo_blocks() {
        let target = AudioBridge::new(Role::Host).target_frames();
        assert_eq!(target, FRAMES * 4);
        let mut clock = Jitter::new();
        let lower: usize = (0..1000).map(|_| clock.frames_for(0, target)).sum();
        assert!(
            lower > 1000 * FRAMES,
            "input shortage should slow sample consumption"
        );
        assert!(lower <= 1000 * FRAMES + 480);
        let mut clock = Jitter::new();
        let higher: usize = (0..1000)
            .map(|_| clock.frames_for(target * 2, target))
            .sum();
        assert!(
            higher < 1000 * FRAMES,
            "excess input should speed sample consumption"
        );
        assert!(higher >= 1000 * FRAMES - 480);

        let mut input = [0.0; SAMPLES];
        input[..2].copy_from_slice(&[0.2, -0.9]);
        input[SAMPLES - 2..].copy_from_slice(&[0.6, -0.4]);
        for frames in [FRAMES - 1, FRAMES + 1] {
            let mut output = vec![0.0; frames * 2];
            adapt_frames(&input, &mut output);
            assert_eq!(&output[..2], &input[..2]);
            assert!((output[frames * 2 - 2] - input[SAMPLES - 2]).abs() < 0.0001);
            assert!((output[frames * 2 - 1] - input[SAMPLES - 1]).abs() < 0.0001);
        }
    }

    #[test]
    fn udp_pairs_one_guest_plays_stereo_and_accepts_a_new_guest_after_end() {
        let host_port = AudioBridge::new(Role::Host);
        let host = Session::host(local(), Arc::clone(&host_port)).unwrap();
        let code = host.pairing_code().unwrap();
        assert_eq!(host.status().phase, Phase::Waiting);
        assert_eq!(host_port.received_samples(), 0);
        let mut wrong = code.as_bytes().to_vec();
        wrong[0] = if wrong[0] == b'a' { b'b' } else { b'a' };
        let wrong = String::from_utf8(wrong).unwrap();
        let wrong_guest = Session::guest(
            Some(Ipv4Addr::LOCALHOST),
            host.local_addr(),
            &wrong,
            AudioBridge::new(Role::Guest),
        )
        .unwrap();
        wait_until(|| host.status().unverified_hello);
        assert_eq!(wrong_guest.status().phase, Phase::Waiting);
        assert_eq!(host.status().phase, Phase::Waiting);
        drop(wrong_guest);
        let guest_port = AudioBridge::new(Role::Guest);
        let guest = Session::guest(None, host.local_addr(), code, Arc::clone(&guest_port)).unwrap();
        assert_eq!(*guest.local_addr().ip(), Ipv4Addr::LOCALHOST);
        wait_until(|| {
            host.status().phase == Phase::Connected && guest.status().phase == Phase::Connected
        });
        wait_until(|| guest.status().round_trip_ms.is_some());
        assert!(guest.status().previously_connected);
        assert!(!host.status().unverified_hello);
        let second =
            Session::guest(None, host.local_addr(), code, AudioBridge::new(Role::Guest)).unwrap();
        thread::sleep(Duration::from_millis(120));
        assert_eq!(second.status().phase, Phase::Waiting);

        observed_audio(&guest_port, &host_port, &host);
        drop(guest);
        drop(second);
        wait_until(|| host.status().phase == Phase::Waiting);
        let mut output = [0.0; SAMPLES];
        host_port.mix_received(&mut output);
        host_port.mix_received(&mut output);
        assert_eq!(host_port.received_samples(), 0);

        let replacement_port = AudioBridge::new(Role::Guest);
        let replacement =
            Session::guest(None, host.local_addr(), code, Arc::clone(&replacement_port)).unwrap();
        wait_until(|| {
            host.status().phase == Phase::Connected
                && replacement.status().phase == Phase::Connected
        });
        observed_audio(&replacement_port, &host_port, &host);
    }

    #[test]
    fn an_interrupted_udp_path_recovers_without_restarting_either_session() {
        let host_port = AudioBridge::new(Role::Host);
        let host = Session::host(local(), Arc::clone(&host_port)).unwrap();
        let relay = UdpSocket::bind(local()).unwrap();
        relay
            .set_read_timeout(Some(Duration::from_millis(5)))
            .unwrap();
        let SocketAddr::V4(relay_addr) = relay.local_addr().unwrap() else {
            unreachable!()
        };
        let forward = Arc::new(AtomicBool::new(true));
        let stop = Arc::new(AtomicBool::new(false));
        let relay_stop = Arc::clone(&stop);
        let relay_forward = Arc::clone(&forward);
        let host_addr = SocketAddr::V4(host.local_addr());
        let guest_port = AudioBridge::new(Role::Guest);
        let guest = Session::guest(
            None,
            relay_addr,
            host.pairing_code().unwrap(),
            Arc::clone(&guest_port),
        )
        .unwrap();
        let guest_addr = SocketAddr::V4(guest.local_addr());
        struct RelayGuard {
            stop: Arc<AtomicBool>,
            join: Option<JoinHandle<()>>,
        }
        impl Drop for RelayGuard {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                self.join.take().unwrap().join().unwrap();
            }
        }
        let relay_join = thread::spawn(move || {
            let mut buffer = [0; MAX_PACKET];
            while !relay_stop.load(Ordering::Relaxed) {
                if let Ok((len, from)) = relay.recv_from(&mut buffer) {
                    if relay_forward.load(Ordering::Relaxed) {
                        let to = if from == host_addr {
                            guest_addr
                        } else {
                            host_addr
                        };
                        relay.send_to(&buffer[..len], to).unwrap();
                    }
                }
            }
        });
        let _guard = RelayGuard {
            stop,
            join: Some(relay_join),
        };

        wait_until(|| {
            host.status().phase == Phase::Connected && guest.status().phase == Phase::Connected
        });
        observed_audio(&guest_port, &host_port, &host);
        forward.store(false, Ordering::Relaxed);
        wait_until(|| {
            host.status().phase == Phase::Waiting && guest.status().phase == Phase::Waiting
        });
        assert!(host.status().previously_connected && guest.status().previously_connected);
        assert_eq!(guest.status().round_trip_ms, None);
        let mut output = [0.0; SAMPLES];
        host_port.mix_received(&mut output);
        output.fill(0.0);
        host_port.mix_received(&mut output);
        assert!(output.iter().all(|sample| *sample == 0.0));
        forward.store(true, Ordering::Relaxed);
        wait_until(|| {
            host.status().phase == Phase::Connected && guest.status().phase == Phase::Connected
        });
        observed_audio(&guest_port, &host_port, &host);
    }

    #[test]
    fn jitter_reorders_and_bounds_queued_packets() {
        let bridge = AudioBridge::new(Role::Host);
        let shared = Shared::new();
        let net = Network {
            socket: UdpSocket::bind(local()).unwrap(),
            key: [9; 16],
            bridge: &bridge,
            shared: &shared,
            role: Role::Host,
        };
        let mut jitter = Jitter::new();
        let mut bytes = [0; MAX_PACKET];
        let ids = Ids {
            guest: [1; 16],
            host: [2; 16],
        };
        let now = Instant::now();
        let mut insert = |jitter: &mut Jitter, number: u64, constant: f32| {
            let len = Packet::write(
                &mut bytes,
                &net.key,
                Kind::Audio,
                ids,
                number,
                &[constant; SAMPLES],
            );
            let packet = Packet::read(&bytes[..len], &net.key).unwrap();
            jitter.insert(&packet, now, &net)
        };
        assert!(insert(&mut jitter, 1, 0.40));
        assert!(!insert(&mut jitter, 1, 0.90));
        jitter.drain(&net, now);
        assert_eq!(bridge.received_samples(), 0);
        assert!(insert(&mut jitter, 0, 0.20));
        assert!(insert(&mut jitter, 2, 0.60));
        jitter.drain(&net, now);
        for (index, expected) in [0.20, 0.40, 0.60].into_iter().enumerate() {
            let mut out = [0.0; SAMPLES];
            bridge.mix_received(&mut out);
            let last = out[SAMPLES - 2];
            assert!((last - expected).abs() < 0.02, "packet {index}: {last}");
        }
        assert!(!insert(&mut jitter, 2, 0.75));
        assert!(insert(&mut jitter, (WINDOW + 100) as u64, 0.20));
        assert_eq!(jitter.stored, 1);
        assert_eq!(bridge.received_samples(), 0);
        assert!(shared.status().lost_packets > 0);
    }

    #[test]
    fn extra_buffering_covers_a_short_burst_gap_and_keeps_stereo() {
        fn play(buffer: ReceiveBuffer) -> (Option<u64>, Vec<u64>) {
            let bridge = AudioBridge::with_buffer(Role::Host, buffer);
            let shared = Shared::new();
            let net = Network {
                socket: UdpSocket::bind(local()).unwrap(),
                key: [9; 16],
                bridge: &bridge,
                shared: &shared,
                role: Role::Host,
            };
            let mut jitter = Jitter::new();
            let mut bytes = [0; MAX_PACKET];
            let ids = Ids {
                guest: [1; 16],
                host: [2; 16],
            };
            let signal = input_signal();
            let start = Instant::now();
            let mut first_audio = None;
            let mut dry_callbacks = Vec::new();

            for elapsed_ms in 0..=140 {
                let now = start + Duration::from_millis(elapsed_ms);
                for number in 0..=28 {
                    let delay_ms = match number {
                        2 => 7,
                        13..=17 => 18,
                        _ => 0,
                    };
                    if number * 5 + 2 + delay_ms != elapsed_ms {
                        continue;
                    }
                    let len =
                        Packet::write(&mut bytes, &net.key, Kind::Audio, ids, number, &signal);
                    let packet = Packet::read(&bytes[..len], &net.key).unwrap();
                    assert!(jitter.insert(&packet, now, &net));
                }
                jitter.drain(&net, now);
                if elapsed_ms % 10 == 0 {
                    // Measure the remote strip over an uninterrupted local signal.
                    let mut output = [0.25; SAMPLES * 2];
                    bridge.mix_received(&mut output);
                    let [left, right] = output[output.len() - 2..] else {
                        unreachable!()
                    };
                    if left > 0.50 {
                        assert!(right < -0.20);
                        first_audio.get_or_insert(elapsed_ms);
                    } else if first_audio.is_some() {
                        dry_callbacks.push(elapsed_ms);
                    }
                }
            }
            assert_eq!(shared.status().lost_packets, 0);
            (first_audio, dry_callbacks)
        }

        let (balanced_start, balanced_dry) = play(ReceiveBuffer::Balanced);
        let (extra_start, extra_dry) = play(ReceiveBuffer::ExtraBuffering);
        assert!(
            balanced_start < extra_start,
            "extra buffering should add startup delay: {balanced_start:?} → {extra_start:?}"
        );
        assert!(
            balanced_dry.contains(&80),
            "fixture should underrun balanced buffering: {balanced_dry:?}"
        );
        assert!(
            extra_dry.is_empty(),
            "extra buffering went dry: {extra_dry:?}"
        );
    }
}
