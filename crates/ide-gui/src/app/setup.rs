//! First-run Agent setup wizard (code map, memory, tools/MCP) and its illustrations.

use super::*;

impl RushApp {
    /// First-run (and re-openable) agent setup: project code map, tools/MCP and
    /// conversation memory. Every choice stays available in Settings.
    /// Full-window agent setup: explanations + confirmations on the left,
    /// worked examples on the right. Shown on first use (and from Settings or
    /// the palette); it is a page, not a dialog, so it can span the window.
    /// Full-window agent setup: an explanation/confirmation panel on the left
    /// and a preview panel on the right. Shown on first use (and re-openable
    /// from Settings or the palette); it renders as two full-height cards.
    /// Full-window agent setup wizard. Each feature gets its own two-panel
    /// page: preview/examples on the left, explanation + confirmation on the
    /// right, with Back/Next (or Done) and three step pills at the bottom.
    /// Full-window agent setup wizard. Steps are ordered Code map → Memory →
    /// Tools & MCP (tools always last), each a two-panel page: illustration on
    /// the left, explanation + inline configuration on the right. Progress is
    /// persisted (`UiPrefs::agent_setup_step`) so leaving and reopening resumes.
    pub(super) fn agent_setup_page(&mut self, ui: &mut egui::Ui) {
        let mut prefs = self.core.config().ui.clone();
        let snapshot = prefs.clone();
        let step = self.agent_setup_step.min(2);
        let tools = self.core.agent_tools();
        let mut permissions = self.core.config().tool_permissions.clone();
        let permissions_snapshot = permissions.clone();
        let mut tools_open = self.setup_tools_open;

        let avail = ui.available_size();
        let gap = 16.0;
        let footer_h = 58.0;
        let panel_h = (avail.y - footer_h).max(200.0);
        // Two panels + the explicit gap + egui's item spacing around it.
        let spacing = ui.spacing().item_spacing.x;
        let panel_w = ((avail.x - gap - spacing) / 2.0).max(300.0);

        let mut nav = SetupNav::default();
        let art = self.onboarding_art.texture(ui.ctx(), step);
        ui.horizontal_top(|ui| {
            setup_preview_panel(ui, step, panel_w - 48.0, panel_h - 48.0, art.as_ref());
            ui.add_space(gap);
            nav = setup_confirm_panel(
                ui,
                step,
                panel_w - 48.0,
                panel_h - 48.0,
                &mut prefs,
                &tools,
                &mut permissions,
                &mut tools_open,
            );
        });
        self.setup_tools_open = tools_open;

        ui.add_space(6.0);
        if let Some(step) = setup_pager(ui, step) {
            self.agent_setup_step = step;
        }
        if nav.back {
            self.agent_setup_step = self.agent_setup_step.saturating_sub(1);
        }
        if nav.next {
            self.agent_setup_step = (self.agent_setup_step + 1).min(2);
        }
        if nav.done {
            self.agent_setup_step = 0;
        }
        prefs.agent_setup_step = self.agent_setup_step as u32;
        if nav.done || nav.skip {
            prefs.agent_setup_seen = true;
        }

        if permissions != permissions_snapshot {
            self.core.config_mut().tool_permissions = permissions;
            self.save_config();
        }
        if prefs != snapshot {
            self.core.config_mut().ui = prefs;
            self.save_config();
        }
        if nav.done || nav.skip {
            self.show_agent_setup = false;
        }
    }
}

/// Small uppercase label used above titles and preview groups.
pub(super) fn setup_eyebrow(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .strong()
            .size(10.5)
            .color(theme::MUTED),
    );
}

/// The left-hand panel: one concrete preview per wizard step.
pub(super) fn setup_preview_panel(
    ui: &mut egui::Ui,
    step: usize,
    width: f32,
    height: f32,
    art: Option<&egui::TextureHandle>,
) {
    egui::Frame::NONE
        .fill(theme::PANEL)
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(24))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.set_height(height);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("agent-setup-preview")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                setup_eyebrow(ui, "PREVIEW");
                                ui.add_space(8.0);
                                let title = match step {
                                    0 => "Find the function, not the file",
                                    1 => "Long chats stay workable",
                                    _ => "Only the tools in play",
                                };
                                ui.label(
                                    egui::RichText::new(title)
                                        .font(theme::serif(22.0))
                                        .color(theme::TEXT),
                                );
                                ui.add_space(18.0);
                                if let Some(texture) = art {
                                    let width = ui.available_width();
                                    let ratio = texture.size()[1] as f32 / texture.size()[0] as f32;
                                    let response = ui.add(
                                        egui::Image::new(texture)
                                            .fit_to_exact_size(egui::vec2(width, width * ratio))
                                            .corner_radius(egui::CornerRadius::same(12)),
                                    );
                                    ui.painter().rect_stroke(
                                        response.rect,
                                        egui::CornerRadius::same(12),
                                        egui::Stroke::new(1.0_f32, theme::BORDER),
                                        egui::StrokeKind::Inside,
                                    );
                                } else {
                                    // Fallback when the embedded art cannot be decoded.
                                    setup_illustration(ui, step, ui.available_width());
                                }
                            });
                    },
                );
            });
        });
}

