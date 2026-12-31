//! Plan Mix Order (#85): order a playlist so that neighbouring tracks mix well, using Track
//! Suggestion's tempo, key and sound evidence for each transition. The playlist's first
//! track stays the opener. The result is saved as a new playlist; the original is never
//! reordered.
use crate::app::App;
use crate::model::NodeKind;
use crate::ui_kit::WorkspaceWindow as _;
use eframe::egui;

/// Playlists longer than this are not planned (the pair scores grow with the square).
pub const MAX_TRACKS: usize = 600;

/// Order `n` items as an open path from item 0 that maximises the summed `score` of
/// neighbours. `score` must be symmetric. Greedy nearest neighbour, then 2-opt.
pub fn order(n: usize, score: &[Vec<f64>]) -> Vec<usize> {
    if n <= 2 {
        return (0..n).collect();
    }
    let mut used = vec![false; n];
    let mut path = vec![0];
    used[0] = true;
    while path.len() < n {
        let last = *path.last().unwrap();
        let next = (0..n)
            .filter(|j| !used[*j])
            .max_by(|a, b| score[last][*a].total_cmp(&score[last][*b]).then(b.cmp(a)))
            .unwrap();
        used[next] = true;
        path.push(next);
    }
    // 2-opt on an open path with a fixed start: reverse path[i..=j]. Only the edges
    // (i-1, i) and (j, j+1) change; a reversal that reaches the end drops its second edge.
    let mut improved = true;
    let mut passes = 0;
    while improved && passes < 50 {
        improved = false;
        passes += 1;
        for i in 1..n - 1 {
            for j in i + 1..n {
                let (a, b, c) = (path[i - 1], path[i], path[j]);
                let d = path.get(j + 1).copied();
                let before = score[a][b] + d.map_or(0.0, |d| score[c][d]);
                let after = score[a][c] + d.map_or(0.0, |d| score[b][d]);
                if after > before + 1e-9 {
                    path[i..=j].reverse();
                    improved = true;
                }
            }
        }
    }
    path
}

pub fn total(path: &[usize], score: &[Vec<f64>]) -> f64 {
    path.windows(2).map(|w| score[w[0]][w[1]]).sum()
}

pub struct Plan {
    pub playlist: i64,
    pub name: String,
    pub tracks: Vec<i64>,
    /// Score of each transition, from track i to i+1.
    pub scores: Vec<f64>,
    pub before: f64,
    pub after: f64,
}

/// Plan the order of a playlist's tracks.
pub fn plan(app: &App, playlist: i64) -> Result<Plan, String> {
    let node = app
        .node(playlist)
        .ok_or("The playlist is no longer in the library.")?;
    if node.kind == NodeKind::Folder {
        return Err("Choose a playlist, not a folder.".into());
    }
    let ids: Vec<i64> = app
        .target_tracks(playlist)
        .into_iter()
        .filter(|id| app.track(*id).is_some())
        .collect();
    if ids.len() < 3 {
        return Err("The playlist needs at least three tracks.".into());
    }
    if ids.len() > MAX_TRACKS {
        return Err(format!(
            "Plan Mix Order works on playlists of up to {MAX_TRACKS} tracks."
        ));
    }
    let n = ids.len();
    let mut score = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in i + 1..n {
            let s =
                (app.transition_score(ids[i], ids[j]) + app.transition_score(ids[j], ids[i])) / 2.0;
            score[i][j] = s;
            score[j][i] = s;
        }
    }
    let identity: Vec<usize> = (0..n).collect();
    let path = order(n, &score);
    Ok(Plan {
        playlist,
        name: node.name.clone(),
        scores: path.windows(2).map(|w| score[w[0]][w[1]]).collect(),
        before: total(&identity, &score),
        after: total(&path, &score),
        tracks: path.into_iter().map(|i| ids[i]).collect(),
    })
}

fn describe(app: &App, a: i64, b: i64) -> String {
    let (Some(ta), Some(tb)) = (app.track(a), app.track(b)) else {
        return String::new();
    };
    let (tempo, key) = App::transition_parts(ta, tb);
    let mut parts = Vec::new();
    if let Some((diff, factor)) = tempo {
        let ratio = if factor == 2.0 {
            " (half time)"
        } else if factor == 0.5 {
            " (double time)"
        } else {
            ""
        };
        parts.push(format!("tempo {diff:.1}%{ratio}"));
    }
    if let Some(k) = key {
        let alnum = app.prefs.key_alnum;
        let move_ = match k {
            0 => "same key".to_string(),
            1 => "key ±1".to_string(),
            k => format!("key {k} steps"),
        };
        parts.push(format!(
            "{move_} ({} → {})",
            crate::model::key_name(ta.key, alnum),
            crate::model::key_name(tb.key, alnum)
        ));
    }
    parts.join(", ")
}

