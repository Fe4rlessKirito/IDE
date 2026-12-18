//! Agent change review: ledger snapshots, review window/panel, per-hunk keep/revert and apply-all.

use super::*;

impl RushApp {
    /// Build reviewable hunks from the agent's change ledger. Used both when a
    /// turn ends and live by the Diff tab (so pre-approval changes show up).
    pub(super) fn review_from_ledger(&self) -> Vec<ReviewFile> {
        let changes = self.change_ledger.snapshot();
        if changes.is_empty() {
            return Vec::new();
        }
        let root = self.active_project_path();
        let mut review = Vec::new();
        for change in changes {
            let after = std::fs::read_to_string(&change.path).unwrap_or_default();
            // Skip files the agent touched but left unchanged.
            if change.before.as_deref() == Some(after.as_str()) {
                continue;
            }
            let before = change.before.clone().unwrap_or_default();
            let hunks = diff_hunks(&before, &after);
            if hunks.is_empty() {
                continue;
            }
            let display = change
                .path
                .strip_prefix(&root)
                .unwrap_or(&change.path)
                .display()
                .to_string()
                .replace('\\', "/");
            review.push(ReviewFile {
                path: change.path.clone(),
                display,
                before: change.before.clone(),
                accepted: vec![true; hunks.len()],
                hunks,
                captured: after,
            });
        }
        review
    }

    pub(super) fn collect_changes(&mut self) {
        let review = self.review_from_ledger();
        if review.is_empty() {
            return;
        }
        self.review = review;
        self.show_review = true;
        self.reload_changed();
        let (added, removed) = self.review_totals();
        self.status = format!(
            "{} file(s) changed · +{added} −{removed}",
            self.review.len()
        );
    }

    pub(super) fn review_totals(&self) -> (usize, usize) {
        (
            self.review.iter().map(ReviewFile::added).sum(),
            self.review.iter().map(ReviewFile::removed).sum(),
        )
    }

    /// Refresh any open tab whose file the agent just edited.
    pub(super) fn reload_changed(&mut self) {
        let files = &mut self.files;
        let review = &self.review;
        for file in files.iter_mut() {
            if let Some(entry) = review.iter().find(|entry| entry.path == file.path) {
                file.buffer = ide_editor::TextBuffer::from_str(&entry.current());
                file.dirty = false;
            }
        }
    }

    /// Write a review entry's accepted set back to disk and refresh its tab.
    /// Uses the atomic applier so an external edit is detected instead of
    /// silently clobbered.
    pub(super) fn write_review_file(&mut self, index: usize) {
        let Some(entry) = self.review.get(index) else {
            return;
        };
        let content = entry.current();
        let path = entry.path.clone();
        let display = entry.display.clone();
        let write = crate::review_apply::PendingWrite {
            existed: path.exists(),
            expected: entry.captured.clone(),
            desired: content.clone(),
            path: path.clone(),
        };
        match crate::review_apply::apply_many(&[write]) {
            Ok(_) => {}
            Err(err) if !err.conflicts.is_empty() => {
                self.report_error(format!(
                    "{display} changed on disk since review — reopen Review to refresh"
                ));
                return;
            }
            Err(err) => {
                let reason = err
                    .write_error
                    .map(|(_, error)| error.to_string())
                    .unwrap_or_default();
                self.report_error(format!("write failed: {reason}"));
                return;
            }
        }
        if let Some(entry) = self.review.get_mut(index) {
            entry.captured = content.clone();
        }
        for file in &mut self.files {
            if file.path == path {
                file.buffer = ide_editor::TextBuffer::from_str(&content);
                file.dirty = false;
            }
        }
        self.refresh_git();
    }

    /// Write every review file in one atomic operation: preflight for conflicts,
    /// then apply all, rolling back on a write failure.
    pub(super) fn review_apply_all(&mut self) {
        if self.review.is_empty() {
            return;
        }
        let writes: Vec<crate::review_apply::PendingWrite> = self
            .review
            .iter()
            .map(|entry| crate::review_apply::PendingWrite {
                existed: entry.path.exists(),
                expected: entry.captured.clone(),
                desired: entry.current(),
                path: entry.path.clone(),
            })
            .collect();
        match crate::review_apply::apply_many(&writes) {
            Ok(outcome) => {
                for entry in &mut self.review {
                    let content = entry.current();
                    entry.captured = content;
                }
                self.reload_changed();
                self.refresh_git();
                self.status = format!("applied {} file(s)", outcome.written);
            }
            Err(err) if !err.conflicts.is_empty() => {
                let names: Vec<String> = err
                    .conflicts
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect();
                self.report_error(format!(
                    "apply blocked — changed on disk: {}",
                    names.join(", ")
                ));
            }
            Err(err) => {
                let reason = err
                    .write_error
                    .map(|(_, error)| error.to_string())
                    .unwrap_or_default();
                self.report_error(format!("apply failed: {reason}"));
            }
        }
    }

