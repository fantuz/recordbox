//! rekordbox's high precision BeatGrid analysis ("Use high precision BeatGrid analysis",
//! analysis modes 2 / 3 / 4 = Auto / Normal / Dynamic), ported from rekordbox 7.2.19.
//!
//! `AnalyzeJobBeatDetector::highPrecisionBeatAnalyze` (0x102327e50):
//! 1. the legacy `BeatAnalyzer_2_0` analysis of the whole track gives a BPM, a beat count and a
//!    start offset (`Analyzer::getOffsetCalc`);
//! 2. `madmom::analyze` (0x10230a820) runs madmom's downbeat network (`net`) on a 60 s window from
//!    that offset (the whole track when the tempo may change), decodes it with a bar-pointer DBN
//!    (`dbn`) and turns the beat times into a beat list (`madmom::get_beat_list`, `get_bpm`);
//! 3. `Analyzer::analyzeFocus` merges the list with the legacy analysis and votes on the bar phase.
//! Dynamic and Auto-detected tempo changes use model7 over minute-sized windows.
//! Unresolved subdivisions, half-beat offsets or unusable timing retain the ordinary estimator.

#[path = "rb_hp_dbn.rs"]
pub mod dbn;
#[path = "rb_hp_net.rs"]
pub mod net;
#[path = "rb_hp_phase.rs"]
mod phase;
#[path = "rb_hp_uba.rs"]
pub mod uba;

#[path = "rb_hp_class.rs"]
mod class;
#[path = "rb_hp_focus.rs"]
pub mod focus;
#[path = "rb_hp_focus2.rs"]
mod focus2;
#[path = "rb_hp_legacy.rs"]
mod legacy;
#[path = "rb_hp_src.rs"]
mod src;
#[path = "rb_hp_tempo.rs"]
mod tempo;
#[path = "rb_hp_vote.rs"]
mod vote;

use crate::model::BeatGrid;
use std::sync::OnceLock;
use uba::Uba;

/// Analysis modes as rekordbox numbers them (`CBeatAnalyzeThread::analyze`, field +14544).
pub const MODE_AUTO: u8 = 2;
#[allow(dead_code)]
pub const MODE_NORMAL: u8 = 3;
pub const MODE_DYNAMIC: u8 = 4;

/// The BPM and candidate positions from `BeatAnalyzer_2_0`. The positions select
/// a network window, and the BPM guides octave and integer-tempo correction.
#[derive(Clone, Debug)]
pub struct Legacy {
    /// BPM as the legacy library stores it (float, the same value x100 rounded is `BA_GetBpm`).
    pub bpm: f32,
    /// Beat positions in samples from the first beat on.
    pub beats: Vec<i32>,
}

/// `Analyzer::getOffsetCalc` (0x101182100): where the 60 s window of the network starts.
/// Integrates the low band over half a beat at every legacy beat, normalises, and finds the
/// first loud section (thresholds 0.2 / 0.4 / 0.15 on the integrals and their differences);
/// the offset is 4 beats before it, at `sr * 60 * (index - 4) / bpm` samples.
pub fn get_offset_calc(env: &Uba, sr: i32, legacy: &Legacy) -> i32 {
    let n = legacy.beats.len();
    if n == 0 {
        return 0;
    }
    let bpm = legacy.bpm;
    let mut v19 = vec![0f64; n];
    let mut v20 = vec![0f64; n];
    let v21 = n - 1;
    let mut v22 = 0f64;
    if n >= 2 {
        for i in 0..v21 {
            let mut x = env.calc_low_integ(bpm, legacy.beats[i]);
            if i != 0 && x < 0.0 {
                x = v19[i - 1];
            }
            v19[i] = x;
        }
        for &x in &v19[..v21] {
            v22 = v22.max(x);
        }
    }
    let mut v42: i64 = -1;
    let mut v68: i64;
    'done: {
        if v22.abs() > 2.22044605e-16 {
            if n <= 1 {
                v20[0] = 0.0;
                v68 = v42;
                break 'done;
            }
            let inv = 1.0 / v22;
            for x in v19[..v21].iter_mut() {
                *x *= inv;
            }
        }
        v20[0] = 0.0;
        if n < 3 {
            v68 = -1;
            break 'done;
        }
        for k in 1..v21 {
            v20[k] = v19[k] - v19[k - 1];
        }
        let g = |v: &Vec<f64>, k: usize| v.get(k).copied().unwrap_or(0.0);
        let mut v64 = false;
        let mut v65 = 0i64;
        let mut v66 = 0i64;
        v68 = -1;
        let mut v63 = 0usize;
        loop {
            let i = v63;
            // labels of the original: 39 (quiet: reset), 40 (next), 52 (loud), 64, 65, 69
            enum Next {
                L39,
                L40,
                L52,
                L64,
                L65,
                L69,
                L76,
            }
            let mut next;
            if v63 != 0 {
                let v69 = g(&v19, i);
                if !v64 {
                    if v69 <= 0.2 {
                        v64 = false;
                        next = Next::L64;
                    } else if g(&v20, i) <= 0.15 {
                        v64 = false;
                        next = if g(&v19, i) >= 0.2 {
                            Next::L69
                        } else {
                            Next::L65
                        };
                    } else {
                        if v65 > 32 || v68 < 0 {
                            v42 = v63 as i64;
                        }
                        v65 = 0;
                        v68 = v63 as i64;
                        next = if v66 > 11 { Next::L76 } else { Next::L52 };
                    }
                } else if v69 <= 0.4
                    && (v69 <= 0.2 || g(&v19, i + 1) <= 0.2 || g(&v19, i + 2) <= 0.2)
                {
                    v64 = true;
                    next = if g(&v19, i) >= 0.2 {
                        Next::L69
                    } else {
                        Next::L65
                    };
                } else {
                    next = if v66 > 11 { Next::L76 } else { Next::L52 };
                }
            } else if g(&v19, 0) <= 0.4 {
                next = Next::L64;
            } else {
                v68 = 0;
                v42 = 0;
                next = if v66 > 11 { Next::L76 } else { Next::L52 };
            }
            loop {
                match next {
                    Next::L64 => {
                        next = if g(&v19, i) >= 0.2 {
                            Next::L69
                        } else {
                            Next::L65
                        }
                    }
                    Next::L52 => {
                        v66 += 1;
                        v64 = true;
                        next = if g(&v19, i) < 0.2 {
                            Next::L65
                        } else {
                            Next::L69
                        };
                    }
                    Next::L65 => {
                        next = if g(&v19, i + 1) < 0.2 && g(&v19, i + 2) < 0.2 {
                            Next::L39
                        } else {
                            Next::L69
                        }
                    }
                    Next::L69 => {
                        next = if g(&v20, i) < -0.4 && g(&v20, i + 1) < 0.2 && g(&v20, i + 2) < 0.2
                        {
                            Next::L39
                        } else {
                            Next::L40
                        }
                    }
                    Next::L39 => {
                        v66 = 0;
                        v64 = false;
                        v65 += 1;
                        next = Next::L40;
                    }
                    Next::L40 | Next::L76 => break,
                }
            }
            if matches!(next, Next::L76) {
                break 'done;
            }
            v63 += 1;
            if n - 2 == v63 {
                break;
            }
        }
        if v66 <= 12 {
            v68 = v42;
        }
    }
    let v71 = v68.max(0);
    let v72 = (sr as f64 * 60.0 * (v71 - 4) as f64 / bpm as f64) as i32;
    v72.max(0)
}

/// The window `madmom::analyze` (file version, 0x10230a820) runs the network on:
/// 60 s from the offset (the last 60 s when that runs past the end), the whole track when the
/// tempo may change. Returns (start, length) in frames.
pub fn madmom_window(total: i64, sr: i64, offset: i64, hendou: bool) -> (i64, i64) {
    let v62 = total;
    let mut v63 = v62 - 1;
    let mut v64 = 60 * sr;
    let mut v65 = v62 - 1 - v64;
    let v66 = if v62 - 1 > v64 { v64 } else { v62 - 1 };
    if v62 - 1 <= v64 {
        v65 = 0;
    }
    let v67;
    if v62 - 1 - offset > v64 {
        v67 = offset;
    } else {
        v64 = v66;
        v67 = v65;
    }
    let v68;
    if hendou {
        v68 = 0;
    } else {
        v63 = v64;
        v68 = v67;
    }
    if v62 != 0 {
        (v68, v63)
    } else {
        (0, 0)
    }
}

