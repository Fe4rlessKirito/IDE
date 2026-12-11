//! The **Memory** tools tab: a deterministic read-only graph of how the vault's
//! notes connect, plus a bottom preview when one is selected.
//!
//! Layout is a pure function of the vault (ring per distance from the top-level
//! hubs, angular sector per hub), so the graph never jitters and can be snapshot
//! tested.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use ide_agent::memory::{self, Vault};

use crate::{icons, theme};

/// How long a newly appeared note "pops" in the graph.
const POP_SECS: f32 = 0.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project,
    App,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Project => "Project",
            Scope::App => "App",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    slug: String,
    title: String,
    description: String,
    hubs: Vec<String>,
    refs: Vec<String>,
    body: String,
}

impl Entry {
    fn is_hub(&self) -> bool {
        self.hubs.is_empty()
    }
}

/// Cached view of one vault. Rescans at most once a second, never per frame.
pub struct MemoryPanel {
    pub scope: Scope,
    entries: Vec<Entry>,
    /// The slug of the note selected for the bottom preview (or `"index"`).
    selected: Option<String>,
    /// The generated `index.md` body, for the preview when the index is picked.
    index_body: Option<String>,
    dir: Option<PathBuf>,
    scanned: Option<Instant>,
    /// View-only drag offsets per note slug. Never written to disk — moving a
    /// node only affects this panel's drawing.
    offsets: HashMap<String, Vec2>,
    /// View-only pan and zoom of the whole graph.
    pan: Vec2,
    zoom: f32,
    /// The slug (or `"index"`) currently being dragged, if any.
    dragging: Option<String>,
    /// When each note first appeared, for a short "pop" when new notes land.
    appeared: HashMap<String, Instant>,
    /// Set when a node was dragged or the layout was reset, so the app can
    /// persist the offsets once (not every frame).
    offsets_dirty: bool,
}

impl Default for MemoryPanel {
    fn default() -> Self {
        Self {
            scope: Scope::Project,
            entries: Vec::new(),
            selected: None,
            index_body: None,
            dir: None,
            scanned: None,
            offsets: HashMap::new(),
            pan: Vec2::ZERO,
            zoom: 1.0,
            dragging: None,
            appeared: HashMap::new(),
            offsets_dirty: false,
        }
    }
}

impl MemoryPanel {
    fn refresh(&mut self, dir: &Path, force: bool) {
        let stale = self
            .scanned
            .map(|at| at.elapsed() > Duration::from_secs(1))
            .unwrap_or(true);
        if !force && self.dir.as_deref() == Some(dir) && !stale {
            return;
        }
        let vault = Vault::new(dir);
        self.entries = vault
            .notes()
            .into_iter()
            .map(|note| {
                let body = note.authored_body();
                Entry {
                    refs: memory::links_in(&body),
                    slug: note.slug,
                    title: note.title,
                    description: note.description,
                    hubs: note.hubs,
                    body,
                }
            })
            .collect();
        self.entries.sort_by_key(|entry| entry.title.to_lowercase());
        self.index_body = std::fs::read_to_string(vault.index_path()).ok();
        // Drop a selection whose note no longer exists.
        if let Some(selected) = &self.selected {
            if selected != "index" && !self.entries.iter().any(|entry| &entry.slug == selected) {
                self.selected = None;
            }
        }
        self.dir = Some(dir.to_path_buf());
        self.scanned = Some(Instant::now());

        // Record when each note first appeared so a brand-new node can "pop".
        let now = Instant::now();
        self.appeared
            .retain(|slug, _| self.entries.iter().any(|entry| &entry.slug == slug));
        for entry in &self.entries {
            self.appeared.entry(entry.slug.clone()).or_insert(now);
        }
    }

    /// The `index.md` path for the current scope (the vault's entry point).
    pub fn index_path(&self, project_dir: &Path, app_dir: &Path) -> PathBuf {
        match self.scope {
            Scope::Project => project_dir.join(memory::INDEX_FILE),
            Scope::App => app_dir.join(memory::INDEX_FILE),
        }
    }

