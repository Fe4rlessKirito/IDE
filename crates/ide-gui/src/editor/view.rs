//! Editor rendering/input widget (`show`) and caret/selection painting.

use super::*;

pub struct EditorOut {
    pub changed: bool,
    pub cursor: (usize, usize),
    pub scroll_y: f32,
    pub content_height: f32,
    pub viewport_height: f32,
    /// The editor widget's egui id (the app skips its accessibility focus ring).
    pub focus_id: egui::Id,
}

/// Draw and drive the editor. Fills the available space and owns its scrolling.
pub fn show(
    ui: &mut egui::Ui,
    text: &mut TextBuffer,
    language: Language,
    state: &mut EditorState,
    error_lines: &HashSet<usize>,
    warn_lines: &HashSet<usize>,
    matches: &[(usize, usize)],
) -> EditorOut {
    let len = text.len_chars();
    state.ensure(len);

    let viewport = ui.available_size();
    let (outer, response) = ui.allocate_exact_size(viewport, Sense::click_and_drag());
    let gutter = 52.0;
    let pad = 10.0;

    if response.clicked() || response.drag_started() {
        ui.memory_mut(|memory| memory.request_focus(response.id));
    }

    let mut changed = false;
    if response.has_focus() {
        let events = ui.input(|i| i.events.clone());
        for event in events {
            match event {
                egui::Event::Text(typed) => {
                    match (matching_close(&typed), state.has_any_selection()) {
                        (Some(close), false) => {
                            state.insert(text, &format!("{typed}{close}"));
                            // Leave the caret between the pair.
                            state.move_all(text, Motion::Left, false);
                        }
                        _ => state.insert(text, &typed),
                    }
                    changed = true;
                }
                egui::Event::Ime(egui::ImeEvent::Commit(committed)) => {
                    state.insert(text, &committed);
                    changed = true;
                }
                egui::Event::Paste(pasted) => {
                    state.insert(text, &pasted);
                    changed = true;
                }
                egui::Event::Copy => {
                    let selected = state.selected_text(text);
                    if !selected.is_empty() {
                        ui.ctx().copy_text(selected);
                    }
                }
                egui::Event::Cut => {
                    let selected = state.selected_text(text);
                    if !selected.is_empty() {
                        ui.ctx().copy_text(selected);
                        state.delete_selections(text);
                        changed = true;
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let shift = modifiers.shift;
                    let ctrl = modifiers.ctrl;
                    match key {
                        egui::Key::Backspace => {
                            state.backspace(text);
                            changed = true;
                        }
                        egui::Key::Delete => {
                            state.delete(text);
                            changed = true;
                        }
                        egui::Key::Enter => {
                            let indent = auto_indent(text, state.primary_head());
                            state.insert(text, &format!("\n{indent}"));
                            changed = true;
                        }
                        egui::Key::Tab => {
                            state.insert(text, "    ");
                            changed = true;
                        }
                        egui::Key::ArrowLeft => state.move_all(
                            text,
                            if ctrl { Motion::WordLeft } else { Motion::Left },
                            shift,
                        ),
                        egui::Key::ArrowRight => state.move_all(
                            text,
                            if ctrl {
                                Motion::WordRight
                            } else {
                                Motion::Right
                            },
                            shift,
                        ),
                        egui::Key::ArrowUp if ctrl && modifiers.alt => {
                            state.add_above(text);
                        }
                        egui::Key::ArrowDown if ctrl && modifiers.alt => {
                            state.add_below(text);
                        }
                        egui::Key::ArrowUp => state.move_all(text, Motion::Up, shift),
                        egui::Key::ArrowDown => state.move_all(text, Motion::Down, shift),
                        egui::Key::Home => state.move_all(text, Motion::LineStart, shift),
                        egui::Key::End => state.move_all(text, Motion::LineEnd, shift),
                        egui::Key::A if ctrl => {
                            state.select_all(text.len_chars());
                        }
                        egui::Key::Z if ctrl && shift => {
                            changed |= state.redo(text);
                        }
                        egui::Key::Z if ctrl => {
                            changed |= state.undo(text);
                        }
                        egui::Key::Y if ctrl => {
                            changed |= state.redo(text);
                        }
                        egui::Key::Escape => {
                            let head = state.primary_head();
                            state.reset(head);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    // Viewport-only layout: highlight and lay out **just the visible line
    // range**, so a keystroke rebuilds ~40 lines, not the whole buffer.
    let font = FontId::monospace(13.0);
    let line_h = ui.fonts(|fonts| fonts.row_height(&font)).max(1.0);
    let total_lines = text.len_lines().max(1);
    let content_h = total_lines as f32 * line_h + pad * 2.0;
    let max_scroll_y = (content_h - viewport.y).max(0.0);

    if response.hovered() {
        let delta = ui.input(|i| i.raw_scroll_delta);
        state.scroll.x -= delta.x;
        state.scroll.y -= delta.y;
    }

    // Reveal the primary caret by line math (works even when it is off-screen),
    // but only when it moved — otherwise wheel-scrolling away from a stationary
    // caret would be snapped back.
    let primary_head = state.primary_head();
    let head_line = text.char_to_line(primary_head);
    let head_moved = state.last_head != primary_head;
    state.last_head = primary_head;
    if head_moved {
        let caret_top = pad + head_line as f32 * line_h - state.scroll.y;
        if caret_top < 4.0 {
            state.scroll.y -= 4.0 - caret_top;
        } else if caret_top + line_h > viewport.y - 4.0 {
            state.scroll.y += caret_top + line_h - (viewport.y - 4.0);
        }
    }
    state.scroll.y = state.scroll.y.clamp(0.0, max_scroll_y);

    // Draggable vertical scrollbar on the right edge, only when it overflows.
    let mut scrollbar: Option<(Rect, Rect, bool)> = None;
    if max_scroll_y > 0.0 {
        let track = Rect::from_min_max(
            Pos2::new(outer.right() - 9.0, outer.top() + 2.0),
            Pos2::new(outer.right() - 3.0, outer.bottom() - 2.0),
        );
        let thumb_h = (track.height() * (viewport.y / content_h)).clamp(24.0, track.height());
        let travel = (track.height() - thumb_h).max(0.0);
        let scrollbar_response =
            ui.interact(track, response.id.with("vscroll"), Sense::click_and_drag());
        let value_at =
            |py: f32| -> f32 { scroll_from_track(py, track.top(), thumb_h, travel, max_scroll_y) };
        if scrollbar_response.drag_started() {
            if let Some(p) = scrollbar_response.interact_pointer_pos() {
                state.scroll.y = value_at(p.y);
            }
        } else if scrollbar_response.dragged() {
            if travel > 0.0 {
                state.scroll.y = (state.scroll.y
                    + scrollbar_response.drag_delta().y / travel * max_scroll_y)
                    .clamp(0.0, max_scroll_y);
            }
        } else if scrollbar_response.clicked() {
            if let Some(p) = scrollbar_response.interact_pointer_pos() {
                state.scroll.y = value_at(p.y);
            }
        }
        let thumb_y = thumb_top(state.scroll.y, max_scroll_y, travel, track.top());
        let thumb = Rect::from_min_max(
            Pos2::new(track.left(), thumb_y),
            Pos2::new(track.right(), thumb_y + thumb_h),
        );
        let active = scrollbar_response.hovered() || scrollbar_response.dragged();
        scrollbar = Some((track, thumb, active));
    }

    // The visible line window (with a row of overscan on each side).
    let first_line = ((state.scroll.y / line_h).floor() as usize)
        .saturating_sub(1)
        .min(total_lines - 1);
    let last_line = ((((state.scroll.y + viewport.y) / line_h).ceil() as usize) + 2)
        .clamp(first_line + 1, total_lines);
    let base_char = text.line_to_char(first_line);
    let mut slice = String::new();
    for line in first_line..last_line {
        if line > first_line {
            slice.push('\n');
        }
        slice.push_str(&text.line(line));
    }
    let slice_len = slice.chars().count();
    let last_abs = base_char + slice_len;

    // Highlight + lay out the slice; cached unless text/range/zoom changed.
    let ppp_bits = ui.ctx().pixels_per_point().to_bits();
    let revision = text.revision();
    let galley = if let Some(cached) = state.galley.as_ref().filter(|cached| {
        cached.revision == revision
            && cached.language == language
            && cached.ppp_bits == ppp_bits
            && cached.first_line == first_line
            && cached.last_line == last_line
    }) {
        cached.galley.clone()
    } else {
        let mut job = highlight::highlight(&slice, language);
        job.wrap.max_width = f32::INFINITY;
        let galley = ui.fonts(|fonts| fonts.layout_job(job));
        state.galley = Some(CachedGalley {
            revision,
            language,
            ppp_bits,
            first_line,
            last_line,
            galley: galley.clone(),
        });
        galley
    };

    let content_w = galley.size().x + gutter + pad * 2.0;
    let max_scroll_x = (content_w - viewport.x).max(0.0);
    // Horizontal reveal, now that the caret's line is laid out (only when the
    // caret moved, so horizontal scroll isn't snapped back).
    if head_moved {
        let head_local = primary_head.saturating_sub(base_char).min(slice_len);
        let caret_local = caret_rect(&galley, head_local).translate(Vec2::new(gutter + pad, 0.0));
        if caret_local.left() < 4.0 {
            state.scroll.x -= 4.0 - caret_local.left();
        } else if caret_local.right() > viewport.x - 4.0 {
            state.scroll.x += caret_local.right() - (viewport.x - 4.0);
        }
    }
    state.scroll.x = state.scroll.x.clamp(0.0, max_scroll_x);

    let origin = Pos2::new(
        outer.left() + gutter + pad - state.scroll.x,
        outer.top() + pad + first_line as f32 * line_h - state.scroll.y,
    );

    // Pointer → cursor.
    let len_chars = text.len_chars();
    let over_scrollbar = max_scroll_y > 0.0
        && response
            .interact_pointer_pos()
            .is_some_and(|p| p.x > outer.right() - 10.0);
    let pointer_index = if over_scrollbar {
        None
    } else {
        response.interact_pointer_pos().map(|pointer| {
            (galley.cursor_from_pos(pointer - origin).ccursor.index + base_char).min(len_chars)
        })
    };
    let shift = ui.input(|i| i.modifiers.shift);
    if response.drag_started() {
        if let Some(index) = pointer_index {
            state.begin_drag(index);
        }
    } else if response.dragged() {
        if let Some(index) = pointer_index {
            state.drag_to(index);
        }
    }
    if response.drag_stopped() {
        state.end_drag();
    }
    if response.triple_clicked() {
        if let Some(index) = pointer_index {
            state.select_line(text, index);
        }
    } else if response.double_clicked() {
        if let Some(index) = pointer_index {
            state.select_word(text, index);
        }
    } else if response.clicked() {
        if let Some(index) = pointer_index {
            if shift {
                let anchor = state.primary_anchor();
                state.set(anchor, index);
            } else {
                state.reset(index);
            }
        }
    }
    let clip = outer.intersect(ui.clip_rect());
    let painter = ui.painter().with_clip_rect(clip);

    // Vertical scrollbar track + thumb.
    if let Some((track, thumb, active)) = scrollbar {
        painter.rect_filled(
            track,
            egui::CornerRadius::same(3),
            Color32::from_white_alpha(10),
        );
        painter.rect_filled(
            thumb,
            egui::CornerRadius::same(3),
            if active {
                theme::TEXT
            } else {
                Color32::from_white_alpha(64)
            },
        );
    }

    // Gutter line numbers and problem dots, aligned to each galley row's real
    // position (not `row * line_h`, which drifts by a fraction of a row over
    // many lines because the laid-out row height differs from `row_height()`).
    for (row, galley_row) in galley.rows.iter().enumerate() {
        let line = first_line + row;
        let y = origin.y + galley_row.min_y();
        let row_h = galley_row.max_y() - galley_row.min_y();
        if y > clip.bottom() {
            break;
        }
        if y + row_h < clip.top() {
            continue;
        }
        let problem = if error_lines.contains(&line) {
            Some(theme::DANGER)
        } else if warn_lines.contains(&line) {
            Some(theme::WARN)
        } else {
            None
        };
        painter.text(
            Pos2::new(origin.x - 10.0, y + row_h * 0.5),
            egui::Align2::RIGHT_CENTER,
            (line + 1).to_string(),
            font.clone(),
            problem.unwrap_or(theme::MUTED),
        );
        if let Some(color) = problem {
            painter.circle_filled(Pos2::new(origin.x - 44.0, y + row_h * 0.5), 2.0, color);
        }
    }

    // Find-match highlights (under the selection, over the gutter), clipped to
    // the laid-out slice.
    for &(start, end) in matches {
        let s = start.max(base_char);
        let e = end.min(last_abs);
        if s < e {
            draw_range(
                &painter,
                &galley,
                origin,
                s - base_char,
                e - base_char,
                Color32::from_rgba_unmultiplied(232, 181, 103, 58),
            );
        }
    }

    // Matching-bracket highlight (under the text, over the find matches).
    if let Some((a, b)) = bracket_pair(text, primary_head) {
        let bracket_fill = Color32::from_rgba_unmultiplied(127, 168, 217, 72);
        for idx in [a, b] {
            if idx >= base_char && idx < last_abs {
                draw_range(
                    &painter,
                    &galley,
                    origin,
                    idx - base_char,
                    idx + 1 - base_char,
                    bracket_fill,
                );
            }
        }
    }

    // Selections.
    for &(anchor, head) in &state.cursors {
        let (start, end) = ordered(anchor, head);
        if start == end {
            continue;
        }
        let s = start.max(base_char);
        let e = end.min(last_abs);
        if s < e {
            draw_range(
                &painter,
                &galley,
                origin,
                s - base_char,
                e - base_char,
                Color32::from_rgba_unmultiplied(127, 168, 217, 60),
            );
        }
    }

    painter.galley(origin, galley.clone(), Color32::WHITE);

    if response.has_focus() {
        for &(anchor, head) in &state.cursors {
            if anchor != head || head < base_char || head > last_abs {
                continue;
            }
            let rect = caret_rect(&galley, head - base_char).translate(origin.to_vec2());
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(rect.left(), rect.top()),
                    Pos2::new(rect.left() + 1.5, rect.bottom()),
                ),
                egui::CornerRadius::same(0),
                theme::TEXT,
            );
        }
    }

    let (line, col) = (
        text.char_to_line(primary_head),
        text.char_to_col(primary_head),
    );
    EditorOut {
        changed,
        cursor: (line + 1, col + 1),
        scroll_y: state.scroll.y,
        content_height: content_h,
        viewport_height: viewport.y,
        focus_id: response.id,
    }
}

fn caret_rect(galley: &egui::Galley, index: usize) -> Rect {
    galley.pos_from_cursor(&galley.from_ccursor(CCursor::new(index)))
}

/// Fill one char range `[start, end)` as a rectangle over the galley's rows.
fn draw_range(
    painter: &egui::Painter,
    galley: &egui::Galley,
    origin: Pos2,
    start: usize,
    end: usize,
    color: Color32,
) {
    if start == end {
        return;
    }
    let start_para = galley.from_ccursor(CCursor::new(start)).pcursor;
    let end_para = galley.from_ccursor(CCursor::new(end)).pcursor;
    for paragraph in start_para.paragraph..=end_para.paragraph {
        let Some(row) = galley.rows.get(paragraph) else {
            break;
        };
        let row_len = row.glyphs.len();
        let from = if paragraph == start_para.paragraph {
            start_para.offset
        } else {
            0
        };
        let to = if paragraph == end_para.paragraph {
            end_para.offset
        } else {
            row_len
        };
        let x0 = origin.x
            + galley
                .pos_from_pcursor(PCursor {
                    paragraph,
                    offset: from.min(row_len),
                    prefer_next_row: false,
                })
                .left();
        let x1 = origin.x
            + galley
                .pos_from_pcursor(PCursor {
                    paragraph,
                    offset: to.min(row_len),
                    prefer_next_row: false,
                })
                .left();
        let y = origin.y + row.rect.top();
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, y),
                Pos2::new(x1.max(x0 + 2.0), y + row.rect.height()),
            ),
            egui::CornerRadius::same(0),
            color,
        );
    }
}
