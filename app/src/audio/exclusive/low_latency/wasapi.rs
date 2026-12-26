//! The Windows side of low-latency shared output (#297): `IAudioClient3` on one WASAPI render
//! endpoint, following Microsoft's "Low Latency Audio" guide and the `IAudioClient3` reference:
//! - `GetSharedModeEnginePeriod`, for the engine's own mix format, gives the allowed periods;
//! - `InitializeSharedAudioStream` asks for one, with `AUDCLNT_STREAMFLAGS_EVENTCALLBACK` (the
//!   only stream flag it accepts) and the mix format exactly as `GetMixFormat` returned it;
//! - after `AUDCLNT_E_ENGINE_PERIODICITY_LOCKED` ("engine is already running at a different
//!   period") the client is released, a new one activated, and initialized at the engine's
//!   current period (`GetCurrentSharedModeEnginePeriod`);
//! - once the stream has started, `GetCurrentSharedModeEnginePeriod` tells the period actually
//!   running (`running_period`). Before the start Windows documents no answer for an engine
//!   that is idle, so a successful initialization is taken to deliver the period asked for;
//! - each event writes what fits (`GetBufferSize - GetCurrentPadding`), at most one period.
//!
//! The COM objects of a session are created and used on the render thread only. Probing uses
//! short-lived objects on the caller's thread.
//!
//! None of this file is compiled outside Windows: Windows CI builds it, and a Windows machine
//! qualifies it (docs/PLAYBACK-PERFORMANCE.md).

use std::sync::Arc;
use std::time::Duration;

use cpal::{Error, ErrorKind};
use windows_audio::core::{Interface, PCWSTR};
use windows_audio::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_audio::Win32::Media::{Audio, KernelStreaming, Multimedia};
use windows_audio::Win32::System::{Com, Threading};

use super::super::wasapi::ComScope;
use super::{
    format_tag, frames_to_write, Encoding, EnginePeriods, LowLatencyDevice, MixFormat,
    SharedEndpoint,
};
use crate::audio::exclusive::Session;

/// The low-latency twin of a WASAPI output: `Ok(None)` for an output of another host (ASIO),
/// `Err` with the reason to use the standard shared stream instead. `wanted_rate` is the rate
/// chosen on the Audio page (0: the device's).
pub(crate) fn device(
    shared: &cpal::Device,
    wanted_rate: u32,
) -> Result<Option<LowLatencyDevice>, Error> {
    use cpal::traits::DeviceTrait;
    let id = shared.id()?;
    if id.host() != cpal::HostId::Wasapi {
        return Ok(None);
    }
    let name = crate::audio::device_label(shared).unwrap_or_default();
    let endpoint = Endpoint {
        id: id.id().encode_utf16().chain(std::iter::once(0)).collect(),
    };
    LowLatencyDevice::probe(name, id, Arc::new(endpoint), wanted_rate).map(Some)
}

// The platform-independent tables in `low_latency.rs` (unit-tested on every platform) must
// carry the SDK's values; these checks fail the Windows build if one drifts.
const _: () = {
    use super::hresult as h;
    assert!(Audio::AUDCLNT_E_CPUUSAGE_EXCEEDED.0 as u32 == h::CPUUSAGE_EXCEEDED);
    assert!(Audio::AUDCLNT_E_ENGINE_PERIODICITY_LOCKED.0 as u32 == h::ENGINE_PERIODICITY_LOCKED);
    assert!(Audio::AUDCLNT_E_ENGINE_FORMAT_LOCKED.0 as u32 == h::ENGINE_FORMAT_LOCKED);
    assert!(windows_audio::Win32::Foundation::E_NOINTERFACE.0 as u32 == h::NO_INTERFACE);
    assert!(Audio::WAVE_FORMAT_PCM == format_tag::PCM as u32);
    assert!(Multimedia::WAVE_FORMAT_IEEE_FLOAT == format_tag::IEEE_FLOAT as u32);
    assert!(KernelStreaming::WAVE_FORMAT_EXTENSIBLE == format_tag::EXTENSIBLE as u32);
};

fn failure(error: windows_audio::core::Error) -> Error {
    super::failure_for(error.code().0 as u32)
}

fn check(result: windows_audio::core::Result<()>) -> Result<(), Error> {
    result.map_err(failure)
}

/// A WAVEFORMATEX from COM's task allocator (`GetMixFormat`, `GetCurrentSharedModeEnginePeriod`),
/// freed with it.
struct TaskFormat(*mut Audio::WAVEFORMATEX);

impl TaskFormat {
    fn as_ptr(&self) -> *const Audio::WAVEFORMATEX {
        self.0
    }

