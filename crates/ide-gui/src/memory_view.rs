//! The **Memory** tools tab: a grouped list of the project or app vault, plus a
//! deterministic read-only graph of how the notes connect.
//!
//! Layout is a pure function of the vault (ring per distance from the top-level
//! hubs, angular sector per hub), so the graph never jitters and can be snapshot
//! tested.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

use ide_agent::memory::{self, Vault};

use crate::{icons, theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project,
    App,
}

impl Scope {
    fn label(self) -> &'static str {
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
    pub graph: bool,
    entries: Vec<Entry>,
    /// The slug of the note selected for the bottom preview (or `"index"`).
    selected: Option<String>,
    /// The generated `index.md` body, for the preview when the index is picked.
    index_body: Option<String>,
    dir: Option<PathBuf>,
    scanned: Option<Instant>,
}

impl Default for MemoryPanel {
    fn default() -> Self {
        Self {
            scope: Scope::Project,
            graph: false,
            entries: Vec::new(),
            selected: None,
            index_body: None,
            dir: None,
            scanned: None,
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
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let icon = if self.graph {
                    icons::Icon::List
                } else {
                    icons::Icon::Branch
                };
                if icons::icon_button(ui, icon, 22.0, theme::MUTED)
                    .on_hover_text(if self.graph {
                        "List view"
                    } else {
                        "Graph view"
                    })
                    .clicked()
                {
                    self.graph = !self.graph;
                }
                if index.is_file()
                    && theme::ghost_button(ui, "Index")
                        .on_hover_text("Open the memory index (the entry point)")
                        .clicked()
                {
                    open_index = true;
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
                |ui| {
                    if self.graph {
                        self.draw_graph(ui, has_index)
                    } else {
                        self.draw_list(ui)
                    }
                },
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

    fn draw_list(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let mut clicked = None;
        egui::ScrollArea::vertical()
            .id_salt("memory-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let hubs: Vec<String> = self
                    .entries
                    .iter()
                    .filter(|entry| entry.is_hub())
                    .map(|entry| entry.slug.clone())
                    .collect();

                for hub in &hubs {
                    let Some(entry) = self.entries.iter().find(|entry| &entry.slug == hub) else {
                        continue;
                    };
                    if note_row(ui, entry, true) {
                        clicked = Some(entry.slug.clone());
                    }
                    let members: Vec<&Entry> = self
                        .entries
                        .iter()
                        .filter(|candidate| {
                            candidate.hubs.iter().any(|h| h.eq_ignore_ascii_case(hub))
                        })
                        .collect();
                    ui.indent(("hub", hub.as_str()), |ui| {
                        for member in members {
                            if note_row(ui, member, false) {
                                clicked = Some(member.slug.clone());
                            }
                        }
                    });
                }

                // Notes that no hub reaches, so the vault never hides anything.
                let unlinked: Vec<&Entry> = self
                    .entries
                    .iter()
                    .filter(|entry| !entry.is_hub())
                    .filter(|entry| {
                        !self.entries.iter().any(|hub| {
                            hub.is_hub()
                                && entry.hubs.iter().any(|h| h.eq_ignore_ascii_case(&hub.slug))
                        })
                    })
                    .collect();
                if !unlinked.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new("Unlinked")
                            .color(theme::WARN)
                            .size(11.0),
                    );
                    for entry in unlinked {
                        if note_row(ui, entry, false) {
                            clicked = Some(entry.slug.clone());
                        }
                    }
                }
            });
        clicked
    }

