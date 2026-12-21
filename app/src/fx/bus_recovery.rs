//! Selective recovery of a bus fault (#227). The callback only isolates
//! damaged state. The UI prepares replacements while the old rack is live.
use super::*;
use crate::fx_health::FxHealth;

impl Rack {
    /// A MERGE unit touches its deck and Master in the same buffer. Stop its
    /// second half before the other bus can run, even across a reassignment.
    #[inline]
    pub(crate) fn process_guarded(&mut self, bus: usize, buf: &mut [f32], rate: u32) -> u64 {
        let health = &crate::fx_health::RACK_HEALTH;
        let mut ran = false;
        let faults = health.process_bus(bus, buf, |samples| {
            ran = true;
            self.process(bus, samples, rate);
        });
        if ran {
            if let Some(merge) = self.merge.as_deref_mut() {
                if health.quarantined() & (1 << bus) != 0 {
                    merge.suspend_bus(bus);
                }
            }
        }
        faults
    }
}

struct Plan {
    mask: u8,
    identity: *const Rack,
    rate: usize,
    prior_bytes: usize,
    retained_bytes: usize,
    settings: [UnitParams; 2],
    pads: [bool; 4],
    pad_sets: [PadSet; 4],
    master_release: bool,
    merge: [Option<usize>; 2],
}

struct Prepared {
    channels: Box<Rack>,
    merge: crate::mfx::Repairs,
}

impl Plan {
    fn capture(live: &Rack, mask: u8) -> Self {
        let affected = |ch: usize| mask & (1 << ch) != 0;
        let mut retained_bytes = live.expanded_bytes;
        for (ch, charge) in live.bus_bytes.iter().enumerate() {
            if affected(ch) {
                retained_bytes -= *charge;
            }
        }
        Self {
            mask,
            identity: std::ptr::from_ref(live),
            rate: live.rate_capacity,
            prior_bytes: live.expanded_bytes,
            retained_bytes,
            settings: live.units.each_ref().map(|unit| {
                let mut p = unit.params;
                for (ch, assigned) in p.assign.iter_mut().enumerate() {
                    *assigned &= affected(ch);
                }
                p
            }),
            pads: std::array::from_fn(|ch| affected(ch) && live.pads[ch].is_some()),
            pad_sets: live.pad_set,
            master_release: affected(MASTER) && live.master_rel.is_some(),
            merge: live
                .merge
                .as_ref()
                .map_or([None; 2], |m| m.suspended_rates()),
        }
    }

    // Only the selected histories need new storage. Scratch is overwritten on
    // each callback and stays with the live rack. Include every unaffected
    // channel and the fixed-rate MERGE units in the usual expansion ceiling.
    fn prepare(&self) -> Option<Prepared> {
        let mut r = Box::new(Rack::with_scratch(self.rate, Default::default()));
        r.expanded_bytes = self.retained_bytes;
        let fresh = Mutex::new(Some(r));
        populate_rack(
            &mut fresh.lock(),
            self.settings,
            self.pads,
            self.pad_sets,
            self.master_release,
            false,
            self.rate,
        )?;
        let channels = fresh.into_inner()?;
        if !channels.beat_fx_prepared(&self.settings) {
            return None;
        }
        Some(Prepared {
            channels,
            merge: crate::mfx::Repairs::prepare(self.merge)?,
        })
    }

