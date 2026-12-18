//! Shared hand-drawn widgets: tabs, buttons, badges, toggles, modal frame, rows and focus ring.

use super::*;

/// A classic window control (minimize / maximize / close) with a hover fill.
pub(super) fn window_button(
    ui: &mut egui::Ui,
    icon: icons::Icon,
    is_close: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(48.0, 36.0), egui::Sense::click());
    if response.hovered() {
        let bg = if is_close {
            theme::DANGER
        } else {
            theme::PANEL_ALT
        };
        ui.painter().rect_filled(rect, egui::CornerRadius::ZERO, bg);
    }
    let color = if response.hovered() && is_close {
        egui::Color32::WHITE
    } else if response.hovered() {
        theme::TEXT
    } else {
        theme::MUTED
    };
    icons::paint(ui.painter(), rect.center(), icons::GLYPH, color, icon);
    response
}

// ---------------------------------------------------------------------------
// Integrations catalog & small manager widgets
// ---------------------------------------------------------------------------

/// A provider row in the Integrations list: icon, name, and a key-source badge.
pub(super) fn integration_row(ui: &mut egui::Ui, name: &str, badge: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), egui::Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, egui::CornerRadius::same(8), theme::PANEL_ALT);
    }
    icons::paint(
        painter,
        egui::pos2(rect.left() + 16.0, rect.center().y),
        14.0,
        theme::MUTED,
        icons::Icon::Dot,
    );
    let name_galley = painter.layout_no_wrap(
        name.to_string(),
        egui::FontId::proportional(13.0),
        theme::TEXT,
    );
    let name_size = name_galley.size();
    let name_x = rect.left() + 34.0;
    painter.galley(
        egui::pos2(name_x, rect.center().y - name_size.y / 2.0),
        name_galley,
        theme::TEXT,
    );
    if !badge.is_empty() {
        let badge_x = name_x + name_size.x + 10.0;
        let badge_galley = painter.layout_no_wrap(
            badge.to_string(),
            egui::FontId::proportional(9.5),
            theme::MUTED,
        );
        let badge_size = badge_galley.size();
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(badge_x, rect.center().y - 9.0),
            egui::vec2(badge_size.x + 12.0, 18.0),
        );
        painter.rect_filled(badge_rect, egui::CornerRadius::same(5), theme::PANEL_ALT);
        painter.galley(
            egui::pos2(badge_x + 6.0, rect.center().y - badge_size.y / 2.0),
            badge_galley,
            theme::MUTED,
        );
    }
    response.clicked()
}

/// A collapsible provider header in Manage models.
pub(super) fn model_group_header(
    ui: &mut egui::Ui,
    name: &str,
    count: usize,
    collapsed: bool,
) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, egui::CornerRadius::same(7), theme::PANEL_ALT);
    }
    let icon = if collapsed {
        icons::Icon::ChevronRight
    } else {
        icons::Icon::ChevronDown
    };
    icons::paint(
        painter,
        egui::pos2(rect.left() + 12.0, rect.center().y),
        12.0,
        theme::MUTED,
        icon,
    );
    painter.text(
        egui::pos2(rect.left() + 26.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        name,
        egui::FontId::proportional(12.5),
        theme::TEXT,
    );
    painter.text(
        egui::pos2(rect.right() - 12.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        count.to_string(),
        egui::FontId::proportional(10.5),
        theme::MUTED,
    );
    response.clicked()
}

/// A small iOS-style on/off switch. Returns `true` when clicked.
pub(super) fn toggle_switch(ui: &mut egui::Ui, on: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 18.0), egui::Sense::click());
    let t = ui
        .ctx()
        .animate_bool_with_time(response.id.with("on"), on, 0.16);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let painter = ui.painter();
    let track = lerp_color(theme::BORDER, theme::ACCENT, t);
    painter.rect_filled(rect, egui::CornerRadius::same(9), track);
    if hover > 0.0 {
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(9),
            egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.4 * hover)),
            egui::StrokeKind::Inside,
        );
    }
    let knob_x = egui::lerp((rect.left() + 9.0)..=(rect.right() - 9.0), t);
    painter.circle_filled(
        egui::pos2(knob_x, rect.center().y),
        6.5,
        egui::Color32::from_rgb(244, 242, 238),
    );
    response.clicked()
}

