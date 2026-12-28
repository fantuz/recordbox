use super::*;
use egui::{pos2, vec2, Event, Pos2, Rect, Shape};
use writeback::Field;

const HELD_REASON: &str = "Desktop analysis registration changed after import. The stored file size and checksum differ from the registered values. Review this track in AlphaTheta Rekordbox before comparing it again.";

struct Reviewer {
    ctx: Context,
    review: Review,
    protected: bool,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Reviewer {
    fn new() -> Self {
        let ctx = Context::default();
        crate::theme::apply(&ctx);
        let mut plan = writeback::review_fixture().unwrap();
        let base = plan
            .rows
            .iter()
            .find(|r| r.field == Field::Rating)
            .unwrap()
            .clone();
        plan.rows = (0..117)
            .map(|index| {
                let mut row = base.clone();
                row.track = format!("Track {index:03}");
                row.local_id = index;
                match index {
                    7 => row.reason = Some(HELD_REASON.into()),
                    19 | 21 => {
                        row.field = Field::Bpm;
                        row.companion = Some(Field::Grid);
                    }
                    20 => {
                        row.local_id = 19;
                        row.field = Field::Grid;
                        row.companion = Some(Field::Bpm);
                    }
                    _ => {}
                }
                row
            })
            .collect();
        let review = Review {
            desktop: Some("desktop".into()),
            local: Some("local/library.db".into()),
            sources: ImportSources {
                selected: Some(0),
                writeback_index: Some(0),
                ..Default::default()
            },
            media: MediaFolders::default(),
            direction: Some(Direction::WriteBack),
            recovery: Ok(false),
            confirm_recovery: false,
            outbound: Outbound::Preview {
                page: ReviewPage::new(selection_links(&plan)),
                plan,
                selected: BTreeSet::new(),
                confirm: false,
                retain_backup: true,
                linked_confirmed: false,
                sync_retired: false,
            },
        };
        let mut reviewer = Self {
            ctx,
            review,
            protected: false,
            shapes: Vec::new(),
        };
        reviewer.settle();
        reviewer
    }

    fn frame(&mut self, events: Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(2200.0, 1300.0))),
            events,
            ..Default::default()
        };
        self.shapes = self
            .ctx
            .run(input, |ctx| {
                assert_eq!(
                    review_window(ctx, &mut self.review, self.protected, false, false, None),
                    (false, false)
                );
            })
            .shapes;
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.frame(vec![]);
        }
    }

    fn label(&self, label: &str) -> (Rect, Rect) {
        self.shapes
            .iter()
            .rev()
            .find_map(|clipped| {
                let Shape::Text(text) = &clipped.shape else {
                    return None;
                };
                let bounds = text.galley.rect.translate(text.pos.to_vec2());
                (text.galley.text() == label && clipped.clip_rect.intersects(bounds))
                    .then_some((bounds, clipped.clip_rect))
            })
            .unwrap_or_else(|| panic!("Missing visible label {label:?}"))
    }

    fn pointer(&mut self, pos: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            },
        ]);
    }

    fn click(&mut self, label: &str) {
        let pos = self.label(label).0.center();
        self.pointer(pos, true);
        self.pointer(pos, false);
        self.settle();
    }

    fn drag(&mut self, pos: Pos2, target: Pos2) {
        self.pointer(pos, true);
        self.frame(vec![Event::PointerMoved(target)]);
        self.frame(vec![]);
        self.pointer(target, false);
        self.settle();
    }

    fn window(&self) -> Rect {
        self.ctx
            .memory(|m| m.area_rect(egui::Id::new("library_sync_review")))
            .unwrap()
    }

    fn selection(&self) -> (&BTreeSet<usize>, bool) {
        let Outbound::Preview {
            selected, confirm, ..
        } = &self.review.outbound
        else {
            panic!("Expected preview")
        };
        (selected, *confirm)
    }
}