/// A hand-drawn vector illustration for one wizard step (no image assets).
pub(super) fn setup_illustration(ui: &mut egui::Ui, step: usize, width: f32) {
    let height = (width * 0.58).clamp(220.0, 330.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect(
        rect,
        egui::CornerRadius::same(12),
        theme::BG,
        egui::Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink(22.0);
    match step {
        0 => draw_code_map(painter, inner),
        1 => draw_tool_hub(painter, inner),
        _ => draw_memory(painter, inner),
    }
}

pub(super) fn paint_card(
    painter: &egui::Painter,
    rect: egui::Rect,
    fill: egui::Color32,
    stroke: egui::Color32,
) {
    painter.rect(
        rect,
        egui::CornerRadius::same(7),
        fill,
        egui::Stroke::new(1.0_f32, stroke),
        egui::StrokeKind::Inside,
    );
}

pub(super) fn paint_link(painter: &egui::Painter, from: egui::Pos2, to: egui::Pos2) {
    painter.line_segment(
        [from, to],
        egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.35)),
    );
}

/// Step 1: a map of code blocks with one symbol picked out under a magnifier.
pub(super) fn draw_code_map(painter: &egui::Painter, inner: egui::Rect) {
    let w = inner.width();
    let h = inner.height();
    let at = |x: f32, y: f32| egui::pos2(inner.left() + w * x, inner.top() + h * y);
    let node = |x: f32, y: f32, nw: f32, nh: f32| {
        egui::Rect::from_center_size(at(x, y), egui::vec2(w * nw, h * nh))
    };

    let faint = [
        (0.14, 0.24, 0.13, 0.16),
        (0.34, 0.14, 0.11, 0.12),
        (0.16, 0.66, 0.15, 0.16),
        (0.40, 0.76, 0.10, 0.12),
        (0.40, 0.42, 0.10, 0.12),
    ];
    let rects: Vec<egui::Rect> = faint
        .iter()
        .map(|(x, y, nw, nh)| node(*x, *y, *nw, *nh))
        .collect();
    for pair in [(0, 1), (0, 2), (0, 4), (2, 3), (4, 1), (4, 3)] {
        paint_link(painter, rects[pair.0].center(), rects[pair.1].center());
    }
    for rect in &rects {
        paint_card(painter, *rect, theme::PANEL_ALT, theme::BORDER);
        paint_bars(painter, *rect, theme::MUTED.gamma_multiply(0.35));
    }

    // The picked symbol: accent node + a detail card showing its body.
    let picked = node(0.52, 0.52, 0.13, 0.15);
    paint_link(painter, rects[4].center(), picked.center());
    paint_card(painter, picked, theme::PANEL_ALT, theme::ACCENT);
    paint_bars(painter, picked, theme::ACCENT);

    let detail = egui::Rect::from_min_size(at(0.63, 0.40), egui::vec2(w * 0.32, h * 0.44));
    paint_card(
        painter,
        detail,
        theme::PANEL_ALT,
        theme::MUTED.gamma_multiply(0.5),
    );
    let mut y = detail.top() + 14.0;
    for (index, frac) in [0.62_f32, 0.86, 0.44, 0.72].iter().enumerate() {
        let width = (detail.width() - 24.0) * frac;
        let color = if index == 1 {
            theme::ACCENT
        } else {
            theme::MUTED.gamma_multiply(0.35)
        };
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(detail.left() + 12.0, y), egui::vec2(width, 4.0)),
            egui::CornerRadius::same(2),
            color,
        );
        y += 13.0;
    }

    // Magnifier over the picked node.
    let center = picked.center();
    let radius = h * 0.17;
    painter.circle_stroke(center, radius, egui::Stroke::new(1.5_f32, theme::ACCENT));
    painter.line_segment(
        [
            center + egui::vec2(radius * 0.7, radius * 0.7),
            center + egui::vec2(radius * 1.25, radius * 1.25),
        ],
        egui::Stroke::new(2.0_f32, theme::ACCENT),
    );
}