/// Soft hover lift shared by the wizard's cards and rows.
pub(super) fn paint_row_hover(ui: &egui::Ui, response: &egui::Response) {
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    if hover > 0.0 {
        ui.painter().rect_filled(
            response.rect,
            egui::CornerRadius::same(10),
            egui::Color32::from_white_alpha((6.0 * hover) as u8),
        );
        ui.painter().rect_stroke(
            response.rect,
            egui::CornerRadius::same(10),
            egui::Stroke::new(1.0_f32, theme::MUTED.gamma_multiply(0.4 * hover)),
            egui::StrokeKind::Inside,
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

/// Animated hover for full-width list rows (Home projects/sessions, settings
/// nav, Home actions). Selected rows keep `ELEVATED`; unselected rows fade from
/// the background to `PANEL_ALT` with a faint border.
pub(super) fn row_hover(ui: &egui::Ui, response: &egui::Response, selected: bool, radius: u8) {
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("row-hover"), response.hovered(), 0.14);
    if selected || hover > 0.0 {
        let fill = if selected {
            theme::ELEVATED
        } else {
            lerp_color(theme::BG, theme::PANEL_ALT, hover)
        };
        ui.painter()
            .rect_filled(response.rect, egui::CornerRadius::same(radius), fill);
        if !selected {
            let stroke = lerp_color(theme::BG, theme::BORDER, 0.85 * hover);
            ui.painter().rect_stroke(
                response.rect,
                egui::CornerRadius::same(radius),
                egui::Stroke::new(1.0_f32, stroke),
                egui::StrokeKind::Inside,
            );
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

pub(super) fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    egui::Color32::from_rgb(
        egui::lerp(a.r() as f32..=b.r() as f32, t) as u8,
        egui::lerp(a.g() as f32..=b.g() as f32, t) as u8,
        egui::lerp(a.b() as f32..=b.b() as f32, t) as u8,
    )
}

/// A centered, non-movable dialog: dimmed backdrop, title row, close button.
/// Returns `true` when the user asked to dismiss it (X, Esc, or a dialog button
/// wired to close). Clicking the backdrop does **not** dismiss it — that is how
/// a drag of the window starts while a dialog is open (the backdrop covers the
/// borderless title bar).
pub(super) fn modal(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    modal_at(ctx, id, title, width, 0.0, add)
}

/// Like [`modal`] but anchored below the top edge by `drop` pixels (palettes).
pub(super) fn modal_at(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    width: f32,
    drop: f32,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut close = false;
    // Modals are deliberately roomy: scale the requested width up a little,
    // capped to the screen.
    let width = (width * 1.12).min(ctx.screen_rect().width() - 32.0);
    let area = egui::Modal::default_area(egui::Id::new(id))
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, drop));
    let response = egui::Modal::new(egui::Id::new(id))
        .area(area)
        .backdrop_color(theme::SCRIM)
        .frame(theme::dialog_frame())
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(title).strong().size(15.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(ui, icons::Icon::Close, 26.0, theme::MUTED)
                        .on_hover_text("Close")
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(8.0);
            add(ui);
        });
    if response.is_top_modal {
        // The dialog is modal for the app, not for the OS window: the backdrop
        // covers the (borderless) title bar, so dragging it moves the window.
        if response.backdrop_response.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        // Opening a popup must not be undone by a stray click elsewhere; only
        // the dialog's own controls (or Esc) dismiss it.
        if !response.any_popup_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            close = true;
        }
    }
    close
}

/// One titled block of `(keys, action)` rows in the Help modal. Keys render as
/// small pills; the action label is muted, so the key column stands out.
pub(super) fn help_section(ui: &mut egui::Ui, title: &str, rows: &[(&str, &str)]) {
    theme::section_label(ui, title);
    ui.add_space(4.0);
    egui::Grid::new(("help-section", title))
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (keys, action) in rows {
                theme::pill(ui, keys, theme::MUTED, theme::PANEL_ALT);
                ui.label(egui::RichText::new(*action).color(theme::MUTED).size(11.5));
                ui.end_row();
            }
        });
    ui.add_space(7.0);
}

