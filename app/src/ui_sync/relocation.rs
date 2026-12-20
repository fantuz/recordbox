//! Separate review for location-only writes. The health panel has no writer.
use super::*;
use crate::rbimport::writeback::relocate;

pub(super) struct Selection {
    plan: relocate::Plan,
    selected: BTreeSet<usize>,
    confirm: bool,
    linked: bool,
    page: usize,
}

impl Selection {
    pub(super) fn new(plan: relocate::Plan) -> Self {
        Self {
            plan,
            selected: BTreeSet::new(),
            confirm: false,
            linked: false,
            page: 0,
        }
    }

    fn page(&mut self, ui: &mut Ui) {
        const PER_PAGE: usize = 20;
        let count = if self.confirm {
            self.selected.len()
        } else {
            self.plan.changes.len()
        };
        let pages = count.div_ceil(PER_PAGE).max(1);
        self.page = self.page.min(pages - 1);
        if pages > 1 {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(self.page > 0, btn("Previous")).clicked() {
                    self.page -= 1;
                }
                ui.label(format!("Page {} of {pages}", self.page + 1));
                if ui.add_enabled(self.page + 1 < pages, btn("Next")).clicked() {
                    self.page += 1;
                }
            });
        }
        let start = self.page * PER_PAGE;
        let indices: Vec<_> = if self.confirm {
            self.selected
                .iter()
                .skip(start)
                .take(PER_PAGE)
                .copied()
                .collect()
        } else {
            (start..count.min(start + PER_PAGE)).collect()
        };
        for i in indices {
            let row = &self.plan.changes[i];
            ui.separator();
            ui.push_id(i, |ui| {
                let label = format!("#{} · {} · {} bytes", row.id, row.title, row.bytes);
                if self.confirm {
                    ui.strong(label);
                } else {
                    let mut checked = self.selected.contains(&i);
                    if ui.checkbox(&mut checked, label).changed() {
                        if checked {
                            self.selected.insert(i);
                        } else {
                            self.selected.remove(&i);
                        }
                    }
                }
                ui.add(
                    egui::Label::new(format!("Recorded · {}\nFound · {}", row.old, row.new))
                        .selectable(true)
                        .wrap(),
                );
            });
        }
    }

    fn ready(&self, protected: bool) -> bool {
        self.confirm
            && !protected
            && !self.selected.is_empty()
            && self.plan.preflight.hold.is_none()
            && (!self.plan.preflight.needs_confirmation() || self.linked)
    }
}

pub(super) fn start(review: &mut Review, ui: &mut Ui) {
    let Some(remaps) = review.media.audit.reviewed_remaps().map(|v| v.to_vec()) else {
        return;
    };
    let mapping = review.media.mapping.clone();
    review.direction = Some(Direction::WriteBack);
    review.start(
        ui.ctx(),
        "Reviewing explicit path remaps…",
        false,
        move |local, desktop| {
            verify_standard_source(desktop)?;
            relocate::preview(local, desktop, remaps, mapping).map(ResultView::Locations)
        },
    );
}

pub(super) fn show(review: &mut Review, ui: &mut Ui, protected: bool) {
    let Outbound::Locations(view) = &mut review.outbound else {
        return;
    };
    ui.heading("Relocate missing local entries");
    ui.label("This changes only the selected rekordbox file paths and their sync revisions. Recordbox keeps an encrypted recovery backup. It never moves or deletes media.");
    ui.label("Check each destination. A matching relative name and size cannot prove the audio is the same. Reimport the desktop library after a successful change to review local associations.");
    audit::preflight(ui, &view.plan.preflight);
    if view.plan.changes.is_empty() {
        ui.label("No eligible entries. Check the recorded folder, local destination, size and ownership. Cloud, sampler, shared and ambiguous paths stay unchanged.");
        return;
    }
    let count = view.selected.len();
    let mut apply = false;
    if view.confirm {
        ui.strong(format!(
            "Confirm {count} selected path changes in the installed AlphaTheta library"
        ));
        ui.label("Quit AlphaTheta rekordbox and its agents on this computer before applying.");
        if let Some(path) = review
            .local
            .as_deref()
            .and_then(|p| writeback::backup_root(p).ok())
        {
            library_path(ui, "Keep recovery backup in", Some(&path));
        }
        if view.plan.preflight.needs_confirmation() {
            ui.checkbox(&mut view.linked, writeback::preflight::text::CONFIRM);
        }
        ui.horizontal_wrapped(|ui| {
            apply = ui
                .add_enabled(
                    view.ready(protected),
                    btn(format!("Back up and relocate {count}")),
                )
                .clicked();
            if ui.add(btn("Back to paths")).clicked() {
                view.confirm = false;
                view.linked = false;
                view.page = 0;
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "{count} selected of {} eligible",
                view.plan.changes.len()
            ));
            if ui
                .add_enabled(
                    count > 0 && !protected && view.plan.preflight.hold.is_none(),
                    btn("Review selected paths"),
                )
                .clicked()
            {
                view.confirm = true;
                view.page = 0;
            }
            if ui.add_enabled(count > 0, btn("Clear selection")).clicked() {
                view.selected.clear();
            }
        });
    }
    view.page(ui);
    if apply {
        let Outbound::Locations(view) = std::mem::replace(&mut review.outbound, Outbound::Ready)
        else {
            return;
        };
        review.media.audit.invalidate();
        review.start(
            ui.ctx(),
            "Backing up and relocating selected entries…",
            true,
            move |local, desktop| {
                verify_standard_source(desktop)?;
                let selected: Vec<_> = view.selected.into_iter().collect();
                relocate::apply(local, desktop, &view.plan, &selected, view.linked)
                    .map(ResultView::Applied)
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewing_paths_never_preselects_or_bypasses_protection_confirmation_or_a_sync_hold(
    ) -> anyhow::Result<()> {
        let mut selection = Selection::new(relocate::preview_fixture()?);
        assert_eq!(selection.plan.changes.len(), 2);
        assert!(selection.selected.is_empty());
        assert!(!selection.ready(false));
        selection.selected.insert(0);
        assert!(!selection.ready(false));
        selection.confirm = true;
        assert!(!selection.ready(true));
        assert!(selection.ready(false));
        selection.plan.preflight = writeback::preflight::Preflight::synced_for_test(None, "Linked");
        assert!(!selection.ready(false));
        selection.linked = true;
        assert!(selection.ready(false));
        selection.plan.preflight.hold = Some("Sync incomplete".to_owned());
        assert!(!selection.ready(false));
        Ok(())
    }
}