/// Times of the network's beats at other rates than 44.1 kHz: rekordbox scales them by
/// 44100 / sr, the vectorised part as `t * (44100 / sr)`, the last 1-4 values as
/// `(t * 44100) * (1 / sr)`.
pub fn scale_times(beats: &mut [(f32, i32)], sr: i32) {
    if sr == 44100 || beats.is_empty() {
        return;
    }
    let n = beats.len();
    let v80 = sr as f32;
    let tail = if n > 4 {
        let r = n & 3;
        if r == 0 {
            4
        } else {
            r
        }
    } else {
        n
    };
    let k = 44100.0f32 / v80;
    let inv = 1.0f32 / v80;
    for (i, b) in beats.iter_mut().enumerate() {
        if i < n - tail {
            b.0 *= k;
        } else {
            b.0 = (b.0 * 44100.0) * inv;
        }
    }
}

fn model(dynamic: bool) -> Option<&'static net::Net> {
    static NORMAL: OnceLock<Option<net::Net>> = OnceLock::new();
    static DYNAMIC: OnceLock<Option<net::Net>> = OnceLock::new();
    let (cell, name) = if dynamic {
        (&DYNAMIC, "model7")
    } else {
        (&NORMAL, "model8")
    };
    cell.get_or_init(|| net::Net::load(&net::models_dir().join(name)).ok())
        .as_ref()
}

/// A cheap, process-local file check during admission. Reading weights happens
/// later on the worker, only for an enabled model inside its working-set limit.
pub(crate) fn models_present(mode: u8) -> bool {
    fn present(dynamic: bool) -> bool {
        static NORMAL: OnceLock<bool> = OnceLock::new();
        static DYNAMIC: OnceLock<bool> = OnceLock::new();
        *(if dynamic { &DYNAMIC } else { &NORMAL }).get_or_init(|| {
            let dir = net::models_dir().join(if dynamic { "model7" } else { "model8" });
            [
                "saved_model.pb",
                "variables/variables.index",
                "variables/variables.data-00000-of-00001",
            ]
            .iter()
            .all(|p| dir.join(p).is_file())
        })
    }
    match mode {
        MODE_DYNAMIC => present(true),
        MODE_AUTO => present(false) || present(true),
        MODE_NORMAL => present(false),
        _ => false,
    }
}

fn dbn() -> &'static dbn::Dbn {
    static DBN: OnceLock<dbn::Dbn> = OnceLock::new();
    DBN.get_or_init(dbn::Dbn::rekordbox)
}

/// The network + DBN + beat list stage for one window of the decode.
#[cfg(test)]
pub fn madmom_stage(
    samples: &[f32],
    sr: u32,
    start: usize,
    len: usize,
    hendou: bool,
) -> Option<(Vec<dbn::ListBeat>, f64, Vec<(f32, i32)>)> {
    madmom_stage_cancellable(samples, sr, start, len, hendou, &|| false)
}

fn madmom_stage_cancellable(
    samples: &[f32],
    sr: u32,
    start: usize,
    len: usize,
    hendou: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Vec<dbn::ListBeat>, f64, Vec<(f32, i32)>)> {
    if cancelled() {
        return None;
    }
    let pcm = samples.get(start.checked_mul(2)?..start.checked_add(len)?.checked_mul(2)?)?;
    let net = model(hendou)?;
    let mono: Vec<f32> = pcm
        .chunks_exact(2)
        .map(|lr| (lr[0] + lr[1]) * 0.5)
        .collect();
    let act = net.run_cancellable(&mono, cancelled)?;
    if cancelled() {
        return None;
    }
    let mut beats = dbn().track(&act);
    if cancelled() {
        return None;
    }
    scale_times(&mut beats, sr as i32);
    let list = dbn::get_beat_list(&beats, len as i64, sr as i32, 4);
    let bpm = dbn::get_bpm(&list);
    Some((list, bpm, beats))
}

/// Everything the high precision analysis produced for one track.
#[allow(dead_code)]
pub struct HpOutcome {
    pub bpm: f64,
    pub grid: BeatGrid,
    /// Beat positions (samples), beat numbers and bpm x 100 as rekordbox's `BA_GetBeatPos_Focus`.
    pub beats: Vec<(i32, i32, i32)>,
    pub adaptive: bool,
    pub offset: i32,
    pub window: (usize, usize),
}

const DYNAMIC_FALLBACK: &str = "retain the ordinary variable-tempo grid";
const NO_GRID: &str = "the beat analysis could not establish a reliable grid";

/// The legacy envelope and the implemented model path cover at most 15 minutes.
/// Check eligibility before allocating converted audio or touching optional weights.
pub(super) fn eligible(dec: &crate::audio::Decoded, mode: u8) -> bool {
    dec.samples.len() % 2 == 0 && eligible_audio(dec.sr, dec.frames(), mode)
}

fn eligible_audio(sr: u32, frames: usize, mode: u8) -> bool {
    matches!(mode, MODE_AUTO | MODE_NORMAL | MODE_DYNAMIC)
        && (8000..=200_000).contains(&sr)
        && sr % 50 == 0
        && frames > 1
        && frames <= 900 * sr as usize
}

fn analyze_model(
    dec: &crate::audio::Decoded,
    mode: u8,
    shared: Option<super::rb_beat1::Front>,
    cancelled: &dyn Fn() -> bool,
) -> Result<HpOutcome, &'static str> {
    if cancelled() || !eligible(dec, mode) || !models_present(mode) {
        return Err("unsupported track or missing local beat model");
    }
    let sr = super::rb_beat1::analysis_rate(dec.sr);
    let converted;
    let samples = if sr == dec.sr {
        dec.samples.as_slice()
    } else {
        converted = src::new(dec.sr, sr)
            .ok_or("unsupported model conversion rate")?
            .run(&dec.samples);
        &converted
    };
    let total = samples.len() / 2;
    let analysed = total.saturating_sub(1);
    let input = &samples[..2 * analysed];
    let front = shared
        .or_else(|| super::rb_beat1::Front::from_audio(input, sr))
        .ok_or(NO_GRID)?;
    if cancelled() {
        return Err(NO_GRID);
    }
    let env = Uba::from_audio(sr, input);
    let dynamic = mode == MODE_DYNAMIC;
    let l = legacy::analyze(front, sr, dynamic, Some(&env.low)).ok_or(NO_GRID)?;
    let varying = dynamic || (mode == MODE_AUTO && l.hendou);
    let bpm100 = l.bpm100();
    let legacy = Legacy {
        bpm: l.bpm,
        beats: l.beats.iter().map(|b| b.pos).collect(),
    };
    let offset = if varying {
        0
    } else {
        get_offset_calc(&env, sr as i32, &legacy)
    };
    let (start, len) = madmom_window(total as i64, sr as i64, offset as i64, varying);
    if cancelled() {
        return Err(NO_GRID);
    }
    let (list, mbpm) = if varying {
        // Each piece is processed and discarded before starting the next one.
        let net = model(true).ok_or(DYNAMIC_FALLBACK)?;
        tempo::madmom_tempo(net, dbn(), samples, sr, total, cancelled).ok_or(DYNAMIC_FALLBACK)?
    } else {
        let (list, bpm, _) =
            madmom_stage_cancellable(samples, sr, start as usize, len as usize, false, cancelled)
                .ok_or(NO_GRID)?;
        (list, bpm as i32)
    };
    if cancelled() {
        return Err(NO_GRID);
    }
    let ml: Vec<(i32, i32, i32)> = list
        .iter()
        .map(|b| (b.pos as i32, b.num_bar, b.bpm))
        .collect();
    let input = focus::FocusInput {
        sr: sr as i32,
        total: analysed as i32,
        offset,
        hendou: varying,
        legacy_bpm100: bpm100,
        legacy_count: legacy.beats.len() as i32,
        madmom: &ml,
        madmom_bpm: mbpm,
    };
    let failed = if varying { DYNAMIC_FALLBACK } else { NO_GRID };
    let out = focus::analyze_focus_cancellable(&env, &input, cancelled).map_err(|_| failed)?;
    let mut beats = out.beats;
    if !valid_model_beats(&beats, out.bpm100, analysed) {
        return Err(failed);
    }
    // Only new Auto and Dynamic estimates are eligible. A phase change
    // moves markers without changing the tempo or the selected BPM range.
    let repaired = matches!(mode, MODE_AUTO | MODE_DYNAMIC)
        && phase::recover(&env, sr, &mut beats, analysed, mode == MODE_AUTO, cancelled);
    // A correction already accepted by the phase checks takes precedence.
    let repaired = repaired
        || (mode == MODE_AUTO && varying && phase::onset::refine(&env, &mut beats, cancelled));
    if cancelled() {
        return Err(NO_GRID);
    }
    if repaired && !valid_model_beats(&beats, out.bpm100, analysed) {
        return Err(failed);
    }
    let bpm = f64::from(out.bpm100) / 100.0;
    let grid = grid_from_list(&beats, sr, total);
    if (out.adaptive || repaired) && !grid_replays(&grid, &beats, sr, total) {
        return Err(failed);
    }
    Ok(HpOutcome {
        bpm,
        grid,
        beats,
        adaptive: out.adaptive,
        offset,
        window: (start as usize, len as usize),
    })
}

