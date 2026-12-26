//! Low-latency shared WASAPI output (#297 item 7, after #61).
//!
//! In shared mode the Windows audio engine mixes every application's stream and runs at a
//! period of about 10 ms unless a client asks for another. CPAL 0.18 opens shared streams
//! with `IAudioClient::Initialize` and `AUTOCONVERTPCM`, so it always gets that default.
//! Windows 10 added `IAudioClient3`: `GetSharedModeEnginePeriod` reports the periods the
//! engine and the driver allow for the mix format, and `InitializeSharedAudioStream` asks for
//! one of them. Other applications keep playing through the engine, unlike exclusive mode.
//!
//! With **Preferences > Audio > Low-latency shared mode**:
//! - the stream uses the engine's mix format as it is, because no conversion is available;
//! - the period is the Audio page's buffer size rounded up to a multiple of the engine's
//!   fundamental period, then kept between its minimum and maximum ([`engine_period`]);
//!   **Device setting** asks for the minimum;
//! - the engine runs at the period of the first stream on the endpoint, so another application
//!   can hold it at 10 ms. The period running once the stream has started is read back
//!   ([`Session::running_period`]), and the Audio page shows it next to the one asked for
//!   ([`EnginePeriod`]);
//! - anything that keeps the stream from opening (Windows before 10, a driver without small
//!   periods, a mix format Recordbox cannot write, a rate the engine does not run at, a refused
//!   initialization) opens the standard CPAL shared stream instead, and the reason is logged and
//!   shown on the Audio page, as for exclusive mode.
//!
//! The render thread, its event loop, the callback and its MMCSS "Pro Audio" registration are
//! exclusive mode's ([`ExclusiveStream`]). Only [`SharedEndpoint`] and its [`Session`] touch the
//! operating system, and only on Windows (`wasapi`); the decisions here are tested with a
//! scripted endpoint on every platform.

use std::sync::Arc;
use std::time::Duration;

use cpal::{
    BufferSize, Data, DeviceDescription, DeviceDescriptionBuilder, DeviceId, Error, ErrorKind,
    InputCallbackInfo, OutputCallbackInfo, SampleFormat, StreamConfig, SupportedBufferSize,
    SupportedStreamConfig, SupportedStreamConfigRange,
};

use super::{ExclusiveStream, Layout, Mode, Session, LAYOUTS, MAX_PERIOD_MS, OPEN_TIMEOUT};
use crate::audio::shared_period::ms;
pub(crate) use crate::audio::shared_period::{EnginePeriod, EnginePeriods, PeriodSlot};

#[cfg(windows)]
pub(crate) mod wasapi;

/// A low-latency shared WASAPI stream.
pub(crate) const LOW_LATENCY: Mode = Mode {
    thread: "audio-out low-latency",
    name: "low-latency shared",
};

impl EnginePeriods {
    /// The table as reported, or why it is no use: nonsense values, or no period shorter
    /// than the default (a driver without small-buffer support).
    pub(crate) fn usable(self, rate: u32) -> Result<Self, Error> {
        let Self {
            default,
            fundamental,
            min,
            max,
        } = self;
        if fundamental == 0 || min == 0 || min > max {
            return Err(Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!(
                    "the Windows audio engine reported unusable periods (minimum {min}, maximum {max}, step {fundamental} frames)"
                ),
            ));
        }
        if min >= default {
            return Err(Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!(
                    "the output's driver offers no period shorter than the standard {default} frames ({:.2} ms)",
                    ms(default, rate)
                ),
            ));
        }
        Ok(self)
    }
}

/// The period to ask the engine for, in frames at the mix rate: the Audio page's buffer size
/// rounded up to a multiple of the fundamental period (never shorter than the buffer chosen),
/// then kept between the minimum and the maximum; the minimum for "Device setting".
/// Windows documents the minimum and the maximum as allowed periods themselves.
pub(crate) fn engine_period(buffer: BufferSize, periods: EnginePeriods) -> u32 {
    let EnginePeriods {
        fundamental,
        min,
        max,
        ..
    } = periods;
    let wanted = match buffer {
        BufferSize::Fixed(frames) => frames,
        BufferSize::Default => min,
    };
    let step = fundamental.max(1);
    wanted
        .div_ceil(step)
        .saturating_mul(step)
        .clamp(min, max.max(min))
}

/// How the engine's mix format encodes its samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    Float,
    Pcm,
    /// Anything else: compressed, or a sub-format Recordbox does not know.
    Other,
}

/// Format tags from the Windows SDK's mmreg.h (`wasapi.rs` checks them against windows-rs).
pub(crate) mod format_tag {
    pub(crate) const PCM: u16 = 0x0001;
    pub(crate) const IEEE_FLOAT: u16 = 0x0003;
    pub(crate) const EXTENSIBLE: u16 = 0xFFFE;
}

/// The engine's mix format, as `GetMixFormat` describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MixFormat {
    pub(crate) channels: u16,
    pub(crate) rate: u32,
    pub(crate) encoding: Encoding,
    /// `wBitsPerSample`: the size of each sample's container.
    pub(crate) container_bits: u16,
    /// The bits that carry signal (an extensible format's `wValidBitsPerSample`).
    pub(crate) valid_bits: u16,
    pub(crate) block_align: u16,
}

impl MixFormat {
    /// From a WAVEFORMATEX's fields. `extensible` is a WAVEFORMATEXTENSIBLE's valid bits and
    /// the encoding its sub-format names, when the tag is `WAVE_FORMAT_EXTENSIBLE` and the
    /// extension is complete.
    pub(crate) fn from_wave(
        tag: u16,
        channels: u16,
        rate: u32,
        bits: u16,
        block_align: u16,
        extensible: Option<(u16, Encoding)>,
    ) -> Self {
        let (encoding, valid_bits) = match (tag, extensible) {
            // A zero valid-bit count means every bit of the container (ksmedia.h).
            (format_tag::EXTENSIBLE, Some((valid, encoding))) => {
                (encoding, if valid == 0 { bits } else { valid })
            }
            (format_tag::IEEE_FLOAT, _) => (Encoding::Float, bits),
            (format_tag::PCM, _) => (Encoding::Pcm, bits),
            _ => (Encoding::Other, bits),
        };
        Self {
            channels,
            rate,
            encoding,
            container_bits: bits,
            valid_bits,
            block_align,
        }
    }

