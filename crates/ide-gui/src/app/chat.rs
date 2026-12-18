//! The agent surface: header/context indicator, transcript container, live block, plan strip/popup, and the retry chip.

use super::composer::{context_bar, draw_context_ring};
use super::*;

impl RushApp {
    /// The agent surface: status row, transcript, docked composer.
    pub(super) fn agent_body(&mut self, ui: &mut egui::Ui) {
        let panel_rect = ui.max_rect();
        ui.horizontal(|ui| {
            // While a file owns the centre the chat rides in the left panel, so
            // the show/hide toggle sits where the "Agent" label used to be.
            if self.active_file.is_some() {
                let shown = self.show_chat_panel;
                if icons::icon_button(
                    ui,
                    icons::Icon::ChatPanel,
                    22.0,
                    if shown { theme::TEXT } else { theme::MUTED },
                )
                .on_hover_text(if shown {
                    "Hide chat panel"
                } else {
                    "Show chat panel"
                })
                .clicked()
                {
                    self.show_chat_panel = !self.show_chat_panel;
                    self.show_home = false;
                    self.model_menu_open = false;
                }
            } else {
                theme::section_label(ui, "Agent");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.busy {
                    theme::pill(ui, "working", theme::ACCENT, theme::ACCENT_DIM);
                }
                self.context_indicator(ui, panel_rect);
            });
        });
        ui.add_space(2.0);

        let history = self.chat.clone();
        let elapsed = self
            .turn_started
            .map(|start| start.elapsed().as_secs())
            .unwrap_or(0);
        let activity = std::mem::take(&mut self.activity);
        let streaming = std::mem::take(&mut self.streaming);
        let reasoning = std::mem::take(&mut self.reasoning);
        let busy = self.busy;
        let model_name = self.model.clone();
        let retrying = self.retrying.clone();
        let mut empty_action: Option<EmptyChoice> = None;
        let mut open_request: Option<ChatOpen> = None;
        // Whether the active provider has a usable key (drives the onboarding CTA).
        // Reads config/env only, so it works with a thin core.
        let provider_ready = self.core.provider_has_key(&self.provider_id);