/// Paint a visible focus ring around the keyboard-focused widget, whatever it
/// is. Many of the app's controls are custom-painted (chat/tool tabs, file and
/// session rows, composer labels) and give no visual focus hint of their own, so
/// one foreground pass covers every surface for a keyboard-only walkthrough.
pub(super) fn paint_focus_ring(ctx: &egui::Context, skip: &[egui::Id]) {
    let Some(id) = ctx.memory(|memory| memory.focused()) else {
        return;
    };
    if skip.contains(&id) {
        return;
    }
    let Some(response) = ctx.read_response(id) else {
        return;
    };
    let rect = response.rect;
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("rush-focus-ring"),
    ));
    painter.rect_stroke(
        rect.expand(2.0),
        egui::CornerRadius::same(6),
        egui::Stroke::new(2.0_f32, theme::ACCENT),
        egui::StrokeKind::Outside,
    );
}

/// Parse an imported config JSON, tolerating a BOM.
pub(super) fn parse_imported_config(text: &str) -> Result<ide_core::config::Config, String> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|err| err.to_string())
}

/// `file.rs  ·  line:col` for a reference location.
pub(super) fn reference_label(location: &ide_lsp::Location) -> String {
    let name = crate::lsp::uri_to_path(&location.uri)
        .and_then(|path| {
            path.file_name()
                .map(|file| file.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| location.uri.clone());
    format!(
        "{name}   ·   {}:{}",
        location.range.start.line + 1,
        location.range.start.character + 1
    )
}

/// One row in the completion popup.
pub(super) fn completion_row(ui: &mut egui::Ui, label: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(5), theme::ELEVATED);
    }
    ui.painter().text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::monospace(12.0),
        theme::TEXT,
    );
    response.clicked()
}

/// A completion row with an optional type `detail` (right-aligned) and hover
/// documentation. Returns the row's response for click/hover handling.
pub(super) fn completion_row_detail(
    ui: &mut egui::Ui,
    label: &str,
    detail: Option<&str>,
    docs: Option<&str>,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(5), theme::ELEVATED);
    }
    let painter = ui.painter();
    painter.text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::monospace(12.0),
        theme::TEXT,
    );
    if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
        painter.text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            detail,
            egui::FontId::proportional(11.0),
            theme::MUTED,
        );
    }
    match docs.filter(|docs| !docs.is_empty()) {
        Some(docs) => response.on_hover_text(docs),
        None => response,
    }
}

/// One clickable row in the expanded model picker.
pub(super) fn model_row(
    ui: &mut egui::Ui,
    provider: &str,
    model: &str,
    selected: bool,
    effort: &str,
) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
    let bg = if selected {
        theme::ELEVATED
    } else if response.hovered() {
        theme::PANEL_ALT
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(7), bg);
    }

    let painter = ui.painter();
    let y = rect.center().y;
    let mut x = rect.left() + 10.0;
    if selected {
        icons::paint(
            painter,
            egui::pos2(x + 6.0, y),
            12.0,
            theme::ACCENT,
            icons::Icon::Check,
        );
        x += 20.0;
    }

    let name = short_model(model);
    let name_galley = painter.layout_no_wrap(name, egui::FontId::proportional(12.5), theme::TEXT);
    let name_size = name_galley.size();
    painter.galley(
        egui::pos2(x, y - name_size.y / 2.0),
        name_galley,
        theme::TEXT,
    );
    x += name_size.x + 10.0;

    let provider_galley = painter.layout_no_wrap(
        pretty_provider(provider),
        egui::FontId::proportional(11.0),
        theme::MUTED,
    );
    let provider_size = provider_galley.size();
    painter.galley(
        egui::pos2(x, y - provider_size.y / 2.0),
        provider_galley,
        theme::MUTED,
    );
    x += provider_size.x + 8.0;

    if is_free(provider, model) {
        let tag_galley = painter.layout_no_wrap(
            "Free".to_string(),
            egui::FontId::proportional(9.5),
            theme::MUTED,
        );
        let tag_size = tag_galley.size();
        let tag_rect =
            egui::Rect::from_min_size(egui::pos2(x, y - 8.0), egui::vec2(tag_size.x + 10.0, 16.0));
        painter.rect_filled(tag_rect, egui::CornerRadius::same(4), theme::PANEL_ALT);
        painter.galley(
            egui::pos2(x + 5.0, y - tag_size.y / 2.0),
            tag_galley,
            theme::MUTED,
        );
    }

    if selected {
        let chevron_x = rect.right() - 9.0;
        icons::paint(
            painter,
            egui::pos2(chevron_x, y),
            10.0,
            theme::MUTED,
            icons::Icon::ChevronRight,
        );
        let effort_galley = painter.layout_no_wrap(
            effort.to_string(),
            egui::FontId::proportional(11.0),
            theme::MUTED,
        );
        let effort_size = effort_galley.size();
        painter.galley(
            egui::pos2(chevron_x - 8.0 - effort_size.x, y - effort_size.y / 2.0),
            effort_galley,
            theme::MUTED,
        );
    }

    response.clicked()
}