    fn draw_graph(&mut self, ui: &mut egui::Ui, has_index: bool) -> Option<String> {
        let size = Vec2::new(
            ui.available_width().max(240.0),
            ui.available_height().max(220.0),
        );
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let positions = layout(&self.entries, rect);
        let index_pos = rect.center();

        let painter = ui.painter_at(rect);
        let hover = response.hover_pos();

        // Edges first, so nodes sit on top. Membership is solid, references are
        // faint chords, and the index links to every hub.
        for (index, entry) in self.entries.iter().enumerate() {
            for hub in &entry.hubs {
                if let Some(target) = self
                    .entries
                    .iter()
                    .position(|candidate| candidate.slug.eq_ignore_ascii_case(hub))
                {
                    painter.line_segment(
                        [positions[target], positions[index]],
                        Stroke::new(1.0_f32, theme::BORDER),
                    );
                }
            }
        }
        for (index, entry) in self.entries.iter().enumerate() {
            for reference in &entry.refs {
                if let Some(target) = self
                    .entries
                    .iter()
                    .position(|candidate| candidate.slug.eq_ignore_ascii_case(reference))
                {
                    if target != index {
                        painter.line_segment(
                            [positions[index], positions[target]],
                            Stroke::new(1.0_f32, Color32::from_rgb(52, 48, 43)),
                        );
                    }
                }
            }
        }
        if has_index {
            for (index, entry) in self.entries.iter().enumerate() {
                if entry.is_hub() {
                    painter.line_segment(
                        [index_pos, positions[index]],
                        Stroke::new(1.0_f32, Color32::from_rgb(70, 64, 56)),
                    );
                }
            }
        }

        let mut clicked = None;

        // The generated index sits at the centre, linked to the hubs.
        if has_index {
            let near = hover.is_some_and(|pointer| pointer.distance(index_pos) < 11.0);
            let selected = self.selected.as_deref() == Some("index");
            painter.circle_filled(
                index_pos,
                6.5,
                if near || selected {
                    theme::ACCENT
                } else {
                    theme::TEXT
                },
            );
            if near || selected {
                painter.circle_stroke(index_pos, 9.0, Stroke::new(1.0_f32, theme::ACCENT));
            }
            painter.text(
                index_pos + Vec2::new(8.0, -7.0),
                Align2::LEFT_TOP,
                "index",
                FontId::proportional(11.0),
                if near || selected {
                    theme::TEXT
                } else {
                    theme::MUTED
                },
            );
            if near && response.clicked() {
                clicked = Some("index".to_string());
            }
        }

        for (index, entry) in self.entries.iter().enumerate() {
            let position = positions[index];
            let is_hub = entry.is_hub();
            let near = hover.is_some_and(|pointer| pointer.distance(position) < 10.0);
            let selected = self.selected.as_deref() == Some(entry.slug.as_str());
            let radius = if is_hub { 5.5 } else { 3.5 };
            let color = if near || selected {
                theme::ACCENT
            } else if is_hub {
                theme::TEXT
            } else {
                theme::MUTED
            };
            painter.circle_filled(position, radius, color);
            // Only label the hovered or selected node — the graph stays clean and
            // the full note text lives in the preview below.
            if near || selected {
                painter.text(
                    position + Vec2::new(7.0, -6.0),
                    Align2::LEFT_TOP,
                    &entry.title,
                    FontId::proportional(11.0),
                    theme::TEXT,
                );
            }
            if near && response.clicked() {
                clicked = Some(entry.slug.clone());
            }
        }

        if self.selected.is_none() {
            painter.text(
                rect.left_bottom() + Vec2::new(6.0, -6.0),
                Align2::LEFT_BOTTOM,
                "click a node to preview its note",
                FontId::proportional(10.0),
                theme::MUTED,
            );
        }
        clicked
    }

    /// Force a rescan (after the agent wrote a note, or on tab activation).
    pub fn invalidate(&mut self) {
        self.scanned = None;
    }
}

fn note_row(ui: &mut egui::Ui, entry: &Entry, hub: bool) -> bool {
    let mut text = egui::text::LayoutJob::default();
    text.append(
        &entry.title,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(if hub { 12.5 } else { 12.0 }),
            color: theme::TEXT,
            ..Default::default()
        },
    );
    text.append(
        &format!("  {}", entry.description),
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(11.0),
            color: theme::MUTED,
            ..Default::default()
        },
    );
    text.wrap.max_width = ui.available_width();
    ui.add(egui::Label::new(text).sense(Sense::click()))
        .on_hover_text(&entry.slug)
        .clicked()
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
    fn list_view_shows_hubs_members_and_descriptions() {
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
        let texts = render(&mut panel, &project, &app);
        let joined = texts.join("\n");
        assert!(joined.contains("Build"), "{joined}");
        assert!(joined.contains("Stale rlibs"), "{joined}");
        assert!(joined.contains("how it builds"), "{joined}");

        // Switching to the app scope shows its own (empty) state, not the
        // project's notes.
        panel.scope = Scope::App;
        let app_text = render(&mut panel, &project, &app).join("\n");
        assert!(!app_text.contains("Stale rlibs"), "{app_text}");
        assert!(app_text.contains("app vault is empty"), "{app_text}");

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

        let mut panel = MemoryPanel {
            graph: true,
            ..Default::default()
        };
        let texts = render(&mut panel, &project, &app).join("\n");
        assert!(texts.contains("click a node"), "{texts}");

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
}