    // Only the UI changes routing and prepares cores. The callback may have
    // faulted another bus in the meantime. Never clear that quarantine.
    fn publish(&self, live: &mut Rack, health: &FxHealth, ready: &mut Prepared) -> bool {
        if health.quarantined() != self.mask
            || !std::ptr::eq(self.identity, live)
            || live.expanded_bytes != self.prior_bytes
            || live
                .merge
                .as_ref()
                .map_or([None; 2], |m| m.suspended_rates())
                != self.merge
        {
            return false;
        }
        let fresh = &mut ready.channels;
        for ch in 0..CHANNELS {
            if self.mask & (1 << ch) == 0 {
                continue;
            }
            for (a, b) in live.units.iter_mut().zip(&mut fresh.units) {
                std::mem::swap(&mut a.channels[ch], &mut b.channels[ch]);
            }
            live.bus_bytes[ch] = fresh.bus_bytes[ch];
            match ch {
                MASTER => {
                    std::mem::swap(&mut live.master_rel, &mut fresh.master_rel);
                    std::mem::swap(&mut live.master_cfx, &mut fresh.master_cfx);
                    live.master_cfx_period = 0;
                }
                SAMPLER => {
                    std::mem::swap(&mut live.sampler_cfx, &mut fresh.sampler_cfx);
                    live.sampler_cfx_period = 0;
                }
                _ => std::mem::swap(&mut live.pads[ch], &mut fresh.pads[ch]),
            }
        }
        if let Some(merge) = live.merge.as_deref_mut() {
            merge.install_repairs(&mut ready.merge);
        }
        live.expanded_bytes = fresh.expanded_bytes;
        if let Some(reduction) = fresh.capacity_reduction() {
            live.note_capacity(reduction.requested, reduction.prepared);
        }
        health.clear_repaired(self.mask);
        true
    }
}