/// Bound both the tempo and the number of beats before replaying the grid.
fn valid_model_beats(beats: &[(i32, i32, i32)], bpm100: i32, frames: usize) -> bool {
    // PQTZ stores each beat's centi-BPM in an unsigned 16-bit field.
    const TEMPO: std::ops::RangeInclusive<i32> = 100..=u16::MAX as i32;
    // 15 minutes at the maximum supported 1,000 BPM, plus boundary beats.
    (1..=focus2::MAX_BEATS).contains(&beats.len())
        && TEMPO.contains(&bpm100)
        && beats.iter().all(|&(pos, bar, tempo)| {
            pos >= 0 && pos as usize <= frames && (1..=4).contains(&bar) && TEMPO.contains(&tempo)
        })
        && beats.windows(2).all(|w| w[0].0 < w[1].0)
}

/// Microseconds of a beat position as `AnalyzeJobBeatDetector::convertToMicrosec` (0x102328b20)
/// computes them: `1000000 * pos / sr` in integers; the analysis file keeps `us / 1000` (PQTZ).
pub fn beat_us(pos: i32, sr: u32) -> i64 {
    1_000_000i64 * pos as i64 / sr as i64
}

/// The grid for rekordbox's beat list (position, beat number, tempo x 100 per beat): rekordbox
/// stores each beat, while recordbox extrapolates between grid anchors. Preserve
/// each listed beat's microseconds, bar number and tempo for PQTZ and PQT2 exports.
fn grid_from_list(beats: &[(i32, i32, i32)], sr: u32, total: usize) -> BeatGrid {
    if beats.is_empty() || sr == 0 {
        return BeatGrid::default();
    }
    let mut anchors: Vec<crate::model::GridAnchor> = vec![];
    // `pt`: where `BeatGrid::beats` puts this beat (it adds the period beat by beat)
    let (mut pt, mut a_bpm100, mut pn) = (0f64, 0i32, 0i32);
    for (j, &(pos, num, bpm100)) in beats.iter().enumerate() {
        let us = beat_us(pos, sr);
        let t = us as f64 / 1e6;
        let num = num.clamp(1, 4);
        if j > 0 {
            pt += 60.0 / (a_bpm100 as f64 / 100.0).max(1.0);
            pn = pn % 4 + 1;
        }
        let fits = j > 0
            && bpm100 == a_bpm100
            && bpm100 > 0
            && num == pn
            && (pt * 1e6).round() as i64 == us;
        if !fits {
            let bpm = if bpm100 > 0 {
                bpm100 as f64 / 100.0
            } else {
                anchors.last().map(|a| a.bpm).unwrap_or(120.0)
            };
            anchors.push(crate::model::GridAnchor {
                time: t,
                bpm,
                beat: num as u8,
            });
            (pt, a_bpm100, pn) = (
                t,
                if bpm100 > 0 {
                    bpm100
                } else {
                    (bpm * 100.0).round() as i32
                },
                num,
            );
        }
    }
    let compact = BeatGrid::from_anchors(anchors);
    if grid_replays(&compact, beats, sr, total) {
        return compact;
    }
    // A tempo segment can invent beats in a gap or during silence before/after
    // the measured list. Keep the actual list once, with each original tempo.
    BeatGrid::from_listed(
        beats
            .iter()
            .map(|&(pos, num, bpm100)| crate::model::GridAnchor {
                time: beat_us(pos, sr) as f64 / 1e6,
                bpm: bpm100 as f64 / 100.0,
                beat: num as u8,
            })
            .collect(),
    )
}

/// Validate the entire playable timeline, including silence at both boundaries.
fn grid_replays(grid: &BeatGrid, expected: &[(i32, i32, i32)], sr: u32, total: usize) -> bool {
    let actual = grid.beats(total as f64 / f64::from(sr));
    let us = |time: f64| (time * 1e6).round() as i64;
    actual.len() == expected.len()
        && actual.iter().zip(expected).all(|(b, &(pos, bar, bpm))| {
            us(b.time) == beat_us(pos, sr)
                && i32::from(b.beat) == bar
                && (b.bpm * 100.0).round() as i32 == bpm
        })
}

/// Select the installed-model mode once per analysis job. Unspecialized callers use
/// the standard grid unless a valid diagnostic override explicitly requests the model.
pub fn mode_from_preferences(enabled: bool, analysis_mode: u8) -> u8 {
    match std::env::var("PREPDECK_HP_MODE")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        Some(m @ (0 | MODE_AUTO | MODE_NORMAL | MODE_DYNAMIC)) => m,
        _ if !enabled => 0,
        _ if analysis_mode == 1 => MODE_DYNAMIC,
        _ => MODE_AUTO,
    }
}

/// Try the selected model for this job. A complete result can replace the
/// standard one only within the user's requested BPM range.
pub(super) fn dispatch(
    dec: &crate::audio::Decoded,
    mono: &[f32],
    s: &super::AnalysisSettings,
    bpm: f64,
    grid: Option<BeatGrid>,
    shared: Option<super::rb_beat1::Front>,
    cancelled: &dyn Fn() -> bool,
) -> (f64, Option<BeatGrid>) {
    if cancelled()
        || grid.as_ref().is_none_or(BeatGrid::is_empty)
        || !eligible(dec, s.model_grid_mode)
    {
        return (bpm, grid);
    }
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        analyze_model(dec, s.model_grid_mode, shared, cancelled)
    }))
    .unwrap_or(Err(NO_GRID));
    if cancelled() {
        return (bpm, grid);
    }
    match result {
        Ok(o) => {
            let mut g = o.grid;
            let mut b = o.bpm;
            let dur = dec.duration();
            while !o.adaptive && b < s.bpm_min && b > 0.0 {
                g = g.doubled(dur);
                b *= 2.0;
            }
            while !o.adaptive && b > s.bpm_max {
                g = g.halved(dur);
                b *= 0.5;
            }
            if (s.bpm_min..=s.bpm_max).contains(&b) && !g.is_empty() {
                (b, Some(g))
            } else {
                (bpm, grid)
            }
        }
        Err(DYNAMIC_FALLBACK) if !s.dynamic && s.model_grid_mode == MODE_AUTO => {
            // An unsupported change in tempo still needs the selected adaptive
            // estimator. Explicit Dynamic already computed that grid.
            let dynamic = super::AnalysisSettings {
                dynamic: true,
                model_grid_mode: 0,
                ..s.clone()
            };
            let (b, g) = super::analyze_grid(dec, mono, &dynamic, cancelled);
            if g.is_some() {
                (b, g)
            } else {
                (bpm, grid)
            }
        }
        Err(_) => (bpm, grid),
    }
}

#[cfg(test)]
mod model_grid_tests {
    use super::*;

    #[test]
    fn duration_and_rate_gates_apply_before_model_loading_and_resampling() {
        assert!(eligible_audio(8000, 900 * 8000, MODE_AUTO));
        assert!(!eligible_audio(8000, 900 * 8000 + 1, MODE_AUTO));
        assert!(eligible_audio(96_000, 96_000, MODE_NORMAL));
        assert!(!eligible_audio(11_025, 11_025, MODE_NORMAL));
        assert!(!eligible_audio(384_000, 384_000, MODE_AUTO));
        assert!(!eligible_audio(48_000, 1, MODE_NORMAL));
        assert!(eligible_audio(48_000, 48_000, MODE_DYNAMIC));
    }

    #[test]
    fn excessive_local_tempo_cannot_expand_the_replayed_grid() {
        assert!(valid_model_beats(
            &[(4_800, 1, 12_000), (28_800, 2, 12_000)],
            12_000,
            48_000
        ));
        assert!(!valid_model_beats(
            &[(4_800, 1, 12_000), (4_801, 2, i32::MAX)],
            12_000,
            48_000
        ));
        assert!(!valid_model_beats(&[(4_800, 1, 12_000)], i32::MAX, 48_000));
        assert!(valid_model_beats(&[(0, 1, 65_535)], 12_000, 48_000));
        assert!(!valid_model_beats(&[(0, 1, 65_536)], 12_000, 48_000));
    }

