//! The composer tray: input, attachments, `@` mentions, model/effort pickers, and the context breakdown helpers.

use super::*;

impl RushApp {
    /// The composer's floating tray: a rounded, opaque panel pinned to the
    /// bottom of the conversation column that the transcript scrolls behind.
    /// Returns its measured height so the transcript can pad for it.
    pub(super) fn composer_tray(&mut self, ctx: &egui::Context, area: egui::Rect) -> f32 {
        let width = area.width();
        let mut plan_rect: Option<egui::Rect> = None;
        let mut do_retry = false;
        let response = egui::Area::new(egui::Id::new("agent-composer-tray"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(area.left_bottom())
            .show(ctx, |ui| {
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
                        let mut remove_queue = None;
                        for (index, queued) in self.queued.iter().enumerate() {
                            let text = queued.text_content();
                            let text = if text.is_empty() {
                                "[image]".to_string()
                            } else {
                                text
                            };
                            ui.horizontal(|ui| {
                                icons::icon(ui, icons::Icon::List, 13.0, theme::MUTED);
                                ui.label(egui::RichText::new(text).color(theme::MUTED).size(11.5));
                                if icons::icon_button(ui, icons::Icon::Close, 18.0, theme::MUTED)
                                    .clicked()
                                {
                                    remove_queue = Some(index);
                                }
                            });
                        }
                        if let Some(index) = remove_queue {
                            self.queued.remove(index);
                        }
                        // A failed turn gets a one-click retry chip (same slot as
                        // the plan strip, so it only shows when there is no plan
                        // or above it).
                        if !self.busy && self.retry_available {
                            if self.retry_chip(ui) {
                                do_retry = true;
                            }
                            ui.add_space(6.0);
                        }
                        // The task plan sits above the composer, collapsed to one
                        // row; the tray height includes it, so the transcript
                        // reserves room and recent history stays reachable.
                        if !self.plan.is_empty() {
                            plan_rect = Some(self.plan_strip(ui));
                            ui.add_space(6.0);
                        }
                        self.composer(ui, true);
                    });
            });
        if do_retry {
            self.retry_turn();
        }
        if self.plan_open {
            if let Some(rect) = plan_rect {
                self.plan_popup(ctx, rect, width);
            }
        }
        response.response.rect.height()
    }

    /// The composer used both in the docked panel and on the home screen.
    /// The `@` mention list: project files plus symbols matching the query
    /// typed after `@`. Files come first, then symbols.
    pub(super) fn mention_results(&mut self) -> Vec<MentionItem> {
        let Some(mention) = self.mention.clone() else {
            return Vec::new();
        };
        let root = self.active_project_path();
        let query = mention.query.trim().to_string();
        let mut items = Vec::new();
        for path in find_files(&root, &query, 12, &self.project_settings.ignore) {
            let rel = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            items.push(MentionItem {
                insert: format!("@{rel}"),
                icon: icons::Icon::for_file(&rel),
                label: rel,
                detail: String::new(),
            });
        }
        // Symbol search needs a little to go on and builds the index on first
        // use, so only look once the user has typed a couple of characters.
        if query.chars().count() >= 2 {
            if self.mention_project.as_deref() != Some(root.as_path()) {
                self.mention_project = Some(root.clone());
                self.mention_symbols = Some(ide_agent::symbols::SymbolIndex::new(root.clone()));
            }
            if let Some(index) = self.mention_symbols.as_mut() {
                for symbol in index.search(&query, None, None, 8) {
                    let path = symbol.path.replace('\\', "/");
                    items.push(MentionItem {
                        insert: format!("@{path}#{}", symbol.name),
                        icon: icons::Icon::for_file(&path),
                        label: symbol.name.clone(),
                        detail: format!("{} · {path}", symbol.kind),
                    });
                }
            }
        }
        items
    }

