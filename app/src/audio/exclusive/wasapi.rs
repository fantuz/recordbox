//! The Windows side of exclusive output (#61): one WASAPI render endpoint, opened with
//! `AUDCLNT_SHAREMODE_EXCLUSIVE` and `AUDCLNT_STREAMFLAGS_EVENTCALLBACK`, following
//! Microsoft's "Exclusive-Mode Streams" and `IAudioClient::Initialize` documentation:
//! - the buffer duration equals the periodicity, one device period per event;
//! - after `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED` the client is released, a new one activated,
//!   and initialized again with the period that matches `GetBufferSize`'s aligned frames;
//! - every event is answered with exactly one full period from `GetBuffer`.
//!
//! The COM objects of a session are created and used on the render thread only. Probing for
//! formats and periods uses short-lived objects on the caller's thread.

use std::time::Duration;

use cpal::{Error, ErrorKind};
use windows_audio::core::{HRESULT, PCWSTR};
use windows_audio::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_audio::Win32::Media::{Audio, KernelStreaming, Multimedia};
use windows_audio::Win32::System::{Com, Threading};

use super::{aligned_period, ExclusiveDevice, Layout, Session};

/// The exclusive twin of a WASAPI output, or `None` for an output of another host (ASIO).
pub(crate) fn device(shared: &cpal::Device) -> Result<Option<ExclusiveDevice>, Error> {
    use cpal::traits::DeviceTrait;
    let id = shared.id()?;
    if id.host() != cpal::HostId::Wasapi {
        return Ok(None);
    }
    let mix = shared.default_output_config()?;
    let name = crate::audio::device_label(shared).unwrap_or_default();
    let endpoint = Endpoint {
        id: id.id().encode_utf16().chain(std::iter::once(0)).collect(),
    };
    // One set of remembered answers per endpoint for the whole session: reopening from the
    // Audio page does not probe the driver again on the interface thread.
    type Shared = std::sync::Arc<parking_lot::Mutex<super::Probes>>;
    static PROBES: std::sync::LazyLock<
        parking_lot::Mutex<std::collections::HashMap<String, Shared>>,
    > = std::sync::LazyLock::new(Default::default);
    let probes = PROBES.lock().entry(id.id().to_owned()).or_default().clone();
    Ok(Some(ExclusiveDevice::with_probes(
        name,
        id,
        (mix.channels(), mix.sample_rate()),
        std::sync::Arc::new(endpoint),
        probes,
    )))
}

/// COM for the calling thread. Uninitialized again only if this guard initialized it; a
/// thread that already chose another apartment (the window's STA) keeps it. Shared with
/// low-latency shared output (`low_latency::wasapi`).
pub(super) struct ComScope(bool);

impl ComScope {
    pub(super) fn enter() -> Self {
        // SAFETY: no reserved pointer; balanced by Drop when it succeeds.
        let result = unsafe { Com::CoInitializeEx(None, Com::COINIT_MULTITHREADED) };
        // RPC_E_CHANGED_MODE (another apartment already) is a failure code: nothing to undo.
        ComScope(result.is_ok())
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs with the successful CoInitializeEx above, on the same thread.
            unsafe { Com::CoUninitialize() };
        }
    }
}