/// A stable colour for a project avatar.
pub(super) fn project_color(name: &str) -> egui::Color32 {
    const COLORS: [egui::Color32; 8] = [
        egui::Color32::from_rgb(217, 119, 87),
        egui::Color32::from_rgb(120, 160, 220),
        egui::Color32::from_rgb(130, 190, 140),
        egui::Color32::from_rgb(200, 170, 90),
        egui::Color32::from_rgb(180, 130, 200),
        egui::Color32::from_rgb(90, 180, 190),
        egui::Color32::from_rgb(220, 140, 140),
        egui::Color32::from_rgb(150, 150, 170),
    ];
    let sum: usize = name.chars().map(|c| c as usize).sum();
    COLORS[sum % COLORS.len()]
}

/// One browser-style tool tab: icon + title + an ✕ to close. Returns the
/// response for the title (to activate) and for the ✕ (to close).
pub(super) fn tool_tab(
    ui: &mut egui::Ui,
    index: usize,
    icon: icons::Icon,
    title: &str,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let fill = if selected {
        theme::ELEVATED
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, theme::BORDER)
    } else {
        egui::Stroke::NONE
    };
    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::icon(
                    ui,
                    icon,
                    icons::GLYPH,
                    if selected {
                        theme::ACCENT
                    } else {
                        theme::MUTED
                    },
                );
                ui.label(egui::RichText::new(title).size(12.5).color(if selected {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
                icons::icon_button(ui, icons::Icon::Close, 17.0, theme::MUTED)
                    .on_hover_text("Close tab")
            })
            .inner
        });
    let shut = frame.inner;
    // The whole tab body (minus the ✕) switches / drags.
    let mut select_rect = frame.response.rect;
    select_rect.max.x = (shut.rect.left() - 2.0).max(select_rect.min.x);
    let open = ui.interact(
        select_rect,
        ui.id().with(("tool-tab", index)),
        egui::Sense::click_and_drag(),
    );
    (open, shut)
}

/// A big option row on the blank tab's canvas: icon, label and a shortcut.
/// Returns true when clicked.
pub(super) fn option_row(
    ui: &mut egui::Ui,
    icon: icons::Icon,
    label: &str,
    shortcut: &str,
) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::click());
    let hovered = response.hovered();
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(10),
        if hovered {
            theme::ELEVATED
        } else {
            theme::PANEL
        },
        egui::Stroke::new(
            1.0_f32,
            if hovered {
                theme::ACCENT
            } else {
                theme::BORDER
            },
        ),
        egui::StrokeKind::Inside,
    );
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 18.0, rect.center().y),
        17.0,
        if hovered { theme::ACCENT } else { theme::MUTED },
        icon,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 42.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(14.0),
        theme::TEXT,
    );

    let badge_font = egui::FontId::monospace(10.0);
    let badge_width = ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(shortcut.to_string(), badge_font.clone(), theme::MUTED)
            .size()
            .x
    });
    let badge = egui::Rect::from_min_size(
        egui::pos2(rect.right() - badge_width - 26.0, rect.center().y - 9.0),
        egui::vec2(badge_width + 12.0, 18.0),
    );
    ui.painter()
        .rect_filled(badge, egui::CornerRadius::same(4), theme::PANEL_ALT);
    ui.painter().text(
        badge.center(),
        egui::Align2::CENTER_CENTER,
        shortcut,
        badge_font,
        theme::MUTED,
    );

    response.clicked()
}