    #[test]
    fn focus_grid_preserves_submillisecond_timing_and_bar_numbers() {
        // All timing changes after beat one are below a millisecond. A single
        // constant anchor (and checking integer milliseconds only) loses them.
        let input = [
            (4_800, 3, 12_000),
            (28_801, 4, 12_000),
            (52_840, 1, 12_000),
            (76_820, 2, 12_000),
        ];
        let grid = grid_from_list(&input, 48_000, 81_600);
        let result: Vec<_> = grid
            .beats(1.7)
            .iter()
            .map(|b| {
                (
                    (b.time * 1e6).round() as i64,
                    b.beat,
                    (b.bpm * 100.0).round() as i32,
                )
            })
            .collect();
        assert_eq!(
            result,
            [
                (100_000, 3, 12_000),
                (600_020, 4, 12_000),
                (1_100_833, 1, 12_000),
                (1_600_416, 2, 12_000)
            ]
        );
    }

    #[test]
    fn finite_model_lists_do_not_interpolate_gaps_or_generate_unmeasured_tails() {
        let sr = 48_000;
        let regular = [(4_800, 1, 12_000), (28_800, 2, 12_000), (52_800, 3, 12_000)];
        let compact = grid_from_list(&regular, sr, 60_000);
        assert!(!compact.has_listed_beats());
        assert_eq!(compact.anchors.len(), 1);
        assert_eq!(
            serde_json::to_value(&compact).unwrap(),
            serde_json::json!({
                "anchors": [{"time":0.1, "bpm":120.0, "beat":1}]
            })
        );

        let tail = grid_from_list(&regular, sr, 156_000);
        assert!(tail.has_listed_beats());
        assert!(grid_replays(&tail, &regular, sr, 156_000));
        // Long unlisted intro, 1.6-beat gap, short interval and changing labelled BPM.
        let irregular = [
            (62_405, 3, 12_000),
            (86_407, 4, 12_000),
            (124_808, 1, 12_001),
            (132_250, 2, 12_223),
        ];
        let grid = grid_from_list(&irregular, sr, 240_000);
        assert!(grid.has_listed_beats());
        assert!(grid_replays(&grid, &irregular, sr, 240_000));
        assert!(grid.beats(1.0).is_empty());
        assert_eq!(grid.beats(100.0).len(), irregular.len());
        assert_eq!(grid.beats(grid.anchors[1].time).len(), 2);
    }

    #[test]
    fn listed_grid_survives_catalogue_reload_and_invalidates_on_tempo_edit() -> anyhow::Result<()> {
        let db = crate::db::Db::open(std::path::Path::new(":memory:"))?;
        let id = db.insert_track(&crate::model::Track {
            path: "model-list.wav".into(),
            ..Default::default()
        })?;
        let beats = [
            (62_405, 3, 12_000),
            (86_407, 4, 12_000),
            (124_808, 1, 12_001),
            (132_250, 2, 12_223),
        ];
        let exact = grid_from_list(&beats, 48_000, 240_000);
        db.save_grid(id, &exact)?;
        assert!(db.missing_grids(&[id])?.is_empty());
        let mut saved = db.grid_checked(id)?.unwrap();
        assert!(saved.has_listed_beats());
        assert!(grid_replays(&saved, &beats, 48_000, 240_000));
        let ordinary = BeatGrid::from_anchors(saved.anchors.clone());
        assert!(!crate::app::grids_match(&ordinary, &saved));
        let shifted = saved.shifted(-1.5);
        let remaining = shifted.beats(5.0);
        assert_eq!(remaining.len(), 3);
        assert_eq!(remaining[0].index, 0);
        assert_eq!(
            (remaining[0].time * 1e6).round() as i64,
            beat_us(beats[1].0, 48_000) - 1_500_000
        );
        assert_eq!(remaining[0].beat, 4);
        let doubled = saved.doubled(5.0);
        assert!(doubled.has_listed_beats());
        assert_eq!(doubled.beats(5.0).len(), 2 * beats.len() - 1);
        let restored: Vec<_> = doubled
            .halved(5.0)
            .beats(5.0)
            .iter()
            .map(|b| (b.time, b.bpm))
            .collect();
        assert_eq!(
            restored,
            saved
                .beats(5.0)
                .iter()
                .map(|b| (b.time, b.bpm))
                .collect::<Vec<_>>()
        );

        saved.anchors[2].bpm = 90.0;
        assert!(!saved.has_listed_beats());
        assert!(crate::app::grids_match(
            &saved,
            &BeatGrid::from_anchors(saved.anchors.clone())
        ));
        db.save_grid(id, &saved)?;
        let edited = db.grid_checked(id)?.unwrap();
        assert!(!edited.has_listed_beats());
        assert!(edited.beats(5.0).len() > beats.len());
        // The streaming bulk-presence check follows the same format as the full decoder.
        db.conn.execute("UPDATE grids SET json=json_set(json,'$.beat_list_signature','broken') WHERE track_id=?1", [id])?;
        assert!(db.grid_checked(id).is_err());
        assert_eq!(db.missing_grids(&[id])?, [id]);
        Ok(())
    }

    #[test]
    fn sparse_envelopes_match_saturated_pcm_including_full_scale() {
        let samples: Vec<_> = (0..4_001)
            .flat_map(|i| {
                let x = ((i % 101) as f32 - 50.0) / 44.0;
                [x, 0.6 * x]
            })
            .collect();
        let got = Uba::from_audio(48_000, &samples);
        let want = Uba::new(48_000, &uba::to_i16(&samples));
        assert_eq!(
            (got.low, got.all, got.high),
            (want.low, want.all, want.high)
        );
        assert_eq!(
            uba::to_i16(&[-1.2, -1.0, 0.0, 1.0, 1.2]),
            [-32_768, -32_768, 0, 32_767, 32_767]
        );
    }
}

#[cfg(test)]
mod oracle_tests {
    use super::net::*;

    fn read_f32(p: &str) -> Vec<f32> {
        std::fs::read(p)
            .unwrap()
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect()
    }

    /// Network stage against rekordbox's own TensorFlow run (`checks/beat-oracle-harness/rbtf`):
    /// PREPDECK_HP_PCM = stereo f32 PCM, PREPDECK_HP_TF = rbtf output prefix, PREPDECK_HP_START /
    /// PREPDECK_HP_LEN = the window rbtf was given, PREPDECK_HP_MODEL = model directory.
    #[test]
    #[ignore]
    fn net_against_tensorflow() {
        let (Ok(pcm), Ok(tf)) = (
            std::env::var("PREPDECK_HP_PCM"),
            std::env::var("PREPDECK_HP_TF"),
        ) else {
            return;
        };
        let start: usize = std::env::var("PREPDECK_HP_START")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let len: usize = std::env::var("PREPDECK_HP_LEN")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let model = std::env::var("PREPDECK_HP_MODEL")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| models_dir().join("model8"));
        let st = read_f32(&pcm);
        let n = if len == 0 { st.len() / 2 - start } else { len };
        let mono: Vec<f32> = (start..start + n)
            .map(|i| (st[2 * i + 1] + st[2 * i]) * 0.5)
            .collect();
        let t0 = std::time::Instant::now();
        let net = Net::load(&model).unwrap();
        let t1 = std::time::Instant::now();
        let feats = net.features(&mono);
        let t2 = std::time::Instant::now();
        let act = net.activations(&feats);
        let t3 = std::time::Instant::now();
        let want_f = read_f32(&format!("{tf}.feat.f32"));
        let want_a = read_f32(&format!("{tf}.act.f32"));
        assert_eq!(want_f.len(), feats.len(), "feature count");
        let mut worst = (0f32, 0usize);
        let mut sum = 0f64;
        for (i, (a, b)) in feats.iter().zip(&want_f).enumerate() {
            let d = (a - b).abs();
            sum += d as f64;
            if d > worst.0 {
                worst = (d, i);
            }
        }
        eprintln!(
            "features: {} frames, max |diff| {:.3e} at frame {} col {}, mean {:.3e}",
            feats.len() / NUM_FEATURES,
            worst.0,
            worst.1 / NUM_FEATURES,
            worst.1 % NUM_FEATURES,
            sum / feats.len() as f64
        );
        let mut worst_a = 0f32;
        for (a, b) in act.iter().flatten().zip(&want_a) {
            worst_a = worst_a.max((a - b).abs());
        }
        // The same network on TensorFlow's own features isolates the LSTM part.
        let act_tf = net.activations(&want_f);
        let mut worst_b = 0f32;
        for (a, b) in act_tf.iter().flatten().zip(&want_a) {
            worst_b = worst_b.max((a - b).abs());
        }
        eprintln!("activations: max |diff| {worst_a:.3e} (on TF's features {worst_b:.3e})");
        eprintln!(
            "time: load {:?} features {:?} network {:?}",
            t1 - t0,
            t2 - t1,
            t3 - t2
        );
    }
}

