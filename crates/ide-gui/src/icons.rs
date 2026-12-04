//! Custom vector icons drawn with the painter.
//!
//! No icon font and no Unicode glyphs: every icon is a handful of lines and
//! shapes laid out on a 24x24 grid and scaled to the request size, so it always
//! renders crisply, stays consistent, and never falls back to a box. The grid,
//! the 2px stroke and the round caps/joins follow the same convention popular
//! icon sets (Lucide, Feather, Heroicons) use.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};
use std::f32::consts::{FRAC_PI_2, TAU};

/// The one glyph size every icon is drawn at, so nothing ever looks off-size.
pub const GLYPH: f32 = 18.0;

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

impl Icon {
    /// Every icon, for the gallery and completeness checks.
    pub const ALL: [Icon; 27] = [
        Icon::Chat,
        Icon::Plus,
        Icon::ArrowUp,
        Icon::Stop,
        Icon::Close,
        Icon::Refresh,
        Icon::Folder,
        Icon::File,
        Icon::Check,
        Icon::List,
        Icon::Sliders,
        Icon::Play,
        Icon::Terminal,
        Icon::Branch,
        Icon::Dot,
        Icon::Home,
        Icon::Search,
        Icon::ChevronDown,
        Icon::ChevronRight,
        Icon::Gear,
        Icon::Grid,
        Icon::Edit,
        Icon::Help,
        Icon::Alert,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Restore,
    ];

    /// A short human name, used by the icon gallery.
    pub fn name(self) -> &'static str {
        match self {
            Icon::Chat => "chat",
            Icon::Plus => "plus",
            Icon::ArrowUp => "arrow-up",
            Icon::Stop => "stop",
            Icon::Close => "close",
            Icon::Refresh => "refresh",
            Icon::Folder => "folder",
            Icon::File => "file",
            Icon::Check => "check",
            Icon::List => "list",
            Icon::Sliders => "sliders",
            Icon::Play => "play",
            Icon::Terminal => "terminal",
            Icon::Branch => "branch",
            Icon::Dot => "dot",
            Icon::Home => "home",
            Icon::Search => "search",
            Icon::ChevronDown => "chevron-down",
            Icon::ChevronRight => "chevron-right",
            Icon::Gear => "gear",
            Icon::Grid => "grid",
            Icon::Edit => "edit",
            Icon::Help => "help",
            Icon::Alert => "alert",
            Icon::Minimize => "minimize",
            Icon::Maximize => "maximize",
            Icon::Restore => "restore",
        }
    }
}