    /// The format's fields. WAVEFORMATEX is packed, so every read is unaligned.
    fn describe(&self) -> MixFormat {
        // SAFETY: COM returned a complete WAVEFORMATEX, followed by `cbSize` extension bytes.
        let base = unsafe { std::ptr::read_unaligned(self.0.cast_const()) };
        // Copied out by value: no reference to a packed field is ever taken.
        let (tag, channels, rate, bits, block_align, extra) = (
            base.wFormatTag,
            base.nChannels,
            base.nSamplesPerSec,
            base.wBitsPerSample,
            base.nBlockAlign,
            base.cbSize,
        );
        let extensible = (u32::from(tag) == KernelStreaming::WAVE_FORMAT_EXTENSIBLE
            && extra >= crate::audio::exclusive::EXTENSIBLE_EXTRA_BYTES)
            .then(|| {
                // SAFETY: the tag and `cbSize` say a whole WAVEFORMATEXTENSIBLE is there.
                let ext = unsafe {
                    std::ptr::read_unaligned(
                        self.0.cast_const().cast::<Audio::WAVEFORMATEXTENSIBLE>(),
                    )
                };
                let samples = ext.Samples;
                // SAFETY: every member of the union is a u16; PCM and float use this one.
                let valid = unsafe { samples.wValidBitsPerSample };
                let sub = ext.SubFormat;
                let encoding = if sub == Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
                    Encoding::Float
                } else if sub == KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM {
                    Encoding::Pcm
                } else {
                    Encoding::Other
                };
                (valid, encoding)
            });
        MixFormat::from_wave(tag, channels, rate, bits, block_align, extensible)
    }
}

impl Drop for TaskFormat {
    fn drop(&mut self) {
        // SAFETY: allocated by COM's task allocator and freed once.
        unsafe { Com::CoTaskMemFree(Some(self.0.cast_const().cast())) };
    }
}

struct Endpoint {
    /// The endpoint ID string (IMMDevice::GetId), NUL-terminated.
    id: Vec<u16>,
}

impl Endpoint {
    /// A fresh, uninitialized `IAudioClient3`. Needs COM on the calling thread. Windows before
    /// 10 answers the interface query with `E_NOINTERFACE`.
    fn client(&self) -> Result<Audio::IAudioClient3, Error> {
        // SAFETY: plain COM calls; `id` is NUL-terminated and outlives GetDevice.
        unsafe {
            let enumerator: Audio::IMMDeviceEnumerator =
                Com::CoCreateInstance(&Audio::MMDeviceEnumerator, None, Com::CLSCTX_ALL)
                    .map_err(failure)?;
            let device = enumerator
                .GetDevice(PCWSTR(self.id.as_ptr()))
                .map_err(failure)?;
            let client = device
                .Activate::<Audio::IAudioClient>(Com::CLSCTX_ALL, None)
                .map_err(failure)?;
            client.cast::<Audio::IAudioClient3>().map_err(failure)
        }
    }

    fn mix_format(client: &Audio::IAudioClient3) -> Result<TaskFormat, Error> {
        // SAFETY: an uninitialized client may be asked for its mix format.
        unsafe { client.GetMixFormat() }
            .map(TaskFormat)
            .map_err(failure)
    }

    fn periods(client: &Audio::IAudioClient3, mix: &TaskFormat) -> Result<EnginePeriods, Error> {
        let (mut default, mut fundamental, mut min, mut max) = (0u32, 0u32, 0u32, 0u32);
        // SAFETY: `mix` is the engine's own format; the four pointers are valid for the call.
        check(unsafe {
            client.GetSharedModeEnginePeriod(
                mix.as_ptr(),
                &mut default,
                &mut fundamental,
                &mut min,
                &mut max,
            )
        })?;
        Ok(EnginePeriods {
            default,
            fundamental,
            min,
            max,
        })
    }

    /// The period the engine runs at now, if it says.
    fn current_period(client: &Audio::IAudioClient3) -> Option<u32> {
        let mut format: *mut Audio::WAVEFORMATEX = std::ptr::null_mut();
        let mut current = 0u32;
        // SAFETY: both pointers are valid for the call; the format it returns is freed below.
        let result = unsafe { client.GetCurrentSharedModeEnginePeriod(&mut format, &mut current) };
        if !format.is_null() {
            drop(TaskFormat(format));
        }
        (result.is_ok() && current > 0).then_some(current)
    }

    fn initialize(
        client: &Audio::IAudioClient3,
        period: u32,
        mix: &TaskFormat,
    ) -> windows_audio::core::Result<()> {
        // SAFETY: `mix` is a complete format that outlives the call; no session GUID.
        unsafe {
            client.InitializeSharedAudioStream(
                Audio::AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                period,
                mix.as_ptr(),
                None,
            )
        }
    }
}

impl SharedEndpoint for Endpoint {
    fn probe(&self) -> Result<(MixFormat, EnginePeriods), Error> {
        let _com = ComScope::enter();
        let client = self.client()?;
        let mix = Self::mix_format(&client)?;
        let periods = Self::periods(&client, &mix)?;
        Ok((mix.describe(), periods))
    }

