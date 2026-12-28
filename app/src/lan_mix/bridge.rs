//! Bounded stereo hand-off between one network worker and the live internal mixer.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};
use std::sync::Arc;

use parking_lot::{Mutex, MutexGuard};

use super::{ReceiveBuffer, Role, PACKET_FRAMES};
use crate::{deck::Ramp, recorder::Ring};

pub(crate) const RATE: u32 = 48_000;
// A bounded 42.7 ms queue. Excess data is dropped instead of growing latency.
const QUEUE_SAMPLES: usize = 4_096;
// Leave room for one whole packet, including a frame of clock correction.
const MAX_CALLBACK_FLOOR: usize = QUEUE_SAMPLES - (PACKET_FRAMES + 1) * 2;
const FADE_FRAMES: f32 = (RATE / 500) as f32;

static ATTACHMENT: Mutex<Option<Arc<AudioBridge>>> = Mutex::new(None);
// A configured but silent session follows exactly the same branch as an absent session.
static MEDIA_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) struct AudioBridge {
    role: Role,
    buffer: ReceiveBuffer,
    // Set by the network worker from its adaptive target.
    prime_samples: AtomicU32,
    callback_floor: AtomicU32,
    underruns: AtomicU32,
    // The fewest samples left after a playing host callback since the worker last asked.
    low_water: AtomicU32,
    // Host: worker writes, callback reads. Guest: callback writes, worker reads.
    ring: Ring,
    // Separate producer and consumer guards uphold Ring's single-reader/single-writer
    // contract even if two callers try to use a port concurrently. Neither side locks
    // the other side's guard.
    worker: Mutex<()>,
    playback: Mutex<Playback>,
    attached: AtomicBool,
    transmitting: AtomicBool,
    flush_receive: AtomicBool,
    playing_or_fading: AtomicBool,
    gain: AtomicU32,
    muted: AtomicBool,
}

struct Playback {
    primed: bool,
    last: [f32; 2],
    envelope: Ramp,
    level: Ramp,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            primed: false,
            last: [0.0; 2],
            envelope: Ramp::at(0.0),
            level: Ramp::at(1.0),
        }
    }
}

impl AudioBridge {
    pub(crate) fn new(role: Role) -> Arc<Self> {
        Self::with_buffer(role, ReceiveBuffer::default())
    }

    pub(super) fn with_buffer(role: Role, buffer: ReceiveBuffer) -> Arc<Self> {
        Arc::new(Self {
            role,
            buffer,
            prime_samples: AtomicU32::new((buffer.start_frames() * 2) as u32),
            callback_floor: AtomicU32::new(0),
            underruns: AtomicU32::new(0),
            low_water: AtomicU32::new(u32::MAX),
            ring: Ring::new(QUEUE_SAMPLES),
            worker: Mutex::new(()),
            playback: Mutex::new(Playback::default()),
            attached: AtomicBool::new(false),
            transmitting: AtomicBool::new(false),
            flush_receive: AtomicBool::new(false),
            playing_or_fading: AtomicBool::new(false),
            gain: AtomicU32::new(1.0f32.to_bits()),
            muted: AtomicBool::new(false),
        })
    }

    // Called on the device-owning thread. A current stream must have approved the route.
    pub(crate) fn attach(self: &Arc<Self>) -> bool {
        let mut slot = ATTACHMENT.lock();
        if slot.is_some() {
            return false;
        }
        *slot = Some(Arc::clone(self));
        self.attached.store(true, Release);
        MEDIA_ACTIVE.store(self.wants_media(), Release);
        true
    }

