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
    path: PathBuf,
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
    dir: Option<PathBuf>,
    scanned: Option<Instant>,
}

impl Default for MemoryPanel {
    fn default() -> Self {
        Self {
            scope: Scope::Project,
            graph: false,
            entries: Vec::new(),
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
            .map(|note| Entry {
                refs: memory::links_in(&note.authored_body()),
                slug: note.slug,
                title: note.title,
                description: note.description,
                hubs: note.hubs,
                path: note.path,
            })
            .collect();
        self.entries.sort_by_key(|entry| entry.title.to_lowercase());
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

    /// Draw the tab. Returns a note path when the user clicks one.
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

        if self.graph {
            self.draw_graph(ui)
        } else {
            self.draw_list(ui)
        }
    }

    fn draw_list(&mut self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let mut open = None;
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
                        open = Some(entry.path.clone());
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
                                open = Some(member.path.clone());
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
                            open = Some(entry.path.clone());
                        }
                    }
                }
            });
        open
    }

    fn draw_graph(&mut self, ui: &mut egui::Ui) -> Option<PathBuf> {
        let size = Vec2::new(
            ui.available_width().max(240.0),
            ui.available_height().max(220.0),
        );
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let positions = layout(&self.entries, rect);

        let painter = ui.painter_at(rect);
        let hover = response.hover_pos();

        // Edges first, so nodes sit on top. Membership is solid, references are
        // faint chords.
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

        let mut clicked = None;
        for (index, entry) in self.entries.iter().enumerate() {
            let position = positions[index];
            let is_hub = entry.is_hub();
            let near = hover.is_some_and(|pointer| pointer.distance(position) < 10.0);
            let radius = if is_hub { 5.5 } else { 3.5 };
            let color = if near {
                theme::ACCENT
            } else if is_hub {
                theme::TEXT
            } else {
                theme::MUTED
            };
            painter.circle_filled(position, radius, color);
            if is_hub || near {
                painter.text(
                    position + Vec2::new(7.0, -6.0),
                    Align2::LEFT_TOP,
                    &entry.title,
                    FontId::proportional(11.0),
                    if near { theme::TEXT } else { theme::MUTED },
                );
            }
            if near && response.clicked() {
                clicked = Some(entry.path.clone());
            }
        }

        if hover.is_none() {
            painter.text(
                rect.left_bottom() + Vec2::new(6.0, -6.0),
                Align2::LEFT_BOTTOM,
                "click a node to open its note",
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
            path: PathBuf::from(format!("{slug}.md")),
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
    fn graph_view_is_reachable_and_shows_hub_labels() {
        let base = std::env::temp_dir().join(format!("rush-memgraph-{}", std::process::id()));
        let project = base.join("project");
        let app = base.join("app");
        let _ = std::fs::remove_dir_all(&base);
        write_note(
            &project,
            "build",
            "---\ntitle: Build\ndescription: root\nhubs: []\n---\n",
        );
        write_note(
            &project,
            "leaf",
            "---\ntitle: Leaf\ndescription: member\nhubs: [build]\n---\n[[build]]\n",
        );

        let mut panel = MemoryPanel {
            graph: true,
            ..Default::default()
        };
        let texts = render(&mut panel, &project, &app).join("\n");
        assert!(texts.contains("Build"), "hubs are labelled: {texts}");
        assert!(texts.contains("click a node"), "{texts}");

        let _ = std::fs::remove_dir_all(&base);
    }
}
