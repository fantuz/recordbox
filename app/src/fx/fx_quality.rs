//! Beat FX quality baseline and A/B benchmark (#154, #182).
//!
//! Every Beat FX kind is driven through `Rack::process` on deck 0 at 48 kHz with a
//! 440 Hz sine at -12 dBFS, as the interface routes it (`ab_shipped_unit`: the live path)
//! and in the audio callback's floating-point mode (`ab_shipped_fp`: denormals flushed).
//! Those two hooks live in `fx.rs`, so this file can also be dropped unchanged into another
//! tree of the same rack (adamsardo/recordbox) with its own hooks, for an A/B comparison.
//!
//! - `fx_quality_matches_the_committed_baseline` (runs in the normal suite and in the native
//!   FX batch) renders every kind and fails if a click grows, a tail is cut, the wet level
//!   moves or the output starts to depend on the buffer size, compared with
//!   `fx/fx_quality_baseline.json`. After an intended sound change (for instance fixing
//!   #235), regenerate it with
//!   `RECORDBOX_FX_BASELINE_WRITE=app/src/fx/fx_quality_baseline.json cargo test --bin recordbox fx_quality_matches -- --nocapture`
//!   and commit the new file with the change, so a review sees each effect's numbers move.
//! - `fx_ab_bench` (ignored; timing) prints one `FXAB` line per kind with the same metrics
//!   and the CPU cost: median and p99 ns per stereo frame while playing, on silence with the
//!   effect still on (where tails decay towards subnormals), and after OFF. It fails if any
//!   kind costs more than `SILENT_RATIO_LIMIT` times as much on silence as while playing,
//!   which is what a lost denormal flush looks like (about 10x).
//!
//! Metrics, all from the left channel:
//! - clicks: the largest second difference (a high-pass that a 440 Hz sine barely excites)
//!   in the 30 ms after ON, after a LEVEL step 0.55 -> 0.85 and after OFF, in dB relative to
//!   the dry tone's. About 0 dB: nothing stands out; a hard step reads +40 dB or more.
//! - wet: RMS of (output - dry) over the last second of a 2.5 s ON stretch, relative to the
//!   dry tone. tail: wet RMS in the 300 ms after OFF relative to that ON wet level.
//! - block: the largest difference between 64- and 512-frame renders of the same second.
use super::*;
use std::time::Instant;

const RATE: u32 = 48_000;
const BLOCK: usize = 512;

/// Tail floors kept from before a baseline change lowered them. Interpolated REVERB reads
/// moved REVERB DOWN's tail from -9.7 to -11.0 dB; its floor stays at the old -12.7 dB instead
/// of following the new figure down to -14.0 dB.
const TAIL_FLOORS_DB: [(&str, f32); 1] = [("REVERB_DOWN", -12.72)];

/// How far a measurement may move from the baseline before the guard fails. Wide enough
/// for platform differences in `sin`/`exp`/`tan` (Linux, macOS, Windows), narrow enough to
/// catch a new click (+6 dB is twice the step), a cut tail or a level change.
const CLICK_TOLERANCE_DB: f32 = 1.5;
const WET_TOLERANCE_DB: f32 = 1.0;
const TAIL_TOLERANCE_DB: f32 = 3.0;
const BLOCK_TOLERANCE: f32 = 1e-3;
const BLOCK_RATIO: f32 = 1.5;
/// A lost denormal flush makes silence cost about ten times as much as playing.
const SILENT_RATIO_LIMIT: f64 = 4.0;

fn tone(frames: usize, start: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            let t = (start + i) as f32 / RATE as f32;
            let v = 0.25 * (t * 440.0 * std::f32::consts::TAU).sin();
            [v, v * 0.9]
        })
        .collect()
}

fn rack_for(kind: Kind, level: f32) -> Box<Rack> {
    rack_for_with(kind, level, |_| {})
}

/// `rack_for` with a change to the routed unit (a #180 sound choice).
fn rack_for_with(kind: Kind, level: f32, choose: fn(&mut UnitParams)) -> Box<Rack> {
    let mut rack = Box::new(Rack::new());
    let mut unit = UnitParams::new();
    unit.assign[0] = true;
    unit.single = info_of(kind).single_id >= 0;
    let slot = SlotParams {
        on: true,
        level,
        ..SlotParams::new(kind)
    };
    if unit.single {
        unit.one = slot;
    } else {
        unit.slots[0] = slot;
    }
    ab_shipped_unit(&mut unit);
    choose(&mut unit);
    rack.enabled = true;
    rack.units[0].params = unit;
    rack.units[0].prepare(&unit.assign);
    rack.prepare_rev();
    rack
}