/// Step 2: a hub wired to modules, one guarded, some dimmed.
pub(super) fn draw_tool_hub(painter: &egui::Painter, inner: egui::Rect) {
    let w = inner.width();
    let h = inner.height();
    let at = |x: f32, y: f32| egui::pos2(inner.left() + w * x, inner.top() + h * y);

    let hub = egui::Rect::from_center_size(inner.center(), egui::vec2(w * 0.24, h * 0.30));
    let modules = [
        (-0.36, -0.28, false),
        (0.36, -0.30, false),
        (-0.40, 0.30, false),
        (0.38, 0.32, true),
        (0.02, -0.42, false),
    ];
    let chip = |x: f32, y: f32| {
        egui::Rect::from_center_size(at(0.5 + x, 0.5 + y), egui::vec2(w * 0.16, h * 0.18))
    };

    for (index, (x, y, accent)) in modules.iter().enumerate() {
        let rect = chip(*x, *y);
        paint_link(painter, hub.center(), rect.center());
        let fill = if *accent {
            theme::ACCENT_DIM
        } else {
            theme::PANEL_ALT
        };
        let stroke = if *accent {
            theme::ACCENT
        } else {
            theme::BORDER
        };
        paint_card(painter, rect, fill, stroke);
        paint_bars(
            painter,
            rect,
            if *accent {
                theme::ACCENT
            } else {
                theme::MUTED.gamma_multiply(0.35)
            },
        );
        if index == 1 {
            // Guarded connection: a shield on the link.
            let mid = (hub.center() + rect.center().to_vec2()) * 0.5;
            let s = egui::vec2(w * 0.030, h * 0.075);
            let points = vec![
                mid + egui::vec2(-s.x, -s.y),
                mid + egui::vec2(s.x, -s.y),
                mid + egui::vec2(s.x, s.y * 0.35),
                mid + egui::vec2(0.0, s.y),
                mid + egui::vec2(-s.x, s.y * 0.35),
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                theme::ACCENT,
                egui::Stroke::new(1.0_f32, theme::BG),
            ));
        }
    }

    paint_card(painter, hub, theme::PANEL_ALT, theme::ACCENT);
    for (index, frac) in [0.52_f32, 0.68, 0.38].iter().enumerate() {
        let width = (hub.width() - 24.0) * frac;
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(hub.left() + 12.0, hub.top() + 16.0 + index as f32 * 13.0),
                egui::vec2(width, 4.0),
            ),
            egui::CornerRadius::same(2),
            theme::MUTED.gamma_multiply(0.45),
        );
    }
}

/// Step 3: a stack of turns folding down into an archive, one card pulled back.
pub(super) fn draw_memory(painter: &egui::Painter, inner: egui::Rect) {
    let w = inner.width();
    let h = inner.height();
    let at = |x: f32, y: f32| egui::pos2(inner.left() + w * x, inner.top() + h * y);

    // Live turns stacked on the left (each card stays visible).
    for index in 0..3 {
        let rect = egui::Rect::from_min_size(
            at(0.05 + index as f32 * 0.035, 0.10 + index as f32 * 0.19),
            egui::vec2(w * 0.24, h * 0.20),
        );
        paint_card(painter, rect, theme::PANEL_ALT, theme::BORDER);
        paint_bars(painter, rect, theme::MUTED.gamma_multiply(0.35));
    }
    paint_link(painter, at(0.30, 0.30), at(0.42, 0.38));
    paint_link(painter, at(0.30, 0.62), at(0.42, 0.56));

    // Compressed bars in the middle.
    for index in 0..4 {
        let width = w * (0.17 - index as f32 * 0.014);
        painter.rect_filled(
            egui::Rect::from_min_size(
                at(0.42, 0.36 + index as f32 * 0.065),
                egui::vec2(width, 4.0),
            ),
            egui::CornerRadius::same(2),
            theme::MUTED.gamma_multiply(0.35),
        );
    }

    // Archive drawer on the right.
    let drawer = egui::Rect::from_min_size(at(0.60, 0.34), egui::vec2(w * 0.30, h * 0.46));
    paint_card(painter, drawer, theme::PANEL_ALT, theme::BORDER);
    for index in 0..2 {
        painter.line_segment(
            [
                egui::pos2(
                    drawer.left() + 12.0,
                    drawer.top() + 18.0 + index as f32 * 18.0,
                ),
                egui::pos2(
                    drawer.right() - 12.0,
                    drawer.top() + 18.0 + index as f32 * 18.0,
                ),
            ],
            egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.5)),
        );
    }

    // One turn pulled out above the drawer, with an upward retrieval arrow.
    let pulled = egui::Rect::from_min_size(at(0.61, 0.04), egui::vec2(w * 0.26, h * 0.20));
    paint_card(painter, pulled, theme::ACCENT_DIM, theme::ACCENT);
    paint_bars(painter, pulled, theme::ACCENT);

    let start = at(0.73, 0.33);
    let tip = at(0.73, 0.275);
    painter.line_segment([start, tip], egui::Stroke::new(1.5_f32, theme::ACCENT));
    painter.line_segment(
        [tip, tip + egui::vec2(-6.0, 7.0)],
        egui::Stroke::new(1.5_f32, theme::ACCENT),
    );
    painter.line_segment(
        [tip, tip + egui::vec2(6.0, 7.0)],
        egui::Stroke::new(1.5_f32, theme::ACCENT),
    );
}

