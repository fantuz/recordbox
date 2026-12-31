//! Windows: Preferences, track Property editor, intelligent playlist editor, export to device,
//! confirmations.

use crate::app::lookup_query::{
    catalog_query, review_query, LookupChoice, LookupCounts, LookupOrigin, LookupQuery, SkipLookup,
};
use crate::app::*;
use crate::model::*;
use crate::onetagger::{InstalledServices, Provider};
use crate::ui_kit::WorkspaceWindow as _;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
mod file_inspection;
mod grid_review;
use grid_review::GridReview;

#[derive(Default)]
pub(crate) struct QueryReview {
    approved: HashMap<i64, LookupChoice>,
    drafts: HashMap<i64, (String, String)>,
    files: file_inspection::FileInspection,
    grids: GridReview,
    submitted: bool,
    reanalyze_audio: bool,
}

impl QueryReview {
    fn counts(&self, app: &App, ids: &[i64], providers: &[Provider]) -> LookupCounts {
        let mut counts = LookupCounts::default();
        for id in ids {
            counts.record(&review_query(
                app.track(*id),
                providers,
                app.match_tags(*id),
                self.approved.get(id),
            ));
        }
        counts
    }
}

use crate::smart::*;
use crate::theme::*;
use crate::ui_kit::{self as kit, btn};
use egui::{vec2, Context, RichText, Ui};

pub fn library_dialogs(app: &mut App, ctx: &Context) {
    crate::ui_prefs::extra_windows(app, ctx);
    crate::ui_sync::show(app, ctx);
    match_lookup_window(app, ctx);
    crate::ui_file_ratings::show(app, ctx);
    info_window(app, ctx);
    smart_window(app, ctx);
    export_window(app, ctx);
    confirm_windows(app, ctx);
}

pub(crate) enum MatchLookupDialog {
    Selection {
        ids: Vec<i64>,
        analyze_audio: bool,
        providers: Vec<Provider>,
        review: Box<QueryReview>,
    },
    TooMany(usize),
    Progress,
}

impl MatchLookupDialog {
    fn for_selection(ids: &[i64]) -> Self {
        match ids.len() {
            0 => Self::Progress,
            n if n > MATCH_LOOKUP_LIMIT => Self::TooMany(n),
            _ => Self::Selection {
                ids: {
                    let mut seen = HashSet::new();
                    ids.iter().copied().filter(|id| seen.insert(*id)).collect()
                },
                analyze_audio: false,
                providers: vec![Provider::MusicBrainz],
                review: Box::default(),
            },
        }
    }

    fn can_start(&self, cli_selected: bool, running: bool) -> bool {
        cli_selected
            && !running
            && matches!(self, Self::Selection { providers, .. } if !providers.is_empty())
    }
}

pub fn open_match_lookup(app: &mut App, ids: &[i64]) {
    if app.match_enrichment_running() {
        // Keep the open selection and its file inspection when invoked again.
        if app.dialogs.match_lookup.is_none() {
            app.dialogs.match_lookup = Some(MatchLookupDialog::Progress);
        }
    } else if !matches!(&app.dialogs.match_lookup, Some(MatchLookupDialog::Selection { ids: current, .. }) if current == ids)
    {
        app.dialogs.match_lookup = Some(MatchLookupDialog::for_selection(ids));
    }
}

#[derive(Default)]
pub(crate) enum LookupServices {
    #[default]
    Unselected,
    Checking(std::sync::mpsc::Receiver<Result<InstalledServices, String>>),
    Ready(InstalledServices),
    Failed(String),
}

impl LookupServices {
    fn check(path: std::path::PathBuf, ctx: &Context) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        match std::thread::Builder::new()
            .name("onetagger-providers".into())
            .spawn(move || {
                let _ = tx.send(crate::onetagger::discover(&path).map_err(|e| e.to_string()));
                ctx.request_repaint_of(viewport);
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }) {
            Ok(_) => Self::Checking(rx),
            Err(e) => Self::Failed(e.to_string()),
        }
    }

    fn poll(&mut self) {
        if let Self::Checking(rx) = self {
            *self = match rx.try_recv() {
                Ok(Ok(rows)) => Self::Ready(rows),
                Ok(Err(msg)) => Self::Failed(msg),
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(_) => Self::Failed("The provider check stopped.".into()),
            };
        }
    }

    fn unavailable(&self, provider: Provider) -> Option<&'static str> {
        if let Self::Ready(rows) = self {
            match rows.providers.iter().find(|(p, _)| *p == provider) {
                Some((_, true)) => None,
                Some((_, false)) => provider
                    .setup_hint()
                    .or(Some("This provider still needs configuration.")),
                None => Some("The selected OneTagger CLI does not include this provider."),
            }
        } else {
            None
        }
    }

    pub(crate) fn lookup_delay(&self, provider: Provider) -> Duration {
        match self {
            Self::Ready(services) => services.lookup_delay(provider),
            _ => Duration::ZERO,
        }
    }
}

/// Let the list grow with the window while reserving space for the controls
/// below it. Keep two rows usable even if the surrounding window must scroll
/// because its explanatory text has wrapped onto additional lines.
pub(crate) fn dialog_list(ui: &Ui, footer_rows: u8) -> egui::ScrollArea {
    let row = ui.spacing().interact_size.y.max(24.0) + ui.spacing().item_spacing.y;
    let footer = f32::from(footer_rows) * row + 8.0;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .min_scrolled_height(2.0 * row)
        .max_height((ui.available_height() - footer).max(2.0 * row))
}

fn show_lookup_window(
    ctx: &Context,
    open: &mut bool,
    selection: bool,
    running: bool,
    contents: impl FnOnce(&mut Ui) -> Option<(&'static str, bool)>,
) -> (bool, bool, bool) {
    let bounds = ctx.input(|i| {
        let screen = i.screen_rect();
        let size = i
            .viewport()
            .inner_rect
            .filter(|r| r.is_positive())
            .map_or(screen.size(), |native| native.size().min(screen.size()));
        egui::Rect::from_min_size(screen.min, size)
    });
    // Window's resize limits apply to its body. Account for the kit frame around
    // the body and the independently padded title bar on every viewport resize.
    let frame = kit::dialog_frame(ctx);
    let title_height = ctx
        .fonts(|fonts| fonts.row_height(&kit::inter_bold(13.0)))
        .max(ctx.style().spacing.interact_size.y);
    let chrome = frame.total_margin().sum()
        + vec2(
            0.0,
            title_height + frame.inner_margin.sum().y + frame.stroke.width,
        );
    let max = (bounds.size() - chrome - vec2(2.0, 2.0)).max(vec2(1.0, 1.0));
    kit::dialog(ctx, "Related track metadata")
        .id(egui::Id::new("onetagger_track_review"))
        .open(open)
        .resizable(true)
        .constrain_to(bounds)
        .min_size(max.min(vec2(280.0, 160.0)))
        .max_size(max)
        .default_size(max.min(vec2(860.0, 580.0)))
        .show(ctx, |ui| {
            kit::apply_style(ui);
            let buttons = |ui: &mut Ui, primary: Option<(&str, bool)>| {
                ui.horizontal_wrapped(|ui| {
                    let start = primary.is_some_and(|(label, enabled)| {
                        ui.add_enabled(enabled, btn(label)).clicked()
                    });
                    let cancel = (selection || running)
                        && ui.add_enabled(running, btn("Cancel lookup")).clicked();
                    let close = ui.add(btn("Close")).clicked();
                    (start, cancel, close)
                })
            };
            // A wrapped action row needs its actual height before the scrolling
            // body claims the remaining space. The measuring widgets are inert.
            let mut measure = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("measure_lookup_footer")
                    .invisible(),
            );
            let footer = buttons(
                &mut measure,
                selection.then_some(("Look up and analyze", false)),
            )
            .response
            .rect
            .height();
            let body = (ui.available_height() - footer - ui.spacing().item_spacing.y).max(1.0);
            let primary = egui::ScrollArea::both()
                .auto_shrink(false)
                .max_height(body)
                .min_scrolled_height(1.0)
                .min_scrolled_width(1.0)
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    contents(ui)
                })
                .inner;
            buttons(ui, primary).inner
        })
        .and_then(|response| response.inner)
        .unwrap_or_default()
}