    pub(super) fn review_toggle_hunk(&mut self, file: usize, hunk: usize) {
        if let Some(entry) = self.review.get_mut(file) {
            if let Some(keep) = entry.accepted.get_mut(hunk) {
                *keep = !*keep;
            }
        }
        self.write_review_file(file);
        let (added, removed) = self.review_totals();
        self.status = format!("review · +{added} −{removed}");
    }

    pub(super) fn review_keep_file(&mut self, index: usize) {
        if index < self.review.len() {
            let entry = self.review.remove(index);
            self.status = format!("kept {}", entry.display);
        }
        if self.review.is_empty() {
            self.show_review = false;
        }
        self.refresh_git();
    }

    pub(super) fn review_revert_file(&mut self, index: usize) {
        if let Some(entry) = self.review.get_mut(index) {
            entry.accepted.fill(false);
        }
        self.write_review_file(index);
        if let Some(entry) = self.review.get(index) {
            self.status = format!("reverted {}", entry.display);
        }
    }

    pub(super) fn review_window(&mut self, ctx: &egui::Context) {
        if !self.show_review || self.review.is_empty() {
            return;
        }
        let close = modal(ctx, "review", "Review changes", 900.0, |ui| {
            self.review_body(ui);
        });
        if close {
            self.show_review = false;
        }
    }

