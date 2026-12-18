//! Right-hand tools panel contents: explorer tree, search, source control, tools/MCP, terminal, browser, problems, outline and memory.

use super::*;

impl RushApp {
    pub(super) fn ensure_terminal(&mut self) {
        if self.terminal.is_some() {
            return;
        }
        let cwd = self.active_project_path();
        match Terminal::spawn(&cwd, 100, 24) {
            Ok(terminal) => {
                self.terminal = Some(terminal);
            }
            Err(err) => self.report_error(format!("terminal: {err}")),
        }
    }

    /// Bring the terminal forward in the extras panel (Ctrl+`).
    pub(super) fn toggle_terminal(&mut self) {
        self.open_tool_tab(SidebarTab::Terminal);
        self.ensure_terminal();
        self.terminal_focus = true;
        self.terminal_scroll = 0;
    }

    pub(super) fn render_terminal(&mut self, ui: &mut egui::Ui) {
        let mut scroll = self.terminal_scroll;
        // Wheel scrolls back through the screen buffer.
        let wheel = ui.input(|i| i.raw_scroll_delta.y);
        let input_id = ui.id().with("terminal-input");
        self.terminal_input_id = Some(input_id);
        let Some(term) = self.terminal.as_mut() else {
            return;
        };
        // Shell output arrives on a reader thread; poll it at ~20 fps so the
        // prompt and command output appear without needing mouse movement.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
        if term.drain() {
            ui.ctx().request_repaint();
        }

        let font = egui::FontId::monospace(12.5);
        let (char_w, line_h) = ui.fonts(|f| {
            (
                f.glyph_width(&font, 'M').max(1.0),
                f.row_height(&font).max(1.0),
            )
        });
        let available = ui.available_size();
        let cols = ((available.x / char_w).floor() as u16).max(2);
        let rows = ((available.y / line_h).floor() as u16).max(2);
        if (cols, rows) != (term.cols(), term.rows()) {
            term.resize(cols, rows);
        }

        let scrollback = term.screen().scrollback_len();
        if wheel != 0.0 {
            let step = ((wheel.abs() / 24.0).ceil() as usize).max(1);
            if wheel > 0.0 {
                scroll = (scroll + step).min(scrollback);
            } else {
                scroll = scroll.saturating_sub(step);
            }
        }
        scroll = scroll.min(scrollback);
        let start = scrollback - scroll;

        let (rect, _) = ui.allocate_exact_size(available, egui::Sense::hover());
        let response = ui
            .interact(rect, input_id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::Text);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, theme::BG);