    /// The layout the callback writes, or why Recordbox cannot write this format without a
    /// conversion: the shared stream gets no conversion from Windows.
    pub(crate) fn layout(self) -> Result<Layout, Error> {
        let float = match self.encoding {
            Encoding::Float => true,
            Encoding::Pcm => false,
            Encoding::Other => return Err(self.refusal()),
        };
        LAYOUTS
            .into_iter()
            .find(|layout| {
                super::wave_layout(*layout, self.channels, self.rate).is_some_and(|wave| {
                    wave.float == float
                        && wave.container_bits == self.container_bits
                        && wave.valid_bits == self.valid_bits
                        && wave.block_align == self.block_align
                })
            })
            .ok_or_else(|| self.refusal())
    }

    fn refusal(self) -> Error {
        let bits = (self.container_bits, self.valid_bits);
        let what = match self.encoding {
            Encoding::Float => format!("{}-bit float", bits.0),
            Encoding::Pcm if bits.0 != bits.1 => {
                format!("{}-bit PCM in {}-bit containers", bits.1, bits.0)
            }
            Encoding::Pcm => format!("{}-bit PCM", bits.0),
            Encoding::Other => "a format other than PCM or float".to_owned(),
        };
        Error::with_message(
            ErrorKind::UnsupportedConfig,
            format!(
                "the Windows audio engine mixes in {what} ({} channels at {} Hz), which Recordbox cannot write without conversion",
                self.channels, self.rate
            ),
        )
    }
}

/// Low-latency shared mode plays at the engine's rate only. A rate chosen on the Audio page
/// (0 is "Device setting") that the engine does not run at needs the standard shared stream,
/// which converts it.
pub(crate) fn rate_check(wanted: u32, engine: u32) -> Result<(), Error> {
    if wanted == 0 || wanted == engine {
        return Ok(());
    }
    Err(Error::with_message(
        ErrorKind::UnsupportedConfig,
        format!(
            "the Windows audio engine runs at {engine} Hz and low-latency shared mode cannot convert {wanted} Hz; choose {engine} Hz or Device setting"
        ),
    ))
}

/// Frames to write after an event: what fits in the buffer, at most one period, so no more
/// than one period waits in front of the engine.
pub(crate) fn frames_to_write(buffer_frames: u32, padding: u32, period: u32) -> u32 {
    buffer_frames.saturating_sub(padding).min(period)
}

/// WASAPI results that only low-latency shared streams meet, with the values from the
/// Windows SDK's audioclient.h and winerror.h (`wasapi.rs` checks them against windows-rs).
pub(crate) mod hresult {
    pub(crate) const CPUUSAGE_EXCEEDED: u32 = 0x8889_0017;
    pub(crate) const ENGINE_PERIODICITY_LOCKED: u32 = 0x8889_0028;
    pub(crate) const ENGINE_FORMAT_LOCKED: u32 = 0x8889_0029;
    /// `E_NOINTERFACE`: no `IAudioClient3` before Windows 10.
    pub(crate) const NO_INTERFACE: u32 = 0x8000_4002;
}

/// What a WASAPI result means for a low-latency shared stream: removal, a refusal that
/// falls back to the standard shared stream, or a reset that rebuilds the stream.
pub(crate) fn failure_for(code: u32) -> Error {
    use super::hresult::*;
    use hresult::*;
    let (kind, why) = match code {
        DEVICE_INVALIDATED => (ErrorKind::DeviceNotAvailable, "the output was disconnected"),
        DEVICE_IN_USE => (
            ErrorKind::DeviceBusy,
            "another application is using the output exclusively",
        ),
        NO_INTERFACE => (
            ErrorKind::UnsupportedOperation,
            "this version of Windows has no low-latency shared mode (IAudioClient3 needs Windows 10 or later)",
        ),
        INVALID_DEVICE_PERIOD => (
            ErrorKind::UnsupportedConfig,
            "the Windows audio engine refused the period",
        ),
        ENGINE_PERIODICITY_LOCKED => (
            ErrorKind::UnsupportedConfig,
            "another application has locked the Windows audio engine's period",
        ),
        ENGINE_FORMAT_LOCKED => (
            ErrorKind::UnsupportedConfig,
            "another application has locked the Windows audio engine's format",
        ),
        UNSUPPORTED_FORMAT => (
            ErrorKind::UnsupportedConfig,
            "the Windows audio engine refused its own mix format",
        ),
        SERVICE_NOT_RUNNING => (
            ErrorKind::HostUnavailable,
            "the Windows audio service is not running",
        ),
        CPUUSAGE_EXCEEDED => (
            ErrorKind::ResourceExhausted,
            "the Windows audio engine exceeded its CPU budget",
        ),
        RESOURCES_INVALIDATED | ENDPOINT_CREATE_FAILED => {
            (ErrorKind::StreamInvalidated, "the output was reset")
        }
        _ => (
            ErrorKind::BackendError,
            "WASAPI refused the low-latency shared stream",
        ),
    };
    Error::with_message(kind, format!("{why} (0x{code:08X})"))
}

/// A shared WASAPI endpoint that can be opened at a period of its own (`IAudioClient3`).
pub(crate) trait SharedEndpoint: Send + Sync + 'static {
    /// The engine's mix format and the periods it allows for it. Runs on the caller's thread.
    fn probe(&self) -> Result<(MixFormat, EnginePeriods), Error>;
    /// Opens a shared stream in `mix` at `period` frames. Runs on the render thread, which
    /// then owns the session. The session's `period_frames` is the period it opened at (another
    /// application's, if one locked the engine first); its `running_period` tells the engine's
    /// period once the stream has started.
    fn open(&self, mix: MixFormat, period: u32) -> Result<Box<dyn Session>, Error>;
}