    /// Draw the tab. Returns a note path only when the user explicitly opens one
    /// (the **Index** button). Clicking a row or a graph node **selects** it and
    /// shows a preview at the bottom instead of leaving the panel.
    pub fn ui(&mut self, ui: &mut egui::Ui, project_dir: &Path, app_dir: &Path) -> Option<PathBuf> {
        let index = self.index_path(project_dir, app_dir);
        let mut open_index = false;
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Memory")
                    .color(theme::TEXT)
                    .size(13.0)
                    .strong(),
            );
            ui.add_space(6.0);
            for scope in [Scope::Project, Scope::App] {
                let selected = self.scope == scope;
                let text = egui::RichText::new(scope.label())
                    .size(11.5)
                    .color(if selected { theme::TEXT } else { theme::MUTED });
                if ui
                    .add(
                        egui::Button::new(text)
                            .frame(selected)
                            .min_size(Vec2::new(0.0, 20.0)),
                    )
                    .clicked()
                {
                    self.scope = scope;
                    self.dir = None;
                    self.selected = None;
                    self.offsets.clear();
                    self.offsets_dirty = true;
                    self.pan = Vec2::ZERO;
                    self.zoom = 1.0;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if index.is_file()
                    && theme::ghost_button(ui, "Index")
                        .on_hover_text("Open the memory index (the entry point)")
                        .clicked()
                {
                    open_index = true;
                }
                // Only shown once the user has moved nodes or panned/zoomed.
                if ((self.zoom - 1.0).abs() > 0.01
                    || self.pan != Vec2::ZERO
                    || !self.offsets.is_empty())
                    && theme::ghost_button(ui, "Reset")
                        .on_hover_text("Reset the graph layout (does not touch the notes)")
                        .clicked()
                {
                    self.offsets.clear();
                    self.pan = Vec2::ZERO;
                    self.zoom = 1.0;
                    self.offsets_dirty = true;
                }
            });
        });
        ui.add_space(4.0);
        if open_index {
            return Some(index);
        }

        let dir = match self.scope {
            Scope::Project => project_dir.to_path_buf(),
            Scope::App => app_dir.to_path_buf(),
        };
        self.refresh(&dir, false);

        if self.entries.is_empty() {
            ui.add_space(12.0);
            ui.label(
                egui::RichText::new(if self.scope == Scope::Project {
                    "No memory notes yet. The agent writes them with `remember`; they live in .rush/memory."
                } else {
                    "The app vault is empty. Notes the agent records while working in any project appear here."
                })
                .color(theme::MUTED)
                .size(11.5),
            );
            return None;
        }

        // Reserve a strip at the bottom for the preview when a note is selected.
        let has_index = index.is_file();
        let preview_h = if self.selected.is_some() { 176.0 } else { 0.0 };
        let body_h = (ui.available_height() - preview_h).max(120.0);
        let width = ui.available_width();
        let clicked = ui
            .allocate_ui_with_layout(
                Vec2::new(width, body_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| self.draw_graph(ui, has_index),
            )
            .inner;
        if let Some(slug) = clicked {
            self.selected = if self.selected.as_deref() == Some(slug.as_str()) {
                None
            } else {
                Some(slug)
            };
        }
        self.draw_preview(ui, has_index);
        None
    }

    /// The bottom preview: title, description and (scrollable) body of the
    /// selected note, or the generated index.
    fn draw_preview(&mut self, ui: &mut egui::Ui, has_index: bool) {
        let Some(selected) = self.selected.clone() else {
            return;
        };
        let (title, description, body) = if selected == "index" {
            if !has_index {
                return;
            }
            (
                "Memory index".to_string(),
                "The vault entry point".to_string(),
                self.index_body.clone().unwrap_or_default(),
            )
        } else {
            match self.entries.iter().find(|entry| entry.slug == selected) {
                Some(entry) => (
                    entry.title.clone(),
                    entry.description.clone(),
                    entry.body.clone(),
                ),
                None => return,
            }
        };

        ui.add_space(6.0);
        let mut close = false;
        egui::Frame::NONE
            .fill(theme::PANEL_ALT)
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&title)
                            .color(theme::TEXT)
                            .size(12.5)
                            .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::icon_button(ui, icons::Icon::Close, 16.0, theme::MUTED)
                            .on_hover_text("Close preview")
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });
                if !description.is_empty() {
                    ui.label(
                        egui::RichText::new(&description)
                            .color(theme::MUTED)
                            .size(11.0),
                    );
                }
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .id_salt("memory-preview")
                    .max_height(112.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(if body.trim().is_empty() {
                                "(no body)"
                            } else {
                                body.as_str()
                            })
                            .color(theme::TEXT)
                            .size(11.5),
                        );
                    });
            });
        if close {
            self.selected = None;
        }
    }

    fn draw_graph(&mut self, ui: &mut egui::Ui, has_index: bool) -> Option<String> {
        let size = Vec2::new(
            ui.available_width().max(240.0),
            ui.available_height().max(220.0),
        );
        // One interactive surface: we hit-test nodes ourselves so dragging a
        // node and panning the background never fight over the same gesture.
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());

        // Zoom with the wheel while the pointer is over the graph.
        if ui.rect_contains_pointer(rect) {
            let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.zoom = (self.zoom * (1.0 + scroll * 0.0015)).clamp(0.4, 3.0);
                ui.ctx().request_repaint();
            }
        }

        let base = layout(&self.entries, rect);
        let positions = self.node_positions(rect, &base);
        let index_pos = self.index_position(rect);

        // The node under the pointer (if any), used for hover + drag target.
        // Captures only locals, so the panel can be mutated below without a
        // borrow conflict.
        let slugs: Vec<String> = self.entries.iter().map(|e| e.slug.clone()).collect();
        let hit = |point: Pos2| -> Option<String> {
            if has_index && point.distance(index_pos) < 12.0 {
                return Some("index".to_string());
            }
            for (i, position) in positions.iter().enumerate() {
                if point.distance(*position) < 12.0 {
                    return Some(slugs[i].clone());
                }
            }
            None
        };

        let mut clicked = None;

        // Begin a drag: remember whether it grabbed a node or the background.
        if resp.drag_started() {
            self.dragging = resp.interact_pointer_pos().and_then(&hit);
        }
        if resp.dragged() {
            let delta = resp.drag_delta() / self.zoom;
            match self.dragging.clone() {
                Some(target) => *self.offsets.entry(target).or_insert(Vec2::ZERO) += delta,
                None => self.pan += resp.drag_delta(),
            }
        }
        if resp.drag_stopped() {
            if self.dragging.is_some() {
                self.offsets_dirty = true;
            }
            self.dragging = None;
        }

        if resp.clicked() {
            match resp.interact_pointer_pos().and_then(&hit) {
                Some(slug) => clicked = Some(slug),
                None => self.selected = None,
            }
        }
        if resp.double_clicked() {
            // Double-click empty space resets the view.
            self.offsets.clear();
            self.pan = Vec2::ZERO;
            self.zoom = 1.0;
            self.dragging = None;
            self.offsets_dirty = true;
        }

        // Recompute after any drag moved a node or the canvas.
        let positions = self.node_positions(rect, &base);
        let index_pos = self.index_position(rect);
        let focus = resp.hover_pos().and_then(|pointer| {
            if has_index && pointer.distance(index_pos) < 12.0 {
                Some("index".to_string())
            } else {
                positions
                    .iter()
                    .enumerate()
                    .find(|(_, position)| pointer.distance(**position) < 12.0)
                    .map(|(i, _)| self.entries[i].slug.clone())
            }
        });
        let focus_index = focus.as_deref() == Some("index");
        let focus_idx = focus
            .as_deref()
            .and_then(|slug| self.entries.iter().position(|entry| entry.slug == slug));
        let focused = focus.is_some();
        let neighbours: Vec<usize> = match focus_idx {
            Some(f) => (0..self.entries.len())
                .filter(|&j| j != f && self.adjacent(f, j))
                .collect(),
            None => Vec::new(),
        };

        // Arrow keys walk the selection to the nearest node in that direction.
        // Works when the graph has focus (Tab) or the pointer is over it.
        if resp.has_focus() || ui.rect_contains_pointer(rect) {
            let direction = ui.ctx().input(|i| {
                if i.key_pressed(egui::Key::ArrowLeft) {
                    Some(Vec2::new(-1.0, 0.0))
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    Some(Vec2::new(1.0, 0.0))
                } else if i.key_pressed(egui::Key::ArrowUp) {
                    Some(Vec2::new(0.0, -1.0))
                } else if i.key_pressed(egui::Key::ArrowDown) {
                    Some(Vec2::new(0.0, 1.0))
                } else {
                    None
                }
            });
            if let Some(dir) = direction {
                let anchor = self
                    .selected
                    .as_deref()
                    .and_then(|slug| {
                        if slug == "index" {
                            Some(index_pos)
                        } else {
                            self.entries
                                .iter()
                                .position(|entry| entry.slug == slug)
                                .map(|i| positions[i])
                        }
                    })
                    .unwrap_or_else(|| rect.center());
                let mut best: Option<(usize, f32)> = None;
                for (i, position) in positions.iter().enumerate() {
                    let offset = *position - anchor;
                    let along = offset.x * dir.x + offset.y * dir.y;
                    if along <= 2.0 {
                        continue;
                    }
                    let perp = (offset.x * dir.y - offset.y * dir.x).abs();
                    let score = along + perp * 1.5;
                    if best.is_none_or(|(_, s)| score < s) {
                        best = Some((i, score));
                    }
                }
                if let Some((i, _)) = best {
                    clicked = Some(self.entries[i].slug.clone());
                }
            }
        }

        // Hovering an edge (away from any node) names the notes it links.
        let mut edge_tip: Option<(String, Pos2)> = None;
        if focus.is_none() {
            if let Some(pointer) = resp.hover_pos() {
                let mut best: Option<(f32, String)> = None;
                let mut consider = |a: Pos2, b: Pos2, label: String| {
                    let distance = point_to_segment(pointer, a, b);
                    if distance < 6.0 && best.as_ref().is_none_or(|(d, _)| distance < *d) {
                        best = Some((distance, label));
                    }
                };
                for (i, entry) in self.entries.iter().enumerate() {
                    for hub in &entry.hubs {
                        if let Some(t) = self
                            .entries
                            .iter()
                            .position(|c| c.slug.eq_ignore_ascii_case(hub))
                        {
                            consider(
                                positions[t],
                                positions[i],
                                format!("{} \u{2194} {}", self.entries[t].title, entry.title),
                            );
                        }
                    }
                }
                for (i, entry) in self.entries.iter().enumerate() {
                    for reference in &entry.refs {
                        if let Some(t) = self
                            .entries
                            .iter()
                            .position(|c| c.slug.eq_ignore_ascii_case(reference))
                        {
                            if t != i {
                                consider(
                                    positions[i],
                                    positions[t],
                                    format!("{} \u{2194} {}", entry.title, self.entries[t].title),
                                );
                            }
                        }
                    }
                }
                if let Some((_, label)) = best {
                    edge_tip = Some((label, pointer));
                }
            }
        }

        let painter = ui.painter_at(rect);
        let paint_edge = |a: Pos2, b: Pos2, hot: bool, faded: bool, base: Color32| {
            let color = if hot {
                theme::ACCENT
            } else if faded {
                base.gamma_multiply(0.35)
            } else {
                base
            };
            let width = if hot { 1.8_f32 } else { 1.0_f32 };
            painter.line_segment([a, b], Stroke::new(width, color));
        };

        // Edges first, so nodes sit on top. Membership is solid, references are
        // faint chords, and the index links to every hub.
        for (i, entry) in self.entries.iter().enumerate() {
            for hub in &entry.hubs {
                if let Some(t) = self
                    .entries
                    .iter()
                    .position(|c| c.slug.eq_ignore_ascii_case(hub))
                {
                    let hot = focus_idx.is_some_and(|f| f == i || f == t);
                    paint_edge(
                        positions[t],
                        positions[i],
                        hot,
                        focused && !hot,
                        theme::BORDER,
                    );
                }
            }
        }
        for (i, entry) in self.entries.iter().enumerate() {
            for reference in &entry.refs {
                if let Some(t) = self
                    .entries
                    .iter()
                    .position(|c| c.slug.eq_ignore_ascii_case(reference))
                {
                    if t != i {
                        let hot = focus_idx.is_some_and(|f| f == i || f == t);
                        paint_edge(
                            positions[i],
                            positions[t],
                            hot,
                            focused && !hot,
                            Color32::from_rgb(52, 48, 43),
                        );
                    }
                }
            }
        }
        if has_index {
            for (i, entry) in self.entries.iter().enumerate() {
                if entry.is_hub() {
                    paint_edge(
                        index_pos,
                        positions[i],
                        focus_index,
                        focused && !focus_index,
                        Color32::from_rgb(70, 64, 56),
                    );
                }
            }
        }

        // The generated index sits at the centre, linked to the hubs.
        if has_index {
            let selected = self.selected.as_deref() == Some("index");
            let hot = focus_index || selected;
            if focus_index {
                painter.circle_filled(index_pos, 12.0, Color32::from_white_alpha(12));
            }
            painter.circle_filled(
                index_pos,
                if focus_index { 8.0 } else { 6.5 },
                if hot { theme::ACCENT } else { theme::TEXT },
            );
            if hot {
                painter.circle_stroke(index_pos, 10.0, Stroke::new(1.0_f32, theme::ACCENT));
            }
            painter.text(
                index_pos + Vec2::new(9.0, -7.0),
                Align2::LEFT_TOP,
                "index",
                FontId::proportional(11.0),
                if hot { theme::TEXT } else { theme::MUTED },
            );
        }

        let now = Instant::now();
        let mut animating = false;
        for (i, entry) in self.entries.iter().enumerate() {
            let position = positions[i];
            let is_hub = entry.is_hub();
            let selected = self.selected.as_deref() == Some(entry.slug.as_str());
            let is_focus = focus_idx == Some(i);
            let is_neighbour = neighbours.contains(&i);
            // A just-appeared note pops: its dot grows in over `POP_SECS`.
            let pop = match self.appeared.get(&entry.slug) {
                Some(at) => {
                    let age = now.duration_since(*at).as_secs_f32();
                    if age < POP_SECS {
                        animating = true;
                        1.0 - (1.0 - age / POP_SECS).powi(3)
                    } else {
                        1.0
                    }
                }
                None => 1.0,
            };
            let base_radius = if is_focus {
                if is_hub {
                    8.0
                } else {
                    6.0
                }
            } else if is_hub {
                5.5
            } else {
                3.5
            };
            let radius = base_radius * (0.3 + 0.7 * pop);
            let base_color = if is_hub { theme::ACCENT } else { theme::MUTED };
            let color = if is_focus || selected {
                theme::TEXT
            } else if focused && !is_neighbour {
                base_color.gamma_multiply(0.45)
            } else {
                base_color.gamma_multiply(0.4 + 0.6 * pop)
            };
            if is_focus {
                painter.circle_filled(position, radius + 4.0, Color32::from_white_alpha(10));
            }
            painter.circle_filled(position, radius, color);
            if is_focus || selected {
                painter.circle_stroke(position, radius + 3.0, Stroke::new(1.0_f32, theme::ACCENT));
            }
            // Only label the focused, neighbouring or selected node — the graph
            // stays clean and the full note text lives in the preview below.
            if is_focus || is_neighbour || selected {
                painter.text(
                    position + Vec2::new(7.0, -6.0),
                    Align2::LEFT_TOP,
                    &entry.title,
                    FontId::proportional(11.0),
                    if is_focus || selected {
                        theme::TEXT
                    } else {
                        theme::MUTED
                    },
                );
            }
        }

        if animating {
            ui.ctx().request_repaint();
        }
        if let Some((label, at)) = edge_tip {
            let galley = ui.fonts(|fonts| {
                fonts.layout_no_wrap(label, FontId::proportional(10.5), theme::TEXT)
            });
            let origin = at + Vec2::new(10.0, 12.0);
            let bg = Rect::from_min_size(
                origin - Vec2::new(5.0, 3.0),
                galley.size() + Vec2::new(10.0, 6.0),
            );
            painter.rect_filled(bg, egui::CornerRadius::same(4), theme::PANEL);
            painter.galley(origin, galley, theme::TEXT);
        }
        if !focused {
            painter.text(
                rect.left_bottom() + Vec2::new(6.0, -6.0),
                Align2::LEFT_BOTTOM,
                "drag nodes · scroll to zoom · drag to pan · click to preview · arrows to move",
                FontId::proportional(10.0),
                theme::MUTED,
            );
        }
        clicked
    }

    /// World position → screen, applying the current pan and zoom around the
    /// graph's centre.
    fn project(&self, centre: Pos2, world: Pos2) -> Pos2 {
        centre + (world - centre) * self.zoom + self.pan
    }

    /// Screen position of the generated index node (draggable like the rest).
    fn index_position(&self, rect: Rect) -> Pos2 {
        let offset = self.offsets.get("index").copied().unwrap_or(Vec2::ZERO);
        self.project(rect.center(), rect.center() + offset)
    }

    /// Screen positions for every note, shifted by their drag offsets.
    fn node_positions(&self, rect: Rect, base: &[Pos2]) -> Vec<Pos2> {
        base.iter()
            .enumerate()
            .map(|(i, point)| {
                let offset = self
                    .offsets
                    .get(&self.entries[i].slug)
                    .copied()
                    .unwrap_or(Vec2::ZERO);
                self.project(rect.center(), *point + offset)
            })
            .collect()
    }

    /// Whether note `a` is directly linked to note `b` (hub membership or a
    /// `[[link]]` in either direction), used to keep a hovered node's
    /// neighbours bright.
    fn adjacent(&self, a: usize, b: usize) -> bool {
        let linked = |from: usize, to: usize| {
            let slug = &self.entries[to].slug;
            self.entries[from]
                .hubs
                .iter()
                .chain(self.entries[from].refs.iter())
                .any(|h| h.eq_ignore_ascii_case(slug))
        };
        linked(a, b) || linked(b, a)
    }

    /// The current drag offsets, for persisting the layout.
    pub fn offsets_snapshot(&self) -> Vec<(String, (f32, f32))> {
        self.offsets
            .iter()
            .map(|(slug, offset)| (slug.clone(), (offset.x, offset.y)))
            .collect()
    }

    /// Load a saved layout (when the tab opens or the scope changes).
    pub fn set_offsets(&mut self, items: impl IntoIterator<Item = (String, (f32, f32))>) {
        self.offsets = items
            .into_iter()
            .map(|(slug, (x, y))| (slug, Vec2::new(x, y)))
            .collect();
    }

    /// Whether the layout changed since the last save.
    pub fn take_offsets_dirty(&mut self) -> bool {
        std::mem::take(&mut self.offsets_dirty)
    }

    /// Force a rescan (after the agent wrote a note, or on tab activation).
    pub fn invalidate(&mut self) {
        self.scanned = None;
    }
}

