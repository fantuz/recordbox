//! WASAPI exclusive-mode output (#61).
//!
//! CPAL 0.18 opens WASAPI outputs only in shared mode, through the Windows audio engine and its
//! own fixed buffering. With **Preferences > Audio > Exclusive mode**, Recordbox asks the
//! selected WASAPI endpoint for exclusive, event-driven access instead, at the chosen sample
//! rate and buffer size. When the endpoint refuses (another application holds it, Windows
//! forbids exclusive use, or it offers no PCM format Recordbox can write), the output opens in
//! shared mode as before and the reason is logged and shown on the Audio page.
//!
//! The endpoint is offered to the rest of the player as a CPAL custom device, so the stream,
//! its callback, the conversion to the device's sample format, MMCSS registration and device
//! loss recovery are the same code as every other output. Only [`Endpoint`] and [`Session`]
//! touch the operating system, and only on Windows (`wasapi`); the render thread, format choice
//! and period arithmetic here are tested with a scripted endpoint on every platform.
//!
//! The render thread is the audio callback's thread. Per period it waits for the device
//! event, takes the device buffer, lets the callback write directly into it and hands it back:
//! no allocation, lock or logging (see [`render_period`]).
//!
//! Low-latency shared output (`low_latency`, #297) runs on the same render thread with a
//! shared `IAudioClient3` session of its own.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpal::{
    BufferSize, Data, DeviceDescription, DeviceDescriptionBuilder, DeviceId, Error, ErrorKind,
    FrameCount, InputCallbackInfo, OutputCallbackInfo, OutputStreamTimestamp, SampleFormat,
    StreamConfig, StreamInstant, SupportedBufferSize, SupportedStreamConfig,
    SupportedStreamConfigRange,
};

pub(crate) mod low_latency;
#[cfg(windows)]
pub(crate) mod wasapi;

/// A PCM layout an exclusive endpoint can be asked for. The callback writes `sample`; the
/// device is told that only the top `valid_bits` of each sample carry signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub(crate) sample: SampleFormat,
    pub(crate) valid_bits: u16,
}

/// Tried in this order. A 24-bit converter in a 32-bit container takes full-scale 32-bit
/// samples (the low byte is ignored), so Recordbox never needs a separate 24-bit writer.
/// Packed 3-byte layouts are not offered: such an endpoint stays in shared mode.
pub(crate) const LAYOUTS: [Layout; 4] = [
    Layout {
        sample: SampleFormat::F32,
        valid_bits: 32,
    },
    Layout {
        sample: SampleFormat::I32,
        valid_bits: 32,
    },
    Layout {
        sample: SampleFormat::I32,
        valid_bits: 24,
    },
    Layout {
        sample: SampleFormat::I16,
        valid_bits: 16,
    },
];

/// Rates offered by Preferences > Audio that are probed in exclusive mode.
const RATES: [u32; 6] = crate::prefs_ext::COMMON_RATES;
/// The largest period offered, about the 2048-frame end of the Audio page's slider at 96 kHz.
const MAX_PERIOD_MS: u32 = 50;
/// Opening an endpoint is quick; a driver that takes longer is treated as unusable.
const OPEN_TIMEOUT: Duration = Duration::from_secs(3);
/// Without a device event for this long the stream is treated as lost and reopened.
const STALL_LIMIT: Duration = Duration::from_secs(2);

/// One hundred nanoseconds (Windows' REFERENCE_TIME) per second.
const HNS_PER_SECOND: i128 = 10_000_000;

/// `frames` at `rate` in 100 ns units, rounded to the nearest unit.
pub(crate) fn frames_to_hns(frames: u32, rate: u32) -> i64 {
    let rate = i128::from(rate.max(1));
    ((i128::from(frames) * HNS_PER_SECOND + rate / 2) / rate) as i64
}

/// A period in 100 ns units as frames at `rate`, rounded to the nearest frame.
pub(crate) fn hns_to_frames(hns: i64, rate: u32) -> u32 {
    let frames = (i128::from(hns.max(0)) * i128::from(rate) + HNS_PER_SECOND / 2) / HNS_PER_SECOND;
    frames.min(i128::from(u32::MAX)) as u32
}

/// The period to ask for: the Audio page's buffer size, never shorter than the endpoint's
/// minimum period; the endpoint's default period for "Device setting".
pub(crate) fn requested_period(
    buffer: BufferSize,
    rate: u32,
    default_hns: i64,
    min_hns: i64,
) -> i64 {
    let floor = min_hns.max(1);
    match buffer {
        BufferSize::Fixed(frames) => frames_to_hns(frames, rate).max(floor),
        BufferSize::Default => default_hns.max(floor),
    }
}

/// After `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`, Windows reports the nearest aligned buffer in
/// frames; this is the period that asks for exactly that buffer.
pub(crate) fn aligned_period(aligned_frames: u32, rate: u32) -> i64 {
    frames_to_hns(aligned_frames, rate)
}

/// The WASAPI results the player treats differently, with the values from the Windows SDK's
/// audioclient.h (`wasapi.rs` checks them against windows-rs at compile time).
pub(crate) mod hresult {
    pub(crate) const DEVICE_INVALIDATED: u32 = 0x8889_0004;
    pub(crate) const UNSUPPORTED_FORMAT: u32 = 0x8889_0008;
    pub(crate) const DEVICE_IN_USE: u32 = 0x8889_000A;
    pub(crate) const EXCLUSIVE_MODE_NOT_ALLOWED: u32 = 0x8889_000E;
    pub(crate) const ENDPOINT_CREATE_FAILED: u32 = 0x8889_000F;
    pub(crate) const BUFDURATION_PERIOD_NOT_EQUAL: u32 = 0x8889_0013;
    pub(crate) const BUFFER_SIZE_NOT_ALIGNED: u32 = 0x8889_0019;
    pub(crate) const INVALID_DEVICE_PERIOD: u32 = 0x8889_0020;
    pub(crate) const RESOURCES_INVALIDATED: u32 = 0x8889_0026;
    pub(crate) const SERVICE_NOT_RUNNING: u32 = 0x8889_0010;
}

/// What exclusive `IsFormatSupported` says about a format. `S_OK` accepts it. A device that
/// was removed, reset or is held by another application, or an audio service that is not
/// running, says nothing about the format: that is an error, which is not remembered, so the
/// format is asked again once the device is back. Anything else refuses the format.
pub(crate) fn format_answer(code: u32) -> Result<bool, Error> {
    use hresult::*;
    match code {
        0 => Ok(true),
        DEVICE_INVALIDATED
        | DEVICE_IN_USE
        | RESOURCES_INVALIDATED
        | ENDPOINT_CREATE_FAILED
        | SERVICE_NOT_RUNNING => Err(failure_for(code)),
        _ => Ok(false),
    }
}

/// What a WASAPI result means for the player: removal, a refusal that falls back to shared
/// mode, or a reset that rebuilds the stream.
pub(crate) fn failure_for(code: u32) -> Error {
    use hresult::*;
    let (kind, why) = match code {
        DEVICE_INVALIDATED => (ErrorKind::DeviceNotAvailable, "the output was disconnected"),
        DEVICE_IN_USE => (
            ErrorKind::DeviceBusy,
            "another application is using the output exclusively",
        ),
        EXCLUSIVE_MODE_NOT_ALLOWED => (
            ErrorKind::PermissionDenied,
            "exclusive use is turned off for this output in Windows Sound settings",
        ),
        UNSUPPORTED_FORMAT => (
            ErrorKind::UnsupportedConfig,
            "the output does not accept this format exclusively",
        ),
        BUFFER_SIZE_NOT_ALIGNED | INVALID_DEVICE_PERIOD | BUFDURATION_PERIOD_NOT_EQUAL => (
            ErrorKind::UnsupportedConfig,
            "the output does not accept this buffer size exclusively",
        ),
        RESOURCES_INVALIDATED | ENDPOINT_CREATE_FAILED => {
            (ErrorKind::StreamInvalidated, "the output was reset")
        }
        _ => (
            ErrorKind::BackendError,
            "WASAPI refused the exclusive stream",
        ),
    };
    Error::with_message(kind, format!("{why} (0x{code:08X})"))
}