fn lookup_review(
    app: &App,
    ui: &mut Ui,
    ids: &[i64],
    providers: &[Provider],
    mut review: Option<&mut QueryReview>,
) {
    if ids.is_empty() {
        return;
    }
    ui.separator();
    ui.strong("Track review");
    if let Some(review) = review.as_deref_mut() {
        if matches!(review.grids, GridReview::Unchecked) {
            review.grids.check(&app.db, ids, ui.ctx());
        }
        review.grids.poll();
        if ui
            .add_enabled(
                !matches!(review.grids, GridReview::Reading(_)),
                btn("Check saved beat grids"),
            )
            .on_hover_text("Read the selected tracks’ saved beat-grid anchors in this library.")
            .clicked()
        {
            review.grids.check(&app.db, ids, ui.ctx());
        }
        if let GridReview::Checked(result) = &review.grids {
            match result {
                Ok(missing) => {
                    ui.label(format!(
                        "{} of {} selected tracks have a readable saved grid with anchors.",
                        ids.len() - missing.len(),
                        ids.len()
                    ));
                }
                Err(e) => {
                    ui.label(format!("Could not read saved beat grids. {e}"));
                }
            }
        }
        if !providers.is_empty() {
            let counts = review.counts(app, ids, providers);
            ui.label(counts.summary());
            if counts.suggestions > 0 {
                ui.collapsing(
                    format!("Review {} suggested artist/title pairs", counts.suggestions),
                    |ui| {
                        let mut suggestions = Vec::new();
                        for id in ids {
                            let Some(track) = app.track(*id) else {
                                continue;
                            };
                            if let Err(SkipLookup::Suggestion(query)) = review_query(
                                Some(track),
                                providers,
                                app.match_tags(*id),
                                review.approved.get(id),
                            ) {
                                ui.label(format!("{} · {}", query.artist, query.title));
                                suggestions.push((*id, LookupChoice::new(track, query)));
                            }
                        }
                        if ui
                            .add_enabled(
                                !app.match_enrichment_running(),
                                egui::Button::new("Use all pairs listed above"),
                            )
                            .clicked()
                        {
                            review.approved.extend(suggestions);
                        }
                        ui.weak("Open a track below to choose or edit a single pair.");
                    },
                );
            }
        }
    }
    for &id in ids {
        let Some(track) = app.track(id) else { continue };
        let evidence = app.match_tags(id);
        let lookup_title = edition_title(&track.title, &track.mix_name);
        let title = if lookup_title.is_empty() {
            track.display_title()
        } else {
            lookup_title
        };
        let name = if track.artist.trim().is_empty() {
            title
        } else {
            format!("{} · {title}", track.artist)
        };
        // CollapsingHeader normally extends its title on one line and also expands
        // its entire body to that width. Preserve the entire artist and edition.
        let width =
            (ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x).max(1.0);
        let name = egui::WidgetText::from(name).into_galley(
            ui,
            Some(egui::TextWrapMode::Wrap),
            width,
            egui::TextStyle::Button,
        );
        egui::CollapsingHeader::new(name).id_salt(("match_track", id))
            .default_open(ids.len() == 1).show(ui, |ui| {
                if let Some(review) = review.as_deref_mut() {
                    ui.add_enabled_ui(!app.match_enrichment_running(), |ui| {
                        review.files.row(ui, track, &mut review.approved);
                        let current = review.approved.get(&id).filter(|c| c.applies(track));
                        match review_query(Some(track), providers, evidence, current) {
                            Ok(query) => {
                                ui.label(format!("Catalog query · {} · {}", query.artist, query.title));
                                if current.is_some() && ui.small_button("Clear lookup choice").clicked() { review.approved.remove(&id); }
                            }
                            Err(SkipLookup::Suggestion(query)) => {
                                let origin = if query.origin == LookupOrigin::Filename { "Filename" } else { "Combined Track Title" };
                                ui.label(format!("{origin} suggests Artist ‘{}’ and Track Title ‘{}’.", query.artist, query.title));
                                if ui.small_button("Use this artist and title").clicked() {
                                    review.approved.insert(id, LookupChoice::new(track, query));
                                }
                            }
                            Err(SkipLookup::Fields(reason)) => {
                                ui.label(reason);
                                if current.is_some() && ui.small_button("Clear lookup choice").clicked() { review.approved.remove(&id); }
                                ui.weak("Read the file tags, try audio recognition, or edit the track’s Artist and Track Title in Property.");
                            }
                            Err(SkipLookup::Conflict) => {
                                ui.label("This choice differs from the saved recording. Clear the choice to use the saved identity, or correct Artist and Track Title in Property.");
                                if ui.small_button("Clear lookup choice").clicked() { review.approved.remove(&id); }
                            }
                            Err(SkipLookup::Cached) => { ui.label("Evidence already saved for every selected service."); }
                            Err(SkipLookup::Removed) => {}
                        }
                        ui.collapsing("Edit lookup artist and full title", |ui| {
                            let (artist, title) = review.drafts.entry(id).or_insert_with(|| {
                                review.approved.get(&id).filter(|choice| choice.applies(track)).map(|choice| choice.query.clone())
                                    .or_else(|| catalog_query(track).ok()).map(|query| (query.artist, query.title))
                                    .unwrap_or_else(|| (track.artist.clone(), edition_title(&track.title, &track.mix_name)))
                            });
                            ui.label("Artist");
                            ui.text_edit_singleline(artist);
                            ui.label("Full title including remix or edition");
                            ui.text_edit_singleline(title);
                            let proposed = LookupQuery::new(artist, title, "", LookupOrigin::Manual);
                            if ui.add_enabled(proposed.is_some(), btn("Use for this lookup")).clicked() {
                                if let Some(query) = proposed { review.approved.insert(id, LookupChoice::new(track, query)); }
                            }
                        });
                    });
                    let bpm = if track.bpm.is_finite() && track.bpm > 0.0 { format!("{:.2}", track.bpm) } else { "missing".into() };
                    let key = if (0..24).contains(&track.key) { track.key_label(false) }
                        else if !track.key_text.trim().is_empty() { format!("{} (unrecognized)", track.key_text.trim()) }
                        else { "missing".into() };
                    let grid = review.grids.status(id);
                    ui.label(format!("Local preparation · BPM {bpm} · Key {key} · Beat grid {grid}"));
                }
                if let Some((query, outcomes)) = app.last_track_lookup(track) {
                    ui.strong("Most recent catalog lookup");
                    ui.label(format!("{} · {}", query.artist, query.title));
                    for (provider, outcome) in outcomes { ui.label(format!("{} · {outcome}", provider.name())); }
                }
                let local = |ui: &mut Ui| {
                    ui.strong("In your library");
                    for (field, value) in [("Artist", &track.artist), ("Track Title", &track.title)] {
                        ui.label(format!("{field} · {}", if value.trim().is_empty() { "(empty)" } else { value }));
                    }
                    for (field, value) in [("Mix", &track.mix_name), ("Genre", &track.genre), ("Label", &track.label)] {
                        if !value.trim().is_empty() { ui.label(format!("{field} · {value}")); }
                    }
                    if track.mix_name.is_empty() && track.genre.is_empty() && track.label.is_empty() {
                        ui.weak("No mix, genre or label saved.");
                    }
                };
                let sources = |ui: &mut Ui| {
                    ui.strong("Saved lookup evidence");
                    if evidence.is_empty() { ui.weak("No evidence saved for this track."); }
                    for hit in evidence {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(url) = hit.source_url() { ui.hyperlink_to(&hit.provider, url); }
                            else { ui.label(&hit.provider); }
                            if !hit.track_position.is_empty() { ui.label(format!("Position {}", hit.track_position)); }
                        });
                        if hit.has_verified_identity() {
                            ui.label(format!("Matched recording · {} · {}", hit.matched_artist, hit.matched_title));
                            if hit.genres.is_empty() && hit.styles.is_empty() && hit.label.is_empty() {
                                ui.weak("This source identified the recording and supplied no genre, style or label.");
                            }
                        }
                        let scope = match hit.genre_scope.as_str() { "release" => "Release genre", "recording" => "Recording genre", _ => "Track genre" };
                        if !hit.genres.is_empty() { ui.label(format!("{scope} · {}", hit.genres.join(", "))); }
                        if !hit.styles.is_empty() {
                            let field = if hit.genre_scope == "release" { "Release style" } else { "Style" };
                            ui.label(format!("{field} · {}", hit.styles.join(", ")));
                        }
                        if !hit.label.is_empty() { ui.label(format!("Release label · {}", hit.label)); }
                    }
                };
                if ui.available_width() >= 560.0 {
                    ui.columns(2, |columns| { local(&mut columns[0]); sources(&mut columns[1]); });
                } else {
                    local(ui);
                    ui.add_space(4.0);
                    sources(ui);
                }
            });
    }
}

