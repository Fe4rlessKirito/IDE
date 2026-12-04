//! Custom vector icons drawn with the painter.
//!
//! No icon font and no Unicode glyphs: every icon is a handful of lines and
//! shapes scaled to the request size, so it always renders crisply and never
//! falls back to a box.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};

/// The one glyph size every icon is drawn at, so nothing ever looks off-size.
pub const GLYPH: f32 = 22.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Chat,
    Plus,
    ArrowUp,
    Stop,
    Close,
    Refresh,
    Folder,
    File,
    Check,
    List,
    Sliders,
    Play,
    Terminal,
    Branch,
    Dot,
    Home,
    Search,
    ChevronDown,
    ChevronRight,
    Gear,
    Grid,
    Edit,
    Help,
    Alert,
    Minimize,
    Maximize,
    Restore,
}

/// Paint an icon centred at `center`, sized to a `size` x `size` box.
pub fn paint(painter: &Painter, center: Pos2, size: f32, color: Color32, icon: Icon) {
    let h = size / 2.0;
    let width = (size * 0.095).clamp(1.4, 2.6);
    let stroke = Stroke::new(width, color);
    let at = |x: f32, y: f32| Pos2::new(center.x + x * h, center.y + y * h);
    let line = |a: Pos2, b: Pos2| {
        painter.line_segment([a, b], stroke);
        // Round caps so segments meet without notches.
        painter.circle_filled(a, width * 0.5, color);
        painter.circle_filled(b, width * 0.5, color);
    };
    let poly = |points: &[Pos2]| {
        for pair in points.windows(2) {
            painter.line_segment([pair[0], pair[1]], stroke);
        }
        // Round joins at every vertex for a softer, more finished look.
        for point in points {
            painter.circle_filled(*point, width * 0.5, color);
        }
    };

    match icon {
        Icon::Chat => {
            painter.rect_stroke(
                Rect::from_min_max(at(-0.46, -0.42), at(0.46, 0.22)),
                CornerRadius::same(4),
                stroke,
                egui::StrokeKind::Inside,
            );
            poly(&[at(-0.2, 0.22), at(-0.2, 0.46), at(0.06, 0.22)]);
        }
        Icon::Plus => {
            line(at(-0.45, 0.0), at(0.45, 0.0));
            line(at(0.0, -0.45), at(0.0, 0.45));
        }
        Icon::ArrowUp => {
            line(at(0.0, 0.46), at(0.0, -0.34));
            poly(&[at(-0.38, 0.02), at(0.0, -0.42), at(0.38, 0.02)]);
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_center_size(center, Vec2::splat(size * 0.5)),
                CornerRadius::same(2),
                color,
            );
        }
        Icon::Close => {
            line(at(-0.36, -0.36), at(0.36, 0.36));
            line(at(0.36, -0.36), at(-0.36, 0.36));
        }
        Icon::Refresh => {
            // Three-quarter arc plus an arrow head.
            let mut previous = None;
            for step in 0..=12 {
                let t = step as f32 / 12.0;
                let angle = -1.2 + t * std::f32::consts::TAU * 0.8;
                let (sin, cos) = angle.sin_cos();
                let point = at(cos * 0.42, sin * 0.42);
                if let Some(prev) = previous {
                    painter.line_segment([prev, point], stroke);
                }
                previous = Some(point);
            }
            poly(&[at(0.02, -0.62), at(0.34, -0.4), at(0.02, -0.18)]);
        }
        Icon::Folder => poly(&[
            at(-0.5, 0.34),
            at(-0.5, -0.2),
            at(-0.18, -0.2),
            at(-0.02, -0.38),
            at(0.5, -0.38),
            at(0.5, 0.34),
            at(-0.5, 0.34),
        ]),
        Icon::File => {
            poly(&[
                at(-0.36, -0.5),
                at(0.12, -0.5),
                at(0.42, -0.2),
                at(0.42, 0.5),
                at(-0.36, 0.5),
                at(-0.36, -0.5),
            ]);
            poly(&[at(0.12, -0.5), at(0.12, -0.2), at(0.42, -0.2)]);
        }
        Icon::Check => poly(&[at(-0.42, 0.02), at(-0.12, 0.32), at(0.46, -0.34)]),
        Icon::List => {
            for y in [-0.34, 0.0, 0.34] {
                line(at(-0.34, y), at(0.46, y));
                painter.circle_filled(at(-0.44, y), width * 0.9, color);
            }
        }
        Icon::Sliders => {
            line(at(-0.5, -0.24), at(0.5, -0.24));
            line(at(-0.5, 0.24), at(0.5, 0.24));
            painter.circle_filled(at(-0.08, -0.24), width * 1.7, color);
            painter.circle_filled(at(0.16, 0.24), width * 1.7, color);
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![at(-0.28, -0.5), at(0.5, 0.0), at(-0.28, 0.5)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Terminal => {
            painter.rect_stroke(
                Rect::from_min_max(at(-0.5, -0.4), at(0.5, 0.4)),
                CornerRadius::same(3),
                stroke,
                egui::StrokeKind::Inside,
            );
            poly(&[at(-0.26, -0.16), at(-0.06, 0.02), at(-0.26, 0.2)]);
            line(at(0.06, 0.2), at(0.28, 0.2));
        }
        Icon::Branch => {
            let r = h * 0.2;
            painter.circle_stroke(at(-0.34, 0.4), r, stroke);
            painter.circle_stroke(at(-0.34, -0.4), r, stroke);
            painter.circle_stroke(at(0.38, -0.4), r, stroke);
            line(at(-0.34, 0.2), at(-0.34, -0.2));
            poly(&[at(-0.2, -0.4), at(0.38, -0.4)]);
        }
        Icon::Dot => {
            painter.circle_filled(center, size * 0.22, color);
        }
        Icon::Home => {
            poly(&[at(-0.5, 0.02), at(0.0, -0.44), at(0.5, 0.02)]);
            poly(&[
                at(-0.36, -0.04),
                at(-0.36, 0.46),
                at(0.36, 0.46),
                at(0.36, -0.04),
            ]);
            poly(&[
                at(-0.12, 0.46),
                at(-0.12, 0.16),
                at(0.12, 0.16),
                at(0.12, 0.46),
            ]);
        }
        Icon::Search => {
            painter.circle_stroke(at(-0.1, -0.1), h * 0.34, stroke);
            line(at(0.14, 0.14), at(0.44, 0.44));
        }
        Icon::ChevronDown => poly(&[at(-0.34, -0.14), at(0.0, 0.18), at(0.34, -0.14)]),
        Icon::ChevronRight => poly(&[at(-0.14, -0.34), at(0.18, 0.0), at(-0.14, 0.34)]),
        Icon::Gear => {
            painter.circle_stroke(center, h * 0.28, stroke);
            for step in 0..8 {
                let angle = (step as f32) * std::f32::consts::TAU / 8.0;
                let (sin, cos) = angle.sin_cos();
                line(at(cos * 0.42, sin * 0.42), at(cos * 0.58, sin * 0.58));
            }
        }
        Icon::Grid => {
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let center = at(x * 0.24, y * 0.24);
                painter.rect_filled(
                    Rect::from_center_size(center, Vec2::splat(h * 0.34)),
                    CornerRadius::same(1),
                    color,
                );
            }
        }
        Icon::Edit => {
            poly(&[
                at(-0.44, -0.44),
                at(0.02, -0.44),
                at(0.02, 0.44),
                at(-0.44, 0.44),
                at(-0.44, -0.44),
            ]);
            line(at(0.16, 0.24), at(0.44, -0.04));
            poly(&[at(0.1, 0.3), at(0.22, 0.12), at(0.28, 0.34)]);
        }
        Icon::Help => {
            painter.circle_stroke(center, h * 0.46, stroke);
            poly(&[
                at(-0.14, -0.14),
                at(0.0, -0.28),
                at(0.15, -0.14),
                at(0.0, 0.02),
                at(0.0, 0.1),
            ]);
            painter.circle_filled(at(0.0, 0.3), width * 0.95, color);
        }
        Icon::Alert => {
            // Triangle with an exclamation mark.
            poly(&[
                at(0.0, -0.46),
                at(0.5, 0.42),
                at(-0.5, 0.42),
                at(0.0, -0.46),
            ]);
            line(at(0.0, -0.1), at(0.0, 0.16));
            painter.circle_filled(at(0.0, 0.3), width * 0.95, color);
        }
        Icon::Minimize => {
            line(at(-0.42, 0.28), at(0.42, 0.28));
        }
        Icon::Maximize => {
            painter.rect_stroke(
                Rect::from_min_max(at(-0.36, -0.36), at(0.36, 0.36)),
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Restore => {
            painter.rect_stroke(
                Rect::from_min_max(at(-0.12, -0.4), at(0.4, 0.12)),
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(at(-0.4, -0.12), at(0.12, 0.4)),
                CornerRadius::same(1),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// Allocate a square and paint an icon into it, always at [`GLYPH`] size.
pub fn icon(ui: &mut egui::Ui, icon: Icon, _size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(GLYPH), egui::Sense::hover());
    paint(ui.painter(), rect.center(), GLYPH, color, icon);
}

/// A clickable icon with a hover background, always at [`GLYPH`] size.
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    let color = if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    if response.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            ui.visuals().widgets.hovered.bg_fill,
        );
    }
    paint(ui.painter(), rect.center(), GLYPH, color, icon);
    response
}

#[cfg(test)]
mod tests {
    use super::Icon;

    #[test]
    fn icon_enum_is_copy() {
        let a = Icon::Chat;
        let b = a;
        assert_eq!(a, b);
    }
}
