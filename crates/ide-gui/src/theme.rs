//! Visual design system: palette, typography, spacing and widget styling.
//!
//! A warm, near-black dark theme (Claude-flavoured) with a single terracotta
//! accent. Change a value here and the whole app follows.

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Shadow, Stroke, TextStyle, Visuals,
};

// ---------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------

/// Editor / deepest background.
pub const BG: Color32 = Color32::from_rgb(27, 26, 25);
/// Side panels.
pub const PANEL: Color32 = Color32::from_rgb(31, 30, 28);
/// Raised surfaces (inputs, inactive widgets).
pub const PANEL_ALT: Color32 = Color32::from_rgb(38, 37, 34);
/// Cards, active tabs, hovered rows.
pub const ELEVATED: Color32 = Color32::from_rgb(46, 44, 41);
/// Hairline borders.
pub const BORDER: Color32 = Color32::from_rgb(58, 56, 51);

pub const TEXT: Color32 = Color32::from_rgb(237, 234, 230);
pub const MUTED: Color32 = Color32::from_rgb(166, 160, 152);

/// Primary accent (terracotta).
pub const ACCENT: Color32 = Color32::from_rgb(217, 119, 87);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(74, 44, 31);

pub const WARN: Color32 = Color32::from_rgb(232, 181, 103);
pub const DANGER: Color32 = Color32::from_rgb(224, 113, 95);
pub const INFO: Color32 = Color32::from_rgb(127, 168, 217);

/// Backdrop dimmed behind modal dialogs.
pub const SCRIM: Color32 = Color32::from_black_alpha(130);

/// A milder dim behind dropdown menus and popovers.
pub const SCRIM_MILD: Color32 = Color32::from_black_alpha(70);

// ---------------------------------------------------------------------------
// Syntax
// ---------------------------------------------------------------------------

pub const SYN_COMMENT: Color32 = Color32::from_rgb(122, 116, 108);
pub const SYN_STRING: Color32 = Color32::from_rgb(176, 201, 143);
pub const SYN_KEYWORD: Color32 = Color32::from_rgb(200, 150, 222);
pub const SYN_NUMBER: Color32 = Color32::from_rgb(224, 166, 116);
pub const SYN_TYPE: Color32 = Color32::from_rgb(130, 197, 214);
pub const SYN_KEY: Color32 = Color32::from_rgb(150, 180, 232);
pub const SYN_HEADING: Color32 = Color32::from_rgb(240, 205, 140);

/// Font family name for the serif used by the welcome heading.
pub const SERIF: &str = "rush-serif";

/// A serif [`FontId`] (falls back to the default proportional font).
pub fn serif(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SERIF.into()))
}

// ---------------------------------------------------------------------------
// Shared frames
// ---------------------------------------------------------------------------

/// A bordered card used for chat turns and panels.
pub fn card(fill: Color32) -> egui::Frame {
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
}

/// A small rounded pill (chips, hints).
pub fn pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).color(fg).size(11.0));
        });
}

/// A primary (accent-filled) button, sized consistently everywhere.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(BG).strong().size(12.5))
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(8))
            .min_size(egui::vec2(0.0, 28.0)),
    )
}

/// A secondary button (raised, bordered).
pub fn ghost_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(TEXT).size(12.5))
            .fill(PANEL_ALT)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(8))
            .min_size(egui::vec2(0.0, 28.0)),
    )
}

/// The frame for a centered modal dialog.
pub fn dialog_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(ELEVATED)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(12))
        .shadow(Shadow {
            offset: [0, 22],
            blur: 54,
            spread: 0,
            color: Color32::from_black_alpha(190),
        })
        .inner_margin(Margin::same(16))
}

/// A section heading inside a panel.
pub fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text.to_uppercase())
            .color(MUTED)
            .size(10.0)
            .strong(),
    );
}

// ---------------------------------------------------------------------------
// Apply
// ---------------------------------------------------------------------------

/// Apply the base theme once at startup (fonts + default visual preferences).
pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    apply_prefs(ctx, false, 1.0);
}