pub fn open(app: &mut App, playlist: i64) {
    match plan(app, playlist) {
        Ok(p) => app.ext.mix_plan = Some(p),
        Err(e) => app.toast_err(e),
    }
}

fn save(app: &mut App, p: &Plan) -> bool {
    let parent = app.node(p.playlist).map(|n| n.parent).unwrap_or(0);
    let taken: Vec<String> = app
        .nodes
        .iter()
        .filter(|n| n.parent == parent)
        .map(|n| n.name.clone())
        .collect();
    let name = crate::library_ext::unique_name(&format!("{} (planned)", p.name), &taken);
    if app.save_new_playlist(parent, &name, &p.tracks).is_none() {
        return false;
    }
    app.toast(format!("Saved \"{name}\"."));
    true
}

/// The plan's preview window.
pub fn window(app: &mut App, ctx: &egui::Context) {
    let Some(p) = app.ext.mix_plan.take() else {
        return;
    };
    let mut open = true;
    let mut keep = true;
    crate::ui_kit::dialog(ctx, format!("Plan Mix Order · {}", p.name)).open(&mut open).resizable(true).default_size([620.0, 520.0]).scroll([true, true]).show_workspace(ctx, "plan_mix", |ui| {
        crate::ui_kit::apply_style(ui);
        let n = p.tracks.len().saturating_sub(1).max(1) as f64;
        ui.label(format!(
            "The opener stays first. Average transition score {:.0}% (current order {:.0}%), from tempo, key and sound.",
            p.after / n * 100.0,
            p.before / n * 100.0
        ));
        ui.add_space(4.0);
        crate::ui_dialogs::dialog_list(ui, 1).hscroll(true).show(ui, |ui| {
            egui::Grid::new("mix_plan").striped(true).num_columns(4).show(ui, |ui| {
                for (i, id) in p.tracks.iter().enumerate() {
                    let t = app.track(*id);
                    ui.label(format!("{}", i + 1));
                    ui.label(t.map(|t| format!("{} — {}", t.artist, t.display_title())).unwrap_or_default());
                    ui.label(t.map(|t| format!("{:.1} · {}", t.bpm, crate::model::key_name(t.key, app.prefs.key_alnum))).unwrap_or_default());
                    let into = if i == 0 { String::new() } else { format!("{:.0}% · {}", p.scores[i - 1] * 100.0, describe(app, p.tracks[i - 1], *id)) };
                    ui.weak(into);
                    ui.end_row();
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Save as New Playlist").clicked() {
                keep = !save(app, &p);
            }
            if ui.button("Cancel").clicked() {
                keep = false;
            }
        });
    });
    if open && keep {
        app.ext.mix_plan = Some(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(n: usize, f: impl Fn(usize, usize) -> f64) -> Vec<Vec<f64>> {
        (0..n)
            .map(|i| {
                (0..n)
                    .map(|j| if i == j { 0.0 } else { f(i.min(j), i.max(j)) })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn keeps_the_opener_and_visits_every_track_once() {
        let s = sym(7, |i, j| {
            1.0 / (1.0 + (i as f64 * 3.0 % 7.0 - j as f64 * 3.0 % 7.0).abs())
        });
        let p = order(7, &s);
        assert_eq!(p[0], 0);
        let mut sorted = p.clone();
        sorted.sort();
        assert_eq!(sorted, (0..7).collect::<Vec<_>>());
    }

    #[test]
    fn finds_the_chain_hidden_in_a_shuffled_list() {
        // Items lie on a line; the best open path from item 0 walks it in order.
        let pos: [f64; 8] = [0.0, 5.0, 2.0, 7.0, 1.0, 4.0, 6.0, 3.0];
        let s = sym(8, |i, j| 1.0 - (pos[i] - pos[j]).abs() / 10.0);
        let p = order(8, &s);
        let walked: Vec<f64> = p.iter().map(|i| pos[*i]).collect();
        assert_eq!(walked, vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]);
        assert!(total(&p, &s) >= total(&(0..8).collect::<Vec<_>>(), &s));
    }

    #[test]
    fn small_lists_are_unchanged() {
        assert_eq!(order(2, &sym(2, |_, _| 1.0)), vec![0, 1]);
        assert!(order(0, &[]).is_empty());
    }
}