fn lookup_cli_setup(app: &mut App, ui: &mut Ui, review: &mut QueryReview, running: bool) {
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(
                !running && !review.files.running(),
                btn("Choose OneTagger CLI…"),
            )
            .clicked()
        {
            let picker = rfd::FileDialog::new().set_title("Choose the OneTagger CLI executable");
            #[cfg(windows)]
            let picker = picker.add_filter("Executable", &["exe"]);
            if let Some(path) = picker.pick_file() {
                if path.is_absolute() && path.is_file() {
                    if app.dialogs.onetagger_cli.as_ref() != Some(&path) {
                        review.files = Default::default();
                        review.approved.retain(|_, choice| {
                            !matches!(
                                choice.query.origin,
                                LookupOrigin::Embedded | LookupOrigin::Recognition
                            )
                        });
                    }
                    app.dialogs.lookup_services = LookupServices::check(path.clone(), ui.ctx());
                    app.dialogs.onetagger_cli = Some(path);
                } else {
                    app.toast("Select the installed OneTagger CLI executable.");
                }
            }
        }
        ui.hyperlink_to(
            "Get OneTagger 2.6.9 CLI",
            "https://github.com/fantuz/onetagger/releases/tag/v2.6.9",
        );
    });
    #[cfg(target_os = "macos")]
    if app.dialogs.onetagger_cli.is_none() {
        ui.weak("Extract the notarized CLI ZIP for your Mac, then select the onetagger-cli executable. Keep your Mac online for its first check.");
    }
    if let Some(path) = &app.dialogs.onetagger_cli {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        ui.label(format!("Selected executable · {name}"))
            .on_hover_text(path.display().to_string());
    }
    match &app.dialogs.lookup_services {
        LookupServices::Checking(_) => {
            ui.label("Checking installed lookup providers…");
        }
        LookupServices::Ready(rows) => {
            let n = rows
                .providers
                .iter()
                .filter(|(_, configured)| *configured)
                .count();
            ui.label(format!("{n} catalog choices configured in the selected CLI. Services confirm access during lookup."));
            let setup: Vec<_> = rows
                .providers
                .iter()
                .filter_map(|(provider, ready)| {
                    if *ready {
                        None
                    } else {
                        provider.setup_hint().map(|hint| (provider, hint))
                    }
                })
                .collect();
            if !setup.is_empty() {
                ui.collapsing("Set up additional catalog services", |ui| {
                    for (provider, hint) in setup {
                        ui.label(format!("{} · {hint}", provider.name()));
                    }
                });
            }
        }
        LookupServices::Failed(msg) => {
            ui.label(format!("Could not check available providers. {msg}"));
        }
        LookupServices::Unselected => {
            ui.label("Choose a OneTagger CLI to check its available providers.");
        }
    }
}

fn lookup_catalog_options(
    ui: &mut Ui,
    services: &LookupServices,
    providers: &mut Vec<Provider>,
    analyze_audio: &mut bool,
    reanalyze_audio: &mut bool,
    running: bool,
) {
    ui.strong("Catalog lookup");
    ui.label("Catalog services receive the approved artist and full mix title. Matching evidence is saved in this library.");
    ui.add_enabled_ui(!running, |ui| {
        let configured = match services {
            LookupServices::Ready(services) => Some(&services.providers),
            _ => None,
        };
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    configured.is_some(),
                    egui::Button::new("Select all configured services").small(),
                )
                .clicked()
            {
                if let Some(configured) = configured {
                    for provider in Provider::ALL {
                        if configured.contains(&(provider, true)) && !providers.contains(&provider)
                        {
                            providers.push(provider);
                        }
                    }
                }
            }
            if ui
                .add_enabled(
                    configured.is_some(),
                    egui::Button::new("Clear services").small(),
                )
                .clicked()
            {
                providers.clear();
            }
        });
        for provider in Provider::ALL {
            let mut selected = providers.contains(&provider);
            let label = match provider {
                Provider::MusicBrainz => "MusicBrainz · recording genres",
                Provider::Itunes => "Apple iTunes (US) · song genre",
                Provider::Deezer => "Deezer · release genres and label",
                Provider::ItunesGb => "Apple iTunes (UK) · song genre",
                Provider::Discogs => "Discogs · release genres, styles and label",
                Provider::Beatport => "Beatport · dance track genre, subgenre and release label",
                Provider::Jamendo => "Jamendo · independent releases and track genres",
                Provider::Spotify => "Spotify (US) · credited recording and release identity",
            };
            let reason = services.unavailable(provider);
            if reason.is_some() && selected {
                providers.retain(|p| *p != provider);
                selected = false;
            }
            if ui
                .add_enabled(reason.is_none(), egui::Checkbox::new(&mut selected, label))
                .on_disabled_hover_text(reason.unwrap_or_default())
                .changed()
            {
                if selected {
                    providers.push(provider);
                } else {
                    providers.retain(|p| *p != provider);
                }
            }
        }
        if providers.is_empty() {
            ui.label("Choose at least one service to look up tags.");
        } else {
            ui.label(
                "Saved results are reused. A paused service can be retried in another lookup.",
            );
        }
        if providers.contains(&Provider::Itunes) && providers.contains(&Provider::ItunesGb) {
            ui.weak(
                "Apple US and UK share a request limit. Select one storefront for a quicker pass.",
            );
        }
        ui.checkbox(
            analyze_audio,
            "Also analyze tracks that are not yet analyzed",
        )
        .on_hover_text(
            "Queues local analysis using your current settings alongside catalog lookup.",
        );
        if *analyze_audio {
            ui.checkbox(reanalyze_audio, "Include tracks that already have analysis")
                .on_hover_text(
                    "Re-analyzes tracks using your current settings and respects Analysis Lock.",
                );
        }
    });
}

fn lookup_option_columns(ui: &mut Ui, catalog: impl FnOnce(&mut Ui), file: impl FnOnce(&mut Ui)) {
    if ui.available_width() >= 700.0 {
        ui.columns(2, |columns| {
            catalog(&mut columns[0]);
            file(&mut columns[1]);
        });
    } else {
        catalog(ui);
        ui.separator();
        file(ui);
    }
}

fn match_lookup_window(app: &mut App, ctx: &Context) {
    let Some(mut dialog) = app.dialogs.match_lookup.take() else {
        return;
    };
    app.dialogs.lookup_services.poll();
    let mut open = true;
    let running = app.match_enrichment_running();
    let selection = matches!(&dialog, MatchLookupDialog::Selection { .. });
    let (start, cancel, close) = show_lookup_window(ctx, &mut open, selection, running, |ui| {
        match &mut dialog {
            MatchLookupDialog::Selection {
                ids,
                analyze_audio,
                providers,
                review,
            } => {
                let count = ids.len();
                let noun = if count == 1 { "track" } else { "tracks" };
                ui.label(format!("{count} selected {noun}"));
                lookup_cli_setup(app, ui, review, running);
                ui.separator();
                let QueryReview {
                    files,
                    reanalyze_audio,
                    ..
                } = review.as_mut();
                let catalog = |ui: &mut Ui| {
                    lookup_catalog_options(
                        ui,
                        &app.dialogs.lookup_services,
                        providers,
                        analyze_audio,
                        reanalyze_audio,
                        running,
                    );
                };
                let supported = matches!(&app.dialogs.lookup_services, LookupServices::Ready(services) if services.file_inspection);
                // Catalog workers own a snapshot of their approved queries. File inspection
                // can run alongside them and offer new evidence for the next lookup.
                lookup_option_columns(ui, catalog, |ui| {
                    files.controls(
                        app,
                        ui,
                        ids,
                        app.dialogs.onetagger_cli.as_deref(),
                        supported,
                    );
                });
                if running && review.files.running() {
                    ui.weak("The active lookup uses its approved queries. Inspection results can be used in a later lookup.");
                }
                review.approved.retain(|id, choice| {
                    app.track(*id)
                        .is_some_and(|t| review.files.retains_choice(t, choice))
                });
            }
            MatchLookupDialog::TooMany(n) => {
                ui.label(format!("{n} tracks selected. Choose up to {MATCH_LOOKUP_LIMIT} tracks for each lookup."));
            }
            MatchLookupDialog::Progress => {}
        }
        let status = app.match_enrichment_status();
        if !status.is_empty() {
            ui.separator();
            if matches!(&dialog, MatchLookupDialog::Progress)
                || matches!(&dialog, MatchLookupDialog::Selection { review, .. } if review.submitted)
            {
                ui.label(status);
            } else {
                ui.collapsing("Last lookup in this library", |ui| {
                    ui.label(status);
                });
            }
        }
        match &mut dialog {
            MatchLookupDialog::Selection {
                ids,
                providers,
                review,
                ..
            } => lookup_review(app, ui, ids, providers, Some(review)),
            MatchLookupDialog::Progress => {
                lookup_review(app, ui, app.match_review_ids(), &[], None)
            }
            MatchLookupDialog::TooMany(_) => {}
        }
        if let MatchLookupDialog::Selection {
            analyze_audio,
            review,
            ..
        } = &dialog
        {
            let label = if *analyze_audio {
                "Look up and analyze"
            } else {
                "Look up tags"
            };
            let cli_ready = app.dialogs.onetagger_cli.is_some()
                && !matches!(app.dialogs.lookup_services, LookupServices::Checking(_));
            // A user who inspects first can review the identities before sending queries.
            Some((
                label,
                dialog.can_start(cli_ready, running || review.files.running()),
            ))
        } else {
            None
        }
    });
    if cancel {
        app.cancel_match_enrichment();
    }
    if start {
        if let (
            MatchLookupDialog::Selection {
                ids,
                analyze_audio,
                providers,
                review,
            },
            Some(cli),
        ) = (&mut dialog, app.dialogs.onetagger_cli.clone())
        {
            app.queue_match_enrichment(ids, &cli, providers, &review.approved);
            if *analyze_audio {
                if review.reanalyze_audio {
                    app.reanalyze(ids);
                } else {
                    app.analyze(ids, false);
                }
            }
            review.submitted = true;
        }
    }
    if open && !close {
        app.dialogs.match_lookup = Some(dialog);
    }
}