/// Speaker positions from the Windows SDK's ksmedia.h (checked in `wasapi.rs`).
pub(crate) mod speaker {
    pub(crate) const FRONT_LEFT: u32 = 0x1;
    pub(crate) const FRONT_RIGHT: u32 = 0x2;
    pub(crate) const FRONT_CENTER: u32 = 0x4;
    pub(crate) const LOW_FREQUENCY: u32 = 0x8;
    pub(crate) const BACK_LEFT: u32 = 0x10;
    pub(crate) const BACK_RIGHT: u32 = 0x20;
    pub(crate) const SIDE_LEFT: u32 = 0x200;
    pub(crate) const SIDE_RIGHT: u32 = 0x400;
}

/// The channel mask for a channel count, as PortAudio's WASAPI host chooses it
/// (`PaWin_DefaultChannelMask`): mono, stereo, 3.0, quad, 5.0, 5.1 and 7.1 surround; any other
/// count passes channels straight through (`KSAUDIO_SPEAKER_DIRECTOUT`). Some drivers refuse an
/// exclusive stereo stream whose mask does not name its speakers.
pub(crate) fn channel_mask(channels: u16) -> u32 {
    use speaker::*;
    let quad = FRONT_LEFT | FRONT_RIGHT | BACK_LEFT | BACK_RIGHT;
    match channels {
        1 => FRONT_CENTER,
        2 => FRONT_LEFT | FRONT_RIGHT,
        3 => FRONT_LEFT | FRONT_CENTER | FRONT_RIGHT,
        4 => quad,
        5 => quad | FRONT_CENTER,
        6 => quad | FRONT_CENTER | LOW_FREQUENCY,
        8 => quad | FRONT_CENTER | LOW_FREQUENCY | SIDE_LEFT | SIDE_RIGHT,
        _ => 0,
    }
}

/// The WAVEFORMATEXTENSIBLE fields for a layout, apart from the format GUID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WaveLayout {
    pub(crate) float: bool,
    pub(crate) container_bits: u16,
    pub(crate) valid_bits: u16,
    pub(crate) block_align: u16,
    pub(crate) bytes_per_second: u32,
    pub(crate) channel_mask: u32,
}

/// `sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX)`, the extension's `cbSize`.
pub(crate) const EXTENSIBLE_EXTRA_BYTES: u16 = 22;

pub(crate) fn wave_layout(layout: Layout, channels: u16, rate: u32) -> Option<WaveLayout> {
    let (float, container_bits) = match layout.sample {
        SampleFormat::F32 => (true, 32u16),
        SampleFormat::I32 => (false, 32),
        SampleFormat::I16 => (false, 16),
        _ => return None,
    };
    if channels == 0 || rate == 0 || layout.valid_bits == 0 || layout.valid_bits > container_bits {
        return None;
    }
    let block_align = channels.checked_mul(container_bits / 8)?;
    Some(WaveLayout {
        float,
        container_bits,
        valid_bits: layout.valid_bits,
        block_align,
        bytes_per_second: rate.checked_mul(u32::from(block_align))?,
        channel_mask: channel_mask(channels),
    })
}

/// What an endpoint accepted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Negotiated {
    pub(crate) layout: Layout,
    pub(crate) channels: u16,
    pub(crate) rate: u32,
    /// Frames per device event: what the callback receives every time.
    pub(crate) period_frames: u32,
    /// The endpoint's stream latency plus one period: from the callback to the converter.
    pub(crate) latency: Duration,
}

/// An output endpoint that can be opened exclusively. Probing runs on the caller's thread;
/// [`Endpoint::open`] runs on the render thread, which then owns the session.
pub(crate) trait Endpoint: Send + Sync + 'static {
    fn supports(&self, layout: Layout, channels: u16, rate: u32) -> Result<bool, Error>;
    /// The endpoint's default and minimum exclusive periods, in 100 ns units.
    fn periods(&self) -> Result<(i64, i64), Error>;
    fn open(
        &self,
        layout: Layout,
        channels: u16,
        rate: u32,
        period_hns: i64,
    ) -> Result<Box<dyn Session>, Error>;
}

/// An open exclusive stream. Every method runs on the render thread and must not allocate.
pub(crate) trait Session {
    fn period_frames(&self) -> u32;
    fn latency(&self) -> Duration;
    fn start(&mut self) -> Result<(), Error>;
    fn stop(&mut self);
    /// Waits for the device to ask for the next period. `Ok(false)` on timeout.
    fn wait(&mut self, timeout: Duration) -> Result<bool, Error>;
    /// How many frames the device takes after an event: the following `buffer` and `submit`
    /// are for that many. An exclusive endpoint always takes one full period; a shared stream
    /// takes what fits in its buffer, at most one period (`low_latency`).
    fn ready_frames(&mut self) -> Result<u32, Error> {
        Ok(self.period_frames())
    }
    /// The period the engine runs at once the stream has started, where the session can tell:
    /// a low-latency shared stream, whose period another application may have set. A session
    /// that answers also takes up to that many frames per event from then on.
    fn running_period(&mut self) -> Option<u32> {
        None
    }
    /// The device's buffer for the next block: `frames × channels` samples, where `frames` is
    /// the last `ready_frames` (one full period before the first event).
    fn buffer(&mut self) -> Result<*mut u8, Error>;
    /// Hands the block to the device. `silent` lets it ignore the buffer's content.
    fn submit(&mut self, silent: bool) -> Result<(), Error>;
}

/// The selected endpoint, as a CPAL device whose streams open exclusively.
#[derive(Clone)]
pub(crate) struct ExclusiveDevice {
    name: String,
    id: DeviceId,
    /// The endpoint's shared-mode channel count and rate: the starting point for Preferences.
    mix: (u16, u32),
    endpoint: Arc<dyn Endpoint>,
    /// What the endpoint answered before. Each answer costs COM objects on the calling
    /// thread, so a device reopened from the Audio page asks once (see `Probes`).
    probes: Arc<parking_lot::Mutex<Probes>>,
}

/// Remembered format and period answers of one endpoint. Cleared when an open is refused for
/// its configuration, so a driver that changed its formats is asked again.
#[derive(Default)]
pub(crate) struct Probes {
    supports: std::collections::HashMap<(usize, u16, u32), bool>,
    periods: Option<(i64, i64)>,
}

// CPAL devices compare and hash by identity, and print as their name.
impl PartialEq for ExclusiveDevice {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for ExclusiveDevice {}

impl std::hash::Hash for ExclusiveDevice {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl std::fmt::Debug for ExclusiveDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExclusiveDevice")
            .field("name", &self.name)
            .field("id", &self.id)
            .field("mix", &self.mix)
            .finish()
    }
}

impl std::fmt::Display for ExclusiveDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

impl ExclusiveDevice {
    pub(crate) fn new(
        name: String,
        id: DeviceId,
        mix: (u16, u32),
        endpoint: Arc<dyn Endpoint>,
    ) -> Self {
        Self::with_probes(name, id, mix, endpoint, Arc::default())
    }

    /// The same, sharing earlier answers for this endpoint.
    pub(crate) fn with_probes(
        name: String,
        id: DeviceId,
        mix: (u16, u32),
        endpoint: Arc<dyn Endpoint>,
        probes: Arc<parking_lot::Mutex<Probes>>,
    ) -> Self {
        Self {
            name,
            id,
            mix,
            endpoint,
            probes,
        }
    }