    /// Refresh the active mention from the composer's caret (called after the
    /// text field lays out each frame). Clears it when the caret leaves a token.
    pub(super) fn update_mention(&mut self, range: Option<&egui::text::CursorRange>) {
        // Keep the seeded popup steady for the screenshot harness.
        if std::env::var_os("RUSH_DEMO_MENTION").is_some() && self.mention.is_some() {
            return;
        }
        let Some(range) = range else {
            self.mention = None;
            return;
        };
        if range.primary.ccursor.index != range.secondary.ccursor.index {
            self.mention = None;
            return;
        }
        let caret = range.primary.ccursor.index;
        let next = mention_at(&self.input, caret);
        if next.as_ref() != self.mention.as_ref() {
            self.mention_index = 0;
        }
        self.mention = next;
    }

    /// Keyboard control for the mention list. Runs **before** the text field so
    /// Enter/Tab/arrows drive the list instead of inserting text.
    pub(super) fn mention_keyboard(&mut self, ctx: &egui::Context) {
        let (up, down, accept, close) = ctx.input_mut(|i| {
            let up = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp);
            let down = i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown);
            let accept = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
            let close = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            (up, down, accept, close)
        });
        if close {
            self.mention = None;
            return;
        }
        if !(up || down || accept) {
            return;
        }
        let items = self.mention_results();
        if items.is_empty() {
            return;
        }
        if down {
            self.mention_index = (self.mention_index + 1) % items.len();
        }
        if up {
            self.mention_index = self.mention_index.checked_sub(1).unwrap_or(items.len() - 1);
        }
        if accept {
            self.accept_mention(ctx, &items);
        }
    }

    /// Insert the highlighted mention, replacing the typed token.
    pub(super) fn accept_mention(&mut self, ctx: &egui::Context, items: &[MentionItem]) {
        let Some(mention) = self.mention.clone() else {
            return;
        };
        if items.is_empty() {
            self.mention = None;
            return;
        }
        let index = self.mention_index.min(items.len() - 1);
        let (text, caret) = apply_mention(&self.input, &mention, &items[index].insert);
        self.input = text;
        self.mention = None;
        self.mention_index = 0;
        if let Some(id) = self.composer_input_id {
            if let Some(mut state) = egui::widgets::text_edit::TextEditState::load(ctx, id) {
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(caret),
                    )));
                state.store(ctx, id);
            }
        }
    }

    /// The floating mention list, anchored just above the composer input.
    pub(super) fn mention_menu(&mut self, ctx: &egui::Context) {
        if self.mention.is_none() {
            return;
        }
        let Some(anchor) = self.mention_input_rect else {
            return;
        };
        let items = self.mention_results();
        if items.is_empty() {
            return;
        }
        let selected = self.mention_index.min(items.len() - 1);
        let width = 420.0_f32.min(anchor.width().max(260.0));
        let mut chosen: Option<usize> = None;
        egui::Area::new(egui::Id::new("composer-mention"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(anchor.left_top() - egui::vec2(0.0, 6.0))
            .show(ctx, |ui| {
                ui.set_min_width(width);
                ui.set_max_width(width);
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                for (index, item) in items.iter().enumerate() {
                                    if mention_row(ui, item, index == selected).clicked() {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
            });
        if let Some(index) = chosen {
            self.mention_index = index;
            self.accept_mention(ctx, &items);
        }
    }

    pub(super) fn composer(&mut self, ui: &mut egui::Ui, compact: bool) {
        self.paste_image_if_available(ui.ctx());
        // The mention list owns the keyboard while it is open, so it runs before
        // the text field.
        if self.mention.is_some() {
            self.mention_keyboard(ui.ctx());
        }
        egui::Frame::NONE
            .fill(theme::PANEL_ALT)
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                if !self.attachments.is_empty() {
                    let mut remove: Option<usize> = None;
                    let mut preview: Option<usize> = None;
                    ui.horizontal_wrapped(|ui| {
                        for index in 0..self.attachments.len() {
                            if self.attachments[index].image.is_some() {
                                let texture = self.attachments[index]
                                    .image
                                    .as_mut()
                                    .and_then(|image| image.texture(ui.ctx()).cloned());
                                ui.allocate_ui_with_layout(
                                    egui::vec2(76.0, 76.0),
                                    egui::Layout::top_down(egui::Align::Center),
                                    |ui| {
                                        let (rect, response) = ui.allocate_exact_size(
                                            egui::vec2(74.0, 74.0),
                                            egui::Sense::click(),
                                        );
                                        // Use the rect test (not `response.hovered`) so
                                        // the hover/✕ stay visible while the pointer is
                                        // over the close button (a separate widget).
                                        let hovered = ui.rect_contains_pointer(rect);
                                        let hover = ui.ctx().animate_bool_with_time(
                                            ui.id().with(("image-chip-hover", index)),
                                            hovered,
                                            0.14,
                                        );
                                        if hover > 0.0 {
                                            ui.painter().rect_filled(
                                                rect,
                                                egui::CornerRadius::same(10),
                                                lerp_color(
                                                    theme::PANEL_ALT,
                                                    theme::ELEVATED,
                                                    hover,
                                                ),
                                            );
                                            ui.painter().rect_stroke(
                                                rect,
                                                egui::CornerRadius::same(10),
                                                egui::Stroke::new(
                                                    1.0_f32,
                                                    lerp_color(theme::BORDER, theme::ACCENT, hover),
                                                ),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        if let Some(texture) = texture {
                                            // Fit inside the chip without changing the
                                            // image's aspect ratio.
                                            let max_side = 64.0 + 6.0 * hover;
                                            let tex = texture.size();
                                            let aspect = tex[0] as f32 / tex[1].max(1) as f32;
                                            let fitted = if aspect >= 1.0 {
                                                egui::vec2(max_side, max_side / aspect)
                                            } else {
                                                egui::vec2(max_side * aspect, max_side)
                                            };
                                            let image_rect =
                                                egui::Rect::from_center_size(rect.center(), fitted);
                                            ui.painter().image(
                                                texture.id(),
                                                image_rect,
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                egui::Color32::WHITE,
                                            );
                                        }
                                        if hovered {
                                            ui.ctx()
                                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                                        }
                                        // Remove control appears only on hover (no filename).
                                        if hover > 0.02 {
                                            let alpha = (225.0 * hover) as u8;
                                            let text_color = egui::Color32::from_rgba_unmultiplied(
                                                237,
                                                234,
                                                230,
                                                (255.0 * hover) as u8,
                                            );
                                            let close_center =
                                                egui::pos2(rect.right() - 14.0, rect.top() + 14.0);
                                            ui.painter().circle_filled(
                                                close_center,
                                                9.5,
                                                egui::Color32::from_black_alpha(alpha),
                                            );
                                            ui.painter().line_segment(
                                                [
                                                    close_center + egui::vec2(-3.5, -3.5),
                                                    close_center + egui::vec2(3.5, 3.5),
                                                ],
                                                egui::Stroke::new(1.4_f32, text_color),
                                            );
                                            ui.painter().line_segment(
                                                [
                                                    close_center + egui::vec2(3.5, -3.5),
                                                    close_center + egui::vec2(-3.5, 3.5),
                                                ],
                                                egui::Stroke::new(1.4_f32, text_color),
                                            );
                                        }
                                        let close_rect = egui::Rect::from_center_size(
                                            egui::pos2(rect.right() - 14.0, rect.top() + 14.0),
                                            egui::vec2(26.0, 26.0),
                                        );
                                        let close_response = ui.interact(
                                            close_rect,
                                            ui.id().with(("image-chip-close", index)),
                                            egui::Sense::click(),
                                        );
                                        if close_response.clicked() {
                                            remove = Some(index);
                                        } else if response.clicked() {
                                            preview = Some(index);
                                        }
                                    },
                                );
                            } else {
                                let label = self.attachments[index].label.clone();
                                let icon = icons::Icon::for_file(&label);
                                ui.allocate_ui_with_layout(
                                    egui::vec2(38.0, 38.0),
                                    egui::Layout::top_down(egui::Align::Center),
                                    |ui| {
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(36.0, 36.0),
                                            egui::Sense::hover(),
                                        );
                                        let hovered = ui.rect_contains_pointer(rect);
                                        let hover = ui.ctx().animate_bool_with_time(
                                            ui.id().with(("text-chip-hover", index)),
                                            hovered,
                                            0.14,
                                        );
                                        if hover > 0.0 {
                                            ui.painter().rect_filled(
                                                rect,
                                                egui::CornerRadius::same(10),
                                                lerp_color(
                                                    theme::PANEL_ALT,
                                                    theme::ELEVATED,
                                                    hover,
                                                ),
                                            );
                                            ui.painter().rect_stroke(
                                                rect,
                                                egui::CornerRadius::same(10),
                                                egui::Stroke::new(
                                                    1.0_f32,
                                                    lerp_color(theme::BORDER, theme::ACCENT, hover),
                                                ),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        icons::paint(
                                            ui.painter(),
                                            rect.center(),
                                            17.0,
                                            lerp_color(theme::MUTED, theme::TEXT, hover),
                                            icon,
                                        );
                                        // The filename appears only on hover (as a
                                        // tooltip), with a large-hit ✕ to remove it.
                                        if hover > 0.02 {
                                            let alpha = (225.0 * hover) as u8;
                                            let text_color = egui::Color32::from_rgba_unmultiplied(
                                                237,
                                                234,
                                                230,
                                                (255.0 * hover) as u8,
                                            );
                                            let close_center =
                                                egui::pos2(rect.right() - 8.0, rect.top() + 8.0);
                                            ui.painter().circle_filled(
                                                close_center,
                                                6.5,
                                                egui::Color32::from_black_alpha(alpha),
                                            );
                                            ui.painter().line_segment(
                                                [
                                                    close_center + egui::vec2(-2.8, -2.8),
                                                    close_center + egui::vec2(2.8, 2.8),
                                                ],
                                                egui::Stroke::new(1.2_f32, text_color),
                                            );
                                            ui.painter().line_segment(
                                                [
                                                    close_center + egui::vec2(2.8, -2.8),
                                                    close_center + egui::vec2(-2.8, 2.8),
                                                ],
                                                egui::Stroke::new(1.2_f32, text_color),
                                            );
                                        }
                                        let close_rect = egui::Rect::from_center_size(
                                            egui::pos2(rect.right() - 8.0, rect.top() + 8.0),
                                            egui::vec2(22.0, 22.0),
                                        );
                                        let close_response = ui.interact(
                                            close_rect,
                                            ui.id().with(("text-chip-close", index)),
                                            egui::Sense::click(),
                                        );
                                        if hover > 0.02 && close_response.clicked() {
                                            remove = Some(index);
                                        }
                                        // Name only while hovered; an immediate
                                        // floating strip (tooltips are delayed).
                                        if hovered {
                                            egui::Area::new(
                                                ui.id().with(("text-chip-name", index)),
                                            )
                                            .order(egui::Order::Foreground)
                                            .movable(false)
                                            .interactable(false)
                                            .pivot(egui::Align2::LEFT_BOTTOM)
                                            .fixed_pos(rect.left_top() - egui::vec2(0.0, 4.0))
                                            .show(
                                                ui.ctx(),
                                                |ui| {
                                                    egui::Frame::NONE
                                                        .fill(theme::PANEL)
                                                        .corner_radius(egui::CornerRadius::same(6))
                                                        .inner_margin(egui::Margin::symmetric(6, 2))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                egui::RichText::new(
                                                                    truncate_chars(&label, 40),
                                                                )
                                                                .color(theme::TEXT)
                                                                .size(10.5),
                                                            );
                                                        });
                                                },
                                            );
                                        }
                                    },
                                );
                            }
                        }
                    });
                    if let Some(index) = remove {
                        self.attachments.remove(index);
                    }
                    if let Some(index) = preview {
                        let image = self
                            .attachments
                            .get(index)
                            .and_then(|attachment| attachment.image.clone());
                        self.set_preview(image);
                    }
                    ui.add_space(4.0);
                }
                let input_output = egui::TextEdit::multiline(&mut self.input)
                    .frame(false)
                    // One font, one size across the whole composer. No
                    // placeholder: the field starts empty by default.
                    .font(egui::FontId::proportional(14.0))
                    .text_color(theme::TEXT)
                    .desired_rows(if compact { 2 } else { 3 })
                    .desired_width(f32::INFINITY)
                    .show(ui);
                let input_response = input_output.response;
                self.composer_input_id = Some(input_response.id);
                self.mention_input_rect = Some(input_response.rect);
                self.update_mention(input_output.cursor_range.as_ref());
                if std::env::var_os("RUSH_DEMO_FOCUS_COMPOSER").is_some() {
                    input_response.request_focus();
                }
                ui.add_space(4.0);
                // A fixed-height row so the icon, labels and send button all
                // share one vertical centre (a plain `horizontal` lets the
                // first item ride high until later items grow the row).
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 30.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        // Keep the controls close together.
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let attach_hint = if self.active_file.is_some() {
                            "Attach the active file as context"
                        } else {
                            "Attach a file as context"
                        };
                        if icons::icon_button(ui, icons::Icon::Plus, 24.0, theme::MUTED)
                            .on_hover_text(attach_hint)
                            .clicked()
                        {
                            self.attach_active_file();
                        }
                        if icons::icon_button(ui, icons::Icon::Image, 24.0, theme::MUTED)
                            .on_hover_text("Attach an image (or paste one into the message)")
                            .clicked()
                        {
                            self.attach_image_file();
                        }

                        // Model selector: a borderless label that gains a soft
                        // background on hover. No chevron. Truncate it to the
                        // room left after the effort label and send button so it
                        // never pushes them off the tray at small widths.
                        let effort_w = measure_text(ui, self.effort.label(), 14.0) + 16.0;
                        let label_room = (ui.available_width() - effort_w - 28.0 - 24.0).max(48.0);
                        let label = self.model_button_label(label_room, ui);
                        let response =
                            menu_text_button(ui, &label, theme::MUTED, 14.0, self.model_menu_open)
                                .on_hover_text("Choose a model");
                        self.model_button_rect = Some(response.rect);
                        if response.clicked() {
                            self.model_menu_open = !self.model_menu_open;
                            if self.model_menu_open {
                                self.model_query.clear();
                                self.effort_menu_open = false;
                            }
                        }

                        // Reasoning selector: same borderless, hover-highlighted
                        // label. No icon or chevron.
                        let effort = menu_text_button(
                            ui,
                            self.effort.label(),
                            theme::MUTED,
                            14.0,
                            self.effort_menu_open,
                        )
                        .on_hover_text("Reasoning effort");
                        self.effort_button_rect = Some(effort.rect);
                        if effort.clicked() {
                            self.effort_menu_open = !self.effort_menu_open;
                            if self.effort_menu_open {
                                self.model_menu_open = false;
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.busy {
                                if icons::icon_button(ui, icons::Icon::Stop, 24.0, theme::DANGER)
                                    .on_hover_text("Stop (Esc)")
                                    .clicked()
                                {
                                    self.stop_agent();
                                }
                            } else {
                                let enabled = !self.input.trim().is_empty();
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::vec2(28.0, 28.0),
                                    egui::Sense::click(),
                                );
                                let bg = if enabled { theme::ACCENT } else { theme::PANEL };
                                ui.painter().circle_filled(rect.center(), 14.0, bg);
                                icons::paint(
                                    ui.painter(),
                                    rect.center(),
                                    15.0,
                                    if enabled { theme::BG } else { theme::MUTED },
                                    icons::Icon::ArrowUp,
                                );
                                if response.clicked() && enabled {
                                    self.send();
                                }
                            }
                        });
                    },
                );
            });
    }

    pub(super) fn model_button_label(&self, room: f32, ui: &egui::Ui) -> String {
        let full = format!(
            "{} / {}",
            pretty_provider(&self.provider_id),
            short_model(&self.model)
        );
        fit_text(ui, &truncate_chars(&full, 48), room, 14.0)
    }

    /// Models to show for a provider: cached list for the active provider, else
    /// the configured default (plus the current model).
    pub(super) fn provider_models(&self, provider: &str) -> Vec<String> {
        let mut models = Vec::new();
        if provider == self.provider_id {
            models.extend(self.models.iter().cloned());
            if !self.model.is_empty() && !models.contains(&self.model) {
                models.insert(0, self.model.clone());
            }
        } else if let Some(cached) = self.models_cache.get(provider) {
            models.extend(cached.iter().cloned());
        }
        if let Some(config) = self.core.provider_config(provider) {
            if let Some(default) = &config.default_model {
                if !models.contains(default) {
                    models.push(default.clone());
                }
            }
        }
        models
    }

    pub(super) fn select_model(&mut self, provider: String, model: String) {
        let changed = self.provider_id != provider;
        self.provider_id = provider.clone();
        self.model = model.clone();
        self.settings_provider = provider.clone();
        self.recent_models
            .retain(|(candidate_provider, candidate_model)| {
                !(candidate_provider == &provider && candidate_model == &model)
            });
        self.recent_models.insert(0, (provider, model));
        self.recent_models.truncate(8);
        if changed {
            self.models.clear();
            self.fetch_models();
        }
    }

    /// The reasoning-effort picker: a compact list next to the composer control.
    pub(super) fn effort_menu(&mut self, ctx: &egui::Context) {
        if !self.effort_menu_open {
            return;
        }
        // Wait for the composer to lay out the control (its rect is set during
        // the same frame, but may be missing on the very first frame).
        let Some(anchor) = self.effort_button_rect else {
            return;
        };

        let mut chosen: Option<Effort> = None;
        let mut close = false;

        // A mild scrim so the popup reads as an overlay; clicking it dismisses.
        let screen = ctx.screen_rect();
        let scrim = egui::Area::new(egui::Id::new("rush-effort-scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::ZERO, theme::SCRIM_MILD);
                response
            });
        if scrim.inner.clicked() {
            close = true;
        }

        let width = 200.0;
        let height = 128.0;
        // Stay next to the composer control; open above it when there is room.
        let x = anchor
            .left()
            .clamp(12.0, (screen.right() - width - 12.0).max(12.0));
        let y = if anchor.top() - height - 8.0 >= 12.0 {
            anchor.top() - height - 8.0
        } else {
            anchor.bottom() + 8.0
        };

        let area = egui::Area::new(egui::Id::new("rush-effort-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x, y))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(10))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 10],
                        blur: 30,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(140),
                    })
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(width - 16.0);
                        for option in [Effort::Low, Effort::Medium, Effort::High] {
                            if effort_row(ui, option, self.effort == option) {
                                chosen = Some(option);
                            }
                        }
                    });
            });

        let clicked_outside = ctx.input(|i| i.pointer.any_click())
            && ctx
                .input(|i| i.pointer.interact_pos())
                .map(|p| !area.response.rect.contains(p) && !anchor.contains(p))
                .unwrap_or(false);
        if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if let Some(option) = chosen {
            self.effort = option;
            close = true;
        }
        if close {
            self.effort_menu_open = false;
        }
    }

    /// The expanded model picker, anchored just above the composer control.
    pub(super) fn model_menu(&mut self, ctx: &egui::Context) {
        if !self.model_menu_open {
            return;
        }
        let Some(anchor) = self.model_button_rect else {
            return;
        };
        let screen = ctx.screen_rect();
        let width = 620.0_f32.min(screen.width() - 24.0);
        let height = 430.0_f32.min(screen.height() - 90.0);
        // Sit in the middle of the window rather than next to the composer.
        let x = (screen.center().x - width / 2.0)
            .round()
            .clamp(12.0, (screen.right() - width - 12.0).max(12.0));
        let y = (screen.center().y - height / 2.0)
            .round()
            .clamp(12.0, (screen.bottom() - height - 12.0).max(12.0));

        let mut selected: Option<(String, String)> = None;
        let mut close = false;
        let mut connect = false;
        let mut manage = false;
        // Models the user hid in Manage models never show in this selector.
        let hidden: HashSet<String> = self.core.config().hidden_models.iter().cloned().collect();

        // A mild scrim so the menu reads as an overlay; clicking it dismisses.
        let scrim = egui::Area::new(egui::Id::new("rush-model-scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::ZERO, theme::SCRIM_MILD);
                response
            });
        if scrim.inner.clicked() {
            close = true;
        }

        let area = egui::Area::new(egui::Id::new("rush-model-menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(x, y))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .corner_radius(egui::CornerRadius::same(12))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 12],
                        blur: 36,
                        spread: 0,
                        color: egui::Color32::from_black_alpha(140),
                    })
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(width - 24.0);
                        ui.horizontal(|ui| {
                            icons::icon(ui, icons::Icon::Search, 14.0, theme::MUTED);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.model_query)
                                    .frame(false)
                                    .hint_text("Search models")
                                    .desired_width(f32::INFINITY),
                            );
                            if icons::icon_button(ui, icons::Icon::Plus, 22.0, theme::MUTED)
                                .on_hover_text("Connect an integration")
                                .clicked()
                            {
                                connect = true;
                            }
                            if icons::icon_button(ui, icons::Icon::Sliders, 22.0, theme::MUTED)
                                .on_hover_text("Manage models")
                                .clicked()
                            {
                                manage = true;
                            }
                        });
                        ui.add_space(4.0);
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .max_height(height - 90.0)
                            .show(ui, |ui| {
                                let query = self.model_query.to_lowercase();
                                let matches = |provider: &str, model: &str| {
                                    !hidden.contains(&format!("{provider}/{model}"))
                                        && (query.is_empty()
                                            || model.to_lowercase().contains(&query)
                                            || provider.to_lowercase().contains(&query)
                                            || pretty_provider(provider)
                                                .to_lowercase()
                                                .contains(&query))
                                };
                                let effort = self.effort.label();

                                let recent: Vec<(String, String)> = self
                                    .recent_models
                                    .iter()
                                    .filter(|(provider, model)| matches(provider, model))
                                    .cloned()
                                    .collect();
                                if !recent.is_empty() {
                                    theme::section_label(ui, "Recent");
                                    for (provider, model) in recent {
                                        let is_selected =
                                            self.provider_id == provider && self.model == model;
                                        if model_row(ui, &provider, &model, is_selected, effort) {
                                            selected = Some((provider, model));
                                        }
                                    }
                                    ui.add_space(8.0);
                                }

                                let providers = self.core.provider_ids();
                                for provider in providers {
                                    let models: Vec<String> = self
                                        .provider_models(&provider)
                                        .into_iter()
                                        .filter(|model| matches(&provider, model))
                                        .collect();
                                    if models.is_empty() {
                                        continue;
                                    }
                                    theme::section_label(ui, &pretty_provider(&provider));
                                    for model in models {
                                        let is_selected =
                                            self.provider_id == provider && self.model == model;
                                        if model_row(ui, &provider, &model, is_selected, effort) {
                                            selected = Some((provider.clone(), model));
                                        }
                                    }
                                    ui.add_space(8.0);
                                }
                            });
                    });
            });

        if let Some(position) = ctx.input(|i| i.pointer.interact_pos()) {
            if ctx.input(|i| i.pointer.any_click())
                && !area.response.rect.contains(position)
                && !anchor.contains(position)
            {
                close = true;
            }
        }

        if let Some((provider, model)) = selected {
            self.select_model(provider, model);
            close = true;
        }
        if connect {
            // Open the Integrations manager (connect a provider).
            self.show_integrations = true;
            self.integrations_query.clear();
            self.connect_provider = None;
            close = true;
        }
        if manage {
            // Open the Manage-models manager (show/hide models).
            self.show_model_manager = true;
            self.manage_query.clear();
            self.fetch_all_models();
            close = true;
        }
        if close {
            self.model_menu_open = false;
        }
    }
}