/// The selected endpoint, as a CPAL device whose streams open in low-latency shared mode.
#[derive(Clone)]
pub(crate) struct LowLatencyDevice {
    name: String,
    id: DeviceId,
    mix: MixFormat,
    layout: Layout,
    periods: EnginePeriods,
    endpoint: Arc<dyn SharedEndpoint>,
    report: PeriodSlot,
}

// CPAL devices compare and hash by identity, and print as their name.
impl PartialEq for LowLatencyDevice {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for LowLatencyDevice {}

impl std::hash::Hash for LowLatencyDevice {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl std::fmt::Debug for LowLatencyDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LowLatencyDevice")
            .field("name", &self.name)
            .field("id", &self.id)
            .field("mix", &self.mix)
            .field("periods", &self.periods)
            .finish()
    }
}

impl std::fmt::Display for LowLatencyDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

impl LowLatencyDevice {
    /// The low-latency twin of a shared output, or why it has none. The checks run from what
    /// the user cannot change to what they can: Windows and the driver, the mix format (set
    /// in Windows Sound settings), then the rate chosen on the Audio page.
    pub(crate) fn probe(
        name: String,
        id: DeviceId,
        endpoint: Arc<dyn SharedEndpoint>,
        wanted_rate: u32,
    ) -> Result<Self, Error> {
        let (mix, periods) = endpoint.probe()?;
        let periods = periods.usable(mix.rate)?;
        let layout = mix.layout()?;
        rate_check(wanted_rate, mix.rate)?;
        Ok(Self {
            name,
            id,
            mix,
            layout,
            periods,
            endpoint,
            report: PeriodSlot::default(),
        })
    }

    /// Where the next stream leaves the period it got.
    pub(crate) fn report(&self) -> PeriodSlot {
        self.report.clone()
    }

    /// Any buffer size from the Audio page is accepted: [`engine_period`] maps it to a period
    /// the engine allows, and the Audio page shows the period delivered.
    fn buffer_range(&self) -> SupportedBufferSize {
        SupportedBufferSize::Range {
            min: 1,
            max: (self.mix.rate * MAX_PERIOD_MS / 1000).max(self.periods.max),
        }
    }
}

impl cpal::traits::DeviceTrait for LowLatencyDevice {
    type SupportedInputConfigs = std::iter::Empty<SupportedStreamConfigRange>;
    type SupportedOutputConfigs = std::vec::IntoIter<SupportedStreamConfigRange>;
    type Stream = ExclusiveStream;

    fn description(&self) -> Result<DeviceDescription, Error> {
        Ok(DeviceDescriptionBuilder::new(&self.name)
            .driver("WASAPI low-latency shared")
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
        Ok(vec![SupportedStreamConfigRange::new(
            self.mix.channels,
            self.mix.rate,
            self.mix.rate,
            self.buffer_range(),
            self.layout.sample,
        )]
        .into_iter())
    }

    fn default_input_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(Error::new(ErrorKind::UnsupportedOperation))
    }

    fn default_output_config(&self) -> Result<SupportedStreamConfig, Error> {
        Ok(SupportedStreamConfig::new(
            self.mix.channels,
            self.mix.rate,
            self.buffer_range(),
            self.layout.sample,
        ))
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
        use cpal::traits::StreamTrait;
        *self.report.lock() = None;
        let mix = self.mix;
        if config.channels != mix.channels
            || config.sample_rate != mix.rate
            || format != self.layout.sample
        {
            return Err(Error::with_message(
                ErrorKind::UnsupportedConfig,
                format!(
                    "low-latency shared mode plays only the Windows audio engine's mix format ({} channels, {:?} at {} Hz)",
                    mix.channels, self.layout.sample, mix.rate
                ),
            ));
        }
        let period = engine_period(config.buffer_size, self.periods);
        let endpoint = self.endpoint.clone();
        let slot = self.report.clone();
        let stream = ExclusiveStream::spawn(
            LOW_LATENCY,
            move || {
                endpoint
                    .open(mix, period)
                    .map(|session| Box::new(Reporting { session, slot }) as Box<dyn Session>)
            },
            self.layout,
            mix.channels,
            mix.rate,
            timeout.unwrap_or(OPEN_TIMEOUT).min(OPEN_TIMEOUT),
            data,
            error,
        )?;
        *self.report.lock() = Some(EnginePeriod {
            requested: match config.buffer_size {
                BufferSize::Fixed(frames) => Some(frames),
                BufferSize::Default => None,
            },
            asked: period,
            delivered: stream.buffer_size().unwrap_or(period),
            periods: self.periods,
            rate: mix.rate,
        });
        Ok(stream)
    }
}

/// A low-latency session that leaves the period the engine runs at, once the stream has
/// started, where the Audio page reads it. Everything else passes straight through.
struct Reporting {
    session: Box<dyn Session>,
    slot: PeriodSlot,
}

impl Session for Reporting {
    fn period_frames(&self) -> u32 {
        self.session.period_frames()
    }

    fn latency(&self) -> Duration {
        self.session.latency()
    }

    fn start(&mut self) -> Result<(), Error> {
        self.session.start()?;
        // Not per period: once when playing starts or resumes, before the first event.
        if let Some(running) = self.session.running_period() {
            if let Some(report) = self.slot.lock().as_mut() {
                report.delivered = running;
            }
        }
        Ok(())
    }

    fn stop(&mut self) {
        self.session.stop();
    }

    fn wait(&mut self, timeout: Duration) -> Result<bool, Error> {
        self.session.wait(timeout)
    }

    fn ready_frames(&mut self) -> Result<u32, Error> {
        self.session.ready_frames()
    }

    fn running_period(&mut self) -> Option<u32> {
        self.session.running_period()
    }

    fn buffer(&mut self) -> Result<*mut u8, Error> {
        self.session.buffer()
    }

