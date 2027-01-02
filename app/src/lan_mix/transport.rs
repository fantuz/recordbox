//! Authenticated, one-way stereo PCM for an explicitly started wired LAN session.
//! The socket worker owns framing, packet ordering and rate correction. It exchanges
//! interleaved stereo with the callback through the bounded audio bridge.
//!
//! RBM2: 2 ms packets of 24-bit PCM. The host resamples the guest's stream onto its own
//! device clock through the band-limited kernel (`sinc`), steering the rate within
//! ±1000 ppm, and keeps only as much audio queued as the link and both audio devices
//! have shown they need, plus the margin of the host's receive buffer choice.

use super::{bridge::AudioBridge, ReceiveBuffer, Role, PACKET_FRAMES};
use hmac::{Hmac, KeyInit, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"RBM2";
const HEADER: usize = 4 + 1 + 16 + 16 + 8;
const TAG: usize = 32;
const RATE: usize = 48_000; // Fixed for the RBM2 wire format.
/// 2 ms per packet, so a guest callback's audio leaves as soon as the callback has run.
const FRAMES: usize = PACKET_FRAMES;
const SAMPLES: usize = FRAMES * 2;
/// 24-bit big-endian PCM: no dither needed for a program feed.
const SAMPLE_BYTES: usize = 3;
const FULL_SCALE: f64 = 8_388_608.0;
const MAX_PACKET: usize = HEADER + SAMPLES * SAMPLE_BYTES + TAG;
const _: () = assert!(MAX_PACKET < 1200);
/// 64 ms of reordering.
const WINDOW: usize = 32;
const PING_EVERY: Duration = Duration::from_millis(100);
const TIMEOUT: Duration = Duration::from_millis(650);
const REORDER_WAIT: Duration = Duration::from_millis(3);
/// Decoded guest audio waiting to be read onto the host's clock (85 ms), with the history the
/// band-limited kernel needs on each side of a read.
const FIFO_FRAMES: usize = 4_096;
const REACH: usize = crate::sinc::HALF + 2;
/// The rate steering stays within ±1000 ppm: well beyond two working sound cards' drift and
/// far below an audible pitch change.
const MAX_CORRECTION: f64 = 1e-3;
/// Proportional and integral steering, per frame of level error: 1 ms of excess audio asks
/// for 480 ppm, and the integral removes a constant drift's offset, critically damped.
const KP: f64 = 1.0e-5;
const KI: f64 = 1.2e-6;
/// Two cascaded low-passes on the level error. Callbacks and packets make the level a
/// sawtooth; what passes would phase-modulate the read position (sidebands on a high tone).
const LEVEL_SMOOTHING_S: f64 = 0.2;
/// The adaptive target, in frames of audio queued for the host callback plus audio waiting
/// to be read: two packets (one may still be on its way when the callback runs) and the
/// kernel's reach, plus half the host's longest callback; at most 64 ms.
const FLOOR_FRAMES: f64 = (2 * FRAMES + REACH) as f64;
const MAX_TARGET: f64 = 3_072.0;
const ADAPT_EVERY: Duration = Duration::from_millis(250);
/// The target falls by at most 0.5 ms per step (2 ms a second) and rises by 2 ms for each
/// host callback that ran dry in the step, up to 16 ms (or by the margin, if larger).
const MAX_FALL: f64 = 24.0;
const MIN_RISE: f64 = 96.0;
const MAX_RISE_STEPS: u32 = 8;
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
    /// The version character of another LAN Mix wire format that reached this side (`1` for
    /// RBM1), so the user can tell both computers to run the same release (#307).
    pub(crate) other_version: Option<u8>,
    /// PCM frames already queued at the host. This excludes device latency.
    pub(crate) buffered_ms: u32,
    /// What the host aims to keep queued: the adaptive target (host only, else zero).
    pub(crate) target_ms: u32,
    /// How much faster than its own clock the host reads the guest's audio (host only).
    pub(crate) correction_ppm: i32,
    pub(crate) lost_packets: u64,
    pub(crate) round_trip_ms: Option<u32>,
}

struct Shared {
    stop: AtomicBool,
    phase: AtomicU8,
    previously_connected: AtomicBool,
    unverified_hello: AtomicBool,
    route_unavailable: AtomicBool,
    // Zero means no other version seen.
    other_version: AtomicU8,
    buffered_ms: AtomicU32,
    target_ms: AtomicU32,
    correction_ppm: AtomicI32,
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
            other_version: AtomicU8::new(0),
            buffered_ms: AtomicU32::new(0),
            target_ms: AtomicU32::new(0),
            correction_ppm: AtomicI32::new(0),
            lost_packets: AtomicU64::new(0),
            rtt_us: AtomicU32::new(0),
        }
    }

    fn set_phase(&self, phase: Phase) {
        if self.phase.swap(phase as u8, Ordering::AcqRel) != phase as u8 {
            self.phase_changed();
        }
    }

    /// The other-version hint belongs to the wait it was seen in (#315): a datagram from
    /// before a session, or one that arrived during it, says nothing after a later drop.
    fn phase_changed(&self) {
        self.other_version.store(0, Ordering::Relaxed);
    }

    /// Record another LAN Mix wire format's datagram (#307), only while waiting for a peer.
    fn saw_other_version(&self, version: u8) {
        if self.phase.load(Ordering::Acquire) == Phase::Waiting as u8 {
            self.other_version.store(version, Ordering::Relaxed);
        }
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
            other_version: match self.other_version.load(Ordering::Relaxed) {
                0 => None,
                version => Some(version),
            },
            buffered_ms: self.buffered_ms.load(Ordering::Relaxed),
            target_ms: self.target_ms.load(Ordering::Relaxed),
            correction_ppm: self.correction_ppm.load(Ordering::Relaxed),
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
        // The worker reads without blocking and waits for the next datagram itself
        // (`Network::run`).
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
                // Windows sleeps in 15.6 ms steps unless the process asks for 1 ms, which
                // would turn the guest's 1 ms send cadence into bursts the host must buffer.
                #[cfg(windows)]
                let _timer = TimerPeriod::request();
                // Short waits must end on time: macOS otherwise coalesces them (a 1 ms poll
                // overran enough on a CI runner to starve the host's strip). Same policy as
                // the controller workers, below the audio thread.
                crate::live_env::raise_control_priority();
                crate::sinc::warm();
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
                    let result = network.run(Host::new(bridge.receive_buffer()));
                    bridge.flush_received();
                    result
                };
                state.buffered_ms.store(0, Ordering::Relaxed);
                state.target_ms.store(0, Ordering::Relaxed);
                state.correction_ppm.store(0, Ordering::Relaxed);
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
        // The worker owns the socket and closes it after its wait (at most 10 ms). Unparking
        // ends a Windows wait early.
        // Dropping the join handle never holds up the UI or an audio device change.
    }
}

