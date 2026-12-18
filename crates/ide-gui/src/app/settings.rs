//! Settings page and sections: General, Appearance, Controls, Extensions/MCP, Languages, Skills, About; save-all and keybinding access.

use super::*;

impl RushApp {
    /// The full-window Settings surface: a left nav column and a content pane.
    /// Settings is general-only — providers, models and API keys live in the
    /// model picker and the Integrations manager.
    pub(super) fn settings_page(&mut self, ui: &mut egui::Ui) {
        let mut prefs = self.core.config().ui.clone();
        let snapshot = prefs.clone();
        let mut back = false;
        let area = ui.available_size();

        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(220.0, area.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(10.0);
                    if home_action(ui, icons::Icon::ArrowLeft, "Back to app") {
                        back = true;
                    }
                    ui.add_space(10.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_query)
                            .hint_text("Search settings")
                            .desired_width(190.0),
                    );
                    ui.add_space(8.0);
                    if self.settings_query.trim().is_empty() {
                        for section in SettingsSection::ALL {
                            if settings_nav_item(
                                ui,
                                section.label(),
                                self.settings_section == section,
                            ) {
                                self.settings_section = section;
                            }
                        }
                    } else {
                        let results = settings_search(&self.settings_query);
                        if results.is_empty() {
                            ui.label(
                                egui::RichText::new("No matches")
                                    .color(theme::MUTED)
                                    .size(11.5),
                            );
                        }
                        let mut jump = None;
                        for (label, section) in results {
                            if settings_nav_item(ui, label, false) {
                                jump = Some(section);
                            }
                        }
                        if let Some(section) = jump {
                            self.settings_section = section;
                            self.settings_query.clear();
                        }
                    }
                },
            );
            ui.add_space(6.0);
            let content_width = (ui.available_width() - 8.0).clamp(320.0, 760.0);
            ui.allocate_ui_with_layout(
                egui::vec2(content_width, area.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add_space(10.0);
                            match self.settings_section {
                                SettingsSection::General => self.settings_general(ui, &mut prefs),
                                SettingsSection::Appearance => {
                                    self.settings_appearance(ui, &mut prefs)
                                }
                                SettingsSection::Controls => self.settings_controls(ui),
                                SettingsSection::Extensions => self.settings_extensions(ui),
                                SettingsSection::Languages => self.settings_languages(ui),
                                SettingsSection::Skills => self.settings_skills(ui),
                                SettingsSection::About => self.settings_about(ui),
                            }
                        });
                },
            );
        });

        if prefs != snapshot {
            self.mode = AgentMode::from_key(&prefs.default_mode);
            self.show_extras = prefs.show_side_panel;
            self.reduce_motion = prefs.reduce_motion;
            if prefs.github_consent != snapshot.github_consent {
                self.github_login = None;
                self.github_checked = false;
                self.github_check_rx = None;
            }
            // Re-apply the theme when accessibility preferences change.
            if prefs.high_contrast != snapshot.high_contrast
                || prefs.text_scale != snapshot.text_scale
            {
                theme::apply_prefs(ui.ctx(), prefs.high_contrast, prefs.text_scale);
            }
            self.core.config_mut().ui = prefs;
            self.save_config();
        }
        if back {
            self.show_settings = false;
        }
    }

    pub(super) fn settings_general(&mut self, ui: &mut egui::Ui, prefs: &mut UiPrefs) {
        self.settings_heading(ui, "General", "Startup and default behavior");
        self.settings_toggle_row(
            ui,
            "Reopen the last project on launch",
            "Otherwise Rush starts on Home.",
            &mut prefs.reopen_last_project,
        );
        self.settings_toggle_row(
            ui,
            "Show the side panel on startup",
            "The tools panel beside the chat.",
            &mut prefs.show_side_panel,
        );
        self.settings_toggle_row(
            ui,
            "Use my GitHub login",
            "Lets Diff and Browser use the gh CLI and git credentials you are signed in with.",
            &mut prefs.github_consent,
        );
        self.settings_toggle_row(
            ui,
            "Agent memory",
            "Lets the agent keep project notes (committed) and app-wide preferences. Off removes the memory tools and skips the prompt block.",
            &mut prefs.memory,
        );
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Default autonomy mode")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("Plan declines edits, Ask prompts, Auto applies.")
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = match prefs.default_mode.as_str() {
                    "plan" => "Plan",
                    "auto" => "Auto",
                    _ => "Ask",
                };
                egui::ComboBox::from_id_salt("settings-mode")
                    .selected_text(label)
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut prefs.default_mode, "plan".to_string(), "Plan");
                        ui.selectable_value(&mut prefs.default_mode, "ask".to_string(), "Ask");
                        ui.selectable_value(&mut prefs.default_mode, "auto".to_string(), "Auto");
                    });
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Input budget")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new(
                        "Auto uses the model's context window minus a reply reserve; pick a value to cap it.",
                    )
                    .color(theme::MUTED)
                    .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("settings-budget")
                    .selected_text(if prefs.input_budget_tokens == 0 {
                        "Auto (model context)".to_string()
                    } else {
                        format!("{}k tokens", prefs.input_budget_tokens / 1000)
                    })
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut prefs.input_budget_tokens,
                            0,
                            "Auto (model context)",
                        );
                        for k in [16u32, 32, 48, 64, 96, 128] {
                            ui.selectable_value(
                                &mut prefs.input_budget_tokens,
                                k * 1000,
                                format!("{k}k tokens"),
                            );
                        }
                    });
            });
        });
        let context = self
            .core
            .config()
            .context_tokens(&self.provider_id, &self.model);
        let effective = self.core.config().usable_input_tokens(
            &self.provider_id,
            &self.model,
            prefs.input_budget_tokens,
        );
        ui.label(
            egui::RichText::new(format!(
                "{} context window · {}k effective input budget",
                format_tokens(context),
                effective / 1000
            ))
            .color(theme::MUTED)
            .size(11.0),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Fold old context")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new(
                        "Older turns move to a searchable archive (the full chat is kept) so the \
                         model keeps almost its whole window for the live task.",
                    )
                    .color(theme::MUTED)
                    .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut prefs.fold_context, "");
            });
        });
        if prefs.fold_context {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Fold at")
                        .color(theme::MUTED)
                        .size(11.0),
                );
                egui::ComboBox::from_id_salt("settings-fold-trigger")
                    .selected_text(format!("{}% of budget", prefs.fold_trigger_pct))
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for pct in [80u32, 85, 90, 92, 95] {
                            ui.selectable_value(
                                &mut prefs.fold_trigger_pct,
                                pct,
                                format!("{pct}% of budget"),
                            );
                        }
                    });
                ui.label(
                    egui::RichText::new("keep last")
                        .color(theme::MUTED)
                        .size(11.0),
                );
                egui::ComboBox::from_id_salt("settings-fold-keep")
                    .selected_text(format!("{} turns", prefs.keep_recent_groups))
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for groups in [3u32, 5, 8, 12] {
                            ui.selectable_value(
                                &mut prefs.keep_recent_groups,
                                groups,
                                format!("{groups} turns"),
                            );
                        }
                    });
                ui.label(egui::RichText::new("target").color(theme::MUTED).size(11.0));
                egui::ComboBox::from_id_salt("settings-fold-target")
                    .selected_text(format!("{}%", prefs.fold_target_pct))
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        for pct in [10u32, 20, 30, 40] {
                            ui.selectable_value(&mut prefs.fold_target_pct, pct, format!("{pct}%"));
                        }
                    });
            });
        }
        ui.add_space(12.0);
        if ui.button("Run agent setup again").clicked() {
            self.show_agent_setup = true;
            self.agent_setup_step = self.core.config().ui.agent_setup_step.min(2) as usize;
            self.show_settings = false;
        }
        ui.add_space(8.0);
    }

    pub(super) fn settings_appearance(&mut self, ui: &mut egui::Ui, prefs: &mut UiPrefs) {
        self.settings_heading(ui, "Appearance", "Theme, text size and motion");
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Theme")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("Warm dark, one terracotta accent.")
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new("Warm dark")
                        .color(theme::MUTED)
                        .size(12.0),
                );
            });
        });
        ui.add_space(8.0);
        self.settings_toggle_row(
            ui,
            "High contrast",
            "Pure-black surfaces, brighter borders and text, thicker focus strokes.",
            &mut prefs.high_contrast,
        );
        ui.add_space(4.0);
        // Text / UI scale.
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Text size")
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(
                    egui::RichText::new("Scales the whole interface.")
                        .color(theme::MUTED)
                        .size(11.0),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add(
                    egui::Slider::new(&mut prefs.text_scale, 0.8..=1.6)
                        .fixed_decimals(2)
                        .suffix("×"),
                );
            });
        });
        ui.add_space(8.0);
        self.settings_toggle_row(
            ui,
            "Reduce motion",
            "Disable the side-panel slide animation.",
            &mut prefs.reduce_motion,
        );
    }

    pub(super) fn settings_controls(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "Controls", "Keyboard shortcuts");

        // Rebindable actions (persisted in `UiPrefs::keybindings`).
        let editable = [
            ("save", "Save the active file"),
            ("close", "Close the active file"),
            ("palette", "Command palette"),
            ("find", "Find in the file"),
            ("send", "Send the message"),
            ("terminal", "Toggle the terminal"),
        ];
        ui.label(
            egui::RichText::new("Rebind (e.g. ctrl+shift+s)")
                .color(theme::MUTED)
                .size(11.0),
        );
        ui.add_space(4.0);
        let mut changed = false;
        egui::Grid::new("settings-keybindings")
            .num_columns(2)
            .spacing([28.0, 7.0])
            .show(ui, |ui| {
                for (action, label) in editable {
                    let mut spec = self.binding(action);
                    if ui
                        .add_sized(
                            egui::vec2(170.0, 24.0),
                            egui::TextEdit::singleline(&mut spec).font(egui::TextStyle::Monospace),
                        )
                        .changed()
                    {
                        self.core
                            .config_mut()
                            .ui
                            .keybindings
                            .insert(action.to_string(), spec.trim().to_string());
                        changed = true;
                    }
                    ui.label(egui::RichText::new(label).color(theme::MUTED).size(12.0));
                    ui.end_row();
                }
            });
        if changed {
            self.save_config();
        }

        // Report shortcut conflicts (same key bound to two actions). Editable
        // actions only — the fixed list below is unique by construction.
        let effective: Vec<(String, String)> = editable
            .iter()
            .map(|(action, _)| ((*action).to_string(), self.binding(action)))
            .collect();
        let pairs: Vec<(&str, &str)> = effective
            .iter()
            .map(|(action, spec)| (action.as_str(), spec.as_str()))
            .collect();
        for conflict in keybinding_conflicts(&pairs) {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!("⚠ {conflict}"))
                    .color(theme::WARN)
                    .size(11.0),
            );
        }

        ui.add_space(10.0);
        ui.label(
            egui::RichText::new("Fixed shortcuts")
                .color(theme::MUTED)
                .size(11.0),
        );
        ui.add_space(2.0);

        let rows = [
            ("Ctrl+P", "Command palette"),
            ("Ctrl+S", "Save the active file"),
            ("Ctrl+W", "Close the active file"),
            ("Ctrl+`", "Toggle the terminal"),
            ("Ctrl+Alt+R", "Open the diff tab"),
            ("Ctrl+Alt+B", "Toggle the browser tab"),
            ("Ctrl+Alt+T", "Toggle the terminal tab"),
            ("Ctrl+Alt+E", "Toggle the explorer tab"),
            ("Ctrl+Alt+M", "Open the memory tab"),
            ("Ctrl+Alt+H", "Hover at the cursor"),
            ("F12", "Go to definition"),
            ("Ctrl+F12", "Go to type definition"),
            ("Ctrl+Shift+F12", "Go to implementation"),
            ("Shift+F12", "Find references"),
            ("Ctrl+T", "Workspace symbols"),
            ("Ctrl+.", "Code actions / quick fix"),
            ("Ctrl+Space", "Completion"),
            ("Ctrl+Shift+Space", "Signature help"),
            ("F2", "Rename symbol"),
            ("Shift+Alt+F", "Format document"),
            ("Ctrl+Alt+Down", "Add cursor below"),
            ("Ctrl+Alt+Up", "Add cursor above"),
            ("Ctrl+Enter", "Send the message"),
            ("Shift+Tab", "Cycle Plan / Ask / Auto"),
            ("Esc", "Stop the running turn / dismiss"),
        ];
        egui::Grid::new("settings-shortcuts")
            .num_columns(2)
            .spacing([28.0, 7.0])
            .show(ui, |ui| {
                for (key, action) in rows {
                    ui.label(
                        egui::RichText::new(key)
                            .monospace()
                            .size(12.0)
                            .color(theme::TEXT),
                    );
                    ui.label(egui::RichText::new(action).color(theme::MUTED).size(12.0));
                    ui.end_row();
                }
            });
    }

    pub(super) fn settings_extensions(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "Extensions", "MCP servers the agent can call");
        let servers = self.core.mcp_servers().to_vec();
        let mut remove_mcp = None;
        if servers.is_empty() {
            ui.label(
                egui::RichText::new("No servers configured yet.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        }
        for (index, server) in servers.iter().enumerate() {
            let label = match server.transport {
                McpTransportKind::Http => {
                    format!(
                        "{} (http) {}",
                        server.name,
                        server.url.as_deref().unwrap_or("")
                    )
                }
                McpTransportKind::Stdio => format!(
                    "{} (stdio) {}",
                    server.name,
                    server.command.as_deref().unwrap_or("")
                ),
            };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(label).size(12.0));
                if ui.small_button("×").clicked() {
                    remove_mcp = Some(index);
                }
            });
        }
        if let Some(index) = remove_mcp {
            self.core.remove_mcp_server(index);
            self.reconnect_mcp();
        }
        ui.add_space(12.0);
        ui.label(egui::RichText::new("Add a server").strong().size(13.0));
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.new_mcp_name)
                    .hint_text("name")
                    .desired_width(110.0),
            );
            ui.checkbox(&mut self.new_mcp_http, "http");
        });
        ui.horizontal(|ui| {
            if self.new_mcp_http {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_mcp_url)
                        .hint_text("https://host/mcp")
                        .desired_width(300.0),
                );
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_mcp_command)
                        .hint_text("command")
                        .desired_width(140.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_mcp_args)
                        .hint_text("args")
                        .desired_width(200.0),
                );
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Add server").clicked() {
                self.add_mcp_server_from_fields();
                self.reconnect_mcp();
            }
            if ui.button("Reconnect").clicked() {
                self.reconnect_mcp();
            }
            ui.label(
                egui::RichText::new(format!("{} tools available", self.core.tool_count()))
                    .color(theme::MUTED)
                    .size(11.5),
            );
        });
    }

    pub(super) fn settings_languages(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(
            ui,
            "Languages",
            "Language servers for diagnostics and navigation",
        );

        let mut servers = self.core.config().lsp_servers.clone();
        let mut remove: Option<usize> = None;
        let mut add = false;
        let mut changed = false;

        if servers.is_empty() {
            ui.label(
                egui::RichText::new("No language servers configured.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            ui.add_space(6.0);
        }

        for (index, server) in servers.iter_mut().enumerate() {
            egui::Frame::NONE
                .fill(theme::PANEL)
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if toggle_switch(ui, server.enabled) {
                            server.enabled = !server.enabled;
                            changed = true;
                        }
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut server.language)
                                    .hint_text("language id")
                                    .desired_width(120.0),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut server.command)
                                    .hint_text("command")
                                    .desired_width(240.0),
                            )
                            .changed();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::icon_button(ui, icons::Icon::Close, 18.0, theme::MUTED)
                                .on_hover_text("Remove")
                                .clicked()
                            {
                                remove = Some(index);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("args").color(theme::MUTED).size(10.5));
                        let mut args = server.args.join(" ");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut args)
                                    .hint_text("--stdio")
                                    .desired_width(320.0),
                            )
                            .changed()
                        {
                            server.args = args.split_whitespace().map(str::to_string).collect();
                            changed = true;
                        }
                    });
                });
            ui.add_space(6.0);
        }

        if theme::ghost_button(ui, "Add language server").clicked() {
            add = true;
        }
        let reload = theme::ghost_button(ui, "Reload servers").clicked();

        if let Some(index) = remove {
            servers.remove(index);
            changed = true;
        }
        if add {
            servers.push(LspServerConfig {
                language: String::new(),
                command: String::new(),
                args: Vec::new(),
                enabled: true,
            });
            changed = true;
        }
        if changed {
            self.core.config_mut().lsp_servers = servers;
            self.save_config();
        }
        if reload {
            self.lsp = None;
            self.ensure_lsp();
        }

        ui.add_space(10.0);
        if let Some(status) = &self.lsp_status {
            ui.label(egui::RichText::new(status).color(theme::MUTED).size(11.0));
        }
        ui.label(
            egui::RichText::new(
                "Servers are launched on demand and must be on PATH. Changes take effect on reload.",
            )
            .color(theme::MUTED)
            .size(10.5),
        );
    }

    pub(super) fn settings_skills(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "Skills", "Instruction packs the agent can follow");
        let skills: Vec<(String, String)> = self
            .core
            .skills()
            .skills()
            .iter()
            .map(|skill| (skill.name.clone(), skill.description.clone()))
            .collect();
        if skills.is_empty() {
            ui.label(
                egui::RichText::new("No skills discovered. Add a SKILL.md to a skills directory.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }
        for (name, description) in skills {
            ui.label(
                egui::RichText::new(name)
                    .strong()
                    .size(12.5)
                    .color(theme::TEXT),
            );
            if !description.trim().is_empty() {
                ui.label(
                    egui::RichText::new(description)
                        .color(theme::MUTED)
                        .size(11.0),
                );
            }
            ui.add_space(6.0);
        }
    }

    pub(super) fn settings_about(&mut self, ui: &mut egui::Ui) {
        self.settings_heading(ui, "About", "Rush IDE");
        ui.label(
            egui::RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                .color(theme::TEXT)
                .size(12.5),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(
                "A fast, Windows-first coding IDE with its own rope editor core and a built-in \
                 coding agent. Bring your own provider API keys — there are no accounts.",
            )
            .color(theme::MUTED)
            .size(12.0),
        );

        ui.add_space(16.0);
        ui.label(
            egui::RichText::new("Updates")
                .strong()
                .color(theme::TEXT)
                .size(13.0),
        );
        ui.label(
            egui::RichText::new("GitHub repository to check for updates (owner/name).")
                .color(theme::MUTED)
                .size(11.5),
        );
        let mut repo = self.core.config().ui.update_repo.clone();
        let changed = ui
            .add(
                egui::TextEdit::singleline(&mut repo)
                    .hint_text("owner/name")
                    .desired_width(260.0),
            )
            .changed();
        if changed {
            self.core.config_mut().ui.update_repo = repo;
            self.save_config();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Check for updates").clicked() {
                self.check_for_updates();
            }
            if self.update_checking {
                ui.label(
                    egui::RichText::new("checking…")
                        .color(theme::MUTED)
                        .size(11.5),
                );
            } else if !self.status.is_empty() {
                ui.label(
                    egui::RichText::new(self.status.clone())
                        .color(theme::MUTED)
                        .size(11.5),
                );
            }
        });
    }

    pub(super) fn settings_heading(&self, ui: &mut egui::Ui, title: &str, subtitle: &str) {
        ui.label(
            egui::RichText::new(title)
                .strong()
                .size(18.0)
                .color(theme::TEXT),
        );
        ui.label(egui::RichText::new(subtitle).color(theme::MUTED).size(12.0));
        ui.add_space(16.0);
    }

    pub(super) fn settings_toggle_row(
        &self,
        ui: &mut egui::Ui,
        title: &str,
        subtitle: &str,
        value: &mut bool,
    ) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT),
                );
                ui.label(egui::RichText::new(subtitle).color(theme::MUTED).size(11.0));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if toggle_switch(ui, *value) {
                    *value = !*value;
                }
            });
        });
        ui.add_space(8.0);
    }

    /// The key spec for an action: the user's override or the built-in default.
    pub(super) fn binding(&self, action: &str) -> String {
        if let Some(spec) = self.core.config().ui.keybindings.get(action) {
            if !spec.trim().is_empty() {
                return spec.clone();
            }
        }
        default_binding(action).to_string()
    }

    pub(super) fn add_mcp_server_from_fields(&mut self) {
        let name = self.new_mcp_name.trim().to_string();
        if name.is_empty() {
            self.report_error("mcp server needs a name");
            return;
        }
        let transport = if self.new_mcp_http {
            McpTransportKind::Http
        } else {
            McpTransportKind::Stdio
        };
        let command = if self.new_mcp_http {
            None
        } else {
            nonempty(&self.new_mcp_command)
        };
        let url = if self.new_mcp_http {
            nonempty(&self.new_mcp_url)
        } else {
            None
        };
        let args = self
            .new_mcp_args
            .split_whitespace()
            .map(str::to_string)
            .collect();

        self.core.add_mcp_server(McpServerConfig {
            name,
            enabled: true,
            transport,
            command,
            args,
            env: Vec::new(),
            url,
            description: None,
        });

        self.new_mcp_name.clear();
        self.new_mcp_command.clear();
        self.new_mcp_args.clear();
        self.new_mcp_url.clear();
    }

    pub(super) fn reconnect_mcp(&mut self) {
        let configs: Vec<McpServerConfig> = self
            .core
            .mcp_servers()
            .iter()
            .filter(|server| server.enabled)
            .cloned()
            .collect();
        self.mcp_rx = Some(spawn_mcp_connect(configs));
        self.status = "connecting mcp…".into();
        // The daemon connects MCP servers at boot; push the new config and
        // restart it so its turns see the change too.
        if self.daemon {
            self.save_config();
            self.restart_daemon();
        }
    }

    pub(super) fn save_all(&mut self) {
        let mut saved = 0;
        for file in &mut self.files {
            if file.dirty && std::fs::write(&file.path, file.buffer.text().as_bytes()).is_ok() {
                file.dirty = false;
                crate::backup::remove(&file.path);
                saved += 1;
            }
        }
        self.status = format!("saved {saved} file(s)");
    }
}