#[cfg(test)]
mod match_lookup_dialog_tests {
    use super::*;

    #[test]
    fn resizing_a_long_list_leaves_its_actions_visible() {
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let mut heights = Vec::new();
        for size in [vec2(340.0, 220.0), vec2(960.0, 850.0), vec2(420.0, 320.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut height = 0.0;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                        ui.label("Review file ratings");
                        let rows = dialog_list(ui, 2)
                            .show(ui, |ui| ui.allocate_space(vec2(100.0, 2000.0)));
                        height = rows.inner_rect.height();
                        assert!(rows.content_size.y > height);
                        let apply = ui.add(btn("Apply")).rect;
                        let close = ui.add(btn("Close")).rect;
                        assert!(apply.top() >= rows.inner_rect.bottom());
                        let clip = ui.clip_rect().intersect(screen);
                        assert!(clip.contains_rect(apply) && clip.contains_rect(close));
                    });
                });
            });
            heights.push(height);
        }
        assert!(heights[0] < heights[2] && heights[2] < heights[1]);
        assert!(heights[1] > 520.0);
    }

    #[test]
    fn availability_distinguishes_missing_credentials_from_an_older_cli() {
        let services = LookupServices::Ready(InstalledServices {
            providers: vec![(Provider::MusicBrainz, true), (Provider::Discogs, false)],
            file_inspection: false,
            lookup_delays: Vec::new(),
        });
        assert!(services.unavailable(Provider::MusicBrainz).is_none());
        assert!(services
            .unavailable(Provider::Discogs)
            .unwrap()
            .contains("ONETAGGER_DISCOGS_TOKEN"));
        assert!(services
            .unavailable(Provider::ItunesGb)
            .unwrap()
            .contains("does not include"));
    }

    #[test]
    fn native_resize_keeps_the_scrollable_review_and_all_actions_inside_the_window() {
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let desktop = vec2(1920.0, 1080.0);
        // The active native viewport can resize before the next screen rect arrives.
        for size in [desktop, vec2(480.0, 620.0), vec2(310.0, 360.0)] {
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let mut output = Default::default();
            let mut edition = egui::Rect::NOTHING;
            let mut scroll_clip = egui::Rect::NOTHING;
            let mut catalog_heading = egui::Rect::NOTHING;
            let mut inspection_heading = egui::Rect::NOTHING;
            for _ in 0..4 {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, desktop)),
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .inner_rect = Some(bounds.translate(vec2(31.0, 53.0)));
                output = ctx.run(input, |ctx| {
                    show_lookup_window(ctx, &mut true, true, true, |ui| {
                        scroll_clip = ui.clip_rect();
                        lookup_option_columns(ui,
                            |ui| catalog_heading = ui.strong("Catalog lookup").rect,
                            |ui| inspection_heading = ui.strong("File inspection").rect,
                        );
                        ui.group(|ui| {
                            edition = ui.label("Lookup artist and full title · Meridian Kiln · Circuit Proof (Extended Copper Dub with Alternate Vocal and Instrumental Outro)").rect;
                        });
                        for _ in 0..80 { ui.label("Saved catalog evidence"); }
                        Some(("Look up and analyze", false))
                    });
                });
            }
            let window = ctx
                .memory(|m| m.area_rect(egui::Id::new("onetagger_track_review")))
                .unwrap();
            assert!(
                bounds.expand(1.0).contains_rect(window),
                "{bounds:?} {window:?}"
            );
            if size == desktop {
                assert!(window.width() > 850.0 && window.height() > 570.0);
                assert!(
                    (catalog_heading.top() - inspection_heading.top()).abs() < 1.0
                        && inspection_heading.left() > catalog_heading.left() + 200.0
                );
            } else {
                assert!(
                    edition.height() > 20.0 && scroll_clip.expand(1.0).contains_rect(edition),
                    "{edition:?} {scroll_clip:?}"
                );
                assert!(
                    (catalog_heading.left() - inspection_heading.left()).abs() < 1.0
                        && inspection_heading.top() > catalog_heading.bottom()
                );
            }
            for name in ["Look up and analyze", "Cancel lookup", "Close"] {
                let (button, clip) = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == name => {
                            Some((t.visual_bounding_rect(), shape.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing footer button {name}"));
                assert!(
                    window.contains_rect(button)
                        && clip.contains_rect(button)
                        && button.top() >= scroll_clip.bottom() - 2.0,
                    "{name}: {button:?} window {window:?} clip {clip:?} scroll {scroll_clip:?}"
                );
            }
        }
    }

    #[test]
    fn every_selection_starts_metadata_only_and_large_requests_are_never_truncated() {
        assert!(matches!(
            MatchLookupDialog::for_selection(&[]),
            MatchLookupDialog::Progress
        ));
        let ids: Vec<_> = (1..=MATCH_LOOKUP_LIMIT as i64).collect();
        let selection = MatchLookupDialog::for_selection(&ids);
        assert!(selection.can_start(true, false));
        assert!(!selection.can_start(false, false));
        assert!(!selection.can_start(true, true));
        assert!(
            matches!(selection, MatchLookupDialog::Selection { ids: saved, analyze_audio: false, providers, .. }
            if saved == ids && providers == [Provider::MusicBrainz])
        );
        let too_many = vec![0; MATCH_LOOKUP_LIMIT + 1];
        assert!(
            matches!(MatchLookupDialog::for_selection(&too_many), MatchLookupDialog::TooMany(n) if n == too_many.len())
        );
    }

    #[test]
    fn empty_services_never_start_and_each_new_request_has_its_own_opt_in() {
        let mut first = MatchLookupDialog::for_selection(&[1]);
        if let MatchLookupDialog::Selection { providers, .. } = &mut first {
            providers.clear();
        }
        assert!(!first.can_start(true, false));
        if let MatchLookupDialog::Selection { providers, .. } = &mut first {
            providers.extend([Provider::Deezer, Provider::Itunes]);
        }
        assert!(first.can_start(true, false));
        assert!(
            matches!(MatchLookupDialog::for_selection(&[2]), MatchLookupDialog::Selection { providers, .. }
            if providers == [Provider::MusicBrainz])
        );
        assert!(!MatchLookupDialog::Progress.can_start(true, false));
    }
}

fn info_window(app: &mut App, ctx: &Context) {
    let Some(mut t) = app.dialogs.info_track.clone() else {
        return;
    };
    // The track as it was when the window opened (for this track), so only fields edited here
    // are saved. One slot: switching the window to another track starts a new snapshot.
    let orig_id = egui::Id::new("prop_orig");
    let orig: Track = match ctx
        .data(|d| d.get_temp::<Track>(orig_id))
        .filter(|o| o.id == t.id)
    {
        Some(o) => o,
        None => {
            ctx.data_mut(|d| d.insert_temp(orig_id, t.clone()));
            t.clone()
        }
    };
    let mut open = true;
    let mut save = false;
    kit::dialog(ctx, "Property")
        .open(&mut open)
        .default_width(460.0)
        .default_height(580.0)
        .resizable(true)
        .scroll([true, true])
        .show_workspace(ctx, "property", |ui| {
            kit::apply_style(ui);
            egui::Grid::new("prop")
                .num_columns(2)
                .spacing(vec2(10.0, 5.0))
                .show(ui, |ui| {
                    let field = |ui: &mut Ui, label: &str, v: &mut String| {
                        ui.label(RichText::new(label).color(INFO_LBL));
                        ui.add(egui::TextEdit::singleline(v).desired_width(320.0));
                        ui.end_row();
                    };
                    field(ui, "Track Title", &mut t.title);
                    field(ui, "Artist", &mut t.artist);
                    field(ui, "Album", &mut t.album);
                    field(ui, "Album Artist", &mut t.album_artist);
                    field(ui, "Genre", &mut t.genre);
                    field(ui, "Label", &mut t.label);
                    field(ui, "Remixer", &mut t.remixer);
                    field(ui, "Original Artist", &mut t.original_artist);
                    field(ui, "Composer", &mut t.composer);
                    field(ui, "Lyricist", &mut t.lyricist);
                    field(ui, "Mix Name", &mut t.mix_name);
                    field(ui, "Grouping", &mut t.grouping);
                    field(ui, "Comments", &mut t.comment);
                    field(ui, "Message", &mut t.message);
                    field(ui, "Release Date", &mut t.release_date);
                    ui.label(RichText::new("Year / Track / Disc").color(INFO_LBL));
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut t.year).range(0..=9999));
                        ui.add(egui::DragValue::new(&mut t.track_no).range(0..=999));
                        ui.add(egui::DragValue::new(&mut t.disc_no).range(0..=99));
                    });
                    ui.end_row();
                    ui.label(RichText::new("Key").color(INFO_LBL));
                    let alnum = app.prefs.key_alnum;
                    kit::combo_plain("propkey")
                        .selected_text(if t.key < 0 {
                            "—".to_string()
                        } else {
                            key_name(t.key, alnum)
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut t.key, -1, "—");
                            for k in 0..24 {
                                ui.selectable_value(
                                    &mut t.key,
                                    k,
                                    format!("{} ({})", key_name(k, alnum), key_name(k, !alnum)),
                                );
                            }
                        });
                    ui.end_row();
                    ui.label(RichText::new("Rating").color(INFO_LBL));
                    ui.add(egui::Slider::new(&mut t.rating, 0..=5));
                    ui.end_row();
                    ui.label(RichText::new("Color").color(INFO_LBL));
                    kit::combo_plain("propcolor")
                        .selected_text(app.prefs.color_name(t.color))
                        .show_ui(ui, |ui| {
                            for i in 0..9u8 {
                                ui.selectable_value(&mut t.color, i, app.prefs.color_name(i));
                            }
                        });
                    ui.end_row();
                    ui.label(RichText::new("Location").color(INFO_LBL));
                    ui.label(RichText::new(&t.path).size(10.5).color(DIM));
                    ui.end_row();
                    ui.label(RichText::new("File").color(INFO_LBL));
                    ui.label(
                        RichText::new(format!(
                            "{} · {} kbps · {} Hz · {:.1} MB · {}",
                            t.file_type.to_uppercase(),
                            t.bitrate,
                            t.sample_rate,
                            t.file_size as f64 / 1e6,
                            fmt_time(t.duration, false)
                        ))
                        .size(10.5)
                        .color(DIM),
                    );
                    ui.end_row();
                });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Changes are saved in your library only; the audio file is not modified.",
                )
                .size(10.5)
                .color(DIM),
            );
            match kit::dialog_buttons(ui, &["OK", "Cancel"]) {
                Some(0) => save = true,
                Some(_) => app.dialogs.info_track = None,
                None => {}
            }
        });
    if save {
        let id = t.id;
        if let Some(cur) = app.track_mut(id) {
            // Apply only what was edited in this window onto the track as it is now (analysis
            // or a sync may have changed other fields meanwhile).
            macro_rules! take {
                ($($f:ident),*) => { $( if t.$f != orig.$f { cur.$f = t.$f.clone(); } )* };
            }
            take!(
                title,
                artist,
                album,
                album_artist,
                genre,
                label,
                remixer,
                original_artist,
                composer,
                lyricist,
                mix_name,
                grouping,
                comment,
                message,
                release_date,
                year,
                track_no,
                disc_no,
                rating,
                color
            );
            if t.key != orig.key {
                cur.set_key(t.key);
                cur.key_manual = t.key >= 0;
            }
        }
        app.save_track(id);
        app.dialogs.info_track = None;
        ctx.data_mut(|d| d.remove::<Track>(orig_id));
    } else if !open || app.dialogs.info_track.is_none() {
        app.dialogs.info_track = None;
        ctx.data_mut(|d| d.remove::<Track>(orig_id));
    } else {
        app.dialogs.info_track = Some(t);
    }
}