/// Three short "text" bars inside a card, to suggest content without words.
pub(super) fn paint_bars(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    for (index, frac) in [0.70_f32, 0.50, 0.62].iter().enumerate() {
        let width = (rect.width() - 20.0) * frac;
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + 10.0, rect.top() + 10.0 + index as f32 * 8.0),
                egui::vec2(width, 3.0),
            ),
            egui::CornerRadius::same(2),
            color,
        );
    }
}

/// The right-hand panel: explanation, the confirmation control and navigation.
#[allow(clippy::too_many_arguments)]
pub(super) fn setup_confirm_panel(
    ui: &mut egui::Ui,
    step: usize,
    width: f32,
    height: f32,
    prefs: &mut UiPrefs,
    tools: &[ide_app::AgentTool],
    permissions: &mut std::collections::BTreeMap<String, String>,
    tools_open: &mut bool,
) -> SetupNav {
    let mut nav = SetupNav::default();
    egui::Frame::NONE
        .fill(theme::PANEL)
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::same(24))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.set_height(height);

                let scroll_h = (height - 48.0).max(140.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(width, scroll_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("agent-setup-confirm")
                            .max_height(scroll_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                let (title, body) = match step {
                                    0 => (
                                        "Project code map",
                                        "The agent searches symbols across your project — Rust, \
                                         TypeScript/JavaScript, Python and Go — and reads only \
                                         the definition it picked. A 1,200-line file can cost one \
                                         function instead of the whole file, which keeps whole \
                                         files out of the context window.",
                                    ),
                                    1 => (
                                        "Conversation memory",
                                        "When a chat nears the input budget, older turns move to \
                                         a searchable archive instead of being dropped. Nothing \
                                         is deleted: the full transcript stays saved, readable and \
                                         searchable.",
                                    ),
                                    _ => (
                                        "Tools & MCP",
                                        "Rush always ships a small set of tools. MCP servers \
                                         publish their schemas only when the agent needs them, and \
                                         every side effect still asks for approval in Ask mode.",
                                    ),
                                };
                                ui.label(
                                    egui::RichText::new(title)
                                        .font(theme::serif(24.0))
                                        .color(theme::TEXT),
                                );
                                ui.add_space(10.0);
                                ui.label(egui::RichText::new(body).color(theme::TEXT).size(12.0));
                                ui.add_space(12.0);
                                let bullets = match step {
                                    0 => [
                                        "Search by name across the whole project",
                                        "Read one definition, not the whole file",
                                        "Refreshed after every agent edit",
                                    ],
                                    1 => [
                                        "Folds at 92% of the input budget",
                                        "Keeps the last 5 turns verbatim",
                                        "Search the archive at any time",
                                    ],
                                    _ => [
                                        "Built-ins are always available",
                                        "MCP schemas load only when needed",
                                        "Writes and MCP calls ask first",
                                    ],
                                };
                                for bullet in bullets {
                                    setup_bullet(ui, bullet);
                                }
                                ui.add_space(16.0);

                                match step {
                                    0 => setup_step(
                                        ui,
                                        "01",
                                        "Enable the code map",
                                        "search_symbols + read_symbol, refreshed on every edit.",
                                        &mut prefs.symbol_index,
                                    ),
                                    1 => setup_step(
                                        ui,
                                        "02",
                                        "Fold old context",
                                        &format!(
                                            "Trigger at {}%, keep the last {} turns verbatim.",
                                            prefs.fold_trigger_pct, prefs.keep_recent_groups
                                        ),
                                        &mut prefs.fold_context,
                                    ),
                                    _ => setup_tools_panel(ui, tools, tools_open, permissions),
                                }
                            });
                    },
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if step > 0 && theme::ghost_button(ui, "Back").clicked() {
                        nav.back = true;
                    }
                    if theme::ghost_button(ui, "Skip").clicked() {
                        nav.skip = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if step == 2 { "Done" } else { "Next" };
                        if theme::primary_button(ui, label).clicked() {
                            if step == 2 {
                                nav.done = true;
                            } else {
                                nav.next = true;
                            }
                        }
                    });
                });
            });
        });
    nav
}