/// Wait until the socket has a datagram or `wait` has passed. `poll` keeps millisecond
/// timeouts and wakes as a datagram lands; a socket receive timeout (`SO_RCVTIMEO`) is
/// rounded to the kernel's timer tick on Linux (8 ms measured), and Windows can add 500 ms.
#[cfg(unix)]
fn wait_readable(socket: &UdpSocket, wait: Duration) {
    use std::os::fd::AsRawFd;
    let mut fd = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = wait.as_millis().clamp(1, 1_000) as libc::c_int;
    // SAFETY: one valid pollfd for a socket this worker owns, for the length of the call.
    unsafe { libc::poll(&mut fd, 1, ms) };
}

/// Windows: the worker holds a 1 ms system timer for the session (`TimerPeriod`).
#[cfg(not(unix))]
fn wait_readable(_: &UdpSocket, wait: Duration) {
    thread::park_timeout(wait);
}

/// A 1 ms system timer for the life of a session (Windows; released on drop).
#[cfg(windows)]
struct TimerPeriod(bool);

#[cfg(windows)]
impl TimerPeriod {
    fn request() -> Self {
        use windows_sys::Win32::Media::{timeBeginPeriod, TIMERR_NOERROR};
        // SAFETY: the WinMM call takes a period in milliseconds and no pointers.
        Self(unsafe { timeBeginPeriod(1) } == TIMERR_NOERROR)
    }
}

#[cfg(windows)]
impl Drop for TimerPeriod {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: releases the one successful request this guard owns.
            unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
        }
    }
}

fn encode_sample(sample: f32) -> [u8; SAMPLE_BYTES] {
    let value = if sample.is_finite() {
        (f64::from(sample) * FULL_SCALE)
            .round()
            .clamp(-FULL_SCALE, FULL_SCALE - 1.0) as i32
    } else {
        0
    };
    let bytes = value.to_be_bytes();
    [bytes[1], bytes[2], bytes[3]]
}

