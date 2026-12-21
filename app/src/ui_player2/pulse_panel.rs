//! Read-only evidence for the current pulse and its local half-beat alternative.
#[path = "bar.rs"]
mod bar;
#[path = "meter.rs"]
mod meter;
use super::pulse::{self, Summary, LIMIT};
use crate::{
    app::App,
    audio::Decoded,
    model::Beat,
    theme::{tc, DIM, TEXT},
};
use eframe::egui::{self, pos2, vec2, Align2, FontId, Rect, Sense, Ui};
use std::sync::{Arc, Weak};

// Keep at most one small comparison per panel. A weak identity prevents
// pointer reuse after unloading a deck without retaining the audio samples.
#[derive(Clone)]
struct Cached {
    audio: Weak<Decoded>,
    times: [f64; LIMIT + 1],
    labels: [u8; LIMIT + 1],
    count: usize,
    summary: Summary,
    meter: meter::Summary,
    bar: bar::Review,
    // The first and last several playhead positions share one vote window.
    selected: usize,
    attack_ms: Option<f64>,
}

struct View {
    summary: Summary,
    meter: meter::Summary,
    bar: bar::Review,
    count: usize,
    here: usize,
    offset_ms: f64,
    attack_ms: Option<f64>,
}

fn inspect(
    ctx: &egui::Context,
    id: egui::Id,
    audio: Option<&Arc<Decoded>>,
    beats: &[Beat],
    t: f64,
) -> Result<View, &'static str> {
    let audio = audio
        .filter(|a| a.sr > 0 && a.frames() > 0)
        .ok_or("Load audio to compare pulses.")?;
    if !(8000..=192000).contains(&audio.sr) {
        return Err("Pulse comparison requires audio between 8 and 192 kHz.");
    }
    if beats.len() < 2 {
        return Err("Set a grid with at least two beats.");
    }
    if !t.is_finite()
        || t < 0.0
        || t > audio.duration()
        || t < beats[0].time - 1.10
        || t > beats[beats.len() - 1].time + 1.10
    {
        return Err("Choose a position inside the beat grid.");
    }
    let count = (beats.len() - 1).min(LIMIT);
    let at = beats
        .partition_point(|b| b.time <= t)
        .saturating_sub(1)
        .min(beats.len() - 2);
    let start = at.saturating_sub(LIMIT / 2).min(beats.len() - 1 - count);
    let here = at - start;
    let mut times = [0.0; LIMIT + 1];
    let mut labels = [0; LIMIT + 1];
    for (i, beat) in beats[start..=start + count].iter().enumerate() {
        times[i] = beat.time;
        labels[i] = beat.beat;
    }
    let points = &times[..=count];
    let period = pulse::interval(points, here).ok_or("Choose a continuous part of the grid.")?;
    let mut entry = match ctx.data(|d| d.get_temp::<Cached>(id)) {
        Some(c)
            if c.audio.as_ptr() == Arc::as_ptr(audio)
                && c.count == count
                && c.times == times
                && c.labels == labels =>
        {
            c
        }
        _ => {
            // No player lock or egui cache lock during sample access.
            let summary = pulse::compare(points, &audio.samples, audio.sr as usize, 2);
            Cached {
                audio: Arc::downgrade(audio),
                times,
                labels,
                count,
                summary,
                meter: meter::compare(points, &audio.samples, audio.sr as usize, 2),
                bar: bar::compare(
                    points,
                    &labels[..=count],
                    &audio.samples,
                    audio.sr as usize,
                    2,
                ),
                selected: LIMIT,
                attack_ms: None,
            }
        }
    };
    let summary = entry.summary;
    if entry.selected != here {
        entry.selected = here;
        entry.attack_ms = if summary.preferred() == Some(2) && summary.votes[here] == 2 {
            let midpoint = times[here] + period * 0.5;
            crate::analysis::pulse_attack(&audio.samples, audio.sr, midpoint)
                .map(|t| (t - times[here]) * 1000.0)
        } else {
            None
        };
        ctx.data_mut(|d| d.insert_temp(id, entry.clone()));
    }
    if summary.valid == 0 {
        return Err("No complete audio intervals here. Choose another position.");
    }
    Ok(View {
        summary,
        meter: entry.meter,
        bar: entry.bar,
        count,
        here,
        offset_ms: 500.0 * period,
        attack_ms: entry.attack_ms,
    })
}