    pub(crate) fn detach(self: &Arc<Self>) {
        let mut slot = ATTACHMENT.lock();
        if slot
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, self))
        {
            detach(&mut slot);
        }
    }

    pub(crate) fn is_attached(&self) -> bool {
        self.attached.load(Acquire)
    }

    pub(crate) fn set_gain(&self, gain: f32) {
        if gain.is_finite() {
            self.gain.store(gain.clamp(0.0, 1.0).to_bits(), Relaxed);
        }
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Relaxed);
    }

    /// The authenticated guest worker enables capture after the session is ready.
    pub(crate) fn set_transmit(&self, on: bool) {
        if self.role == Role::Guest {
            self.transmitting.store(on, Release);
            if on {
                self.wake_audio();
            }
        }
    }

    pub(crate) fn push_received(&self, src: &[f32]) -> bool {
        if self.role != Role::Host || src.len() % 2 != 0 {
            return false;
        }
        let pushed = {
            let _guard = self.worker.lock();
            !self.flush_receive.load(Acquire) && self.ring.push(src)
        };
        if pushed
            && !MEDIA_ACTIVE.load(Acquire)
            && self.received_samples() >= self.priming_samples()
        {
            self.wake_audio();
        }
        pushed
    }

    pub(crate) fn pop_sent(&self, dst: &mut [f32]) -> usize {
        if self.role != Role::Guest {
            return 0;
        }
        let _guard = self.worker.lock();
        let len = dst.len() & !1;
        self.ring.pop(&mut dst[..len])
    }

    pub(crate) fn received_samples(&self) -> usize {
        if self.role != Role::Host || self.flush_receive.load(Acquire) {
            return 0;
        }
        let samples = self.ring.len();
        // Two concurrent cursor snapshots are approximate. Do not report a wrapped
        // difference if the read cursor passed the write snapshot during the query.
        if samples > self.ring.capacity() {
            0
        } else {
            samples
        }
    }

    pub(super) fn receive_buffer(&self) -> ReceiveBuffer {
        self.buffer
    }

    /// The longest host callback seen, in frames.
    pub(super) fn callback_frames(&self) -> usize {
        self.callback_floor.load(Relaxed) as usize / 2
    }

    pub(super) fn underruns(&self) -> u32 {
        self.underruns.load(Relaxed)
    }

    /// The network worker's start threshold for the strip (samples), from its target.
    pub(super) fn set_prime_samples(&self, samples: usize) {
        let samples = samples.clamp(2, MAX_CALLBACK_FLOOR) & !1;
        self.prime_samples.store(samples as u32, Relaxed);
    }

    /// What the strip needs queued to start or resume: the worker's threshold, and at least
    /// one whole callback of the longest period the route has delivered.
    pub(super) fn priming_samples(&self) -> usize {
        (self.prime_samples.load(Relaxed) as usize).max(self.callback_floor.load(Relaxed) as usize)
    }

    /// The fewest samples left after a playing host callback since the last call (worker).
    pub(super) fn take_low_water(&self) -> Option<usize> {
        let low = self.low_water.swap(u32::MAX, Relaxed);
        (low != u32::MAX).then_some(low as usize)
    }

    /// The strip is playing or fading (worker).
    pub(super) fn is_playing(&self) -> bool {
        self.playing_or_fading.load(Relaxed)
    }

    /// A network worker asks the actual consumer to clear its ring. New samples are
    /// accepted again after the callback has acknowledged the request.
    pub(crate) fn flush_received(&self) {
        if self.role == Role::Host {
            {
                let _guard = self.worker.lock();
                self.flush_receive.store(true, Release);
            }
            self.wake_audio();
        }
    }

    fn wants_media(&self) -> bool {
        match self.role {
            Role::Host => {
                self.flush_receive.load(Acquire)
                    || self.playing_or_fading.load(Relaxed)
                    || self.received_samples() >= self.priming_samples()
            }
            Role::Guest => self.transmitting.load(Acquire),
        }
    }

    // Worker only. Double-check attachment under the slot lock so a retired worker
    // cannot turn the callback on for a new session.
    fn wake_audio(&self) {
        let slot = ATTACHMENT.lock();
        if slot
            .as_deref()
            .is_some_and(|bridge| std::ptr::eq(bridge, self))
        {
            MEDIA_ACTIVE.store(self.wants_media(), Release);
        }
    }

    /// Called with the final master signal, before any local headphone sum.
    pub(crate) fn tap_guest(&self, master: &[f32]) {
        if self.role != Role::Guest || !self.transmitting.load(Acquire) {
            return;
        }
        if let Some(_guard) = self.playback.try_lock() {
            let len = master.len() & !1;
            // Keep the queue bounded if the network stalls. Local output is independent.
            let _ = self.ring.push(&master[..len]);
        }
    }

    /// Add the remote strip before the host's master gain and limiter. `master` does
    /// not include the headphone bus, so local cue keeps its existing timing and signal.
    pub(crate) fn mix_received(&self, master: &mut [f32]) {
        if self.role != Role::Host || master.is_empty() {
            return;
        }
        let Some(mut playback) = self.playback.try_lock() else {
            return;
        };
        // An active route can deliver a longer period than the nominal driver size.
        // Hold enough for that period before entering or resuming playback.
        let callback_samples = (master.len() & !1).min(MAX_CALLBACK_FLOOR) as u32;
        if callback_samples > self.callback_floor.load(Relaxed) {
            self.callback_floor.store(callback_samples, Relaxed);
        }
        if self.flush_receive.load(Acquire) {
            self.ring.clear();
            self.flush_receive.store(false, Release);
            playback.go_dry();
        } else if !playback.primed && self.received_samples() >= self.priming_samples() {
            playback.primed = true;
            playback.envelope.set(1.0, FADE_FRAMES);
        }
        let was_primed = playback.primed;
        if playback.primed || playback.envelope.cur > 0.0 {
            let level = if self.muted.load(Relaxed) {
                0.0
            } else {
                f32::from_bits(self.gain.load(Relaxed))
            };
            if playback.envelope.cur == 0.0 {
                // A newly primed or rejoined guest starts at the current strip level.
                // Ramping from the default level here could leak audio through a mute.
                playback.level = Ramp::at(level);
            } else {
                playback.level.set(level, FADE_FRAMES);
            }
            let mut scratch = [0.0; 512];
            for dst in master.chunks_mut(scratch.len()) {
                let len = dst.len() & !1;
                let read = if playback.primed {
                    self.ring.pop(&mut scratch[..len])
                } else {
                    0
                };
                if read < len && playback.primed {
                    self.underruns.fetch_add(1, Relaxed);
                }
                for (index, frame) in dst.chunks_exact_mut(2).enumerate() {
                    let i = index * 2;
                    if i < read {
                        playback.last = [scratch[i], scratch[i + 1]];
                    } else {
                        playback.go_dry();
                    }
                    let gain = playback.envelope.next() * playback.level.next();
                    if gain == 0.0 {
                        continue;
                    }
                    frame[0] += playback.last[0] * gain;
                    frame[1] += playback.last[1] * gain;
                }
                if !playback.primed && playback.envelope.cur == 0.0 {
                    break;
                }
            }
        }
        // What the worker adapts the buffer to: atomics only, no waiting. A dry callback
        // counts as an underrun above.
        if was_primed && playback.primed {
            self.low_water
                .fetch_min(self.received_samples() as u32, Relaxed);
        }
        self.playing_or_fading
            .store(playback.primed || playback.envelope.cur > 0.0, Relaxed);
    }
}