/// Three small elongated dots, centered under the panels. The active dot grows
/// with a short animation; all are clickable.
pub(super) fn setup_pager(ui: &mut egui::Ui, step: usize) -> Option<usize> {
    let count = 3usize;
    let gap = 7.0;
    let widths: Vec<f32> = (0..count)
        .map(|index| {
            let t = ui.ctx().animate_bool_with_time(
                ui.id().with(("setup-dot", index)),
                index == step,
                0.18,
            );
            egui::lerp(16.0..=26.0, t)
        })
        .collect();
    let total = widths.iter().sum::<f32>() + gap * (count as f32 - 1.0);
    let start = ((ui.available_width() - total) * 0.5).max(0.0);

    let mut clicked = None;
    ui.scope(|ui| {
        // Explicit gaps only; default item spacing would shift the row right.
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            ui.add_space(start);
            for (index, width) in widths.iter().enumerate() {
                if index > 0 {
                    ui.add_space(gap);
                }
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(*width, 5.0), egui::Sense::click());
                let hover = ui.ctx().animate_bool_with_time(
                    response.id.with("hover"),
                    response.hovered(),
                    0.12,
                );
                let color = if index == step {
                    theme::ACCENT
                } else {
                    lerp_color(theme::BORDER, theme::MUTED, hover)
                };
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::same(3), color);
                if response.clicked() {
                    clicked = Some(index);
                }
                if response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            }
        });
    });
    clicked
}

/// A muted bullet line used in the confirmation panel.
pub(super) fn setup_bullet(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("•").color(theme::ACCENT).size(11.0));
        ui.label(egui::RichText::new(text).color(theme::MUTED).size(11.5));
    });
}

/// A settings row: number badge, title + detail, and an animated switch on the
/// right. The whole row is clickable and gets a soft hover lift.
pub(super) fn setup_step(
    ui: &mut egui::Ui,
    index: &str,
    title: &str,
    detail: &str,
    enabled: &mut bool,
) {
    let mut switch_clicked = false;
    let response = egui::Frame::NONE
        .fill(theme::PANEL_ALT)
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                setup_step_badge(ui, index);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 50.0).max(120.0));
                    ui.label(
                        egui::RichText::new(title)
                            .strong()
                            .size(14.0)
                            .color(theme::TEXT),
                    );
                    ui.add_space(3.0);
                    ui.label(egui::RichText::new(detail).color(theme::MUTED).size(11.5));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    switch_clicked = setup_switch(ui, enabled, title).clicked();
                });
            });
        })
        .response;

    let row = response.interact(egui::Sense::click());
    if row.clicked() && !switch_clicked {
        *enabled = !*enabled;
    }
    paint_row_hover(ui, &row);
}