    /// The review content, shared by the modal and the Review tab.
    /// A permission row for using the signed-in `gh` CLI. Shown in Diff (and the
    /// Browser tab) before any credential-backed GitHub action.
    pub(super) fn github_access_row(&mut self, ui: &mut egui::Ui) {
        if self.git_remote.as_deref().and_then(github_base).is_none() {
            return;
        }
        if self.github_consent() {
            let (text, color) = if let Some(login) = &self.github_login {
                (
                    format!("Using your GitHub CLI login · @{login}"),
                    theme::SYN_STRING,
                )
            } else if self.github_checked {
                (
                    "GitHub CLI unavailable or not signed in — run `gh auth login`".to_string(),
                    theme::MUTED,
                )
            } else {
                ("Checking your GitHub CLI login…".to_string(), theme::MUTED)
            };
            ui.horizontal(|ui| {
                icons::icon(ui, icons::Icon::Dot, 10.0, color);
                ui.label(egui::RichText::new(text).color(theme::MUTED).size(10.5));
            });
            return;
        }
        if self.core.config().ui.github_consent_denied {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("GitHub access is off")
                        .color(theme::MUTED)
                        .size(10.5),
                );
                if theme::ghost_button(ui, "Allow").clicked() {
                    self.set_github_consent(true);
                }
            });
            return;
        }
        theme::card(theme::PANEL_ALT).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                egui::RichText::new("Use your GitHub login?")
                    .strong()
                    .size(12.0),
            );
            ui.label(
                egui::RichText::new(
                    "Rush can use the `gh` CLI and git credentials you are already \
                     signed in with for this repository. Your login is only used \
                     after you allow it.",
                )
                .color(theme::MUTED)
                .size(10.5),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Allow").clicked() {
                    self.set_github_consent(true);
                }
                if theme::ghost_button(ui, "Not now").clicked() {
                    self.set_github_consent(false);
                }
            });
        });
        ui.add_space(4.0);
    }

    pub(super) fn review_body(&mut self, ui: &mut egui::Ui) {
        // Show the agent's changes live, before the turn (and its review modal)
        // finishes. The ledger only grows within a turn, so this is cheap.
        if self.change_ledger.len() != self.review_ledger_seen {
            self.review_ledger_seen = self.change_ledger.len();
            let mut built = self.review_from_ledger();
            // Keep per-hunk decisions when the same file is rebuilt.
            for file in &mut built {
                if let Some(old) = self
                    .review
                    .iter()
                    .find(|old| old.path == file.path && old.before == file.before)
                {
                    if old.accepted.len() == file.accepted.len() {
                        file.accepted = old.accepted.clone();
                    }
                }
            }
            if !built.is_empty() {
                self.review = built;
            }
        }
        let github = self.git_remote.as_deref().and_then(github_base);
        let repo = github
            .as_deref()
            .map(|url| url.trim_start_matches("https://github.com/").to_string());
        let branch = self.git.as_ref().and_then(|git| git.branch.clone());

        self.github_access_row(ui);

        if self.review.is_empty() {
            ui.horizontal(|ui| {
                theme::section_label(ui, "Diff");
                if let Some(branch) = &branch {
                    theme::pill(ui, branch, theme::ACCENT, theme::ACCENT_DIM);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(ui, icons::Icon::Refresh, 26.0, theme::MUTED)
                        .on_hover_text("Refresh git status")
                        .clicked()
                    {
                        self.refresh_git();
                    }
                    if let Some(url) = &github {
                        if theme::ghost_button(ui, "GitHub").clicked() {
                            self.open_github(url);
                        }
                    }
                });
            });
            ui.add_space(8.0);
            let message = match repo {
                Some(repo) => format!("No changes to review yet · {repo}"),
                None => "No changes to review yet.".to_string(),
            };
            ui.label(egui::RichText::new(message).color(theme::MUTED).size(12.0));
            return;
        }
        let mut keep_all = false;
        let mut apply_all = false;
        let mut revert_all = false;
        let mut keep_file = None;
        let mut revert_file = None;
        let mut toggle = None;

        let (added, removed) = (
            self.review.iter().map(ReviewFile::added).sum::<usize>(),
            self.review.iter().map(ReviewFile::removed).sum::<usize>(),
        );
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("{} file(s)", self.review.len()))
                    .strong()
                    .size(13.5),
            );
            ui.label(
                egui::RichText::new(format!("+{added}"))
                    .color(theme::SYN_STRING)
                    .size(12.0),
            );
            ui.label(
                egui::RichText::new(format!("-{removed}"))
                    .color(theme::DANGER)
                    .size(12.0),
            );
            if let Some(branch) = &branch {
                theme::pill(ui, branch, theme::ACCENT, theme::ACCENT_DIM);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(url) = &github {
                    if theme::ghost_button(ui, "GitHub").clicked() {
                        self.open_github(url);
                    }
                }
            });
        });
        if let Some(repo) = &repo {
            ui.label(egui::RichText::new(repo).color(theme::MUTED).size(10.5));
        }

        // The actions live in a footer pinned to the bottom of the panel, so the
        // diff list gets the full height above them.
        egui::TopBottomPanel::bottom("review-actions")
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 0,
            }))
            .show_inside(ui, |ui| {
                ui.separator();
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let label = if self.review_side_by_side {
                        "Unified"
                    } else {
                        "Side by side"
                    };
                    if ui
                        .button(label)
                        .on_hover_text("Toggle between side-by-side and unified")
                        .clicked()
                    {
                        self.review_side_by_side = !self.review_side_by_side;
                    }
                    if theme::ghost_button(ui, "Revert all")
                        .on_hover_text("Discard every change in this review")
                        .clicked()
                    {
                        revert_all = true;
                    }
                    if theme::ghost_button(ui, "Apply all")
                        .on_hover_text("Write every reviewed file (conflict-checked)")
                        .clicked()
                    {
                        apply_all = true;
                    }
                    if ui
                        .button("Keep all")
                        .on_hover_text("Accept every change and clear the review")
                        .clicked()
                    {
                        keep_all = true;
                    }
                });
            });
        ui.add_space(4.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (file_index, file) in self.review.iter().enumerate() {
                    theme::card(theme::PANEL_ALT).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            icons::icon(
                                ui,
                                icons::Icon::for_file(&file.display),
                                14.0,
                                theme::MUTED,
                            );
                            ui.label(egui::RichText::new(&file.display).strong().size(12.5));
                            if file.all_accepted() {
                                icons::icon(ui, icons::Icon::Check, 13.0, theme::SYN_STRING);
                            }
                            ui.label(
                                egui::RichText::new(format!(
                                    "+{} −{}",
                                    file.added(),
                                    file.removed()
                                ))
                                .color(theme::MUTED)
                                .size(11.0),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Revert file").clicked() {
                                        revert_file = Some(file_index);
                                    }
                                    if ui.small_button("Keep file").clicked() {
                                        keep_file = Some(file_index);
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);

                        for (hunk_index, hunk) in file.hunks.iter().enumerate() {
                            let accepted = file.accepted[hunk_index];
                            ui.horizontal(|ui| {
                                let label = if accepted { "Undo" } else { "Keep" };
                                if ui.small_button(label).clicked() {
                                    toggle = Some((file_index, hunk_index));
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "@@ −{} +{}",
                                        hunk.old_len,
                                        hunk.new_lines.len()
                                    ))
                                    .monospace()
                                    .size(10.5)
                                    .color(theme::MUTED),
                                );
                            });
                            let add_tint = egui::Color32::from_rgba_unmultiplied(
                                theme::SYN_STRING.r(),
                                theme::SYN_STRING.g(),
                                theme::SYN_STRING.b(),
                                30,
                            );
                            let del_tint = egui::Color32::from_rgba_unmultiplied(
                                theme::DANGER.r(),
                                theme::DANGER.g(),
                                theme::DANGER.b(),
                                34,
                            );
                            if self.review_side_by_side {
                                let rows = render_hunk_side_by_side(file.base(), hunk, 3);
                                egui::Frame::NONE
                                    .fill(theme::PANEL)
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.columns(2, |cols| {
                                            cols[0].spacing_mut().item_spacing.y = 0.0;
                                            cols[1].spacing_mut().item_spacing.y = 0.0;
                                            for (left, right) in &rows {
                                                let context = left == right;
                                                let (lp, lt, lbg, lc) = match left {
                                                    Some(text) if context => {
                                                        (' ', text.as_str(), None, theme::MUTED)
                                                    }
                                                    Some(text) => (
                                                        '-',
                                                        text.as_str(),
                                                        accepted.then_some(del_tint),
                                                        if accepted {
                                                            theme::TEXT
                                                        } else {
                                                            theme::MUTED
                                                        },
                                                    ),
                                                    None => (' ', "", None, theme::MUTED),
                                                };
                                                let (rp, rt, rbg, rc) = match right {
                                                    Some(text) if context => {
                                                        (' ', text.as_str(), None, theme::MUTED)
                                                    }
                                                    Some(text) => (
                                                        '+',
                                                        text.as_str(),
                                                        accepted.then_some(add_tint),
                                                        if accepted {
                                                            theme::TEXT
                                                        } else {
                                                            theme::MUTED
                                                        },
                                                    ),
                                                    None => (' ', "", None, theme::MUTED),
                                                };
                                                diff_line(&mut cols[0], lp, lt, lbg, lc);
                                                diff_line(&mut cols[1], rp, rt, rbg, rc);
                                            }
                                        });
                                    });
                            } else {
                                egui::Frame::NONE
                                    .fill(theme::PANEL)
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        for line in render_hunk(file.base(), hunk, 3) {
                                            match line {
                                                DiffLine::Add(text) => diff_line(
                                                    ui,
                                                    '+',
                                                    &text,
                                                    accepted.then_some(add_tint),
                                                    if accepted {
                                                        theme::TEXT
                                                    } else {
                                                        theme::MUTED
                                                    },
                                                ),
                                                DiffLine::Remove(text) => diff_line(
                                                    ui,
                                                    '-',
                                                    &text,
                                                    accepted.then_some(del_tint),
                                                    if accepted {
                                                        theme::TEXT
                                                    } else {
                                                        theme::MUTED
                                                    },
                                                ),
                                                DiffLine::Context(text) => {
                                                    diff_line(ui, ' ', &text, None, theme::MUTED)
                                                }
                                            }
                                        }
                                    });
                            }
                            ui.add_space(6.0);
                        }
                    });
                    ui.add_space(6.0);
                }
            });

        if keep_all {
            self.review.clear();
            self.show_review = false;
            self.status = "all changes kept".into();
        }
        if apply_all {
            self.review_apply_all();
        }
        if let Some(index) = keep_file {
            self.review_keep_file(index);
        }
        if let Some(index) = revert_file {
            self.review_revert_file(index);
        }
        if revert_all {
            self.revert_agent_changes();
        }
        if let Some((file, hunk)) = toggle {
            self.review_toggle_hunk(file, hunk);
        }
    }

    /// Turn this turn's change ledger into reviewable hunks.
    /// Restore every file the agent edited this turn to its pre-turn state
    /// (from the change ledger) and refresh the UI.
    pub(super) fn revert_agent_changes(&mut self) {
        let changes = self.change_ledger.snapshot();
        if changes.is_empty() {
            self.status = "nothing to revert".into();
            return;
        }
        let mut reverted = 0;
        for change in &changes {
            let result = match &change.before {
                Some(text) => std::fs::write(&change.path, text.as_bytes()),
                None => std::fs::remove_file(&change.path),
            };
            if result.is_ok() {
                reverted += 1;
            }
            let key = path_key(&change.path);
            if let Some(index) = self
                .files
                .iter()
                .position(|file| path_key(&file.path) == key)
            {
                match &change.before {
                    Some(text) => {
                        self.files[index].buffer = ide_editor::TextBuffer::from_str(text);
                        self.files[index].dirty = false;
                    }
                    None => self.do_close_file(index),
                }
            }
        }
        self.change_ledger.clear();
        self.review.clear();
        self.refresh_git();
        self.status = format!("reverted {reverted} file(s)");
        self.report_success(format!("Reverted {reverted} file(s)"));
    }
}
