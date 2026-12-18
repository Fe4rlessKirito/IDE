//! Command palette: command list/execution and the searchable popup.

use super::*;

impl RushApp {
    pub(super) fn command_names(&self) -> Vec<&'static str> {
        vec![
            "Save file",
            "Save all files",
            "Close file",
            "New session",
            "Refresh git",
            "Review changes",
            "Toggle terminal",
            "Open browser",
            "Explorer",
            "Search in files",
            "Source control",
            "Problems",
            "Outline",
            "Memory",
            "Go to definition",
            "Find references",
            "Go to type definition",
            "Go to implementation",
            "Code actions",
            "Workspace symbols",
            "Completion",
            "Format document",
            "Rename symbol",
            "Skills & MCP",
            "Fetch models",
            "Test provider",
            "Reconnect MCP",
            "Export session (markdown)",
            "Export session (JSON)",
            "Export config",
            "Import config",
            "Add folder to workspace",
            "Open sample project",
            "Ignore the active file",
            "Ignore the active file's folder",
            "Revert agent changes",
            "Open settings",
            "Agent setup",
            "Show logs",
            "Context budget",
            "Check for updates",
            "Quit",
        ]
    }

    pub(super) fn execute_command(&mut self, ctx: &egui::Context, command: &str) {
        match command {
            "Save file" => self.save_file(),
            "Save all files" => self.save_all(),
            "Close file" => {
                if let Some(index) = self.active_file {
                    self.close_file(index);
                }
            }
            "New session" => {
                if let Some(project_id) = self.active_project {
                    if let Some(session) = self.new_session(project_id, "New session") {
                        self.switch_to_session(session.id);
                        self.chat.clear();
                        self.show_chat_panel = true;
                        self.show_home = false;
                    }
                }
            }
            "Refresh git" => self.refresh_git(),
            "Review changes" => {
                if self.review.is_empty() {
                    self.status = "no changes to review".into();
                } else {
                    self.show_review = true;
                }
            }
            "Toggle terminal" => self.toggle_terminal(),
            "Open browser" => self.open_tool_tab(SidebarTab::Browser),
            "Explorer" => self.open_tool_tab(SidebarTab::Files),
            "Search in files" => self.open_tool_tab(SidebarTab::Search),
            "Source control" => self.open_tool_tab(SidebarTab::Git),
            "Problems" => self.open_tool_tab(SidebarTab::Diagnostics),
            "Outline" => self.open_tool_tab(SidebarTab::Outline),
            "Memory" => self.open_tool_tab(SidebarTab::Memory),
            "Go to definition" => self.request_definition(),
            "Find references" => self.request_references(),
            "Go to type definition" => self.request_type_definition(),
            "Go to implementation" => self.request_implementation(),
            "Code actions" => self.request_code_actions(),
            "Workspace symbols" => {
                self.workspace_symbols_open = true;
                self.workspace_query.clear();
                self.request_workspace_symbols();
            }
            "Completion" => self.request_completion(),
            "Format document" => self.request_format(),
            "Rename symbol" => {
                if self.active_file.is_some() {
                    self.rename_open = true;
                    self.rename_input.clear();
                }
            }
            "Skills & MCP" => self.open_tool_tab(SidebarTab::Tools),
            "Fetch models" => {
                self.fetch_models();
            }
            "Test provider" => {
                self.settings_provider = self.provider_id.clone();
                self.start_probe();
            }
            "Reconnect MCP" => self.reconnect_mcp(),
            "Export session (markdown)" => self.export_session(true),
            "Export session (JSON)" => self.export_session(false),
            "Export config" => self.export_config(),
            "Import config" => self.import_config(),
            "Add folder to workspace" => self.add_workspace_folder(),
            "Open sample project" => self.open_sample_project(),
            "Ignore the active file" => self.ignore_active(false),
            "Ignore the active file's folder" => self.ignore_active(true),
            "Revert agent changes" => self.revert_agent_changes(),
            "Open settings" => self.show_settings = true,
            "Agent setup" => {
                self.show_settings = false;
                self.show_agent_setup = true;
                self.agent_setup_step = self.core.config().ui.agent_setup_step.min(2) as usize;
            }
            "Show logs" => self.logs_open = true,
            "Context budget" => self.show_context = true,
            "Check for updates" => self.check_for_updates(),
            "Quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            _ => {}
        }
    }

    pub(super) fn palette(&mut self, ctx: &egui::Context) {
        if !self.palette_open {
            return;
        }

        let query = self.palette_query.to_lowercase();
        let mut entries: Vec<PaletteEntry> = self
            .command_names()
            .into_iter()
            .filter(|command| query.is_empty() || command.to_lowercase().contains(&query))
            .map(PaletteEntry::Command)
            .collect();
        // File mode: a non-empty query also lists matching files in the project.
        if !query.trim().is_empty() {
            let root = self.active_project_path();
            for path in find_files(&root, &query, 40, &self.project_settings.ignore) {
                let label = path
                    .strip_prefix(&root)
                    .unwrap_or(&path)
                    .display()
                    .to_string()
                    .replace('\\', "/");
                entries.push(PaletteEntry::File { path, label });
            }
        }

        let mut chosen: Option<PaletteEntry> = None;
        let drop = 170.0 - ctx.screen_rect().height() * 0.5;

        let close = modal_at(ctx, "palette", "Command palette", 560.0, drop, |ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.palette_query)
                    .hint_text("type a command or file…")
                    .desired_width(f32::INFINITY),
            );
            response.request_focus();
            if response.changed() {
                self.palette_index = 0;
            }

            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    if entries.is_empty() {
                        ui.label(
                            egui::RichText::new("no matches")
                                .color(theme::MUTED)
                                .size(12.0),
                        );
                    }
                    for (index, entry) in entries.iter().enumerate() {
                        let selected = index == self.palette_index;
                        match entry {
                            PaletteEntry::Command(command) => {
                                if ui.selectable_label(selected, *command).clicked() {
                                    chosen = Some(PaletteEntry::Command(command));
                                }
                            }
                            PaletteEntry::File { path, label } => {
                                if ui.selectable_label(selected, label).clicked() {
                                    chosen = Some(PaletteEntry::File {
                                        path: path.clone(),
                                        label: label.clone(),
                                    });
                                }
                            }
                        }
                    }
                });

            if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                self.palette_index = (self.palette_index + 1).min(entries.len().saturating_sub(1));
            }
            if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                self.palette_index = self.palette_index.saturating_sub(1);
            }
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(entry) = entries.get(self.palette_index) {
                    chosen = Some(match entry {
                        PaletteEntry::Command(command) => PaletteEntry::Command(command),
                        PaletteEntry::File { path, label } => PaletteEntry::File {
                            path: path.clone(),
                            label: label.clone(),
                        },
                    });
                }
            }
        });

        if let Some(entry) = chosen {
            match entry {
                PaletteEntry::Command(command) => self.execute_command(ctx, command),
                PaletteEntry::File { path, .. } => self.open_file(path),
            }
            self.palette_open = false;
            self.palette_query.clear();
        } else if close || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.palette_open = false;
            self.palette_query.clear();
        }
    }

    // ---------------------------------------------------------------------
    // UI
    // ---------------------------------------------------------------------
}