        // The transcript fills the whole column; the composer floats on an
        // opaque rounded tray pinned to the bottom, so messages slide behind it.
        let area = ui.available_rect_before_wrap();
        let tray_height = self.composer_tray_height;

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show_inside(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(false)
                    .show(ui, |ui| {
                        if history.is_empty() && !busy {
                            empty_action = render_empty_state(ui, provider_ready);
                        }
                        // The conversation is the one place text is selectable.
                        ui.style_mut().interaction.selectable_labels = true;
                        let mut clicked_file: Option<ChatOpen> = None;
                        if let Some(image) = render_chat(
                            ui,
                            &history,
                            &mut self.transcript_images,
                            &mut clicked_file,
                        ) {
                            self.set_preview(Some(image));
                        }
                        if clicked_file.is_some() {
                            open_request = clicked_file;
                        }
                        if busy || !streaming.is_empty() {
                            render_live(
                                ui,
                                &reasoning,
                                &streaming,
                                &activity,
                                elapsed,
                                &model_name,
                                retrying.as_deref(),
                            );
                        }
                        // Leave room so the last message can scroll clear of
                        // the tray instead of hiding behind it forever.
                        ui.add_space(tray_height + 8.0);
                    });
            });

        self.composer_tray_height = self.composer_tray(ui.ctx(), area);

        self.activity = activity;
        self.streaming = streaming;
        self.reasoning = reasoning;
        match empty_action {
            Some(EmptyChoice::Starter(text)) => self.input = text,
            Some(EmptyChoice::Connect) => {
                let id = self.provider_id.clone();
                self.open_integrations_for(&id);
            }
            None => {}
        }
        // A click on a tool row's file path opens code in the editor and readable
        // text in a right-panel preview; an edit tool also opens its changed lines.
        if let Some(request) = open_request {
            let root = self.active_project_path();
            match request {
                ChatOpen::File(target) => {
                    let path = root.join(&target);
                    if !path.is_file() {
                        self.report_error(format!("can't open {target}"));
                    } else if is_code_path(&path) {
                        self.open_file(path);
                    } else if is_text_file(&path) {
                        self.open_reader_tab(path);
                    } else {
                        self.report_error(format!("{target} is not a readable text file"));
                    }
                }
                ChatOpen::Edit {
                    path: target,
                    before,
                    after,
                } => {
                    let path = root.join(&target);
                    if path.is_file() {
                        self.open_file(path.clone());
                    } else {
                        self.report_error(format!("can't open {target}"));
                    }
                    let before = before
                        .or_else(|| {
                            self.change_ledger
                                .snapshot()
                                .into_iter()
                                .find(|change| path_key(&change.path) == path_key(&path))
                                .and_then(|change| change.before)
                        })
                        .unwrap_or_default();
                    self.open_edit_diff_tab(path, before, after);
                }
            }
        }
    }

    /// The header's context ring and `used · $cost` label. The ring fills with
    /// how full the model's context window is; the label shows the tokens the
    /// model is currently holding and the estimated cost of the conversation.
    pub(super) fn context_indicator(&self, ui: &mut egui::Ui, panel_rect: egui::Rect) {
        let (used, _, fraction, _) = self.context_usage();
        if used == 0 && self.session_cost <= 0.0 {
            return;
        }
        let mut label = fmt_tokens(used);
        if self.session_cost > 0.0 {
            label.push_str(&format!(" · {}", fmt_cost(self.session_cost)));
        }
        // Right-to-left layout: the label is added first (rightmost); the ring
        // then sits to its left.
        let label_response = ui.label(egui::RichText::new(label).color(theme::MUTED).size(10.5));
        ui.add_space(4.0);
        let (rect, ring_response) =
            ui.allocate_exact_size(egui::vec2(13.0, 13.0), egui::Sense::hover());
        draw_context_ring(ui.painter(), rect, fraction);
        // Hovering the label or the ring opens the breakdown panel; keeping the
        // pointer over the panel holds it open (via the panel rect from the last
        // frame).
        let id = egui::Id::new("context-panel-rect");
        let previous = ui
            .ctx()
            .memory(|memory| memory.data.get_temp::<egui::Rect>(id))
            .unwrap_or(egui::Rect::NOTHING);
        let keeping_open = previous != egui::Rect::NOTHING
            && ui.ctx().input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|pos| previous.expand(6.0).contains(pos))
            });
        if label_response.hovered() || ring_response.hovered() || keeping_open {
            let response = self.context_panel(ui.ctx(), panel_rect, rect.bottom());
            ui.ctx()
                .memory_mut(|memory| memory.data.insert_temp(id, response.rect));
        } else if previous != egui::Rect::NOTHING {
            ui.ctx()
                .memory_mut(|memory| memory.data.insert_temp(id, egui::Rect::NOTHING));
        }
    }

    /// `(used, limit, fraction, price)` for the header's context ring — the
    /// latest request's input size against the model's window, plus its price.
    pub(super) fn context_usage(&self) -> (u64, u64, f32, Option<(f64, f64)>) {
        let limit = self
            .core
            .config()
            .context_tokens(&self.provider_id, &self.model) as u64;
        // Prefer the live request size; fall back to the last turn's input when a
        // provider doesn't stream per-request usage.
        let used = if self.context_used > 0 {
            self.context_used
        } else {
            self.last_usage.map(|usage| usage.input_tokens).unwrap_or(0)
        };
        let fraction = if limit > 0 {
            (used as f32 / limit as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let price = self
            .core
            .config()
            .model_price(&self.provider_id, &self.model);
        (used, limit, fraction, price)
    }

    /// The panel shown when the header's context ring is hovered: how full the
    /// window is, what the context is spent on (system / conversation / tool
    /// schemas), and the cost estimate. It drops **under the indicator, filling
    /// the chat column**.
    pub(super) fn context_panel(
        &self,
        ctx: &egui::Context,
        panel_rect: egui::Rect,
        top: f32,
    ) -> egui::Response {
        let (used, limit, fraction, price) = self.context_usage();
        // Fill the chat column, inset a little from its edges.
        let inner = (panel_rect.width() - 16.0 - 20.0).max(160.0);
        egui::Area::new(egui::Id::new("context-panel"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_TOP)
            .fixed_pos(egui::pos2(panel_rect.left() + 8.0, top + 6.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width(inner);
                        ui.set_max_width(inner);
                        ui.label(
                            egui::RichText::new("Context")
                                .strong()
                                .color(theme::TEXT)
                                .size(12.0),
                        );
                        ui.add_space(3.0);
                        let head = if limit > 0 {
                            format!(
                                "{} of {} tokens · {}% full",
                                fmt_tokens(used),
                                fmt_tokens(limit),
                                (fraction * 100.0).round() as u32
                            )
                        } else {
                            format!("{} tokens in context", fmt_tokens(used))
                        };
                        ui.label(egui::RichText::new(head).color(theme::MUTED).size(11.0));
                        ui.add_space(5.0);
                        context_bar(ui, fraction, 240.0);
                        if let Some(estimate) = self.last_estimate {
                            ui.add_space(9.0);
                            ui.label(
                                egui::RichText::new("What it is spent on")
                                    .color(theme::MUTED)
                                    .size(10.5),
                            );
                            ui.add_space(3.0);
                            let total = estimate.total().max(1);
                            for (name, tokens) in context_breakdown(&estimate) {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(name).color(theme::TEXT).size(11.5),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "{} · {}%",
                                                    fmt_tokens(tokens),
                                                    tokens * 100 / total
                                                ))
                                                .color(theme::MUTED)
                                                .size(11.0),
                                            );
                                        },
                                    );
                                });
                            }
                        }
                        ui.add_space(9.0);
                        let mut cost = if self.session_cost > 0.0 {
                            format!("~{} this conversation", fmt_cost(self.session_cost))
                        } else {
                            "cost estimate appears after the first turn".to_string()
                        };
                        if let Some((price_in, price_out)) = price {
                            cost.push_str(&format!(
                                " · ${:.2}/M in · ${:.2}/M out",
                                price_in * 1_000_000.0,
                                price_out * 1_000_000.0
                            ));
                        }
                        ui.label(egui::RichText::new(cost).color(theme::MUTED).size(10.5));
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(
                                "Rough estimate — the token split assumes ~4 chars/token and \
                                 prices are list estimates.",
                            )
                            .color(theme::MUTED)
                            .size(10.0),
                        );
                    });
            })
            .response
    }

    /// The one-click retry chip shown above the composer after a turn fails.
    /// Returns `true` when clicked.
    pub(super) fn retry_chip(&mut self, ui: &mut egui::Ui) -> bool {
        let full_reason = self
            .last_turn_error
            .as_deref()
            .map(|err| err.trim_start_matches("error: ").trim().to_string())
            .unwrap_or_else(|| "the last turn failed".to_string());
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
        let fill = if response.hovered() {
            theme::PANEL
        } else {
            theme::PANEL_ALT
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(8), fill);
        let color = if response.hovered() {
            theme::TEXT
        } else {
            theme::MUTED
        };
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 14.0, rect.center().y),
            13.0,
            theme::WARN,
            icons::Icon::Refresh,
        );
        // Fit the reason into the row instead of running under the edge.
        let budget = (((rect.width() - 90.0).max(40.0)) / 6.2) as usize;
        ui.painter().text(
            egui::pos2(rect.left() + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            format!("Retry · {}", truncate_chars(&full_reason, budget.min(64))),
            egui::FontId::proportional(11.5),
            color,
        );
        let response = if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            response.on_hover_text("Re-run the last turn")
        } else {
            response
        };
        response.clicked()
    }

    /// The collapsed plan row drawn above the composer. Returns its rect so the
    /// expanded popup can be anchored to it.
    pub(super) fn plan_strip(&mut self, ui: &mut egui::Ui) -> egui::Rect {
        let done = self
            .plan
            .iter()
            .filter(|item| item.status == TaskStatus::Completed)
            .count();
        let total = self.plan.len();
        let running = self
            .plan
            .iter()
            .find(|item| item.status == TaskStatus::InProgress)
            .map(|item| item.display().to_string());
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(8), theme::PANEL_ALT);
        let color = if response.hovered() || self.plan_open {
            theme::TEXT
        } else {
            theme::MUTED
        };
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 14.0, rect.center().y),
            13.0,
            color,
            icons::Icon::List,
        );
        let label = match running {
            Some(step) => format!("Plan  {done}/{total} · {}", truncate_chars(&step, 44)),
            None => format!("Plan  {done}/{total}"),
        };
        ui.painter().text(
            egui::pos2(rect.left() + 26.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(11.5),
            color,
        );
        icons::paint(
            ui.painter(),
            rect.right_center() - egui::vec2(12.0, 0.0),
            13.0,
            color,
            if self.plan_open {
                icons::Icon::ChevronDown
            } else {
                icons::Icon::ChevronRight
            },
        );
        if response.clicked() {
            self.plan_open = !self.plan_open;
        }
        rect
    }

    /// The expanded plan, floating above the strip like the model picker.
    pub(super) fn plan_popup(&mut self, ctx: &egui::Context, above: egui::Rect, width: f32) {
        egui::Area::new(egui::Id::new("plan-popup"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(above.left_top() - egui::vec2(0.0, 6.0))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_max_width((width - 28.0).max(160.0));
                        render_plan(ui, &self.plan);
                    });
            });
    }

    /// A conversation with no file open: centred column, Claude-style.
    pub(super) fn chat_main(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().min(880.0);
        let side = ((ui.available_width() - width) * 0.5).max(0.0);
        let height = (ui.available_height() - 2.0).max(120.0);
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(
                egui::vec2(width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.add_space(10.0);
                    self.agent_body(ui);
                },
            );
        });
    }
}