/// Paint an icon centred at `center`, sized to a `size` x `size` box.
///
/// The geometry below is authored in a 24x24 space (as in an SVG viewBox) and
/// scaled here, so the same numbers stay legible at every size.
pub fn paint(painter: &Painter, center: Pos2, size: f32, color: Color32, icon: Icon) {
    let s = size / 24.0;
    // A 2px stroke on the 24 grid, never so thin it ghosts or so thick it fills.
    let width = (2.0 * s).clamp(1.2, 3.2);
    let stroke = Stroke::new(width, color);
    let at = |x: f32, y: f32| Pos2::new(center.x + (x - 12.0) * s, center.y + (y - 12.0) * s);
    // Round caps/joins so segments meet without notches.
    let cap = |p: Pos2| painter.circle_filled(p, width * 0.5, color);
    let line = |a: Pos2, b: Pos2| {
        painter.line_segment([a, b], stroke);
        cap(a);
        cap(b);
    };
    let poly = |points: &[Pos2]| {
        for pair in points.windows(2) {
            painter.line_segment([pair[0], pair[1]], stroke);
        }
        for point in points {
            cap(*point);
        }
    };
    let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32| {
        let steps = 18;
        let mut previous: Option<Pos2> = None;
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            let angle = a0 + (a1 - a0) * t;
            let point = at(cx + r * angle.cos(), cy + r * angle.sin());
            if let Some(prev) = previous {
                painter.line_segment([prev, point], stroke);
            }
            previous = Some(point);
        }
    };
    let round = (2.5 * s).round().clamp(0.0, 8.0) as u8;

    match icon {
        Icon::Chat => poly(&[
            at(4.0, 4.5),
            at(20.0, 4.5),
            at(20.0, 15.0),
            at(8.5, 15.0),
            at(4.0, 19.5),
            at(4.0, 4.5),
        ]),
        Icon::Plus => {
            line(at(12.0, 4.5), at(12.0, 19.5));
            line(at(4.5, 12.0), at(19.5, 12.0));
        }
        Icon::ArrowUp => {
            line(at(12.0, 19.5), at(12.0, 5.0));
            poly(&[at(5.5, 11.5), at(12.0, 5.0), at(18.5, 11.5)]);
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_min_max(at(6.0, 6.0), at(18.0, 18.0)),
                CornerRadius::same(round),
                color,
            );
        }
        Icon::Close => {
            line(at(6.0, 6.0), at(18.0, 18.0));
            line(at(18.0, 6.0), at(6.0, 18.0));
        }
        Icon::Refresh => {
            // Circle with a gap at the top and a filled head at the gap.
            let r = 7.5;
            let (a0, a1) = (-0.6_f32, 4.5_f32);
            arc(12.0, 12.0, r, a0, a1);
            let (ex, ey) = (12.0 + r * a1.cos(), 12.0 + r * a1.sin());
            let (tx, ty) = (-a1.sin(), a1.cos());
            let (nx, ny) = (a1.cos(), a1.sin());
            painter.add(Shape::convex_polygon(
                vec![
                    at(ex + tx * 4.2, ey + ty * 4.2),
                    at(ex + nx * 2.6, ey + ny * 2.6),
                    at(ex - nx * 2.6, ey - ny * 2.6),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Folder => poly(&[
            at(3.0, 19.0),
            at(3.0, 5.5),
            at(10.0, 5.5),
            at(12.0, 8.0),
            at(21.0, 8.0),
            at(21.0, 19.0),
            at(3.0, 19.0),
        ]),
        Icon::File => {
            poly(&[
                at(6.0, 3.0),
                at(14.0, 3.0),
                at(19.0, 8.0),
                at(19.0, 21.0),
                at(6.0, 21.0),
                at(6.0, 3.0),
            ]);
            poly(&[at(14.0, 3.0), at(14.0, 8.0), at(19.0, 8.0)]);
        }
        Icon::Check => poly(&[at(5.0, 12.5), at(10.0, 17.5), at(19.0, 6.5)]),
        Icon::List => {
            for y in [6.5, 12.0, 17.5] {
                line(at(9.5, y), at(20.0, y));
                painter.circle_filled(at(5.0, y), width * 0.8, color);
            }
        }
        Icon::Sliders => {
            // Faders: two tracks, each with a knob.
            line(at(3.0, 8.0), at(21.0, 8.0));
            line(at(3.0, 16.0), at(21.0, 16.0));
            painter.circle_filled(at(15.0, 8.0), 2.9 * s, color);
            painter.circle_filled(at(9.0, 16.0), 2.9 * s, color);
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![at(8.0, 4.5), at(19.0, 12.0), at(8.0, 19.5)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Terminal => {
            painter.rect_stroke(
                Rect::from_min_max(at(3.0, 4.0), at(21.0, 20.0)),
                CornerRadius::same(round),
                stroke,
                egui::StrokeKind::Inside,
            );
            poly(&[at(7.0, 9.0), at(10.0, 12.0), at(7.0, 15.0)]);
            line(at(12.5, 15.0), at(16.5, 15.0));
        }
        Icon::Branch => {
            painter.circle_stroke(at(6.0, 6.0), 3.0 * s, stroke);
            painter.circle_stroke(at(6.0, 18.0), 3.0 * s, stroke);
            painter.circle_stroke(at(18.0, 6.0), 3.0 * s, stroke);
            line(at(6.0, 9.0), at(6.0, 15.0));
            arc(9.0, 9.0, 9.0, 0.0, FRAC_PI_2);
        }
        Icon::Dot => {
            painter.circle_filled(center, size * 0.16, color);
        }
        Icon::Home => {
            poly(&[at(3.0, 11.0), at(12.0, 3.5), at(21.0, 11.0)]);
            poly(&[at(5.5, 9.5), at(5.5, 20.5), at(18.5, 20.5), at(18.5, 9.5)]);
            poly(&[at(9.5, 20.5), at(9.5, 14.5), at(14.5, 14.5), at(14.5, 20.5)]);
        }
        Icon::Search => {
            painter.circle_stroke(at(10.5, 10.5), 6.2 * s, stroke);
            line(at(15.0, 15.0), at(20.5, 20.5));
        }
        Icon::ChevronDown => poly(&[at(6.0, 9.5), at(12.0, 15.5), at(18.0, 9.5)]),
        Icon::ChevronRight => poly(&[at(9.5, 6.0), at(15.5, 12.0), at(9.5, 18.0)]),
        Icon::Gear => {
            // A cog: outer ring, hub, and eight teeth.
            let ring = 5.6;
            painter.circle_stroke(center, ring * s, stroke);
            painter.circle_stroke(center, 2.3 * s, stroke);
            for step in 0..8 {
                let angle = (step as f32) * TAU / 8.0;
                let (sin, cos) = angle.sin_cos();
                line(
                    at(12.0 + cos * (ring - 0.8), 12.0 + sin * (ring - 0.8)),
                    at(12.0 + cos * (ring + 1.9), 12.0 + sin * (ring + 1.9)),
                );
            }
        }
        Icon::Grid => {
            for (x, y) in [(5.0, 5.0), (14.0, 5.0), (5.0, 14.0), (14.0, 14.0)] {
                painter.rect_filled(
                    Rect::from_min_size(at(x, y), Vec2::splat(5.0 * s)),
                    CornerRadius::same(round.min(2)),
                    color,
                );
            }
        }
        Icon::Edit => {
            // Pencil.
            poly(&[
                at(4.0, 20.0),
                at(4.6, 16.0),
                at(16.0, 4.6),
                at(19.4, 8.0),
                at(8.0, 19.4),
                at(4.0, 20.0),
            ]);
            line(at(14.6, 6.0), at(18.0, 9.4));
        }
        Icon::Help => {
            painter.circle_stroke(center, 8.5 * s, stroke);
            poly(&[
                at(9.5, 9.5),
                at(12.0, 7.0),
                at(14.5, 9.5),
                at(12.0, 12.0),
                at(12.0, 13.0),
            ]);
            painter.circle_filled(at(12.0, 16.5), width * 0.85, color);
        }
        Icon::Alert => {
            poly(&[at(12.0, 3.5), at(21.0, 20.0), at(3.0, 20.0), at(12.0, 3.5)]);
            line(at(12.0, 9.5), at(12.0, 14.0));
            painter.circle_filled(at(12.0, 17.0), width * 0.85, color);
        }
        Icon::Minimize => {
            line(at(6.0, 12.0), at(18.0, 12.0));
        }
        Icon::Maximize => {
            painter.rect_stroke(
                Rect::from_min_max(at(4.5, 4.5), at(19.5, 19.5)),
                CornerRadius::same(round),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Restore => {
            painter.rect_stroke(
                Rect::from_min_max(at(8.0, 8.0), at(21.0, 21.0)),
                CornerRadius::same(round),
                stroke,
                egui::StrokeKind::Inside,
            );
            poly(&[at(16.0, 4.0), at(4.0, 4.0), at(4.0, 16.0)]);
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