fn smart_window(app: &mut App, ctx: &Context) {
    let Some((id, parent, mut name, mut rule)) = app.dialogs.smart_edit.clone() else {
        return;
    };
    let mut open = true;
    let mut done: Option<bool> = None;
    let title = if id.is_some() {
        "Edit the Intelligent Playlist"
    } else {
        "Create New Intelligent Playlist"
    };
    kit::dialog(ctx, title)
        .open(&mut open)
        .default_width(640.0)
        .resizable(true)
        .scroll([true, true])
        .show_workspace(ctx, "playlist_editor", |ui| {
            kit::apply_style(ui);
            ui.horizontal(|ui| {
                ui.label("List Name");
                ui.add(egui::TextEdit::singleline(&mut name).desired_width(300.0));
            });
            ui.horizontal(|ui| {
                ui.label("Match the following condition:");
                kit::combo_plain("matchall")
                    .selected_text(if rule.match_all {
                        "Match all of the items"
                    } else {
                        "Match any of the items"
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut rule.match_all, true, "Match all of the items");
                        ui.selectable_value(&mut rule.match_all, false, "Match any of the items");
                    });
                ui.label("");
            });
            ui.separator();
            let mut remove = None;
            let alnum = app.prefs.key_alnum;
            let tags: Vec<MyTag> = app.mytags.clone();
            for (i, c) in rule.conditions.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    kit::combo_plain(("field", i))
                        .width(130.0)
                        .selected_text(c.field.label())
                        .show_ui(ui, |ui| {
                            for f in FIELDS {
                                if ui.selectable_label(c.field == f, f.label()).clicked() {
                                    c.field = f;
                                    let ops = Op::for_type(f.ftype());
                                    if !ops.contains(&c.op) {
                                        c.op = ops[0];
                                    }
                                    c.value.clear();
                                    c.value2.clear();
                                }
                            }
                        });
                    let ops = Op::for_type(c.field.ftype());
                    kit::combo_plain(("op", i))
                        .width(120.0)
                        .selected_text(c.op.label())
                        .show_ui(ui, |ui| {
                            for o in ops {
                                ui.selectable_value(&mut c.op, *o, o.label());
                            }
                        });
                    match c.field.ftype() {
                        FieldType::Key => {
                            let k = parse_key(&c.value);
                            kit::combo_plain(("kv", i))
                                .selected_text(if k < 0 {
                                    "—".to_string()
                                } else {
                                    key_name(k, alnum)
                                })
                                .show_ui(ui, |ui| {
                                    for k in 0..24 {
                                        if ui.selectable_label(false, key_name(k, alnum)).clicked()
                                        {
                                            c.value = key_name(k, false);
                                        }
                                    }
                                });
                        }
                        FieldType::Color => {
                            let v = c.value.parse::<usize>().unwrap_or(0).min(8);
                            kit::combo_plain(("cv", i))
                                .selected_text(app.prefs.color_name(v as u8))
                                .show_ui(ui, |ui| {
                                    for k in 0..9 {
                                        if ui
                                            .selectable_label(v == k, app.prefs.color_name(k as u8))
                                            .clicked()
                                        {
                                            c.value = k.to_string();
                                        }
                                    }
                                });
                        }
                        FieldType::Tag => {
                            let cur = c.value.parse::<i64>().unwrap_or(-1);
                            let label = tags
                                .iter()
                                .find(|t| t.id == cur)
                                .map(|t| t.name.clone())
                                .unwrap_or("—".into());
                            kit::combo_plain(("tv", i))
                                .selected_text(label)
                                .show_ui(ui, |ui| {
                                    for t in tags.iter().filter(|t| t.parent != 0) {
                                        if ui.selectable_label(cur == t.id, &t.name).clicked() {
                                            c.value = t.id.to_string();
                                        }
                                    }
                                });
                        }
                        FieldType::Rating => {
                            let mut v = c.value.parse::<i32>().unwrap_or(0);
                            if ui
                                .add(egui::DragValue::new(&mut v).range(0..=5).suffix(" ★"))
                                .changed()
                            {
                                c.value = v.to_string();
                            }
                            if c.op == Op::InRange {
                                ui.label("to");
                                let mut v2 = c.value2.parse::<i32>().unwrap_or(5);
                                if ui
                                    .add(egui::DragValue::new(&mut v2).range(0..=5).suffix(" ★"))
                                    .changed()
                                {
                                    c.value2 = v2.to_string();
                                }
                            }
                        }
                        _ => {
                            let hint = match c.field.ftype() {
                                FieldType::Date => "YYYY-MM-DD",
                                FieldType::Number if c.field == Field::Time => "mm:ss",
                                _ => "",
                            };
                            if matches!(c.op, Op::InLast | Op::NotInLast) {
                                ui.add(
                                    egui::TextEdit::singleline(&mut c.value).desired_width(50.0),
                                );
                                kit::combo_plain(("unit", i))
                                    .width(80.0)
                                    .selected_text(if c.months { "month(s)" } else { "day(s)" })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(&mut c.months, false, "day(s)");
                                        ui.selectable_value(&mut c.months, true, "month(s)");
                                    });
                            } else {
                                ui.add(
                                    egui::TextEdit::singleline(&mut c.value)
                                        .desired_width(140.0)
                                        .hint_text(hint),
                                );
                                if c.op == Op::InRange {
                                    ui.label("to");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut c.value2)
                                            .desired_width(120.0)
                                            .hint_text(hint),
                                    );
                                }
                            }
                        }
                    }
                    if ui.add(btn("−").small()).clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                rule.conditions.remove(i);
            }
            if ui.add(btn("+ Add condition").small()).clicked() {
                rule.conditions.push(Condition::default());
            }
            ui.separator();
            kit::checkbox_raw(ui, &mut rule.auto_update, "Update automatically");
            let n = app.smart_tracks(&rule).len();
            ui.label(RichText::new(format!("{n} track(s) match now")).color(DIM));
            match kit::dialog_buttons(ui, &["OK", "Cancel"]) {
                Some(0) => done = Some(true),
                Some(_) => done = Some(false),
                None => {}
            }
        });
    match done {
        Some(true) => {
            let nm = if name.trim().is_empty() {
                "Untitled Intelligent List".to_string()
            } else {
                name.trim().to_string()
            };
            match id {
                Some(id) => {
                    crate::db::logged(app.db.rename_node(id, &nm), "rename_node");
                    crate::db::logged(app.db.set_smart(id, &rule), "set_smart");
                }
                None => {
                    crate::db::logged(
                        app.db
                            .create_node(parent, &nm, NodeKind::Smart, Some(&rule)),
                        "create_node",
                    );
                }
            }
            app.reload_playlists();
            app.dialogs.smart_edit = None;
        }
        Some(false) => app.dialogs.smart_edit = None,
        None => {
            if open {
                app.dialogs.smart_edit = Some((id, parent, name, rule));
            } else {
                app.dialogs.smart_edit = None;
            }
        }
    }
}