/// A full-width icon + label row on the home surface.
pub(super) fn home_action(ui: &mut egui::Ui, icon: icons::Icon, label: &str) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let hovered = response.hovered();
    row_hover(ui, &response, false, 7);
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 14.0, rect.center().y),
        15.0,
        if hovered { theme::TEXT } else { theme::MUTED },
        icon,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 30.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        if hovered { theme::TEXT } else { theme::MUTED },
    );
    response.clicked()
}

/// The first letter of a name, uppercased (for the little square badges).
pub(super) fn first_letter(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

/// A rounded tile holding a single letter, tinted toward `color` — the project
/// and session avatar.
pub(super) fn letter_badge(
    painter: &egui::Painter,
    center: egui::Pos2,
    letter: &str,
    color: egui::Color32,
) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(18.0, 18.0));
    let tile = egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 46);
    painter.rect_filled(rect, egui::CornerRadius::same(5), tile);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        egui::FontId::proportional(10.5),
        color,
    );
}

/// A small bordered button with an icon and a label (e.g. "New session").
pub(super) fn ghost_button(ui: &mut egui::Ui, icon: icons::Icon, label: &str) -> bool {
    let text = ui
        .painter()
        .layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(12.0),
            theme::TEXT,
        )
        .size()
        .x;
    let width = 26.0 + text + 12.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::click());
    let fill = if response.hovered() {
        theme::ELEVATED
    } else {
        theme::PANEL
    };
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(7),
        fill,
        egui::Stroke::new(1.0_f32, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    icons::paint(
        ui.painter(),
        egui::pos2(rect.left() + 13.0, rect.center().y),
        13.0,
        theme::MUTED,
        icon,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 24.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.0),
        theme::TEXT,
    );
    response.clicked()
}

/// A Settings nav row: left-aligned label with a filled background when active.
pub(super) fn settings_nav_item(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let hovered = response.hovered();
    row_hover(ui, &response, selected, 7);
    ui.painter().text(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        if selected || hovered {
            theme::TEXT
        } else {
            theme::MUTED
        },
    );
    response.clicked()
}

/// Spawn a console tool without showing a console window on Windows.
pub(super) fn background_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Open a URL in the user's default browser.
pub(super) fn open_url(url: &str) {
    let result = {
        #[cfg(windows)]
        {
            // `explorer.exe` is a GUI process, so no console flashes.
            std::process::Command::new("explorer").arg(url).spawn()
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open").arg(url).spawn()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open").arg(url).spawn()
        }
    };
    if let Err(err) = result {
        tracing::warn!(target: "rush", "could not open {url}: {err}");
    }
}

/// A borderless text button that gains a soft rounded background on hover and
/// stays highlighted while its menu is open — the affordance that lets the
/// composer selectors drop their chevrons.
pub(super) fn menu_text_button(
    ui: &mut egui::Ui,
    text: &str,
    base: egui::Color32,
    size: f32,
    open: bool,
) -> egui::Response {
    let font = egui::FontId::proportional(size);
    let pad = egui::vec2(8.0, 4.0);
    let measure = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), base);
    let (rect, response) = ui.allocate_exact_size(measure.size() + pad * 2.0, egui::Sense::click());
    let active = response.hovered() || open;
    if active {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(7),
            if open { theme::ELEVATED } else { theme::PANEL },
        );
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        font,
        if active { theme::TEXT } else { base },
    );
    response
}