/// The Tools & MCP configuration: one switch reveals the inline tool list, and
/// each tool gets a simple Allow / Ask / Deny dropdown.
pub(super) fn setup_tools_panel(
    ui: &mut egui::Ui,
    tools: &[ide_app::AgentTool],
    open: &mut bool,
    permissions: &mut std::collections::BTreeMap<String, String>,
) {
    let mut switch_clicked = false;
    let mut row_clicked = false;
    let mut header_rect = None;
    let response = egui::Frame::NONE
        .fill(theme::PANEL_ALT)
        .stroke(egui::Stroke::new(1.0_f32, theme::BORDER))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                let header = ui.horizontal_top(|ui| {
                    setup_step_badge(ui, "03");
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 50.0).max(120.0));
                        ui.label(
                            egui::RichText::new("Tool permissions")
                                .strong()
                                .size(14.0)
                                .color(theme::TEXT),
                        );
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(
                                "Show the tools this app offers and choose Allow, Ask or Deny \
                                 for each one.",
                            )
                            .color(theme::MUTED)
                            .size(11.5),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        switch_clicked =
                            setup_switch(ui, open, "Show tools and permissions").clicked();
                    });
                });
                header_rect = Some(header.response.rect);
                if *open {
                    ui.add_space(10.0);
                    for tool in tools {
                        row_clicked |= setup_tool_row(ui, tool, permissions);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("Add MCP servers in Settings → Extensions.")
                            .color(theme::MUTED)
                            .size(10.5),
                    );
                }
            });
        })
        .response;

    // Hover lifts the whole card like the other steps; clicking the header
    // toggles it. Hover-only so the card never steals clicks from the tool
    // dropdowns. Once expanded, the list owns the surface and the card is not
    // highlighted.
    if !*open {
        let card = response.interact(egui::Sense::hover());
        paint_row_hover(ui, &card);
    }
    if let Some(rect) = header_rect {
        // Leave the switch's right-hand area to the switch itself.
        let target = egui::Rect::from_min_max(
            rect.min,
            egui::pos2((rect.right() - 52.0).max(rect.left()), rect.bottom()),
        );
        let header = ui.interact(
            target,
            ui.id().with("agent-setup-tools-header"),
            egui::Sense::click(),
        );
        if header.clicked() && !switch_clicked && !row_clicked {
            *open = !*open;
        }
        if header.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
}

pub(super) fn setup_tool_row(
    ui: &mut egui::Ui,
    tool: &ide_app::AgentTool,
    permissions: &mut std::collections::BTreeMap<String, String>,
) -> bool {
    let current = permissions
        .get(&tool.name)
        .cloned()
        .unwrap_or_else(|| tool.level.clone());
    let mut combo_clicked = false;
    let response = egui::Frame::NONE
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - 100.0).max(140.0));
                    ui.label(
                        egui::RichText::new(&tool.name)
                            .monospace()
                            .size(11.5)
                            .color(theme::TEXT),
                    );
                    if !tool.description.is_empty() {
                        ui.label(
                            egui::RichText::new(&tool.description)
                                .color(theme::MUTED)
                                .size(10.5),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let inner = egui::ComboBox::from_id_salt(("tool-permission", &tool.name))
                        .selected_text(level_label(&current))
                        .width(84.0)
                        .show_ui(ui, |ui| {
                            for level in ["allow", "ask", "deny"] {
                                if ui
                                    .selectable_label(current == level, level_label(level))
                                    .clicked()
                                    && current != level
                                {
                                    permissions.insert(tool.name.clone(), level.to_string());
                                }
                            }
                        });
                    combo_clicked = inner.response.clicked();
                });
            });
        })
        .response;
    paint_row_hover(ui, &response);
    combo_clicked
}

pub(super) fn level_label(level: &str) -> &'static str {
    match level {
        "allow" => "Allow",
        "deny" => "Deny",
        _ => "Ask",
    }
}

pub(super) fn setup_step_badge(ui: &mut egui::Ui, index: &str) {
    egui::Frame::NONE
        .fill(theme::ACCENT_DIM)
        .corner_radius(egui::CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(7, 4))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(index)
                    .monospace()
                    .size(10.5)
                    .color(theme::ACCENT),
            );
        });
}

/// A small iOS-style switch with an animated knob/track and a hover glow.
/// `Sense::click` keeps it Tab-focusable; Space toggles it.
pub(super) fn setup_switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(38.0, 22.0), egui::Sense::click());
    if response.clicked() || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Space)))
    {
        *on = !*on;
    }
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *on, label));
    let t = ui
        .ctx()
        .animate_bool_with_time(ui.id().with(("setup-switch", label)), *on, 0.16);
    let hover = ui.ctx().animate_bool_with_time(
        ui.id().with(("setup-switch-hover", label)),
        response.hovered(),
        0.12,
    );
    let fill = lerp_color(theme::PANEL, theme::ACCENT, t);
    let mut border = lerp_color(theme::BORDER, theme::ACCENT, t);
    if hover > 0.0 {
        border = lerp_color(border, theme::MUTED, 0.45 * hover);
    }
    let painter = ui.painter();
    painter.rect(
        rect,
        egui::CornerRadius::same(11),
        fill,
        egui::Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    let knob_x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
    painter.circle_filled(
        egui::pos2(knob_x, rect.center().y),
        7.5,
        lerp_color(theme::MUTED, theme::BG, t),
    );
    response
}