fn slot_mut(rack: &mut Rack) -> &mut SlotParams {
    let p = &mut rack.units[0].params;
    if p.single {
        &mut p.one
    } else {
        &mut p.slots[0]
    }
}

/// Render `frames` of the tone (or silence) through the rack in `block`-frame calls.
fn run(
    rack: &mut Rack,
    at: &mut usize,
    frames: usize,
    block: usize,
    silent: bool,
    out: &mut Vec<f32>,
) {
    let mut done = 0;
    while done < frames {
        let n = block.min(frames - done);
        let mut buf = if silent {
            vec![0.0; n * 2]
        } else {
            tone(n, *at)
        };
        rack.process(0, &mut buf, RATE);
        out.extend_from_slice(&buf);
        *at += n;
        done += n;
    }
}

fn d2_peak(x: &[f32]) -> f32 {
    let l: Vec<f32> = x.iter().step_by(2).copied().collect();
    l.windows(3)
        .map(|w| (w[2] - 2.0 * w[1] + w[0]).abs())
        .fold(0.0, f32::max)
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn db(r: f32) -> f32 {
    20.0 * r.max(1e-9).log10()
}

fn ms(m: usize) -> usize {
    m * RATE as usize / 1000
}

/// Retain the preset comparison and independently check the output against
/// the same live signal before blending. Preset and live now differ in their
/// send envelopes and, for example, whether REVERB DOWN interpolates reads.
#[test]
fn all_beat_fx_depth_positions_and_rapid_turns() {
    let _fp = ab_shipped_fp();
    let mut rows = Vec::new();
    let dry = tone(ms(2500), 0);
    let peak = |x: &[f32]| x.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    for info in &INFO {
        for level in [0.25f32, 0.5, 1.0] {
            let mut pair = Vec::new();
            let mut reference_delta = 0.0;
            for live in [false, true] {
                let mut rack = rack_for(info.kind, level);
                let index = if rack.units[0].params.single { 3 } else { 0 };
                if live {
                    rack.units[0].channels[0].as_mut().unwrap().slots[index].live_delta_energy =
                        Some((0.0, 0));
                } else {
                    rack.units[0].params.live_depth = None;
                }
                let mut at = 0;
                let mut out = Vec::new();
                run(&mut rack, &mut at, ms(2500), BLOCK, false, &mut out);
                assert_eq!(out.len(), dry.len());
                assert!(
                    out.iter().all(|v| v.is_finite()),
                    "{} at {level}",
                    info.name
                );
                let delta: Vec<_> = out.iter().zip(&dry).map(|(x, d)| x - d).collect();
                let delta_rms = rms(&delta);
                if !live {
                    reference_delta = delta_rms;
                    if level == 0.5 {
                        assert!(
                            reference_delta > 1e-6,
                            "{} needs a stronger reference",
                            info.name
                        );
                    }
                }
                let mut metrics = serde_json::json!({
                    "peak": peak(&out), "rms": rms(&out),
                    "delta_peak": peak(&delta), "delta_rms": delta_rms,
                });
                if live {
                    let (energy, count) = rack.units[0].channels[0].as_mut().unwrap().slots[index]
                        .live_delta_energy
                        .take()
                        .unwrap();
                    assert_eq!(count, delta.len(), "{}", info.name);
                    let before = (energy / count as f64).sqrt();
                    assert!(
                        before.is_finite() && before > 1e-6,
                        "{} needs an audible live signal",
                        info.name
                    );
                    // Measure the output after the whole rack. The input meter
                    // observes the signal, without changing any gains or samples.
                    let after = (delta.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>()
                        / count as f64)
                        .sqrt();
                    let ratio = after / before;
                    let target = f64::from(level * level);
                    assert!(
                        (target - 0.001..=target + 0.001).contains(&ratio),
                        "{} at {level} live RMS ratio {ratio} vs {target}",
                        info.name
                    );
                    metrics["pre_blend_delta_rms"] = before.into();
                    metrics["blend_rms_ratio"] = ratio.into();
                    if reference_delta > 1e-6 {
                        metrics["preset_rms_ratio"] = (delta_rms / reference_delta).into();
                    }
                    let gains =
                        |r: &Rack| r.units[0].channels[0].as_ref().unwrap().slots[index].live_gains;
                    let state = gains(&rack);
                    assert_eq!(state[2].cur, level * level, "{}", info.name);
                    metrics["live_sound"] = serde_json::json!(rack.units[0].params.live_sound);
                    metrics["depth"] = state[2].cur.into();
                    metrics["loop_feedback_target"] = state[3].target.into();
                    // At 48 kHz the 3.33 ms depth ramp spans 159 frames.
                    // Interrupt it every 32 frames. Quantized source positions
                    // may jump but the blend must remain continuous.
                    let mut previous = state[2].cur;
                    let mut max_step = 0.0f32;
                    for raw in [0, 127, 32, 96, 1, 126, 0] {
                        slot_mut(&mut rack).level = raw as f32 / 127.0;
                        for _ in 0..32 {
                            let mut sample = [0.125f32; 2];
                            rack.process(0, &mut sample, RATE);
                            assert!(sample.iter().all(|x| x.is_finite()), "{}", info.name);
                            let next = gains(&rack)[2].cur;
                            max_step = max_step.max((next - previous).abs());
                            previous = next;
                        }
                    }
                    assert!(
                        max_step > 0.0 && max_step < 0.0064,
                        "{} {max_step}",
                        info.name
                    );
                    metrics["max_depth_step"] = max_step.into();
                }
                pair.push(metrics);
            }
            rows.push(serde_json::json!({
                "effect": info.name, "level": level, "reference": pair[0], "live": pair[1],
            }));
        }
    }
    assert_eq!(rows.len(), 36 * 3);
    if let Some(dir) = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR") {
        let report = serde_json::json!({
            "rate": RATE, "block": BLOCK, "frames": dry.len() / 2,
            "dry_peak": peak(&dry), "dry_rms": rms(&dry), "measurements": rows,
        });
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("fx-depth.json"),
            serde_json::to_vec_pretty(&report).unwrap(),
        )
        .unwrap();
    }
}

