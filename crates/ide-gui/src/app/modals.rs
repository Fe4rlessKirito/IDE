//! The modal shell and the small centered dialogs: quit/close/restore confirmation, new-project/rename, Help, logs and context budget.

use super::composer::context_body;
use super::*;

impl RushApp {
    /// Confirm a chosen folder: add it as a project (optionally renamed) and open it.
    pub(super) fn new_project_modal(&mut self, ctx: &egui::Context) {
        let Some(path) = self.pending_project.clone() else {
            return;
        };
        let mut create = false;
        let mut cancel = false;
        let closed = modal(ctx, "new-project", "New project", 460.0, |ui| {
            ui.label(
                egui::RichText::new("The project folder")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.label(
                egui::RichText::new(path.display().to_string())
                    .monospace()
                    .size(11.5)
                    .color(theme::TEXT),
            );
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Project name").strong().size(12.5));
            ui.add(
                egui::TextEdit::singleline(&mut self.rename_project_name)
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                egui::RichText::new("Defaults to the folder name.")
                    .color(theme::MUTED)
                    .size(10.5),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Create project").clicked() {
                        create = true;
                    }
                });
            });
        });

        if create {
            let name = self.rename_project_name.trim().to_string();
            let id = self.core.open_project(path.clone());
            if !name.is_empty() {
                self.core.config_mut().set_project_name(id, &name);
                self.save_config();
            }
            self.active_project = Some(id);
            self.project_path = path.display().to_string();
            self.resume_newest_session(id);
            self.show_home = false;
            self.status = format!("created project “{name}”");
            self.pending_project = None;
        } else if cancel || closed {
            self.pending_project = None;
        }
    }

    pub(super) fn rename_modal(&mut self, ctx: &egui::Context) {
        if !self.rename_open {
            return;
        }
        let mut submit = false;
        let mut cancel = false;
        let closed = modal(ctx, "rename", "Rename symbol", 420.0, |ui| {
            ui.label(egui::RichText::new("New name").strong().size(12.5));
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.rename_input).desired_width(f32::INFINITY),
            );
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit = true;
            }
            response.request_focus();
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Rename").clicked() {
                        submit = true;
                    }
                });
            });
        });
        if submit {
            self.rename_open = false;
            let name = self.rename_input.clone();
            self.request_rename(name);
        } else if cancel || closed {
            self.rename_open = false;
        }
    }

    /// Offer to restore buffers that were dirty when the app last exited.
    pub(super) fn restore_window(&mut self, ctx: &egui::Context) {
        if self.pending_restore.is_empty() {
            return;
        }
        let count = self.pending_restore.len();
        let names: Vec<String> = self
            .pending_restore
            .iter()
            .map(|backup| {
                backup
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| backup.path.display().to_string())
            })
            .collect();
        let mut restore = false;
        let mut discard = false;
        let mut cancel = false;
        let closed = modal(
            ctx,
            "restore-backups",
            "Recover unsaved changes",
            520.0,
            |ui| {
                let noun = if count == 1 { "file had" } else { "files had" };
                ui.label(
                    egui::RichText::new(format!(
                        "{count} {noun} unsaved changes when Rush last exited."
                    ))
                    .size(13.0),
                );
                ui.add_space(6.0);
                for name in &names {
                    ui.label(egui::RichText::new(name).color(theme::MUTED).size(11.5));
                }
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                    if theme::ghost_button(ui, "Discard").clicked() {
                        discard = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::primary_button(ui, "Restore").clicked() {
                            restore = true;
                        }
                    });
                });
            },
        );

        if restore {
            let backups = std::mem::take(&mut self.pending_restore);
            for backup in backups {
                crate::backup::remove(&backup.path);
                self.open_file(backup.path.clone());
                if let Some(index) = self.files.iter().position(|file| file.path == backup.path) {
                    self.files[index].buffer = ide_editor::TextBuffer::from_str(&backup.text);
                    self.files[index].dirty = true;
                }
            }
            self.status = "restored unsaved changes".into();
        } else if discard {
            for backup in &self.pending_restore {
                crate::backup::remove(&backup.path);
            }
            self.pending_restore.clear();
        } else if cancel || closed {
            // Leave the backups on disk; they are offered again next launch.
            self.pending_restore.clear();
        }
    }

    /// Confirm closing one file that has unsaved edits.
    pub(super) fn close_confirm_window(&mut self, ctx: &egui::Context) {
        let Some(index) = self.pending_close else {
            return;
        };
        if index >= self.files.len() {
            self.pending_close = None;
            return;
        }
        let name = self.files[index]
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "this file".to_string());

        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        let closed = modal(ctx, "close-confirm", "Unsaved changes", 460.0, |ui| {
            ui.label(egui::RichText::new(format!("“{name}” has unsaved changes.")).size(13.0));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Save it before closing?")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if theme::ghost_button(ui, "Discard").clicked() {
                    discard = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Save").clicked() {
                        save = true;
                    }
                });
            });
        });

        if save {
            if self.save_file_at(index) {
                self.do_close_file(index);
            }
            self.pending_close = None;
        } else if discard {
            self.do_close_file(index);
            self.pending_close = None;
        } else if cancel || closed {
            self.pending_close = None;
        }
    }

    /// Confirm quitting while files have unsaved edits.
    pub(super) fn quit_confirm_window(&mut self, ctx: &egui::Context) {
        if !self.pending_quit {
            return;
        }
        let dirty = self.files.iter().filter(|file| file.dirty).count();
        let mut save = false;
        let mut discard = false;
        let mut cancel = false;
        let closed = modal(ctx, "quit-confirm", "Unsaved changes", 480.0, |ui| {
            let noun = if dirty == 1 { "file has" } else { "files have" };
            ui.label(egui::RichText::new(format!("{dirty} {noun} unsaved changes.")).size(13.0));
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Save them before quitting?")
                    .color(theme::MUTED)
                    .size(11.5),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if theme::ghost_button(ui, "Discard all").clicked() {
                    discard = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::primary_button(ui, "Save all").clicked() {
                        save = true;
                    }
                });
            });
        });

        if save {
            self.save_all();
            if self.any_dirty() {
                // A write failed; keep the dialog up and let the user retry.
                return;
            }
            self.pending_quit = false;
            self.allow_quit = true;
            self.flush_scroll();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if discard {
            for file in &self.files {
                if file.dirty {
                    crate::backup::remove(&file.path);
                }
            }
            self.pending_quit = false;
            self.allow_quit = true;
            self.flush_scroll();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if cancel || closed {
            self.pending_quit = false;
        }
    }

    pub(super) fn help_window(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        // Mirror the live (possibly rebound) keys instead of a hardcoded subset.
        let palette = pretty_keys(&self.binding("palette"));
        let save = pretty_keys(&self.binding("save"));
        let close = pretty_keys(&self.binding("close"));
        let find = pretty_keys(&self.binding("find"));
        let send = pretty_keys(&self.binding("send"));
        let terminal = pretty_keys(&self.binding("terminal"));
        // The reference fills this height; the scroll area only kicks in if the
        // window is shorter than it (the modal's centre anchor reports only the
        // first frame's height, so the region is sized explicitly).
        let list_height = (ctx.screen_rect().height() * 0.56).clamp(240.0, 520.0);

        let dismiss = modal(ctx, "help", "Help", 600.0, |ui| {
            ui.label(
                egui::RichText::new(
                    "Chat with the agent on the left, edit in the centre, and open tools on \
                     the right. Shift+Tab switches Plan / Ask / Auto; Esc stops a running turn.",
                )
                .color(theme::MUTED)
                .size(12.0),
            );
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), list_height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.columns(2, |cols| {
                                help_section(
                                    &mut cols[0],
                                    "Getting around",
                                    &[
                                        (palette.as_str(), "Command palette"),
                                        (save.as_str(), "Save file"),
                                        (close.as_str(), "Close file"),
                                        (find.as_str(), "Find in file"),
                                        ("Ctrl+T", "Search workspace symbols"),
                                    ],
                                );
                                help_section(
                                    &mut cols[0],
                                    "Agent",
                                    &[
                                        (send.as_str(), "Send message"),
                                        ("Esc", "Stop / dismiss"),
                                        ("Shift+Tab", "Cycle Plan / Ask / Auto"),
                                    ],
                                );
                                help_section(
                                    &mut cols[0],
                                    "Panels & tools",
                                    &[
                                        ("Ctrl+Alt+R", "Diff / review"),
                                        ("Ctrl+Alt+B", "Browser"),
                                        (terminal.as_str(), "Terminal"),
                                        ("Ctrl+Alt+E", "Explorer"),
                                        ("Ctrl+Alt+M", "Memory graph"),
                                    ],
                                );
                                help_section(
                                    &mut cols[1],
                                    "Code navigation",
                                    &[
                                        ("F12", "Go to definition"),
                                        ("Ctrl+F12", "Type definition"),
                                        ("Ctrl+Shift+F12", "Implementation"),
                                        ("Shift+F12", "Find references"),
                                        ("Ctrl+.", "Code actions / quick fix"),
                                        ("Ctrl+Space", "Completion"),
                                        ("Ctrl+Shift+Space", "Signature help"),
                                        ("Ctrl+Alt+H", "Hover"),
                                    ],
                                );
                                help_section(
                                    &mut cols[1],
                                    "Editing",
                                    &[
                                        ("F2", "Rename symbol"),
                                        ("Shift+Alt+F", "Format document"),
                                        ("Ctrl+Alt+Down", "Add cursor below"),
                                        ("Ctrl+Alt+Up", "Add cursor above"),
                                    ],
                                );
                                help_section(
                                    &mut cols[1],
                                    "Tips",
                                    &[
                                        ("@", "Reference a file or symbol"),
                                        ("+", "Attach the open file"),
                                    ],
                                );
                            });
                        });
                },
            );
        });
        if dismiss {
            self.show_help = false;
        }
    }

    /// The recent-logs viewer (palette → "Show logs").
    pub(super) fn logs_window(&mut self, ctx: &egui::Context) {
        if !self.logs_open {
            return;
        }
        let lines = crate::logbuf::buffer().snapshot();
        let mut export = false;
        let close = modal(ctx, "logs", "Logs", 820.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!("{} line(s), oldest first", lines.len()))
                        .color(theme::MUTED)
                        .size(11.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::ghost_button(ui, "Export logs")
                        .on_hover_text("Save these logs to a file you can share")
                        .clicked()
                    {
                        export = true;
                    }
                });
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(420.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &lines {
                        ui.label(
                            egui::RichText::new(line)
                                .monospace()
                                .size(11.0)
                                .color(theme::TEXT),
                        );
                    }
                });
        });
        if export {
            let dir = ide_core::config::Config::dir().join("logs");
            match crate::logbuf::export(&dir, &lines) {
                Ok(path) => self.report_success(format!(
                    "Exported logs to {}",
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string())
                )),
                Err(err) => self.report_error(format!("log export failed: {err}")),
            }
        }
        if close {
            self.logs_open = false;
        }
    }

    /// The context-budget viewer (palette → "Context budget"): what the agent
    /// last sent, split by source, against the effective input budget.
    pub(super) fn context_window(&mut self, ctx: &egui::Context) {
        if !self.show_context {
            return;
        }
        let prefs_budget = self.core.config().ui.input_budget_tokens;
        let effective =
            self.core
                .config()
                .usable_input_tokens(&self.provider_id, &self.model, prefs_budget);
        let estimate = self.last_estimate;
        let close = modal(ctx, "context-budget", "Context budget", 560.0, |ui| {
            context_body(ui, estimate, effective);
        });
        if close {
            self.show_context = false;
        }
    }
}