fn export_destination(target: Option<&DeviceInfo>, has_selection: bool) -> Result<&str, &str> {
    let device = target.ok_or("Select a connected device.")?;
    if let Some(reason) = device.write_blocker.as_deref() {
        return Err(reason);
    }
    if !has_selection {
        return Err(
            "Choose a playlist here or select tracks in the library before opening USB export.",
        );
    }
    Ok(device.root.as_str())
}

fn export_device_label(device: &DeviceInfo) -> String {
    // Drive roots can have no file name, and two volumes can share a name.
    let name = if device.name.is_empty() || device.name == device.root {
        device.root.clone()
    } else {
        format!("{} · {}", device.name, device.root)
    };
    format!("{name} ({})", App::fs_label(&device.fs))
}

fn export_track_preview(ui: &mut Ui, app: &App) {
    let ids = &app.dialogs.export_tracks;
    let count = ids.len();
    let heading = if count == 1 {
        "1 selected track".to_owned()
    } else {
        format!("{count} selected tracks")
    };
    ui.label(
        RichText::new(heading)
            .font(kit::inter_bold(13.0))
            .color(WHITE),
    );
    let row = ui.text_style_height(&egui::TextStyle::Body);
    let height = (ui.available_height() - 160.0).max(2.0 * row);
    egui::ScrollArea::vertical()
        .id_salt("export_selected_tracks")
        .max_height(height)
        .min_scrolled_height(row)
        .show_rows(ui, row, count, |ui, visible| {
            for &id in &ids[visible] {
                let Some(track) = app.track(id) else {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Track {id} is no longer in the library."))
                                .color(CAUTION_TX),
                        )
                        .truncate(),
                    );
                    continue;
                };
                let mut title = track.display_title();
                if !track.artist.trim().is_empty() {
                    title.push_str(" · ");
                    title.push_str(&track.artist);
                }
                let label = if track.missing {
                    RichText::new(format!("Missing file · {title}")).color(CAUTION_TX)
                } else {
                    RichText::new(title)
                };
                ui.add(egui::Label::new(label).truncate())
                    .on_hover_text(track.path.as_str());
            }
        });
}

#[cfg(test)]
mod export_dialog_tests {
    use super::*;

    #[test]
    fn direct_track_export_needs_a_connected_writable_target_and_a_selection() {
        let mut drive = DeviceInfo {
            root: "E:\\".to_owned(),
            name: String::new(),
            fs: "folder".to_owned(),
            layout: Some(crate::export::usb::DeviceLayout::Empty),
            lib: None,
            write_blocker: None,
            total: None,
            free: None,
        };
        assert_eq!(export_device_label(&drive), "E:\\ (Folder)");
        assert!(export_destination(None, true).is_err());
        assert!(export_destination(Some(&drive), false).is_err());
        assert_eq!(export_destination(Some(&drive), true), Ok("E:\\"));
        drive.write_blocker = Some("Read-only catalog".to_owned());
        assert_eq!(
            export_destination(Some(&drive), true),
            Err("Read-only catalog")
        );

        drive.name = "Weekend".to_owned();
        let first = export_device_label(&drive);
        drive.root = "F:\\".to_owned();
        assert_ne!(export_device_label(&drive), first);
    }
}

fn export_window(app: &mut App, ctx: &Context) {
    // Device windows (Property, Sync Manager, import progress, confirmations): device_ext.rs.
    crate::device_ext::windows(app, ctx);
    if !app.dialogs.export_open {
        return;
    }
    let mut open = true;
    kit::dialog(ctx, "Export to device").open(&mut open).default_size([560.0, 540.0]).resizable(true).scroll([true, true]).show_workspace(ctx, "export_device", |ui| {
        kit::apply_style(ui);
        if let Some(job) = &app.export_job {
            let (d, t, txt) = job.last.clone();
            ui.label(RichText::new("Write to the device").font(kit::inter_bold(14.0)).color(WHITE));
            ui.label(kit::text("Exporting", 12.0).color(DIM2));
            ui.add(egui::ProgressBar::new(if t > 0 { d as f32 / t as f32 } else { 0.0 }).text(format!("{d} / {t}  ({} remaining)", t.saturating_sub(d))));
            ui.label(RichText::new(txt).size(11.0).color(DIM));
            if ui.add(btn("Stop")).clicked() {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            ui.ctx().request_repaint();
            return;
        }
        // What the last export did, until it is dismissed.
        if let Some(rep) = app.export_report.clone() {
            ui.label(RichText::new("Previous export complete").font(kit::inter_bold(14.0)).color(WHITE));
            ui.label(format!("{} track(s) copied to the device, {} already there updated. The device now has {} tracks and {} playlists.", rep.copied, rep.updated, rep.tracks_on_device, rep.playlists_on_device));
            if rep.removed_lists > 0 || rep.removed_tracks > 0 {
                ui.label(format!("Removed from the device: {} list(s), {} track(s).", rep.removed_lists, rep.removed_tracks));
            }
            if !rep.skipped.is_empty() {
                ui.label(RichText::new(format!("{} track(s) were not exported:", rep.skipped.len())).color(CAUTION_TX));
                // Leave room for the device and playlist controls below this report.
                let report_height = (ui.available_height() / 3.0).max(2.0 * ui.spacing().interact_size.y);
                egui::ScrollArea::vertical().id_salt("export_skipped").max_height(report_height).show(ui, |ui| {
                    for s in &rep.skipped {
                        ui.label(RichText::new(s).size(11.0));
                    }
                });
            }
            if ui.add(btn("OK")).clicked() {
                app.export_report = None;
            }
            ui.separator();
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Destination");
            let cur = app.dialogs.export_root.clone().unwrap_or_default();
            let label = app.devices.iter().find(|d| d.root == cur).map(export_device_label).unwrap_or("Select a device".into());
            kit::combo_plain("exdev").width(255.0).truncate().selected_text(label).show_ui(ui, |ui| {
                for d in &app.devices {
                    if ui.selectable_label(cur == d.root, export_device_label(d)).clicked() {
                        app.dialogs.export_root = Some(d.root.clone());
                    }
                }
            });
            if ui.add(btn("Refresh")).clicked() {
                app.scan_devices();
            }
            if ui.add(btn("Add drive or folder…")).on_hover_text("Remember this location in Devices. Choose the drive root containing PIONEER or a folder for a new classic export.").clicked() {
                if let Some(root) = crate::ui_browser::choose_export_folder(app) {
                    app.dialogs.export_root = Some(root);
                }
            }
        });
        if app.devices.is_empty() {
            ui.label(RichText::new("No device found. Connect a drive and refresh, or use Add drive or folder to choose its root and remember it in Devices.").color(CAUTION_TX));
        }
        let target = app.devices.iter().find(|d| Some(&d.root) == app.dialogs.export_root.as_ref());
        if let Some(d) = target {
            ui.label(format!("{} · {}", d.catalog_label(), d.root));
            if let (Some(f), Some(t)) = (d.free, d.total) {
                ui.label(RichText::new(format!("Available Space {:.1} GB of {:.1} GB", f as f64 / 1e9, t as f64 / 1e9)).size(11.0).color(DIM));
            }
            if d.fs == "apfs" {
                ui.label(RichText::new("This drive is formatted as APFS, which DJ players cannot read. Use FAT32 or exFAT.").color(CAUTION_TX));
            }
            if let Some(reason) = &d.write_blocker {
                ui.label(RichText::new(reason).color(CAUTION_TX));
            } else if d.layout == Some(crate::export::usb::DeviceLayout::Mixed) {
                ui.label(RichText::new("Only the classic catalog is updated. Existing shared audio, artwork, analysis and player settings are preserved. OneLibrary players use their own catalog.").size(11.0).color(CAUTION_TX));
            } else if d.lib.is_none() {
                ui.label("Export creates a classic Device Library in this folder.");
            }
            if let Some(l) = &d.lib {
                ui.label(RichText::new(format!("Classic catalog: {} tracks, {} playlists.", l.tracks.len(), l.nodes.iter().filter(|n| !n.folder).count())).size(11.0).color(DIM));
            }
        } else if app.dialogs.export_root.is_some() {
            ui.label(RichText::new("The selected device is no longer connected. Reconnect and refresh or select another destination.").color(CAUTION_TX));
        } else if !app.devices.is_empty() {
            ui.label(RichText::new("Select a destination above.").color(CAUTION_TX));
        }
        ui.separator();
        let direct = !app.dialogs.export_tracks.is_empty();
        if direct {
            export_track_preview(ui, app);
            ui.label("These tracks go directly to the device track list. No playlist is required.");
        }
        let mut options = |ui: &mut Ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Playlists").font(kit::inter_bold(13.0)).color(WHITE));
                if kit::radio_raw(ui, !app.device_ui.export_tracks_only, "Selected playlists with their folders").on_hover_text("The ticked playlists and folders are created on the device, with their tracks.").clicked() {
                    app.device_ui.export_tracks_only = false;
                }
                if kit::radio_raw(ui, app.device_ui.export_tracks_only, "Tracks only").on_hover_text("Only the tracks of the ticked playlists go to the device (its track list); no playlists are created or changed.").clicked() {
                    app.device_ui.export_tracks_only = true;
                }
            });
            dialog_list(ui, 4).hscroll(true).show(ui, |ui| {
                fn rows(app: &mut App, ui: &mut Ui, parent: i64, depth: usize) {
                    let kids: Vec<PlaylistNode> = app.nodes.iter().filter(|n| n.parent == parent).cloned().collect();
                    for n in kids {
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 16.0);
                            let mut on = app.dialogs.export_sel.contains(&n.id);
                            let count = match n.kind {
                                NodeKind::Folder => String::new(),
                                NodeKind::Smart => format!(" ({})", n.smart.as_ref().map(|r| app.smart_tracks(r).len()).unwrap_or(0)),
                                NodeKind::Playlist => format!(" ({})", app.node_counts.get(&n.id).copied().unwrap_or(0)),
                            };
                            let icon = match n.kind {
                                NodeKind::Folder => "▶",
                                NodeKind::Smart => "⚙",
                                NodeKind::Playlist => "☰",
                            };
                            if kit::checkbox_raw(ui, &mut on, &format!("{icon} {}{count}", n.name)).changed() {
                                if on {
                                    app.dialogs.export_sel.insert(n.id);
                                } else {
                                    app.dialogs.export_sel.remove(&n.id);
                                }
                            }
                        });
                        if n.kind == NodeKind::Folder {
                            rows(app, ui, n.id, depth + 1);
                        }
                    }
                }
                rows(app, ui, 0, 0);
                if app.nodes.is_empty() {
                    ui.label(RichText::new("No playlists yet. Create playlists, or export selected tracks.").color(DIM));
                }
            });
        };
        if direct {
            egui::CollapsingHeader::new("Also include playlists or folders").id_salt("optional_playlists").show(ui, options);
        } else {
            options(ui);
        }
        if !app.dialogs.export_sel.is_empty() {
            let what = if app.device_ui.export_tracks_only { "tracks only" } else { "with folder structure" };
            ui.label(format!("{} playlist or folder selections · {what}", app.dialogs.export_sel.len()));
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Click Export to copy the music files. Your originals remain unchanged. Tracks are analysed first if necessary.").size(10.5).color(DIM));
        ui.horizontal(|ui| {
            let target = app.devices.iter().find(|d| Some(&d.root) == app.dialogs.export_root.as_ref());
            let destination = export_destination(target, direct || !app.dialogs.export_sel.is_empty());
            let export = ui.add_enabled(destination.is_ok(), btn("Export").min_size(vec2(96.0, 24.0)));
            match destination {
                Err(reason) => { export.on_disabled_hover_text(reason); }
                Ok(root) if export.clicked() => {
                    let root = root.to_owned();
                    let sel: Vec<i64> = app.dialogs.export_sel.iter().copied().collect();
                    let tracks = app.dialogs.export_tracks.clone();
                    // Free space is checked first; the reason is shown when there is not enough.
                    app.export_from_dialog(&root, &sel, &tracks);
                }
                Ok(_) => {}
            }
            if ui.add(btn("Close").min_size(vec2(96.0, 24.0))).clicked() {
                app.dialogs.export_open = false;
            }
        });
    });
    if !open {
        app.dialogs.export_open = false;
    }
}

