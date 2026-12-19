//! Top bar, chat tabs/side panel, tools-panel shell, editor surface (custom editor + file tabs + breadcrumb) and tab management.

use super::*;
use crate::highlight::Language;

impl RushApp {
    pub(super) fn top_bar(&mut self, ctx: &egui::Context) {
        let outer = egui::Frame::NONE
            .fill(theme::BG)
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 8,
                bottom: 0,
            });
        egui::TopBottomPanel::top("top")
            .exact_height(54.0)
            .show_separator_line(false)
            .frame(outer)
            .show(ctx, |ui| {
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(6, 0))
                    .show(ui, |ui| {
                        ui.set_min_height(ui.available_height());
                        ui.horizontal_centered(|ui| {
                            // Right-to-left: window controls hug the right edge.
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if window_button(ui, icons::Icon::Close, true).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                    let icon = if maximized {
                                        icons::Icon::Restore
                                    } else {
                                        icons::Icon::Maximize
                                    };
                                    if window_button(ui, icon, false).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(
                                            !maximized,
                                        ));
                                    }
                                    if window_button(ui, icons::Icon::Minimize, false).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(
                                            true,
                                        ));
                                    }

                                    // The rest of the bar is home + chat tabs + a drag handle.
                                    ui.with_layout(
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.add_space(4.0);
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::Home,
                                                38.0,
                                                if self.show_home {
                                                    theme::TEXT
                                                } else {
                                                    theme::MUTED
                                                },
                                            )
                                            .on_hover_text("Home")
                                            .clicked()
                                            {
                                                if self.show_agent_setup {
                                                    self.show_agent_setup = false;
                                                }
                                                self.show_home = !self.show_home;
                                                self.model_menu_open = false;
                                            }

                                            // The chat-panel toggle now lives in
                                            // the Agent header (see `agent_body`),
                                            // so the top bar stays home + tabs.
                                            ui.add_space(6.0);

                                            self.chat_tabs(ui);

                                            let (_, drag) = ui.allocate_exact_size(
                                                egui::vec2(ui.available_width().max(0.0), 46.0),
                                                egui::Sense::click_and_drag(),
                                            );
                                            if drag.drag_started() {
                                                ctx.send_viewport_cmd(
                                                    egui::ViewportCommand::StartDrag,
                                                );
                                            }
                                            if drag.double_clicked() {
                                                ctx.send_viewport_cmd(
                                                    egui::ViewportCommand::Maximized(!maximized),
                                                );
                                            }
                                        },
                                    );
                                },
                            );
                        });
                    });
            });
    }

    /// The top strip: one tab per open chat (switch on click, ✕ to close),
    /// plus a "+" for a new chat. Tabs are **global**: they stay put when the
    /// user switches between projects on Home.
    pub(super) fn chat_tabs(&mut self, ui: &mut egui::Ui) {
        // Each entry keeps its position in `open_chats` so a drag can reorder
        // that vector. Sessions are resolved across every project's cache.
        let open: Vec<(usize, ide_core::Session)> = self
            .open_chats
            .iter()
            .enumerate()
            .filter_map(|(position, id)| {
                self.find_session_in_cache(*id)
                    .map(|session| (position, session))
            })
            .collect();

        let mut activate: Option<SessionId> = None;
        let mut close: Option<SessionId> = None;
        let mut drag = self.tab_drag;
        let mut hover_index: Option<usize> = None;
        for (display_index, (_, session)) in open.iter().enumerate() {
            // Stop before the tabs eat the window controls' drag area.
            if ui.available_width() < 150.0 {
                break;
            }
            let selected = self.session_id == Some(session.id);
            let (tab, shut) = chat_tab(ui, session.id, &session.title, selected);
            if tab.drag_started() {
                drag = Some((TabStrip::Chat, display_index));
            }
            let dragging = matches!(drag, Some((TabStrip::Chat, _)));
            let hovered = ui
                .ctx()
                .pointer_latest_pos()
                .map(|pointer| tab.rect.contains(pointer))
                .unwrap_or(false);
            if dragging && hovered {
                hover_index = Some(display_index);
                ui.painter().rect_stroke(
                    tab.rect,
                    egui::CornerRadius::same(9),
                    egui::Stroke::new(1.5_f32, theme::ACCENT),
                    egui::StrokeKind::Inside,
                );
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if shut.clicked() {
                close = Some(session.id);
            } else if tab.clicked() {
                activate = Some(session.id);
            }
        }
        if matches!(drag, Some((TabStrip::Chat, _))) {
            if ui.ctx().input(|i| i.pointer.primary_down()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                // Drop on release: move the dragged tab to the hovered slot.
                if let (Some((TabStrip::Chat, from)), Some(to)) = (drag, hover_index) {
                    if from != to && from < open.len() && to < open.len() {
                        let positions: Vec<usize> =
                            open.iter().map(|(position, _)| *position).collect();
                        let from_pos = positions[from];
                        let to_pos = positions[to];
                        let item = self.open_chats.remove(from_pos);
                        let to_pos = to_pos.min(self.open_chats.len());
                        self.open_chats.insert(to_pos, item);
                    }
                }
                drag = None;
            }
        }
        self.tab_drag = drag;
        if icons::icon_button(ui, icons::Icon::Plus, 28.0, theme::MUTED)
            .on_hover_text("New chat")
            .clicked()
        {
            self.new_session_from_home();
        }
        if let Some(id) = close {
            self.close_chat(id);
        } else if let Some(id) = activate {
            if let Some((_, session)) = open.into_iter().find(|(_, session)| session.id == id) {
                self.resume_session(session);
            }
        }
    }

    /// The left agent-chat panel, shown while a file owns the centre. It is the
    /// third column: chat · editor · tools.
    pub(super) fn chat_side_panel(&mut self, ctx: &egui::Context) {
        // Fixed width from our own state. Letting egui infer it from the content
        // rect made a wide child (long path/diff/browser toolbar) grow the panel
        // on every repaint. Edge dragging is handled below.
        let width = self.chat_panel_width.clamp(CHAT_PANEL_MIN_WIDTH, 760.0);
        let panel = egui::SidePanel::left("agent-chat")
            .show_separator_line(false)
            .resizable(false)
            .exact_width(width)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 0,
                        top: 8,
                        bottom: 8,
                    }),
            );
        let response = panel.show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::PANEL)
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(8, 8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.set_min_height(ui.available_height());
                    self.agent_body(ui);
                });
        });
        let _ = response;
        // Custom resize edge (right edge of the left panel).
        let pointer = ctx.pointer_latest_pos();
        let down = ctx.input(|i| i.pointer.primary_down());
        let edge = width;
        let near = pointer.is_some_and(|p| (p.x - edge).abs() <= 8.0);
        if self.chat_resize_active {
            if down {
                if let Some(p) = pointer {
                    self.chat_panel_width = p.x.clamp(CHAT_PANEL_MIN_WIDTH, 760.0);
                }
            } else {
                self.chat_resize_active = false;
            }
        } else if down && near {
            self.chat_resize_active = true;
        }
        if near || self.chat_resize_active {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
    }

    /// The right "extras" panel: a browser-style tab strip of tools. Each tab
    /// has a name and an ✕ to close it; the "+" opens a chooser for a new tab.
    pub(super) fn extra_panel(&mut self, ctx: &egui::Context) {
        // Slide the panel in and out. `panel_anim` eases toward `show_extras`.
        let target = if self.show_extras { 1.0 } else { 0.0 };
        if self.reduce_motion {
            self.panel_anim = target;
        } else if (self.panel_anim - target).abs() > 0.001 {
            let dt = ctx.input(|i| i.stable_dt).min(0.05);
            let step = dt / 0.15;
            if self.panel_anim < target {
                self.panel_anim = (self.panel_anim + step).min(1.0);
            } else {
                self.panel_anim = (self.panel_anim - step).max(0.0);
            }
            ctx.request_repaint();
        }
        if self.panel_anim <= 0.001 && !self.show_extras {
            return;
        }
        let ease = ease_out(self.panel_anim).clamp(0.0, 1.0);
        let open = self.panel_anim >= 0.999;

        let width = self.panel_open_width.clamp(320.0, 760.0);
        let mut panel = egui::SidePanel::right("extras")
            .show_separator_line(false)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 0,
                        right: 8,
                        top: 8,
                        bottom: 8,
                    }),
            );
        if open {
            // Pin the width ourselves; content must never feed back into it.
            panel = panel.exact_width(width);
        } else {
            panel = panel.exact_width((width * ease).max(1.0));
        }
        let response = panel.show(ctx, |ui| {
            egui::Frame::NONE
                .fill(theme::PANEL)
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    // Fill the whole panel height so the card runs to the
                    // bottom edge instead of stopping after its content.
                    ui.set_min_height(ui.available_height());
                    // The strip's own top padding; the gaps above/below the
                    // tab row are balanced against the divider further down.
                    ui.add_space(1.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 0.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // The toggle takes the tab pill's rect (tracked
                            // from last frame) and a `Min` cross alignment, so
                            // its glyph centres on the same line as the tabs
                            // and the "+" instead of sitting 7px above them.
                            let mut rect = ui.max_rect();
                            rect.min.y = rect.min.y.max(self.tool_pill_top);
                            ui.allocate_new_ui(
                                egui::UiBuilder::new()
                                    .layout(egui::Layout::right_to_left(egui::Align::Min))
                                    .max_rect(rect),
                                |ui| {
                                    let row_h = self.tool_strip_height.max(22.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(22.0, row_h),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            if icons::icon_button(
                                                ui,
                                                icons::Icon::Panel,
                                                22.0,
                                                theme::ACCENT,
                                            )
                                            .on_hover_text("Hide panel")
                                            .clicked()
                                            {
                                                self.show_extras = false;
                                                self.hide_browser();
                                            }
                                        },
                                    );
                                },
                            );
                            // Tabs flow left-to-right from the panel edge; the
                            // "+" follows the last tab and scrolls with it.
                            let mut activate: Option<usize> = None;
                            let mut close: Option<usize> = None;
                            let mut drag = self.tab_drag;
                            let mut hover_index: Option<usize> = None;
                            // The pill's rect, tracked for the toggle above.
                            let mut pill_top: Option<f32> = None;
                            let mut pill_h: f32 = 0.0;
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    egui::ScrollArea::horizontal()
                                        .id_salt("tool-tabs")
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    egui::vec2(6.0, 0.0);
                                                for (index, tab) in
                                                    self.extra_tabs.iter().enumerate()
                                                {
                                                    let selected = self.active_extra == Some(index);
                                                    let (open, shut) = tool_tab(
                                                        ui,
                                                        index,
                                                        tab.icon(),
                                                        &tab.title,
                                                        selected,
                                                    );
                                                    pill_top = Some(
                                                        pill_top.map_or(open.rect.top(), |t| {
                                                            t.min(open.rect.top())
                                                        }),
                                                    );
                                                    pill_h = pill_h.max(open.rect.height());
                                                    if open.drag_started() {
                                                        drag = Some((TabStrip::Tool, index));
                                                    }
                                                    let dragging =
                                                        matches!(drag, Some((TabStrip::Tool, _)));
                                                    let hovered = ui
                                                        .ctx()
                                                        .pointer_latest_pos()
                                                        .map(|pointer| open.rect.contains(pointer))
                                                        .unwrap_or(false);
                                                    if dragging && hovered {
                                                        hover_index = Some(index);
                                                        ui.painter().rect_stroke(
                                                            open.rect,
                                                            egui::CornerRadius::same(8),
                                                            egui::Stroke::new(
                                                                1.5_f32,
                                                                theme::ACCENT,
                                                            ),
                                                            egui::StrokeKind::Inside,
                                                        );
                                                        ui.ctx().set_cursor_icon(
                                                            egui::CursorIcon::Grabbing,
                                                        );
                                                    }
                                                    if open.clicked() {
                                                        activate = Some(index);
                                                    }
                                                    if shut.clicked() {
                                                        close = Some(index);
                                                    }
                                                }
                                                if icons::icon_button(
                                                    ui,
                                                    icons::Icon::Plus,
                                                    22.0,
                                                    theme::MUTED,
                                                )
                                                .on_hover_text("New tab")
                                                .clicked()
                                                {
                                                    self.extra_tabs
                                                        .push(ToolTab::new(SidebarTab::New));
                                                    self.active_extra =
                                                        Some(self.extra_tabs.len() - 1);
                                                }
                                            });
                                        });
                                    // Hand the pill's rect to the toggle
                                    // (placed before this) for next frame.
                                    self.tool_pill_top = pill_top.unwrap_or(0.0);
                                    self.tool_strip_height = pill_h;
                                },
                            );
                            if matches!(drag, Some((TabStrip::Tool, _))) {
                                if ui.ctx().input(|i| i.pointer.primary_down()) {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                                } else {
                                    if let (Some((TabStrip::Tool, from)), Some(to)) =
                                        (drag, hover_index)
                                    {
                                        reorder_tabs(
                                            &mut self.extra_tabs,
                                            from,
                                            to,
                                            &mut self.active_extra,
                                        );
                                    }
                                    drag = None;
                                }
                            }
                            self.tab_drag = drag;

                            if let Some(index) = activate {
                                self.active_extra = Some(index);
                            }
                            if let Some(index) = close {
                                self.close_tool_tab(index);
                            }
                        });
                    });
                    if self.active_tool_tab() != Some(SidebarTab::Browser) {
                        self.hide_browser();
                    }
                    // Global hairline under the tool-tab strip (every tab).
                    ui.add_space(13.0);
                    let divider_y = ui.cursor().top() + 0.5;
                    ui.painter().hline(
                        ui.max_rect().x_range(),
                        divider_y,
                        egui::Stroke::new(1.0_f32, theme::BORDER),
                    );
                    ui.add_space(7.0);
                    let active_tab = self.active_tool_tab_data();
                    match active_tab.as_ref().map(|tab| tab.kind) {
                        Some(SidebarTab::New) => self.new_tab_page(ui),
                        Some(SidebarTab::Review) => self.review_body(ui),
                        Some(SidebarTab::Files) => self.files_pane(ui),
                        Some(SidebarTab::Search) => self.search_pane(ui),
                        Some(SidebarTab::Git) => self.git_pane(ui),
                        Some(SidebarTab::Tools) => self.tools_pane(ui),
                        Some(SidebarTab::Terminal) => self.terminal_content(ui),
                        Some(SidebarTab::Browser) => self.browser_content(ui),
                        Some(SidebarTab::Diagnostics) => self.diagnostics_content(ui),
                        Some(SidebarTab::Outline) => self.outline_content(ui),
                        Some(SidebarTab::Memory) => self.memory_content(ui),
                        Some(SidebarTab::Reader) => {
                            if let Some(path) = active_tab.and_then(|tab| tab.path) {
                                self.reader_content(ui, &path);
                            }
                        }
                        Some(SidebarTab::EditDiff) => {
                            if let Some((path, (before, after))) =
                                active_tab.and_then(|tab| tab.path.zip(tab.diff))
                            {
                                self.edit_diff_content(ui, &path, &before, &after);
                            }
                        }
                        None => {
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new("No tabs open — click + to add one.")
                                    .color(theme::MUTED)
                                    .size(12.0),
                            );
                        }
                    }
                });
        });
        let _ = response;
        if open {
            // Custom resize edge (left edge of the right panel). Only an actual
            // pointer drag changes the width; hover/repaint cannot grow it.
            let screen_right = ctx.screen_rect().right();
            let edge = screen_right - width;
            let pointer = ctx.pointer_latest_pos();
            let down = ctx.input(|i| i.pointer.primary_down());
            let near = pointer.is_some_and(|p| (p.x - edge).abs() <= 8.0);
            if self.panel_resize_active {
                if down {
                    if let Some(p) = pointer {
                        self.panel_open_width = (screen_right - p.x).clamp(320.0, 760.0);
                    }
                } else {
                    self.panel_resize_active = false;
                }
            } else if down && near {
                self.panel_resize_active = true;
            }
            if near || self.panel_resize_active {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
        }
    }

    /// When the panel is closed, keep a small toggle pinned under the top bar at
    /// the far right so it can be reopened — it stays in place whether the panel
    /// is open or closed.
    pub(super) fn panel_toggle(&mut self, ctx: &egui::Context) {
        if self.show_home || self.show_settings || self.show_extras || self.panel_anim > 0.001 {
            return;
        }
        let pos = egui::pos2(ctx.screen_rect().right() - 16.0, 86.0);
        egui::Area::new(egui::Id::new("panel-toggle"))
            .order(egui::Order::Foreground)
            .movable(false)
            .pivot(egui::Align2::RIGHT_CENTER)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(4, 4))
                    .show(ui, |ui| {
                        if icons::icon_button(ui, icons::Icon::Panel, 22.0, theme::ACCENT)
                            .on_hover_text("Show panel")
                            .clicked()
                        {
                            self.show_extras = true;
                            if self.extra_tabs.is_empty() {
                                self.extra_tabs.push(ToolTab::new(SidebarTab::New));
                                self.active_extra = Some(0);
                            }
                        }
                    });
            });
    }

    /// When the chat panel is hidden, keep a slim collapsed rail on the left so
    /// it can be reopened without covering the editor's file tabs.
    pub(super) fn chat_collapsed_rail(&mut self, ctx: &egui::Context) {
        if self.show_home
            || self.show_settings
            || self.show_agent_setup
            || self.show_chat_panel
            || self.active_file.is_none()
        {
            return;
        }
        egui::SidePanel::left("agent-chat-collapsed")
            .show_separator_line(false)
            .resizable(false)
            .exact_width(40.0)
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 0,
                        top: 8,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(4, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.set_min_height(ui.available_height());
                        ui.vertical_centered(|ui| {
                            if icons::icon_button(ui, icons::Icon::ChatPanel, 22.0, theme::ACCENT)
                                .on_hover_text("Show chat panel")
                                .clicked()
                            {
                                self.show_chat_panel = true;
                                self.show_home = false;
                                self.model_menu_open = false;
                            }
                        });
                    });
            });
    }

    /// Turn the active tab into `kind` — the blank tab becomes the chosen tool.
    pub(super) fn set_active_tool_tab(&mut self, kind: SidebarTab) {
        match self.active_extra {
            Some(index) if index < self.extra_tabs.len() => {
                self.extra_tabs[index].kind = kind;
                self.extra_tabs[index].title = kind.title().to_string();
            }
            _ => self.open_tool_tab(kind),
        }
    }

    /// The blank tab's canvas: the options for what this tab should show.
    pub(super) fn new_tab_page(&mut self, ui: &mut egui::Ui) {
        let mut chosen: Option<SidebarTab> = None;
        let mut open_file = false;

        ui.add_space((ui.available_height() * 0.26).clamp(24.0, 220.0));

        let width = ui.available_width().min(360.0);
        let side = ((ui.available_width() - width) * 0.5).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    if option_row(ui, icons::Icon::List, "Diff", "CTRL ALT R") {
                        chosen = Some(SidebarTab::Review);
                    }
                    if option_row(ui, icons::Icon::Globe, "Browser", "CTRL ALT B") {
                        chosen = Some(SidebarTab::Browser);
                    }
                    if option_row(ui, icons::Icon::Terminal, "Terminal", "CTRL ALT T") {
                        chosen = Some(SidebarTab::Terminal);
                    }
                    if option_row(ui, icons::Icon::Folder, "Explorer", "CTRL ALT E") {
                        open_file = true;
                    }
                    if option_row(ui, icons::Icon::Branch, "Memory", "CTRL ALT M") {
                        chosen = Some(SidebarTab::Memory);
                    }
                },
            );
        });

        if let Some(kind) = chosen {
            self.set_active_tool_tab(kind);
            if kind == SidebarTab::Terminal {
                self.ensure_terminal();
                self.terminal_focus = true;
            }
        }
        if open_file {
            // The explorer is a tools tab; showing it also brings the editor
            // forward in the centre.
            self.focus_explorer();
            self.show_chat_panel = true;
            self.show_home = false;
        }
    }

    /// The editor surface (centre): open-file pills plus the code editor.
    pub(super) fn editor_content(&mut self, ui: &mut egui::Ui) {
        let mut activate = None;
        let mut close_tab = None;
        let mut drag = self.tab_drag;
        let mut hover_index: Option<usize> = None;
        ui.horizontal_wrapped(|ui| {
            if self.files.is_empty() {
                ui.label(
                    egui::RichText::new("No file open")
                        .color(theme::MUTED)
                        .size(11.5),
                );
            }
            for (index, file) in self.files.iter().enumerate() {
                let name = file
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file.path.display().to_string());
                let selected = self.active_file == Some(index);
                let (open, shut) = file_tab(ui, index, &name, file.dirty, selected);
                if open.drag_started() {
                    drag = Some((TabStrip::File, index));
                }
                let dragging = matches!(drag, Some((TabStrip::File, _)));
                let hovered = ui
                    .ctx()
                    .pointer_latest_pos()
                    .map(|pointer| open.rect.contains(pointer))
                    .unwrap_or(false);
                if dragging && hovered {
                    hover_index = Some(index);
                    ui.painter().rect_stroke(
                        open.rect,
                        egui::CornerRadius::same(9),
                        egui::Stroke::new(1.5_f32, theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                if open.clicked() {
                    activate = Some(index);
                }
                if shut.clicked() {
                    close_tab = Some(index);
                }
            }
        });
        if matches!(drag, Some((TabStrip::File, _))) {
            if ui.ctx().input(|i| i.pointer.primary_down()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else {
                if let (Some((TabStrip::File, from)), Some(to)) = (drag, hover_index) {
                    reorder_tabs(&mut self.files, from, to, &mut self.active_file);
                }
                drag = None;
            }
        }
        self.tab_drag = drag;
        if let Some(index) = activate {
            self.active_file = Some(index);
        }
        if let Some(index) = close_tab {
            self.close_file(index);
        }
        ui.separator();

        let Some(index) = self.active_file.filter(|index| *index < self.files.len()) else {
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("Open a file from Files, or the command palette.")
                    .color(theme::MUTED)
                    .size(12.0),
            );
            return;
        };

        // Large files degrade gracefully: plain text (no per-frame highlight) and
        // no minimap, both of which are O(n) over the whole buffer each frame.
        let large_file = self.files[index].buffer.len_chars() > LARGE_FILE_CHARS;

        ui.horizontal(|ui| {
            self.breadcrumb(ui, index);
            if large_file {
                ui.label(
                    egui::RichText::new("· large file (plain)")
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
            if let Some(progress) = &self.lsp_progress {
                ui.label(
                    egui::RichText::new(format!("· {progress}"))
                        .color(theme::MUTED)
                        .size(10.5),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::ghost_button(ui, "Save").clicked() {
                    self.save_file();
                }
                let key = path_key(&self.files[index].path);
                let counts = self
                    .diagnostics
                    .get(&key)
                    .map(|entry| diagnostics_counts(&entry.items))
                    .unwrap_or((0, 0));
                if counts.0 + counts.1 > 0 {
                    let text = format!("{} err · {} warn", counts.0, counts.1);
                    let color = if counts.0 > 0 {
                        theme::DANGER
                    } else {
                        theme::WARN
                    };
                    if ui
                        .add(
                            egui::Label::new(egui::RichText::new(text).color(color).size(11.0))
                                .sense(egui::Sense::click()),
                        )
                        .on_hover_text("Open Problems")
                        .clicked()
                    {
                        self.open_tool_tab(SidebarTab::Diagnostics);
                    }
                }
            });
        });
        ui.separator();

        if let Some(text) = self.hover_text.clone() {
            let mut close = false;
            egui::Frame::NONE
                .fill(theme::PANEL_ALT)
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.label(
                            egui::RichText::new(text)
                                .color(theme::TEXT)
                                .size(11.5)
                                .monospace(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                                .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                });
            ui.add_space(4.0);
            if close {
                self.hover_text = None;
            }
        }

        if !self.signature_help.is_empty() {
            let mut dismiss = false;
            let signature = self.signature_help.join("\n");
            egui::Frame::NONE
                .fill(theme::PANEL_ALT)
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.label(
                            egui::RichText::new(signature)
                                .color(theme::TEXT)
                                .size(11.5)
                                .monospace(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            if icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                                .clicked()
                            {
                                dismiss = true;
                            }
                        });
                    });
                });
            ui.add_space(4.0);
            if dismiss {
                self.signature_help.clear();
            }
        }

        let mut language = Language::from_path(&self.files[index].path);
        if large_file {
            language = Language::Plain;
        }
        let goto_line = self.pending_goto_line.take();
        let goto_caret = self.pending_caret.take();
        let mut changed = false;
        let mut cursor = self.cursor;

        // Diagnostic lines, for the minimap markers.
        let active_key = path_key(&self.files[index].path);

        let mut error_lines: HashSet<usize> = HashSet::new();
        let mut warn_lines: HashSet<usize> = HashSet::new();
        if let Some(entry) = self.diagnostics.get(&active_key) {
            for diagnostic in &entry.items {
                let line = diagnostic.range.start.line as usize;
                match diagnostic.severity() {
                    ide_lsp::Severity::Error => {
                        error_lines.insert(line);
                    }
                    ide_lsp::Severity::Warning => {
                        warn_lines.insert(line);
                    }
                    _ => {}
                }
            }
        }

        let mut state = match self.editor_states.remove(&active_key) {
            Some(state) => state,
            None => {
                // First render of this file: seed the saved scroll offset.
                let mut state = crate::editor::EditorState::default();
                if let Some(y) = self.core.config().ui.file_scroll.get(&active_key) {
                    state.set_scroll_y(*y);
                }
                state
            }
        };
        let len = self.files[index].buffer.len_chars();
        if let Some(caret) = goto_caret {
            state.reset(caret.min(len));
        } else if let Some(line) = goto_line {
            let caret = char_index(&self.files[index].buffer.text(), (line, 1));
            state.reset(caret);
        }
        // A find selection overrides the plain caret.
        if let Some((start, end)) = self.pending_selection.take() {
            state.set(start.min(len), end.min(len));
        }
        let find_matches = if self.find_open {
            self.find_matches.clone()
        } else {
            Vec::new()
        };

        let available = ui.available_size();
        let minimap_width = if large_file { 0.0 } else { 70.0 };
        let body_width = if large_file {
            available.x
        } else {
            (available.x - minimap_width - 8.0).max(120.0)
        };
        let mut scroll_y = 0.0;
        let mut content_height = 0.0;
        let mut viewport_height = 0.0;
        let mut minimap_target: Option<f32> = None;
        self.editor_rect = Some(ui.available_rect_before_wrap());
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(body_width, available.y),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    let out = crate::editor::show(
                        ui,
                        &mut self.files[index].buffer,
                        language,
                        &mut state,
                        &error_lines,
                        &warn_lines,
                        &find_matches,
                    );
                    changed = out.changed;
                    cursor = out.cursor;
                    scroll_y = out.scroll_y;
                    content_height = out.content_height;
                    viewport_height = out.viewport_height;
                    self.editor_focus_id = Some(out.focus_id);
                },
            );
            ui.add_space(4.0);
            if !large_file {
                minimap_target = draw_minimap(
                    ui,
                    &self.files[index].buffer.text(),
                    egui::vec2(minimap_width, available.y),
                    scroll_y,
                    viewport_height,
                    content_height,
                    &error_lines,
                    &warn_lines,
                );
            }
        });

        // Click-to-scroll from the minimap: set the editor's scroll offset.
        if let Some(frac) = minimap_target {
            let max = (content_height - viewport_height).max(0.0);
            state.set_scroll_y((frac * content_height).clamp(0.0, max));
        }

        self.editor_states.insert(active_key.clone(), state);
        self.active_scroll_key = Some(active_key.clone());
        self.active_scroll_y = scroll_y;
        self.cursor = cursor;
        if changed {
            self.files[index].dirty = true;
            self.lsp_dirty_at = Some(Instant::now());
        }
    }

    /// Path of the active file, relative to the project root.
    pub(super) fn breadcrumb(&self, ui: &mut egui::Ui, index: usize) {
        let path = &self.files[index].path;
        let root = self.active_project_path();
        let rel = path.strip_prefix(&root).unwrap_or(path);
        let mut parts: Vec<String> = rel
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        if parts.len() > 5 {
            let keep = parts.len() - 4;
            parts.drain(..keep);
            parts.insert(0, "…".to_string());
        }

        ui.horizontal(|ui| {
            icons::icon(ui, icons::Icon::Folder, 12.0, theme::MUTED);
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    ui.label(egui::RichText::new("/").color(theme::BORDER).size(10.5));
                }
                let last = i + 1 == parts.len();
                ui.label(egui::RichText::new(part).size(10.5).color(if last {
                    theme::TEXT
                } else {
                    theme::MUTED
                }));
            }
        });
    }

    /// Dev-only gallery: every icon rendered large side by side so the shapes
    /// can be reviewed (`RUSH_DEMO_ICONS`).
    pub(super) fn icons_gallery(&self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(theme::BG))
            .show(ctx, |ui| {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("Icon set")
                            .font(theme::serif(22.0))
                            .color(theme::TEXT),
                    );
                    ui.label(
                        egui::RichText::new("every glyph at 128px")
                            .size(11.0)
                            .color(theme::MUTED),
                    );
                });
                ui.add_space(10.0);
                for chunk in icons::Icon::ALL.chunks(6) {
                    ui.horizontal(|ui| {
                        for &icon in chunk {
                            ui.add_space(8.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(200.0, 150.0),
                                egui::Layout::top_down(egui::Align::Center),
                                |ui| {
                                    ui.add_space(6.0);
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(128.0, 128.0),
                                        egui::Sense::hover(),
                                    );
                                    icons::paint(
                                        ui.painter(),
                                        rect.center(),
                                        128.0,
                                        theme::TEXT,
                                        icon,
                                    );
                                    ui.label(
                                        egui::RichText::new(icon.name())
                                            .size(11.5)
                                            .color(theme::MUTED),
                                    );
                                },
                            );
                        }
                    });
                }
            });
    }

    /// The main surface: the agent conversation. The tools live in the right
    /// "extras" panel, so this is always where you talk to the agent — or the
    /// home dashboard, or the welcome/composer when there is no history yet.
    pub(super) fn main_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(theme::BG)
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 8,
                        top: 8,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                if self.show_settings {
                    // Settings is its own full-window surface, no chat card.
                    self.settings_page(ui);
                    return;
                }
                if self.show_agent_setup {
                    // Onboarding is a full page too: text/confirmations left,
                    // examples right.
                    self.agent_setup_page(ui);
                    return;
                }
                // The whole main surface is one rounded, flat card that fills
                // the background area — the transcript and composer live on it.
                egui::Frame::NONE
                    .fill(theme::PANEL)
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.set_min_height(ui.available_height());
                        if self.show_home {
                            self.home_dashboard(ui);
                            return;
                        }
                        // The editor owns the centre whenever a file is open;
                        // the agent chat sits in a panel on the left.
                        if self.active_file.is_some() {
                            self.editor_content(ui);
                            return;
                        }
                        if self.chat.is_empty() && !self.busy {
                            self.home_panel(ui);
                        } else {
                            self.chat_main(ui);
                        }
                    });
            });
    }
}

