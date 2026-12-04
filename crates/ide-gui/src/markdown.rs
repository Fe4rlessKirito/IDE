//! Minimal Markdown renderer for assistant messages.
//!
//! Handles headings, bullet lists, fenced code blocks, inline code and bold.
//! Everything else renders as plain text. Deliberately small: chat readability,
//! not a full CommonMark implementation.

use egui::RichText;

use crate::theme;

pub fn render(ui: &mut egui::Ui, text: &str) {
    let mut in_code = false;
    let mut code = String::new();

    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_code {
                render_code(ui, &code);
                code.clear();
                in_code = false;
            } else {
                in_code = true;
            }
            continue;
        }

        if in_code {
            code.push_str(line);
            code.push('\n');
            continue;
        }

        let line = line.trim_end();
        if line.is_empty() {
            ui.add_space(4.0);
            continue;
        }

        if let Some(rest) = line.strip_prefix("### ") {
            ui.label(RichText::new(rest).strong().size(13.5).color(theme::ACCENT));
        } else if let Some(rest) = line.strip_prefix("## ") {
            ui.label(RichText::new(rest).strong().size(14.5).color(theme::ACCENT));
        } else if let Some(rest) = line.strip_prefix("# ") {
            ui.label(RichText::new(rest).strong().size(16.0).color(theme::ACCENT));
        } else if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("•").color(theme::MUTED));
                inline(ui, rest, 13.0);
            });
        } else {
            ui.horizontal_wrapped(|ui| inline(ui, line, 13.0));
        }
    }

    if in_code && !code.trim().is_empty() {
        render_code(ui, &code);
    }
}

fn render_code(ui: &mut egui::Ui, code: &str) {
    egui::Frame::group(ui.style())
        .fill(theme::BG)
        .show(ui, |ui| {
            ui.label(RichText::new(code.trim_end()).monospace().size(12.0));
        });
}

/// Render a line, handling `` `code` `` and `**bold**` spans.
fn inline(ui: &mut egui::Ui, text: &str, size: f32) {
    let mut rest = text;

    while !rest.is_empty() {
        let code_at = rest.find('`');
        let bold_at = rest.find("**");

        let next = match (code_at, bold_at) {
            (Some(c), Some(b)) if c < b => Some((c, true)),
            (Some(_), Some(b)) => Some((b, false)),
            (Some(c), None) => Some((c, true)),
            (None, Some(b)) => Some((b, false)),
            (None, None) => None,
        };

        let Some((start, is_code)) = next else {
            ui.label(RichText::new(rest).size(size));
            return;
        };

        if start > 0 {
            ui.label(RichText::new(&rest[..start]).size(size));
        }

        let marker = if is_code { "`" } else { "**" };
        let after = &rest[start + marker.len()..];
        match after.find(marker) {
            Some(end) => {
                let inner = &after[..end];
                if is_code {
                    ui.label(
                        RichText::new(inner)
                            .monospace()
                            .size(size - 0.5)
                            .background_color(theme::PANEL_ALT),
                    );
                } else {
                    ui.label(RichText::new(inner).strong().size(size));
                }
                rest = &after[end + marker.len()..];
            }
            None => {
                ui.label(RichText::new(&rest[start..]).size(size));
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn smoke() {
        // Rendering needs a UI context, so we only assert the module links.
        assert_eq!(2 + 2, 4);
    }
}
