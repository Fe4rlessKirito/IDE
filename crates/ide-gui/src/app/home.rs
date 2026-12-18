//! The Home dashboard: project rail, session list, search, and the async project/session loading UI.

use super::*;

impl RushApp {
    /// Claude-style welcome shown when nothing is open and there is no history.
    /// The empty chat's welcome: just the composer, docked near the bottom.
    pub(super) fn home_panel(&mut self, ui: &mut egui::Ui) {
        let area = ui.available_rect_before_wrap();
        let width = (area.width() - 32.0).clamp(320.0, 720.0);
        egui::Area::new(egui::Id::new("welcome-composer-tray"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::CENTER_BOTTOM)
            .fixed_pos(egui::pos2(area.center().x, area.bottom() - 12.0))
            .show(ui.ctx(), |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(16))
                    .inner_margin(egui::Margin {
                        left: 6,
                        right: 6,
                        top: 12,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        self.composer(ui, false);
                    });
            });
    }

    /// The Home surface: a search bar over a projects rail and the session list.
    pub(super) fn home_dashboard(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_size();
        let content = (available.x - 88.0).clamp(600.0, 1080.0);
        let side = ((available.x - content) * 0.5).max(0.0);
        let rail = 258.0;
        let gap = 40.0;
        let region = (content - rail - gap).max(220.0);

        let folder = self
            .active_project
            .and_then(|id| {
                self.core
                    .config()
                    .projects
                    .iter()
                    .find(|project| project.id == id)
                    .map(|project| project.name.clone())
            })
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
            })
            .unwrap_or_else(|| "sessions".into());
        let search_hint = format!("Search sessions in {folder}");

        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(
                egui::vec2(content, available.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(24.0);

                    // The search bar sits above the columns, aligned with the
                    // session list to the right of the projects rail.
                    ui.horizontal(|ui| {
                        ui.add_space(rail + gap);
                        egui::Frame::NONE
                            .fill(theme::PANEL)
                            .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(egui::Margin::symmetric(12, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(region - 24.0);
                                ui.horizontal(|ui| {
                                    icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                                    let response = ui.add(
                                        egui::TextEdit::singleline(&mut self.home_query)
                                            .frame(false)
                                            .hint_text(search_hint.clone())
                                            .desired_width(f32::INFINITY),
                                    );
                                    if response.changed() {
                                        self.home_extra = 0;
                                    }
                                });
                            });
                    });

                    ui.add_space(26.0);

                    ui.horizontal_top(|ui| {
                        // Projects rail.
                        ui.allocate_ui_with_layout(
                            egui::vec2(rail, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("Projects")
                                            .color(theme::MUTED)
                                            .size(12.0),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::FolderPlus,
                                                20.0,
                                                theme::MUTED,
                                            )
                                            .on_hover_text("New project")
                                            .clicked()
                                            {
                                                self.new_project();
                                            }
                                        },
                                    );
                                });
                                ui.add_space(6.0);

                                let mut projects = self.core.config().projects.clone();
                                sort_recent(&mut projects);
                                let mut chosen = None;
                                for project in projects {
                                    let selected = self.active_project == Some(project.id);
                                    let (rect, response) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 30.0),
                                        egui::Sense::click(),
                                    );
                                    // Soft, animated hover: the row lifts off the
                                    // background and gets a faint border instead
                                    // of the old near-invisible PANEL fill.
                                    let hover = ui.ctx().animate_bool_with_time(
                                        ui.id().with(("project-row-hover", project.id)),
                                        response.hovered(),
                                        0.14,
                                    );
                                    if selected || hover > 0.0 {
                                        let fill = if selected {
                                            theme::ELEVATED
                                        } else {
                                            lerp_color(theme::BG, theme::PANEL_ALT, hover)
                                        };
                                        ui.painter().rect_filled(
                                            rect,
                                            egui::CornerRadius::same(7),
                                            fill,
                                        );
                                        if !selected {
                                            let stroke =
                                                lerp_color(theme::BG, theme::BORDER, 0.85 * hover);
                                            ui.painter().rect_stroke(
                                                rect,
                                                egui::CornerRadius::same(7),
                                                egui::Stroke::new(1.0_f32, stroke),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                    }
                                    if response.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    letter_badge(
                                        ui.painter(),
                                        egui::pos2(rect.left() + 16.0, rect.center().y),
                                        &first_letter(&project.name),
                                        project_color(&project.name),
                                    );
                                    ui.painter().text(
                                        egui::pos2(rect.left() + 34.0, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        &project.name,
                                        egui::FontId::proportional(12.5),
                                        theme::TEXT,
                                    );
                                    if response.clicked() {
                                        chosen = Some(project.id);
                                    }
                                }
                                if let Some(id) = chosen {
                                    self.select_project(id);
                                }

                                ui.add_space(18.0);
                                if home_action(ui, icons::Icon::Gear, "Settings") {
                                    self.show_settings = true;
                                }
                                if home_action(ui, icons::Icon::Help, "Help") {
                                    self.show_help = true;
                                }
                            },
                        );

                        ui.add_space(gap);

                        // Sessions.
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new("Today").color(theme::MUTED).size(12.0),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ghost_button(ui, icons::Icon::Edit, "New session") {
                                                self.new_session_from_home();
                                            }
                                        },
                                    );
                                });
                                ui.add_space(8.0);

                                let query = self.home_query.to_lowercase();
                                let mut opened: Option<ide_core::Session> = None;
                                if let Some(project_id) = self.active_project {
                                    let (letter, color) = self
                                        .core
                                        .config()
                                        .projects
                                        .iter()
                                        .find(|project| project.id == project_id)
                                        .map(|project| {
                                            (
                                                first_letter(&project.name),
                                                project_color(&project.name),
                                            )
                                        })
                                        .unwrap_or_else(|| ("?".into(), theme::MUTED));
                                    // FTS-backed when the SQLite store is present:
                                    // resolve the matching ids, then keep that order.
                                    let matched: Option<HashSet<SessionId>> = if query.is_empty() {
                                        None
                                    } else {
                                        Some(
                                            self.core
                                                .search_sessions(project_id, &query)
                                                .into_iter()
                                                .collect(),
                                        )
                                    };
                                    let sessions: Vec<ide_core::Session> = self
                                        .core
                                        .sessions(project_id)
                                        .iter()
                                        .filter(|session| {
                                            matched
                                                .as_ref()
                                                .is_none_or(|set| set.contains(&session.id))
                                        })
                                        .cloned()
                                        .collect();
                                    let loading = self.project_loading == Some(project_id);
                                    if loading {
                                        ui.horizontal(|ui| {
                                            ui.add(egui::Spinner::new().size(12.0));
                                            ui.label(
                                                egui::RichText::new("Loading sessions…")
                                                    .color(theme::MUTED)
                                                    .size(12.0),
                                            );
                                        });
                                        ui.add_space(6.0);
                                    }
                                    if sessions.is_empty() && !loading {
                                        ui.label(
                                            egui::RichText::new("No sessions yet")
                                                .color(theme::MUTED)
                                                .size(12.0),
                                        );
                                    }
                                    // Render at most HOME_PAGE rows per page so a
                                    // huge history doesn't build thousands of rows
                                    // every frame; "Show more" reveals the next page.
                                    const HOME_PAGE: usize = 50;
                                    let shown = HOME_PAGE + self.home_extra;
                                    let total = sessions.len();
                                    for session in sessions.into_iter().take(shown) {
                                        let selected = self.session_id == Some(session.id);
                                        let (rect, response) = ui.allocate_exact_size(
                                            egui::vec2(ui.available_width(), 34.0),
                                            egui::Sense::click(),
                                        );
                                        if selected || response.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                egui::CornerRadius::same(7),
                                                if selected {
                                                    theme::ELEVATED
                                                } else {
                                                    theme::PANEL
                                                },
                                            );
                                        }
                                        letter_badge(
                                            ui.painter(),
                                            egui::pos2(rect.left() + 16.0, rect.center().y),
                                            &letter,
                                            color,
                                        );
                                        ui.painter().text(
                                            egui::pos2(rect.left() + 34.0, rect.center().y),
                                            egui::Align2::LEFT_CENTER,
                                            truncate_chars(&session.title, 64),
                                            egui::FontId::proportional(12.5),
                                            theme::TEXT,
                                        );
                                        if response.clicked() {
                                            opened = Some(session);
                                        }
                                    }
                                    if total > shown
                                        && ghost_button(
                                            ui,
                                            icons::Icon::ChevronDown,
                                            &format!("Show {} more", total - shown),
                                        )
                                    {
                                        self.home_extra += HOME_PAGE;
                                    }
                                } else {
                                    ui.label(
                                        egui::RichText::new("Open a project to see its sessions")
                                            .color(theme::MUTED)
                                            .size(12.0),
                                    );
                                }
                                if let Some(session) = opened {
                                    self.resume_session(session);
                                }
                            },
                        );
                    });
                },
            );
        });
    }
}