// The platform-independent tables in `exclusive.rs` (unit-tested on every platform) must
// carry the SDK's values; these checks fail the Windows build if one drifts.
const _: () = {
    use super::{hresult as h, speaker as s};
    assert!(Audio::AUDCLNT_E_DEVICE_INVALIDATED.0 as u32 == h::DEVICE_INVALIDATED);
    assert!(Audio::AUDCLNT_E_UNSUPPORTED_FORMAT.0 as u32 == h::UNSUPPORTED_FORMAT);
    assert!(Audio::AUDCLNT_E_DEVICE_IN_USE.0 as u32 == h::DEVICE_IN_USE);
    assert!(Audio::AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED.0 as u32 == h::EXCLUSIVE_MODE_NOT_ALLOWED);
    assert!(Audio::AUDCLNT_E_ENDPOINT_CREATE_FAILED.0 as u32 == h::ENDPOINT_CREATE_FAILED);
    assert!(
        Audio::AUDCLNT_E_BUFDURATION_PERIOD_NOT_EQUAL.0 as u32 == h::BUFDURATION_PERIOD_NOT_EQUAL
    );
    assert!(Audio::AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED.0 as u32 == h::BUFFER_SIZE_NOT_ALIGNED);
    assert!(Audio::AUDCLNT_E_INVALID_DEVICE_PERIOD.0 as u32 == h::INVALID_DEVICE_PERIOD);
    assert!(Audio::AUDCLNT_E_RESOURCES_INVALIDATED.0 as u32 == h::RESOURCES_INVALIDATED);
    assert!(KernelStreaming::SPEAKER_FRONT_LEFT == s::FRONT_LEFT);
    assert!(KernelStreaming::SPEAKER_FRONT_RIGHT == s::FRONT_RIGHT);
    assert!(KernelStreaming::SPEAKER_FRONT_CENTER == s::FRONT_CENTER);
    assert!(KernelStreaming::SPEAKER_LOW_FREQUENCY == s::LOW_FREQUENCY);
    assert!(KernelStreaming::SPEAKER_BACK_LEFT == s::BACK_LEFT);
    assert!(KernelStreaming::SPEAKER_BACK_RIGHT == s::BACK_RIGHT);
    assert!(KernelStreaming::SPEAKER_SIDE_LEFT == s::SIDE_LEFT);
    assert!(KernelStreaming::SPEAKER_SIDE_RIGHT == s::SIDE_RIGHT);
    assert!(KernelStreaming::KSAUDIO_SPEAKER_MONO == s::FRONT_CENTER);
    assert!(
        (std::mem::size_of::<Audio::WAVEFORMATEXTENSIBLE>()
            - std::mem::size_of::<Audio::WAVEFORMATEX>()) as u16
            == super::EXTENSIBLE_EXTRA_BYTES
    );
};

fn failure(error: windows_audio::core::Error) -> Error {
    super::failure_for(error.code().0 as u32)
}

fn check(result: windows_audio::core::Result<()>) -> Result<(), Error> {
    result.map_err(failure)
}

/// A WAVEFORMATEXTENSIBLE for a layout, from the tested `wave_layout`.
fn wave_format(layout: Layout, channels: u16, rate: u32) -> Option<Audio::WAVEFORMATEXTENSIBLE> {
    let wave = super::wave_layout(layout, channels, rate)?;
    Some(Audio::WAVEFORMATEXTENSIBLE {
        Format: Audio::WAVEFORMATEX {
            wFormatTag: KernelStreaming::WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: wave.bytes_per_second,
            nBlockAlign: wave.block_align,
            wBitsPerSample: wave.container_bits,
            cbSize: super::EXTENSIBLE_EXTRA_BYTES,
        },
        Samples: Audio::WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: wave.valid_bits,
        },
        dwChannelMask: wave.channel_mask,
        SubFormat: if wave.float {
            Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            KernelStreaming::KSDATAFORMAT_SUBTYPE_PCM
        },
    })
}

fn format_ptr(format: &Audio::WAVEFORMATEXTENSIBLE) -> *const Audio::WAVEFORMATEX {
    (format as *const Audio::WAVEFORMATEXTENSIBLE).cast()
}

struct Endpoint {
    /// The endpoint ID string (IMMDevice::GetId), NUL-terminated.
    id: Vec<u16>,
}

impl Endpoint {
    /// A fresh, uninitialized client. Needs COM on the calling thread.
    fn client(&self) -> Result<Audio::IAudioClient, Error> {
        // SAFETY: plain COM calls; `id` is NUL-terminated and outlives GetDevice.
        unsafe {
            let enumerator: Audio::IMMDeviceEnumerator =
                Com::CoCreateInstance(&Audio::MMDeviceEnumerator, None, Com::CLSCTX_ALL)
                    .map_err(failure)?;
            let device = enumerator
                .GetDevice(PCWSTR(self.id.as_ptr()))
                .map_err(failure)?;
            device
                .Activate::<Audio::IAudioClient>(Com::CLSCTX_ALL, None)
                .map_err(failure)
        }
    }