#[test]
fn window_column_and_pane_drags_reallocate_visible_table_space() {
    let mut ui = Reviewer::new();
    let initial = ui.window();
    let initial_body = ui.label("Track 000 · Rating").1;
    let initial_import = ui.label("At import").0.left();
    let initial_status = ui.label("Status").0.left();
    ui.drag(
        initial.right_bottom() - vec2(2.0, 2.0),
        initial.min + vec2(1726.0, 874.0),
    );
    let large = ui.window();
    let body = ui.label("Track 000 · Rating").1;
    assert!(
        large.width() > 1650.0 && large.height() > 840.0,
        "{large:?}"
    );
    assert!(
        body.width() > large.width() - 55.0 && body.height() > initial_body.height() + 130.0,
        "{body:?}"
    );
    let wide_import = ui.label("At import").0.left();
    let wide_status = ui.label("Status").0.left();
    assert!(
        wide_import > initial_import + 100.0,
        "At import {initial_import} → {wide_import}"
    );
    assert!(
        wide_status > initial_status + 400.0,
        "Status {initial_status} → {wide_status}"
    );
    let reason = ui.label(HELD_REASON).0;
    assert!(reason.height() > 25.0 && ui.label("Track 008 · Rating").0.top() >= reason.bottom());
    let footer = ui.label("Review selected changes").0;
    assert!(footer.top() >= body.bottom() - 6.0 && footer.bottom() > large.bottom() - 40.0);

    let split = egui::containers::panel::PanelState::load(
        &ui.ctx,
        egui::Id::new("writeback_library_details"),
    )
    .unwrap()
    .rect;
    ui.drag(
        split.center_bottom(),
        split.center_bottom() - vec2(0.0, 70.0),
    );
    let expanded_body = ui.label("Track 000 · Rating").1;
    assert!(expanded_body.height() >= body.height() + 60.0);
    let import = ui.label("At import").0;
    let column_edge = pos2(import.left() - 3.0, import.center().y);
    ui.drag(column_edge, column_edge + vec2(80.0, 0.0));
    assert!(ui.label("At import").0.left() >= import.left() + 60.0);

    ui.drag(
        large.right_bottom() - vec2(2.0, 2.0),
        large.min + vec2(440.0, 370.0),
    );
    let small = ui.window();
    let body = ui.label("Track 000 · Rating").1;
    assert!(
        small.width() < 480.0 && small.height() < 400.0 && body.height() > 12.0,
        "{small:?} {body:?}"
    );
    assert!(small.contains(ui.label("Items per page").0.center()));
    assert!(small.contains(ui.label("Close").0.center()));
}

#[test]
fn writeback_keeps_details_and_actions_in_place_as_preview_loads() {
    let mut ui = Reviewer::new();
    let Outbound::Preview { plan, page, .. } =
        std::mem::replace(&mut ui.review.outbound, Outbound::Ready)
    else {
        panic!("Expected preview fixture");
    };
    ui.settle();
    let positions = |ui: &Reviewer| {
        let labels = [
            "Sync direction",
            "Read from · active recordbox library",
            "Write to · original AlphaTheta Rekordbox library",
            "Review selected changes",
            "Close",
        ];
        labels.map(|label| ui.label(label).0.left_top() - ui.window().min)
    };
    let ready = positions(&ui);
    assert!((ready[1].y - ready[2].y).abs() < 1.0 && ready[2].x > ready[1].x + 300.0);
    let import = ui.label("Import · AlphaTheta Rekordbox → recordbox").0;
    let write_back = ui.label("Write back · recordbox → AlphaTheta Rekordbox").0;
    assert!((import.left() - write_back.left()).abs() < 1.0 && write_back.top() > import.bottom());
    let (tx, rx) = crossbeam_channel::bounded(1);
    ui.review.outbound = Outbound::Working {
        label: "Comparing libraries…",
        writing: false,
        rx,
    };
    ui.settle();
    ui.label("Comparing libraries…");
    let loading = positions(&ui);
    tx.send(Ok(ResultView::Preview { plan, page })).unwrap();
    ui.review.poll();
    ui.settle();
    ui.label("Track 000 · Rating");
    let loaded = positions(&ui);
    for ((ready, loading), loaded) in ready.into_iter().zip(loading).zip(loaded) {
        assert!(
            (ready - loading).length() < 1.0 && (ready - loaded).length() < 1.0,
            "ready {ready:?}, loading {loading:?}, loaded {loaded:?}"
        );
    }
}

#[test]
fn page_size_and_navigation_keep_absolute_selection_and_confirmation_gates() {
    let mut ui = Reviewer::new();
    ui.click("Select eligible on this page");
    let mut expected: BTreeSet<_> = (0..=20).collect();
    expected.remove(&7);
    assert_eq!(ui.selection(), (&expected, false));
    ui.click("Next");
    ui.click("Track 020 · Beat grid");
    expected.remove(&19);
    expected.remove(&20);
    assert_eq!(ui.selection().0, &expected);
    ui.click("Select eligible on this page");
    expected.extend(19..40);
    expected.remove(&21);
    assert_eq!(ui.selection().0, &expected);
    ui.click("Next");
    ui.click("Next");
    ui.click("20");
    ui.click("50");
    ui.label("Page 2 of 3");
    ui.label("Track 050 · Rating");
    ui.click("Next");
    ui.click("50");
    ui.click("100");
    ui.label("Page 2 of 2");
    ui.label("Track 100 · Rating");
    assert_eq!(ui.selection().0, &expected);
    ui.click("Select eligible on this page");
    expected.extend(100..117);
    assert_eq!(ui.selection().0, &expected);
    ui.protected = true;
    ui.settle();
    ui.click("Review selected changes");
    assert_eq!(ui.selection(), (&expected, false));
    ui.protected = false;
    ui.settle();
    ui.click("Review selected changes");
    assert_eq!(ui.selection(), (&expected, true));
    ui.click("Back to selection");
    assert_eq!(ui.selection(), (&expected, false));
    ui.click("Clear selection");
    assert!(ui.selection().0.is_empty());
}