    fn submit(&mut self, silent: bool) -> Result<(), Error> {
        self.session.submit(silent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::traits::{DeviceTrait, StreamTrait};
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    /// Synthetic engine tables in the shape Windows reports them. The 44.1 kHz one is the
    /// example in Microsoft's `InitializeSharedAudioStream` reference; the others follow the
    /// inbox HD Audio driver's documented range (128 to 480 frames at 48 kHz) and a USB
    /// interface stepping in whole milliseconds. None is a measurement of a real device.
    const AT_44K: EnginePeriods = EnginePeriods {
        default: 448,
        fundamental: 4,
        min: 48,
        max: 448,
    };
    const AT_48K: EnginePeriods = EnginePeriods {
        default: 480,
        fundamental: 32,
        min: 128,
        max: 480,
    };
    const AT_96K: EnginePeriods = EnginePeriods {
        default: 960,
        fundamental: 32,
        min: 256,
        max: 960,
    };
    const USB_48K: EnginePeriods = EnginePeriods {
        default: 480,
        fundamental: 48,
        min: 48,
        max: 480,
    };

    fn float_mix(channels: u16, rate: u32) -> MixFormat {
        MixFormat::from_wave(
            format_tag::EXTENSIBLE,
            channels,
            rate,
            32,
            channels * 4,
            Some((32, Encoding::Float)),
        )
    }

    #[test]
    fn buffer_sizes_become_allowed_engine_periods_at_44_48_and_96_khz() {
        let fixed = BufferSize::Fixed;
        for (periods, buffer, period) in [
            // 44.1 kHz, 4-frame steps from 48 to 448 frames.
            (AT_44K, 64, 64),
            (AT_44K, 128, 128),
            (AT_44K, 130, 132),
            (AT_44K, 32, 48),
            (AT_44K, 1024, 448),
            (AT_44K, 2048, 448),
            // 48 kHz, 32-frame steps from 128 to 480 frames.
            (AT_48K, 64, 128),
            (AT_48K, 128, 128),
            (AT_48K, 200, 224),
            (AT_48K, 256, 256),
            (AT_48K, 512, 480),
            // 96 kHz: the same 2.67 ms minimum is 256 frames.
            (AT_96K, 64, 256),
            (AT_96K, 256, 256),
            (AT_96K, 300, 320),
            (AT_96K, 1024, 960),
            // A driver stepping in whole milliseconds.
            (USB_48K, 64, 96),
            (USB_48K, 128, 144),
            (USB_48K, 48, 48),
        ] {
            let got = engine_period(fixed(buffer), periods);
            assert_eq!(got, period, "{buffer} frames with {periods:?}");
            assert_eq!(got % periods.fundamental, 0, "a multiple of the step");
            assert!((periods.min..=periods.max).contains(&got));
        }
        // "Device setting" asks for the smallest period the driver allows.
        assert_eq!(engine_period(BufferSize::Default, AT_44K), 48);
        assert_eq!(engine_period(BufferSize::Default, AT_48K), 128);
        assert_eq!(engine_period(BufferSize::Default, AT_96K), 256);
        // Frames stay frames at the mix rate; the readout converts them to time.
        assert!((ms(128, 48_000) - 2.6667).abs() < 1e-3);
        assert!((ms(48, 44_100) - 1.0884).abs() < 1e-3);
        assert!((ms(256, 96_000) - 2.6667).abs() < 1e-3);
        // A zero step from a broken driver is treated as one frame, not a division by zero.
        let broken = EnginePeriods {
            fundamental: 0,
            ..AT_48K
        };
        assert_eq!(engine_period(fixed(200), broken), 200);
        assert_eq!(engine_period(fixed(u32::MAX), AT_44K), 448);
    }

    #[test]
    fn only_drivers_with_small_periods_qualify() {
        assert_eq!(AT_48K.usable(48_000).unwrap(), AT_48K);
        // An older driver: the engine offers its 10 ms period only.
        let standard = EnginePeriods {
            default: 480,
            fundamental: 480,
            min: 480,
            max: 480,
        };
        let refused = standard.usable(48_000).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UnsupportedConfig);
        assert!(
            refused
                .message()
                .unwrap()
                .contains("no period shorter than the standard 480 frames (10.00 ms)"),
            "{refused}"
        );
        for nonsense in [
            EnginePeriods {
                fundamental: 0,
                ..AT_48K
            },
            EnginePeriods { min: 0, ..AT_48K },
            EnginePeriods {
                min: 500,
                max: 480,
                ..AT_48K
            },
        ] {
            assert_eq!(
                nonsense.usable(48_000).unwrap_err().kind(),
                ErrorKind::UnsupportedConfig,
                "{nonsense:?}"
            );
        }
    }

    #[test]
    fn the_mix_format_is_written_as_it_is_or_refused() {
        use format_tag::*;
        let f32_layout = LAYOUTS[0];
        assert_eq!(float_mix(2, 48_000).layout().unwrap(), f32_layout);
        assert_eq!(float_mix(8, 96_000).layout().unwrap(), f32_layout);
        // Plain WAVEFORMATEX tags.
        let plain_float = MixFormat::from_wave(IEEE_FLOAT, 2, 44_100, 32, 8, None);
        assert_eq!(plain_float.encoding, Encoding::Float);
        assert_eq!(plain_float.layout().unwrap(), f32_layout);
        let pcm16 = MixFormat::from_wave(PCM, 2, 48_000, 16, 4, None);
        assert_eq!(pcm16.layout().unwrap().sample, SampleFormat::I16);
        // 24 bits in a 32-bit container, and an extension that says "all bits" with zero.
        let pcm24in32 =
            MixFormat::from_wave(EXTENSIBLE, 2, 48_000, 32, 8, Some((24, Encoding::Pcm)));
        assert_eq!(
            pcm24in32.layout().unwrap(),
            Layout {
                sample: SampleFormat::I32,
                valid_bits: 24
            }
        );
        let pcm32 = MixFormat::from_wave(EXTENSIBLE, 2, 48_000, 32, 8, Some((0, Encoding::Pcm)));
        assert_eq!(pcm32.valid_bits, 32);
        assert_eq!(
            pcm32.layout().unwrap(),
            Layout {
                sample: SampleFormat::I32,
                valid_bits: 32
            }
        );
        // What would need a conversion Recordbox does not have.
        for (mix, says) in [
            (
                MixFormat::from_wave(PCM, 2, 48_000, 24, 6, None),
                "24-bit PCM",
            ),
            (
                MixFormat::from_wave(PCM, 2, 48_000, 8, 2, None),
                "8-bit PCM",
            ),
            (
                MixFormat::from_wave(IEEE_FLOAT, 2, 48_000, 64, 16, None),
                "64-bit float",
            ),
            (
                MixFormat::from_wave(EXTENSIBLE, 2, 48_000, 32, 8, Some((20, Encoding::Pcm))),
                "20-bit PCM in 32-bit containers",
            ),
            (
                MixFormat::from_wave(EXTENSIBLE, 2, 48_000, 32, 8, Some((32, Encoding::Other))),
                "a format other than PCM or float",
            ),
            // A truncated extension says nothing about its samples.
            (
                MixFormat::from_wave(EXTENSIBLE, 2, 48_000, 32, 8, None),
                "a format other than PCM or float",
            ),
            (
                MixFormat::from_wave(0x0055, 2, 48_000, 0, 1, None),
                "a format other than PCM or float",
            ),
            // A block size that does not match the channels.
            (
                MixFormat::from_wave(IEEE_FLOAT, 2, 48_000, 32, 4, None),
                "32-bit float",
            ),
            (
                MixFormat::from_wave(IEEE_FLOAT, 0, 48_000, 32, 0, None),
                "32-bit float",
            ),
        ] {
            let refused = mix.layout().unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::UnsupportedConfig, "{mix:?}");
            let message = refused.message().unwrap();
            assert!(message.contains(says), "{message}");
            assert!(message.contains("without conversion"), "{message}");
        }
    }