/// Fold the user's text and any attachments into one message body the agent
/// sees. Attachments are wrapped in tags so the model can tell them apart.
pub(super) fn compose_user_message(text: &str, attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    if !text.is_empty() {
        out.push_str(text);
    }
    for attachment in attachments {
        if attachment.image.is_some() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "<attachment name=\"{}\">\n{}\n</attachment>",
            attachment.label, attachment.text
        ));
    }
    out
}

/// The `@` mention token ending at `caret` in `text`, if one is being typed.
/// Requires a word boundary before the `@` and no whitespace inside the token.
pub(super) fn mention_at(text: &str, caret: usize) -> Option<Mention> {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let mut start = caret;
    let mut found = false;
    while start > 0 {
        let c = chars[start - 1];
        if c == '@' {
            start -= 1;
            found = true;
            break;
        }
        if c.is_whitespace() {
            break;
        }
        start -= 1;
    }
    if !found {
        return None;
    }
    if start > 0 && !chars[start - 1].is_whitespace() {
        return None;
    }
    let query: String = chars[start + 1..caret].iter().collect();
    Some(Mention {
        start,
        end: caret,
        query,
    })
}

/// Replace the mention token with `insert` plus a trailing space, and return the
/// new text with the caret char index just after the insertion.
pub(super) fn apply_mention(text: &str, mention: &Mention, insert: &str) -> (String, usize) {
    let mut chars: Vec<char> = text.chars().collect();
    let start = mention.start.min(chars.len());
    let end = mention.end.min(chars.len()).max(start);
    let mut replacement: Vec<char> = insert.chars().collect();
    replacement.push(' ');
    let caret = start + replacement.len();
    chars.splice(start..end, replacement);
    (chars.into_iter().collect(), caret)
}