impl Playback {
    fn go_dry(&mut self) {
        self.primed = false;
        self.envelope.set(0.0, FADE_FRAMES);
    }
}

fn detach(slot: &mut Option<Arc<AudioBridge>>) {
    MEDIA_ACTIVE.store(false, Release);
    if let Some(active) = slot.take() {
        active.attached.store(false, Release);
    }
}

/// Call only on the device-owning thread before replacing the output.
pub(crate) fn detach_current() {
    detach(&mut ATTACHMENT.lock());
}

pub(crate) struct AudioPort(MutexGuard<'static, Option<Arc<AudioBridge>>>);

impl AudioPort {
    pub(crate) fn bridge(&self) -> Option<&AudioBridge> {
        self.0.as_deref()
    }
}

impl Drop for AudioPort {
    fn drop(&mut self) {
        if let Some(bridge) = self.bridge() {
            if !bridge.wants_media() {
                MEDIA_ACTIVE.store(false, Release);
                // A producer can fill the queue between the first check and the store.
                if bridge.wants_media() {
                    MEDIA_ACTIVE.store(true, Release);
                }
            }
        }
    }
}

/// Once per eligible output callback. Opening the panel never touches this gate.
#[inline]
pub(crate) fn try_audio_port() -> Option<AudioPort> {
    if MEDIA_ACTIVE.load(Relaxed) {
        ATTACHMENT.try_lock().map(AudioPort)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIME_SAMPLES: usize = ReceiveBuffer::Balanced.start_frames() * 2;
    // Whole 480-sample callbacks that reach the start threshold.
    const REFILL: usize = PRIME_SAMPLES.div_ceil(480) * 480;
    // The muted test needs two whole callbacks queued.
    const _: () = assert!(REFILL >= 960);

    #[test]
    fn lan_mix_callback_gate_stays_closed_until_primed_and_sleeps_after_a_fade() {
        struct Detach(Arc<AudioBridge>);
        impl Drop for Detach {
            fn drop(&mut self) {
                self.0.detach();
            }
        }

        let bridge = AudioBridge::new(Role::Host);
        assert!(bridge.attach());
        let _detach = Detach(Arc::clone(&bridge));
        let ((), allocation_events) = crate::rt_guard::forbid_alloc(|| {
            for _ in 0..1_000 {
                assert!(try_audio_port().is_none());
            }
        });
        assert_eq!(allocation_events, 0);
        assert!(bridge.push_received(&[0.5; PRIME_SAMPLES - 2]));
        assert!(try_audio_port().is_none());
        assert!(bridge.push_received(&[0.5; 2]));

        let mut master = [0.25; 480];
        let port = try_audio_port().expect("primed host engages the renderer");
        port.bridge().unwrap().mix_received(&mut master);
        drop(port);
        assert_eq!(master[479], 0.75);

        bridge.flush_received();
        master.fill(0.25);
        let port = try_audio_port().expect("flushing wakes a fading host");
        port.bridge().unwrap().mix_received(&mut master);
        drop(port);
        assert_eq!(master[479], 0.25);
        assert!(try_audio_port().is_none());
    }

    #[test]
    fn guest_capture_is_dormant_until_authenticated_and_never_allocates() {
        let guest = AudioBridge::new(Role::Guest);
        let master = [0.25; 480];
        let mut received = [0.0; 480];
        guest.tap_guest(&master);
        assert_eq!(guest.pop_sent(&mut received), 0);
        guest.set_transmit(true);
        let (_, allocation_events) = crate::rt_guard::forbid_alloc(|| guest.tap_guest(&master));
        assert_eq!(allocation_events, 0);
        assert_eq!(guest.pop_sent(&mut received), master.len());
        assert_eq!(received, master);
    }

    #[test]
    fn host_primes_fades_on_loss_and_reprimes_without_touching_local_audio() {
        let host = AudioBridge::new(Role::Host);
        let mut mix = [0.25; 480];
        assert!(host.push_received(&[0.5; PRIME_SAMPLES - 2]));
        host.mix_received(&mut mix);
        assert_eq!(mix, [0.25; 480]);
        assert!(host.push_received(&[0.5; 2]));
        let (_, allocation_events) = crate::rt_guard::forbid_alloc(|| host.mix_received(&mut mix));
        assert_eq!(allocation_events, 0);
        assert!(mix[0] > 0.25 && mix[0] < 0.26);
        assert_eq!(mix[479], 0.75);

        host.flush_received();
        assert!(!host.push_received(&[-0.5; PRIME_SAMPLES]));
        mix.fill(0.25);
        host.mix_received(&mut mix);
        assert!(mix[0] < 0.75 && mix[0] > 0.74);
        assert_eq!(mix[479], 0.25);
        assert_eq!(host.received_samples(), 0);

        assert!(host.push_received(&[-0.5; REFILL]));
        mix.fill(0.25);
        host.mix_received(&mut mix);
        assert!(mix[0] < 0.25 && mix[0] > 0.24);
        assert_eq!(mix[479], -0.25);

        for _ in 1..REFILL / 480 {
            mix.fill(0.25);
            host.mix_received(&mut mix);
            assert_eq!(mix, [-0.25; 480]);
        }
        mix.fill(0.25);
        host.mix_received(&mut mix);
        assert!(mix[0] > -0.25 && mix[0] < -0.24);
        assert_eq!(mix[479], 0.25);
    }

    #[test]
    fn a_host_muted_before_priming_never_leaks_guest_audio() {
        let host = AudioBridge::new(Role::Host);
        host.set_muted(true);
        assert!(host.push_received(&[0.5; REFILL]));
        let mut mix = [0.25; 480];
        host.mix_received(&mut mix);
        assert_eq!(mix, [0.25; 480]);

        host.set_muted(false);
        host.mix_received(&mut mix);
        assert!(mix[0] > 0.25 && mix[0] < 0.26);
        assert_eq!(mix[479], 0.75);
    }

    #[test]
    fn long_host_callbacks_raise_priming_and_count_only_one_underrun_per_gap() {
        let host = AudioBridge::with_buffer(Role::Host, ReceiveBuffer::LowLatency);
        assert_eq!(
            host.priming_samples(),
            ReceiveBuffer::LowLatency.start_frames() * 2
        );
        assert!(host.push_received(&[0.5; 960]));
        let mut mix = [0.25; 1_056 * 2];
        let (_, allocations) = crate::rt_guard::forbid_alloc(|| host.mix_received(&mut mix));
        assert_eq!(allocations, 0);
        assert_eq!(mix, [0.25; 1_056 * 2]);
        assert_eq!(host.underruns(), 0);
        assert_eq!(host.priming_samples(), 1_056 * 2);
        assert_eq!(host.callback_frames(), 1_056);

        assert!(host.push_received(&[0.5; 1_056 * 2 - 960]));
        host.mix_received(&mut mix);
        assert_eq!(mix[1_056 * 2 - 1], 0.75);
        for _ in 0..2 {
            mix.fill(0.25);
            host.mix_received(&mut mix);
            assert_eq!(mix[1_056 * 2 - 1], 0.25);
        }
        assert_eq!(host.underruns(), 1);

        host.mix_received(&mut [0.0; QUEUE_SAMPLES * 2]);
        assert_eq!(host.priming_samples(), MAX_CALLBACK_FLOOR);
        assert!(host.push_received(&[0.5; MAX_CALLBACK_FLOOR]));
        mix.fill(0.25);
        host.mix_received(&mut mix);
        assert_eq!(mix[1_056 * 2 - 1], 0.75);
        assert_eq!(host.underruns(), 1);
    }

    #[test]
    fn full_ring_rejects_input_without_overwriting_or_splitting_a_frame() {
        let guest = AudioBridge::new(Role::Guest);
        guest.set_transmit(true);
        guest.tap_guest(&[0.5; QUEUE_SAMPLES]);
        guest.tap_guest(&[-0.5; 2]);
        assert_eq!(guest.pop_sent(&mut [0.0; 1]), 0);
        let mut result = [0.0; QUEUE_SAMPLES];
        assert_eq!(guest.pop_sent(&mut result), QUEUE_SAMPLES);
        assert!(result.iter().all(|value| *value == 0.5));
    }
}