/// Settings entries whose label or keywords contain `query`.
pub(super) fn settings_search(query: &str) -> Vec<(&'static str, SettingsSection)> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    SETTINGS_INDEX
        .iter()
        .filter(|(label, keywords, _)| {
            label.to_lowercase().contains(&needle) || keywords.to_lowercase().contains(&needle)
        })
        .map(|(label, _, section)| (*label, *section))
        .collect()
}

/// Spawn a background thread that connects all configured MCP servers and
/// reports the resulting tool adapters back to the UI.
pub(super) fn spawn_mcp_connect(configs: Vec<McpServerConfig>) -> Receiver<McpResult> {
    let (tx, rx) = std::sync::mpsc::channel::<McpResult>();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|runtime| {
                runtime.block_on(ide_agent::connect_with_discovery(
                    &configs,
                    ide_agent::MCP_DISCOVERY_THRESHOLD,
                ))
            })
            .map_err(|err| err.to_string());

        let message = match result {
            Ok(result) => McpResult {
                direct: result.direct,
                discovery: result.discovery,
                errors: result.errors,
            },
            Err(err) => McpResult {
                direct: Vec::new(),
                discovery: None,
                errors: vec![("<runtime>".to_string(), err)],
            },
        };
        let _ = tx.send(message);
    });
    rx
}
