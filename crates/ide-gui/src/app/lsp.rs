//! Language-server wiring and navigation: document sync, diagnostics, hover/definition/references, symbols, completion, formatting/rename and find.

use super::*;

impl RushApp {
    /// Start (or restart) the language server for the active project root.
    pub(super) fn ensure_lsp(&mut self) {
        let roots = self.workspace_roots();
        if self.lsp.is_some() && self.lsp_roots == roots {
            return;
        }
        self.lsp = None;
        self.lsp_roots = roots.clone();
        self.diagnostics.clear();
        self.lsp_opened.clear();
        self.lsp_status = None;
        let configs = self.core.config().lsp_servers.clone();
        if configs.iter().any(|config| config.enabled) {
            self.lsp = Some(LspManager::start(configs, roots));
        }
    }

    /// The LSP workspace roots: the project root first (the fallback), then any
    /// extra workspace roots that exist as directories.
    pub(super) fn workspace_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.active_project_path()];
        for extra in &self.project_settings.extra_roots {
            if extra.is_dir() && !roots.iter().any(|root| root == extra) {
                roots.push(extra.clone());
            }
        }
        roots
    }

    /// Tell the server about a newly opened (or activated) file.
    pub(super) fn lsp_open_active(&mut self, index: usize) {
        let Some(file) = self.files.get(index) else {
            return;
        };
        let Some(language) = language_id(&file.path) else {
            return;
        };
        let Some(lsp) = &self.lsp else {
            return;
        };
        let key = path_key(&file.path);
        let current = file.buffer.text();
        if self.lsp_opened.contains(&key) {
            let change = self.incremental_change(&key, &current);
            lsp.change(&file.path, &current, change);
        } else {
            lsp.open(&file.path, language, &current);
            self.lsp_opened.insert(key.clone());
        }
        self.lsp_synced.insert(key, current);
    }

    /// Diff the current text against what the server last saw, as one range
    /// replacement (common prefix/suffix). `None` when there is no change or no
    /// baseline.
    pub(super) fn incremental_change(
        &self,
        key: &str,
        new: &str,
    ) -> Option<crate::lsp::TextChange> {
        let old = self.lsp_synced.get(key)?;
        diff_change(old, new)
    }

    /// Push the active buffer's current text to the server.
    pub(super) fn lsp_change_active(&mut self) {
        // `lsp_open_active` sends `didChange` when the file is already open and
        // `didOpen` otherwise, so a never-synced buffer is not silently skipped.
        if let Some(index) = self.active_file {
            self.lsp_open_active(index);
        }
    }

    pub(super) fn poll_lsp(&mut self) {
        let updates = match self.lsp.as_ref() {
            Some(lsp) => lsp.poll(),
            None => return,
        };
        for update in updates {
            match update {
                LspUpdate::Diagnostics { path, items } => {
                    self.diagnostics
                        .insert(path_key(&path), FileDiagnostics { path, items });
                }
                LspUpdate::Status(status) => {
                    self.lsp_status = Some(status);
                    self.lsp_progress = None;
                }
                LspUpdate::Progress(text) => self.lsp_progress = text,
                LspUpdate::Failed { language, message } => {
                    self.lsp_status = Some(format!("{language}: {message}"));
                }
                LspUpdate::Hover { id, text } => {
                    if self.hover_request == Some(id) {
                        self.hover_request = None;
                        self.hover_text = text;
                    }
                }
                LspUpdate::Definition { id, locations } => {
                    if self.definition_request == Some(id) {
                        self.definition_request = None;
                        match locations.first() {
                            Some(location) => self.goto_location(location),
                            None => self.status = "no definition found".into(),
                        }
                    }
                }
                LspUpdate::TypeDefinition { id, locations } => {
                    if self.type_definition_request == Some(id) {
                        self.type_definition_request = None;
                        match locations.first() {
                            Some(location) => self.goto_location(location),
                            None => self.status = "no type definition found".into(),
                        }
                    }
                }
                LspUpdate::Implementation { id, locations } => {
                    if self.implementation_request == Some(id) {
                        self.implementation_request = None;
                        match locations.first() {
                            Some(location) => self.goto_location(location),
                            None => self.status = "no implementation found".into(),
                        }
                    }
                }
                LspUpdate::References { id, locations } => {
                    if self.references_request == Some(id) {
                        self.references_request = None;
                        self.status = format!("{} reference(s)", locations.len());
                        self.references = locations;
                        self.references_open = true;
                    }
                }
                LspUpdate::WorkspaceSymbols { id, symbols } => {
                    if self.workspace_symbols_request == Some(id) {
                        self.workspace_symbols_request = None;
                        self.workspace_symbols = symbols;
                    }
                }
                LspUpdate::CodeActions { id, actions } => {
                    if self.code_actions_request == Some(id) {
                        self.code_actions_request = None;
                        if actions.is_empty() {
                            self.status = "no code actions".into();
                        }
                        self.code_actions = actions;
                        self.code_actions_open = !self.code_actions.is_empty();
                    }
                }
                LspUpdate::Completion { id, items } => {
                    if self.completion_request == Some(id) {
                        self.completion_request = None;
                        self.completion_resolve = None;
                        self.completion_hovered = None;
                        if items.is_empty() {
                            self.status = "no completions".into();
                        }
                        self.completion_items = items;
                    }
                }
                LspUpdate::CompletionResolved {
                    id,
                    index,
                    documentation,
                    detail,
                } => {
                    if self.completion_resolve == Some((id, index)) {
                        self.completion_resolve = None;
                        if let Some(item) = self.completion_items.get_mut(index) {
                            if item.documentation.is_none() {
                                item.documentation = documentation;
                            }
                            if item.detail.is_none() {
                                item.detail = detail;
                            }
                        }
                    }
                }
                LspUpdate::SignatureHelp { id, signatures } => {
                    if self.signature_request == Some(id) {
                        self.signature_request = None;
                        self.signature_help = signatures;
                    }
                }
                LspUpdate::Symbols { id, symbols } => {
                    if self.symbols_request == Some(id) {
                        self.symbols_request = None;
                        self.symbols_path = self
                            .active_file
                            .and_then(|index| self.files.get(index))
                            .map(|file| file.path.clone());
                        self.symbols = symbols;
                    }
                }
                LspUpdate::Format { id, edits } => {
                    if self.format_request == Some(id) {
                        self.format_request = None;
                        self.apply_format(edits);
                    }
                }
                LspUpdate::Rename { id, files } => {
                    if self.rename_request == Some(id) {
                        self.rename_request = None;
                        self.apply_rename(files);
                    }
                }
            }
        }
    }

    pub(super) fn apply_format(&mut self, edits: Vec<ide_lsp::TextEdit>) {
        if edits.is_empty() {
            self.status = "already formatted".into();
            return;
        }
        let Some(index) = self.active_file else {
            return;
        };
        let Some(file) = self.files.get_mut(index) else {
            return;
        };
        let new_text = ide_lsp::apply_text_edits(&file.buffer.text(), &edits);
        file.buffer = ide_editor::TextBuffer::from_str(&new_text);
        file.dirty = true;
        self.status = "formatted".into();
        self.lsp_dirty_at = Some(Instant::now());
    }

    pub(super) fn apply_rename(&mut self, files: Vec<ide_lsp::FileEdits>) {
        if files.is_empty() {
            self.status = "nothing to rename".into();
            return;
        }
        let changed = self.apply_file_edits(files);
        self.status = format!("renamed {changed} file(s)");
    }

    /// Apply a set of workspace edits across open buffers and files on disk.
    /// Returns how many files were changed on disk (open buffers are counted
    /// separately by the caller's message).
    pub(super) fn apply_file_edits(&mut self, files: Vec<ide_lsp::FileEdits>) -> usize {
        let mut changed = 0;
        for file in files {
            let Some(path) = crate::lsp::uri_to_path(&file.uri) else {
                continue;
            };
            let key = path_key(&path);
            if let Some(index) = self
                .files
                .iter()
                .position(|open| path_key(&open.path) == key)
            {
                let new_text =
                    ide_lsp::apply_text_edits(&self.files[index].buffer.text(), &file.edits);
                self.files[index].buffer = ide_editor::TextBuffer::from_str(&new_text);
                self.files[index].dirty = true;
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                let new_text = ide_lsp::apply_text_edits(&text, &file.edits);
                if std::fs::write(&path, new_text).is_ok() {
                    changed += 1;
                }
            }
            self.lsp_opened.remove(&key);
            self.lsp_synced.remove(&key);
        }
        self.lsp_dirty_at = Some(Instant::now());
        changed
    }

    /// The LSP position for the editor cursor (0-based line/character).
    pub(super) fn lsp_position(&self) -> ide_lsp::Position {
        ide_lsp::Position {
            line: self.cursor.0.saturating_sub(1) as u32,
            character: self.cursor.1.saturating_sub(1) as u32,
        }
    }

    /// Open a location's file and remember the line to jump to.
    pub(super) fn goto_location(&mut self, location: &ide_lsp::Location) {
        if let Some(path) = crate::lsp::uri_to_path(&location.uri) {
            self.open_file(path);
            self.pending_goto_line = Some(location.range.start.line as usize + 1);
        }
    }

    pub(super) fn request_hover(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.hover_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.hover(id, &path, self.lsp_position());
        }
    }

    pub(super) fn request_definition(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.definition_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.definition(id, &path, self.lsp_position());
        }
    }

    pub(super) fn request_type_definition(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.type_definition_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.type_definition(id, &path, self.lsp_position());
        }
    }

    pub(super) fn request_implementation(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.implementation_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.implementation(id, &path, self.lsp_position());
        }
    }

    pub(super) fn request_references(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.references_request = Some(id);
        self.status = "finding references…".into();
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.references(id, &path, self.lsp_position());
        }
    }

    pub(super) fn request_workspace_symbols(&mut self) {
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.workspace_symbols_request = Some(id);
        let path = self
            .active_file
            .and_then(|active| self.files.get(active))
            .map(|file| file.path.clone());
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.workspace_symbols(id, path.as_deref(), &self.workspace_query);
        }
    }

    pub(super) fn request_code_actions(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        let position = self.lsp_position();
        let range = ide_lsp::Range {
            start: position,
            end: position,
        };
        let diagnostics: Vec<ide_lsp::Diagnostic> = self
            .diagnostics
            .get(&path_key(&path))
            .map(|entry| entry.items.clone())
            .unwrap_or_default();
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.code_actions_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.code_actions(id, &path, range, &diagnostics);
        }
    }

    pub(super) fn request_completion(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.completion_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.completion(id, &path, self.lsp_position());
        }
    }

    /// Resolve a completion row's extra detail/documentation lazily, once the
    /// pointer rests on it.
    pub(super) fn request_completion_resolve(&mut self, index: usize) {
        let Some(item) = self.completion_items.get(index).cloned() else {
            return;
        };
        if item.data.is_none() {
            return;
        }
        let Some(path) = self
            .active_file
            .and_then(|active| self.files.get(active))
            .map(|file| file.path.clone())
        else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.completion_resolve = Some((id, index));
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.resolve_completion(id, index, &path, item);
        }
    }

    pub(super) fn request_signature(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.signature_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.signature_help(id, &path, self.lsp_position());
        }
    }

    pub(super) fn request_symbols(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.symbols_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.symbols(id, &path);
        }
    }

    pub(super) fn request_format(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.format_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.format(id, &path);
        }
    }

    pub(super) fn request_rename(&mut self, new_name: String) {
        let name = new_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let Some(index) = self.active_file else {
            return;
        };
        let Some(path) = self.files.get(index).map(|file| file.path.clone()) else {
            return;
        };
        self.lsp_request_id += 1;
        let id = self.lsp_request_id;
        self.rename_request = Some(id);
        if let Some(lsp) = self.lsp.as_ref() {
            lsp.rename(id, &path, self.lsp_position(), &name);
        }
    }

    /// Insert a completion at the cursor.
    pub(super) fn apply_completion(&mut self, insert: &str) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(file) = self.files.get_mut(index) else {
            return;
        };
        let caret = char_index(&file.buffer.text(), self.cursor);
        file.buffer.insert(caret, insert);
        file.dirty = true;
        let new_caret = caret + insert.chars().count();
        self.cursor = line_col_from_index(&file.buffer.text(), new_caret);
        self.pending_caret = Some(new_caret);
        self.completion_items.clear();
        self.completion_request = None;
        self.completion_resolve = None;
        self.completion_hovered = None;
        self.lsp_dirty_at = Some(Instant::now());
    }

    /// Floating completion list anchored near the editor.
    pub(super) fn completion_popup(&mut self, ctx: &egui::Context) {
        if self.completion_items.is_empty() {
            return;
        }
        let Some(rect) = self.editor_rect else {
            return;
        };
        let pos = rect.left_top() + egui::vec2(28.0, 24.0);
        let mut chosen: Option<usize> = None;
        let mut hovered: Option<usize> = None;
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("completion-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.set_min_width(220.0);
                        ui.set_max_height(260.0);
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for (index, item) in self.completion_items.iter().enumerate() {
                                let response = completion_row_detail(
                                    ui,
                                    &item.label,
                                    item.detail.as_deref(),
                                    item.documentation.as_deref(),
                                );
                                if response.hovered() {
                                    hovered = Some(index);
                                }
                                if response.clicked() {
                                    chosen = Some(index);
                                }
                            }
                        });
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    dismiss = true;
                }
            });
        // Resolve extra documentation for a row on first hover (servers that mark
        // items with `data` defer it to `completionItem/resolve`).
        if hovered != self.completion_hovered {
            self.completion_hovered = hovered;
            if let Some(index) = hovered {
                self.request_completion_resolve(index);
            }
        }
        if let Some(index) = chosen {
            let insert = self.completion_items[index].insert_text.clone();
            self.apply_completion(&insert);
        }
        if dismiss {
            self.completion_items.clear();
            self.completion_request = None;
            self.completion_resolve = None;
            self.completion_hovered = None;
        }
    }

    /// Floating list of reference locations (Shift+F12).
    pub(super) fn references_window(&mut self, ctx: &egui::Context) {
        if !self.references_open {
            return;
        }
        let pos = self
            .editor_rect
            .map(|rect| rect.left_top() + egui::vec2(28.0, 24.0))
            .unwrap_or_else(|| egui::pos2(320.0, 160.0));
        let mut chosen: Option<usize> = None;
        let mut close = false;
        egui::Area::new(egui::Id::new("references"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(380.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} references",
                                    self.references.len()
                                ))
                                .strong()
                                .size(12.0),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icons::icon_button(
                                        ui,
                                        icons::Icon::Close,
                                        16.0,
                                        theme::MUTED,
                                    )
                                    .clicked()
                                    {
                                        close = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for (index, location) in self.references.iter().enumerate() {
                                    if completion_row(ui, &reference_label(location)) {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        if let Some(index) = chosen {
            if let Some(location) = self.references.get(index).cloned() {
                self.goto_location(&location);
            }
            self.references_open = false;
        }
        if close {
            self.references_open = false;
        }
    }

    /// Workspace symbol search (Ctrl+T).
    pub(super) fn workspace_symbols_window(&mut self, ctx: &egui::Context) {
        if !self.workspace_symbols_open {
            return;
        }
        let mut chosen: Option<usize> = None;
        let mut close = false;
        let mut requery = false;
        let width = 460.0_f32;
        let x = (ctx.screen_rect().width() - width) * 0.5;
        egui::Area::new(egui::Id::new("workspace-symbols"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x.max(20.0), 120.0))
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut self.workspace_query)
                                .hint_text("Search symbols across the workspace")
                                .desired_width(f32::INFINITY),
                        );
                        if field.changed() {
                            requery = true;
                        }
                        field.request_focus();
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical()
                            .max_height(360.0)
                            .show(ui, |ui| {
                                for (index, symbol) in self.workspace_symbols.iter().enumerate() {
                                    let label =
                                        format!("{}   ·   line {}", symbol.name, symbol.line + 1);
                                    if completion_row(ui, &label) {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        if requery {
            self.request_workspace_symbols();
        }
        if let Some(index) = chosen {
            if let Some(symbol) = self.workspace_symbols.get(index).cloned() {
                if let Some(uri) = symbol.uri.as_deref() {
                    if let Some(path) = crate::lsp::uri_to_path(uri) {
                        self.open_file(path);
                        self.pending_goto_line = Some(symbol.line as usize + 1);
                    }
                }
            }
            self.workspace_symbols_open = false;
        }
        if close {
            self.workspace_symbols_open = false;
        }
    }

    /// Code-action list at the cursor (Ctrl+.).
    pub(super) fn code_actions_window(&mut self, ctx: &egui::Context) {
        if !self.code_actions_open {
            return;
        }
        let pos = self
            .editor_rect
            .map(|rect| rect.left_top() + egui::vec2(28.0, 24.0))
            .unwrap_or_else(|| egui::pos2(320.0, 160.0));
        let mut chosen: Option<usize> = None;
        let mut close = false;
        egui::Area::new(egui::Id::new("code-actions"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_min_width(320.0);
                        ui.label(
                            egui::RichText::new("Code actions")
                                .color(theme::MUTED)
                                .size(11.0),
                        );
                        ui.add_space(2.0);
                        for (index, action) in self.code_actions.iter().enumerate() {
                            if completion_row(ui, &action.title) {
                                chosen = Some(index);
                            }
                        }
                    });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        if let Some(index) = chosen {
            let files = self
                .code_actions
                .get(index)
                .map(|action| (action.title.clone(), action.files.clone()))
                .unwrap_or_default();
            let changed = self.apply_file_edits(files.1);
            self.status = format!("applied “{}” ({changed} file(s))", files.0);
            self.code_actions_open = false;
            self.code_actions.clear();
            self.collect_changes();
        }
        if close {
            self.code_actions_open = false;
        }
    }

    /// Recompute in-file matches for the active file from the current query,
    /// preserving or resetting the current match.
    pub(super) fn recompute_find(&mut self) {
        let Some(index) = self.active_file else {
            self.find_matches.clear();
            self.find_index = 0;
            return;
        };
        let query = self.find_query.clone();
        let matches = find_matches(&self.files[index].buffer.text(), &query, false);
        let query_changed = query != self.find_last_query;
        self.find_matches = matches;
        if query_changed {
            self.find_last_query = query;
            let caret = char_index(&self.files[index].buffer.text(), self.cursor);
            self.find_index = self
                .find_matches
                .iter()
                .position(|&(start, _)| start >= caret)
                .unwrap_or(0);
            self.select_current_match();
        } else if self.find_index >= self.find_matches.len() {
            self.find_index = self.find_matches.len().saturating_sub(1);
        }
    }

    pub(super) fn select_current_match(&mut self) {
        if let Some(&(start, end)) = self.find_matches.get(self.find_index) {
            self.pending_selection = Some((start, end));
        }
    }

    pub(super) fn find_next(&mut self) {
        if self.find_matches.is_empty() {
            return;
        }
        self.find_index = (self.find_index + 1) % self.find_matches.len();
        self.select_current_match();
    }

    pub(super) fn find_prev(&mut self) {
        if self.find_matches.is_empty() {
            return;
        }
        let len = self.find_matches.len();
        self.find_index = (self.find_index + len - 1) % len;
        self.select_current_match();
    }

    /// Replace the current match with the replace text and advance.
    pub(super) fn replace_current(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        let Some(&(start, end)) = self.find_matches.get(self.find_index) else {
            return;
        };
        let with = self.find_replace.clone();
        self.files[index].buffer.replace(start, end, &with);
        self.files[index].dirty = true;
        self.lsp_dirty_at = Some(Instant::now());
        // The text changed under the matches; recompute and advance.
        self.find_last_query.clear();
        let total = self.find_matches.len();
        self.recompute_find();
        if !self.find_matches.is_empty() && total > 1 {
            self.find_next();
        }
    }

    /// Replace every match in the active file.
    pub(super) fn replace_all(&mut self) {
        let Some(index) = self.active_file else {
            return;
        };
        if self.find_matches.is_empty() || self.find_query.is_empty() {
            return;
        }
        let with = self.find_replace.clone();
        let matches = self.find_matches.clone();
        {
            let buffer = &mut self.files[index].buffer;
            for &(start, end) in matches.iter().rev() {
                buffer.replace(start, end, &with);
            }
        }
        self.files[index].dirty = true;
        self.lsp_dirty_at = Some(Instant::now());
        self.find_last_query.clear();
        self.recompute_find();
    }

    /// The floating find/replace bar, anchored to the editor's top-right.
    pub(super) fn find_bar(&mut self, ctx: &egui::Context) {
        if !self.find_open {
            return;
        }
        let anchor = self
            .editor_rect
            .map(|rect| rect.right_top())
            .unwrap_or_else(|| egui::pos2(900.0, 60.0));
        let pos = egui::pos2(anchor.x - 372.0, anchor.y + 8.0);
        let mut close = false;
        let mut next = false;
        let mut prev = false;
        let mut replace_one = false;
        let mut replace_every = false;
        let total = self.find_matches.len();
        let current = self.find_index;
        egui::Area::new(egui::Id::new("find-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| {
                        ui.set_width(340.0);
                        ui.horizontal(|ui| {
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut self.find_query)
                                    .desired_width(150.0)
                                    .hint_text("Find"),
                            );
                            if self.find_request_focus {
                                field.request_focus();
                                self.find_request_focus = false;
                            }
                            let label = if total == 0 {
                                "0/0".to_string()
                            } else {
                                format!("{}/{}", current + 1, total)
                            };
                            ui.label(egui::RichText::new(label).color(theme::MUTED).size(11.5));
                            if ui
                                .small_button("◀")
                                .on_hover_text("Previous (Shift+Enter)")
                                .clicked()
                            {
                                prev = true;
                            }
                            if ui.small_button("▶").on_hover_text("Next (Enter)").clicked() {
                                next = true;
                            }
                            if ui.small_button("✕").clicked() {
                                close = true;
                            }
                        });
                        if self.find_replace_open {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.find_replace)
                                        .desired_width(150.0)
                                        .hint_text("Replace"),
                                );
                                if theme::ghost_button(ui, "Replace").clicked() {
                                    replace_one = true;
                                }
                                if theme::ghost_button(ui, "All").clicked() {
                                    replace_every = true;
                                }
                            });
                        }
                    });
            });
        if next {
            self.find_next();
        }
        if prev {
            self.find_prev();
        }
        if replace_one {
            self.replace_current();
        }
        if replace_every {
            self.replace_all();
        }
        if close {
            self.find_open = false;
        }
    }
}