/// The sound metrics of one kind (see the module comment).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Quality {
    wet_db: f32,
    on_click_db: f32,
    level_step_db: f32,
    off_click_db: f32,
    tail_db: f32,
    block_diff: f32,
}

fn quality(kind: Kind) -> (Quality, bool) {
    quality_with(kind, |_| {})
}

fn quality_with(kind: Kind, choose: fn(&mut UnitParams)) -> (Quality, bool) {
    let rack_for = |kind, level| rack_for_with(kind, level, choose);
    let dry_d2 = d2_peak(&tone(ms(100), 0)).max(1e-9);
    let dry_rms = rms(&tone(ms(1000), 0));
    // 100 ms off, 2.5 s ON at LEVEL 0.55, a step to 0.85 for 500 ms, OFF, 600 ms more.
    let mut rack = rack_for(kind, 0.55);
    slot_mut(&mut rack).on = false;
    let (mut at, mut out) = (0usize, Vec::new());
    run(&mut rack, &mut at, ms(100), BLOCK, false, &mut out);
    slot_mut(&mut rack).on = true;
    let on_at = out.len();
    run(&mut rack, &mut at, ms(2500), BLOCK, false, &mut out);
    slot_mut(&mut rack).level = 0.85;
    let step_at = out.len();
    run(&mut rack, &mut at, ms(500), BLOCK, false, &mut out);
    slot_mut(&mut rack).on = false;
    let off_at = out.len();
    run(&mut rack, &mut at, ms(600), BLOCK, false, &mut out);
    let finite = out.iter().all(|v| v.is_finite());
    let w30 = ms(30) * 2;
    let wet = |a: usize, b: usize| {
        let d = tone((b - a) / 2, a / 2);
        let diff: Vec<f32> = out[a..b].iter().zip(&d).map(|(o, d)| o - d).collect();
        rms(&diff)
    };
    let wet_on = wet(step_at - ms(1000) * 2, step_at).max(1e-9);
    let block_diff = {
        let mut a = rack_for(kind, 0.55);
        let mut b = rack_for(kind, 0.55);
        let (mut ta, mut tb, mut oa, mut ob) = (0, 0, Vec::new(), Vec::new());
        run(&mut a, &mut ta, ms(1000), 64, false, &mut oa);
        run(&mut b, &mut tb, ms(1000), 512, false, &mut ob);
        oa.iter()
            .zip(&ob)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max)
    };
    let q = Quality {
        wet_db: db(wet_on / dry_rms),
        on_click_db: db(d2_peak(&out[on_at..on_at + w30]) / dry_d2),
        level_step_db: db(d2_peak(&out[step_at..step_at + w30]) / dry_d2),
        off_click_db: db(d2_peak(&out[off_at..off_at + w30]) / dry_d2),
        tail_db: db(wet(off_at, off_at + ms(300) * 2) / wet_on),
        block_diff,
    };
    (q, finite)
}

fn name_of(info: &Info) -> String {
    info.name.replace(' ', "_")
}