    fn initialize(
        client: &Audio::IAudioClient,
        format: &Audio::WAVEFORMATEXTENSIBLE,
        period: i64,
    ) -> windows_audio::core::Result<()> {
        // SAFETY: `format` is a complete WAVEFORMATEXTENSIBLE that outlives the call.
        unsafe {
            client.Initialize(
                Audio::AUDCLNT_SHAREMODE_EXCLUSIVE,
                Audio::AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                period,
                period,
                format_ptr(format),
                None,
            )
        }
    }
}

impl super::Endpoint for Endpoint {
    fn supports(&self, layout: Layout, channels: u16, rate: u32) -> Result<bool, Error> {
        let Some(format) = wave_format(layout, channels, rate) else {
            return Ok(false);
        };
        let _com = ComScope::enter();
        let client = self.client()?;
        // SAFETY: exclusive mode takes no closest-match pointer.
        let result: HRESULT = unsafe {
            client.IsFormatSupported(
                Audio::AUDCLNT_SHAREMODE_EXCLUSIVE,
                format_ptr(&format),
                None,
            )
        };
        super::format_answer(result.0 as u32)
    }

    fn periods(&self) -> Result<(i64, i64), Error> {
        let _com = ComScope::enter();
        let client = self.client()?;
        let (mut default, mut minimum) = (0i64, 0i64);
        // SAFETY: both pointers are valid for the call.
        check(unsafe { client.GetDevicePeriod(Some(&mut default), Some(&mut minimum)) })?;
        Ok((default, minimum))
    }

    fn open(
        &self,
        layout: Layout,
        channels: u16,
        rate: u32,
        period: i64,
    ) -> Result<Box<dyn Session>, Error> {
        let com = ComScope::enter();
        let format = wave_format(layout, channels, rate).ok_or_else(|| {
            Error::with_message(
                ErrorKind::UnsupportedConfig,
                "no WASAPI format for this layout",
            )
        })?;
        let mut client = self.client()?;
        if let Err(error) = Self::initialize(&client, &format, period) {
            if error.code() != Audio::AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                return Err(failure(error));
            }
            // SAFETY: GetBufferSize is valid after this failure, per the Initialize documentation.
            let aligned = unsafe { client.GetBufferSize() }.map_err(failure)?;
            client = self.client()?;
            Self::initialize(&client, &format, aligned_period(aligned, rate)).map_err(failure)?;
        }
        // SAFETY: plain COM and Win32 calls on an initialized client; the event is closed in Drop.
        unsafe {
            let frames = client.GetBufferSize().map_err(failure)?;
            let event =
                Threading::CreateEventW(None, false, false, PCWSTR::null()).map_err(failure)?;
            let mut session = Wasapi {
                client: client.clone(),
                render: None,
                event,
                frames,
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
                + Duration::from_secs_f64(f64::from(frames) / f64::from(rate.max(1)));
            Ok(Box::new(session))
        }
    }
}

struct Wasapi {
    client: Audio::IAudioClient,
    render: Option<Audio::IAudioRenderClient>,
    event: HANDLE,
    frames: u32,
    latency: Duration,
    // Dropped last: the COM objects above are released while COM is still initialized.
    _com: ComScope,
}

impl Session for Wasapi {
    fn period_frames(&self) -> u32 {
        self.frames
    }

    fn latency(&self) -> Duration {
        self.latency
    }

    fn start(&mut self) -> Result<(), Error> {
        // SAFETY: initialized client, render thread.
        check(unsafe { self.client.Start() })
    }

    fn stop(&mut self) {
        // SAFETY: initialized client; Reset lets a later start queue a fresh silent period.
        unsafe {
            let _ = self.client.Stop();
            let _ = self.client.Reset();
        }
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
                "waiting for the exclusive output failed",
            ))
        }
    }

    fn buffer(&mut self) -> Result<*mut u8, Error> {
        let render = self
            .render
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::StreamInvalidated))?;
        // SAFETY: exclusive event mode hands out exactly one full period per event.
        unsafe { render.GetBuffer(self.frames) }.map_err(failure)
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
        // SAFETY: releases the period obtained by `buffer`.
        check(unsafe { render.ReleaseBuffer(self.frames, flags) })
    }
}

impl Drop for Wasapi {
    fn drop(&mut self) {
        self.render = None;
        // SAFETY: the handle was created by CreateEventW and is closed once.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}
