//! Track-list preview playback ("Waveform Preview"): auditions a track from the browser
//! without loading it to the player. Own decode thread and own output stream; nothing is
//! shared with the player's audio engine.

use crate::audio::Decoded;
use parking_lot::Mutex;
use std::sync::{
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
    Arc,
};

#[derive(Default)]
pub struct PvState {
    /// Track being previewed (set as soon as it is asked for, before its audio is decoded).
    pub track: Option<i64>,
    pub audio: Option<Arc<Decoded>>,
    /// Play position in source frames.
    pub pos: f64,
    pub playing: bool,
    pub volume: f32,
    pub gain: f32,
    /// Where to start once the decode finishes (fraction of the track).
    pub pending: Option<f64>,
    pub error: Option<String>,
    /// Bumped on every request, so a decode that finishes late is dropped.
    pub generation: u64,
}

/// Output channel indices are zero-based stereo-pair starts in Preferences → Audio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputPairs {
    pub master: u16,
    pub headphones: Option<u16>,
}

impl OutputPairs {
    fn first(self, channels: usize) -> anyhow::Result<usize> {
        let master = usize::from(self.master);
        if channels == 1 && master == 0 && self.headphones.is_none() {
            return Ok(0);
        }
        let valid = |first: usize| first % 2 == 0 && first + 1 < channels;
        anyhow::ensure!(
            valid(master),
            "Selected master output is unavailable on this device"
        );
        let Some(phones) = self.headphones.map(usize::from) else {
            return Ok(master);
        };
        anyhow::ensure!(
            valid(phones),
            "Selected headphones output is unavailable on this device"
        );
        anyhow::ensure!(
            phones.abs_diff(master) >= 2,
            "Headphones and master outputs overlap"
        );
        Ok(phones)
    }
}

pub struct Preview {
    pub state: Arc<Mutex<PvState>>,
    stream: Option<cpal::Stream>,
    requested: Arc<AtomicU64>,
    signals: Option<Arc<StreamSignals>>,
    device: Option<String>,
    pairs: OutputPairs,
    pub error: Option<String>,
}

impl Default for Preview {
    fn default() -> Self {
        Preview {
            state: Arc::new(Mutex::new(PvState {
                volume: 1.0,
                gain: 1.0,
                ..Default::default()
            })),
            stream: None,
            requested: Arc::new(AtomicU64::new(0)),
            signals: None,
            device: None,
            pairs: OutputPairs::default(),
            error: None,
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.requested.fetch_add(1, Relaxed);
    }
}

/// Advance the preview by one output buffer: linear resampling from the file's rate to the
/// device's; stops at the end of the track. Pure, so it can be tested without a device.
fn render(st: &mut PvState, out: &mut [f32], channels: usize, rate: u32, first: usize) {
    out.fill(0.0);
    if !st.playing || first >= channels || (channels > 1 && first + 1 >= channels) {
        return;
    }
    let Some(a) = &st.audio else { return };
    let frames = a.frames();
    let step = a.sr as f64 / rate.max(1) as f64;
    let g = st.gain * st.volume;
    for fr in out.chunks_exact_mut(channels) {
        let i = st.pos.floor() as usize;
        if i + 1 >= frames {
            st.playing = false;
            break;
        }
        let t = (st.pos - i as f64) as f32;
        let l = a.samples[2 * i] * (1.0 - t) + a.samples[2 * i + 2] * t;
        let r = a.samples[2 * i + 1] * (1.0 - t) + a.samples[2 * i + 3] * t;
        match fr.len() {
            1 => fr[0] = 0.5 * (l + r) * g,
            _ => {
                fr[first] = l * g;
                fr[first + 1] = r * g;
            }
        }
        st.pos += step;
    }
}

/// One stream owns these flags. An error from a retiring stream cannot stop its replacement.
#[derive(Default)]
struct StreamSignals {
    failed: AtomicBool,
    contention: AtomicU64,
}

static PREVIEW_PANICS: AtomicU64 = AtomicU64::new(0);

fn render_output(
    state: &Mutex<PvState>,
    signals: &StreamSignals,
    out: &mut [f32],
    channels: usize,
    rate: u32,
    first: usize,
) {
    if signals.failed.load(Acquire) {
        out.fill(0.0);
    } else if let Some(mut st) = state.try_lock() {
        render(&mut st, out, channels, rate, first);
    } else {
        signals.contention.fetch_add(1, Relaxed);
        out.fill(0.0); // Preserve position, and never wait for the preview UI/decoder.
    }
}

fn report_output_error(signals: &StreamSignals, kind: cpal::ErrorKind) {
    // Underruns, a followed default change, and denied priority leave the preview running.
    if !matches!(
        kind,
        cpal::ErrorKind::Xrun | cpal::ErrorKind::DeviceChanged | cpal::ErrorKind::RealtimeDenied
    ) {
        signals.failed.store(true, Release);
    }
}

impl Preview {
    pub fn stop_if_output_changed(&mut self, device: Option<&str>, pairs: OutputPairs) {
        if self.stream.is_some() && (self.device.as_deref() != device || self.pairs != pairs) {
            self.stop();
        }
    }