#[test]
fn blocked_filter_counts_blockers_maps_visible_rows_and_restores_an_all_blocked_plan() {
    let mut ui = Reviewer::new();
    ui.label("117 changes · 115 eligible · 2 blocked · 0 selected");
    for _ in 0..5 {
        ui.click("Next");
    }
    ui.click("Select eligible on this page");
    let mut expected: BTreeSet<_> = (100..117).collect();
    assert_eq!(ui.selection().0, &expected);
    ui.click("Show blocked changes");
    ui.label("Page 5 of 6");
    ui.label("Track 082 · Rating");
    ui.click("Select eligible on this page");
    expected.extend(82..102);
    assert_eq!(ui.selection().0, &expected);
    ui.click("20");
    ui.click("100");
    ui.label("Page 1 of 2");
    ui.click("Select eligible on this page");
    expected.extend((0..102).filter(|index| ![7, 21].contains(index)));
    assert_eq!(ui.selection().0, &expected);
    ui.click("Show blocked changes");
    assert_eq!(ui.selection().0, &expected);

    let Outbound::Preview {
        plan,
        page,
        selected,
        ..
    } = &mut ui.review.outbound
    else {
        unreachable!()
    };
    for row in &mut plan.rows {
        row.reason = Some(HELD_REASON.into());
    }
    *page = ReviewPage::new(selection_links(plan));
    selected.clear();
    ui.settle();
    ui.label("117 changes · 0 eligible · 117 blocked · 0 selected");
    ui.click("Show blocked changes");
    ui.label("All changes are blocked. Turn on Show blocked changes to review the reasons. Your edits stay in recordbox.");
    ui.click("Select eligible on this page");
    assert_eq!(ui.selection(), (&BTreeSet::new(), false));
    ui.click("Show blocked changes");
    ui.label("Track 000 · Rating");
    ui.label(HELD_REASON);
}

#[test]
fn inbound_review_displays_the_reviewed_source_and_the_last_result() {
    let ctx = Context::default();
    crate::theme::apply(&ctx);
    let directory = PathBuf::from("relocated-desktop");
    let source_path = display_library_path(&directory.join("master.db"));
    let source = Candidate {
        share: directory.join("share"),
        dir: directory,
        origin: "From Agent settings".into(),
    };
    let scan = Discovery {
        candidates: vec![source],
        selected: Some(0),
        message: "From Agent settings".into(),
    };
    let result = "42 source tracks, 0 accessible local files.";
    let mut review = Review {
        desktop: Some("standard".into()),
        local: Some("local/library.db".into()),
        sources: ImportSources::new(scan, None),
        media: MediaFolders::default(),
        direction: Some(Direction::Import),
        recovery: Ok(false),
        confirm_recovery: false,
        outbound: Outbound::Ready,
    };
    for importing in [true, false] {
        let mut frame = || {
            ctx.run(Default::default(), |ctx| {
                assert_eq!(
                    review_window(ctx, &mut review, false, false, importing, Some(result)),
                    (false, false)
                );
            })
        };
        frame();
        let output = frame();
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&source_path.as_str()), "{labels:?}");
        assert!(labels.contains(&"Source location · From Agent settings"));
        assert_eq!(
            labels.contains(&"Reading the selected AlphaTheta library…"),
            importing
        );
        assert_eq!(labels.contains(&result), !importing);
        assert_eq!(labels.contains(&"Import into recordbox"), !importing);
    }
}