    fn supports(&self, layout: Layout, channels: u16, rate: u32) -> Result<bool, Error> {
        let index = LAYOUTS
            .iter()
            .position(|known| *known == layout)
            .unwrap_or(usize::MAX);
        if let Some(&known) = self.probes.lock().supports.get(&(index, channels, rate)) {
            return Ok(known);
        }
        let answer = self.endpoint.supports(layout, channels, rate)?;
        self.probes
            .lock()
            .supports
            .insert((index, channels, rate), answer);
        Ok(answer)
    }

    fn periods(&self) -> Result<(i64, i64), Error> {
        if let Some(periods) = self.probes.lock().periods {
            return Ok(periods);
        }
        let periods = self.endpoint.periods()?;
        self.probes.lock().periods = Some(periods);
        Ok(periods)
    }

    /// Any buffer size from the Audio page is accepted: one below the endpoint's minimum period
    /// opens at that minimum (see [`requested_period`]), and the Audio page then shows the
    /// period actually delivered next to the one requested.
    fn buffer_range(&self, rate: u32) -> SupportedBufferSize {
        match self.periods() {
            Ok((_, min)) => SupportedBufferSize::Range {
                min: 1,
                max: (rate * MAX_PERIOD_MS / 1000).max(hns_to_frames(min, rate).max(1)),
            },
            Err(_) => SupportedBufferSize::Unknown,
        }
    }

    fn layout_for(&self, format: SampleFormat, channels: u16, rate: u32) -> Result<Layout, Error> {
        for layout in LAYOUTS.into_iter().filter(|layout| layout.sample == format) {
            if self.supports(layout, channels, rate)? {
                return Ok(layout);
            }
        }
        Err(Error::with_message(
            ErrorKind::UnsupportedConfig,
            format!("the output does not accept {format:?} at {rate} Hz in exclusive mode"),
        ))
    }
}

impl cpal::traits::DeviceTrait for ExclusiveDevice {
    type SupportedInputConfigs = std::iter::Empty<SupportedStreamConfigRange>;
    type SupportedOutputConfigs = std::vec::IntoIter<SupportedStreamConfigRange>;
    type Stream = ExclusiveStream;

    fn description(&self) -> Result<DeviceDescription, Error> {
        Ok(DeviceDescriptionBuilder::new(&self.name)
            .driver("WASAPI exclusive")
            .build())
    }

    fn id(&self) -> Result<DeviceId, Error> {
        // The shared endpoint's identity: saved external mixer routes keep matching.
        Ok(self.id.clone())
    }

    fn supports_input(&self) -> bool {
        false
    }

    fn supports_output(&self) -> bool {
        true
    }

    fn supported_input_configs(&self) -> Result<Self::SupportedInputConfigs, Error> {
        Ok(std::iter::empty())
    }

    fn supported_output_configs(&self) -> Result<Self::SupportedOutputConfigs, Error> {
        let channels = self.mix.0;
        let mut ranges = Vec::new();
        for rate in RATES {
            let mut formats = Vec::new();
            for layout in LAYOUTS {
                if !formats.contains(&layout.sample) && self.supports(layout, channels, rate)? {
                    formats.push(layout.sample);
                    ranges.push(SupportedStreamConfigRange::new(
                        channels,
                        rate,
                        rate,
                        self.buffer_range(rate),
                        layout.sample,
                    ));
                }
            }
        }
        Ok(ranges.into_iter())
    }

    fn default_input_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(Error::new(ErrorKind::UnsupportedOperation))
    }

    fn default_output_config(&self) -> Result<SupportedStreamConfig, Error> {
        let (channels, rate) = self.mix;
        for layout in LAYOUTS {
            if self.supports(layout, channels, rate)? {
                return Ok(SupportedStreamConfig::new(
                    channels,
                    rate,
                    self.buffer_range(rate),
                    layout.sample,
                ));
            }
        }
        Err(Error::with_message(ErrorKind::UnsupportedConfig, format!("the output offers no PCM format Recordbox can write at {rate} Hz in exclusive mode")))
    }

    fn build_input_stream_raw<D, E>(
        &self,
        _: StreamConfig,
        _: SampleFormat,
        _: D,
        _: E,
        _: Option<Duration>,
    ) -> Result<Self::Stream, Error>
    where
        D: FnMut(&Data, &InputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        Err(Error::new(ErrorKind::UnsupportedOperation))
    }

    fn build_output_stream_raw<D, E>(
        &self,
        config: StreamConfig,
        format: SampleFormat,
        data: D,
        error: E,
        timeout: Option<Duration>,
    ) -> Result<Self::Stream, Error>
    where
        D: FnMut(&mut Data, &OutputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        let (channels, rate) = (config.channels, config.sample_rate);
        let layout = self.layout_for(format, channels, rate)?;
        let (default, min) = self.periods()?;
        let period = requested_period(config.buffer_size, rate, default, min);
        let opened = ExclusiveStream::start(
            self.endpoint.clone(),
            layout,
            channels,
            rate,
            period,
            timeout.unwrap_or(OPEN_TIMEOUT).min(OPEN_TIMEOUT),
            data,
            error,
        );
        if opened
            .as_ref()
            .is_err_and(|failure| failure.kind() == ErrorKind::UnsupportedConfig)
        {
            *self.probes.lock() = Probes::default();
        }
        opened
    }
}

const PAUSED: u8 = 0;
const PLAYING: u8 = 1;
const CLOSING: u8 = 2;

/// What a render thread plays for: its thread name and how its messages name the mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mode {
    thread: &'static str,
    name: &'static str,
}

/// An exclusive WASAPI stream (#61).
pub(crate) const EXCLUSIVE: Mode = Mode {
    thread: "audio-out exclusive",
    name: "exclusive",
};

struct Control {
    state: AtomicU8,
}

/// An exclusive stream. Dropping it stops the device and joins the render thread.
pub(crate) struct ExclusiveStream {
    mode: Mode,
    control: Arc<Control>,
    thread: parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>,
    first_play: parking_lot::Mutex<Option<crossbeam_channel::Receiver<Result<(), Error>>>>,
    start_timeout: Duration,
    negotiated: Negotiated,
    born: Instant,
}

impl ExclusiveStream {
    #[allow(clippy::too_many_arguments)]
    fn start<D, E>(
        endpoint: Arc<dyn Endpoint>,
        layout: Layout,
        channels: u16,
        rate: u32,
        period: i64,
        timeout: Duration,
        data: D,
        error: E,
    ) -> Result<Self, Error>
    where
        D: FnMut(&mut Data, &OutputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        Self::spawn(
            EXCLUSIVE,
            move || endpoint.open(layout, channels, rate, period),
            layout,
            channels,
            rate,
            timeout,
            data,
            error,
        )
    }

    /// Opens a session with `open` on a new render thread and waits up to `timeout` for it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn<O, D, E>(
        mode: Mode,
        open: O,
        layout: Layout,
        channels: u16,
        rate: u32,
        timeout: Duration,
        data: D,
        error: E,
    ) -> Result<Self, Error>
    where
        O: FnOnce() -> Result<Box<dyn Session>, Error> + Send + 'static,
        D: FnMut(&mut Data, &OutputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        let control = Arc::new(Control {
            state: AtomicU8::new(PAUSED),
        });
        let born = Instant::now();
        let (report, opened) = crossbeam_channel::bounded(1);
        // Rendezvous before rendering so a timed-out start cannot call into a replacement.
        let (ready, first_play) = crossbeam_channel::bounded(0);
        let thread_control = control.clone();
        let thread = std::thread::Builder::new()
            .name(mode.thread.into())
            .spawn(move || {
                // The session, its COM objects and the callback (with its MMCSS registration)
                // are created, used and dropped on this thread only.
                let session = match open() {
                    Ok(session) => session,
                    Err(failure) => {
                        let _ = report.send(Err(failure));
                        return;
                    }
                };
                let negotiated = Negotiated {
                    layout,
                    channels,
                    rate,
                    period_frames: session.period_frames(),
                    latency: session.latency(),
                };
                if report.send(Ok(negotiated)).is_err() {
                    return;
                }
                run(
                    mode,
                    session,
                    &thread_control,
                    negotiated,
                    born,
                    ready,
                    data,
                    error,
                );
            })
            .map_err(|failure| {
                Error::with_message(ErrorKind::ResourceExhausted, failure.to_string())
            })?;
        let negotiated = match opened.recv_timeout(timeout) {
            Ok(Ok(negotiated)) => negotiated,
            Ok(Err(failure)) => {
                let _ = thread.join();
                return Err(failure);
            }
            Err(_) => {
                // The driver did not answer. The caller never waits for it: the thread sees
                // CLOSING or the dropped receiver when the driver returns, and releases the
                // endpoint. Dropping the handle detaches it.
                control.state.store(CLOSING, Ordering::Release);
                drop(thread);
                return Err(Error::with_message(
                    ErrorKind::DeviceNotAvailable,
                    format!("the output did not open in {} mode in time", mode.name),
                ));
            }
        };
        Ok(Self {
            mode,
            control,
            thread: parking_lot::Mutex::new(Some(thread)),
            first_play: parking_lot::Mutex::new(Some(first_play)),
            start_timeout: timeout,
            negotiated,
            born,
        })
    }

    fn wake(&self) {
        if let Some(thread) = self.thread.lock().as_ref() {
            thread.thread().unpark();
        }
    }
}