#[cfg(test)]
mod pcm_dump {
    /// Writes recordbox's own decode (interleaved stereo f32) of each PREPDECK_AUDIO file
    /// ('|'-separated) to PREPDECK_HP_DUMP/<n>.f32, so the oracle harness runs on the same PCM.
    #[test]
    #[ignore]
    fn dump_pcm() {
        let Ok(dir) = std::env::var("PREPDECK_HP_DUMP") else {
            return;
        };
        let list = std::env::var("PREPDECK_AUDIO").unwrap_or_default();
        for (i, p) in list.split('|').filter(|s| !s.is_empty()).enumerate() {
            let Ok(d) = crate::audio::decode_file(p) else {
                eprintln!("DUMP\t{i}\tERR\t{p}");
                continue;
            };
            let bytes: Vec<u8> = d.samples.iter().flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(format!("{dir}/{i}.f32"), bytes).unwrap();
            eprintln!("DUMP\t{i}\t{}\t{}\t{p}", d.sr, d.frames());
        }
    }
}

#[cfg(test)]
mod stage_tests {
    use super::{dbn, net};

    /// One oracle dump (`checks/beat-oracle-harness/rbhp` output, RB_ALL=1).
    pub struct Dump {
        pub path: String,
        pub sr: u32,
        pub legacy_bpm: i32,
        pub beat_num: i32,
        pub offset: i64,
        pub hendou: bool,
        pub win: (usize, usize),
        pub m: Vec<(f32, i32)>,
        pub j: Vec<(i64, i32, i32)>,
        pub j_bpm: f64,
        pub f: Vec<(i64, i32, i32)>,
        pub f_bpm: i32,
    }

    pub fn read_dump(p: &std::path::Path) -> Option<Dump> {
        let text = std::fs::read_to_string(p).ok()?;
        let mut d = Dump {
            path: String::new(),
            sr: 0,
            legacy_bpm: 0,
            beat_num: 0,
            offset: 0,
            hendou: false,
            win: (0, 0),
            m: vec![],
            j: vec![],
            j_bpm: 0.0,
            f: vec![],
            f_bpm: 0,
        };
        for l in text.lines() {
            let w: Vec<&str> = l.split_whitespace().collect();
            match (w.first().copied(), w.get(1).copied()) {
                (Some("P"), _) => d.path = l[2..].to_string(),
                (Some("SR"), Some(v)) => d.sr = v.parse().ok()?,
                (Some("L"), Some("bpm")) => {
                    d.legacy_bpm = w[2].parse().ok()?;
                    d.beat_num = w[4].parse().ok()?;
                    d.offset = w[6].parse().ok()?;
                    d.hendou = w
                        .iter()
                        .position(|x| *x == "hendou")
                        .map(|i| w[i + 1] == "1")
                        .unwrap_or(false);
                }
                (Some("W"), _) => d.win = (w[2].parse().ok()?, w[4].parse().ok()?),
                (Some("M"), Some("beats")) => {}
                (Some("M"), Some(_)) => d.m.push((w[1].parse().ok()?, w[2].parse().ok()?)),
                (Some("J"), Some("bpm")) => d.j_bpm = w[2].parse().ok()?,
                (Some("J"), Some(_)) => {
                    d.j.push((w[1].parse().ok()?, w[2].parse().ok()?, w[3].parse().ok()?))
                }
                (Some("F"), Some("bpm")) => d.f_bpm = w[2].parse().ok()?,
                (Some("F"), Some(_)) => {
                    d.f.push((w[1].parse().ok()?, w[2].parse().ok()?, w[3].parse().ok()?))
                }
                _ => {}
            }
        }
        Some(d)
    }

    pub fn dumps() -> Vec<(usize, Dump)> {
        let Ok(dir) = std::env::var("PREPDECK_HP_ORACLE") else {
            return vec![];
        };
        let mut v: Vec<(usize, Dump)> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| {
                let e = e.ok()?;
                let k: usize = e.file_name().to_str()?.strip_suffix(".txt")?.parse().ok()?;
                Some((k, read_dump(&e.path())?))
            })
            .collect();
        v.sort_by_key(|x| x.0);
        v
    }

    /// madmom stage against the oracle: the same window of recordbox's decode through the ported
    /// network + DBN (raw beats, "M") and get_beat_list / get_bpm ("J").
    /// PREPDECK_HP_ORACLE = directory of rbhp dumps.
    /// Focus stage against the oracle on the oracle's own inputs (legacy BPM, count, offset,
    /// window): the debug csv lines rekordbox wrote (PREPDECK_HP_PROP/<n>/csv/) and the final
    /// beat list. PREPDECK_HP_ORACLE = rbhp dumps, PREPDECK_HP_PROP = their csv folders,
    /// PREPDECK_HP_ONLY = comma list of track numbers.
    #[test]
    #[ignore]
    fn focus_stage_against_oracle() {
        let all = dumps();
        let Ok(prop) = std::env::var("PREPDECK_HP_PROP") else {
            return;
        };
        let only: Vec<usize> = std::env::var("PREPDECK_HP_ONLY")
            .map(|v| v.split(',').filter_map(|x| x.parse().ok()).collect())
            .unwrap_or_default();
        let names = [
            "interval.csv",
            "interval2.csv",
            "interval3.csv",
            "interval4.csv",
            "interval5.csv",
        ];
        let mut same = [0usize; 5];
        let (mut n, mut f_same, mut first_same) = (0, 0, 0);
        for (k, d) in &all {
            if d.hendou || d.m.is_empty() || (!only.is_empty() && !only.contains(k)) {
                continue;
            }
            let Ok(dec) = crate::audio::decode_file(&d.path) else {
                continue;
            };
            let env = super::uba::Uba::new(dec.sr as i32, &super::uba::to_i16(&dec.samples));
            let Some((list, mbpm, _)) =
                super::madmom_stage(&dec.samples, dec.sr, d.win.0, d.win.1, false)
            else {
                continue;
            };
            let ml: Vec<(i32, i32, i32)> = list
                .iter()
                .map(|b| (b.pos as i32, b.num_bar, b.bpm))
                .collect();
            let inp = super::focus::FocusInput {
                sr: dec.sr as i32,
                total: dec.frames() as i32,
                offset: d.offset as i32,
                hendou: false,
                legacy_bpm100: d.legacy_bpm,
                legacy_count: d.beat_num,
                madmom: &ml,
                madmom_bpm: mbpm as i32,
            };
            let Ok(out) = super::focus::analyze_focus(&env, &inp) else {
                eprintln!("  #{k} focus returned nothing");
                continue;
            };
            n += 1;
            let mut line = format!("  #{k}");
            for (c, name) in names.iter().enumerate() {
                let want: Vec<String> = std::fs::read_to_string(format!("{prop}/{k}/csv/{name}"))
                    .unwrap_or_default()
                    .split("\r\n")
                    .filter(|l| !l.is_empty())
                    .map(|l| l.trim_end_matches('\r').to_string())
                    .collect();
                let want: Vec<String> = if c == 2 {
                    want.iter()
                        .map(|l| l.split(',').next().unwrap_or("").to_string())
                        .collect()
                } else {
                    want
                };
                let ok = want == out.csv[c];
                same[c] += ok as usize;
                if !ok {
                    let first = want.iter().zip(&out.csv[c]).position(|(a, b)| a != b);
                    line += &format!(
                        " {name}: {} vs {} lines, first diff {:?}",
                        out.csv[c].len(),
                        want.len(),
                        first.map(|i| (i, out.csv[c][i].clone(), want[i].clone()))
                    );
                }
            }
            let fm: Vec<(i64, i32, i32)> =
                out.beats.iter().map(|b| (b.0 as i64, b.1, b.2)).collect();
            let fok = fm == d.f && out.bpm100 == d.f_bpm;
            f_same += fok as usize;
            let fs = fm.first().map(|b| b.0) == d.f.first().map(|b| b.0);
            first_same += fs as usize;
            if !fok {
                line += &format!(
                    " | F {} beats bpm {} first {:?} vs oracle {} beats bpm {} first {:?}",
                    fm.len(),
                    out.bpm100,
                    fm.first(),
                    d.f.len(),
                    d.f_bpm,
                    d.f.first()
                );
            }
            if line.len() > 8 {
                eprintln!("{line}");
            }
        }
        eprintln!("focus stage: tracks {n}; csv identical {same:?}; final list identical {f_same}, first beat identical {first_same}");
    }

    #[test]
    #[ignore]
    fn madmom_stage_against_oracle() {
        let all = dumps();
        if all.is_empty() {
            return;
        }
        let model = net::Net::load(&net::models_dir().join("model8")).unwrap();
        let hmm = dbn::Dbn::rekordbox();
        let (mut n, mut m_same, mut j_same, mut bpm_same) = (0, 0, 0, 0);
        let mut t_net = std::time::Duration::ZERO;
        let mut t_dbn = std::time::Duration::ZERO;
        for (k, d) in &all {
            if d.hendou || d.m.is_empty() {
                continue;
            }
            let Ok(dec) = crate::audio::decode_file(&d.path) else {
                continue;
            };
            let (st, len) = d.win;
            let mono: Vec<f32> = (st..st + len)
                .map(|i| (dec.samples[2 * i + 1] + dec.samples[2 * i]) * 0.5)
                .collect();
            let t0 = std::time::Instant::now();
            let act = model.run(&mono);
            let t1 = std::time::Instant::now();
            let beats = hmm.track(&act);
            t_dbn += t1.elapsed();
            t_net += t1 - t0;
            let list = dbn::get_beat_list(&beats, len as i64, d.sr as i32, 4);
            let bpm = dbn::get_bpm(&list);
            n += 1;
            let m_ok = beats.len() == d.m.len()
                && beats
                    .iter()
                    .zip(&d.m)
                    .all(|(a, b)| a.1 == b.1 && (a.0 - b.0).abs() < 1e-6);
            let j_ok = list.len() == d.j.len()
                && list
                    .iter()
                    .zip(&d.j)
                    .all(|(a, b)| (a.pos, a.num_bar, a.bpm) == *b);
            m_same += m_ok as usize;
            j_same += j_ok as usize;
            bpm_same += (bpm == d.j_bpm) as usize;
            if !m_ok || !j_ok {
                let first = beats
                    .iter()
                    .zip(&d.m)
                    .position(|(a, b)| a.1 != b.1 || (a.0 - b.0).abs() >= 1e-6);
                eprintln!(
                    "  #{k} M {} vs {} first diff {:?} | J {} vs {} bpm {bpm} vs {} :: {}",
                    beats.len(),
                    d.m.len(),
                    first.map(|i| (i, beats[i], d.m[i])),
                    list.len(),
                    d.j.len(),
                    d.j_bpm,
                    d.path.rsplit('/').next().unwrap_or("")
                );
            }
        }
        eprintln!("madmom stage: tracks {n}, raw beats identical {m_same}, beat list identical {j_same}, bpm identical {bpm_same}");
        eprintln!(
            "time: network {:.2} s, dbn {:.2} s (total over {n} windows)",
            t_net.as_secs_f64(),
            t_dbn.as_secs_f64()
        );
    }
}