/// One row in the mention popup: icon, label, and a muted detail on the right.
pub(super) fn mention_row(ui: &mut egui::Ui, item: &MentionItem, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
    let active = selected || response.hovered();
    if active {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(6), theme::ELEVATED);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if active { theme::TEXT } else { theme::MUTED };
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 13.0, rect.center().y),
        13.0,
        color,
        item.icon,
    );
    let label = fit_text(ui, &item.label, rect.width() - 150.0, 12.0);
    ui.painter().text(
        egui::pos2(rect.left() + 26.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        color,
    );
    if !item.detail.is_empty() {
        ui.painter().text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            &item.detail,
            egui::FontId::proportional(10.5),
            theme::MUTED,
        );
    }
    response
}

/// The header's context ring: a faint track with an accent arc for the filled
/// fraction (turning amber when the window is nearly full). No dependency on a
/// widget — it paints into whatever rect it is given.
pub(super) fn draw_context_ring(painter: &egui::Painter, rect: egui::Rect, fraction: f32) {
    let center = rect.center();
    let radius = rect.width() * 0.5 - 1.0;
    painter.circle_stroke(center, radius, egui::Stroke::new(1.4_f32, theme::BORDER));
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction <= 0.001 {
        return;
    }
    let color = if fraction >= 0.85 {
        theme::WARN
    } else {
        theme::ACCENT
    };
    let start = -std::f32::consts::FRAC_PI_2;
    let sweep = fraction * std::f32::consts::TAU;
    let steps = ((sweep / 0.25).ceil() as usize).max(2);
    let points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let angle = start + sweep * (i as f32 / steps as f32);
            center + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.4_f32, color)));
}