impl cpal::traits::StreamTrait for ExclusiveStream {
    fn play(&self) -> Result<(), Error> {
        let mut first_play = self.first_play.lock();
        if self
            .control
            .state
            .compare_exchange(PAUSED, PLAYING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
            && self.control.state.load(Ordering::Acquire) == CLOSING
        {
            return Err(Error::new(ErrorKind::StreamInvalidated));
        }
        self.wake();
        // Player can still fall back to shared mode until the first play succeeds.
        if let Some(started) = first_play.take() {
            return match started.recv_timeout(self.start_timeout) {
                Ok(result) => result,
                Err(_) => {
                    self.control.state.store(CLOSING, Ordering::Release);
                    // A stalled driver must not hold up Drop. If it answers later the
                    // rendezvous fails and the render thread releases the endpoint.
                    drop(self.thread.lock().take());
                    Err(Error::with_message(
                        ErrorKind::DeviceNotAvailable,
                        format!("the {} output did not start in time", self.mode.name),
                    ))
                }
            };
        }
        Ok(())
    }

    fn pause(&self) -> Result<(), Error> {
        // Avoid pausing between the first play request and its acknowledgement.
        let _first_play = self.first_play.lock();
        let _ = self.control.state.compare_exchange(
            PLAYING,
            PAUSED,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        self.wake();
        Ok(())
    }

    fn now(&self) -> StreamInstant {
        instant_since(self.born)
    }

    fn buffer_size(&self) -> Result<FrameCount, Error> {
        Ok(self.negotiated.period_frames)
    }
}

impl Drop for ExclusiveStream {
    fn drop(&mut self) {
        self.control.state.store(CLOSING, Ordering::Release);
        if let Some(thread) = self.thread.lock().take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn instant_since(born: Instant) -> StreamInstant {
    let elapsed = born.elapsed();
    StreamInstant::new(elapsed.as_secs(), elapsed.subsec_nanos())
}

/// A failure while running: device removal stays removal; anything else rebuilds the stream,
/// which opens in the same mode again or falls back to the standard shared stream.
fn running_failure(mode: Mode, failure: Error) -> Error {
    match failure.kind() {
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => failure,
        _ => Error::with_message(
            ErrorKind::StreamInvalidated,
            failure
                .message()
                .map_or_else(|| format!("the {} output failed", mode.name), str::to_owned),
        ),
    }
}

/// The render thread. Starts and stops the device as the stream is played and paused.
fn run(
    mode: Mode,
    mut session: Box<dyn Session>,
    control: &Control,
    negotiated: Negotiated,
    born: Instant,
    ready: crossbeam_channel::Sender<Result<(), Error>>,
    mut data: impl FnMut(&mut Data, &OutputCallbackInfo),
    mut error: impl FnMut(Error),
) {
    let period = Duration::from_secs_f64(
        f64::from(negotiated.period_frames) / f64::from(negotiated.rate.max(1)),
    );
    let wait = (period * 4).clamp(Duration::from_millis(20), Duration::from_millis(500));
    let mut first_play = Some(ready);
    let mut started = false;
    let mut stalled = Duration::ZERO;
    loop {
        match control.state.load(Ordering::Acquire) {
            CLOSING => break,
            PAUSED => {
                if started {
                    session.stop();
                    started = false;
                }
                std::thread::park_timeout(Duration::from_millis(100));
                continue;
            }
            _ => {}
        }
        if !started {
            // Event-driven streams start with one period already queued.
            if let Err(failure) = session
                .buffer()
                .and_then(|_| session.submit(true))
                .and_then(|()| session.start())
            {
                if let Some(ready) = first_play.take() {
                    // Release the endpoint before the caller opens it in shared mode.
                    // The runtime error callback shares the replacement's loss flags.
                    control.state.store(CLOSING, Ordering::Release);
                    drop(session);
                    let _ = ready.send(Err(failure));
                    return;
                }
                error(running_failure(mode, failure));
                break;
            }
            started = true;
            if first_play
                .take()
                .is_some_and(|ready| ready.send(Ok(())).is_err())
            {
                break;
            }
        }
        match render_period(session.as_mut(), negotiated, born, wait, &mut data) {
            Ok(true) => stalled = Duration::ZERO,
            Ok(false) => {
                stalled += wait;
                if stalled >= STALL_LIMIT {
                    error(Error::with_message(
                        ErrorKind::StreamInvalidated,
                        format!("the {} output stopped asking for audio", mode.name),
                    ));
                    break;
                }
            }
            Err(failure) => {
                error(running_failure(mode, failure));
                break;
            }
        }
    }
    if started {
        session.stop();
    }
}

/// One device period: wait for the event, let the callback write straight into the device
/// buffer, hand it back. `Ok(false)` when the device did not ask in time. Real-time safe.
pub(crate) fn render_period(
    session: &mut dyn Session,
    negotiated: Negotiated,
    born: Instant,
    wait: Duration,
    data: &mut impl FnMut(&mut Data, &OutputCallbackInfo),
) -> Result<bool, Error> {
    if !session.wait(wait)? {
        return Ok(false);
    }
    // Never more than the device buffer holds: one period for an exclusive endpoint, what fits
    // for a shared stream (whose period the engine may raise after opening).
    let frames = session.ready_frames()?;
    if frames == 0 {
        // A shared stream whose buffer is still full: nothing to write for this event.
        return Ok(true);
    }
    let buffer = session.buffer()?;
    let samples = frames as usize * usize::from(negotiated.channels);
    // SAFETY: the session hands out a device buffer of exactly `frames × channels` samples in
    // the negotiated layout (`ready_frames`), valid until `submit`, which follows below.
    let mut block = unsafe { Data::from_parts(buffer.cast(), samples, negotiated.layout.sample) };
    let callback = instant_since(born);
    let playback = callback.checked_add(negotiated.latency).unwrap_or(callback);
    data(
        &mut block,
        &OutputCallbackInfo::new(OutputStreamTimestamp { callback, playback }),
    );
    session.submit(false)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::traits::{DeviceTrait, StreamTrait};
    use parking_lot::Mutex;

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Step {
        Open(Layout, u32, i64),
        Start,
        Buffer,
        Submit(bool),
        Stop,
    }

    /// A scripted endpoint: accepted layouts, a period table, and failures on demand.
    struct Script {
        accepts: Vec<(Layout, u32)>,
        periods: (i64, i64),
        open_error: Option<ErrorKind>,
        fail_after: Option<(usize, ErrorKind)>,
        refuse: Option<Step>,
        start_gate: Option<crossbeam_channel::Receiver<()>>,
        log: Arc<Mutex<Vec<Step>>>,
        written: Arc<Mutex<Vec<i16>>>,
        /// Shared by every device on the same converter: at most one open stream, as while a
        /// stream holds a WASAPI endpoint exclusively.
        hardware: Option<Arc<std::sync::atomic::AtomicUsize>>,
    }

    struct Scripted {
        frames: u32,
        channels: u16,
        buffer: Vec<i16>,
        periods: usize,
        fail_after: Option<(usize, ErrorKind)>,
        refuse: Option<Step>,
        start_gate: Option<crossbeam_channel::Receiver<()>>,
        log: Arc<Mutex<Vec<Step>>>,
        written: Arc<Mutex<Vec<i16>>>,
        hardware: Option<Arc<std::sync::atomic::AtomicUsize>>,
    }

    impl Drop for Scripted {
        fn drop(&mut self) {
            if let Some(hardware) = &self.hardware {
                hardware.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    impl Endpoint for Script {
        fn supports(&self, layout: Layout, _: u16, rate: u32) -> Result<bool, Error> {
            Ok(self.accepts.contains(&(layout, rate)))
        }
        fn periods(&self) -> Result<(i64, i64), Error> {
            Ok(self.periods)
        }
        fn open(
            &self,
            layout: Layout,
            channels: u16,
            rate: u32,
            period: i64,
        ) -> Result<Box<dyn Session>, Error> {
            self.log.lock().push(Step::Open(layout, rate, period));
            if let Some(kind) = self.open_error {
                return Err(Error::with_message(kind, "scripted refusal"));
            }
            if let Some(hardware) = &self.hardware {
                if hardware
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    return Err(Error::with_message(
                        ErrorKind::DeviceBusy,
                        "another stream holds the endpoint",
                    ));
                }
            }
            let frames = hns_to_frames(period, rate);
            Ok(Box::new(Scripted {
                frames,
                channels,
                buffer: vec![7; frames as usize * usize::from(channels)],
                periods: 0,
                fail_after: self.fail_after,
                refuse: self.refuse,
                start_gate: self.start_gate.clone(),
                log: self.log.clone(),
                written: self.written.clone(),
                hardware: self.hardware.clone(),
            }))
        }
    }

    impl Scripted {
        fn check_startup(&self, step: Step) -> Result<(), Error> {
            if self.refuse == Some(step) {
                return Err(Error::with_message(
                    ErrorKind::BackendError,
                    "scripted startup refusal",
                ));
            }
            Ok(())
        }
    }

    impl Session for Scripted {
        fn period_frames(&self) -> u32 {
            self.frames
        }
        fn latency(&self) -> Duration {
            Duration::from_millis(3)
        }
        fn start(&mut self) -> Result<(), Error> {
            self.log.lock().push(Step::Start);
            if let Some(gate) = self.start_gate.take() {
                gate.recv_timeout(Duration::from_secs(5))
                    .expect("release the scripted start");
            }
            self.check_startup(Step::Start)
        }
        fn stop(&mut self) {
            self.log.lock().push(Step::Stop);
        }
        fn wait(&mut self, _: Duration) -> Result<bool, Error> {
            if let Some((after, kind)) = self.fail_after.filter(|(after, _)| self.periods >= *after)
            {
                let _ = after;
                return Err(Error::with_message(kind, "scripted loss"));
            }
            std::thread::sleep(Duration::from_millis(1));
            Ok(true)
        }
        fn buffer(&mut self) -> Result<*mut u8, Error> {
            self.check_startup(Step::Buffer)?;
            Ok(self.buffer.as_mut_ptr().cast())
        }
        fn submit(&mut self, silent: bool) -> Result<(), Error> {
            if !silent {
                self.periods += 1;
                let mut written = self.written.lock();
                if written.len() < 4096 {
                    written.extend_from_slice(&self.buffer);
                }
            }
            self.log.lock().push(Step::Submit(silent));
            let _ = self.channels;
            self.check_startup(Step::Submit(silent))
        }
    }

    const I16: Layout = Layout {
        sample: SampleFormat::I16,
        valid_bits: 16,
    };
    const I32_24: Layout = Layout {
        sample: SampleFormat::I32,
        valid_bits: 24,
    };

    fn script(accepts: Vec<(Layout, u32)>) -> Script {
        Script {
            accepts,
            periods: (100_000, 30_000),
            open_error: None,
            fail_after: None,
            refuse: None,
            start_gate: None,
            log: Default::default(),
            written: Default::default(),
            hardware: None,
        }
    }

    /// A scripted output, as a CPAL device, on `hardware` (shared with other devices) or
    /// without an open limit.
    pub(super) fn scripted_output(
        id: &str,
        hardware: Option<Arc<std::sync::atomic::AtomicUsize>>,
        open_error: Option<ErrorKind>,
    ) -> cpal::Device {
        let mut endpoint = script(RATES.iter().map(|&rate| (I16, rate)).collect());
        endpoint.hardware = hardware;
        endpoint.open_error = open_error;
        let device = ExclusiveDevice::new(
            "Scripted output".into(),
            DeviceId::new(cpal::HostId::Custom, id),
            (2, 48_000),
            Arc::new(endpoint),
        );
        cpal::Device::from(cpal::platform::CustomDevice::from_device(device))
    }

    fn device(endpoint: Script) -> ExclusiveDevice {
        ExclusiveDevice::new(
            "Speakers (test)".into(),
            DeviceId::new(cpal::HostId::Custom, "{endpoint}"),
            (2, 48_000),
            Arc::new(endpoint),
        )
    }

    #[test]
    fn periods_round_trip_and_honour_the_device_minimum() {
        assert_eq!(frames_to_hns(480, 48_000), 100_000);
        assert_eq!(hns_to_frames(100_000, 48_000), 480);
        assert_eq!(frames_to_hns(441, 44_100), 100_000);
        for rate in RATES {
            for frames in [64, 128, 144, 256, 512, 1024, 2048] {
                assert_eq!(
                    hns_to_frames(frames_to_hns(frames, rate), rate),
                    frames,
                    "{frames} at {rate}"
                );
            }
        }
        // 64 frames at 48 kHz is 1.33 ms: below a 3 ms minimum period, so the minimum.
        assert_eq!(
            requested_period(BufferSize::Fixed(64), 48_000, 100_000, 30_000),
            30_000
        );
        assert_eq!(
            requested_period(BufferSize::Fixed(256), 48_000, 100_000, 30_000),
            53_333
        );
        assert_eq!(
            requested_period(BufferSize::Default, 48_000, 100_000, 30_000),
            100_000
        );
        assert_eq!(requested_period(BufferSize::Default, 48_000, 0, 0), 1);
        // Microsoft's alignment example: a 1056-frame aligned buffer at 48 kHz.
        assert_eq!(aligned_period(1056, 48_000), 220_000);
        assert_eq!(hns_to_frames(-5, 48_000), 0);
    }

    #[test]
    fn formats_follow_the_preference_order_and_refuse_what_the_endpoint_lacks() {
        let dev = device(script(vec![(I16, 48_000), (I32_24, 48_000), (I16, 96_000)]));
        let default = dev.default_output_config().unwrap();
        assert_eq!(
            (
                default.sample_format(),
                default.channels(),
                default.sample_rate()
            ),
            (SampleFormat::I32, 2, 48_000)
        );
        assert_eq!(
            default.buffer_size(),
            &SupportedBufferSize::Range { min: 1, max: 2400 }
        );
        let offered: Vec<_> = dev
            .supported_output_configs()
            .unwrap()
            .map(|r| (r.sample_format(), r.min_sample_rate()))
            .collect();
        assert_eq!(
            offered,
            [
                (SampleFormat::I32, 48_000),
                (SampleFormat::I16, 48_000),
                (SampleFormat::I16, 96_000)
            ]
        );
        assert_eq!(
            dev.layout_for(SampleFormat::I32, 2, 48_000).unwrap(),
            I32_24
        );
        assert_eq!(
            dev.layout_for(SampleFormat::F32, 2, 48_000)
                .unwrap_err()
                .kind(),
            ErrorKind::UnsupportedConfig
        );
        let none = device(script(vec![]));
        assert_eq!(
            none.default_output_config().unwrap_err().kind(),
            ErrorKind::UnsupportedConfig
        );
        assert_eq!(dev.id().unwrap().id(), "{endpoint}");
        assert!(!dev.supports_input() && dev.supports_output());
    }

    #[test]
    fn exclusive_stream_renders_the_mix_through_the_regular_output_path() {
        let endpoint = script(vec![(I16, 48_000)]);
        let (log, written) = (endpoint.log.clone(), endpoint.written.clone());
        let device =
            cpal::Device::from(cpal::platform::CustomDevice::from_device(device(endpoint)));
        let supported = device.default_output_config().unwrap();
        let mut config = supported.config();
        config.buffer_size = BufferSize::Fixed(256);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let stream = crate::audio::build_output_stream(
            &device,
            &config,
            supported.sample_format(),
            supported.buffer_size(),
            move |out: &mut [f32]| {
                counted.fetch_add(1, Ordering::Relaxed);
                out.fill(0.5);
            },
            crate::audio::OutputFaults::preview(&PANICS),
            |_, _, _| {},
            |e| panic!("unexpected stream error: {e}"),
        )
        .unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            0,
            "nothing renders before play"
        );
        assert_eq!(log.lock().as_slice(), [Step::Open(I16, 48_000, 53_333)]);
        stream.play().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.load(Ordering::Relaxed) < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(stream);
        let steps = log.lock().clone();
        assert_eq!(
            &steps[..3],
            [
                Step::Open(I16, 48_000, 53_333),
                Step::Submit(true),
                Step::Start
            ],
            "one silent period is queued before the device starts"
        );
        assert_eq!(
            steps.last(),
            Some(&Step::Stop),
            "dropping the stream stops the device"
        );
        assert!(steps[3..steps.len() - 1]
            .iter()
            .all(|step| *step == Step::Submit(false)));
        let written = written.lock();
        assert!(
            written.len() >= 256 * 2,
            "every period is the negotiated 256 frames"
        );
        // The regular soft limiter and integer conversion wrote 16-bit samples into the buffer.
        let mut expected = [0i16];
        crate::audio::convert_output(&mut expected, &[0.5]);
        assert!(expected[0] > 16_000);
        assert!(
            written.iter().all(|s| *s == expected[0]),
            "{:?}",
            &written[..8]
        );
        assert_eq!(PANICS.load(Ordering::Relaxed), 0);
    }

    static PANICS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    #[test]
    fn a_refused_open_fails_before_play_so_the_shared_output_can_open() {
        for kind in [
            ErrorKind::DeviceBusy,
            ErrorKind::UnsupportedConfig,
            ErrorKind::PermissionDenied,
        ] {
            let mut endpoint = script(vec![(I16, 48_000)]);
            endpoint.open_error = Some(kind);
            let device = device(endpoint);
            let config = StreamConfig {
                channels: 2,
                sample_rate: 48_000,
                buffer_size: BufferSize::Default,
            };
            let failure = device
                .build_output_stream_raw(
                    config,
                    SampleFormat::I16,
                    |_: &mut Data, _: &OutputCallbackInfo| {},
                    |_| {},
                    None,
                )
                .err()
                .unwrap();
            assert_eq!(failure.kind(), kind);
            // A format the endpoint never accepted is refused before a thread is started.
            let unsupported = device
                .build_output_stream_raw(
                    config,
                    SampleFormat::F32,
                    |_: &mut Data, _: &OutputCallbackInfo| {},
                    |_| {},
                    None,
                )
                .err()
                .unwrap();
            assert_eq!(unsupported.kind(), ErrorKind::UnsupportedConfig);
        }
    }

    #[test]
    fn a_refused_first_period_falls_back_without_marking_the_shared_stream_lost() {
        use std::sync::atomic::AtomicUsize;
        for step in [Step::Buffer, Step::Submit(true), Step::Start] {
            let hardware = Arc::new(AtomicUsize::new(0));
            let mut endpoint = script(RATES.iter().map(|&rate| (I16, rate)).collect());
            endpoint.hardware = Some(hardware.clone());
            endpoint.refuse = Some(step);
            let exclusive =
                cpal::Device::from(cpal::platform::CustomDevice::from_device(device(endpoint)));
            let shared = scripted_output("{endpoint}", Some(hardware.clone()), None);
            let mut player =
                scripted_player(Some(Arc::new(move |_| Some(Ok(Some(exclusive.clone()))))));
            player.open_resolved_output(shared).unwrap();
            assert_ne!(
                player.output_path.host,
                crate::audio::EXCLUSIVE_HOST,
                "{step:?}"
            );
            assert!(
                player
                    .output_path
                    .exclusive_fallback
                    .as_deref()
                    .is_some_and(|reason| reason.contains("scripted startup refusal")),
                "{step:?}"
            );
            assert!(!player.lost.load(Ordering::Acquire));
            assert!(!player.invalidated.load(Ordering::Acquire));
            assert_eq!(hardware.load(Ordering::Acquire), 1);
            drop(player);
            assert_eq!(hardware.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn a_late_start_never_renders_into_the_replacement_stream() {
        use std::sync::atomic::AtomicUsize;
        let (release, gate) = crossbeam_channel::bounded(1);
        let mut endpoint = script(vec![(I16, 48_000)]);
        let hardware = Arc::new(AtomicUsize::new(0));
        endpoint.hardware = Some(hardware.clone());
        endpoint.start_gate = Some(gate);
        let calls = Arc::new(AtomicUsize::new(0));
        let data_calls = calls.clone();
        let error_calls = calls.clone();
        let stream = device(endpoint)
            .build_output_stream_raw(
                StreamConfig {
                    channels: 2,
                    sample_rate: 48_000,
                    buffer_size: BufferSize::Default,
                },
                SampleFormat::I16,
                move |_, _| {
                    data_calls.fetch_add(1, Ordering::Relaxed);
                },
                move |_| {
                    error_calls.fetch_add(1, Ordering::Relaxed);
                },
                Some(Duration::from_millis(500)),
            )
            .unwrap();
        let started = stream.play();
        let _ = release.send(());
        drop(stream);
        let deadline = Instant::now() + Duration::from_secs(5);
        while hardware.load(Ordering::Acquire) != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(started.unwrap_err().kind(), ErrorKind::DeviceNotAvailable);
        assert_eq!(hardware.load(Ordering::Acquire), 0);
        assert_eq!(calls.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_running_failure_reports_loss_or_rebuilds_the_stream() {
        for (kind, reported) in [
            (ErrorKind::DeviceNotAvailable, ErrorKind::DeviceNotAvailable),
            (ErrorKind::StreamInvalidated, ErrorKind::StreamInvalidated),
            (ErrorKind::BackendError, ErrorKind::StreamInvalidated),
            (ErrorKind::ResourceExhausted, ErrorKind::StreamInvalidated),
        ] {
            let mut endpoint = script(vec![(I16, 48_000)]);
            endpoint.fail_after = Some((2, kind));
            let log = endpoint.log.clone();
            let device = device(endpoint);
            let (tx, rx) = crossbeam_channel::unbounded();
            let config = StreamConfig {
                channels: 2,
                sample_rate: 48_000,
                buffer_size: BufferSize::Default,
            };
            let stream = device
                .build_output_stream_raw(
                    config,
                    SampleFormat::I16,
                    |_: &mut Data, _: &OutputCallbackInfo| {},
                    move |e| {
                        let _ = tx.send(e.kind());
                    },
                    None,
                )
                .unwrap();
            stream.play().unwrap();
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(5)),
                Ok(reported),
                "{kind:?}"
            );
            drop(stream);
            assert_eq!(log.lock().last(), Some(&Step::Stop));
            assert!(rx.try_recv().is_err(), "one report per failure");
        }
    }

    #[test]
    fn one_period_makes_no_heap_calls() {
        let endpoint = script(vec![(I16, 48_000)]);
        let mut session = endpoint.open(I16, 2, 48_000, 100_000).unwrap();
        let negotiated = Negotiated {
            layout: I16,
            channels: 2,
            rate: 48_000,
            period_frames: session.period_frames(),
            latency: session.latency(),
        };
        // Warm the recording buffer of the scripted session outside the measurement.
        let mut fill = |data: &mut Data, info: &OutputCallbackInfo| {
            let samples = data.as_slice_mut::<i16>().unwrap();
            samples.fill(1);
            assert!(info.timestamp().playback > info.timestamp().callback);
        };
        endpoint.written.lock().reserve(8192);
        endpoint.log.lock().reserve(64);
        let born = Instant::now();
        let (result, heap_calls) = crate::rt_guard::forbid_alloc(|| {
            render_period(
                session.as_mut(),
                negotiated,
                born,
                Duration::from_millis(20),
                &mut fill,
            )
        });
        assert!(result.unwrap());
        assert_eq!(heap_calls, 0);
    }

    fn scripted_player(twin: Option<crate::audio::ExclusiveTwin>) -> crate::audio::Player {
        // A named route defers opening, so no system device is touched.
        let mut player = crate::audio::Player::with_device(Some("scripted output"), true);
        player.exclusive_twin = twin;
        player
    }

    #[test]
    fn exclusive_mode_turns_off_and_reopens_while_the_endpoint_is_held() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        let hardware = Arc::new(AtomicUsize::new(0));
        let shared = scripted_output("{held-output}", Some(hardware.clone()), None);
        let exclusive = scripted_output("{held-output}", Some(hardware.clone()), None);
        let wanted = Arc::new(AtomicBool::new(true));
        let want = wanted.clone();
        let mut player = scripted_player(Some(Arc::new(move |_: &cpal::Device| {
            want.load(Ordering::Acquire)
                .then(|| Ok(Some(exclusive.clone())))
        })));
        player.open_resolved_output(shared.clone()).unwrap();
        assert_eq!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        assert_eq!(hardware.load(Ordering::Acquire), 1);
        // Off: the shared stream can open only once the exclusive one has let go.
        wanted.store(false, Ordering::Release);
        player
            .open_resolved_output(shared.clone())
            .expect("turning exclusive mode off reopens the output");
        assert_ne!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        assert_eq!(player.output_path.exclusive_fallback, None);
        // On again, then a reopen while exclusive (a new buffer size, rate or channel pair).
        wanted.store(true, Ordering::Release);
        player
            .open_resolved_output(shared.clone())
            .expect("turning exclusive mode on reopens the output");
        assert_eq!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        player
            .open_resolved_output(shared.clone())
            .expect("a new setting reopens the exclusive output");
        assert_eq!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        assert_eq!(player.output_path.exclusive_fallback, None);
        assert_eq!(
            hardware.load(Ordering::Acquire),
            1,
            "exactly one stream holds the endpoint"
        );
        drop(player);
        assert_eq!(hardware.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_refused_exclusive_open_falls_back_to_shared_and_asio_needs_no_fallback() {
        let shared = scripted_output("{fallback-output}", None, None);
        let refusing =
            scripted_output("{fallback-output}", None, Some(ErrorKind::PermissionDenied));
        let mut player = scripted_player(Some(Arc::new(move |_: &cpal::Device| {
            Some(Ok(Some(refusing.clone())))
        })));
        player.open_resolved_output(shared.clone()).unwrap();
        assert!(player.stream.is_some());
        assert_ne!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        let reason = player
            .output_path
            .exclusive_fallback
            .clone()
            .expect("the refusal is kept for the Audio page");
        assert!(reason.contains("scripted refusal"), "{reason}");
        // The twin could not even be found: shared, with that reason.
        player.exclusive_twin = Some(Arc::new(|_: &cpal::Device| {
            Some(Err(Error::with_message(
                ErrorKind::DeviceNotAvailable,
                "probe failed",
            )))
        }));
        player.open_resolved_output(shared.clone()).unwrap();
        assert!(player
            .output_path
            .exclusive_fallback
            .as_deref()
            .is_some_and(|r| r.contains("probe failed")));
        // An ASIO output is exclusive already: no fallback and no "unavailable" message.
        player.exclusive_twin = Some(Arc::new(|_: &cpal::Device| Some(Ok(None))));
        player.open_resolved_output(shared.clone()).unwrap();
        assert_eq!(player.output_path.exclusive_fallback, None);
        // Exclusive mode off.
        player.exclusive_twin = None;
        player.open_resolved_output(shared).unwrap();
        assert_eq!(player.output_path.exclusive_fallback, None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_performance_output_asks_for_realtime_and_the_preview_does_not() {
        use crate::live_env::audio_rt::{PROMOTIONS, TEST_ELIGIBLE_OUTPUT};
        let wait_for = |done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !done() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            done()
        };
        let device = scripted_output(TEST_ELIGIBLE_OUTPUT, None, None);
        let before = PROMOTIONS.load(Ordering::Acquire);
        let mut player = scripted_player(None);
        player.open_resolved_output(device.clone()).unwrap();
        assert!(
            wait_for(&|| PROMOTIONS.load(Ordering::Acquire) > before),
            "the master callback calls promote()"
        );
        drop(player);

        let before = PROMOTIONS.load(Ordering::Acquire);
        let supported = device.default_output_config().unwrap();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let stream = crate::audio::build_output_stream(
            &device,
            &supported.config(),
            supported.sample_format(),
            supported.buffer_size(),
            move |out: &mut [f32]| {
                counted.fetch_add(1, Ordering::Relaxed);
                out.fill(0.0);
            },
            crate::audio::OutputFaults::preview(&PANICS),
            |_, _, _| {},
            |_| {},
        )
        .unwrap();
        stream.play().unwrap();
        assert!(wait_for(&|| calls.load(Ordering::Relaxed) >= 3));
        drop(stream);
        assert_eq!(
            PROMOTIONS.load(Ordering::Acquire),
            before,
            "the preview output never asks"
        );
    }

    #[test]
    fn wasapi_failures_map_to_loss_refusal_or_rebuild() {
        use hresult::*;
        for (code, kind) in [
            (DEVICE_INVALIDATED, ErrorKind::DeviceNotAvailable),
            (DEVICE_IN_USE, ErrorKind::DeviceBusy),
            (EXCLUSIVE_MODE_NOT_ALLOWED, ErrorKind::PermissionDenied),
            (UNSUPPORTED_FORMAT, ErrorKind::UnsupportedConfig),
            (BUFFER_SIZE_NOT_ALIGNED, ErrorKind::UnsupportedConfig),
            (INVALID_DEVICE_PERIOD, ErrorKind::UnsupportedConfig),
            (BUFDURATION_PERIOD_NOT_EQUAL, ErrorKind::UnsupportedConfig),
            (RESOURCES_INVALIDATED, ErrorKind::StreamInvalidated),
            (ENDPOINT_CREATE_FAILED, ErrorKind::StreamInvalidated),
            (0x8000_4005, ErrorKind::BackendError),
        ] {
            let failure = failure_for(code);
            assert_eq!(failure.kind(), kind, "{code:08X}");
            assert!(failure
                .message()
                .unwrap()
                .contains(&format!("0x{code:08X}")));
        }
        assert!(failure_for(DEVICE_IN_USE)
            .message()
            .unwrap()
            .contains("another application"));
    }

    #[test]
    fn wave_formats_name_their_speakers_and_sizes() {
        use speaker::*;
        assert_eq!(channel_mask(1), FRONT_CENTER);
        assert_eq!(channel_mask(2), FRONT_LEFT | FRONT_RIGHT);
        assert_eq!(channel_mask(4), 0x33);
        assert_eq!(channel_mask(6), 0x3F);
        assert_eq!(channel_mask(8), 0x63F);
        for passthrough in [0, 7, 10, 16] {
            assert_eq!(channel_mask(passthrough), 0, "{passthrough}");
        }
        let float = wave_layout(LAYOUTS[0], 2, 48_000).unwrap();
        assert_eq!(
            float,
            WaveLayout {
                float: true,
                container_bits: 32,
                valid_bits: 32,
                block_align: 8,
                bytes_per_second: 384_000,
                channel_mask: 0x3
            }
        );
        let packed24 = wave_layout(I32_24, 4, 96_000).unwrap();
        assert_eq!(
            (
                packed24.float,
                packed24.container_bits,
                packed24.valid_bits,
                packed24.block_align
            ),
            (false, 32, 24, 16)
        );
        assert_eq!(packed24.bytes_per_second, 1_536_000);
        let pcm16 = wave_layout(I16, 2, 44_100).unwrap();
        assert_eq!(
            (
                pcm16.container_bits,
                pcm16.block_align,
                pcm16.bytes_per_second
            ),
            (16, 4, 176_400)
        );
        assert!(wave_layout(I16, 0, 48_000).is_none());
        assert!(wave_layout(
            Layout {
                sample: SampleFormat::I16,
                valid_bits: 24
            },
            2,
            48_000
        )
        .is_none());
        assert!(wave_layout(
            Layout {
                sample: SampleFormat::U8,
                valid_bits: 8
            },
            2,
            48_000
        )
        .is_none());
    }

    #[test]
    fn only_real_format_answers_are_remembered() {
        use hresult::*;
        assert!(format_answer(0).unwrap());
        assert!(!format_answer(1).unwrap(), "S_FALSE");
        assert!(!format_answer(UNSUPPORTED_FORMAT).unwrap());
        assert!(
            !format_answer(0x8007_0057).unwrap(),
            "E_INVALIDARG refuses the format, not the device"
        );
        for transient in [
            DEVICE_INVALIDATED,
            DEVICE_IN_USE,
            RESOURCES_INVALIDATED,
            ENDPOINT_CREATE_FAILED,
            SERVICE_NOT_RUNNING,
        ] {
            assert!(
                format_answer(transient).is_err(),
                "{transient:08X} must not be cached as a refusal"
            );
        }
        // An unplugged device answers with an error, which is asked again once it is back.
        struct Unplugged(Script, std::sync::atomic::AtomicBool);
        impl Endpoint for Unplugged {
            fn supports(&self, layout: Layout, channels: u16, rate: u32) -> Result<bool, Error> {
                if self.1.swap(false, Ordering::AcqRel) {
                    return Err(failure_for(hresult::DEVICE_INVALIDATED));
                }
                self.0.supports(layout, channels, rate)
            }
            fn periods(&self) -> Result<(i64, i64), Error> {
                self.0.periods()
            }
            fn open(
                &self,
                layout: Layout,
                channels: u16,
                rate: u32,
                period: i64,
            ) -> Result<Box<dyn Session>, Error> {
                self.0.open(layout, channels, rate, period)
            }
        }
        let dev = ExclusiveDevice::new(
            "Unplugged".into(),
            DeviceId::new(cpal::HostId::Custom, "{unplugged}"),
            (2, 48_000),
            Arc::new(Unplugged(
                script(vec![(LAYOUTS[0], 48_000)]),
                std::sync::atomic::AtomicBool::new(true),
            )),
        );
        assert_eq!(
            dev.default_output_config().unwrap_err().kind(),
            ErrorKind::DeviceNotAvailable
        );
        assert_eq!(
            dev.default_output_config().unwrap().sample_format(),
            SampleFormat::F32
        );
    }

    #[test]
    fn a_failed_reopen_after_releasing_the_old_stream_hands_over_to_recovery() {
        let shared = scripted_output("{recovering-output}", None, None);
        let exclusive = scripted_output("{recovering-output}", None, None);
        let mut player = scripted_player(Some(Arc::new(move |_: &cpal::Device| {
            Some(Ok(Some(exclusive.clone())))
        })));
        player.open_resolved_output(shared).unwrap();
        assert_eq!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        let old_lost = player.lost.clone();
        // Another output that refuses every open: the exclusive stream is gone first.
        let refusing = scripted_output("{refusing-output}", None, Some(ErrorKind::DeviceBusy));
        player.exclusive_twin = None;
        assert!(player.open_resolved_output(refusing).is_err());
        assert!(player.stream.is_none());
        assert!(
            !Arc::ptr_eq(&player.lost, &old_lost),
            "a new loss, so recovery starts afresh"
        );
        assert!(
            player.lost.load(Ordering::Acquire),
            "recovery reopens the configured route"
        );
        assert!(
            player.invalidated.load(Ordering::Acquire),
            "a reopen, not an unplugged device"
        );
        // Nothing was released when the open fails without an exclusive stream to let go of.
        let mut quiet = scripted_player(None);
        let lost = quiet.lost.clone();
        assert!(quiet
            .open_resolved_output(scripted_output(
                "{refusing-output}",
                None,
                Some(ErrorKind::DeviceBusy)
            ))
            .is_err());
        assert!(Arc::ptr_eq(&quiet.lost, &lost));
    }

    #[test]
    fn endpoint_answers_are_asked_once_and_forgotten_after_a_refused_open() {
        use std::sync::atomic::AtomicUsize;
        struct Counting(Script, Arc<AtomicUsize>);
        impl Endpoint for Counting {
            fn supports(&self, layout: Layout, channels: u16, rate: u32) -> Result<bool, Error> {
                self.1.fetch_add(1, Ordering::Relaxed);
                self.0.supports(layout, channels, rate)
            }
            fn periods(&self) -> Result<(i64, i64), Error> {
                self.1.fetch_add(1, Ordering::Relaxed);
                self.0.periods()
            }
            fn open(
                &self,
                layout: Layout,
                channels: u16,
                rate: u32,
                period: i64,
            ) -> Result<Box<dyn Session>, Error> {
                self.0.open(layout, channels, rate, period)
            }
        }
        let asked = Arc::new(AtomicUsize::new(0));
        let mut refusing = script(vec![(I16, 48_000)]);
        refusing.open_error = Some(ErrorKind::UnsupportedConfig);
        let dev = ExclusiveDevice::new(
            "Counting".into(),
            DeviceId::new(cpal::HostId::Custom, "{counting}"),
            (2, 48_000),
            Arc::new(Counting(refusing, asked.clone())),
        );
        dev.default_output_config().unwrap();
        let first = asked.load(Ordering::Relaxed);
        assert!(first > 0);
        dev.default_output_config().unwrap();
        dev.supported_output_configs().unwrap();
        let after_configs = asked.load(Ordering::Relaxed);
        dev.default_output_config().unwrap();
        assert_eq!(
            asked.load(Ordering::Relaxed),
            after_configs,
            "answers are remembered"
        );
        let config = StreamConfig {
            channels: 2,
            sample_rate: 48_000,
            buffer_size: BufferSize::Default,
        };
        assert!(dev
            .build_output_stream_raw(
                config,
                SampleFormat::I16,
                |_: &mut Data, _: &OutputCallbackInfo| {},
                |_| {},
                None
            )
            .is_err());
        dev.default_output_config().unwrap();
        assert!(
            asked.load(Ordering::Relaxed) > after_configs,
            "a refused configuration asks the driver again"
        );
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    /// A scripted output with this id, without an open limit.
    pub(crate) fn scripted_device(id: &str) -> cpal::Device {
        super::tests::scripted_output(id, None, None)
    }

    /// A scripted output with this id on `hardware`, which holds one open stream at a time
    /// (a second open fails with DeviceBusy, as ALSA's `hw:` does), refusing to open with
    /// `open_error` if given.
    pub(crate) fn scripted_card(
        id: &str,
        hardware: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        open_error: Option<cpal::ErrorKind>,
    ) -> cpal::Device {
        super::tests::scripted_output(id, Some(hardware), open_error)
    }
}