pub(super) fn show(app: &App, ui: &mut Ui, time: f64, source: &str) {
    let result = inspect(
        ui.ctx(),
        ui.id().with("pulse_result"),
        app.deck.audio.as_ref(),
        &app.deck.beats,
        time,
    );
    ui.set_width(282.0);
    ui.strong("Pulse confidence");
    match result {
        Err(message) => {
            ui.label(message);
        }
        Ok(view) => {
            ui.small(format!("{source}  {time:.3} s   ·   Read only"));
            evidence(ui, &view);
        }
    }
}

// Explain the cached decision without changing the review window or re-reading audio.
fn rate_verdict(m: &meter::Summary) -> &'static str {
    if m.valid < 4 {
        return "Need 4 complete pairs";
    }
    if !m.confident() {
        return "Need attacks in at least 4 pairs";
    }
    match m.preferred() {
        Some(1) => "Attacks repeat at half rate",
        Some(2) => "Attacks repeat at the current rate",
        Some(3) => "Attacks repeat at double rate",
        _ => match [m.half, m.current, m.double]
            .into_iter()
            .filter(|&votes| votes > 0)
            .count()
        {
            0 => "No repeating attack pattern",
            1 => "Only some pairs support a rate",
            _ => "Pairs support different rates",
        },
    }
}

