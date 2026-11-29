//! Screen-space sampling shared by the horizontal, vertical and Mix Point Link waveforms.
use super::*;

pub(crate) struct DetailWave<'a> {
    wave: &'a Waveform,
    native: Option<&'a [[u8; 3]]>,
    mode: u8,
    duration: f64,
}

impl<'a> DetailWave<'a> {
    pub(crate) fn new(wave: &'a Waveform, native: Option<&'a [[u8; 3]]>, mode: u8, duration: f64) -> Self {
        Self { wave, native: native.filter(|v| mode >= 2 && !v.is_empty()), mode, duration }
    }

    /// The fitted waveform and imported PWV7 both sample at 150 Hz. An imported
    /// file may have a different frame count; the recording's waveform still
    /// bounds its drawable area, while PWV7 holds its final measured value.
    fn range(&self, t0: f64, t1: f64) -> Option<(usize, usize)> {
        let frame = (t0 * WAVE_FPS).max(0.0) as usize;
        if !(t1 >= 0.0 && t0 <= self.duration) || frame >= self.wave.frames.len() { return None; }
        let len = self.native.map_or(self.wave.frames.len(), <[_]>::len);
        let first = frame.min(len - 1);
        let end = ((t1 * WAVE_FPS).ceil() as usize).clamp(first + 1, len);
        Some((first, end))
    }

    fn sample(&self, (first, end): (usize, usize)) -> WaveBars {
        let bands = if let Some(native) = self.native {
            peaks(&native[first..end])
        } else {
            let m = peaks(&self.wave.frames[first..end]);
            if self.mode < 2 {
                return wave_bars(self.mode, Waveform::disp(&m)).scaled(DETAIL_FULL_SCALE);
            }
            crate::export::anlz::three_band_detail(&m)
        };
        // The measured full-height PWV7 level of 127 occupies 0.68 of a half-lane.
        let [lo, mid, hi] = bands.map(|b| (f32::from(b) / 127.0).min(1.0) * DETAIL_FULL_SCALE);
        WaveBars::three([(lo, WAVE_LOW), (mid, WAVE_MID), (hi, WAVE_HIGH)])
    }

    /// Enlarged waveforms often repeat a source frame across several screen
    /// columns. Evaluate each consecutive source window once and emit one rect
    /// per layer across identical neighbouring columns. The caller keeps its
    /// original pixel-to-time transformation, clipping and layer order.
    pub(crate) fn runs(&self, start: f32, end: f32, times: impl Fn(f32) -> (f64, f64), mut emit: impl FnMut(f32, f32, WaveBars)) {
        let mut x = start;
        let (t0, t1) = times(start);
        if t1 - t0 >= 1.0 / WAVE_FPS {
            // At this scale every column reads a new source window. Comparing
            // whole contours costs more than it saves during a zoomed-out mix.
            while x < end {
                let (a, b) = times(x);
                if let Some(range) = self.range(a, b) { emit(x, x + 1.0, self.sample(range)); }
                x += 1.0;
            }
            return;
        }
        let mut range = None;
        let mut current = None;
        let mut from = start;
        while x < end {
            let (t0, t1) = times(x);
            let next = self.range(t0, t1);
            if next != range {
                range = next;
                let bars = next.map(|r| self.sample(r));
                if bars != current {
                    if let Some(prev) = current { emit(from, x, prev); }
                    current = bars;
                    from = x;
                }
            }
            x += 1.0;
        }
        if let Some(bars) = current { emit(from, x, bars); }
    }
}