    #[test]
    fn a_rate_the_engine_does_not_run_at_falls_back() {
        assert!(rate_check(0, 48_000).is_ok(), "Device setting");
        assert!(rate_check(48_000, 48_000).is_ok());
        let refused = rate_check(44_100, 48_000).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UnsupportedConfig);
        assert!(refused
            .message()
            .unwrap()
            .contains("choose 48000 Hz or Device setting"));
    }

    #[test]
    fn each_event_writes_what_fits_and_at_most_one_period() {
        assert_eq!(frames_to_write(256, 0, 128), 128);
        assert_eq!(frames_to_write(256, 128, 128), 128);
        assert_eq!(frames_to_write(256, 200, 128), 56);
        assert_eq!(frames_to_write(256, 256, 128), 0);
        assert_eq!(
            frames_to_write(256, 300, 128),
            0,
            "a padding past the buffer"
        );
    }

    #[test]
    fn shared_failures_map_to_loss_refusal_or_rebuild() {
        use super::super::hresult::*;
        use hresult::*;
        for (code, kind) in [
            (DEVICE_INVALIDATED, ErrorKind::DeviceNotAvailable),
            (DEVICE_IN_USE, ErrorKind::DeviceBusy),
            (NO_INTERFACE, ErrorKind::UnsupportedOperation),
            (INVALID_DEVICE_PERIOD, ErrorKind::UnsupportedConfig),
            (ENGINE_PERIODICITY_LOCKED, ErrorKind::UnsupportedConfig),
            (ENGINE_FORMAT_LOCKED, ErrorKind::UnsupportedConfig),
            (UNSUPPORTED_FORMAT, ErrorKind::UnsupportedConfig),
            (SERVICE_NOT_RUNNING, ErrorKind::HostUnavailable),
            (CPUUSAGE_EXCEEDED, ErrorKind::ResourceExhausted),
            (RESOURCES_INVALIDATED, ErrorKind::StreamInvalidated),
            (ENDPOINT_CREATE_FAILED, ErrorKind::StreamInvalidated),
            (0x8000_4005, ErrorKind::BackendError),
        ] {
            let failure = failure_for(code);
            assert_eq!(failure.kind(), kind, "{code:08X}");
            let message = failure.message().unwrap();
            assert!(message.contains(&format!("0x{code:08X}")), "{message}");
            assert!(!message.contains("exclusive stream"), "{message}");
        }
        assert!(failure_for(NO_INTERFACE)
            .message()
            .unwrap()
            .contains("Windows 10"));
    }

    #[test]
    fn the_period_note_says_what_decided_it() {
        let report = |requested, asked, delivered| EnginePeriod {
            requested,
            asked,
            delivered,
            periods: AT_48K,
            rate: 48_000,
        };
        assert_eq!(
            report(Some(128), 128, 128).describe(),
            "Engine period 128 frames (2.67 ms)"
        );
        assert!(!report(Some(128), 128, 128).held());
        assert_eq!(
            report(Some(64), 128, 128).describe(),
            "Engine period 128 frames (2.67 ms), the driver's smallest"
        );
        assert_eq!(
            report(None, 128, 128).describe(),
            "Engine period 128 frames (2.67 ms), the driver's smallest"
        );
        assert_eq!(
            report(Some(1024), 480, 480).describe(),
            "Engine period 480 frames (10.00 ms), the engine's largest"
        );
        assert_eq!(
            report(Some(200), 224, 224).describe(),
            "Engine period 224 frames (4.67 ms), the next multiple of 32 frames"
        );
        // Another application started the engine at its default period first.
        let held = report(Some(128), 128, 480);
        assert!(held.held());
        assert_eq!(
            held.describe(),
            "Engine period 480 frames (10.00 ms), held there by another application (asked for 128 frames); close it and reopen the output"
        );
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Step {
        Open(u32),
        Start,
        Block(u32, bool),
        Stop,
    }

    /// A scripted engine: its probe answers, and what opening and each event give.
    struct Engine {
        probe: Result<(MixFormat, EnginePeriods), ErrorKind>,
        open_error: Option<ErrorKind>,
        /// The period another application holds the engine at, known when the stream opens
        /// (Windows: `AUDCLNT_E_ENGINE_PERIODICITY_LOCKED`, then joining that period).
        held: Option<u32>,
        /// The period the engine turns out to run at once the stream has started.
        running: Option<u32>,
        /// Frames free after successive events, repeated; empty: a full period each time.
        free: Vec<u32>,
        log: Arc<Mutex<Vec<Step>>>,
        /// Sessions open now, and the most ever open together.
        open: Arc<(
            std::sync::atomic::AtomicUsize,
            std::sync::atomic::AtomicUsize,
        )>,
    }

    struct EngineSession {
        period: u32,
        running: Option<u32>,
        pending: u32,
        free: Vec<u32>,
        events: usize,
        buffer: Vec<f32>,
        log: Arc<Mutex<Vec<Step>>>,
        open: Arc<(
            std::sync::atomic::AtomicUsize,
            std::sync::atomic::AtomicUsize,
        )>,
    }

    impl Drop for EngineSession {
        fn drop(&mut self) {
            self.open.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    impl SharedEndpoint for Engine {
        fn probe(&self) -> Result<(MixFormat, EnginePeriods), Error> {
            self.probe
                .map_err(|kind| Error::with_message(kind, "scripted probe failure"))
        }
        fn open(&self, mix: MixFormat, period: u32) -> Result<Box<dyn Session>, Error> {
            self.log.lock().push(Step::Open(period));
            if let Some(kind) = self.open_error {
                return Err(Error::with_message(kind, "scripted open refusal"));
            }
            let period = self.held.unwrap_or(period);
            let now = self.open.0.fetch_add(1, Ordering::AcqRel) + 1;
            self.open.1.fetch_max(now, Ordering::AcqRel);
            Ok(Box::new(EngineSession {
                period,
                running: self.running,
                pending: period,
                free: self.free.clone(),
                events: 0,
                buffer: vec![0.0; 2048 * usize::from(mix.channels)],
                log: self.log.clone(),
                open: self.open.clone(),
            }))
        }
    }

    impl Session for EngineSession {
        fn period_frames(&self) -> u32 {
            self.period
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
            std::thread::sleep(Duration::from_millis(1));
            Ok(true)
        }
        fn running_period(&mut self) -> Option<u32> {
            let running = self.running?;
            self.period = self.period.max(running);
            Some(running)
        }
        fn ready_frames(&mut self) -> Result<u32, Error> {
            let free = if self.free.is_empty() {
                self.period
            } else {
                self.free[self.events % self.free.len()]
            };
            self.events += 1;
            self.pending = frames_to_write(
                self.period * 2,
                self.period * 2 - free.min(self.period * 2),
                self.period,
            );
            Ok(self.pending)
        }
        fn buffer(&mut self) -> Result<*mut u8, Error> {
            Ok(self.buffer.as_mut_ptr().cast())
        }
        fn submit(&mut self, silent: bool) -> Result<(), Error> {
            self.log.lock().push(Step::Block(self.pending, silent));
            Ok(())
        }
    }

    fn engine(periods: EnginePeriods) -> Engine {
        Engine {
            probe: Ok((float_mix(2, 48_000), periods)),
            open_error: None,
            held: None,
            running: None,
            free: Vec::new(),
            log: Default::default(),
            open: Default::default(),
        }
    }

    fn twin(engine: Engine, wanted_rate: u32) -> Result<LowLatencyDevice, Error> {
        LowLatencyDevice::probe(
            "Speakers (test)".into(),
            DeviceId::new(cpal::HostId::Custom, "{low-latency}"),
            Arc::new(engine),
            wanted_rate,
        )
    }

    #[test]
    fn every_reason_to_fall_back_is_found_before_a_stream_opens() {
        // Windows before 10, or an endpoint that does not offer IAudioClient3.
        let mut old = engine(AT_48K);
        old.probe = Err(ErrorKind::UnsupportedOperation);
        let refused = twin(old, 0).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UnsupportedOperation);
        // A driver without small periods.
        let standard = engine(EnginePeriods {
            default: 480,
            fundamental: 480,
            min: 480,
            max: 480,
        });
        assert!(twin(standard, 0)
            .unwrap_err()
            .message()
            .unwrap()
            .contains("no period shorter"));
        // A mix format that needs a conversion.
        let mut packed = engine(AT_48K);
        packed.probe = Ok((
            MixFormat::from_wave(format_tag::PCM, 2, 48_000, 24, 6, None),
            AT_48K,
        ));
        assert!(twin(packed, 0)
            .unwrap_err()
            .message()
            .unwrap()
            .contains("24-bit PCM"));
        // A rate the engine does not run at.
        assert!(twin(engine(AT_48K), 44_100)
            .unwrap_err()
            .message()
            .unwrap()
            .contains("runs at 48000 Hz"));
        // The driver's limits come first: a user cannot fix them by choosing another rate.
        let both = engine(EnginePeriods {
            default: 480,
            fundamental: 480,
            min: 480,
            max: 480,
        });
        assert!(twin(both, 44_100)
            .unwrap_err()
            .message()
            .unwrap()
            .contains("no period shorter"));
        // Everything in order: the device offers the mix format and any buffer size.
        let device = twin(engine(AT_48K), 48_000).unwrap();
        let config = device.default_output_config().unwrap();
        assert_eq!(
            (
                config.channels(),
                config.sample_rate(),
                config.sample_format()
            ),
            (2, 48_000, SampleFormat::F32)
        );
        assert_eq!(
            config.buffer_size(),
            &SupportedBufferSize::Range { min: 1, max: 2400 }
        );
        assert_eq!(device.supported_output_configs().unwrap().count(), 1);
        assert_eq!(device.id().unwrap().id(), "{low-latency}");
        assert!(!device.supports_input() && device.supports_output());
    }

    static PANICS: AtomicU64 = AtomicU64::new(0);

    /// Opens a stream through the player's regular output path and lets it play a few events.
    fn play(engine: Engine, buffer: BufferSize) -> (Option<EnginePeriod>, Vec<Step>) {
        let log = engine.log.clone();
        let device = twin(engine, 0).unwrap();
        let report = device.report();
        let device = cpal::Device::from(cpal::platform::CustomDevice::from_device(device));
        let supported = device.default_output_config().unwrap();
        let mut config = supported.config();
        config.buffer_size = buffer;
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = calls.clone();
        let stream = crate::audio::build_output_stream(
            &device,
            &config,
            supported.sample_format(),
            supported.buffer_size(),
            move |out: &mut [f32]| {
                counted.fetch_add(1, Ordering::Relaxed);
                out.fill(0.25);
            },
            crate::audio::OutputFaults::preview(&PANICS),
            |_, _, _| {},
            |e| panic!("unexpected stream error: {e}"),
        )
        .unwrap();
        stream.play().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.load(Ordering::Relaxed) < 6 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        drop(stream);
        let period = *report.lock();
        let steps = log.lock().clone();
        (period, steps)
    }

    #[test]
    fn the_stream_asks_for_the_period_and_reports_what_the_engine_runs_at() {
        let (period, steps) = play(engine(AT_48K), BufferSize::Fixed(200));
        assert_eq!(
            period,
            Some(EnginePeriod {
                requested: Some(200),
                asked: 224,
                delivered: 224,
                periods: AT_48K,
                rate: 48_000
            })
        );
        assert_eq!(
            &steps[..3],
            [Step::Open(224), Step::Block(224, true), Step::Start],
            "one silent period is queued before the engine starts"
        );
        assert_eq!(steps.last(), Some(&Step::Stop));
        assert!(steps[3..steps.len() - 1]
            .iter()
            .all(|step| *step == Step::Block(224, false)));

        // Another application holds the engine at 10 ms: the stream plays at that period and
        // says so.
        let mut held = engine(AT_48K);
        held.held = Some(480);
        let (period, steps) = play(held, BufferSize::Fixed(128));
        let period = period.unwrap();
        assert_eq!((period.asked, period.delivered), (128, 480));
        assert!(period.held());
        assert_eq!(steps[0], Step::Open(128));
        assert!(steps.contains(&Step::Block(480, false)));

        // The engine accepted the period but runs at another once the stream has started:
        // the report says so, and each event takes the engine's whole period.
        let mut late = engine(AT_48K);
        late.running = Some(480);
        let (period, steps) = play(late, BufferSize::Fixed(128));
        let period = period.unwrap();
        assert_eq!((period.asked, period.delivered), (128, 480));
        assert!(period.held());
        assert_eq!(
            &steps[..3],
            [Step::Open(128), Step::Block(128, true), Step::Start]
        );
        assert!(steps.contains(&Step::Block(480, false)), "{steps:?}");
    }

    #[test]
    fn a_full_buffer_skips_the_event_and_a_partial_one_gets_a_shorter_block() {
        let mut partial = engine(AT_48K);
        partial.free = vec![128, 64, 0];
        let (_, steps) = play(partial, BufferSize::Default);
        assert_eq!(
            steps[0],
            Step::Open(128),
            "Device setting asks for the minimum"
        );
        let blocks: Vec<_> = steps
            .iter()
            .filter_map(|step| match step {
                Step::Block(frames, false) => Some(*frames),
                _ => None,
            })
            .collect();
        assert!(blocks.len() >= 4, "{blocks:?}");
        assert!(
            blocks.iter().all(|frames| [128, 64].contains(frames)),
            "{blocks:?}"
        );
        assert!(blocks.contains(&64));
    }

    #[test]
    fn a_refused_open_or_another_format_fails_before_play() {
        for kind in [ErrorKind::UnsupportedConfig, ErrorKind::DeviceBusy] {
            let mut refusing = engine(AT_48K);
            refusing.open_error = Some(kind);
            let device = twin(refusing, 0).unwrap();
            let config = StreamConfig {
                channels: 2,
                sample_rate: 48_000,
                buffer_size: BufferSize::Fixed(128),
            };
            let failure = device
                .build_output_stream_raw(
                    config,
                    SampleFormat::F32,
                    |_: &mut Data, _: &OutputCallbackInfo| {},
                    |_| {},
                    None,
                )
                .err()
                .unwrap();
            assert_eq!(failure.kind(), kind);
            assert_eq!(*device.report().lock(), None);
            for (channels, rate, format) in [
                (2, 44_100, SampleFormat::F32),
                (4, 48_000, SampleFormat::F32),
                (2, 48_000, SampleFormat::I16),
            ] {
                let other = device
                    .build_output_stream_raw(
                        StreamConfig {
                            channels,
                            sample_rate: rate,
                            buffer_size: BufferSize::Default,
                        },
                        format,
                        |_: &mut Data, _: &OutputCallbackInfo| {},
                        |_| {},
                        None,
                    )
                    .err()
                    .unwrap();
                assert_eq!(other.kind(), ErrorKind::UnsupportedConfig);
            }
        }
    }

    #[test]
    fn one_shared_block_makes_no_heap_calls() {
        let mut partial = engine(AT_48K);
        partial.free = vec![64];
        let log = partial.log.clone();
        let mut session = partial.open(float_mix(2, 48_000), 128).unwrap();
        let negotiated = super::super::Negotiated {
            layout: LAYOUTS[0],
            channels: 2,
            rate: 48_000,
            period_frames: session.period_frames(),
            latency: session.latency(),
        };
        let mut fill = |data: &mut Data, _: &OutputCallbackInfo| {
            let samples = data.as_slice_mut::<f32>().unwrap();
            assert_eq!(samples.len(), 64 * 2, "a block of the frames that fit");
            samples.fill(0.5);
        };
        log.lock().reserve(64);
        let born = Instant::now();
        let (result, heap_calls) = crate::rt_guard::forbid_alloc(|| {
            super::super::render_period(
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

    fn scripted_player() -> crate::audio::Player {
        // A named route defers opening, so no system device is touched.
        let mut player = crate::audio::Player::with_device(Some("scripted output"), true);
        player.exclusive_twin = None;
        player.shared_twin = None;
        player
    }

    /// The player's twin finder for a scripted engine: a fresh device per open, as on Windows.
    fn finder(engine: impl Fn() -> Engine + Send + Sync + 'static) -> crate::audio::SharedTwin {
        Arc::new(move |_: &cpal::Device| {
            Some(twin(engine(), 0).map(|device| {
                Some(crate::audio::LowLatencyTwin {
                    period: device.report(),
                    device: cpal::Device::from(cpal::platform::CustomDevice::from_device(device)),
                })
            }))
        })
    }

    #[test]
    fn the_player_opens_the_low_latency_twin_and_keeps_its_period_for_the_audio_page() {
        let shared = super::super::tests_support::scripted_device("{low-latency-output}");
        let mut player = scripted_player();
        player.shared_twin = Some(finder(|| engine(AT_48K)));
        player.open_resolved_output(shared).unwrap();
        assert_eq!(player.output_path.host, crate::audio::LOW_LATENCY_HOST);
        let period = player
            .output_path
            .engine_period
            .expect("the period delivered is kept");
        assert_eq!(period.delivered, period.asked);
        assert_eq!(player.output_path.low_latency_fallback, None);
        assert_eq!(player.output_path.exclusive_fallback, None);
        assert!(!player.lost.load(Ordering::Acquire));
    }

    #[test]
    fn a_refused_low_latency_stream_falls_back_to_the_standard_shared_stream_with_its_reason() {
        let shared = super::super::tests_support::scripted_device("{low-latency-fallback}");
        let mut player = scripted_player();
        // The engine refuses to open the stream.
        player.shared_twin = Some(finder(|| {
            let mut refusing = engine(AT_48K);
            refusing.open_error = Some(ErrorKind::UnsupportedConfig);
            refusing
        }));
        player.open_resolved_output(shared.clone()).unwrap();
        assert!(player.stream.is_some());
        assert_ne!(player.output_path.host, crate::audio::LOW_LATENCY_HOST);
        assert_eq!(player.output_path.engine_period, None);
        let reason = player
            .output_path
            .low_latency_fallback
            .clone()
            .expect("the refusal is kept");
        assert!(reason.contains("scripted open refusal"), "{reason}");
        assert!(!player.lost.load(Ordering::Acquire));
        assert!(!player.invalidated.load(Ordering::Acquire));
        // No twin at all: a driver without small periods (or Windows before 10).
        player.shared_twin = Some(finder(|| {
            engine(EnginePeriods {
                default: 480,
                fundamental: 480,
                min: 480,
                max: 480,
            })
        }));
        player.open_resolved_output(shared.clone()).unwrap();
        let reason = player.output_path.low_latency_fallback.clone().unwrap();
        assert!(
            reason.contains("no period shorter than the standard 480 frames"),
            "{reason}"
        );
        // An output of another host (ASIO): no twin, and nothing to report.
        player.shared_twin = Some(Arc::new(|_: &cpal::Device| Some(Ok(None))));
        player.open_resolved_output(shared.clone()).unwrap();
        assert_eq!(player.output_path.low_latency_fallback, None);
        // The mode is off.
        player.shared_twin = None;
        player.open_resolved_output(shared).unwrap();
        assert_eq!(player.output_path.low_latency_fallback, None);
        assert_eq!(player.output_path.engine_period, None);
    }

    #[test]
    fn exclusive_mode_wins_and_a_reopen_releases_the_held_engine_period_first() {
        let shared = super::super::tests_support::scripted_device("{low-latency-reopen}");
        let first = engine(AT_48K);
        let open = first.open.clone();
        let tracked = Arc::new(Mutex::new(Some(first)));
        let mut player = scripted_player();
        let source = tracked.clone();
        let open_for = open.clone();
        player.shared_twin = Some(finder(move || {
            source.lock().take().unwrap_or_else(|| {
                let mut again = engine(AT_48K);
                again.open = open_for.clone();
                again
            })
        }));
        player.open_resolved_output(shared.clone()).unwrap();
        assert_eq!(player.output_path.host, crate::audio::LOW_LATENCY_HOST);
        // A new buffer size reopens the output: the old stream lets the engine go first, so
        // the new one is not held at the old period by Recordbox itself.
        player.open_resolved_output(shared.clone()).unwrap();
        assert_eq!(player.output_path.host, crate::audio::LOW_LATENCY_HOST);
        assert!(!player.output_path.engine_period.unwrap().held());
        assert_eq!(
            open.1.load(Ordering::Acquire),
            1,
            "never two low-latency streams at once"
        );
        // Both modes selected (a hand-edited file): exclusive is tried, low latency is not.
        let exclusive = super::super::tests_support::scripted_device("{low-latency-reopen}");
        player.exclusive_twin = Some(Arc::new(move |_: &cpal::Device| {
            Some(Ok(Some(exclusive.clone())))
        }));
        player.open_resolved_output(shared).unwrap();
        assert_eq!(player.output_path.host, crate::audio::EXCLUSIVE_HOST);
        assert_eq!(player.output_path.engine_period, None);
        drop(player);
        assert_eq!(open.0.load(Ordering::Acquire), 0);
    }
    #[test]
    fn an_unusable_low_latency_choice_keeps_the_standard_stream_playing_while_it_reopens() {
        // Low latency is on but the driver offers no small period (`Some(Err(_))`), or the
        // output belongs to another host (`Some(Ok(None))`): the standard shared stream holds
        // nothing, so a new rate or buffer size opens its replacement first, as without the
        // option, instead of closing it for nothing.
        for (case, choice) in [
            (
                "no small period",
                Arc::new(|_: &cpal::Device| {
                    Some(Err(Error::with_message(
                        ErrorKind::UnsupportedConfig,
                        "no period shorter than the standard 480 frames",
                    )))
                }) as crate::audio::SharedTwin,
            ),
            (
                "another host",
                Arc::new(|_: &cpal::Device| Some(Ok(None))) as crate::audio::SharedTwin,
            ),
        ] {
            let shared = super::super::tests_support::scripted_device("{unusable-low-latency}");
            let refusing = super::super::tests_support::scripted_card(
                "{unusable-low-latency}",
                Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                Some(ErrorKind::UnsupportedConfig),
            );
            let mut player = scripted_player();
            player.shared_twin = Some(choice);
            player.open_resolved_output(shared).unwrap();
            assert_ne!(
                player.output_path.host,
                crate::audio::LOW_LATENCY_HOST,
                "{case}"
            );
            assert!(player.open_resolved_output(refusing).is_err(), "{case}");
            assert!(
                player.stream.is_some(),
                "{case}: the standard stream keeps playing while its replacement is refused"
            );
            assert!(!player.lost.load(Ordering::Acquire), "{case}");
            assert!(!player.invalidated.load(Ordering::Acquire), "{case}");
        }
    }
}