/// A scaled-down overview of the file, with problem lines tinted and a viewport
/// box showing what is currently visible.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_minimap(
    ui: &mut egui::Ui,
    text: &str,
    size: egui::Vec2,
    scroll_y: f32,
    viewport_height: f32,
    content_height: f32,
    error_lines: &HashSet<usize>,
    warn_lines: &HashSet<usize>,
) -> Option<f32> {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    let painter = ui.painter();
    painter.rect_filled(rect, egui::CornerRadius::same(4), theme::BG);
    let inner = rect.shrink(4.0);
    if inner.height() <= 0.0 {
        return None;
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let total = lines.len().max(1);
    let step = (inner.height() / total as f32).clamp(0.4, 2.0);
    let max_len = lines
        .iter()
        .map(|line| line.trim_end().chars().count())
        .max()
        .unwrap_or(1)
        .max(1) as f32;

    for (index, line) in lines.iter().enumerate() {
        let y = inner.top() + index as f32 * step;
        if y > inner.bottom() {
            break;
        }
        let len = line.trim_end().chars().count();
        if len == 0 {
            continue;
        }
        let width = (len as f32 / max_len) * (inner.width() - 2.0);
        let color = if error_lines.contains(&index) {
            theme::DANGER
        } else if warn_lines.contains(&index) {
            theme::WARN
        } else {
            theme::BORDER
        };
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(inner.left(), y),
                egui::vec2(width.max(1.0), step.max(1.0)),
            ),
            egui::CornerRadius::same(0),
            color,
        );
    }

    // Only draw the viewport box when the document is actually scrollable.
    // Otherwise (a short file that fits in the editor) `viewport/content`
    // clamps to 1.0 and the box would paint the whole strip as if every line
    // were visible.
    if content_height > 0.0 && content_height > viewport_height + 1.0 {
        let top = (scroll_y / content_height).clamp(0.0, 1.0);
        let height = (viewport_height / content_height).clamp(0.0, 1.0);
        let y = inner.top() + top * inner.height();
        let h = (height * inner.height()).max(6.0);
        painter.rect(
            egui::Rect::from_min_size(egui::pos2(rect.left(), y), egui::vec2(rect.width(), h)),
            egui::CornerRadius::same(3),
            egui::Color32::from_white_alpha(8),
            egui::Stroke::new(1.0_f32, theme::MUTED),
            egui::StrokeKind::Inside,
        );
    }

    if response.clicked() || response.dragged() {
        if let Some(pointer) = response.interact_pointer_pos() {
            let viewport_frac = if content_height > 0.0 {
                (viewport_height / content_height).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut frac = ((pointer.y - inner.top()) / inner.height()).clamp(0.0, 1.0);
            frac = (frac - viewport_frac * 0.5).clamp(0.0, 1.0);
            return Some(frac);
        }
    }
    None
}

/// `(errors, warnings)` for the editor's Problems summary.
pub(super) fn diagnostics_counts(items: &[ide_lsp::Diagnostic]) -> (usize, usize) {
    let mut errors = 0;
    let mut warnings = 0;
    for diagnostic in items {
        match diagnostic.severity() {
            ide_lsp::Severity::Error => errors += 1,
            ide_lsp::Severity::Warning => warnings += 1,
            _ => {}
        }
    }
    (errors, warnings)
}