fn peaks<const N: usize>(rows: &[[u8; N]]) -> [u8; N] {
    let mut max = rows[0];
    for row in &rows[1..] {
        for i in 0..N { max[i] = max[i].max(row[i]); }
    }
    max
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Rect};
    use std::hint::black_box;
    use std::time::Instant;

    fn fixture(frames: usize) -> Waveform {
        Waveform { frames: (0..frames).map(|i| std::array::from_fn(|b| ((i * (b + 3) + 71 * b) % 251) as u8)).collect() }
    }

    // Independent reference of the original one-column painter, including
    // both edges, the shorter PWV7 case and the fitted 3-Band conversion.
    fn original(view: &DetailWave<'_>, t0: f64, t1: f64) -> Option<WaveBars> {
        let frames = &view.wave.frames;
        let a = ((t0 * WAVE_FPS).max(0.0) as usize).min(frames.len());
        if t1 < 0.0 || t0 > view.duration || a >= frames.len() { return None; }
        let b = ((t1 * WAVE_FPS).ceil() as usize).clamp(a + 1, frames.len());
        let mut m = [0; 8];
        for f in &frames[a..b] {
            for k in 0..8 { m[k] = m[k].max(f[k]); }
        }
        if view.mode < 2 { return Some(wave_bars(view.mode, Waveform::disp(&m)).scaled(DETAIL_FULL_SCALE)); }
        let [lo, mid, hi] = match view.native {
            Some(native) => {
                let a = ((t0.max(0.0) * 150.0) as usize).min(native.len() - 1);
                let b = ((t1.max(0.0) * 150.0).ceil() as usize).clamp(a + 1, native.len());
                native[a..b].iter().fold([0; 3], |out, v| [out[0].max(v[0]), out[1].max(v[1]), out[2].max(v[2])])
            }
            None => crate::export::anlz::three_band_detail(&m),
        };
        let h = |v: u8| (v as f32 / 127.0).min(1.0) * DETAIL_FULL_SCALE;
        Some(WaveBars::three([(h(lo), WAVE_LOW), (h(mid), WAVE_MID), (h(hi), WAVE_HIGH)]))
    }

    #[test]
    fn grouped_detail_layers_match_each_original_pixel_at_every_zoom_and_source() {
        let wave = fixture(327);
        let native: Vec<_> = (0u16..187).map(|n| [n, (91 + n) % 127, 127 - n % 128].map(|v| v as u8)).collect();
        for mode in 0..=2 {
            for source in [None, Some(&native[..]), Some(&native[..0])] {
                let view = DetailWave::new(&wave, source, mode, 2.04);
                for span in [0.125, 1.5, 4.0, 50.0] {
                    for position in [-4.0, 0.0, 1.0, 1.99, 9.0] {
                        let (left, width) = (13.25f32, 317usize);
                        let time = |x| position + f64::from(x - left) / width as f64 * span - span * 0.5;
                        let mut columns = vec![None; width];
                        view.runs(left, left + width as f32, |x| (time(x), time(x+1.0)), |start, end, bars| {
                            for p in &mut columns[(start-left) as usize..(end-left) as usize] { *p = Some(bars); }
                        });
                        for (i, actual) in columns.into_iter().enumerate() {
                            let x = left + i as f32;
                            assert_eq!(actual, original(&view, time(x), time(x + 1.0)), "mode {mode}, span {span}, position {position}, pixel {i}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "CPU and geometry comparison for four moving PERFORMANCE waveform lanes"]
    fn measure_four_playing_detail_waveforms() {
        let wave = fixture(150 * 120);
        let native: Vec<_> = wave.frames.iter().map(|v| [v[3] / 2, v[4] / 2, v[5] / 2]).collect();
        for (mode, imported, span) in [(2u8, false, 2.0), (2, true, 4.0), (1, false, 1.0), (2, false, 16.0)] {
            let view = DetailWave::new(&wave, imported.then_some(native.as_slice()), mode, 120.0);
            let cost = |optimized| {
                let mut measurements = [0.0; 3];
                let mut quads = 0;
                for duration in &mut measurements {
                    quads = 0;
                    let start = Instant::now();
                    for frame in 0..80 {
                        for deck in 0..4 {
                            let pos = 5.0 + deck as f64 * 24.0 + frame as f64 / 60.0;
                            let t = |x| pos + f64::from(x) / 1440.0 * span;
                            let mut mesh = crate::ui_kit::Bars::new();
                            let mut emit = |x0, x1, layers: WaveBars| {
                                for (h, c) in layers {
                                    mesh.rect(Rect::from_min_max(pos2(x0, 40.0 - h*40.0), pos2(x1, 40.0+h*40.0)), c);
                                }
                            };
                            if optimized {
                                view.runs(0.0, 1440.0, |x| (t(x), t(x+1.0)), emit);
                            } else {
                                for x in 0..1440 {
                                    let x = x as f32;
                                    if let Some(bars) = original(&view, t(x), t(x+1.0)) { emit(x, x+1.0, bars); }
                                }
                            }
                            quads += black_box(mesh.into_mesh()).indices.len() / 6;
                        }
                    }
                    *duration = start.elapsed().as_secs_f64() * 1000.0 / 80.0;
                }
                measurements.sort_by(f64::total_cmp);
                (measurements[1], quads / 80)
            };
            let (before, before_quads) = cost(false);
            let (after, after_quads) = cost(true);
            eprintln!("four_deck_wave_mesh mode={mode} native={imported} zoom_seconds={span} width=1440 median_of=3 frames=80 before_ms={before:.3} after_ms={after:.3} before_quads={before_quads} after_quads={after_quads}");
        }
    }
}