/// A thin progress bar for the context panel.
pub(super) fn context_bar(ui: &mut egui::Ui, fraction: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 6.0), egui::Sense::hover());
    let radius = egui::CornerRadius::same(3);
    ui.painter().rect_filled(rect, radius, theme::PANEL_ALT);
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let fill = egui::Rect::from_min_size(
            rect.left_top(),
            egui::vec2(rect.width() * fraction, rect.height()),
        );
        let color = if fraction >= 0.85 {
            theme::WARN
        } else {
            theme::ACCENT
        };
        ui.painter().rect_filled(fill, radius, color);
    }
}

/// The context-budget panel body (split out so it can be snapshot-tested).
pub(super) fn context_body(
    ui: &mut egui::Ui,
    estimate: Option<ide_agent::RequestEstimate>,
    effective: u64,
) {
    let used = estimate.map(|est| est.total()).unwrap_or(0);
    ui.label(
        egui::RichText::new(format!(
            "{} / {}k effective input · {}%",
            format_tokens(used.min(u32::MAX as u64) as u32),
            effective / 1000,
            budget_percent(used, effective)
        ))
        .color(theme::MUTED)
        .size(11.5),
    );
    ui.add_space(8.0);
    match estimate {
        None => {
            ui.label(
                egui::RichText::new("No request yet — send a message and the split appears here.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
        }
        Some(est) => {
            for (label, tokens) in context_breakdown(&est) {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(label)
                            .color(theme::TEXT)
                            .size(12.0)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · {}%",
                                tokens,
                                budget_percent(tokens, effective)
                            ))
                            .color(theme::MUTED)
                            .size(11.5),
                        );
                    });
                });
                ui.add_space(4.0);
            }
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Rough estimate (~4 chars/token). The budget auto-derives from the model's \
                     context window; set a cap in Settings → General.",
                )
                .color(theme::MUTED)
                .size(11.0),
            );
        }
    }
}