fn confirm_windows(app: &mut App, ctx: &Context) {
    let center = egui::Align2::CENTER_CENTER;
    if let Some((id, name, folder)) = app.dialogs.confirm_delete_node.clone() {
        let mut answer = None;
        kit::dialog(ctx, if folder { "Delete Folder" } else { "Delete Playlist" }).resizable(true).scroll([true, true]).anchor(center, vec2(0.0, 0.0)).show(ctx, |ui| {
            kit::apply_style(ui);
            ui.set_width(360.0);
            kit::message(ui, if folder { "Are you sure you want to delete this folder?" } else { "Are you sure you want to delete this playlist?" });
            kit::message_note(ui, &format!("\"{name}\". {}", if folder { "The folder and every playlist inside it are deleted. The tracks stay in the collection." } else { "The tracks stay in the collection." }));
            answer = kit::dialog_buttons(ui, &["OK", "Cancel"]);
        });
        if answer == Some(0) {
            crate::db::logged(app.db.delete_node(id), "delete_node");
            if app.view == View::Playlist(id) {
                app.set_view(View::Collection);
            }
            app.reload_playlists();
        }
        if answer.is_some() {
            app.dialogs.confirm_delete_node = None;
        }
    }
    if let Some(ids) = app.dialogs.confirm_remove.clone() {
        let mut answer = None;
        kit::dialog(ctx, "Remove from Collection").resizable(true).scroll([true, true]).anchor(center, vec2(0.0, 0.0)).show(ctx, |ui| {
            kit::apply_style(ui);
            ui.set_width(400.0);
            kit::message(ui, if ids.len() == 1 { "Are you sure you want to remove the selected track(s) from your Collection?" } else { "Are you sure you want to remove the selected tracks?" });
            kit::message_note(ui, &format!("{} track(s). The music files are not deleted. For 30 days the tracks, with their cues, grids, tags and playlist positions, can be brought back with Track > Restore Removed Tracks.", ids.len()));
            answer = kit::dialog_buttons(ui, &["OK", "Cancel"]);
        });
        if answer == Some(0) {
            app.remove_from_collection(&ids);
        }
        if answer.is_some() {
            app.dialogs.confirm_remove = None;
        }
    }
    if let Some((root, id, name)) = app.dialogs.device_remove.clone() {
        let mut answer = None;
        let del = app.prefs.delete_device_tracks;
        let mixed = app
            .devices
            .iter()
            .find(|d| d.root == root)
            .is_some_and(|d| d.layout == Some(crate::export::usb::DeviceLayout::Mixed));
        kit::dialog(ctx, "Delete Playlist").id(egui::Id::new("Delete from device")).resizable(true).scroll([true, true]).anchor(center, vec2(0.0, 0.0)).show(ctx, |ui| {
            kit::apply_style(ui);
            ui.set_width(400.0);
            kit::message(ui, "Are you sure you want to delete this playlist?");
            kit::message_note(ui, &format!("\"{name}\" on the device. {}", if mixed && del { "Tracks used by no other classic playlist are removed from the classic catalog. Their files remain on the drive for OneLibrary." } else if del { "Its tracks that are in no other playlist are also deleted from the device." } else { "Tracks stay on the device (change this in Preferences > DJ System > Device)." }));
            answer = kit::dialog_buttons(ui, &["OK", "Cancel"]);
        });
        if answer == Some(0) {
            if app.export_job.is_some() {
                app.toast_err("Wait for the export to finish before changing the device.");
            } else {
                match crate::export::usb::remove_node(std::path::Path::new(&root), id, del) {
                    Ok(_) => app.toast(format!("Deleted \"{name}\" from the device")),
                    Err(e) => app.toast_err(format!("Could not change the device: {e}")),
                }
            }
            app.scan_devices();
            app.set_view(View::Device {
                root: root.clone(),
                node: None,
            });
        }
        if answer.is_some() {
            app.dialogs.device_remove = None;
        }
    }
    if let Some((root, name, files)) = app.dialogs.device_cleanup.clone() {
        let mut close = false;
        let total: u64 = files.iter().map(|f| f.1).sum();
        kit::dialog(ctx, "Clean Up Unused Files").resizable(true).default_width(560.0).scroll([true, true]).show_workspace(ctx, "unused_files", |ui| {
            kit::apply_style(ui);
            ui.label(format!("{} file(s) on {name} ({:.1} MB) are not used by any track in its library.", files.len(), total as f64 / 1e6));
            ui.label(RichText::new("They were left by deleted playlists, other programs or copies made by hand. Deleting them cannot be undone.").size(11.0).color(DIM));
            dialog_list(ui, 1).show(ui, |ui| {
                for (p, sz) in files.iter().take(500) {
                    let rel = p.strip_prefix(&root).map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
                    ui.label(RichText::new(format!("{rel}  ({:.1} MB)", *sz as f64 / 1e6)).size(11.0));
                }
                if files.len() > 500 {
                    ui.label(RichText::new(format!("… and {} more", files.len() - 500)).size(11.0).color(DIM));
                }
            });
            ui.horizontal(|ui| {
                let confirm_id = egui::Id::new("cleanup_confirm");
                let armed: bool = ui.ctx().data(|d| d.get_temp(confirm_id)).unwrap_or(false);
                let label = if armed { format!("Click again to delete {} file(s)", files.len()) } else { format!("Delete {} File(s)", files.len()) };
                if ui.add(btn(label)).clicked() {
                    if armed && app.export_job.is_some() {
                        app.toast_err("Wait for the export to finish before changing the device.");
                    } else if armed {
                        let paths: Vec<std::path::PathBuf> = files.iter().map(|f| f.0.clone()).collect();
                        match crate::export::usb::delete_unused(std::path::Path::new(&root), &paths) {
                            Ok(n) => app.toast(format!("Deleted {n} unused file(s) from {name}.")),
                            Err(e) => app.toast_err(format!("Could not clean up the device: {e}")),
                        }
                        close = true;
                    }
                    ui.ctx().data_mut(|d| d.insert_temp(confirm_id, !armed));
                }
                if ui.add(btn("Cancel")).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("cleanup_confirm"), false));
                    close = true;
                }
            });
        });
        if close {
            app.dialogs.device_cleanup = None;
            app.scan_devices();
        }
    }
    if let Some(list) = app.removed_tracks_snapshot() {
        let mut open = true;
        let mut act: Option<bool> = None;
        let armed = &mut app.dialogs.forget_armed;
        let picked = app.dialogs.trash.as_mut().unwrap();
        kit::dialog(ctx, "Restore Removed Tracks").open(&mut open).resizable(true).default_width(520.0).scroll([true, true]).show_workspace(ctx, "removed_tracks", |ui| {
            kit::apply_style(ui);
            if list.is_empty() {
                ui.label("No removed tracks. Tracks removed from the collection stay here for 30 days.");
                return;
            }
            ui.label(RichText::new("Tracks removed from the collection in the last 30 days. Restoring brings back their cues, grids, tags and playlist positions.").size(11.0).color(DIM));
            ui.horizontal(|ui| {
                if ui.add(btn("Select All").small()).clicked() {
                    *armed = false;
                    picked.extend(list.iter().map(|e| e.0));
                }
                if ui.add(btn("Select None").small()).clicked() {
                    *armed = false;
                    picked.clear();
                }
            });
            dialog_list(ui, 1).hscroll(true).show(ui, |ui| {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
                for (id, title, artist, path, at) in list.iter() {
                    ui.horizontal(|ui| {
                        let mut on = picked.contains(id);
                        if ui.add(kit::Check(&mut on)).changed() {
                            *armed = false;
                            if on {
                                picked.insert(*id);
                            } else {
                                picked.remove(id);
                            }
                        }
                        ui.label(if artist.is_empty() { title.clone() } else { format!("{title} – {artist}") }).on_hover_text(path);
                        let days = (now - at).max(0) / 86_400;
                        ui.label(RichText::new(if days == 0 { "today".to_string() } else { format!("{days} day(s) ago") }).size(11.0).color(DIM));
                    });
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!picked.is_empty(), btn(format!("Restore {}", picked.len()))).on_disabled_hover_text("Tick the tracks to restore.").clicked() {
                    act = Some(true);
                }
                // Two clicks: the entries cannot be restored afterwards.
                let label = if *armed { format!("Click again to forget {} permanently", picked.len()) } else { "Delete Permanently".to_string() };
                if ui.add_enabled(!picked.is_empty(), btn(label)).on_hover_text("Forget these entries now; they can't be restored afterwards. The music files are not affected.").clicked() {
                    if *armed {
                        act = Some(false);
                    }
                    *armed = !*armed;
                }
            });
        });
        match act {
            Some(true) => {
                let ids: Vec<_> = picked.iter().copied().collect();
                app.restore_removed(&ids);
            }
            Some(false) => {
                if let Err(error) = app.db.forget_removed(&list, picked) {
                    app.toast_err(format!("No removed tracks were forgotten. {error:#}"));
                }
            }
            None => {}
        }
        if !open {
            app.dialogs.trash = None;
        }
        if act.is_some() || !open {
            app.dialogs.clear_trash_snapshot();
        }
    }
    if app.dialogs.player_edits.is_some() {
        let mut close = None;
        let pe = app.dialogs.player_edits.as_mut().unwrap();
        kit::dialog(ctx, "Cue changes made on players").resizable(true).scroll([true, true]).show_workspace(ctx, "cue_changes", |ui| {
            kit::apply_style(ui);
            ui.label(format!("{} track(s) on {} have cues that were changed after the last export from recordbox.", pe.items.len(), pe.device));
            ui.label(RichText::new("Importing replaces hot cues A–H and memory cues. Hot cues I–P stay in recordbox unless the device supplies a replacement for that slot.").size(11.0).color(DIM));
            ui.add_space(4.0);
            dialog_list(ui, 1).hscroll(true).show(ui, |ui| {
                for it in pe.items.iter_mut() {
                    ui.horizontal(|ui| {
                        ui.add(kit::Check(&mut it.pick));
                        let hot = it.edit.cues.iter().filter(|c| c.kind == CueKind::Hot).count();
                        let mem = it.edit.cues.len() - hot;
                        ui.label(format!("{} – {}", it.edit.title, it.edit.artist));
                        ui.label(RichText::new(format!("{hot} hot, {mem} memory")).size(11.0).color(DIM));
                        if it.conflict {
                            ui.label(RichText::new("also changed in recordbox").size(11.0).color(CAUTION_TX)).on_hover_text("The cues were edited in recordbox too since the export. Importing replaces those edits.");
                        }
                    });
                }
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let n = pe.items.iter().filter(|i| i.pick).count();
                if ui.add_enabled(n > 0, btn(format!("Import {n}"))).on_disabled_hover_text("Tick the tracks whose cues to import.").clicked() {
                    close = Some(true);
                }
                if ui.add(btn("Not now")).on_hover_text("These changes are not offered again unless they change on the device.").clicked() {
                    close = Some(false);
                }
            });
        });
        if let Some(apply) = close {
            let pe = app.dialogs.player_edits.take().unwrap();
            if apply {
                app.apply_player_edits(&pe);
            } else {
                app.dismiss_player_edits(&pe, false);
            }
        }
    }
    if app.dialogs.about {
        let mut open = true;
        let mut open_logs = false;
        let log_folder = crate::applog::folder();
        kit::dialog(ctx, "About recordbox")
            .open(&mut open)
            .resizable(true)
            .scroll([true, true])
            .anchor(center, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                open_logs = about_contents(ui, &log_folder);
            });
        app.dialogs.about = open;
        if open_logs {
            crate::menus::handle(app, "open_logs");
        }
    }
}