    fn ensure_stream(&mut self, device: Option<&str>, pairs: OutputPairs) {
        self.stop_if_output_changed(device, pairs);
        self.retire_failed_output();
        if self.stream.is_some() {
            return;
        }
        self.device = device.map(str::to_owned);
        self.pairs = pairs;
        let signals = Arc::new(StreamSignals::default());
        match Self::open(self.state.clone(), signals.clone(), device, pairs) {
            Ok(s) => {
                self.stream = Some(s);
                self.signals = Some(signals);
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn open(
        state: Arc<Mutex<PvState>>,
        signals: Arc<StreamSignals>,
        device: Option<&str>,
        pairs: OutputPairs,
    ) -> anyhow::Result<cpal::Stream> {
        use cpal::traits::{HostTrait, StreamTrait};
        let dev = match device {
            Some(name) => {
                crate::audio::Player::find_device(name, std::time::Duration::from_secs(3))
                    .ok_or_else(|| {
                        anyhow::anyhow!("Selected preview output device is unavailable: {name}")
                    })?
            }
            None => cpal::default_host()
                .default_output_device()
                .ok_or_else(|| anyhow::anyhow!("No audio output device"))?,
        };
        let (cfg, config, _) = crate::prefs_ext::stream_config(&dev)?;
        let rate = config.sample_rate;
        let channels = usize::from(config.channels);
        let first = pairs.first(channels)?;
        let errors = signals.clone();
        let stream = crate::audio::build_output_stream(
            &dev,
            &config,
            cfg.sample_format(),
            cfg.buffer_size(),
            move |out| render_output(&state, &signals, out, channels, rate, first),
            crate::audio::OutputFaults::preview(&PREVIEW_PANICS),
            |_, _, _| {},
            move |error: cpal::Error| report_output_error(&errors, error.kind()),
        )?;
        stream.play().map_err(crate::audio::output_failure)?;
        Ok(stream)
    }

    /// Make an output/seek request. Retire the previous audio after unlocking it.
    fn begin_request(&self, track: i64, frac: f64, gain: f32) -> Option<u64> {
        let mut st = self.state.lock();
        st.error = None;
        st.gain = gain;
        if st.track == Some(track) {
            if let Some(a) = &st.audio {
                st.pos = frac.clamp(0.0, 1.0) * a.frames() as f64;
                st.playing = true;
            } else {
                st.pending = Some(frac);
            }
            return None;
        }
        st.generation = st.generation.wrapping_add(1);
        let gen = st.generation;
        self.requested.store(gen, Relaxed);
        st.track = Some(track);
        let old_audio = st.audio.take();
        st.playing = false;
        st.pos = 0.0;
        st.pending = Some(frac);
        drop(st);
        drop(old_audio);
        Some(gen)
    }

    /// Play `track` from `frac` (0–1) of its length. The file is decoded on its own thread the
    /// first time; a click in the track already previewing only moves the position ("Skip").
    pub fn play(
        &mut self,
        track: i64,
        path: &str,
        frac: f64,
        gain: f32,
        device: Option<&str>,
        pairs: OutputPairs,
        ctx: &eframe::egui::Context,
    ) {
        self.ensure_stream(device, pairs);
        if self.stream.is_none() {
            self.stop();
            return;
        }
        let Some(gen) = self.begin_request(track, frac, gain) else {
            return;
        };
        let state = self.state.clone();
        let path = path.to_string();
        let ctx = ctx.clone();
        let requested = self.requested.clone();
        std::thread::spawn(move || {
            let cancelled = || requested.load(Relaxed) != gen;
            if cancelled() {
                return;
            }
            let r = crate::audio::decode_until(&path, cancelled)
                .map(Arc::new)
                .map_err(|e| e.to_string());
            if cancelled() {
                return;
            }
            let mut st = state.lock();
            if st.generation != gen {
                return;
            }
            match r {
                Ok(a) => {
                    let f = st.pending.take().unwrap_or(0.0);
                    st.pos = f.clamp(0.0, 1.0) * a.frames() as f64;
                    st.audio = Some(a);
                    st.playing = true;
                }
                Err(e) => {
                    st.track = None;
                    st.error = Some(e);
                }
            }
            drop(st);
            ctx.request_repaint();
        });
    }

    pub fn stop(&mut self) {
        let mut st = self.state.lock();
        st.generation = st.generation.wrapping_add(1);
        self.requested.store(st.generation, Relaxed);
        st.playing = false;
        st.track = None;
        let old_audio = st.audio.take();
        st.pending = None;
        // A CPAL stream may join its callback on drop. Release its state lock first.
        drop(st);
        self.stream = None;
        drop(old_audio);
        if let Some(signals) = self.signals.take() {
            let misses = signals.contention.load(Relaxed);
            if misses != 0 {
                crate::applog::try_info(format!(
                    "Preview state busy: {misses} callback buffer(s) silenced."
                ));
            }
        }
    }

    fn retire_failed_output(&mut self) -> bool {
        if !self
            .signals
            .as_ref()
            .is_some_and(|s| s.failed.load(Acquire))
        {
            return false;
        }
        self.stop();
        self.error = Some(
            "Preview audio output stopped. Select an available audio output and try again.".into(),
        );
        true
    }

    /// Retire a finished/failed preview even if its track row is no longer visible.
    pub fn poll(&mut self) -> bool {
        if self.retire_failed_output() {
            return false;
        }
        let st = self.state.lock();
        if st.track.is_some() && (st.playing || st.pending.is_some()) {
            return true;
        }
        let cleanup = st.track.is_some() || self.stream.is_some();
        drop(st);
        if cleanup {
            self.stop();
        }
        false
    }

    /// The previewing track and its position as a fraction of the track (None while decoding).
    pub fn status(&self) -> Option<(i64, Option<f64>)> {
        let st = self.state.lock();
        let track = st.track?;
        if st.playing {
            let audio = st.audio.as_ref()?;
            Some((track, Some(st.pos / audio.frames().max(1) as f64)))
        } else {
            st.pending.map(|_| (track, None))
        }
    }

    pub fn set_volume(&self, v: f32) {
        self.state.lock().volume = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_uses_only_the_selected_headphone_pair_and_rejects_invalid_routes() {
        let audio = Arc::new(Decoded {
            sr: 44100,
            samples: [0.25, -0.5].repeat(8),
            raw_frames: 8,
            damaged: 0,
            truncated: false,
        });
        for (master, headphones, channels, expected) in [
            (0, Some(2), 4, vec![0.0, 0.0, 0.25, -0.5]),
            (4, Some(0), 6, vec![0.25, -0.5, 0.0, 0.0, 0.0, 0.0]),
            (2, None, 4, vec![0.0, 0.0, 0.25, -0.5]),
            (0, None, 1, vec![-0.125]),
        ] {
            let mut st = PvState {
                audio: Some(audio.clone()),
                playing: true,
                volume: 1.0,
                gain: 1.0,
                ..Default::default()
            };
            let first = OutputPairs { master, headphones }.first(channels).unwrap();
            let mut output = vec![1.0; channels * 3];
            render(&mut st, &mut output, channels, 44100, first);
            for frame in output.chunks_exact(channels) {
                assert_eq!(frame, expected);
            }
        }
        for (master, phones, channels) in [
            (0, 0, 4),
            (0, 1, 4),
            (0, 2, 2),
            (0, 2, 1),
            (4, 0, 2),
            (2, u16::MAX, 6),
        ] {
            assert!(OutputPairs {
                master,
                headphones: Some(phones)
            }
            .first(channels)
            .is_err());
        }
        let mut st = PvState {
            audio: Some(audio),
            playing: true,
            volume: 1.0,
            gain: 1.0,
            ..Default::default()
        };
        let mut stereo = [1.0; 8];
        render(&mut st, &mut stereo, 2, 44100, 2);
        assert_eq!(stereo, [0.0; 8]);
        assert_eq!(st.pos, 0.0);
    }

    #[test]
    fn completion_retires_the_preview_without_a_visible_row() {
        let mut preview = Preview::default();
        {
            let mut st = preview.state.lock();
            st.track = Some(1);
            st.pending = Some(0.0);
        }
        assert!(preview.poll());
        assert_eq!(preview.status(), Some((1, None)));
        {
            let mut st = preview.state.lock();
            st.pending = None;
            st.audio = Some(Arc::new(Decoded {
                sr: 44100,
                samples: vec![0.1; 8],
                raw_frames: 4,
                damaged: 0,
                truncated: false,
            }));
            st.playing = true;
            render(&mut st, &mut [0.0; 32], 2, 44100, 0);
        }
        assert!(!preview.poll());
        assert!(preview.state.lock().audio.is_none());
        assert!(preview.state.lock().track.is_none());
    }

    #[test]
    fn preview_seek_keeps_decode_but_replacement_stop_and_drop_cancel_it() {
        let mut preview = Preview::default();
        let requested = preview.requested.clone();
        let first = preview.begin_request(1, 0., 1.).unwrap();
        assert_eq!(preview.begin_request(1, 0.5, 1.), None);
        assert_eq!(requested.load(Relaxed), first);
        let second = preview.begin_request(2, 0., 1.).unwrap();
        assert_ne!(requested.load(Relaxed), first);
        assert_eq!(requested.load(Relaxed), second);
        preview.stop();
        assert_ne!(requested.load(Relaxed), second);
        let third = preview.begin_request(3, 0., 1.).unwrap();
        drop(preview);
        assert_ne!(requested.load(Relaxed), third);
    }

    #[test]
    fn callback_contention_silences_once_and_preserves_transport_across_a_new_request() {
        use crate::rt_guard::forbid_alloc;
        let preview = Preview::default();
        let signals = StreamSignals::default();
        let frames = 32;
        let make = |sample| {
            Arc::new(Decoded {
                sr: 48_000,
                samples: vec![sample; 2 * frames],
                raw_frames: frames,
                damaged: 0,
                truncated: false,
            })
        };
        assert_eq!(preview.begin_request(1, 0., 1.), Some(1));
        let old_audio = make(0.25);
        let old = Arc::downgrade(&old_audio);
        {
            let mut st = preview.state.lock();
            st.audio = Some(old_audio);
            st.playing = true;
        }
        let mut out = [0.9; 32];
        let ((), traffic) =
            forbid_alloc(|| render_output(&preview.state, &signals, &mut out, 4, 48_000, 2));
        assert_eq!(traffic, 0);
        assert_eq!(&out[..4], &[0., 0., 0.25, 0.25]);

        let locked = preview.state.lock();
        let pos = locked.pos;
        let ((), traffic) =
            forbid_alloc(|| render_output(&preview.state, &signals, &mut out, 4, 48_000, 2));
        assert_eq!(
            (out, traffic, signals.contention.load(Relaxed), locked.pos),
            ([0.; 32], 0, 1, pos)
        );
        drop(locked);

        assert_eq!(preview.begin_request(2, 0., 1.), Some(2));
        assert!(old.upgrade().is_none());
        let ((), traffic) =
            forbid_alloc(|| render_output(&preview.state, &signals, &mut out, 4, 48_000, 2));
        assert_eq!(
            (out, traffic, signals.contention.load(Relaxed)),
            ([0.; 32], 0, 1)
        );
        {
            let mut st = preview.state.lock();
            st.audio = Some(make(0.75));
            st.playing = true;
        }
        let ((), traffic) =
            forbid_alloc(|| render_output(&preview.state, &signals, &mut out, 4, 48_000, 2));
        assert_eq!(traffic, 0);
        assert_eq!(&out[..4], &[0., 0., 0.75, 0.75]);
    }

    #[test]
    fn preview_device_error_is_lock_free_and_retires_only_its_stream() {
        use crate::rt_guard::forbid_alloc;
        let mut preview = Preview::default();
        let _ = preview.begin_request(7, 0.5, 1.0);
        let running = Arc::new(StreamSignals::default());
        let retired = StreamSignals::default();
        preview.signals = Some(running.clone());
        let locked = preview.state.lock();
        let mut out = [9.0; 8];
        let ((), traffic) = forbid_alloc(|| {
            report_output_error(&retired, cpal::ErrorKind::DeviceNotAvailable);
            for kind in [
                cpal::ErrorKind::Xrun,
                cpal::ErrorKind::DeviceChanged,
                cpal::ErrorKind::RealtimeDenied,
            ] {
                report_output_error(&running, kind);
            }
            assert!(!running.failed.load(Relaxed));
            report_output_error(&running, cpal::ErrorKind::DeviceNotAvailable);
            render_output(&preview.state, &running, &mut out, 2, 48_000, 0);
        });
        assert_eq!(
            (out, traffic, running.contention.load(Relaxed), locked.track),
            ([0.; 8], 0, 0, Some(7))
        );
        drop(locked);
        assert!(!preview.poll());
        assert!(preview.status().is_none());
        assert!(preview.error.as_deref().unwrap().contains("output stopped"));
    }

    #[test]
    fn renders_resampled_and_stops_at_the_end() {
        // 1000 frames of a ramp at 22050 Hz played on a 44100 Hz stereo device: 2 output
        // frames per source frame, then silence and playing = false.
        let samples: Vec<f32> = (0..1000)
            .flat_map(|i| [i as f32 / 1000.0, -(i as f32) / 1000.0])
            .collect();
        let a = Arc::new(Decoded {
            sr: 22050,
            samples,
            raw_frames: 1000,
            damaged: 0,
            truncated: false,
        });
        let mut st = PvState {
            audio: Some(a),
            playing: true,
            volume: 0.5,
            gain: 2.0,
            pos: 100.0,
            ..Default::default()
        };
        let mut out = vec![9.0f32; 400];
        render(&mut st, &mut out, 2, 44100, 0);
        assert!((st.pos - 200.0).abs() < 1e-6);
        assert!((out[0] - 0.1).abs() < 1e-5 && (out[1] + 0.1).abs() < 1e-5);
        // Half-way between source frames 100 and 101.
        assert!((out[2] - 0.1005).abs() < 1e-5);
        let mut out = vec![9.0f32; 4000];
        render(&mut st, &mut out, 2, 44100, 0);
        assert!(!st.playing);
        assert_eq!(*out.last().unwrap(), 0.0);
        // Not playing: silence, position unchanged.
        let p = st.pos;
        let mut out = vec![9.0f32; 16];
        render(&mut st, &mut out, 2, 44100, 0);
        assert!(out.iter().all(|s| *s == 0.0) && st.pos == p);
    }
}