    fn open(&self, expected: MixFormat, period: u32) -> Result<Box<dyn Session>, Error> {
        let com = ComScope::enter();
        let mut client = self.client()?;
        let mut mix = Self::mix_format(&client)?;
        if mix.describe() != expected {
            // Changed in Windows Sound settings since the probe: the callback would write the
            // wrong layout. The standard shared stream opens instead; the next reopen probes again.
            return Err(Error::with_message(
                ErrorKind::UnsupportedConfig,
                "the Windows audio engine changed its mix format while the output opened",
            ));
        }
        let mut current_joined = None;
        if let Err(error) = Self::initialize(&client, period, &mix) {
            if error.code() != Audio::AUDCLNT_E_ENGINE_PERIODICITY_LOCKED {
                return Err(failure(error));
            }
            // Another stream fixed the engine's period: join it at that period.
            let current = Self::current_period(&client).ok_or_else(|| failure(error))?;
            client = self.client()?;
            mix = Self::mix_format(&client)?;
            Self::initialize(&client, current, &mix).map_err(failure)?;
            current_joined = Some(current);
        }
        // The period asked for, or the one joined after a lock; checked again once running.
        let delivered = current_joined.unwrap_or(period);
        let rate = expected.rate;
        // SAFETY: plain COM and Win32 calls on an initialized client; the event is closed in Drop.
        unsafe {
            let buffer_frames = client.GetBufferSize().map_err(failure)?;
            let event =
                Threading::CreateEventW(None, false, false, PCWSTR::null()).map_err(failure)?;
            let period = delivered.min(buffer_frames).max(1);
            let mut session = Shared {
                client: client.clone(),
                render: None,
                event,
                buffer_frames,
                period,
                pending: period,
                latency: Duration::ZERO,
                _com: com,
            };
            check(client.SetEventHandle(event))?;
            session.render = Some(
                client
                    .GetService::<Audio::IAudioRenderClient>()
                    .map_err(failure)?,
            );
            let stream_latency = client.GetStreamLatency().map_err(failure)?;
            session.latency = Duration::from_nanos(stream_latency.max(0) as u64 * 100)
                + Duration::from_secs_f64(f64::from(period) / f64::from(rate.max(1)));
            Ok(Box::new(session))
        }
    }
}

struct Shared {
    client: Audio::IAudioClient3,
    render: Option<Audio::IAudioRenderClient>,
    event: HANDLE,
    /// `GetBufferSize`: the frames the stream's buffer holds.
    buffer_frames: u32,
    /// The engine's period: at most this many frames per event.
    period: u32,
    /// Frames for the next `buffer` and `submit`, from the last `ready_frames`.
    pending: u32,
    latency: Duration,
    // Dropped last: the COM objects above are released while COM is still initialized.
    _com: ComScope,
}

impl Session for Shared {
    fn period_frames(&self) -> u32 {
        self.period
    }

    fn latency(&self) -> Duration {
        self.latency
    }

    fn start(&mut self) -> Result<(), Error> {
        // SAFETY: initialized client, render thread.
        check(unsafe { self.client.Start() })
    }

    fn stop(&mut self) {
        // SAFETY: initialized client; Reset empties the buffer for a later start, which queues
        // one silent period again.
        unsafe {
            let _ = self.client.Stop();
            let _ = self.client.Reset();
        }
        self.pending = self.period;
    }

    fn wait(&mut self, timeout: Duration) -> Result<bool, Error> {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the event handle is open until Drop.
        let result = unsafe { Threading::WaitForSingleObject(self.event, ms) };
        if result == WAIT_OBJECT_0 {
            Ok(true)
        } else if result == WAIT_TIMEOUT {
            Ok(false)
        } else {
            Err(Error::with_message(
                ErrorKind::StreamInvalidated,
                "waiting for the low-latency shared output failed",
            ))
        }
    }

    fn running_period(&mut self) -> Option<u32> {
        let running = Endpoint::current_period(&self.client)?;
        // Should the engine run at a longer period than the stream asked for, every event has
        // to take that much, as far as the buffer holds.
        self.period = self.period.max(running).min(self.buffer_frames);
        Some(running)
    }

    fn ready_frames(&mut self) -> Result<u32, Error> {
        // SAFETY: initialized client, render thread.
        let padding = unsafe { self.client.GetCurrentPadding() }.map_err(failure)?;
        self.pending = frames_to_write(self.buffer_frames, padding, self.period);
        Ok(self.pending)
    }

    fn buffer(&mut self) -> Result<*mut u8, Error> {
        let render = self
            .render
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::StreamInvalidated))?;
        // SAFETY: `pending` frames fit in the buffer (`frames_to_write`, or one period before
        // the stream starts, when the buffer is empty).
        unsafe { render.GetBuffer(self.pending) }.map_err(failure)
    }

    fn submit(&mut self, silent: bool) -> Result<(), Error> {
        let render = self
            .render
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::StreamInvalidated))?;
        let flags = if silent {
            Audio::AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
        } else {
            0
        };
        // SAFETY: releases the frames obtained by `buffer`.
        check(unsafe { render.ReleaseBuffer(self.pending, flags) })
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.render = None;
        // SAFETY: the handle was created by CreateEventW and is closed once.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}