/// The About dialog's contents. Returns whether the DJ asked to open the app log folder.
fn about_contents(ui: &mut egui::Ui, log_folder: &std::path::Path) -> bool {
    kit::apply_style(ui);
    ui.set_width(380.0);
    // The logo (mark and wordmark) instead of the name in text.
    ui.add(crate::brand::logo_image(WHITE.c(), 22.0));
    ui.add_space(2.0);
    ui.label(
        RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
            .size(11.0)
            .color(DIM),
    );
    ui.add_space(6.0);
    kit::message(
        ui,
        "Library management, track analysis, set preparation and USB export for CDJ/XDJ players.",
    );
    kit::message_note(ui, "Everything stays on this computer. Your music files and any existing rekordbox library are never modified.");
    // The app log (#94), for a bug report.
    ui.add_space(10.0);
    kit::message_note(
        ui,
        &format!(
            "App log: recordbox.log in {}. Review it before attaching it to a bug report.",
            log_folder.display()
        ),
    );
    ui.add_space(4.0);
    ui.add(kit::btn("Open the App Log Folder")).clicked()
}

#[cfg(test)]
mod about_tests {
    use super::*;

    #[test]
    fn about_names_the_app_log_folder_and_opens_it_on_request() {
        // #94: the log folder is shown in About, beside Help → Open the App Log Folder.
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let folder = std::path::Path::new("/synthetic/Recordbox/logs");
        let mut press = None;
        let mut clicked = Vec::new();
        for frame in 0..5 {
            let mut input = egui::RawInput::default();
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            match (frame, press) {
                (1, Some(at)) => input.events.push(egui::Event::PointerMoved(at)),
                (2, Some(at)) => input.events.push(button(at, true)),
                (3, Some(at)) => input.events.push(button(at, false)),
                _ => {}
            }
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| clicked.push(about_contents(ui, folder)));
            });
            let texts: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_owned(), t.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect();
            assert!(
                texts
                    .iter()
                    .any(|(text, _)| text.contains("/synthetic/Recordbox/logs")
                        && text.contains("recordbox.log")),
                "{texts:?}"
            );
            // About is shown on Windows and Linux too, so it must not speak of "this Mac".
            assert!(
                texts
                    .iter()
                    .any(|(text, _)| text.contains("Everything stays on this computer")),
                "{texts:?}"
            );
            let button = texts
                .iter()
                .find(|(text, _)| text == "Open the App Log Folder");
            press = Some(
                button
                    .unwrap_or_else(|| panic!("no log folder button in {texts:?}"))
                    .1
                    .center(),
            );
        }
        assert_eq!(
            clicked,
            [false, false, false, true, false],
            "one click opens the folder once"
        );
    }
}
