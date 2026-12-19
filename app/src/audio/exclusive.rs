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

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpal::{
    BufferSize, Data, DeviceDescription, DeviceDescriptionBuilder, DeviceId, Error, ErrorKind,
    FrameCount, InputCallbackInfo, OutputCallbackInfo, OutputStreamTimestamp, SampleFormat,
    StreamConfig, StreamInstant, SupportedBufferSize, SupportedStreamConfig,
    SupportedStreamConfigRange,
};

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

impl Negotiated {
    pub(crate) fn describe(&self) -> String {
        let rate = self.rate.max(1);
        format!(
            "WASAPI exclusive · {} Hz · {} ch · {:?} ({}-bit) · period {} frames ({:.2} ms) · output latency {:.2} ms",
            self.rate, self.channels, self.layout.sample, self.layout.valid_bits, self.period_frames,
            1000.0 * f64::from(self.period_frames) / f64::from(rate), self.latency.as_secs_f64() * 1000.0,
        )
    }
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
    /// The device's buffer for the next period: `period_frames × channels` samples.
    fn buffer(&mut self) -> Result<*mut u8, Error>;
    /// Hands the period to the device. `silent` lets it ignore the buffer's content.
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
        Self {
            name,
            id,
            mix,
            endpoint,
        }
    }

    /// Any buffer size from the Audio page is accepted: one below the endpoint's minimum period
    /// opens at that minimum (see [`requested_period`]), and the Audio page then shows the
    /// period actually delivered next to the one requested.
    fn buffer_range(&self, rate: u32) -> SupportedBufferSize {
        match self.endpoint.periods() {
            Ok((_, min)) => SupportedBufferSize::Range {
                min: 1,
                max: (rate * MAX_PERIOD_MS / 1000).max(hns_to_frames(min, rate).max(1)),
            },
            Err(_) => SupportedBufferSize::Unknown,
        }
    }

    fn layout_for(&self, format: SampleFormat, channels: u16, rate: u32) -> Result<Layout, Error> {
        for layout in LAYOUTS.into_iter().filter(|layout| layout.sample == format) {
            if self.endpoint.supports(layout, channels, rate)? {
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
                if !formats.contains(&layout.sample)
                    && self.endpoint.supports(layout, channels, rate)?
                {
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
            if self.endpoint.supports(layout, channels, rate)? {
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
        let (default, min) = self.endpoint.periods()?;
        let period = requested_period(config.buffer_size, rate, default, min);
        ExclusiveStream::start(
            self.endpoint.clone(),
            layout,
            channels,
            rate,
            period,
            timeout.unwrap_or(OPEN_TIMEOUT).min(OPEN_TIMEOUT),
            data,
            error,
        )
    }
}

const PAUSED: u8 = 0;
const PLAYING: u8 = 1;
const CLOSING: u8 = 2;

struct Control {
    state: AtomicU8,
}

/// An exclusive stream. Dropping it stops the device and joins the render thread.
pub(crate) struct ExclusiveStream {
    control: Arc<Control>,
    thread: parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>,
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
        let control = Arc::new(Control {
            state: AtomicU8::new(PAUSED),
        });
        let born = Instant::now();
        let (report, opened) = crossbeam_channel::bounded(1);
        let thread_control = control.clone();
        let thread = std::thread::Builder::new()
            .name("audio-out exclusive".into())
            .spawn(move || {
                // The session, its COM objects and the callback (with its MMCSS registration)
                // are created, used and dropped on this thread only.
                let session = match endpoint.open(layout, channels, rate, period) {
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
                run(session, &thread_control, negotiated, born, data, error);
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
                // The driver did not answer. The thread exits when it does; never wait for it.
                control.state.store(CLOSING, Ordering::Release);
                return Err(Error::with_message(
                    ErrorKind::DeviceNotAvailable,
                    "the output did not open in exclusive mode in time",
                ));
            }
        };
        Ok(Self {
            control,
            thread: parking_lot::Mutex::new(Some(thread)),
            negotiated,
            born,
        })
    }

    pub(crate) fn negotiated(&self) -> Negotiated {
        self.negotiated
    }

    fn wake(&self) {
        if let Some(thread) = self.thread.lock().as_ref() {
            thread.thread().unpark();
        }
    }
}

impl cpal::traits::StreamTrait for ExclusiveStream {
    fn play(&self) -> Result<(), Error> {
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
        Ok(())
    }

    fn pause(&self) -> Result<(), Error> {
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
/// which opens exclusively again or falls back to shared mode.
fn running_failure(failure: Error) -> Error {
    match failure.kind() {
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => failure,
        _ => Error::with_message(
            ErrorKind::StreamInvalidated,
            failure
                .message()
                .unwrap_or("exclusive output failed")
                .to_owned(),
        ),
    }
}

/// The render thread. Starts and stops the device as the stream is played and paused.
fn run(
    mut session: Box<dyn Session>,
    control: &Control,
    negotiated: Negotiated,
    born: Instant,
    mut data: impl FnMut(&mut Data, &OutputCallbackInfo),
    mut error: impl FnMut(Error),
) {
    let period = Duration::from_secs_f64(
        f64::from(negotiated.period_frames) / f64::from(negotiated.rate.max(1)),
    );
    let wait = (period * 4).clamp(Duration::from_millis(20), Duration::from_millis(500));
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
            // Exclusive event-driven streams start with one period already queued.
            if let Err(failure) = session
                .buffer()
                .and_then(|_| session.submit(true))
                .and_then(|()| session.start())
            {
                error(running_failure(failure));
                break;
            }
            started = true;
        }
        match render_period(session.as_mut(), negotiated, born, wait, &mut data) {
            Ok(true) => stalled = Duration::ZERO,
            Ok(false) => {
                stalled += wait;
                if stalled >= STALL_LIMIT {
                    error(Error::with_message(
                        ErrorKind::StreamInvalidated,
                        "the exclusive output stopped asking for audio",
                    ));
                    break;
                }
            }
            Err(failure) => {
                error(running_failure(failure));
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
    let buffer = session.buffer()?;
    let samples = negotiated.period_frames as usize * usize::from(negotiated.channels);
    // SAFETY: the session hands out a device buffer of exactly `period_frames × channels`
    // samples in the negotiated layout, valid until `submit`, which follows below.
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
        Submit(bool),
        Stop,
    }

    /// A scripted endpoint: accepted layouts, a period table, and failures on demand.
    struct Script {
        accepts: Vec<(Layout, u32)>,
        periods: (i64, i64),
        open_error: Option<ErrorKind>,
        fail_after: Option<(usize, ErrorKind)>,
        log: Arc<Mutex<Vec<Step>>>,
        written: Arc<Mutex<Vec<i16>>>,
    }

    struct Scripted {
        frames: u32,
        channels: u16,
        buffer: Vec<i16>,
        periods: usize,
        fail_after: Option<(usize, ErrorKind)>,
        log: Arc<Mutex<Vec<Step>>>,
        written: Arc<Mutex<Vec<i16>>>,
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
            let frames = hns_to_frames(period, rate);
            Ok(Box::new(Scripted {
                frames,
                channels,
                buffer: vec![7; frames as usize * usize::from(channels)],
                periods: 0,
                fail_after: self.fail_after,
                log: self.log.clone(),
                written: self.written.clone(),
            }))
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
            Ok(())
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
            Ok(())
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
            log: Default::default(),
            written: Default::default(),
        }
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
        assert_eq!(result.unwrap(), true);
        assert_eq!(heap_calls, 0);
    }
}