/// Shortest distance from `p` to the segment `a`–`b` (for edge hover).
fn point_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    if len2 <= f32::EPSILON {
        return p.distance(a);
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Deterministic layout: hubs on a ring, their members fanned outside them,
/// everything else on an outer ring. No physics, no randomness.
pub fn layout(entries: &[Entry], rect: Rect) -> Vec<Pos2> {
    let count = entries.len();
    if count == 0 {
        return Vec::new();
    }
    let centre = rect.center();
    let radius = (rect.width().min(rect.height()) * 0.5 - 28.0).max(30.0);

    let hub_indices: Vec<usize> = (0..count).filter(|i| entries[*i].is_hub()).collect();
    let hub_count = hub_indices.len().max(1);
    let hub_radius = radius * 0.45;

    let mut positions = vec![centre; count];
    for (order, index) in hub_indices.iter().enumerate() {
        let angle =
            -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * order as f32 / hub_count as f32;
        positions[*index] = centre + Vec2::angled(angle) * hub_radius;
    }

    // Members fan out from their first hub, pushed outward from the centre.
    let mut fan: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for index in 0..count {
        if entries[index].is_hub() {
            continue;
        }
        let hub = entries[index]
            .hubs
            .iter()
            .find_map(|hub| {
                hub_indices
                    .iter()
                    .position(|i| entries[*i].slug.eq_ignore_ascii_case(hub))
            })
            .unwrap_or(0);
        let total = entries
            .iter()
            .filter(|candidate| {
                !candidate.is_hub()
                    && candidate.hubs.iter().any(|h| {
                        hub_indices
                            .get(hub)
                            .is_some_and(|i| entries[*i].slug.eq_ignore_ascii_case(h))
                    })
            })
            .count()
            .max(1);
        let slot = fan.entry(hub).or_insert(0);
        let base_angle = if hub_indices.is_empty() {
            0.0
        } else {
            let hub_pos = positions[hub_indices[hub]];
            (hub_pos - centre).angle()
        };
        let spread = 0.9;
        let step = if total > 1 {
            spread / (total - 1) as f32
        } else {
            0.0
        };
        let offset = -spread * 0.5 + step * *slot as f32;
        positions[index] = centre + Vec2::angled(base_angle + offset) * (radius * 0.95);
        *slot += 1;
    }
    positions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(slug: &str, hubs: &[&str]) -> Entry {
        Entry {
            slug: slug.to_string(),
            title: slug.to_string(),
            description: String::new(),
            hubs: hubs.iter().map(|h| h.to_string()).collect(),
            refs: Vec::new(),
            body: String::new(),
        }
    }

    #[test]
    fn layout_is_deterministic_and_inside_the_rect() {
        let items = vec![
            entry("build", &[]),
            entry("agent", &[]),
            entry("rlibs", &["build"]),
            entry("window", &["build"]),
            entry("approvals", &["agent"]),
        ];
        let rect = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(400.0, 300.0));
        let first = layout(&items, rect);
        let second = layout(&items, rect);
        assert_eq!(first, second, "same vault, same layout");
        for position in &first {
            assert!(rect.contains(*position), "{position:?} escaped {rect:?}");
        }
    }

    #[test]
    fn dragging_a_node_only_moves_the_view() {
        let items = vec![entry("a", &[]), entry("b", &["a"])];
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let base = layout(&items, rect);

        let mut panel = MemoryPanel {
            entries: items.clone(),
            ..Default::default()
        };
        let before = panel.node_positions(rect, &base);

        // Move node "a" by a view-only offset.
        panel.offsets.insert("a".to_string(), Vec2::new(24.0, 12.0));
        let after = panel.node_positions(rect, &base);

        assert_eq!(before[1], after[1], "non-dragged nodes stay put");
        assert!(
            (after[0] - before[0]).length() > 20.0,
            "the dragged node moved"
        );
        // The deterministic layout and the note data are untouched: moving is
        // purely visual.
        assert_eq!(base, layout(&items, rect));
        assert!(panel.offsets.contains_key("a"));
    }

    #[test]
    fn zoom_scales_positions_around_the_centre() {
        let items = vec![entry("a", &[]), entry("b", &["a"])];
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let base = layout(&items, rect);
        let mut panel = MemoryPanel {
            entries: items.clone(),
            ..Default::default()
        };
        let before = panel.node_positions(rect, &base);
        panel.zoom = 2.0;
        let after = panel.node_positions(rect, &base);
        // Every point moves away from the centre by the zoom factor.
        for (b, a) in before.iter().zip(after.iter()) {
            let want = rect.center() + (*b - rect.center()) * 2.0;
            assert!((*a - want).length() < 0.01, "{a:?} vs {want:?}");
        }
    }

    #[test]
    fn layout_handles_an_empty_vault() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 200.0));
        assert!(layout(&[], rect).is_empty());
    }

    #[test]
    fn layout_places_members_away_from_their_hub() {
        let items = vec![entry("build", &[]), entry("leaf", &["build"])];
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0));
        let points = layout(&items, rect);
        let distance = points[0].distance(points[1]);
        assert!(
            distance > 20.0,
            "member must not sit on the hub: {distance}"
        );
    }

    fn write_note(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{name}.md")), text).unwrap();
    }

    fn painted(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
            egui::epaint::Shape::Vec(shapes) => {
                for shape in shapes {
                    painted(shape, out);
                }
            }
            _ => {}
        }
    }

    /// Render the tab headlessly and collect the text it paints.
    fn render(panel: &mut MemoryPanel, project: &Path, app: &Path) -> Vec<String> {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run(input.clone(), |_| {});
        for _ in 0..3 {
            output = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    panel.ui(ui, project, app);
                });
            });
        }
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            painted(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn index_path_follows_the_scope() {
        let project = Path::new("C:/proj");
        let app = Path::new("C:/config/vault");
        let panel = MemoryPanel::default();
        assert_eq!(
            panel.index_path(project, app),
            project.join(memory::INDEX_FILE)
        );
        let panel = MemoryPanel {
            scope: Scope::App,
            ..Default::default()
        };
        assert_eq!(panel.index_path(project, app), app.join(memory::INDEX_FILE));
    }

    #[test]
    fn graph_scope_switch_shows_the_app_empty_state() {
        let base = std::env::temp_dir().join(format!("rush-memview-{}", std::process::id()));
        let project = base.join("project");
        let app = base.join("app");
        let _ = std::fs::remove_dir_all(&base);
        write_note(
            &project,
            "build",
            "---\ntitle: Build\ndescription: how it builds\nhubs: []\n---\nprose\n",
        );
        write_note(
            &project,
            "rlibs",
            "---\ntitle: Stale rlibs\ndescription: clear deps first\nhubs: [build]\n---\nbody\n",
        );

        let mut panel = MemoryPanel::default();
        let project_text = render(&mut panel, &project, &app).join("\n");
        assert!(
            !project_text.contains("app vault is empty"),
            "the project vault has notes: {project_text}"
        );

        // Switching to the app scope shows its own (empty) state, not the
        // project's notes.
        panel.scope = Scope::App;
        let app_text = render(&mut panel, &project, &app).join("\n");
        assert!(app_text.contains("app vault is empty"), "{app_text}");
        assert!(panel.selected.is_none(), "scope switch clears the preview");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn graph_view_selects_a_note_and_shows_preview() {
        let base = std::env::temp_dir().join(format!("rush-memgraph-{}", std::process::id()));
        let project = base.join("project");
        let app = base.join("app");
        let _ = std::fs::remove_dir_all(&base);
        write_note(
            &project,
            "build",
            "---\ntitle: Build\ndescription: root\nhubs: []\n---\nprose\n",
        );
        write_note(
            &project,
            "leaf",
            "---\ntitle: Leaf\ndescription: member\ndetail\nhubs: [build]\n---\n[[build]]\n",
        );
        // The generated index is shown as a node and is previewable.
        write_note(
            &project,
            "index",
            "# Memory\n\n- [[build]] - root\n- [[leaf]] - member\n",
        );

        let mut panel = MemoryPanel::default();
        let texts = render(&mut panel, &project, &app).join("\n");
        assert!(texts.contains("click to preview"), "{texts}");

        // Selecting a note labels its node and shows the note in the preview.
        panel.selected = Some("leaf".to_string());
        let texts = render(&mut panel, &project, &app).join("\n");
        assert!(texts.contains("Leaf"), "selected node is labelled: {texts}");
        assert!(
            texts.contains("member"),
            "preview shows description: {texts}"
        );
        assert!(
            texts.contains("[[build]]"),
            "preview shows the body: {texts}"
        );

        // The index node previews the index content.
        panel.selected = Some("index".to_string());
        let texts = render(&mut panel, &project, &app).join("\n");
        assert!(texts.contains("Memory index"), "{texts}");
        assert!(texts.contains("[[build]]"), "{texts}");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn point_to_segment_measures_off_line_distance() {
        let a = Pos2::new(0.0, 0.0);
        let b = Pos2::new(10.0, 0.0);
        // On the line.
        assert!(point_to_segment(Pos2::new(5.0, 0.0), a, b) < 0.001);
        // Perpendicular offset.
        assert!((point_to_segment(Pos2::new(5.0, 3.0), a, b) - 3.0).abs() < 0.001);
        // Beyond an end, it measures to the endpoint.
        assert!((point_to_segment(Pos2::new(-4.0, 0.0), a, b) - 4.0).abs() < 0.001);
    }

    #[test]
    fn offsets_round_trip_and_report_dirty() {
        let mut panel = MemoryPanel::default();
        assert!(!panel.take_offsets_dirty(), "a fresh panel is clean");
        panel.set_offsets([("build".to_string(), (12.0, -8.0))]);
        let snapshot = panel.offsets_snapshot();
        assert_eq!(snapshot, vec![("build".to_string(), (12.0, -8.0))]);
        // Loading a layout is not a change to persist.
        assert!(!panel.take_offsets_dirty());
    }
}