#[cfg(test)]
mod reference_benchmark {
    use crate::audio::Mp3Timeline;
    use crate::model::Beat;

    // Beat number in bar, centi-BPM, time in the reference's stored ticks.
    type Row = (u8, i32, i64);

    fn reference(line: &str) -> Option<(&str, Vec<Row>)> {
        let (path, list) = line.split_once('\t')?;
        if path.trim().is_empty() {
            return None;
        }
        let mut beats: Vec<Row> = Vec::new();
        for entry in list.strip_suffix(';').unwrap_or(list).split(';') {
            let mut fields = entry.split(',');
            let row: Row = (
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
            );
            if fields.next().is_some()
                || !(1..=4).contains(&row.0)
                || !(1..=i32::from(u16::MAX)).contains(&row.1)
                || !(0..=i64::MAX / 1000).contains(&row.2)
                || beats.last().is_some_and(|previous| previous.2 >= row.2)
            {
                return None;
            }
            beats.push(row);
        }
        Some((path, beats))
    }

    #[derive(Debug, Default, PartialEq, Eq)]
    struct Errors {
        missing: usize,
        extra: usize,
        indices: usize,
        bars: usize,
        tempos: usize,
        times: usize,
        invalid_times: usize,
        first_us: i64,
        last_us: i64,
        max_abs_us: i64,
    }

    impl Errors {
        fn drift_us(&self) -> Option<i64> {
            // The final aligned position in a truncated pair is not its endpoint.
            (self.missing == 0 && self.extra == 0 && self.invalid_times == 0)
                .then(|| self.last_us.saturating_sub(self.first_us))
        }
    }

    #[derive(Debug, Default)]
    struct Summary {
        analyzed: usize,
        skipped: usize,
        mismatched: usize,
        max_abs_us: i64,
        max_abs_drift_us: Option<i64>,
    }

    impl Summary {
        fn complete_match(&self) -> bool {
            self.analyzed > 0 && self.skipped == 0 && self.mismatched == 0
        }
    }

    fn summarize(requested: usize, results: &[(Errors, f64, f64)]) -> Summary {
        Summary {
            analyzed: results.len(),
            skipped: requested - results.len(),
            mismatched: results
                .iter()
                .filter(|(e, _, _)| *e != Errors::default())
                .count(),
            max_abs_us: results
                .iter()
                .map(|(e, _, _)| e.max_abs_us)
                .max()
                .unwrap_or_default(),
            max_abs_drift_us: results
                .iter()
                .filter_map(|(e, _, _)| e.drift_us())
                .map(i64::saturating_abs)
                .max(),
        }
    }