/// Never replace healthy buses just because another bus had a bad sample.
/// A callback-wide unwind still needs the separate complete rack rebuild.
pub(crate) fn repair_quarantined(
    shared: &Mutex<Option<Box<Rack>>>,
    health: &FxHealth,
    mask: u8,
) -> bool {
    let plan = {
        let Some(guard) = shared.try_lock() else {
            return false;
        };
        if mask == 0 || health.quarantined() != mask {
            return false;
        }
        let Some(live) = guard.as_deref() else {
            // A previous detach has already removed all DSP history.
            health.clear_repaired(mask);
            return true;
        };
        Plan::capture(live, mask)
    };
    let Some(mut ready) = plan.prepare() else {
        return false;
    };
    let Some(mut guard) = shared.try_lock() else {
        return false;
    };
    let installed = guard
        .as_deref_mut()
        .is_some_and(|r| plan.publish(r, health, &mut ready));
    if installed && std::ptr::eq(shared, &RACK) {
        live::MAIL.repaired(guard.as_deref());
    }
    drop(guard);
    drop(ready);
    installed
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fx_health::{AutoRecovery, Recovery};
    use std::time::Instant;

    fn echo(assign: &[usize]) -> [UnitParams; 2] {
        let mut p = UnitParams::new();
        ab_shipped_unit(&mut p);
        for &bus in assign {
            p.assign[bus] = true;
        }
        p.slots = [SlotParams::new(Kind::Echo); 3];
        p.slots[0].on = true;
        p.slots[0].level = 0.75;
        p.slots[0].time_ms = Some(50.0);
        [p, UnitParams::new()]
    }

    fn route(settings: [UnitParams; 2], rate: u32) -> Box<Rack> {
        let mut r =
            prepare_recovery_at(settings, [false; 4], [PadSet::NONE; 4], false, false, rate)
                .unwrap();
        r.enabled = true;
        for (unit, p) in r.units.iter_mut().zip(settings) {
            unit.params = p;
        }
        r
    }

    fn fault(health: &FxHealth, bus: usize) {
        let mut block = [0.25, -0.5];
        assert_eq!(health.process_bus(bus, &mut block, |s| s[0] = f32::NAN), 1);
        assert_eq!(block, [0.0, -0.5]);
    }

    #[test]
    fn recovered_deck_cannot_replay_its_tail_and_healthy_echo_stays_bit_exact() {
        let _fp = ab_shipped_fp();
        for rate in [48_000, 96_000] {
            let health = FxHealth::new();
            let mut recovery = AutoRecovery::default();
            let mut live = route(echo(&[0, 1]), rate);
            let mut control = route(echo(&[1]), rate);
            let delay = rate as usize / 20;
            let mut tone = vec![0.0; delay * 6];
            for (i, s) in tone.chunks_exact_mut(2).enumerate() {
                let x = (i as f32 * 0.076).sin() * 0.35;
                s.copy_from_slice(&[x, -x]);
            }
            for input in tone.chunks(512) {
                live.begin_period(input.len() / 2, rate);
                control.begin_period(input.len() / 2, rate);
                live.process(0, &mut input.to_vec(), rate);
                live.process(1, &mut input.to_vec(), rate);
                control.process(1, &mut input.to_vec(), rate);
            }
            let bytes = live.expanded_bytes;
            let shared = Mutex::new(Some(live));
            let now = Instant::now();
            fault(&health, 0);
            assert_eq!(recovery.poll(true, now), Recovery::Wait);
            let mut dry = [0.25, -0.25];
            health.process_bus(0, &mut dry, |_| panic!("ran quarantined deck"));
            assert_eq!(dry, [0.25, -0.25]);
            let settled = now + AutoRecovery::SETTLE;
            assert_eq!(recovery.poll(true, settled), Recovery::Rebuild);
            assert!(repair_quarantined(&shared, &health, 1));
            recovery.rebuilt(settled);
            assert_eq!(
                recovery.poll(health.quarantined() != 0, settled),
                Recovery::Idle
            );
            let mut live = shared.into_inner().unwrap();
            assert_eq!(live.expanded_bytes, bytes);
            let mut peak = 0.0f32;
            for _ in 0..(delay * 3).div_ceil(256) {
                let mut repaired = [0.0; 512];
                let mut unaffected = [0.0; 512];
                let mut expected = [0.0; 512];
                let (_, calls) = crate::rt_guard::forbid_alloc(|| {
                    live.begin_period(256, rate);
                    control.begin_period(256, rate);
                    health.process_bus(0, &mut repaired, |s| live.process(0, s, rate));
                    health.process_bus(1, &mut unaffected, |s| live.process(1, s, rate));
                    control.process(1, &mut expected, rate);
                });
                assert_eq!(calls, 0);
                assert!(repaired.iter().all(|&x| x == 0.0), "stale tail at {rate}");
                assert_eq!(unaffected.map(f32::to_bits), expected.map(f32::to_bits));
                peak = unaffected.iter().map(|x| x.abs()).fold(peak, f32::max);
            }
            assert!(peak > 1e-4, "reference tail was silent");
            // A new impulse must repeat on the restored channel.
            let mut pulse = vec![0.0; delay * 4];
            pulse[0] = 0.5;
            for b in pulse.chunks_mut(512) {
                live.begin_period(b.len() / 2, rate);
                health.process_bus(0, b, |s| live.process(0, s, rate));
            }
            assert!(pulse[delay..].iter().any(|x| x.abs() > 1e-4));
            assert_eq!(health.quarantined(), 0);
        }
    }

    #[test]
    fn busy_or_changed_rack_keeps_faults_latched_until_fresh_publication() {
        let health = FxHealth::new();
        let settings = echo(&[0]);
        let mut live = prepare_recovery_at(
            settings,
            [true, false, false, false],
            [PadSet::NONE; 4],
            true,
            false,
            96_000,
        )
        .unwrap();
        live.units[0].params = settings[0];
        live.master_rel.as_deref_mut().unwrap().ring.w = 77;
        live.pads[0].as_deref_mut().unwrap().ch.ring.w = 17;
        live.sampler_cfx_period = 123;
        let bytes = live.expanded_bytes;
        let shared = Mutex::new(Some(live));
        fault(&health, MASTER);
        let mask = 1 << MASTER;
        let plan = {
            let guard = shared.lock();
            assert!(!repair_quarantined(&shared, &health, mask));
            Plan::capture(guard.as_deref().unwrap(), mask)
        };
        let mut staged = plan.prepare().unwrap();
        fault(&health, SAMPLER);
        fault(&health, 0);
        let all = mask | (1 << SAMPLER) | 1;
        {
            let mut locked = shared.lock();
            let r = locked.as_deref_mut().unwrap();
            assert!(!plan.publish(r, &health, &mut staged));
            assert_eq!(health.quarantined(), all);
            assert_eq!(r.master_rel.as_deref().unwrap().ring.w, 77);
            assert_eq!(r.sampler_cfx_period, 123);
        }
        drop(staged);
        let plan = Plan::capture(shared.lock().as_deref().unwrap(), all);
        let mut ready = plan.prepare().unwrap();
        let mut guard = shared.lock();
        let r = guard.as_deref_mut().unwrap();
        let (published, calls) =
            crate::rt_guard::forbid_alloc(|| plan.publish(r, &health, &mut ready));
        assert!(published);
        assert_eq!(calls, 0);
        assert_eq!(r.expanded_bytes, bytes);
        assert_eq!(r.master_rel.as_deref().unwrap().ring.w, 0);
        assert_eq!(r.sampler_cfx_period, 0);
        assert_eq!(r.pads[0].as_deref().unwrap().ch.ring.w, 0);
        assert_eq!(health.quarantined(), 0);
        assert_eq!(health.take_new_faults(), 0);
    }
}