/// One row in the reasoning picker: a check and the level name.
pub(super) fn effort_row(ui: &mut egui::Ui, effort: Effort, selected: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 32.0), egui::Sense::click());
    let fill = if selected {
        theme::ELEVATED
    } else if response.hovered() {
        theme::PANEL_ALT
    } else {
        egui::Color32::TRANSPARENT
    };
    if fill != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(7), fill);
    }

    if selected {
        icons::paint(
            ui.painter(),
            egui::pos2(rect.left() + 16.0, rect.center().y),
            14.0,
            theme::ACCENT,
            icons::Icon::Check,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 34.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        effort.label(),
        egui::FontId::proportional(13.0),
        if selected { theme::TEXT } else { theme::MUTED },
    );

    response.clicked()
}

/// A file tab in the editor strip: the name (with a dirty dot) and an ✕ which
/// sits **right next to it**, like a browser tab. Returns the response for the
/// tab body (to switch) and for the ✕ (to close).
pub(super) fn file_tab(
    ui: &mut egui::Ui,
    index: usize,
    name: &str,
    dirty: bool,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let title = if dirty {
        format!("{name} ●")
    } else {
        name.to_string()
    };
    let fill = if selected {
        theme::ELEVATED
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, theme::BORDER)
    } else {
        egui::Stroke::NONE
    };
    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(9))
        .inner_margin(egui::Margin {
            left: 11,
            right: 4,
            top: 7,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&title).size(13.5).color(if selected {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
                icons::icon_button(ui, icons::Icon::Close, 15.0, theme::MUTED)
                    .on_hover_text("Close file")
            })
            .inner
        });
    let shut = frame.inner;
    if selected {
        let rect = frame.response.rect;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.left() + 7.0, rect.bottom() - 2.0),
                egui::pos2(rect.right() - 7.0, rect.bottom()),
            ),
            egui::CornerRadius::same(1),
            theme::ACCENT,
        );
    }
    // The whole tab (minus the ✕) switches to it.
    let mut select_rect = frame.response.rect;
    select_rect.max.x = (shut.rect.left() - 2.0).max(select_rect.min.x);
    let open = ui.interact(
        select_rect,
        ui.id().with(("file-tab", index)),
        egui::Sense::click_and_drag(),
    );
    (open, shut)
}

/// A conversation tab in the top strip: icon + title + an ✕ to close. Returns
/// the response for the tab body (to switch) and for the ✕ (to close).
pub(super) fn chat_tab(
    ui: &mut egui::Ui,
    id: SessionId,
    title: &str,
    selected: bool,
) -> (egui::Response, egui::Response) {
    let fill = if selected {
        theme::ELEVATED
    } else {
        egui::Color32::TRANSPARENT
    };
    let stroke = if selected {
        egui::Stroke::new(1.0_f32, theme::BORDER)
    } else {
        egui::Stroke::NONE
    };
    let frame = egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius::same(9))
        .inner_margin(egui::Margin {
            left: 12,
            right: 6,
            top: 7,
            bottom: 7,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::icon(
                    ui,
                    icons::Icon::Chat,
                    15.0,
                    if selected {
                        theme::ACCENT
                    } else {
                        theme::MUTED
                    },
                );
                ui.label(
                    egui::RichText::new(truncate(title, 24))
                        .size(13.0)
                        .color(if selected { theme::TEXT } else { theme::MUTED }),
                );
                icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                    .on_hover_text("Close chat")
            })
            .inner
        });
    let shut = frame.inner;
    // The whole tab (minus the ✕) switches to it.
    let mut select_rect = frame.response.rect;
    select_rect.max.x = (shut.rect.left() - 2.0).max(select_rect.min.x);
    let open = ui.interact(
        select_rect,
        ui.id().with(("chat-tab", id)),
        egui::Sense::click_and_drag(),
    );
    (open, shut)
}

/// Order projects most-recently-opened first (Home's Projects rail).
pub(super) fn sort_recent(projects: &mut [ide_core::project::Project]) {
    projects.sort_by_key(|project| std::cmp::Reverse(project.last_opened_ms));
}