    // Compare on the stored clock as well as by index. A missing beat and
    // a spurious one can cancel in the list length and misalign every row
    // between them. This diagnostic must never relax the exact acceptance test.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct ClockCounts {
        matched: usize,
        missing: usize,
        extra: usize,
        bars: usize,
        tempos: usize,
    }

    fn stored_tick(seconds: f64, tick_us: i64) -> Option<i64> {
        // NaN casts to zero, as does a negative sub-millisecond value after
        // integer division. Neither can match a reference at zero.
        let us = (seconds * 1e6).round();
        if !seconds.is_finite() || seconds < 0.0 || us >= i64::MAX as f64 {
            return None;
        }
        Some(us as i64 / tick_us)
    }

    fn ordered_counts(
        expected: &[Row],
        beats: &[Beat],
        tick_us: i64,
        tolerance_us: i64,
    ) -> Option<ClockCounts> {
        let mut counts = ClockCounts::default();
        let tolerance = tolerance_us / tick_us;
        let mut cursor = 0;
        let mut last = None;
        for beat in beats {
            let actual = stored_tick(beat.time, tick_us)?;
            if last.is_some_and(|prev| actual < prev) {
                return None;
            }
            last = Some(actual);
            while cursor < expected.len() && expected[cursor].2 < actual - tolerance {
                cursor += 1;
            }
            let Some(&(bar, bpm, time)) = expected.get(cursor) else {
                continue;
            };
            if actual.abs_diff(time) <= tolerance as u64 {
                counts.matched += 1;
                counts.bars += usize::from(beat.beat != bar);
                counts.tempos += usize::from((beat.bpm * 100.).round() as i32 != bpm);
                cursor += 1;
            }
        }
        counts.extra = beats.len() - counts.matched;
        counts.missing = expected.len() - counts.matched;
        Some(counts)
    }

    /// Compare the playable output, after the model's sample positions
    /// have been converted using the analysis rate in grid_from_list.
    /// The same index must agree even when an adjacent beat would be closer.
    fn compare(expected: &[Row], beats: &[Beat], tick_us: i64) -> Errors {
        let mut errors = Errors {
            missing: expected.len().saturating_sub(beats.len()),
            extra: beats.len().saturating_sub(expected.len()),
            ..Default::default()
        };
        for (i, (&(bar, bpm, time), b)) in expected.iter().zip(beats).enumerate() {
            errors.indices += usize::from(b.index != i);
            errors.bars += usize::from(b.beat != bar);
            errors.tempos += usize::from((b.bpm * 100.0).round() as i32 != bpm);
            let Some(actual) = stored_tick(b.time, tick_us) else {
                errors.invalid_times += 1;
                continue;
            };
            let error = (actual - time).saturating_mul(tick_us);
            errors.times += usize::from(error != 0);
            if i == 0 {
                errors.first_us = error;
            }
            errors.last_us = error;
            errors.max_abs_us = errors.max_abs_us.max(error.saturating_abs());
        }
        errors
    }

    #[test]
    fn full_list_detects_middle_edits_missing_beats_and_drift() {
        let (_, rows) =
            reference("a.wav\t3,12000,100;4,12000,600;1,12000,1100;2,12000,1600;").unwrap();
        assert!(reference("a.wav\t3,12000,100;broken;1,12000,1100").is_none());
        assert!(reference("a.wav\t").is_none());
        let input = [
            (4800, 3, 12000),
            (28801, 4, 12000),
            (52840, 1, 12000),
            (76820, 2, 12000),
        ];
        let mut beats = super::grid_from_list(&input, 48000, 81600).beats(1.7);
        assert_eq!(compare(&rows, &beats, 1000), Errors::default());
        let (_, precise) =
            reference("a.wav\t3,12000,100000;4,12000,600020;1,12000,1100833;2,12000,1600416")
                .unwrap();
        assert_eq!(compare(&precise, &beats, 1), Errors::default());
        beats[0].time += 0.001;
        beats[1].index = 7;
        beats[1].beat = 2;
        beats[2].time -= 0.005;
        beats[2].bpm += 0.01;
        beats[3].time += 0.003;
        assert_eq!(
            compare(&rows, &beats, 1000),
            Errors {
                indices: 1,
                bars: 1,
                tempos: 1,
                times: 3,
                first_us: 1000,
                last_us: 3000,
                max_abs_us: 5000,
                ..Default::default()
            }
        );
        assert_eq!(compare(&rows, &beats[..3], 1000).missing, 1);
        assert_eq!(compare(&rows[..3], &beats, 1000).extra, 1);
    }

    #[test]
    fn issue_222_an_extra_marker_does_not_cancel_a_miss_or_realign_the_exact_comparison() {
        // Skip the 500 ms marker and insert a subdivision after 1 s. The
        // marker 5,020 us late is within 5 ms only on the millisecond clock.
        let input = [
            (0, 1, 12000),
            (48_241, 3, 12000),
            (60_000, 3, 12000),
            (72_000, 4, 12000),
        ];
        let mut beats = super::grid_from_list(&input, 48_000, 76_800).beats(1.6);
        for tick in [1, 1000] {
            let rows: Vec<Row> = (0..4)
                .map(|i| (i as u8 + 1, 12000, i * 500_000 / tick))
                .collect();
            let exact = compare(&rows, &beats, tick);
            assert_eq!((exact.missing, exact.extra, exact.times), (0, 0, 2));
            assert!(!summarize(1, &[(exact, 0., 0.)]).complete_match());
            let result = ordered_counts(&rows, &beats, tick, 50_000).unwrap();
            assert_eq!(
                result,
                ClockCounts {
                    matched: 3,
                    missing: 1,
                    extra: 1,
                    bars: 0,
                    tempos: 0
                }
            );
            let narrow = ordered_counts(&rows, &beats, tick, 5000).unwrap();
            assert_eq!(narrow.matched, if tick == 1 { 2 } else { 3 });
        }
        let rows = [
            (1, 12000, 0),
            (2, 12000, 500),
            (3, 12000, 1000),
            (4, 12000, 1500),
        ];
        beats[1].beat = 2;
        beats[1].bpm += 0.01;
        let result = ordered_counts(&rows, &beats, 1000, 50_000).unwrap();
        assert_eq!((result.bars, result.tempos), (1, 1));
        beats[1].time = f64::NAN;
        assert!(ordered_counts(&rows, &beats, 1000, 50_000).is_none());
    }

    #[test]
    fn a_requested_comparison_requires_every_pair_and_valid_timestamps() {
        for line in [
            "a.wav\t1,12000,1;2,12000,1",
            "a.wav\t1,12000,2;2,12000,1",
            "a.wav\t1,65536,1",
            "a.wav\t1,12000,9223372036854775807",
        ] {
            assert!(reference(line).is_none());
        }
        let expected = [(1, 12000, 0), (2, 12000, 500)];
        let mut beats =
            super::grid_from_list(&[(0, 1, 12000), (24000, 2, 12000)], 48000, 36000).beats(0.75);
        let valid = [(compare(&expected, &beats, 1000), 0., 0.)];
        assert!(!summarize(0, &[]).complete_match());
        assert!(!summarize(2, &valid).complete_match());
        assert!(summarize(1, &valid).complete_match());
        assert_eq!(compare(&expected, &beats[..1], 1000).drift_us(), None);
        assert_eq!(compare(&expected[..1], &beats, 1000).drift_us(), None);
        for invalid in [f64::NAN, f64::INFINITY, -0.000001] {
            beats[0].time = invalid;
            let errors = compare(&expected, &beats, 1000);
            assert_eq!(errors.invalid_times, 1);
            assert_eq!(errors.drift_us(), None);
            assert!(!summarize(1, &[(errors, 0., 0.)]).complete_match());
        }
        beats[0].time = 0.003;
        beats[1].time = 0.499;
        let summary = summarize(1, &[(compare(&expected, &beats, 1000), 0., 0.)]);
        assert_eq!(summary.max_abs_us, 3000);
        assert_eq!(summary.max_abs_drift_us, Some(4000));
        assert!(!summary.complete_match());
    }

    /// Program sample positions directly. This exercises the model output
    /// conversion and scorer without depending on a model or a recording.
    #[test]
    fn full_lists_keep_pickups_tempo_steps_ramps_and_rests_at_joins() {
        for rate in [44100u32, 48000] {
            let sr = i64::from(rate);
            let replay = |program: &[Row]| {
                let mut positions = Vec::new();
                let mut precise = Vec::new();
                let mut millis = Vec::new();
                for &(bar, bpm, time) in program {
                    let frame = (time * sr + 500_000) / 1_000_000;
                    positions.push((frame as i32, i32::from(bar), bpm));
                    precise.push((bar, bpm, frame * 1_000_000 / sr));
                    millis.push((bar, bpm, frame * 1000 / sr));
                }
                let total = positions.last().unwrap().0 as usize + rate as usize / 4;
                let grid = super::grid_from_list(&positions, rate, total);
                let beats = grid.beats(total as f64 / f64::from(rate));
                assert_eq!(compare(&precise, &beats, 1), Errors::default(), "{rate} Hz");
                assert_eq!(
                    compare(&millis, &beats, 1000),
                    Errors::default(),
                    "{rate} Hz"
                );
            };

            for (first, pickup) in [(0, 1), (250_000, 1), (250_000, 3), (500_000, 4)] {
                let rows: Vec<_> = (0..40)
                    .map(|i| (((i + pickup - 1) % 4 + 1) as u8, 12000, first + i * 500_000))
                    .collect();
                replay(&rows);
            }
            for join in [60, 61, 89, 90, 150, 200] {
                let boundary = join * 1_000_000i64;
                let count = (boundary - 250_000) / 468_750;
                let before: Vec<Row> = (0..count)
                    .map(|i| ((i % 4 + 1) as u8, 12800, boundary - (count - i) * 468_750))
                    .collect();
                for (ramp, rest) in [(false, 0), (true, 0), (false, 4_000_000)] {
                    let mut rows = before.clone();
                    let mut time = boundary + rest;
                    for i in 0..40 {
                        let tempo = if ramp { 12800 - 140 * i.min(30) } else { 8600 };
                        rows.push(((i % 4 + 1) as u8, tempo, time));
                        time += 6_000_000_000 / i64::from(tempo);
                    }
                    replay(&rows);
                }
            }
        }
    }

    #[test]
    fn issue_234_overlapping_detections_keep_dbn_and_phrase_clocks_through_the_last_beat() {
        // Drive the DBN list builder itself before the #222 full-list scorer.
        // A quiet opening and long tail require extension in both directions.
        let mut results = Vec::new();
        let mut rows = 0;
        for source in [32_000, 44_100, 48_000, 88_200, 96_000] {
            let rate = super::super::rb_beat1::analysis_rate(source);
            for seconds in [20, 60, 61, 89, 90, 150, 200] {
                for (first, pickup, bar) in [(0, 1, 1), (250, 1, 1), (250, 3, 3)] {
                    let start = first as f32 / 1000.0;
                    let detections = [
                        (start + 0.5, pickup + 1),
                        (start + 0.5001, 2),
                        (start + 0.49, 3),
                        (start + 1.0, (pickup + 1) % 4 + 1),
                        (start + 1.0, 4),
                    ];
                    let total = seconds * rate;
                    let list =
                        super::dbn::get_beat_list(&detections, i64::from(total), rate as i32, 4);
                    assert_eq!(list.len(), (seconds * 2) as usize);
                    let mut expected = Vec::new();
                    let mut positions = Vec::new();
                    for (i, beat) in list.iter().enumerate() {
                        let ms = i64::from(first) + i as i64 * 500;
                        assert_eq!((beat.index, beat.msec), (i as i64, ms));
                        expected.push((
                            ((pickup as usize - 1 + i) % 4 + 1) as u8,
                            12000,
                            ms * 1000,
                        ));
                        positions.push((beat.pos as i32, beat.num_bar, beat.bpm));
                    }
                    let actual = super::grid_from_list(&positions, rate, total as usize)
                        .beats(f64::from(seconds));
                    assert_eq!(
                        crate::phrase_rb::grid_input(&actual),
                        Some((12000, first, bar))
                    );
                    let errors = compare(&expected, &actual, 1);
                    assert_eq!(errors, Errors::default(), "{source} Hz, {seconds}s");
                    rows += actual.len();
                    results.push((errors, 0.0, 0.0));
                }
            }
        }
        let s = summarize(5 * 7 * 3, &results);
        assert!(s.complete_match());
        if let Some(dir) = std::env::var_os("RECORDBOX_FX_RENDER_REPORT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            let report = serde_json::json!({
                "source": "Synthetic overlapping DBN detections, grid replay and phrase admission",
                "pairs_analyzed": s.analyzed, "pairs_skipped": s.skipped, "pairs_mismatched": s.mismatched,
                "beats": rows, "max_abs_us": s.max_abs_us, "max_abs_drift_us": s.max_abs_drift_us,
            });
            std::fs::write(
                dir.join("issue-234-clocks.json"),
                serde_json::to_vec_pretty(&report).unwrap(),
            )
            .unwrap();
        }
    }

    #[test]
    fn replay_uses_analysis_rate_through_focus_window_boundaries() {
        for (source, rate) in [
            (32000, 48000),
            (44100, 44100),
            (48000, 48000),
            (88200, 44100),
            (96000, 48000),
        ] {
            assert_eq!(super::super::rb_beat1::analysis_rate(source), rate);
            for seconds in [60, 61, 89, 90, 150, 200] {
                let total = seconds * rate + 1;
                let frames = i64::from(total);
                let sr = i64::from(rate);
                let offset = 30 * sr;
                let normal = super::madmom_window(frames, sr, offset, false);
                assert_eq!(normal, (offset.min(frames - 1 - 60 * sr), 60 * sr));
                assert_eq!(
                    super::madmom_window(frames, sr, offset, true),
                    (0, frames - 1)
                );
                // A 250 ms pickup followed by 120 BPM through the window join.
                let input: Vec<_> = (0..seconds * 2)
                    .map(|i| ((rate / 4 + i * rate / 2) as i32, (i % 4 + 1) as i32, 12000))
                    .collect();
                let rows: Vec<_> = (0..seconds * 2)
                    .map(|i| ((i % 4 + 1) as u8, 12000, 250000 + i64::from(i) * 500000))
                    .collect();
                let actual =
                    super::grid_from_list(&input, rate, total as usize).beats(f64::from(seconds));
                assert_eq!(
                    compare(&rows, &actual, 1),
                    Errors::default(),
                    "{source} Hz, {seconds}s"
                );
            }
        }
    }

    /// Compare a complete reference TSV with the output grid. Each line is
    /// path TAB bar,bpm100,ms;bar,bpm100,ms;... . Use PREPDECK_GT_UNIT=us
    /// for microsecond captures. PREPDECK_GT_MP3=rekordbox selects that
    /// decoder timeline without changing the process clock or adding a
    /// second offset. PREPDECK_HP_MODE = 2 (Auto), 3 (Normal), 4 (Dynamic).
    #[test]
    #[ignore]
    fn hp_reference_grids() {
        let file = std::env::var("PREPDECK_GT").expect("set PREPDECK_GT to a full reference TSV");
        let mode =
            std::env::var("PREPDECK_HP_MODE").map_or(2, |v| v.parse::<u8>().expect("invalid mode"));
        assert!(
            matches!(
                mode,
                super::MODE_AUTO | super::MODE_NORMAL | super::MODE_DYNAMIC
            ),
            "invalid mode"
        );
        let tick_us = match std::env::var("PREPDECK_GT_UNIT").as_deref() {
            Ok("ms") | Err(_) => 1000,
            Ok("us") => 1,
            _ => panic!("PREPDECK_GT_UNIT must be ms or us"),
        };
        let timeline = match std::env::var("PREPDECK_GT_MP3").as_deref() {
            Ok("rekordbox") => Mp3Timeline::Rekordbox,
            Ok("legacy") => Mp3Timeline::Legacy,
            Err(_) => crate::audio::mp3_timeline(),
            _ => panic!("PREPDECK_GT_MP3 must be legacy or rekordbox"),
        };
        let text = std::fs::read_to_string(file).unwrap();
        let rows: Vec<_> = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .collect();
        let threads = std::env::var("PREPDECK_HP_THREADS")
            .map_or(4, |v| v.parse::<usize>().unwrap())
            .clamp(1, 16);
        let results = std::sync::Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for chunk in rows.chunks(rows.len().div_ceil(threads).max(1)) {
                let results = &results;
                scope.spawn(move || {
                    for &(i, line) in chunk {
                        let Some((path, expected)) = reference(line) else {
                            eprintln!("skipped row {}, invalid reference", i + 1);
                            continue;
                        };
                        let Ok((dec, skip, lead)) = crate::audio::decode_reference(path, timeline) else {
                            eprintln!("skipped row {}, decode failed", i + 1);
                            continue;
                        };
                        if dec.truncated || dec.damaged != 0 {
                            eprintln!("skipped row {}, incomplete audio (truncated={} damaged={})", i + 1, dec.truncated, dec.damaged);
                            continue;
                        }
                        let mono = dec.mono();
                        let start = std::time::Instant::now();
                        let _ = super::super::tempo_and_grid(&mono, dec.sr as f64, 70.0, 180.0);
                        let standard = start.elapsed().as_secs_f64();
                        let start = std::time::Instant::now();
                        let out = match super::analyze_model(&dec, mode, None, &|| false) {
                            Ok(o) => o,
                            Err(reason) => {
                                eprintln!("skipped row {}, {reason}", i + 1);
                                continue;
                            }
                        };
                        let high = start.elapsed().as_secs_f64();
                        let beats = out.grid.beats(dec.duration());
                        let errors = compare(&expected, &beats, tick_us);
                        let within_5ms = ordered_counts(&expected, &beats, tick_us, 5000);
                        let within_50ms = ordered_counts(&expected, &beats, tick_us, 50_000);
                        let analysis_rate = super::super::rb_beat1::analysis_rate(dec.sr);
                        let drift = errors.drift_us().map_or_else(|| "n/a".to_owned(), |v| v.to_string());
                        eprintln!("row {} source={} analysis={analysis_rate} skip_frames={skip} lead_frames={lead} \
                            expected={} actual={} {errors:?} drift_us={drift} \
                            within_5ms={within_5ms:?} within_50ms={within_50ms:?}",
                            i + 1, dec.sr, expected.len(), beats.len());
                        results.lock().unwrap().push((errors, standard, high));
                    }
                });
            }
        });
        let results = results.into_inner().unwrap();
        let summary = summarize(rows.len(), &results);
        let standard: f64 = results.iter().map(|r| r.1).sum();
        let high: f64 = results.iter().map(|r| r.2).sum();
        let n = summary.analyzed.max(1) as f64;
        let drift = summary
            .max_abs_drift_us
            .map_or_else(|| "n/a".to_owned(), |v| v.to_string());
        eprintln!("mode {mode} {timeline:?} tick_us={tick_us} analyzed={} skipped={} mismatched={} max_abs_us={} max_abs_drift_us={drift}",
            summary.analyzed, summary.skipped, summary.mismatched, summary.max_abs_us);
        eprintln!(
            "time per track: standard {:.2} s, high precision {:.2} s",
            standard / n,
            high / n
        );
        assert!(
            summary.complete_match(),
            "reference comparison incomplete or different"
        );
    }
}