fn decode_sample(bytes: &[u8]) -> f32 {
    // Shift the 24 bits to the top and back to extend the sign.
    let value = i32::from_be_bytes([bytes[0], bytes[1], bytes[2], 0]) >> 8;
    (f64::from(value) / FULL_SCALE) as f32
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

/// The version character of a datagram in another LAN Mix wire format, if it is one (#307).
/// Every format so far starts with `RBM` and a version character; only a printable one is
/// ever shown to the user.
fn foreign_version(input: &[u8]) -> Option<u8> {
    match input {
        [b'R', b'B', b'M', version, ..]
            if *version != MAGIC[3] && version.is_ascii_alphanumeric() =>
        {
            Some(*version)
        }
        _ => None,
    }
}

/// The local message for a peer that speaks another LAN Mix wire format.
pub(crate) fn other_version_hint(version: u8) -> String {
    format!(
        "The other computer runs a different LAN Mix version (RBM{}). Update both to the same \
         Recordbox release.",
        char::from(version)
    )
}

impl<'a> Packet<'a> {
    fn read(input: &'a [u8], key: &Key) -> Option<Self> {
        if input.len() < HEADER + TAG || &input[..4] != MAGIC {
            return None;
        }
        let kind = Kind::decode(input[4])?;
        let end = HEADER
            + if kind == Kind::Audio {
                SAMPLES * SAMPLE_BYTES
            } else {
                0
            };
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
        let end = HEADER + samples.len() * SAMPLE_BYTES;
        for (sample, bytes) in samples
            .iter()
            .zip(out[HEADER..end].chunks_exact_mut(SAMPLE_BYTES))
        {
            bytes.copy_from_slice(&encode_sample(*sample));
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
        let previous = self
            .shared
            .phase
            .swap(Phase::Waiting as u8, Ordering::AcqRel);
        if previous != Phase::Waiting as u8 {
            self.shared.phase_changed();
        }
        if previous == Phase::Connected as u8 {
            crate::applog::info(format!(
                "LAN Mix {:?}: {reason}; waiting for the peer",
                self.role
            ));
        }
    }

    fn run(&self, mut peer: impl Worker) -> io::Result<()> {
        let mut input = [0; MAX_PACKET + 1];
        while !self.shared.stop.load(Ordering::Acquire) {
            // Handle every datagram that has landed, then let the peer queue audio, send
            // and keep time. A busy interface is bounded per wake.
            for _ in 0..64 {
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
                        } else if let Some(version) = foreign_version(&input[..len]) {
                            // Another LAN Mix wire format (#307): a future release, as no
                            // released version differs yet. A local hint only, while waiting:
                            // no reply, and nothing about this session goes back. A host never
                            // answers such a datagram, so only the host side shows it.
                            self.shared.saw_other_version(version);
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
            // Sleep until the next datagram lands, or 1 ms while connected (10 ms otherwise)
            // to pace the guest's sending, heartbeats and timeouts.
            let connected = self.shared.phase.load(Ordering::Relaxed) == Phase::Connected as u8;
            wait_readable(
                &self.socket,
                Duration::from_millis(if connected { 1 } else { 10 }),
            );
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
    fn new(buffer: ReceiveBuffer) -> Self {
        Host {
            pending: None,
            connected: None,
            jitter: Jitter::new(buffer),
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
            if self.jitter.playout.adapt(net.bridge, now) {
                let target_ms = (self.jitter.playout.target * 1000.0 / RATE as f64).round();
                net.shared
                    .target_ms
                    .store(target_ms as u32, Ordering::Relaxed);
            }
            let ppm = ((self.jitter.playout.step - 1.0) * 1e6).round() as i32;
            net.shared.correction_ppm.store(ppm, Ordering::Relaxed);
            let buffered = self.jitter.playout.level(net.bridge);
            let buffered_ms = (buffered * 1000.0 / RATE as f64).round() as u32;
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
        // One callback of up to 4096 frames leaves in this tick.
        for _ in 0..48 {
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
    playout: Playout,
}

impl Jitter {
    fn new(buffer: ReceiveBuffer) -> Self {
        Self {
            next: 0,
            slots: std::array::from_fn(|_| None),
            stored: 0,
            wait_started: None,
            last_frame: [0.0; 2],
            concealed: false,
            playout: Playout::new(buffer),
        }
    }

    /// Start a new run of packet numbers. The playout keeps what it has learned about the
    /// link (its target and the drift steering) for a quick rejoin.
    fn reset(&mut self, next: u64) {
        self.next = next;
        self.slots = std::array::from_fn(|_| None);
        self.stored = 0;
        self.wait_started = None;
        self.last_frame = [0.0; 2];
        self.concealed = false;
        self.playout.restart();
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
        for (out, src) in samples
            .iter_mut()
            .zip(packet.audio.chunks_exact(SAMPLE_BYTES))
        {
            *out = decode_sample(src);
        }
        *slot = Some(Block {
            number: packet.number,
            samples,
        });
        self.stored += 1;
        self.wait_started.get_or_insert(now);
        true
    }

    /// Move every packet that is due into the playout stage, in order, then read what can be
    /// read onto the host's clock.
    fn drain(&mut self, net: &Network<'_>, now: Instant) {
        for _ in 0..WINDOW {
            if self.stored == 0 || !self.playout.has_room() {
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
            self.playout.push(&samples);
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
        self.playout.produce(net.bridge);
    }
}

/// The guest's stream, read onto the host's device clock.
///
/// Decoded frames wait in a ring with the band-limited kernel's history. Each output frame
/// is read through `sinc` at a fractional position that advances by `step` source frames:
/// 1.0 plus a correction of at most ±1000 ppm, steered so the audio queued for the host
/// callback plus the audio waiting here stays at `target`. The step changes smoothly, so
/// a drifting clock costs neither a jump nor a dull block.
struct Playout {
    fifo: Box<[[f32; 2]]>,
    /// Frames written since the stream began (absolute).
    written: u64,
    /// The next output frame's source position (absolute, fractional).
    read: f64,
    step: f64,
    /// Level error after the first and second low-pass, and its integral (frames,
    /// frame·seconds).
    smoothing: f64,
    error: f64,
    integral: f64,
    /// Frames to keep queued plus waiting: the callback's floor plus `extra`, learned from
    /// the link.
    target: f64,
    extra: f64,
    margin: f64,
    last_adapt: Option<Instant>,
    underruns: u32,
}

impl Playout {
    fn new(buffer: ReceiveBuffer) -> Self {
        Self {
            fifo: vec![[0.0; 2]; FIFO_FRAMES].into_boxed_slice(),
            written: 0,
            read: 0.0,
            step: 1.0,
            smoothing: 0.0,
            error: 0.0,
            integral: 0.0,
            // Start safely above the need; a steady link brings it down within seconds.
            target: (buffer.start_frames() + REACH) as f64,
            extra: 2.0 * buffer.margin_frames() as f64,
            margin: buffer.margin_frames() as f64,
            last_adapt: None,
            underruns: 0,
        }
    }

    /// A new stream: forget its frames, keep the learned target and drift steering.
    fn restart(&mut self) {
        self.written = 0;
        self.read = 0.0;
        self.smoothing = 0.0;
        self.error = 0.0;
    }

    fn pending(&self) -> f64 {
        (self.written as f64 - self.read).max(0.0)
    }

    /// Audio queued for the host callback plus audio waiting here, in frames.
    fn level(&self, bridge: &AudioBridge) -> f64 {
        (bridge.received_samples() / 2) as f64 + self.pending()
    }

    /// Whether one more packet fits without overwriting history a read may still use.
    fn has_room(&self) -> bool {
        let oldest = (self.read.floor() as u64).saturating_sub(REACH as u64);
        self.written + FRAMES as u64 - oldest <= FIFO_FRAMES as u64
    }

    fn push(&mut self, block: &[f32; SAMPLES]) {
        for pair in block.chunks_exact(2) {
            self.fifo[(self.written % FIFO_FRAMES as u64) as usize] = [pair[0], pair[1]];
            self.written += 1;
        }
    }

    /// The lowest target that can play: two packets, the kernel's reach and half the host's
    /// longest callback (the level falls by a whole callback, then refills).
    fn floor(bridge: &AudioBridge) -> f64 {
        (FLOOR_FRAMES + bridge.callback_frames() as f64 / 2.0).min(MAX_TARGET)
    }

    fn retarget(&mut self, bridge: &AudioBridge) {
        self.target = (Self::floor(bridge) + self.extra).min(MAX_TARGET);
    }

    /// Read what can be read onto the host's clock and queue it for the callback. Before the
    /// strip plays, keep only the newest audio the start needs, but queue all of it: the
    /// callback then never depends on this worker waking between its periods.
    fn produce(&mut self, bridge: &AudioBridge) {
        const CHUNK: usize = 64;
        self.retarget(bridge);
        let playing = bridge.is_playing();
        if !playing {
            bridge.set_prime_samples(self.prime_samples());
            // While the host's strip waits for its callback, keep only the newest audio it
            // needs, so it starts at the target delay and packets never back up into a reset.
            let start = self
                .target
                .max((bridge.priming_samples() / 2 + REACH) as f64);
            let queued = (bridge.received_samples() / 2) as f64;
            let keep = (start + FRAMES as f64 - queued).max((REACH + FRAMES) as f64);
            if self.pending() > keep {
                self.read = self.written as f64 - keep;
            }
        }
        let level = self.level(bridge);
        let mut out = [0.0f32; CHUNK * 2];
        let mut produced = 0;
        loop {
            let mut read = self.read;
            let mut frames = 0;
            while frames < CHUNK && read + REACH as f64 <= self.written as f64 {
                let fifo = &self.fifo;
                let (left, right) =
                    crate::sinc::Read::new(self.written as usize, read, self.step, RATE as u32)
                        .frames(|i| {
                            let frame = fifo[i % FIFO_FRAMES];
                            (frame[0], frame[1])
                        });
                out[2 * frames] = left;
                out[2 * frames + 1] = right;
                read += self.step;
                frames += 1;
            }
            if frames == 0 || !bridge.push_received(&out[..2 * frames]) {
                break;
            }
            self.read = read;
            produced += frames;
        }
        if playing {
            self.steer(level, produced);
        }
    }

    /// Steer the step from the level error: proportional plus integral, with the integral
    /// held while the correction is at its limit.
    fn steer(&mut self, level: f64, frames: usize) {
        if frames == 0 {
            return;
        }
        let dt = frames as f64 / RATE as f64;
        let a = (dt / LEVEL_SMOOTHING_S).min(1.0);
        self.smoothing += (level - self.target - self.smoothing) * a;
        self.error += (self.smoothing - self.error) * a;
        let free = KP * self.error + KI * (self.integral + self.error * dt);
        if free.abs() < MAX_CORRECTION {
            self.integral += self.error * dt;
        }
        let correction = KP * self.error + KI * self.integral;
        self.step = 1.0 + correction.clamp(-MAX_CORRECTION, MAX_CORRECTION);
    }

    /// The worker's start threshold for the strip, in samples.
    fn prime_samples(&self) -> usize {
        (self.target - REACH as f64).max(FRAMES as f64) as usize * 2
    }

    /// Every 250 ms: lower the target by the spare audio every host callback found above the
    /// margin, less what the level still has to give back to reach the target; raise it after
    /// a callback ran dry. Returns whether it ran.
    fn adapt(&mut self, bridge: &AudioBridge, now: Instant) -> bool {
        if self
            .last_adapt
            .is_some_and(|at| now.duration_since(at) < ADAPT_EVERY)
        {
            return false;
        }
        self.last_adapt = Some(now);
        let underruns = bridge.underruns();
        let low = bridge.take_low_water();
        if underruns != self.underruns {
            // One step per callback that ran dry in the window: wakeups coarser than the
            // buffer need several, and one step per 250 ms would leave seconds of dropouts.
            let dry = underruns.wrapping_sub(self.underruns).min(MAX_RISE_STEPS);
            self.underruns = underruns;
            self.extra += self.margin.max(MIN_RISE * f64::from(dry));
        } else if let Some(low) = low {
            let spare = (low / 2) as f64 - self.margin - self.error.max(0.0);
            if spare > 0.0 {
                self.extra -= spare.min(MAX_FALL);
            }
        }
        self.extra = self.extra.clamp(0.0, MAX_TARGET);
        self.retarget(bridge);
        bridge.set_prime_samples(self.prime_samples());
        true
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
        // 5 ms device callbacks on both sides, in real time.
        let signal: [f32; 480] = std::array::from_fn(|i| if i % 2 == 0 { 0.35 } else { -0.55 });
        let start = Instant::now();
        let mut next = start;
        while start.elapsed() < Duration::from_secs(1) {
            guest.tap_guest(&signal);
            let mut output = [0.0; 480];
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
        assert!((decode_sample(&read.audio[..SAMPLE_BYTES]) - audio[0]).abs() < 1e-6);
        assert!(Packet::read(&bytes[..size - 1], &key).is_none());
        assert!(Packet::read(&bytes[..size], &[4; 16]).is_none());
        bytes[HEADER] ^= 1;
        assert!(Packet::read(&bytes[..size], &key).is_none());
        assert!(parse_code("not a key").is_err());
        assert!(validate_ip(Ipv4Addr::UNSPECIFIED).is_err());
        assert!(validate_ip(Ipv4Addr::new(203, 0, 113, 1)).is_err());
    }

    #[test]
    fn packets_carry_24_bit_pcm_in_2_ms_within_one_mtu() {
        assert_eq!(FRAMES * 1000 / RATE, 2);
        assert!(MAX_PACKET < 1200, "{MAX_PACKET} bytes");
        let key = [5; 16];
        let ids = Ids {
            guest: [1; 16],
            host: [2; 16],
        };
        let mut block = [0.0; SAMPLES];
        for (i, sample) in block.iter_mut().enumerate() {
            *sample = ((i as f32 * 0.731).sin() * 0.999_9) * if i % 2 == 0 { 1.0 } else { -1.0 };
        }
        block[0] = 1.0;
        block[1] = -1.0;
        block[2] = f32::NAN;
        let mut bytes = [0; MAX_PACKET];
        let size = Packet::write(&mut bytes, &key, Kind::Audio, ids, 7, &block);
        assert_eq!(size, MAX_PACKET);
        let read = Packet::read(&bytes[..size], &key).unwrap();
        let decoded: Vec<f32> = read
            .audio
            .chunks_exact(SAMPLE_BYTES)
            .map(decode_sample)
            .collect();
        // Full scale stays within range, silence replaces a non-finite sample.
        assert!(decoded[0] < 1.0 && decoded[0] > 0.999_999);
        assert_eq!(decoded[1], -1.0);
        assert_eq!(decoded[2], 0.0);
        let worst = block[3..]
            .iter()
            .zip(&decoded[3..])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        // Half a 24-bit step, plus f32 rounding: 16-bit PCM was 128 times coarser.
        assert!(worst <= 0.6 / FULL_SCALE as f32, "worst error {worst:e}");
    }

    #[test]
    fn drift_steering_is_bounded_and_points_the_right_way() {
        let mut playout = Playout::new(ReceiveBuffer::Balanced);
        for _ in 0..10_000 {
            playout.steer(playout.target + 10_000.0, FRAMES);
        }
        assert!(
            (playout.step - (1.0 + MAX_CORRECTION)).abs() < 1e-12,
            "{}",
            playout.step
        );
        for _ in 0..20_000 {
            playout.steer(0.0, FRAMES);
        }
        assert!(
            (playout.step - (1.0 - MAX_CORRECTION)).abs() < 1e-12,
            "{}",
            playout.step
        );
        let mut playout = Playout::new(ReceiveBuffer::Balanced);
        playout.steer(playout.target, FRAMES);
        assert_eq!(
            playout.step, 1.0,
            "on target, the samples are read as they are"
        );
    }

    #[test]
    fn the_buffer_target_falls_on_a_steady_link_and_rises_after_a_dry_callback() {
        let bridge = AudioBridge::with_buffer(Role::Host, ReceiveBuffer::LowLatency);
        let mut playout = Playout::new(ReceiveBuffer::LowLatency);
        let mut now = Instant::now();
        assert!(bridge.push_received(&[0.1; 2 * 400]));
        let mut out = [0.0; 2 * 96];
        // Spare audio the level still owes the target is not spare: no fall yet. The start
        // keeps two margins above the 2 ms callback's floor.
        playout.error = 1_000.0;
        bridge.mix_received(&mut out);
        assert!(bridge.push_received(&[0.1; 2 * 96]));
        assert!(playout.adapt(&bridge, now));
        let start = playout.target;
        assert_eq!(start, Playout::floor(&bridge) + 2.0 * 48.0);
        playout.error = 0.0;
        // Every 2 ms host callback finds about 6 ms more than the 1 ms margin: the target
        // comes down by at most 0.5 ms per step, and never below what the callback needs.
        for _ in 0..40 {
            bridge.mix_received(&mut out);
            assert!(bridge.push_received(&[0.1; 2 * 96]));
            now += ADAPT_EVERY;
            assert!(playout.adapt(&bridge, now));
            assert!(!playout.adapt(&bridge, now), "one step per 250 ms");
        }
        assert!(playout.target < start, "{} -> {}", start, playout.target);
        assert_eq!(playout.target, FLOOR_FRAMES + 48.0);
        let before = playout.target;
        // A callback that runs dry raises the target by at least 2 ms at once.
        let mut long = [0.0; 2 * 2048];
        bridge.mix_received(&mut long);
        now += ADAPT_EVERY;
        playout.adapt(&bridge, now);
        assert!(
            playout.target >= before + MIN_RISE - 1e-9,
            "{before} -> {}",
            playout.target
        );
        // That long callback also raised the floor and the strip's start threshold.
        assert!(playout.target >= Playout::floor(&bridge) + MIN_RISE);
        assert!(
            bridge.priming_samples() >= 3_900,
            "{}",
            bridge.priming_samples()
        );
        assert_eq!(
            playout.prime_samples(),
            ((playout.target - REACH as f64) as usize) * 2
        );
    }

    #[test]
    fn several_dry_callbacks_in_one_window_raise_the_buffer_further() {
        let bridge = AudioBridge::with_buffer(Role::Host, ReceiveBuffer::LowLatency);
        let mut playout = Playout::new(ReceiveBuffer::LowLatency);
        let now = Instant::now();
        let before = playout.extra;
        // Four times: the strip starts on a whole callback, then the next one finds nothing.
        let mut out = [0.0; 2 * 1024];
        for _ in 0..4 {
            assert!(bridge.push_received(&[0.1; 2 * 1024]));
            bridge.mix_received(&mut out);
            bridge.mix_received(&mut out);
        }
        assert_eq!(bridge.underruns(), 4);
        assert!(playout.adapt(&bridge, now));
        assert!(
            playout.extra >= before + 4.0 * MIN_RISE,
            "{before} -> {}",
            playout.extra
        );
    }

    /// A datagram shaped like a hello of another wire format: `RBM` and another version byte.
    fn foreign_hello(version: u8) -> Vec<u8> {
        let mut hello = vec![0; HEADER + TAG];
        hello[..3].copy_from_slice(b"RBM");
        hello[3] = version;
        hello[4] = Kind::Hello as u8;
        hello
    }

    #[test]
    fn a_host_reports_another_lan_mix_version_and_never_answers_it() {
        let host = Session::host(local(), AudioBridge::new(Role::Host)).unwrap();
        let stranger = UdpSocket::bind(local()).unwrap();
        stranger
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        stranger
            .send_to(&foreign_hello(b'1'), host.local_addr())
            .unwrap();
        wait_until(|| host.status().other_version == Some(b'1'));
        let status = host.status();
        assert_eq!(status.phase, Phase::Waiting);
        // Not an authentication failure: the pairing code hint would send the user the wrong way.
        assert!(!status.unverified_hello);
        let mut reply = [0; MAX_PACKET + 1];
        assert!(
            stranger.recv_from(&mut reply).is_err(),
            "the host answered a datagram of another LAN Mix version"
        );
        assert_eq!(
            other_version_hint(b'1'),
            "The other computer runs a different LAN Mix version (RBM1). Update both to the same \
             Recordbox release."
        );
    }

    #[test]
    fn a_guest_facing_a_host_of_another_version_keeps_waiting_without_a_hint() {
        // A host never answers a datagram it cannot authenticate, and a hello in another wire
        // format is one, so a guest never hears from a host of another version (#315). Only
        // the host side can show the hint.
        let old_host = UdpSocket::bind(local()).unwrap();
        old_host
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let host_addr = match old_host.local_addr().unwrap() {
            SocketAddr::V4(address) => address,
            SocketAddr::V6(_) => unreachable!("bound to IPv4"),
        };
        let code = "00".repeat(16);
        let guest = Session::guest(None, host_addr, &code, AudioBridge::new(Role::Guest)).unwrap();
        let mut hello = [0; MAX_PACKET + 1];
        let (len, _) = old_host.recv_from(&mut hello).unwrap();
        assert_eq!(&hello[..4], MAGIC, "the guest sends its own format's hello");
        assert!(len > 4);
        thread::sleep(Duration::from_millis(150));
        let status = guest.status();
        assert_eq!(status.phase, Phase::Waiting);
        assert_eq!(status.other_version, None);
    }

    #[test]
    fn the_other_version_hint_is_kept_only_while_waiting() {
        // #315: a stray datagram of another version during a session must not leave a hint
        // that shows up after a later drop, and a hint from before the session must not either.
        let host_port = AudioBridge::new(Role::Host);
        let host = Session::host(local(), Arc::clone(&host_port)).unwrap();
        let code = host.pairing_code().unwrap().to_string();
        let stranger = UdpSocket::bind(local()).unwrap();
        stranger
            .send_to(&foreign_hello(b'1'), host.local_addr())
            .unwrap();
        wait_until(|| host.status().other_version == Some(b'1'));
        let guest = Session::guest(
            None,
            host.local_addr(),
            &code,
            AudioBridge::new(Role::Guest),
        )
        .unwrap();
        wait_until(|| host.status().phase == Phase::Connected);
        assert_eq!(
            host.status().other_version,
            None,
            "cleared when the phase changes"
        );
        // During the session the host ignores another version's datagram for the hint.
        stranger
            .send_to(&foreign_hello(b'3'), host.local_addr())
            .unwrap();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(host.status().other_version, None);
        drop(guest);
        wait_until(|| host.status().phase == Phase::Waiting);
        assert_eq!(
            host.status().other_version,
            None,
            "no stale hint after the drop"
        );
        // Waiting again, a new datagram of another version is reported as before.
        stranger
            .send_to(&foreign_hello(b'4'), host.local_addr())
            .unwrap();
        wait_until(|| host.status().other_version == Some(b'4'));
    }

    #[test]
    fn only_our_own_magic_or_another_rbm_version_counts() {
        assert_eq!(foreign_version(&foreign_hello(b'1')), Some(b'1'));
        assert_eq!(foreign_version(b"RBM3"), Some(b'3'));
        // Our own format is not "another version", even when its authentication fails.
        assert_eq!(foreign_version(&foreign_hello(MAGIC[3])), None);
        assert_eq!(foreign_version(b"RBM"), None);
        assert_eq!(foreign_version(b"RBX1 hello"), None);
        // Only a printable version character is ever shown to the user.
        assert_eq!(foreign_version(b"RBM\x00"), None);
        assert_eq!(foreign_version(b"RBM\n"), None);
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

    /// The strongest component of `signal` more than 100 Hz from `tone_hz`, relative to the
    /// tone, in dB (Blackman-Harris window over the whole signal).
    fn strongest_spur_db(signal: &[f32], tone_hz: f64) -> f64 {
        use rustfft::{num_complex::Complex, FftPlanner};
        let n = signal.len();
        let window = |i: usize| {
            let x = 2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64;
            0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos()
        };
        let mut bins: Vec<Complex<f64>> = signal
            .iter()
            .enumerate()
            .map(|(i, &v)| Complex::new(f64::from(v) * window(i), 0.0))
            .collect();
        FftPlanner::new().plan_fft_forward(n).process(&mut bins);
        let hz = RATE as f64 / n as f64;
        let level = |bin: &Complex<f64>| bin.norm();
        let (mut tone, mut spur) = (0.0f64, 0.0f64);
        for (k, bin) in bins.iter().enumerate().take(n / 2).skip(1) {
            let f = k as f64 * hz;
            if (f - tone_hz).abs() <= 100.0 {
                tone = tone.max(level(bin));
            } else if f >= 20.0 {
                spur = spur.max(level(bin));
            }
        }
        20.0 * (spur.max(1e-12) / tone).log10()
    }

    /// A 15 kHz tone from a guest whose clock runs 500 ppm slow against the host's: the
    /// host's drift correction must not add audible components (#301, review of #303).
    #[test]
    fn a_drifting_host_keeps_a_high_tone_clean() {
        const PERIOD: usize = 256;
        const TONE: f64 = 15_000.0;
        let bridge = AudioBridge::new(Role::Host);
        let shared = Shared::new();
        let net = Network {
            socket: UdpSocket::bind(local()).unwrap(),
            key: [7; 16],
            bridge: &bridge,
            shared: &shared,
            role: Role::Host,
        };
        let ids = Ids {
            guest: [3; 16],
            host: [4; 16],
        };
        crate::sinc::warm();
        let mut jitter = Jitter::new(ReceiveBuffer::Balanced);
        let mut bytes = [0; MAX_PACKET];
        let (mut phase, mut owed, mut number) = (0.0f64, 0.0f64, 0u64);
        let mut captured = Vec::new();
        for _ in 0..(RATE * 4 / PERIOD) {
            owed += PERIOD as f64 * (1.0 - 500e-6);
            while owed >= FRAMES as f64 {
                owed -= FRAMES as f64;
                let mut block = [0.0; SAMPLES];
                for pair in block.chunks_exact_mut(2) {
                    pair[0] = (0.5 * phase.sin()) as f32;
                    pair[1] = (0.5 * phase.cos()) as f32;
                    phase += 2.0 * std::f64::consts::PI * TONE / RATE as f64;
                }
                let len = Packet::write(&mut bytes, &net.key, Kind::Audio, ids, number, &block);
                let packet = Packet::read(&bytes[..len], &net.key).unwrap();
                assert!(jitter.insert(&packet, Instant::now(), &net));
                number += 1;
            }
            jitter.drain(&net, Instant::now());
            let mut out = [0.0; PERIOD * 2];
            bridge.mix_received(&mut out);
            captured.extend(out.chunks_exact(2).map(|frame| frame[0]));
        }
        let last = &captured[captured.len() - 65_536..];
        let silent = last
            .windows(64)
            .filter(|w| w.iter().all(|v| *v == 0.0))
            .count();
        assert_eq!(silent, 0, "the drifting stream underran");
        let spur = strongest_spur_db(last, TONE);
        eprintln!("15 kHz tone under 500 ppm drift: strongest spur {spur:.1} dB");
        assert!(
            spur < -70.0,
            "drift correction added a component at {spur:.1} dB"
        );
    }

    /// The adaptive buffer on a steady link, without threads: each 5.3 ms the host callback
    /// takes 256 frames, then the guest's 256 frames arrive as 2 ms packets.
    #[test]
    fn a_steady_link_settles_without_underruns_and_steers_toward_the_target() {
        const PERIOD: usize = 256;
        crate::sinc::warm();
        for buffer in [ReceiveBuffer::LowLatency, ReceiveBuffer::Balanced] {
            let bridge = AudioBridge::with_buffer(Role::Host, buffer);
            let shared = Shared::new();
            let net = Network {
                socket: UdpSocket::bind(local()).unwrap(),
                key: [5; 16],
                bridge: &bridge,
                shared: &shared,
                role: Role::Host,
            };
            let ids = Ids {
                guest: [1; 16],
                host: [2; 16],
            };
            let mut jitter = Jitter::new(buffer);
            let mut bytes = [0; MAX_PACKET];
            let (mut owed, mut number) = (0, 0u64);
            let start = Instant::now();
            let steps = RATE * 6 / PERIOD;
            let mut late_underruns = 0;
            for step in 0..steps {
                let now = start + Duration::from_micros((step * PERIOD * 1_000_000 / RATE) as u64);
                let queued = bridge.received_samples() / 2;
                let before = bridge.underruns();
                bridge.mix_received(&mut [0.0; PERIOD * 2]);
                let dry = bridge.underruns() != before;
                owed += PERIOD;
                while owed >= FRAMES {
                    owed -= FRAMES;
                    let len = Packet::write(
                        &mut bytes,
                        &net.key,
                        Kind::Audio,
                        ids,
                        number,
                        &[0.1; SAMPLES],
                    );
                    let packet = Packet::read(&bytes[..len], &net.key).unwrap();
                    assert!(jitter.insert(&packet, now, &net));
                    number += 1;
                    jitter.drain(&net, now);
                }
                jitter.playout.adapt(&bridge, now);
                let playout = &jitter.playout;
                if dry || step < 12 || step % (RATE / 2 / PERIOD) == 0 {
                    eprintln!(
                        "  {buffer:?} step {step}: {}queued {queued}, level {:.0}, pending {:.0}, \
                         target {:.0}, error {:.1}, step {:+.0} ppm, playing {}",
                        if dry { "DRY: " } else { "" },
                        playout.level(&bridge),
                        playout.pending(),
                        playout.target,
                        playout.error,
                        (playout.step - 1.0) * 1e6,
                        bridge.is_playing()
                    );
                }
                if dry && step > RATE / PERIOD {
                    late_underruns += 1;
                }
            }
            let playout = &jitter.playout;
            let level = playout.level(&bridge);
            assert_eq!(
                late_underruns, 0,
                "{buffer:?} ran dry after the first second"
            );
            assert!(
                (level - playout.target).abs() < 2.0 * PERIOD as f64,
                "{buffer:?} level {level:.0} against target {:.0}",
                playout.target
            );
            assert!(
                playout.target <= Playout::floor(&bridge) + 4.0 * buffer.margin_frames() as f64
            );
        }
    }

    /// Wakeups coarser than the buffer (a macOS CI runner coalesced 1 ms waits): packets
    /// arrive in bursts every fourth 5.3 ms host callback, and the worker runs only then. The
    /// buffer must climb to cover the gaps within the first second, not one step per 250 ms.
    #[test]
    fn the_buffer_climbs_quickly_when_packets_arrive_in_long_bursts() {
        const PERIOD: usize = 256;
        crate::sinc::warm();
        let bridge = AudioBridge::with_buffer(Role::Host, ReceiveBuffer::LowLatency);
        let shared = Shared::new();
        let net = Network {
            socket: UdpSocket::bind(local()).unwrap(),
            key: [6; 16],
            bridge: &bridge,
            shared: &shared,
            role: Role::Host,
        };
        let ids = Ids {
            guest: [1; 16],
            host: [2; 16],
        };
        let mut jitter = Jitter::new(ReceiveBuffer::LowLatency);
        let mut bytes = [0; MAX_PACKET];
        let (mut owed, mut number) = (0, 0u64);
        let start = Instant::now();
        let mut late_underruns = 0;
        for step in 0..RATE * 4 / PERIOD {
            let now = start + Duration::from_micros((step * PERIOD * 1_000_000 / RATE) as u64);
            let before = bridge.underruns();
            bridge.mix_received(&mut [0.0; PERIOD * 2]);
            if bridge.underruns() != before && step > RATE / PERIOD {
                late_underruns += 1;
            }
            owed += PERIOD;
            if step % 4 == 3 {
                // The burst: every whole packet owed, then one worker pass.
                while owed >= FRAMES {
                    owed -= FRAMES;
                    let len = Packet::write(
                        &mut bytes,
                        &net.key,
                        Kind::Audio,
                        ids,
                        number,
                        &[0.1; SAMPLES],
                    );
                    let packet = Packet::read(&bytes[..len], &net.key).unwrap();
                    assert!(jitter.insert(&packet, now, &net));
                    number += 1;
                }
                jitter.drain(&net, now);
                jitter.playout.adapt(&bridge, now);
            }
        }
        assert_eq!(
            late_underruns,
            0,
            "the strip ran dry after the first second ({} underruns in all)",
            bridge.underruns()
        );
    }

    /// A click `click_delay` heard, and what the host's strip went through on the way.
    struct Click {
        ms: f64,
        /// The host's status when the click was heard.
        status: Status,
        /// Clicks sent before the one heard: 0 unless the strip dropped one.
        lost: usize,
        /// Host underruns from the first click to the one heard.
        underruns: u32,
        /// Missing packets from the first click to the one heard.
        missing: u64,
        /// Guest frames queued at the host before the callback that played the click.
        queued: usize,
    }

    /// The steady-state delay of a click from the guest's master to the host's mix over UDP
    /// on loopback, with both "devices" running 256-frame callbacks in real time.
    ///
    /// A machine short of CPU can make the host's strip run dry, and the strip restarts from
    /// the newest audio, so a click can be dropped (a macOS CI runner, #331). A click is
    /// therefore sent every half second, for two seconds, until one is heard. Clicks alternate
    /// in polarity, so a click heard more than half a second late is not taken for the next.
    /// The first `withheld` clicks are never sent, as if the strip had dropped them.
    fn click_delay(buffer: ReceiveBuffer, withheld: usize) -> Click {
        const PERIOD: usize = 256;
        const CLICK: usize = 8;
        const SPACING: usize = RATE / 2;
        let host_port = AudioBridge::with_buffer(Role::Host, buffer);
        let host = Session::host(local(), Arc::clone(&host_port)).unwrap();
        let guest_port = AudioBridge::new(Role::Guest);
        let guest = Session::guest(
            None,
            host.local_addr(),
            host.pairing_code().unwrap(),
            Arc::clone(&guest_port),
        )
        .unwrap();
        wait_until(|| {
            host.status().phase == Phase::Connected && guest.status().phase == Phase::Connected
        });
        let period = Duration::from_secs_f64(PERIOD as f64 / RATE as f64);
        // Long enough for the adaptive buffer to settle.
        let first_click = RATE * 7 / 2;
        let deadline = first_click + 2 * RATE;
        // The click (index, polarity) a frame belongs to, if any.
        let click_at = |frame: usize| {
            let since = frame
                .checked_sub(first_click)
                .filter(|_| frame < deadline)?;
            let k = since / SPACING;
            (since % SPACING < CLICK && k >= withheld)
                .then_some((k, if k % 2 == 0 { 0.9 } else { -0.9 }))
        };
        let start = Instant::now();
        let (mut underruns_at_first, mut missing_at_first) = (0, 0);
        let mut found = None;
        let mut step = 0;
        while step * PERIOD < deadline && found.is_none() {
            let first = step * PERIOD;
            let mut block = [0.0f32; PERIOD * 2];
            for (i, pair) in block.chunks_exact_mut(2).enumerate() {
                if let Some((_, level)) = click_at(first + i) {
                    pair.copy_from_slice(&[level, level]);
                }
            }
            if first <= first_click && first_click < first + PERIOD {
                underruns_at_first = host_port.underruns();
                missing_at_first = host.status().lost_packets;
            }
            guest_port.tap_guest(&block);
            let mut out = [0.0; PERIOD * 2];
            let queued = host_port.received_samples() / 2;
            let underruns = host_port.underruns();
            host_port.mix_received(&mut out);
            let dry = host_port.underruns() != underruns;
            let sends = (first..first + PERIOD)
                .any(|f| click_at(f).is_some_and(|_| (f - first_click) % SPACING == 0));
            if dry || sends || step % (RATE / 2 / PERIOD) == 0 {
                let status = host.status();
                eprintln!(
                    "  {buffer:?} at {:.3} s: {}{}queued {queued} frames before the callback, \
                     buffered {} ms, target {} ms, correction {} ppm, {} underruns",
                    first as f64 / RATE as f64,
                    if dry { "DRY: " } else { "" },
                    if sends { "CLICK SENT: " } else { "" },
                    status.buffered_ms,
                    status.target_ms,
                    status.correction_ppm,
                    host_port.underruns()
                );
            }
            if first + PERIOD > first_click {
                let heard = out
                    .chunks_exact(2)
                    .enumerate()
                    .skip(first_click.saturating_sub(first))
                    .find(|(_, f)| f[0].abs() > 0.45);
                if let Some((i, frame)) = heard {
                    let heard = first + i;
                    let positive = frame[0] > 0.0;
                    // The latest click sent by then, or the one before it if the polarity says so.
                    let mut k = heard.saturating_sub(first_click) / SPACING;
                    if (k % 2 == 0) != positive {
                        k = k
                            .checked_sub(1)
                            .expect("a negative click before the first one");
                    }
                    let status = host.status();
                    found = Some(Click {
                        ms: (heard - (first_click + k * SPACING)) as f64 * 1000.0 / RATE as f64,
                        lost: k,
                        underruns: host_port.underruns() - underruns_at_first,
                        missing: status.lost_packets - missing_at_first,
                        queued,
                        status,
                    });
                }
            }
            step += 1;
            let due = start + period * step as u32;
            thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        found.unwrap_or_else(|| {
            let status = host.status();
            panic!(
                "{buffer:?}: none of the {} clicks sent from {:.1} s reached the host's mix by \
                 {:.1} s; {} host underruns since the first click ({} in all), {} missing \
                 packets, {} frames queued at the end, buffered {} ms, target {} ms",
                (deadline - first_click).div_ceil(SPACING),
                first_click as f64 / RATE as f64,
                deadline as f64 / RATE as f64,
                host_port.underruns() - underruns_at_first,
                host_port.underruns(),
                status.lost_packets - missing_at_first,
                host_port.received_samples() / 2,
                status.buffered_ms,
                status.target_ms
            )
        })
    }

    #[test]
    fn steady_state_delay_of_a_click_over_udp_loopback() {
        // One session at a time: two would share the machine's cores with each other.
        for buffer in [ReceiveBuffer::LowLatency, ReceiveBuffer::Balanced] {
            let click = click_delay(buffer, 0);
            let (ms, status) = (click.ms, &click.status);
            let context = format!(
                "{} underruns and {} missing packets since the first click, {} clicks lost, \
                 {} frames queued before the callback that played it",
                click.underruns, click.missing, click.lost, click.queued
            );
            eprintln!(
                "LAN steady-state click delay ({buffer:?}): {ms:.2} ms (buffered {} ms, \
                 target {} ms, {} missing packets in all; {context})",
                status.buffered_ms, status.target_ms, status.lost_packets
            );
            // Only a strip that ran dry, or lost a packet, may drop a click.
            assert!(
                click.lost == 0 || click.underruns > 0 || click.missing > 0,
                "{buffer:?}: a click vanished without an underrun or a missing packet ({context})"
            );
            // The click passes through nothing but the audio queued at the host, a 2 ms packet
            // and part of a 5.3 ms callback, however far a busy machine made the buffer grow
            // (a macOS CI runner grew it to about 38 ms; a quiet Linux machine stays near 8 ms).
            let queued = f64::from(status.buffered_ms.max(status.target_ms));
            assert!(
                ms < queued + 12.0,
                "{buffer:?} steady-state delay {ms:.2} ms with {queued} ms queued ({context})"
            );
            // Within the largest buffer (64 ms), a packet and a callback.
            assert!(
                ms < 80.0,
                "{buffer:?} steady-state delay {ms:.2} ms ({context})"
            );
        }
    }

    /// A click the strip dropped (#331), here the first one never sent: the next click, half a
    /// second later and of the other polarity, is measured with the same bounds, instead of the
    /// test ending with "the click never reached the host's mix".
    #[test]
    fn a_dropped_click_is_measured_from_the_next_one() {
        let click = click_delay(ReceiveBuffer::Balanced, 1);
        let status = &click.status;
        assert_eq!(click.lost, 1, "measured from the second click");
        let queued = f64::from(status.buffered_ms.max(status.target_ms));
        assert!(
            click.ms < queued + 12.0 && click.ms < 80.0,
            "delay {:.2} ms with {queued} ms queued; {} underruns",
            click.ms,
            click.underruns
        );
    }

    #[test]
    fn jitter_reorders_and_bounds_queued_packets() {
        crate::sinc::warm();
        let bridge = AudioBridge::new(Role::Host);
        let shared = Shared::new();
        let net = Network {
            socket: UdpSocket::bind(local()).unwrap(),
            key: [9; 16],
            bridge: &bridge,
            shared: &shared,
            role: Role::Host,
        };
        let mut jitter = Jitter::new(ReceiveBuffer::LowLatency);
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
        assert_eq!(bridge.received_samples(), 0, "packet 0 is still awaited");
        assert!(insert(&mut jitter, 0, 0.20));
        for (number, constant) in [(3, 0.80), (2, 0.60), (4, 0.10)] {
            assert!(insert(&mut jitter, number, constant));
        }
        jitter.drain(&net, now);
        // Before the strip plays, the host keeps only the newest audio its target needs: the
        // start of this burst is dropped. The rest comes back exactly as sent and in order.
        let queued = bridge.received_samples() / 2;
        let skipped = jitter.playout.read as usize - queued;
        assert!(skipped < FRAMES, "dropped {skipped} frames");
        let sent = [0.20, 0.40, 0.60, 0.80, 0.10];
        let expected = |frame: usize| sent[(skipped + frame) / FRAMES];
        // The first callback fades the strip in over 96 frames.
        let mut first = [0.0; SAMPLES * 2];
        bridge.mix_received(&mut first);
        for frame in FRAMES..2 * FRAMES {
            for channel in 0..2 {
                let got = first[2 * frame + channel];
                assert!((got - expected(frame)).abs() < 1e-6, "frame {frame}: {got}");
            }
        }
        let mut out = [0.0; SAMPLES];
        jitter.drain(&net, now);
        bridge.mix_received(&mut out);
        for frame in 0..FRAMES {
            let got = out[2 * frame];
            assert!(
                (got - expected(2 * FRAMES + frame)).abs() < 1e-6,
                "frame {frame}: {got}"
            );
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
            crate::sinc::warm();
            let bridge = AudioBridge::with_buffer(Role::Host, buffer);
            let shared = Shared::new();
            let net = Network {
                socket: UdpSocket::bind(local()).unwrap(),
                key: [9; 16],
                bridge: &bridge,
                shared: &shared,
                role: Role::Host,
            };
            let mut jitter = Jitter::new(buffer);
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
                for number in 0..=70u64 {
                    let due = number * 2 + 2;
                    let arrives = match number {
                        // One packet 3 ms late, behind its successor.
                        5 => due + 3,
                        // An 18 ms stall: the held packets then arrive together, in order.
                        32..=40 => 84,
                        _ => due,
                    };
                    if arrives != elapsed_ms {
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
                    let mut output = [0.25; 960];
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
            balanced_dry.iter().any(|at| (70..=90).contains(at)),
            "fixture should underrun balanced buffering: {balanced_dry:?}"
        );
        assert!(
            extra_dry.is_empty(),
            "extra buffering went dry: {extra_dry:?}"
        );
    }
}