#[test]
fn reverb_and_helix_transitions_stay_smooth_without_cutting_the_reverb_tail() {
    let _fp = ab_shipped_fp();
    let (reverb, finite) = quality(Kind::Reverb);
    assert!(finite && reverb.off_click_db <= 6.0, "{reverb:?}");
    assert!(
        reverb.tail_db > 7.2,
        "return faded with the send: {reverb:?}"
    );
    let (helix, finite) = quality(Kind::Helix);
    assert!(
        finite && helix.level_step_db <= 6.0 && helix.off_click_db <= 6.0,
        "{helix:?}"
    );
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Baseline {
    rate: u32,
    kinds: std::collections::BTreeMap<String, Quality>,
}

/// Why `now` exceeds `base`, if it does.
fn regressions(base: &Quality, now: &Quality) -> Vec<String> {
    let mut out = Vec::new();
    for (what, b, n) in [
        ("ON click", base.on_click_db, now.on_click_db),
        ("LEVEL step click", base.level_step_db, now.level_step_db),
        ("OFF click", base.off_click_db, now.off_click_db),
    ] {
        if n > b + CLICK_TOLERANCE_DB {
            out.push(format!(
                "{what} {n:.1} dB > baseline {b:.1} dB + {CLICK_TOLERANCE_DB}"
            ));
        }
    }
    if (now.wet_db - base.wet_db).abs() > WET_TOLERANCE_DB {
        out.push(format!(
            "wet level {:.1} dB, baseline {:.1} dB (+/- {WET_TOLERANCE_DB})",
            now.wet_db, base.wet_db
        ));
    }
    if now.tail_db < base.tail_db - TAIL_TOLERANCE_DB {
        out.push(format!(
            "tail {:.1} dB < baseline {:.1} dB - {TAIL_TOLERANCE_DB} (cut short?)",
            now.tail_db, base.tail_db
        ));
    }
    if now.block_diff > base.block_diff * BLOCK_RATIO + BLOCK_TOLERANCE {
        out.push(format!("64- vs 512-frame difference {:.2e} > baseline {:.2e} x {BLOCK_RATIO} + {BLOCK_TOLERANCE:e}", now.block_diff, base.block_diff));
    }
    out
}

/// The echo figures committed before the #180 decision (LEVEL also scaled feedback).
const ECHO_BASELINE_BEFORE_180: [(&str, Kind, Quality); 6] = [
    (
        "ECHO",
        Kind::Echo,
        Quality {
            wet_db: -11.06391,
            on_click_db: 0.0020281875,
            level_step_db: 6.230879,
            off_click_db: 7.68427,
            tail_db: 12.534381,
            block_diff: 0.0,
        },
    ),
    (
        "PING_PONG",
        Kind::PingPong,
        Quality {
            wet_db: -11.045079,
            on_click_db: 0.0020281875,
            level_step_db: 6.230879,
            off_click_db: 7.68427,
            tail_db: 12.596215,
            block_diff: 0.04991126,
        },
    ),
    (
        "LOW_CUT_ECHO",
        Kind::LowCutEcho,
        Quality {
            wet_db: -12.453575,
            on_click_db: 0.0020281875,
            level_step_db: 5.3586,
            off_click_db: 6.8518143,
            tail_db: 12.5345335,
            block_diff: 0.0,
        },
    ),
    (
        "UP_ECHO",
        Kind::UpEcho,
        Quality {
            wet_db: -13.036052,
            on_click_db: 0.0020281875,
            level_step_db: 5.4753156,
            off_click_db: 4.1927986,
            tail_db: -15.200938,
            block_diff: 0.0,
        },
    ),
    (
        "DOWN_ECHO",
        Kind::DownEcho,
        Quality {
            wet_db: -13.054955,
            on_click_db: 0.0020281875,
            level_step_db: 4.569686,
            off_click_db: 3.3932865,
            tail_db: -17.379608,
            block_diff: 0.10562978,
        },
    ),
    (
        "PITCH_ECHO",
        Kind::PitchEcho,
        Quality {
            wet_db: -12.958231,
            on_click_db: 0.0020281875,
            level_step_db: 3.5949097,
            off_click_db: 3.4704394,
            tail_db: 8.622702,
            block_diff: 0.0,
        },
    ),
];

/// The SPIRAL figures committed before the soft loop limit (rekordbox's hard clip), which
/// rekordbox parity must reproduce.
const SPIRAL_FIGURES_HARD_CLIP: [(&str, Kind, Quality); 3] = [
    (
        "SPIRAL",
        Kind::Spiral,
        Quality {
            wet_db: -32.896393,
            on_click_db: 0.0020281875,
            level_step_db: 4.3690495,
            off_click_db: 4.4100943,
            tail_db: 16.597393,
            block_diff: 0.0015284866,
        },
    ),
    (
        "SPIRAL_UP",
        Kind::SpiralUp,
        Quality {
            wet_db: -26.918224,
            on_click_db: 0.0020281875,
            level_step_db: 9.478578,
            off_click_db: 17.348158,
            tail_db: -6.0182614,
            block_diff: 0.0132186115,
        },
    ),
    (
        "SPIRAL_DOWN",
        Kind::SpiralDown,
        Quality {
            wet_db: -31.29094,
            on_click_db: -0.048979484,
            level_step_db: 0.34418923,
            off_click_db: 1.292242,
            tail_db: -2.0320175,
            block_diff: 0.03037709,
        },
    ),
];

/// The REVERB figures committed before interpolated reads (rekordbox's whole-frame reads
/// at 48 kHz), which rekordbox parity must reproduce.
const REVERB_FIGURES_WHOLE_FRAME_READS: [(&str, Kind, Quality); 3] = [
    (
        "REVERB",
        Kind::Reverb,
        Quality {
            wet_db: -19.887407,
            on_click_db: 0.0020281875,
            level_step_db: -0.08199704,
            off_click_db: 0.63597196,
            tail_db: 10.184382,
            block_diff: 0.026362732,
        },
    ),
    (
        "REVERB_UP",
        Kind::ReverbUp,
        Quality {
            wet_db: -26.69013,
            on_click_db: 0.0020281875,
            level_step_db: 18.9063,
            off_click_db: 21.303236,
            tail_db: -13.115328,
            block_diff: 0.0,
        },
    ),
    (
        "REVERB_DOWN",
        Kind::ReverbDown,
        Quality {
            wet_db: -18.219341,
            on_click_db: 0.003744375,
            level_step_db: 3.312779,
            off_click_db: 1.5311134,
            tail_db: -9.71859,
            block_diff: 0.005887702,
        },
    ),
];

#[test]
fn rekordbox_parity_reproduces_the_whole_frame_reverb_and_improved_reads_interpolate() {
    // #180 item 3: improved by default (interpolated line reads at every rate), rekordbox's
    // whole-frame reads at 44.1/48 kHz with parity on, which reproduces the figures from
    // before the change exactly.
    parity_reproduces(&REVERB_FIGURES_WHOLE_FRAME_READS);
}

#[test]
fn rekordbox_parity_reproduces_the_hard_spiral_clip_and_improved_bends_softly() {
    // #180 item 3: improved by default (a soft knee in SPIRAL's loop limit), rekordbox's hard
    // clip with parity on, which reproduces the figures from before the change exactly.
    parity_reproduces(&SPIRAL_FIGURES_HARD_CLIP);
}

/// The kinds whose tail rings out after OFF since #258's review, whichever setting: their OFF
/// click and tail figures now measure the ringing tail, so the pre-change tables can't hold
/// them (the tail must only be longer than before).
fn rings_out_since_258(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::UpEcho | Kind::DownEcho | Kind::ReverbUp | Kind::ReverbDown
    )
}

