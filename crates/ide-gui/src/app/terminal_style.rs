//! Terminal ANSI palette/color mapping and key sequences for the PTY.

use super::*;

/// The ANSI 16-colour palette, tuned for a dark background.
pub(super) const ANSI_PALETTE: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 49, 49),
    (13, 188, 121),
    (229, 229, 16),
    (36, 114, 200),
    (188, 63, 188),
    (17, 168, 205),
    (229, 229, 229),
    (102, 102, 102),
    (241, 76, 76),
    (35, 209, 139),
    (245, 245, 67),
    (59, 142, 234),
    (214, 112, 214),
    (41, 184, 219),
    (255, 255, 255),
];

pub(super) fn indexed_color(index: u8) -> egui::Color32 {
    if (index as usize) < ANSI_PALETTE.len() {
        let (r, g, b) = ANSI_PALETTE[index as usize];
        return egui::Color32::from_rgb(r, g, b);
    }
    if index < 232 {
        let n = index - 16;
        let scale = |value: u8| -> u8 {
            if value == 0 {
                0
            } else {
                55 + value * 40
            }
        };
        return egui::Color32::from_rgb(scale(n / 36), scale((n % 36) / 6), scale(n % 6));
    }
    let grey = 8 + (index - 232) * 10;
    egui::Color32::from_rgb(grey, grey, grey)
}

pub(super) fn terminal_color(color: ide_terminal::Color, fallback: egui::Color32) -> egui::Color32 {
    match color {
        ide_terminal::Color::Default => fallback,
        ide_terminal::Color::Rgb(r, g, b) => egui::Color32::from_rgb(r, g, b),
        ide_terminal::Color::Indexed(index) => indexed_color(index),
    }
}

pub(super) fn resolve_terminal_style(style: ide_terminal::Style) -> (egui::Color32, egui::Color32) {
    let mut fg = terminal_color(style.fg, theme::TEXT);
    let bg = terminal_color(style.bg, theme::BG);
    if style.bold {
        if let ide_terminal::Color::Indexed(index) = style.fg {
            if index < 8 {
                fg = indexed_color(index + 8);
            }
        }
    }
    if style.inverse {
        let f = if fg == theme::TEXT { theme::BG } else { fg };
        let b = if bg == theme::BG { theme::TEXT } else { bg };
        return (b, f);
    }
    (fg, bg)
}

/// Map an egui key press to the bytes a shell expects.
pub(super) fn key_sequence(key: egui::Key, modifiers: egui::Modifiers) -> Option<Vec<u8>> {
    use egui::Key;

    if modifiers.ctrl && !modifiers.alt {
        // Ctrl+V/Ctrl+Shift+V are handled by `Event::Paste`; leave them alone.
        if matches!(key, Key::V | Key::X) {
            return None;
        }
        let control = match key {
            Key::A => 0x01,
            Key::B => 0x02,
            Key::C => 0x03,
            Key::D => 0x04,
            Key::E => 0x05,
            Key::F => 0x06,
            Key::G => 0x07,
            Key::H => 0x08,
            Key::I => 0x09,
            Key::J => 0x0a,
            Key::K => 0x0b,
            Key::L => 0x0c,
            Key::M => 0x0d,
            Key::N => 0x0e,
            Key::O => 0x0f,
            Key::P => 0x10,
            Key::Q => 0x11,
            Key::R => 0x12,
            Key::S => 0x13,
            Key::T => 0x14,
            Key::U => 0x15,
            Key::W => 0x17,
            Key::Y => 0x19,
            Key::Z => 0x1a,
            _ => return None,
        };
        return Some(vec![control]);
    }

    let sequence: &[u8] = match key {
        Key::Enter => b"\r",
        Key::Backspace => b"\x7f",
        Key::Tab if modifiers.shift => b"\x1b[Z",
        Key::Tab => b"\t",
        Key::Escape => b"\x1b",
        Key::ArrowUp => b"\x1b[A",
        Key::ArrowDown => b"\x1b[B",
        Key::ArrowRight => b"\x1b[C",
        Key::ArrowLeft => b"\x1b[D",
        Key::Home => b"\x1b[H",
        Key::End => b"\x1b[F",
        Key::PageUp => b"\x1b[5~",
        Key::PageDown => b"\x1b[6~",
        Key::Delete => b"\x1b[3~",
        Key::Insert => b"\x1b[2~",
        _ => return None,
    };
    Some(sequence.to_vec())
}