/// (Re)apply the visual style for the current accessibility preferences.
/// Fonts are assumed already installed (see [`apply`]); safe to call whenever
/// the user changes Appearance settings.
///
/// `high_contrast` switches to pure-black surfaces, near-white text, brighter
/// borders and thicker interactive strokes. `text_scale` zooms the whole UI.
pub fn apply_prefs(ctx: &egui::Context, high_contrast: bool, text_scale: f32) {
    let (bg, panel, panel_alt, elevated, border, text, selection_bg, stroke_w) = if high_contrast {
        (
            Color32::from_rgb(0, 0, 0),
            Color32::from_rgb(8, 8, 8),
            Color32::from_rgb(18, 18, 18),
            Color32::from_rgb(30, 30, 30),
            Color32::from_rgb(158, 158, 158),
            Color32::from_rgb(255, 255, 255),
            Color32::from_rgb(120, 62, 40),
            1.6_f32,
        )
    } else {
        (
            BG, PANEL, PANEL_ALT, ELEVATED, BORDER, TEXT, ACCENT_DIM, 1.0_f32,
        )
    };

    let mut visuals = Visuals::dark();

    visuals.panel_fill = panel;
    visuals.window_fill = elevated;
    visuals.extreme_bg_color = bg;
    visuals.faint_bg_color = panel_alt;
    visuals.override_text_color = Some(text);
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = selection_bg;
    visuals.selection.stroke = Stroke::new(stroke_w, ACCENT);

    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(9);
    visuals.window_stroke = Stroke::new(stroke_w, border);
    visuals.window_shadow = Shadow {
        offset: [0, 18],
        blur: 48,
        spread: 0,
        color: Color32::from_black_alpha(180),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(160),
    };

    visuals.widgets.noninteractive.bg_fill = panel;
    visuals.widgets.noninteractive.weak_bg_fill = panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(stroke_w, border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(stroke_w, text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = panel_alt;
    visuals.widgets.inactive.weak_bg_fill = panel_alt;
    visuals.widgets.inactive.bg_stroke = Stroke::new(stroke_w, border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(stroke_w, text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = elevated;
    visuals.widgets.hovered.weak_bg_fill = elevated;
    visuals.widgets.hovered.bg_stroke = Stroke::new(stroke_w, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(stroke_w, text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = selection_bg;
    visuals.widgets.active.weak_bg_fill = selection_bg;
    visuals.widgets.active.bg_stroke = Stroke::new(stroke_w, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(stroke_w, text);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    // Uniform gaps horizontally and vertically so nothing looks randomly spaced.
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    // Text is not selectable by default — clicking/dragging a button must never
    // start a text selection. The agent conversation re-enables it locally.
    style.interaction.selectable_labels = false;
    style.spacing.button_padding = egui::vec2(11.0, 6.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.menu_margin = Margin::same(7);
    style.spacing.indent = 16.0;
    style.spacing.interact_size.y = 24.0;
    style.spacing.scroll.floating = false;
    style.spacing.scroll.foreground_color = false;
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.handle_min_length = 24.0;
    style.spacing.scroll.bar_inner_margin = 4.0;
    style.spacing.scroll.bar_outer_margin = 3.0;
    style.animation_time = 0.12;

    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(19.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(13.0));

    ctx.set_style(style);

    // Text/UI scaling: zoom the whole UI (fonts and layout together).
    ctx.set_zoom_factor(text_scale.clamp(0.8, 2.0));
}

/// Load system UI, monospace and serif fonts, keeping egui's bundled fonts as
/// fallbacks so emoji and rare glyphs still render.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    // Drop egui's bundled emoji faces (several MB of face data + atlas). The
    // §3 idle-memory budget is tight; the odd emoji now falls back to the UI face.
    for name in ["NotoEmoji-Regular", "emoji-icon-font"] {
        fonts.font_data.remove(name);
    }
    for family in fonts.families.values_mut() {
        family.retain(|name| name != "NotoEmoji-Regular" && name != "emoji-icon-font");
    }

    if let Some(bytes) = read_first(&[
        // Prefer the newer variable face on Windows 11; it renders cleaner at
        // UI sizes than the legacy Segoe UI.
        "C:/Windows/Fonts/SegUIVar.ttf",
        "C:/Windows/Fonts/segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]) {
        fonts.font_data.insert(
            "rush-ui".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "rush-ui".to_owned());
    }

    if let Some(bytes) = read_first(&[
        "C:/Windows/Fonts/CascadiaMono.ttf",
        "C:/Windows/Fonts/CascadiaCode.ttf",
        "C:/Windows/Fonts/consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ]) {
        fonts.font_data.insert(
            "rush-mono".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "rush-mono".to_owned());
    }

    if let Some(bytes) = read_first(&[
        "C:/Windows/Fonts/georgia.ttf",
        "C:/Windows/Fonts/constan.ttf",
        "C:/Windows/Fonts/times.ttf",
        "/System/Library/Fonts/Supplemental/Georgia.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
    ]) {
        fonts.font_data.insert(
            "rush-serif".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Name(SERIF.into()))
            .or_default()
            .insert(0, "rush-serif".to_owned());
    }

    ctx.set_fonts(fonts);
}

fn read_first(paths: &[&str]) -> Option<Vec<u8>> {
    for path in paths {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(bytes);
        }
    }
    None
}