/// Whether figure `what` of `kind` still has to match its pre-change value; a tail that rings
/// out now may only have grown.
fn still_matches(
    kind: Kind,
    what: &str,
    before: f32,
    now: f32,
    failures: &mut Vec<String>,
    name: &str,
) -> bool {
    if !rings_out_since_258(kind) || !matches!(what, "OFF click" | "tail") {
        return true;
    }
    if what == "tail" && now < before {
        failures.push(format!(
            "{name}: tail {now:.2} dB, shorter than before the change ({before:.2} dB)"
        ));
    }
    false
}

/// With rekordbox parity on, each kind's figures match the given pre-change values, and the
/// improved default renders differently.
fn parity_reproduces(figures: &[(&str, Kind, Quality)]) {
    let _fp = ab_shipped_fp();
    let mut failures = Vec::new();
    for &(name, kind, before) in figures {
        let (q, finite) = quality_with(kind, |u| u.live_sound.rekordbox_parity = true);
        assert!(finite, "{name}");
        for (what, b, n) in [
            ("ON click", before.on_click_db, q.on_click_db),
            ("LEVEL step click", before.level_step_db, q.level_step_db),
            ("OFF click", before.off_click_db, q.off_click_db),
            ("wet", before.wet_db, q.wet_db),
            ("tail", before.tail_db, q.tail_db),
        ] {
            if still_matches(kind, what, b, n, &mut failures, name) && (n - b).abs() > 0.05 {
                failures.push(format!(
                    "{name} with parity: {what} {n:.2} dB, before the change {b:.2} dB"
                ));
            }
        }
        // (Block-size dependence may only have fallen: since #258's eased send a fresh turn no
        // longer depends on where the block starts.)
        if q.block_diff > before.block_diff + 1e-4 {
            failures.push(format!(
                "{name} with parity: block difference {:.2e}, before the change {:.2e}",
                q.block_diff, before.block_diff
            ));
        }
        let render = |choose: fn(&mut UnitParams)| {
            let mut rack = rack_for_with(kind, 0.7, choose);
            let (mut at, mut out) = (0usize, Vec::new());
            run(&mut rack, &mut at, ms(1500), BLOCK, false, &mut out);
            out
        };
        let improved = render(|_| {});
        let parity = render(|u| u.live_sound.rekordbox_parity = true);
        if improved == parity {
            failures.push(format!(
                "{name}: the improved default sounds exactly like parity"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_earlier_echo_law_reproduces_the_figures_from_before_the_decision() {
    // Review of #258: the baseline was regenerated over higher LEVEL-step and OFF click
    // figures for the echoes. They come from the louder repeats of the decided law (LEVEL is
    // dry/wet only), not from a new discontinuity: with "LEVEL also shortens echo repeats"
    // on, every echo figure returns to the committed pre-decision value, click by click.
    let _fp = ab_shipped_fp();
    let mut failures = Vec::new();
    for (name, kind, before) in ECHO_BASELINE_BEFORE_180 {
        let (q, finite) = quality_with(kind, |u| u.live_sound.echo_decay_follows_level = true);
        assert!(finite, "{name}");
        for (what, b, n) in [
            ("ON click", before.on_click_db, q.on_click_db),
            ("LEVEL step click", before.level_step_db, q.level_step_db),
            ("OFF click", before.off_click_db, q.off_click_db),
            ("wet", before.wet_db, q.wet_db),
            ("tail", before.tail_db, q.tail_db),
        ] {
            if still_matches(kind, what, b, n, &mut failures, name) && (n - b).abs() > 0.05 {
                failures.push(format!(
                    "{name}: {what} {n:.2} dB, before the decision {b:.2} dB"
                ));
            }
        }
        if q.block_diff > before.block_diff + 1e-4 {
            failures.push(format!(
                "{name}: block difference {:.2e}, before {:.2e}",
                q.block_diff, before.block_diff
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn fx_quality_matches_the_committed_baseline() {
    let _fp = ab_shipped_fp();
    let mut now = Baseline {
        rate: RATE,
        kinds: Default::default(),
    };
    let mut failures = Vec::new();
    for info in INFO.iter() {
        let (q, finite) = quality(info.kind);
        if !finite {
            failures.push(format!("{}: non-finite output", info.name));
        }
        now.kinds.insert(name_of(info), q);
    }
    let json = serde_json::to_string_pretty(&now).unwrap() + "\n";
    if let Some(dir) = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("fx-quality.json"), &json).unwrap();
    }
    if let Some(path) = std::env::var_os("RECORDBOX_FX_BASELINE_WRITE") {
        std::fs::write(&path, &json).unwrap();
        println!(
            "wrote the FX quality baseline to {}",
            std::path::Path::new(&path).display()
        );
        assert!(failures.is_empty(), "{failures:#?}");
        return;
    }
    let base: Baseline = serde_json::from_str(include_str!("fx_quality_baseline.json")).unwrap();
    assert_eq!(base.rate, RATE);
    for (name, q) in &now.kinds {
        let Some(b) = base.kinds.get(name) else {
            failures.push(format!("{name}: no baseline entry; regenerate fx_quality_baseline.json (see fx_quality.rs)"));
            continue;
        };
        for why in regressions(b, q) {
            failures.push(format!("{name}: {why}"));
        }
        // Improvements pass; say so, so the baseline can be tightened with the change.
        for (what, b, n) in [
            ("ON click", b.on_click_db, q.on_click_db),
            ("LEVEL step click", b.level_step_db, q.level_step_db),
            ("OFF click", b.off_click_db, q.off_click_db),
        ] {
            if n < b - 3.0 {
                println!("{name}: {what} improved from {b:.1} to {n:.1} dB; consider regenerating the baseline");
            }
        }
    }
    for name in base.kinds.keys() {
        if !now.kinds.contains_key(name) {
            failures.push(format!("{name}: in the baseline but no longer rendered"));
        }
    }
    for (name, floor) in TAIL_FLOORS_DB {
        if let Some(q) = now.kinds.get(name) {
            if q.tail_db < floor {
                failures.push(format!(
                    "{name}: tail {:.1} dB < its kept floor {floor:.1} dB (cut short?)",
                    q.tail_db
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "Beat FX quality left the committed baseline (fx/fx_quality_baseline.json):\n{}",
        failures.join("\n")
    );
}

#[test]
fn the_quality_guard_flags_clicks_cut_tails_level_and_block_changes() {
    let base = Quality {
        wet_db: -10.0,
        on_click_db: 3.0,
        level_step_db: 6.0,
        off_click_db: 2.0,
        tail_db: 10.0,
        block_diff: 0.0,
    };
    assert!(regressions(&base, &base).is_empty());
    let within = Quality {
        on_click_db: 4.4,
        wet_db: -10.9,
        tail_db: 7.5,
        block_diff: 9e-4,
        ..base
    };
    assert!(regressions(&base, &within).is_empty());
    let click = Quality {
        off_click_db: 40.0,
        ..base
    };
    assert_eq!(regressions(&base, &click).len(), 1);
    let cut = Quality {
        tail_db: -20.0,
        ..base
    };
    assert_eq!(regressions(&base, &cut).len(), 1);
    let louder = Quality {
        wet_db: -7.0,
        ..base
    };
    assert_eq!(regressions(&base, &louder).len(), 1);
    let blocky = Quality {
        block_diff: 0.01,
        ..base
    };
    assert_eq!(regressions(&base, &blocky).len(), 1);
}

fn ns_per_frame(rack: &mut Rack, at: &mut usize, buffers: usize, silent: bool) -> (f64, f64) {
    let mut t = Vec::with_capacity(buffers);
    for _ in 0..buffers {
        let mut buf = if silent {
            vec![0.0; BLOCK * 2]
        } else {
            tone(BLOCK, *at)
        };
        let s = Instant::now();
        rack.process(0, std::hint::black_box(&mut buf), RATE);
        t.push(s.elapsed().as_nanos() as f64 / BLOCK as f64);
        std::hint::black_box(&buf);
        *at += BLOCK;
    }
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (t[t.len() / 2], t[(t.len() * 99) / 100])
}

#[test]
#[ignore = "timing; run alone with --release --test-threads=1 --nocapture"]
fn fx_ab_bench() {
    let _fp = ab_shipped_fp();
    let mut slow = Vec::new();
    for info in INFO.iter() {
        let kind = info.kind;
        let (q, finite) = quality(kind);
        let mut rack = rack_for(kind, 0.55);
        let mut at = 0;
        let mut warm = Vec::new();
        run(&mut rack, &mut at, ms(300), BLOCK, false, &mut warm);
        let (on_p50, on_p99) = ns_per_frame(&mut rack, &mut at, 400, false);
        // Tails decaying on silence with the effect still on, then OFF.
        let (silent_p50, silent_p99) = ns_per_frame(&mut rack, &mut at, 800, true);
        slot_mut(&mut rack).on = false;
        let mut skip = Vec::new();
        run(&mut rack, &mut at, ms(200), BLOCK, true, &mut skip);
        let (off_p50, _) = ns_per_frame(&mut rack, &mut at, 200, true);
        if silent_p50 > on_p50 * SILENT_RATIO_LIMIT {
            slow.push(format!(
                "{}: {silent_p50:.0} ns/frame on silence vs {on_p50:.0} while playing",
                info.name
            ));
        }
        println!(
            "FXAB kind={kind:?} name={} single={} finite={finite} wet_db={:.1} on_click_db={:.1} level_step_db={:.1} off_click_db={:.1} tail_db={:.1} block_diff={:.2e} cpu_on_p50_ns={on_p50:.1} cpu_on_p99_ns={on_p99:.1} cpu_silent_on_p50_ns={silent_p50:.1} cpu_silent_on_p99_ns={silent_p99:.1} cpu_off_p50_ns={off_p50:.1}",
            name_of(info), info.single_id >= 0, q.wet_db, q.on_click_db, q.level_step_db, q.off_click_db, q.tail_db, q.block_diff
        );
    }
    assert!(
        slow.is_empty(),
        "silence costs more than {SILENT_RATIO_LIMIT}x playing (denormals?):\n{}",
        slow.join("\n")
    );
}

/// #148: does switching a Beat FX on make the track quieter? For every kind on the live
/// path, at LEVEL 25 %, 50 % and 75 %: the output level against the dry tone in steady state, and
/// the quietest 10 ms window in the 200 ms after ON (an engagement dip). Prints one `FXLOUD`
/// line per kind; asserts nothing (a report for the issue, not a guard).
#[test]
#[ignore]
fn fx_engagement_loudness_report() {
    let _fp = ab_shipped_fp();
    let dry = rms(&tone(RATE as usize, 0));
    println!(
        "FXLOUD kind | level | steady output vs dry (dB) | quietest 10 ms after ON vs dry (dB)"
    );
    for info in INFO.iter() {
        for level in [0.25f32, 0.5, 0.75] {
            let mut rack = rack_for(info.kind, level);
            slot_mut(&mut rack).on = false;
            let (mut at, mut out) = (0usize, Vec::new());
            run(
                &mut rack,
                &mut at,
                RATE as usize / 2,
                BLOCK,
                false,
                &mut out,
            );
            slot_mut(&mut rack).on = true;
            let mut on = Vec::new();
            run(&mut rack, &mut at, RATE as usize * 3, BLOCK, false, &mut on);
            let steady = rms(&on[on.len() - RATE as usize * 2..]);
            let dip = on[..ms(200) * 2]
                .chunks(ms(10) * 2)
                .map(rms)
                .fold(f32::MAX, f32::min);
            println!(
                "FXLOUD {} | {:.0}% | {:+.1} | {:+.1}",
                name_of(info),
                level * 100.0,
                db(steady / dry),
                db(dip / dry)
            );
        }
    }
}

/// FNV-1a over the bits of `x`.
fn digest(x: &[f32]) -> u64 {
    x.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, v| {
        (h ^ u64::from(v.to_bits())).wrapping_mul(0x100_0000_01b3)
    })
}

/// Before/after check for DSP optimisations: one `FXDIGEST` line per Beat FX kind and block
/// size with a digest of 100 ms off, 1.5 s ON at LEVEL 0.55, the knobs and LEVEL moved for
/// 500 ms, then 600 ms after OFF; and one per Color FX kind (both sides of the knob). Equal
/// digests mean bit-identical output.
#[test]
#[ignore = "a report for comparing builds"]
fn fx_digest_report() {
    let _fp = ab_shipped_fp();
    for info in INFO.iter() {
        for block in [64usize, 512] {
            let mut rack = rack_for(info.kind, 0.55);
            slot_mut(&mut rack).on = false;
            let (mut at, mut out) = (0usize, Vec::new());
            run(&mut rack, &mut at, ms(100), block, false, &mut out);
            slot_mut(&mut rack).on = true;
            run(&mut rack, &mut at, ms(1500), block, false, &mut out);
            {
                let s = slot_mut(&mut rack);
                s.level = 0.85;
                s.knob = [0.8, 0.3];
            }
            run(&mut rack, &mut at, ms(500), block, false, &mut out);
            slot_mut(&mut rack).on = false;
            run(&mut rack, &mut at, ms(600), block, false, &mut out);
            println!(
                "FXDIGEST beat {} block={block} {:016x}",
                name_of(info),
                digest(&out)
            );
        }
    }
    for kind in CFX_KINDS {
        let mut cfx = crate::cfx::Cfx::new();
        let mut out = Vec::new();
        for (i, color) in [0.5f32, 0.8, 0.95, 0.5, 0.2, 0.05, 0.5]
            .into_iter()
            .enumerate()
        {
            let mut buf = tone(ms(300), i * ms(300));
            for chunk in buf.chunks_mut(2 * 256) {
                cfx.process_live(kind, color, 0.6, chunk, RATE);
            }
            out.extend_from_slice(&buf);
        }
        println!("FXDIGEST color {kind} {:016x}", digest(&out));
    }
}

/// The Color FX kinds: the nine of the mixer's buttons and PAD FX's LPF and HPF.
const CFX_KINDS: [u8; 11] = [0, 1, 2, 3, 4, 5, 6, 7, 8, crate::cfx::LPF, crate::cfx::HPF];

/// Color FX cost, as `fx_ab_bench` times the Beat FX: median and p99 ns per stereo frame in
/// 512-frame calls at COLOR 0.8 and 0.2 (PARAM 0.6). Prints one `CFXB` line per kind.
#[test]
#[ignore = "timing; run alone with --test-threads=1 --nocapture"]
fn cfx_bench() {
    let _fp = ab_shipped_fp();
    for kind in CFX_KINDS {
        let mut cfx = crate::cfx::Cfx::new();
        let mut at = 0;
        let mut t = Vec::new();
        for (i, color) in [0.8f32, 0.2].into_iter().enumerate() {
            for b in 0..300 {
                let mut buf = tone(BLOCK, at);
                let s = Instant::now();
                cfx.process_live(kind, color, 0.6, std::hint::black_box(&mut buf), RATE);
                let ns = s.elapsed().as_nanos() as f64 / BLOCK as f64;
                if b >= 40 {
                    t.push((i, ns));
                }
                at += BLOCK;
            }
        }
        let pick = |side: usize| {
            let mut v: Vec<f64> = t.iter().filter(|x| x.0 == side).map(|x| x.1).collect();
            v.sort_by(f64::total_cmp);
            (v[v.len() / 2], v[(v.len() * 99) / 100])
        };
        let ((r50, r99), (l50, l99)) = (pick(0), pick(1));
        println!(
            "CFXB kind={kind} name={} right_p50_ns={r50:.1} right_p99_ns={r99:.1} left_p50_ns={l50:.1} left_p99_ns={l99:.1}",
            crate::cfx::name(kind).replace(' ', "_")
        );
    }
}