        let rows_n = term.screen().rows();
        for row in 0..rows_n {
            let cells = term.screen().row_cells(start + row);
            let y = rect.top() + row as f32 * line_h;
            let mut begin = 0;
            while begin < cells.len() {
                let style = cells[begin].style;
                let mut end = begin + 1;
                while end < cells.len() && cells[end].style == style {
                    end += 1;
                }
                let text: String = cells[begin..end].iter().map(|cell| cell.ch).collect();
                let (fg, bg) = resolve_terminal_style(style);
                let x = rect.left() + begin as f32 * char_w;
                let width = (end - begin) as f32 * char_w;
                if bg != theme::BG {
                    painter.rect_filled(
                        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, line_h)),
                        0.0,
                        bg,
                    );
                }
                if !text.trim().is_empty() {
                    painter.text(
                        egui::pos2(x, y),
                        egui::Align2::LEFT_TOP,
                        text,
                        font.clone(),
                        fg,
                    );
                }
                if style.underline {
                    painter.line_segment(
                        [
                            egui::pos2(x, y + line_h - 1.0),
                            egui::pos2(x + width, y + line_h - 1.0),
                        ],
                        egui::Stroke::new(1.0_f32, fg),
                    );
                }
                begin = end;
            }
        }

        if term.screen().cursor_visible() && scroll == 0 {
            let (row, col) = term.screen().cursor();
            let x = rect.left() + col as f32 * char_w;
            let y = rect.top() + row as f32 * line_h;
            painter.rect_filled(
                egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(2.0, line_h)),
                0.0,
                theme::TEXT.gamma_multiply(0.85),
            );
        }

        // Keyboard input when focused. Using the response's own id makes egui's
        // focus bookkeeping stable across frames.
        if response.clicked() || response.double_clicked() {
            response.request_focus();
        }
        let focused = response.has_focus();
        if !focused {
            painter.text(
                egui::pos2(rect.right() - 8.0, rect.top() + 6.0),
                egui::Align2::RIGHT_TOP,
                "click to type",
                egui::FontId::proportional(10.0),
                theme::MUTED.gamma_multiply(0.8),
            );
        }
        if focused {
            let events = ui.input(|i| i.events.clone());
            let mut bytes = Vec::new();
            for event in events {
                match event {
                    egui::Event::Text(text) => bytes.extend_from_slice(text.as_bytes()),
                    egui::Event::Paste(text) => bytes.extend_from_slice(text.as_bytes()),
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if let Some(sequence) = key_sequence(key, modifiers) {
                            bytes.extend_from_slice(&sequence);
                        }
                    }
                    _ => {}
                }
            }
            if !bytes.is_empty() {
                term.input(&bytes);
                scroll = 0;
            }
        }

        if wheel != 0.0 {
            ui.ctx().request_repaint();
        }
        self.terminal_scroll = scroll;
    }

    /// Scan the project for lines containing `search_query`.
    pub(super) fn run_search(&mut self) {
        let query = self.search_query.trim().to_string();
        if query.chars().count() < 2 {
            self.search_results.clear();
            self.report_error("search needs at least 2 characters");
            return;
        }
        let root = self.active_project_path();
        self.search_results = collect_hits(
            &root,
            &query,
            self.search_case,
            400,
            &self.project_settings.ignore,
        );
    }

    pub(super) fn open_search_hit(&mut self, index: usize) {
        let Some(hit) = self.search_results.get(index) else {
            return;
        };
        let (path, line) = (hit.path.clone(), hit.line);
        self.pending_goto_line = Some(line);
        self.open_file(path);
    }

    /// The Terminal tools tab.
    pub(super) fn terminal_content(&mut self, ui: &mut egui::Ui) {
        self.ensure_terminal();
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Terminal, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Terminal");
            if let Some(term) = self.terminal.as_ref() {
                ui.label(
                    egui::RichText::new(short_path(&term.cwd().display().to_string()))
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
        });
        ui.separator();
        if self.terminal_focus {
            let id = ui.id().with("terminal-input");
            ui.memory_mut(|memory| memory.request_focus(id));
            self.terminal_focus = false;
        }
        self.render_terminal(ui);
    }

    /// The Browser tools tab: an embedded WebView2 page with an address bar,
    /// back/forward/reload/home controls, and a start page with local servers and
    /// recent URLs.
    pub(super) fn browser_content(&mut self, ui: &mut egui::Ui) {
        // Open the chosen search engine automatically the first time the tab
        // is shown (and whenever it has no address yet).
        if !self.browser_started && self.browser_url.is_empty() {
            self.browser_navigate(BROWSER_HOME);
        }
        let mut to_open: Option<String> = None;
        let mut back = false;
        let mut forward = false;
        let mut reload = false;
        let mut home = false;
        let mut external = false;
        let github = self.git_remote.as_deref().and_then(github_base);

        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Globe, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Browser");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(url) = &github {
                    if theme::ghost_button(ui, "GitHub").clicked() {
                        self.open_github(url);
                    }
                }
                if !self.browser_url.is_empty()
                    && theme::ghost_button(ui, "Open externally").clicked()
                {
                    external = true;
                }
            });
        });
        self.github_access_row(ui);
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icons::icon_button(ui, icons::Icon::ArrowLeft, 22.0, theme::MUTED)
                .on_hover_text("Back")
                .clicked()
            {
                back = true;
            }
            if icons::icon_button(ui, icons::Icon::ArrowRight, 22.0, theme::MUTED)
                .on_hover_text("Forward")
                .clicked()
            {
                forward = true;
            }
            if icons::icon_button(ui, icons::Icon::Refresh, 22.0, theme::MUTED)
                .on_hover_text("Reload")
                .clicked()
            {
                reload = true;
            }
            if icons::icon_button(ui, icons::Icon::Home, 22.0, theme::MUTED)
                .on_hover_text("Start page")
                .clicked()
            {
                home = true;
            }
            let width = (ui.available_width() - 44.0).max(60.0);
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.browser_url)
                    .hint_text("localhost:5173 or a URL")
                    .desired_width(width),
            );
            let entered = response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if entered || theme::primary_button(ui, "Go").clicked() {
                to_open = Some(self.browser_url.clone());
            }
        });

        if self.browser_started {
            let rect = ui.available_rect_before_wrap();
            if self.browser_should_show() {
                self.attach_browser(ui.ctx(), rect);
            }
            // The native view paints over this area; reserve it so nothing
            // else is laid out underneath it.
            ui.allocate_rect(rect, egui::Sense::hover());
        } else {
            ui.label(
                egui::RichText::new("Pages render inside the panel.")
                    .color(theme::MUTED)
                    .size(10.5),
            );
            ui.add_space(10.0);
            theme::section_label(ui, "Local servers");
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                for (label, url) in [
                    ("localhost:3000", "http://localhost:3000"),
                    ("localhost:5173", "http://localhost:5173"),
                    ("localhost:8080", "http://localhost:8080"),
                    ("localhost:8000", "http://localhost:8000"),
                ] {
                    if theme::ghost_button(ui, label).clicked() {
                        to_open = Some(url.to_string());
                    }
                }
            });

            if !self.browser_history.is_empty() {
                ui.add_space(10.0);
                theme::section_label(ui, "Recent");
                ui.add_space(4.0);
                for url in self.browser_history.clone() {
                    let response = ui.add(
                        egui::Label::new(
                            egui::RichText::new(shorten(&url, 44))
                                .color(theme::MUTED)
                                .size(11.0),
                        )
                        .sense(egui::Sense::click()),
                    );
                    if response.clicked() {
                        to_open = Some(url.clone());
                    }
                    response.on_hover_text(url);
                }
            }
        }

        if back {
            self.browser_back();
        }
        if forward {
            self.browser_forward();
        }
        if reload {
            self.browser_reload();
        }
        if home {
            self.browser_home();
        }
        if external {
            self.browser_open_external();
        }
        if let Some(raw) = to_open {
            self.browser_navigate(&raw);
        }
    }

    /// The Problems tools tab: diagnostics reported by the language server.
    pub(super) fn diagnostics_content(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Alert, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Problems");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(status) = &self.lsp_status {
                    ui.label(egui::RichText::new(status).color(theme::MUTED).size(10.5));
                }
            });
        });
        ui.separator();

        let mut files: Vec<(PathBuf, Vec<ide_lsp::Diagnostic>)> = self
            .diagnostics
            .values()
            .filter(|entry| !entry.items.is_empty())
            .map(|entry| (entry.path.clone(), entry.items.clone()))
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));

        if files.is_empty() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No problems reported.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }

        let mut jump: Option<(PathBuf, usize)> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (path, items) in &files {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(short_path(&path.display().to_string()))
                            .strong()
                            .size(12.0)
                            .color(theme::TEXT),
                    );
                    for diagnostic in items {
                        let color = match diagnostic.severity() {
                            ide_lsp::Severity::Error => theme::DANGER,
                            ide_lsp::Severity::Warning => theme::WARN,
                            ide_lsp::Severity::Information => theme::INFO,
                            ide_lsp::Severity::Hint => theme::MUTED,
                        };
                        let line = diagnostic.range.start.line as usize + 1;
                        let first = diagnostic
                            .message
                            .lines()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let text = format!("{line}: {first}");
                        let response = ui
                            .add(
                                egui::Label::new(egui::RichText::new(text).color(color).size(11.5))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_text(&diagnostic.message);
                        if response.clicked() {
                            jump = Some((path.clone(), line));
                        }
                    }
                }
            });

        if let Some((path, line)) = jump {
            self.open_file(path);
            self.pending_goto_line = Some(line);
        }
    }

    /// The Memory tools tab: the project/app vault list or its graph. Clicking a
    /// note opens it in the editor; the agent writes notes with `remember`.
    pub(super) fn memory_content(&mut self, ui: &mut egui::Ui) {
        let (project, app) = match &self.memory_demo_dirs {
            Some((project, app)) => (project.clone(), app.clone()),
            None => (
                ide_agent::memory::project_vault_dir(&self.active_project_path()),
                ide_agent::memory::app_vault_dir(&ide_core::config::Config::dir()),
            ),
        };
        // Restore the saved graph layout when the scope/project changes.
        let scope = self.memory_view.scope;
        let dir = match scope {
            crate::memory_view::Scope::Project => project.clone(),
            crate::memory_view::Scope::App => app.clone(),
        };
        let key = format!("{}|{}", scope.label(), dir.display());
        let prefix = format!("{key}:");
        if self.memory_layout_key.as_deref() != Some(&key) {
            self.memory_layout_key = Some(key.clone());
            let restored: Vec<(String, (f32, f32))> = {
                let saved = &self.core.config().ui.memory_graph;
                saved
                    .iter()
                    .filter_map(|(k, v)| k.strip_prefix(&prefix).map(|slug| (slug.to_string(), *v)))
                    .collect()
            };
            self.memory_view.set_offsets(restored);
        }
        if let Some(path) = self.memory_view.ui(ui, &project, &app) {
            self.open_file(path);
        }
        // Persist a moved layout once per drag, not every frame.
        if self.memory_view.take_offsets_dirty() {
            let snapshot = self.memory_view.offsets_snapshot();
            {
                let saved = &mut self.core.config_mut().ui.memory_graph;
                saved.retain(|k, _| !k.starts_with(&prefix));
                for (slug, (x, y)) in snapshot {
                    saved.insert(format!("{prefix}{slug}"), (x, y));
                }
            }
            self.save_config();
        }
    }

    /// The Outline tools tab: document symbols from the language server.
    pub(super) fn outline_content(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::List, icons::GLYPH, theme::MUTED);
            theme::section_label(ui, "Outline");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, "Refresh").clicked() {
                    self.request_symbols();
                }
            });
        });
        ui.separator();

        let Some(index) = self.active_file else {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("Open a file to see its symbols.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        };
        let path = self.files.get(index).map(|file| file.path.clone());
        if self.lsp.is_none() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No language server configured.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }
        if let Some(path) = &path {
            if self.symbols_path.as_ref() != Some(path) && self.symbols_request.is_none() {
                self.request_symbols();
            }
        }
        if self.symbols.is_empty() {
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new("No symbols (yet).")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }

        let mut jump: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for symbol in &self.symbols {
                    let indent = if matches!(symbol.kind, 5 | 11 | 12) {
                        0.0
                    } else {
                        12.0
                    };
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 22.0),
                        egui::Sense::click(),
                    );
                    if response.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            egui::CornerRadius::same(5),
                            theme::ELEVATED,
                        );
                    }
                    ui.painter().text(
                        egui::pos2(rect.left() + 8.0 + indent, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &symbol.name,
                        egui::FontId::proportional(12.0),
                        theme::TEXT,
                    );
                    ui.painter().text(
                        egui::pos2(rect.right() - 8.0, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        (symbol.line + 1).to_string(),
                        egui::FontId::proportional(10.0),
                        theme::MUTED,
                    );
                    if response.clicked() {
                        jump = Some(symbol.line as usize + 1);
                    }
                }
            });
        if let Some(line) = jump {
            self.pending_goto_line = Some(line);
        }
    }

    /// The file explorer: an expandable folder tree in the right panel. Folders
    /// expand/collapse, files open in the centre editor, and the active file is
    /// highlighted.
    pub(super) fn files_pane(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if theme::ghost_button(ui, "Open folder…").clicked() {
                self.choose_project_folder();
            }
        });
        ui.add_space(6.0);

        let root = self.active_project_path();
        if !root.is_dir() {
            ui.label(
                egui::RichText::new("No project open.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }

        let mut open: Option<PathBuf> = None;
        egui::ScrollArea::vertical()
            .id_salt("file-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Multi-root: extra workspace folders from `.rush/settings.json`
                // are listed first, then the project root.
                for extra in self.project_settings.extra_roots.clone() {
                    if !extra.is_dir() {
                        continue;
                    }
                    let name = extra
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| extra.display().to_string());
                    ui.horizontal(|ui| {
                        icons::icon(ui, icons::Icon::Folder, 14.0, theme::MUTED);
                        ui.label(egui::RichText::new(name).color(theme::MUTED).size(11.0));
                    });
                    self.file_tree(ui, &extra, 0, &mut open);
                    ui.add_space(6.0);
                }
                self.file_tree(ui, &root, 0, &mut open);
            });
        if let Some(path) = open {
            self.open_file(path);
        }
    }

    /// One directory level of the explorer tree. Sub-directories are listed
    /// before files, both alphabetically; `open` receives a file to open when
    /// its row is clicked.
    pub(super) fn file_tree(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        depth: usize,
        open: &mut Option<PathBuf>,
    ) {
        if depth > 12 {
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        let ignore = self.project_settings.ignore.clone();
        let mut dirs: Vec<(String, PathBuf)> = Vec::new();
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if is_ignored(&name, &ignore) {
                    continue;
                }
                dirs.push((name, entry.path()));
            } else if kind.is_file() && !name.starts_with('.') && !is_ignored(&name, &ignore) {
                files.push((name, entry.path()));
            }
        }
        dirs.sort_by_key(|(name, _)| name.to_lowercase());
        files.sort_by_key(|(name, _)| name.to_lowercase());

        let open_paths: Vec<PathBuf> = self.files.iter().map(|file| file.path.clone()).collect();
        let active = self
            .active_file
            .and_then(|index| self.files.get(index))
            .map(|file| file.path.clone());

        for (name, path) in dirs {
            let expanded = self.expanded_dirs.contains(&path);
            let mut toggle = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * 10.0);
                let chevron = if expanded {
                    icons::Icon::ChevronDown
                } else {
                    icons::Icon::ChevronRight
                };
                if icons::icon_button(ui, chevron, 16.0, theme::MUTED).clicked() {
                    toggle = true;
                }
                icons::icon(ui, icons::Icon::Folder, 14.0, theme::MUTED);
                if ui
                    .selectable_label(false, egui::RichText::new(name).size(12.0))
                    .clicked()
                {
                    toggle = true;
                }
            });
            if toggle {
                if expanded {
                    self.expanded_dirs.remove(&path);
                } else {
                    self.expanded_dirs.insert(path.clone());
                }
            }
            if self.expanded_dirs.contains(&path) {
                self.file_tree(ui, &path, depth + 1, open);
            }
        }

        for (name, path) in files {
            let is_open = open_paths.iter().any(|p| p == &path);
            let is_active = active.as_deref() == Some(path.as_path());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(depth as f32 * 10.0 + 20.0);
                let icon_color = if is_open { theme::ACCENT } else { theme::MUTED };
                icons::icon(ui, icons::Icon::for_file(&name), 14.0, icon_color);
                if ui
                    .selectable_label(is_active, egui::RichText::new(name).size(12.0))
                    .clicked()
                {
                    *open = Some(path.clone());
                }
            });
        }
    }

    pub(super) fn search_pane(&mut self, ui: &mut egui::Ui) {
        let mut run_search = false;
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.search_query)
                .hint_text("find in files…")
                .desired_width(f32::INFINITY),
        );
        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            run_search = true;
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.search_case, "Aa");
            if ui.small_button("Find").clicked() {
                run_search = true;
            }
            if !self.search_results.is_empty() {
                ui.label(
                    egui::RichText::new(format!("{} hits", self.search_results.len()))
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
        });
        if run_search {
            self.run_search();
        }
        if self.search_results.is_empty() {
            return;
        }
        ui.add_space(6.0);
        let root = self.active_project_path();
        let mut goto = None;
        for (index, hit) in self.search_results.iter().enumerate() {
            let relative = hit
                .path
                .strip_prefix(&root)
                .unwrap_or(&hit.path)
                .display()
                .to_string()
                .replace('\\', "/");
            let label = format!("{relative}:{}  {}", hit.line, hit.preview);
            if ui
                .selectable_label(false, egui::RichText::new(label).size(11.5))
                .clicked()
            {
                goto = Some(index);
            }
        }
        if let Some(index) = goto {
            self.open_search_hit(index);
        }
    }

    pub(super) fn git_pane(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(branch) = self.git.as_ref().and_then(|g| g.branch.clone()) {
                theme::pill(ui, &branch, theme::ACCENT, theme::ACCENT_DIM);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::icon_button(ui, icons::Icon::Refresh, 26.0, theme::MUTED)
                    .on_hover_text("Refresh")
                    .clicked()
                {
                    self.refresh_git();
                }
            });
        });
        ui.add_space(6.0);

        match self.git.as_ref().map(|g| (g.is_clean(), g.files.clone())) {
            None => {
                ui.label(
                    egui::RichText::new("not a git repository")
                        .color(theme::MUTED)
                        .size(12.0),
                );
            }
            Some((true, _)) => {
                ui.label(egui::RichText::new("clean").color(theme::MUTED).size(12.0));
            }
            Some((false, files)) => {
                for file in files {
                    let code = format!("{}{}", file.index, file.worktree);
                    let selected = self.git_selected.as_deref() == Some(file.path.as_str());
                    if ui
                        .selectable_label(selected, format!("{code}  {}", file.path))
                        .clicked()
                    {
                        self.select_git_file(&file.path);
                    }
                }
            }
        }

        if matches!(self.git.as_ref(), Some(git) if !git.is_clean()) {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if theme::ghost_button(ui, "Stage").clicked() {
                    self.stage_selected();
                }
                if theme::ghost_button(ui, "Unstage").clicked() {
                    self.unstage_selected();
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.git_message)
                        .hint_text("message")
                        .desired_width(240.0),
                );
                if theme::primary_button(ui, "Commit").clicked() {
                    self.commit_git();
                }
            });
        }
    }

    pub(super) fn tools_pane(&mut self, ui: &mut egui::Ui) {
        theme::section_label(ui, "Skills");
        ui.add_space(4.0);
        if self.core.skills().is_empty() {
            ui.label(
                egui::RichText::new("none discovered")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        } else {
            for skill in self.core.skills().skills() {
                ui.label(
                    egui::RichText::new(format!("✦ {}", skill.name))
                        .color(theme::ACCENT)
                        .size(12.0),
                );
            }
        }

        ui.add_space(14.0);
        theme::section_label(ui, "MCP");
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!("{} tools available", self.core.tool_count()))
                .color(theme::MUTED)
                .size(11.5),
        );
        let servers = self.core.config().mcp_servers.clone();
        if servers.is_empty() {
            ui.label(
                egui::RichText::new("none configured")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        } else {
            for server in servers {
                let color = if server.enabled {
                    theme::ACCENT
                } else {
                    theme::MUTED
                };
                ui.horizontal(|ui| {
                    icons::icon(ui, icons::Icon::Dot, icons::GLYPH, color);
                    ui.label(
                        egui::RichText::new(server.name)
                            .color(theme::MUTED)
                            .size(12.0),
                    );
                });
            }
        }
    }

    /// A read-only, selectable preview of a text file in the right panel.
    pub(super) fn reader_content(&mut self, ui: &mut egui::Ui, path: &Path) {
        let root = self.active_project_path();
        let display = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .display()
            .to_string()
            .replace('\\', "/");
        ui.horizontal(|ui| {
            icons::icon(
                ui,
                icons::Icon::for_file(&file_label(path)),
                15.0,
                theme::MUTED,
            );
            ui.label(egui::RichText::new(file_label(path)).strong().size(12.5));
            theme::pill(ui, "read only", theme::ACCENT, theme::ACCENT_DIM);
        });
        ui.label(egui::RichText::new(display).color(theme::MUTED).size(10.5));
        ui.add_space(6.0);
        let mut text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => {
                ui.label(
                    egui::RichText::new(format!("can't read this file: {err}"))
                        .color(theme::DANGER)
                        .size(12.0),
                );
                return;
            }
        };
        if text.chars().count() > READER_MAX_CHARS {
            text = text.chars().take(READER_MAX_CHARS).collect();
            text.push_str("\n\n… preview truncated");
        }
        ui.style_mut().interaction.selectable_labels = true;
        egui::ScrollArea::vertical()
            .id_salt("reader-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(text)
                            .monospace()
                            .size(11.5)
                            .color(theme::TEXT),
                    )
                    .selectable(true)
                    .wrap_mode(egui::TextWrapMode::Wrap),
                );
            });
    }

    /// The changed lines of one edit tool call, rendered read-only.
    pub(super) fn edit_diff_content(
        &mut self,
        ui: &mut egui::Ui,
        path: &Path,
        before: &str,
        after: &str,
    ) {
        let root = self.active_project_path();
        let display = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .display()
            .to_string()
            .replace('\\', "/");
        let hunks = diff_hunks(before, after);
        let added: usize = hunks.iter().map(Hunk::added).sum();
        let removed: usize = hunks.iter().map(Hunk::removed).sum();
        ui.horizontal(|ui| {
            icons::icon(
                ui,
                icons::Icon::for_file(&file_label(path)),
                15.0,
                theme::MUTED,
            );
            ui.label(egui::RichText::new("Changed lines").strong().size(12.5));
            ui.label(
                egui::RichText::new(format!("+{added}"))
                    .color(theme::SYN_STRING)
                    .size(11.0),
            );
            ui.label(
                egui::RichText::new(format!("-{removed}"))
                    .color(theme::DANGER)
                    .size(11.0),
            );
        });
        ui.label(egui::RichText::new(display).color(theme::MUTED).size(10.5));
        ui.add_space(6.0);
        if hunks.is_empty() {
            ui.label(
                egui::RichText::new("This tool call left the file unchanged.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        }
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
        egui::ScrollArea::vertical()
            .id_salt("edit-diff-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for hunk in &hunks {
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
                    egui::Frame::NONE
                        .fill(theme::PANEL)
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for line in render_hunk(before, hunk, 3) {
                                match line {
                                    DiffLine::Add(text) => {
                                        diff_line(ui, '+', &text, Some(add_tint), theme::TEXT)
                                    }
                                    DiffLine::Remove(text) => {
                                        diff_line(ui, '-', &text, Some(del_tint), theme::TEXT)
                                    }
                                    DiffLine::Context(text) => {
                                        diff_line(ui, ' ', &text, None, theme::MUTED)
                                    }
                                }
                            }
                        });
                    ui.add_space(6.0);
                }
            });
    }

    /// The kind of the active tools tab, if any.
    pub(super) fn active_tool_tab(&self) -> Option<SidebarTab> {
        self.active_extra
            .and_then(|index| self.extra_tabs.get(index))
            .map(|tab| tab.kind)
    }

    /// The active tools tab, with its file/diff payload.
    pub(super) fn active_tool_tab_data(&self) -> Option<ToolTab> {
        self.active_extra
            .and_then(|index| self.extra_tabs.get(index))
            .cloned()
    }

    /// Open a readable text file in a read-only right-panel tab. Code files keep
    /// using the centre editor; this is the agent-chat preview surface.
    pub(super) fn open_reader_tab(&mut self, path: PathBuf) {
        self.show_extras = true;
        if let Some(index) = self.extra_tabs.iter().position(|tab| {
            tab.kind == SidebarTab::Reader && tab.path.as_deref() == Some(path.as_path())
        }) {
            self.active_extra = Some(index);
            return;
        }
        let tab = ToolTab::reader(path);
        if let Some(index) = self.active_extra.filter(|index| {
            self.extra_tabs.get(*index).map(|tab| tab.kind) == Some(SidebarTab::New)
        }) {
            self.extra_tabs[index] = tab;
        } else {
            self.extra_tabs.push(tab);
            self.active_extra = Some(self.extra_tabs.len() - 1);
        }
    }

    /// Show just the changed lines of one edit tool call in the right panel.
    pub(super) fn open_edit_diff_tab(&mut self, path: PathBuf, before: String, after: String) {
        self.show_extras = true;
        if let Some(index) = self.extra_tabs.iter().position(|tab| {
            tab.kind == SidebarTab::EditDiff && tab.path.as_deref() == Some(path.as_path())
        }) {
            self.extra_tabs[index] = ToolTab::edit_diff(path, before, after);
            self.active_extra = Some(index);
            return;
        }
        let tab = ToolTab::edit_diff(path, before, after);
        if let Some(index) = self.active_extra.filter(|index| {
            self.extra_tabs.get(*index).map(|tab| tab.kind) == Some(SidebarTab::New)
        }) {
            self.extra_tabs[index] = tab;
        } else {
            self.extra_tabs.push(tab);
            self.active_extra = Some(self.extra_tabs.len() - 1);
        }
    }

    /// Bring a tool forward: focus an existing tab of that kind, reuse the blank
    /// tab you are looking at, or open a new one.
    pub(super) fn open_tool_tab(&mut self, kind: SidebarTab) {
        self.show_extras = true;
        if let Some(index) = self.extra_tabs.iter().position(|tab| tab.kind == kind) {
            self.active_extra = Some(index);
        } else if let Some(index) = self.active_extra.filter(|index| {
            self.extra_tabs.get(*index).map(|tab| tab.kind) == Some(SidebarTab::New)
        }) {
            self.extra_tabs[index].kind = kind;
            self.extra_tabs[index].title = kind.title().to_string();
        } else {
            self.extra_tabs.push(ToolTab::new(kind));
            self.active_extra = Some(self.extra_tabs.len() - 1);
        }
    }

    /// Bring the file explorer forward in the right panel (opening it if
    /// needed), so a freshly opened file has its tree on screen.
    pub(super) fn focus_explorer(&mut self) {
        self.open_tool_tab(SidebarTab::Files);
    }

    /// Expand every folder that contains `path`, so the explorer reveals it.
    pub(super) fn reveal_path(&mut self, path: &Path) {
        let root = self.active_project_path();
        let mut current = path.parent();
        while let Some(dir) = current {
            if !dir.starts_with(&root) {
                break;
            }
            self.expanded_dirs.insert(dir.to_path_buf());
            if dir == root {
                break;
            }
            current = dir.parent();
        }
    }

    pub(super) fn close_tool_tab(&mut self, index: usize) {
        if index >= self.extra_tabs.len() {
            return;
        }
        self.extra_tabs.remove(index);
        self.active_extra = match self.active_extra {
            Some(active) if active == index => {
                if self.extra_tabs.is_empty() {
                    None
                } else {
                    Some(active.min(self.extra_tabs.len() - 1))
                }
            }
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        // No tabs left: the panel has nothing to show, so close it.
        if self.extra_tabs.is_empty() {
            self.show_extras = false;
        }
    }
}