// Pair two runs per mode in opposite order. Keep the clock outside the
// synthetic callback and avoid a host-speed threshold on a shared runner.
#[cfg(all(
    test,
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn reverb_tail_cost_with_and_without_denormal_flushing() {
    use serde_json::json;
    use std::hint::black_box;
    use std::time::Instant;
    const RATE: u32 = 48_000;
    const BLOCK: usize = 512;
    const PRIME: usize = 40;
    const BUFFERS: usize = 800;
    let cpu = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let model = cpu
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(k, _)| matches!(k.trim(), "model name" | "CPU part"))
        .map_or(std::env::consts::ARCH, |(_, s)| s.trim());
    let mut runs = Vec::new();
    for flush in [false, true, true, false] {
        let mut r = Rack::new();
        let mut p = UnitParams::new();
        ab_shipped_unit(&mut p);
        p.assign[0] = true;
        p.single = true;
        p.one = SlotParams {
            on: true,
            level: 0.55,
            ..SlotParams::new(Kind::Reverb)
        };
        r.enabled = true;
        r.units[0].params = p;
        r.units[0].prepare(&p.assign);
        r.prepare_rev();
        let health = FxHealth::new();
        let mut costs = Vec::with_capacity(BUFFERS);
        let mut block = [0.0; BLOCK * 2];
        let mut early = 0.0f32;
        let mut late = 0.0f32;
        for b in 0..(PRIME + BUFFERS) {
            if b < PRIME {
                for (frame, pair) in block.chunks_exact_mut(2).enumerate() {
                    let t = (b * BLOCK + frame) as f32 / RATE as f32;
                    let x = 0.25 * (t * 440.0 * std::f32::consts::TAU).sin();
                    pair.copy_from_slice(&[x, x * 0.9]);
                }
            } else {
                block.fill(0.0);
            }
            let start = Instant::now();
            let invalid = {
                let _mode = flush.then(ab_shipped_fp);
                r.begin_period(BLOCK, RATE);
                health.process_bus(0, black_box(&mut block), |s| r.process(0, s, RATE))
            };
            let ns = start.elapsed().as_nanos() as u64;
            assert_eq!(invalid, 0);
            assert_eq!(health.quarantined(), 0);
            if b >= PRIME {
                costs.push(ns);
                let peak = block.iter().map(|x| x.abs()).fold(0.0f32, f32::max);
                if b < PRIME + 32 {
                    early = early.max(peak);
                }
                if b >= PRIME + BUFFERS - 32 {
                    late = late.max(peak);
                }
            }
        }
        assert!(
            early > 1e-5 && late < early,
            "expected a decaying reverb tail, got {early} to {late}"
        );
        let mut sorted = costs.clone();
        sorted.sort_unstable();
        let median = sorted[BUFFERS / 2] as f64 / BLOCK as f64;
        let p99 = sorted[BUFFERS * 99 / 100] as f64 / BLOCK as f64;
        println!("REVERB {model}, {RATE} Hz, {BLOCK} frames, flush={flush}, {median:.1} ns/frame median, {p99:.1} p99");
        runs.push(
            json!({"flushed":flush, "p50_ns_per_frame":median, "p99_ns_per_frame":p99,
            "initial_tail_peak":early, "final_tail_peak":late, "buffer_ns":costs}),
        );
    }
    if let Some(dir) = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let report = json!({"cpu":model, "arch":std::env::consts::ARCH, "rate":RATE, "frames":BLOCK,
            "debug_assertions":cfg!(debug_assertions), "warmup_blocks":PRIME, "silent_blocks":BUFFERS,
            "workload":"one guarded live REVERB deck bus at LEVEL 0.55, 440 Hz into silence", "runs":runs});
        std::fs::write(
            dir.join("fx-reverb-tail.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
}