fn evidence(ui: &mut Ui, view: &View) {
    let s = &view.summary;
    let muted = DIM.c();
    let palette = if s.preferred().is_some() {
        [tc(0xC3EC75, 0x416408).c(), tc(0x6BE1DC, 0x006864).c()]
    } else {
        [muted; 2]
    };
    let bg = tc(0x414141, 0xD0D0D0).c();
    let name = FontId::proportional(12.0);
    let num = FontId::proportional(11.5);
    let shift = format!("+{:.0} ms", view.offset_ms);
    for (i, label, offset, hits) in [
        (0, "A   Current grid", "0 ms", s.a),
        (1, "B   Half-beat later", shift.as_str(), s.b),
    ] {
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::hover());
        let y = row.top() + 9.0;
        let p = ui.painter();
        p.text(
            pos2(row.left(), y),
            Align2::LEFT_CENTER,
            label,
            name.clone(),
            palette[i],
        );
        let score = s.confident().then(|| s.percent(hits));
        for (dx, text) in [
            (101.0, offset.to_owned()),
            (44.0, format!("{hits}/{}", s.valid)),
            (0.0, score.map_or_else(|| "–".into(), |v| format!("{v}%"))),
        ] {
            p.text(
                pos2(row.right() - dx, y),
                Align2::RIGHT_CENTER,
                text,
                num.clone(),
                TEXT.c(),
            );
        }
        let track = Rect::from_min_size(row.left_bottom() - vec2(0.0, 4.0), vec2(row.width(), 4.0));
        p.rect_filled(track, 2.0, bg);
        if let Some(percent) = score.filter(|&v| v > 0) {
            let fill = vec2(track.width() * percent as f32 / 100.0, track.height());
            p.rect_filled(Rect::from_min_size(track.min, fill), 2.0, palette[i]);
        }
    }
    ui.add_space(3.0);
    // One cell per local interval. Gaps stay blank and the underline tracks
    // the selected interval, including while the cached window stays fixed.
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
    let width = r.width() / view.count as f32;
    for (i, &vote) in s.votes[..view.count].iter().enumerate() {
        let x = r.left() + i as f32 * width;
        let rect = Rect::from_min_size(pos2(x, r.top()), vec2(width - 2.0, 7.0));
        let color = match vote {
            1 => palette[0],
            2 => palette[1],
            _ => bg,
        };
        if vote != 0 {
            ui.painter().rect_filled(rect, 1.0, color);
        }
        if i == view.here {
            let mark = Rect::from_min_size(pos2(x, r.bottom() - 2.0), vec2(rect.width(), 2.0));
            ui.painter().rect_filled(mark, 1.0, TEXT.c());
        }
    }
    ui.strong(s.verdict());
    if let Some(ms) = view.attack_ms {
        ui.small(format!(
            "B attack +{ms:.1} ms from A ({:+.1} ms from halfway)",
            ms - view.offset_ms
        ));
    }
    ui.small(format!(
        "First channel · Bass attacks in {} of {} intervals",
        s.active, s.valid
    ));
    ui.small(if s.confident() {
        "Scores show the share of intervals with a clear bass vote. Quiet and tied intervals support neither pulse."
    } else {
        "Scores need 8 valid intervals with bass attacks in at least 4 of them."
    });
    ui.separator();
    let m = view.meter;
    if m.bpm > 0.0 {
        let tempo = |rate: f64| {
            if (60.0 / 1.1..=240.0).contains(&rate) {
                format!("{rate:.1}")
            } else {
                "—".to_owned()
            }
        };
        ui.label(format!(
            "Pulse rate   {} / {:.1} / {} BPM",
            tempo(m.bpm / 2.0),
            m.bpm,
            tempo(m.bpm * 2.0)
        ));
        if m.confident() {
            let support = |n: usize, allowed| {
                if allowed {
                    format!("{}%", m.percent(n))
                } else {
                    "—".to_owned()
                }
            };
            ui.small(format!(
                "Half {}   Current {}   Double {}  ·  {}/{} active pairs",
                support(m.half, m.bpm >= 120.0 / 1.1),
                support(m.current, true),
                support(m.double, m.bpm <= 120.0),
                m.active,
                m.valid
            ));
        } else if m.valid > 0 {
            ui.small(format!("{}/{} active pairs", m.active, m.valid));
        }
        ui.small(rate_verdict(&m));
    } else if view.count < 2 {
        ui.small("Pulse rate needs at least 3 markers.");
    } else {
        ui.small("Pulse rate needs steady marker spacing.");
    }
    let bar = view.bar;
    if bar.beat != 0 {
        ui.small(format!(
            "Strongest accent on A beat {} in {} of {} groups",
            bar.beat, bar.support, bar.cycles
        ));
    } else if bar.counts != [0; 4] {
        let [a, b, c, d] = bar.counts;
        ui.small(format!(
            "Bass hits on A beats 1–4 in four groups\n{a} / {b} / {c} / {d}"
        ));
    }
    ui.small("Bass can fall offbeat or follow subdivisions. Check the pulse and beat one by ear.");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tones: bool) -> (Arc<Decoded>, Vec<Beat>) {
        let rate = 8000;
        let beats: Vec<_> = (0..41)
            .map(|i| Beat {
                index: i,
                beat: (i % 4 + 1) as u8,
                bpm: 120.0,
                time: 0.25 + i as f64 * 0.5,
            })
            .collect();
        let frames = 23 * rate;
        let mut samples = vec![0.0; 2 * frames];
        if tones {
            for b in &beats {
                let at = (b.time * rate as f64) as usize;
                for j in 0..rate / 20 {
                    samples[2 * (at + j)] = (0.05 * j as f32).sin();
                }
            }
        }
        (
            Arc::new(Decoded {
                sr: rate as u32,
                samples,
                raw_frames: frames,
                damaged: 0,
                truncated: false,
            }),
            beats,
        )
    }

    #[test]
    fn pulse_panel_tracks_playhead_and_invalidates_edits_and_reloads() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("test");
        let (audio, mut beats) = fixture(true);
        let read =
            |audio: Option<&Arc<Decoded>>, beats: &[Beat], t| inspect(&ctx, id, audio, beats, t);
        let original = read(Some(&audio), &beats, 10.5).unwrap();
        assert_eq!(
            (original.count, original.here, original.summary.a),
            (16, 8, 16)
        );
        assert_eq!(original.offset_ms, 250.0);
        assert_eq!(original.meter.preferred(), Some(2));
        assert_eq!(original.meter.bpm, 120.0);
        assert_eq!(read(Some(&audio), &beats, 0.0).unwrap().here, 0);
        assert_eq!(read(Some(&audio), &beats, 20.25).unwrap().here, 15);
        assert_eq!(beats[0].time, 0.25);
        assert_eq!(Arc::strong_count(&audio), 1);
        for b in &mut beats {
            b.time -= 0.25;
        }
        assert_eq!(read(Some(&audio), &beats, 10.5).unwrap().summary.b, 16);
        for b in &mut beats {
            b.time += 0.25;
        }
        assert_eq!(read(Some(&audio), &beats, 10.5).unwrap().summary.a, 16);
        let (silence, _) = fixture(false);
        assert_eq!(
            read(Some(&silence), &beats, 10.5).unwrap().summary.active,
            0
        );
        assert_eq!(
            read(Some(&silence), &beats, 10.5)
                .unwrap()
                .meter
                .preferred(),
            None
        );
        assert!(read(None, &beats, 10.5).is_err());
        assert!(read(Some(&audio), &beats[..1], 0.0).is_err());
        assert!(read(Some(&audio), &beats, 22.0).is_err());
        // A nominal interval at the start has no complete pre-attack audio.
        let mut early = beats[..2].to_vec();
        early[0].time = 0.0;
        assert!(read(Some(&audio), &early, 0.0).is_err());
        assert!(ctx
            .data(|d| d.get_temp::<Cached>(id))
            .is_some_and(|cached| cached.summary.valid == 0));
        beats[20].time = beats[19].time;
        assert!(read(Some(&audio), &beats, 9.9).is_err());
    }

    #[test]
    fn bar_review_invalidates_on_label_only_edits() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("bar");
        let (mut audio, mut beats) = fixture(true);
        let samples = &mut Arc::get_mut(&mut audio).unwrap().samples;
        for b in beats.iter().step_by(4) {
            let frame = (b.time * 8000.0) as usize;
            for s in &mut samples[frame * 2..frame * 2 + 800] {
                *s *= 2.0;
            }
        }
        let read = |grid: &[Beat]| inspect(&ctx, id, Some(&audio), grid, 2.0).unwrap();
        let original = read(&beats);
        assert_eq!(original.bar.beat, 1);
        for b in &mut beats {
            b.beat = b.beat % 4 + 1;
        }
        let rotated = read(&beats);
        assert_eq!(rotated.bar.beat, 2);
        assert_eq!(rotated.meter, original.meter);
        beats[8].beat = 1;
        assert_eq!(read(&beats).bar, bar::Review::default());
    }

    #[test]
    fn pulse_attack_timing_follows_the_selected_interval_inside_one_cached_window() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("pulse-attack");
        let (mut audio, beats) = fixture(false);
        let samples = &mut Arc::get_mut(&mut audio).unwrap().samples;
        for (i, b) in beats.iter().enumerate() {
            if i == 3 {
                continue;
            }
            let delay = if i == 0 { 0.010 } else { -0.008 };
            let at = ((b.time + 0.25 + delay) * 8000.0) as usize;
            for j in 0..400 {
                samples[2 * (at + j)] = (0.05 * j as f32).sin();
            }
        }
        let read = |t| inspect(&ctx, id, Some(&audio), &beats, t).unwrap();
        let first = read(0.26);
        assert_eq!(first.offset_ms, 250.0);
        assert!((first.attack_ms.unwrap() - 260.0).abs() < 2.0);
        assert!((read(0.76).attack_ms.unwrap() - 242.0).abs() < 2.0);
        assert_eq!(read(0.26).attack_ms, first.attack_ms);
        assert!(read(1.76).attack_ms.is_none());
        assert_eq!(beats[0].time, 0.25);
    }

    #[test]
    fn rate_explanation_keeps_partial_and_conflicting_votes_inconclusive() {
        let mut m = meter::Summary {
            bpm: 120.0,
            valid: 3,
            active: 3,
            current: 3,
            ..Default::default()
        };
        assert_eq!(rate_verdict(&m), "Need 4 complete pairs");
        m.valid = 8;
        assert_eq!(rate_verdict(&m), "Need attacks in at least 4 pairs");
        m.active = 8;
        m.current = 0;
        assert_eq!(rate_verdict(&m), "No repeating attack pattern");
        m.current = 7;
        assert_eq!(rate_verdict(&m), "Only some pairs support a rate");
        assert_eq!(m.preferred(), None);
        m.half = 1;
        assert_eq!(rate_verdict(&m), "Pairs support different rates");
        assert_eq!(m.preferred(), None);
        m.half = 8;
        m.current = 0;
        assert_eq!(rate_verdict(&m), "Attacks repeat at half rate");
        m.half = 0;
        m.double = 8;
        assert_eq!(rate_verdict(&m), "Attacks repeat at double rate");
    }

    #[test]
    fn pulse_panel_renders_both_labels_and_withholds_silent_scores() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(312.0, 350.0));
        for tones in [true, false] {
            let (audio, beats) = fixture(tones);
            let view = inspect(&ctx, egui::Id::new("test"), Some(&audio), &beats, 10.5).unwrap();
            let frame = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(282.0);
                        evidence(ui, &view);
                    });
                },
            );
            let shown = |label: &str| {
                frame.shapes.iter().any(|s| {
                    matches!(&s.shape,
                        egui::Shape::Text(t) if t.galley.text() == label
                            && screen.intersect(s.clip_rect).contains_rect(t.visual_bounding_rect()))
                })
            };
            for label in [
                "A   Current grid",
                "B   Half-beat later",
                "+250 ms",
                view.summary.verdict(),
                "Pulse rate   60.0 / 120.0 / 240.0 BPM",
                if tones {
                    "Attacks repeat at the current rate"
                } else {
                    "Need attacks in at least 4 pairs"
                },
            ] {
                assert!(shown(label), "Missing or clipped label {label}");
            }
            assert_eq!(shown("0/8 active pairs"), !tones);
            assert_eq!(shown("100%"), tones);
            assert_eq!(shown("0%"), tones);
        }
    }
}