#[test]
fn preflight_holds_or_asks_for_linked_computer_confirmation_before_apply() {
    let mut ui = Reviewer::new();
    let Outbound::Preview { plan, .. } = &mut ui.review.outbound else {
        unreachable!()
    };
    plan.preflight = writeback::preflight::Preflight::synced_for_test(
        None,
        "This library uses Cloud Library Sync (last sync 2026-12-13).",
    );
    ui.settle();
    ui.label(
        "Write-back preflight: other computers may use this library. You confirm before applying.",
    );
    ui.click("Select eligible on this page");
    ui.click("Review selected changes");
    ui.label("Confirm before applying");
    let apply = "Back up and apply 20 changes";
    ui.click(apply);
    assert!(
        ui.selection().1,
        "an unconfirmed linked library must not start the write"
    );
    ui.click(writeback::preflight::text::CONFIRM);
    ui.click(apply);
    assert!(matches!(
        ui.review.outbound,
        Outbound::Working { writing: true, .. } | Outbound::Failed(_)
    ));

    let mut ui = Reviewer::new();
    let held = "3 changed rows have not reached Cloud Library Sync yet.";
    let Outbound::Preview { plan, .. } = &mut ui.review.outbound else {
        unreachable!()
    };
    plan.preflight = writeback::preflight::Preflight::synced_for_test(
        Some(held.into()),
        "This library uses Cloud Library Sync.",
    );
    ui.settle();
    ui.label("Write-back preflight: held. Open Write-back preflight above for the reason.");
    ui.click("Select eligible on this page");
    ui.click("Review selected changes");
    ui.label("Held");
    ui.label(held);
    assert!(ui.shapes.iter().all(|clipped| !matches!(&clipped.shape,
        Shape::Text(text) if text.galley.text() == writeback::preflight::text::CONFIRM)));
    ui.click(apply);
    assert!(ui.selection().1, "a held write-back never starts");
}

#[test]
fn linked_edits_count_as_one_track_and_back_clears_both_confirmations() {
    let mut ui = Reviewer::new();
    let Outbound::Preview { plan, .. } = &mut ui.review.outbound else {
        unreachable!()
    };
    // The linked BPM and grid changes belong to a single track across two pages.
    plan.rows[19].stale_since_sync = true;
    plan.rows[20].stale_since_sync = true;
    plan.preflight = writeback::preflight::Preflight::synced_for_test(
        None,
        "This library uses Cloud Library Sync (last sync 2026-12-13).",
    );
    ui.settle();
    ui.click("Select eligible on this page");
    assert!(ui.selection().0.contains(&19) && ui.selection().0.contains(&20));
    ui.click("Review selected changes");
    ui.label("1 selected track changed after the last Cloud Library Sync.");
    ui.click(writeback::preflight::text::CONFIRM);
    ui.click(writeback::preflight::text::SYNC_RETIRED);
    assert!(matches!(
        &ui.review.outbound,
        Outbound::Preview {
            linked_confirmed: true,
            sync_retired: true,
            ..
        }
    ));
    ui.click("Back to selection");
    ui.click("Review selected changes");
    assert!(matches!(
        &ui.review.outbound,
        Outbound::Preview {
            confirm: true,
            linked_confirmed: false,
            sync_retired: false,
            ..
        }
    ));
}

#[test]
fn tracks_changed_after_the_last_sync_need_their_own_confirmation_before_apply() {
    let mut ui = Reviewer::new();
    let Outbound::Preview { plan, .. } = &mut ui.review.outbound else {
        unreachable!()
    };
    plan.rows[0].stale_since_sync = true;
    plan.rows[1].stale_since_sync = true;
    plan.preflight = writeback::preflight::Preflight::synced_for_test(
        None,
        "This library uses Cloud Library Sync (last sync 2026-12-13).",
    );
    ui.settle();
    ui.label(writeback::preflight::text::STALE_ROW);
    ui.click("Select eligible on this page");
    ui.click("Review selected changes");
    ui.label("2 selected tracks changed after the last Cloud Library Sync.");
    let apply = "Back up and apply 20 changes";
    // Neither tick stands in for the other.
    ui.click(writeback::preflight::text::SYNC_RETIRED);
    ui.click(apply);
    assert!(
        ui.selection().1,
        "the linked-computer confirmation is still required"
    );
    ui.click(writeback::preflight::text::SYNC_RETIRED);
    ui.click(writeback::preflight::text::CONFIRM);
    ui.click(apply);
    assert!(
        ui.selection().1,
        "tracks changed after the last sync need the sync tick"
    );
    ui.click(writeback::preflight::text::SYNC_RETIRED);
    ui.click(apply);
    assert!(matches!(
        ui.review.outbound,
        Outbound::Working { writing: true, .. } | Outbound::Failed(_)
    ));

    // Each review starts unticked.
    let mut ui = Reviewer::new();
    let Outbound::Preview {
        plan, sync_retired, ..
    } = &mut ui.review.outbound
    else {
        unreachable!()
    };
    assert!(!*sync_retired);
    plan.rows[0].stale_since_sync = true;
    ui.settle();
    ui.click("Select eligible on this page");
    ui.click("Review selected changes");
    ui.label("1 selected track changed after the last Cloud Library Sync.");
    ui.click(apply);
    assert!(ui.selection().1);
}
