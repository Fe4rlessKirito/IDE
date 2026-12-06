//! A custom, multi-cursor code editor surface.
//!
//! Rendering uses an epaint `Galley` (so the existing syntax highlighter still
//! applies); editing goes through a small rope-free cursor model that supports
//! several carets/selections. It is the **default** editor now; set
//! `RUSH_TEXT_EDIT=1` to fall back to the egui `TextEdit` path.

use std::collections::HashSet;

use egui::epaint::text::cursor::PCursor;
use egui::text::CCursor;
use egui::{Color32, FontId, Pos2, Rect, Sense, Vec2};

use crate::highlight::{self, Language};
use crate::theme;

#[derive(Debug, Clone, Copy)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    LineEnd,
    WordLeft,
    WordRight,
}

/// One reversible edit inside an undo group: `removed` text was replaced by
/// `inserted` at char index `start`.
#[derive(Debug, Clone)]
struct EditOp {
    start: usize,
    removed: String,
    inserted: String,
}

/// A multi-caret edit applied as one unit (so one undo reverses all carets).
type EditGroup = Vec<EditOp>;

const UNDO_LIMIT: usize = 500;

#[derive(Debug, Clone, Default)]
pub struct EditorState {
    /// `(anchor, head)` char indices; entry 0 is primary.
    cursors: Vec<(usize, usize)>,
    scroll: Vec2,
    undo: Vec<EditGroup>,
    redo: Vec<EditGroup>,
    /// Merge consecutive plain typing into a single undo group.
    coalesce: bool,
    /// Where a pointer drag began, so dragging extends a selection instead of
    /// moving a collapsed caret every frame.
    drag_anchor: Option<usize>,
}

impl EditorState {
    pub fn ensure(&mut self, len: usize) {
        if self.cursors.is_empty() {
            self.cursors.push((0, 0));
        }
        for (anchor, head) in &mut self.cursors {
            *anchor = (*anchor).min(len);
            *head = (*head).min(len);
        }
    }

    pub fn primary_head(&self) -> usize {
        self.cursors.first().map(|(_, head)| *head).unwrap_or(0)
    }

    pub fn primary_anchor(&self) -> usize {
        self.cursors.first().map(|(anchor, _)| *anchor).unwrap_or(0)
    }

    pub fn reset(&mut self, index: usize) {
        self.cursors.clear();
        self.cursors.push((index, index));
        self.coalesce = false;
        self.drag_anchor = None;
    }

    pub fn set(&mut self, anchor: usize, head: usize) {
        self.cursors.clear();
        self.cursors.push((anchor, head));
        self.coalesce = false;
    }

    /// Begin a pointer drag anchored at `index` (selection start).
    pub fn begin_drag(&mut self, index: usize) {
        self.cursors.clear();
        self.cursors.push((index, index));
        self.coalesce = false;
        self.drag_anchor = Some(index);
    }

    /// Extend the active drag selection to `index`.
    pub fn drag_to(&mut self, index: usize) {
        let anchor = self.drag_anchor.unwrap_or(index);
        self.cursors.clear();
        self.cursors.push((anchor, index));
        self.coalesce = false;
    }

    /// End a pointer drag.
    pub fn end_drag(&mut self) {
        self.drag_anchor = None;
    }

    /// Set the vertical scroll offset (used for minimap click-to-scroll).
    pub fn set_scroll_y(&mut self, y: f32) {
        self.scroll.y = y.max(0.0);
    }

    /// Select the word under `index` (or the run of non-word characters there);
    /// used for double-click.
    pub fn select_word(&mut self, text: &str, index: usize) {
        let chars: Vec<char> = text.chars().collect();
        let len = chars.len();
        let index = index.min(len);
        let word_at = |i: usize| i < len && is_word(chars[i]);
        let (mut start, mut end) = (index, index);
        if word_at(index) || (index > 0 && word_at(index - 1)) {
            while start > 0 && is_word(chars[start - 1]) {
                start -= 1;
            }
            while end < len && is_word(chars[end]) {
                end += 1;
            }
        } else {
            while start > 0 && !is_word(chars[start - 1]) {
                start -= 1;
            }
            while end < len && !is_word(chars[end]) {
                end += 1;
            }
        }
        self.set(start, end);
    }

    pub fn select_all(&mut self, len: usize) {
        self.set(0, len);
    }

    pub fn insert(&mut self, text: &mut String, add: &str) {
        let ranges: Vec<Option<(usize, usize)>> = self
            .cursors
            .iter()
            .map(|&(anchor, head)| Some(ordered(anchor, head)))
            .collect();
        self.apply(text, add, ranges);
    }

    pub fn backspace(&mut self, text: &mut String) {
        let ranges: Vec<Option<(usize, usize)>> = self
            .cursors
            .iter()
            .map(|&(anchor, head)| {
                let (start, end) = ordered(anchor, head);
                if start != end {
                    Some((start, end))
                } else if start > 0 {
                    Some((start - 1, start))
                } else {
                    None
                }
            })
            .collect();
        self.apply(text, "", ranges);
    }

    pub fn delete(&mut self, text: &mut String) {
        let len = text.chars().count();
        let ranges: Vec<Option<(usize, usize)>> = self
            .cursors
            .iter()
            .map(|&(anchor, head)| {
                let (start, end) = ordered(anchor, head);
                if start != end {
                    Some((start, end))
                } else if start < len {
                    Some((start, start + 1))
                } else {
                    None
                }
            })
            .collect();
        self.apply(text, "", ranges);
    }

    pub fn move_all(&mut self, text: &str, motion: Motion, extend: bool) {
        self.coalesce = false;
        let chars: Vec<char> = text.chars().collect();
        let mut result = Vec::with_capacity(self.cursors.len());
        for &(anchor, head) in &self.cursors {
            let next = move_index(&chars, head, motion);
            result.push(if extend { (anchor, next) } else { (next, next) });
        }
        let mut seen = HashSet::new();
        result.retain(|(_, head)| seen.insert(*head));
        if !result.is_empty() {
            self.cursors = result;
        }
    }

    pub fn add_below(&mut self, text: &str) -> bool {
        self.add_relative(text, true)
    }

    pub fn add_above(&mut self, text: &str) -> bool {
        self.add_relative(text, false)
    }

    fn add_relative(&mut self, text: &str, below: bool) -> bool {
        self.coalesce = false;
        let chars: Vec<char> = text.chars().collect();
        let Some(extreme) = self.cursors.iter().map(|(_, head)| *head).reduce(|a, b| {
            if below {
                a.max(b)
            } else {
                a.min(b)
            }
        }) else {
            return false;
        };
        let (line, col) = line_col(&chars, extreme);
        let target_line = if below {
            line + 1
        } else if line > 0 {
            line - 1
        } else {
            return false;
        };
        let line_count = chars.iter().filter(|c| **c == '\n').count() + 1;
        if target_line >= line_count {
            return false;
        }
        let index = line_start(&chars, target_line) + col.min(line_len(&chars, target_line));
        if self.cursors.iter().any(|(_, head)| *head == index) {
            return false;
        }
        self.cursors.push((index, index));
        true
    }

    fn apply(&mut self, text: &mut String, add: &str, ranges: Vec<Option<(usize, usize)>>) {
        let inserted = add.chars().count() as isize;
        let mut sorted: Vec<(usize, usize)> = ranges.into_iter().flatten().collect();
        sorted.sort_by_key(|(start, _)| *start);

        let mut unique: Vec<(usize, usize)> = Vec::new();
        for (start, end) in sorted {
            if unique.iter().any(|&(a, b)| a == start && b == end) {
                continue;
            }
            if let Some(&(_, previous_end)) = unique.last() {
                if start < previous_end {
                    continue;
                }
            }
            unique.push((start, end));
        }
        if unique.is_empty() {
            return;
        }

        // Capture the removed text per range so the whole multi-caret edit can
        // be undone as one group.
        let mut group: EditGroup = Vec::with_capacity(unique.len());
        for &(start, end) in &unique {
            let removed: String = text.chars().skip(start).take(end - start).collect();
            group.push(EditOp {
                start,
                removed,
                inserted: add.to_string(),
            });
        }
        self.record(group);

        let byte_ranges: Vec<(usize, usize)> = unique
            .iter()
            .map(|&(start, end)| (byte_index(text, start), byte_index(text, end)))
            .collect();
        for (start, end) in byte_ranges.iter().rev() {
            text.replace_range(*start..*end, add);
        }

        let deltas: Vec<isize> = unique
            .iter()
            .map(|(start, end)| inserted - (*end as isize - *start as isize))
            .collect();
        let mut cursors = Vec::with_capacity(unique.len());
        for (index, (start, _)) in unique.iter().enumerate() {
            let shift: isize = deltas.iter().take(index).sum();
            let head = (*start as isize + inserted + shift).max(0) as usize;
            cursors.push((head, head));
        }
        self.cursors = cursors;
    }

    /// Record a completed edit group, coalescing consecutive plain typing.
    fn record(&mut self, group: EditGroup) {
        if group.is_empty() {
            return;
        }
        let plain =
            group.len() == 1 && group[0].removed.is_empty() && !group[0].inserted.is_empty();
        if self.coalesce && plain {
            if let Some(last) = self.undo.last_mut() {
                if last.len() == 1
                    && last[0].removed.is_empty()
                    && last[0].start + last[0].inserted.chars().count() == group[0].start
                {
                    last[0].inserted.push_str(&group[0].inserted);
                    self.redo.clear();
                    return;
                }
            }
        }
        self.undo.push(group);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.coalesce = plain;
    }

    /// Undo the last group; returns true if the text changed.
    pub fn undo(&mut self, text: &mut String) -> bool {
        let Some(group) = self.undo.pop() else {
            return false;
        };
        // Edits were applied highest-start first; undo them lowest-first so each
        // recorded offset stays valid.
        for op in &group {
            let end = op.start + op.inserted.chars().count();
            replace_chars(text, op.start, end, &op.removed);
        }
        self.restore_carets(&group, false);
        self.redo.push(group);
        self.coalesce = false;
        true
    }

    /// Redo the last undone group; returns true if the text changed.
    pub fn redo(&mut self, text: &mut String) -> bool {
        let Some(group) = self.redo.pop() else {
            return false;
        };
        // Re-apply in the original highest-start-first order.
        for op in group.iter().rev() {
            let end = op.start + op.removed.chars().count();
            replace_chars(text, op.start, end, &op.inserted);
        }
        self.restore_carets(&group, true);
        self.undo.push(group);
        self.coalesce = false;
        true
    }

    /// Put one caret per edit at the end of the affected text.
    fn restore_carets(&mut self, group: &EditGroup, keep_inserted: bool) {
        let mut cursors = Vec::with_capacity(group.len());
        for op in group {
            let text = if keep_inserted {
                &op.inserted
            } else {
                &op.removed
            };
            let head = op.start + text.chars().count();
            cursors.push((head, head));
        }
        if !cursors.is_empty() {
            self.cursors = cursors;
        }
    }

    /// The text covered by every non-empty selection, joined by newlines.
    pub fn selected_text(&self, text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut parts = Vec::new();
        for &(anchor, head) in &self.cursors {
            let (start, end) = ordered(anchor, head);
            let end = end.min(chars.len());
            let start = start.min(end);
            if start != end {
                parts.push(chars[start..end].iter().collect::<String>());
            }
        }
        parts.join("\n")
    }

    /// Delete every non-empty selection (as one undoable edit).
    pub fn delete_selections(&mut self, text: &mut String) {
        let ranges: Vec<Option<(usize, usize)>> = self
            .cursors
            .iter()
            .map(|&(anchor, head)| {
                let (start, end) = ordered(anchor, head);
                if start != end {
                    Some((start, end))
                } else {
                    None
                }
            })
            .collect();
        self.apply(text, "", ranges);
    }
}

fn byte_index(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(offset, _)| offset)
        .unwrap_or(text.len())
}

fn replace_chars(text: &mut String, start: usize, end: usize, replace: &str) {
    let len = text.len();
    let byte = |index: usize| {
        text.char_indices()
            .nth(index)
            .map(|(offset, _)| offset)
            .unwrap_or(len)
    };
    let start = byte(start);
    let end = byte(end);
    text.replace_range(start..end, replace);
}

fn ordered(a: usize, b: usize) -> (usize, usize) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn line_col(chars: &[char], index: usize) -> (usize, usize) {
    let index = index.min(chars.len());
    let mut line = 0;
    let mut col = 0;
    for &ch in &chars[..index] {
        if ch == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn line_start(chars: &[char], line: usize) -> usize {
    let mut current = 0;
    let mut index = 0;
    while index < chars.len() && current < line {
        if chars[index] == '\n' {
            current += 1;
        }
        index += 1;
    }
    index
}

fn line_len(chars: &[char], line: usize) -> usize {
    let start = line_start(chars, line);
    let mut end = start;
    while end < chars.len() && chars[end] != '\n' {
        end += 1;
    }
    end - start
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn move_index(chars: &[char], index: usize, motion: Motion) -> usize {
    let len = chars.len();
    let index = index.min(len);
    match motion {
        Motion::Left => index.saturating_sub(1),
        Motion::Right => (index + 1).min(len),
        Motion::Up => {
            let (line, col) = line_col(chars, index);
            if line == 0 {
                index
            } else {
                line_start(chars, line - 1) + col.min(line_len(chars, line - 1))
            }
        }
        Motion::Down => {
            let (line, col) = line_col(chars, index);
            let count = chars.iter().filter(|c| **c == '\n').count() + 1;
            if line + 1 >= count {
                index
            } else {
                line_start(chars, line + 1) + col.min(line_len(chars, line + 1))
            }
        }
        Motion::LineStart => {
            let (line, _) = line_col(chars, index);
            line_start(chars, line)
        }
        Motion::LineEnd => {
            let (line, _) = line_col(chars, index);
            line_start(chars, line) + line_len(chars, line)
        }
        Motion::WordLeft => {
            let mut i = index;
            while i > 0 && !is_word(chars[i - 1]) {
                i -= 1;
            }
            while i > 0 && is_word(chars[i - 1]) {
                i -= 1;
            }
            i
        }
        Motion::WordRight => {
            let mut i = index;
            while i < len && is_word(chars[i]) {
                i += 1;
            }
            while i < len && !is_word(chars[i]) {
                i += 1;
            }
            i
        }
    }
}

pub struct EditorOut {
    pub changed: bool,
    pub cursor: (usize, usize),
    pub scroll_y: f32,
    pub content_height: f32,
    pub viewport_height: f32,
}

/// Draw and drive the editor. Fills the available space and owns its scrolling.
pub fn show(
    ui: &mut egui::Ui,
    text: &mut String,
    language: Language,
    state: &mut EditorState,
    error_lines: &HashSet<usize>,
    warn_lines: &HashSet<usize>,
    matches: &[(usize, usize)],
) -> EditorOut {
    let len = text.chars().count();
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
                    state.insert(text, &typed);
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
                            state.insert(text, "\n");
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
                            state.select_all(text.chars().count());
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

    // Lay out the (possibly updated) text.
    let mut job = highlight::highlight(text, language);
    job.wrap.max_width = f32::INFINITY;
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let content = galley.size() + Vec2::new(gutter + pad * 2.0, pad * 2.0);
    let max_scroll = (content - viewport).max(Vec2::ZERO);

    if response.hovered() {
        let delta = ui.input(|i| i.raw_scroll_delta);
        state.scroll.x -= delta.x;
        state.scroll.y -= delta.y;
    }

    // Reveal the primary caret.
    let reveal = caret_rect(&galley, state.primary_head());
    let base = Vec2::new(gutter + pad, pad);
    let caret_screen = reveal.translate(base + outer.min.to_vec2() - state.scroll);
    if caret_screen.top() < outer.top() + 4.0 {
        state.scroll.y -= outer.top() + 4.0 - caret_screen.top();
    }
    if caret_screen.bottom() > outer.bottom() - 4.0 {
        state.scroll.y += caret_screen.bottom() - (outer.bottom() - 4.0);
    }
    if caret_screen.left() < outer.left() + 4.0 {
        state.scroll.x -= outer.left() + 4.0 - caret_screen.left();
    }
    if caret_screen.right() > outer.right() - 4.0 {
        state.scroll.x += caret_screen.right() - (outer.right() - 4.0);
    }
    state.scroll = state.scroll.clamp(Vec2::ZERO, max_scroll);
    let origin = outer.min + base - state.scroll;

    // Pointer → cursor.
    let len_chars = text.chars().count();
    let pointer_index = response.interact_pointer_pos().map(|pointer| {
        galley
            .cursor_from_pos(pointer - origin)
            .ccursor
            .index
            .min(len_chars)
    });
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
    if response.double_clicked() {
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

    // A faint band behind the primary caret's line.
    {
        let caret = caret_rect(&galley, state.primary_head()).translate(origin.to_vec2());
        let band = Rect::from_min_max(
            Pos2::new(origin.x - 40.0, caret.top()),
            Pos2::new(outer.right(), caret.bottom()),
        );
        painter.rect_filled(
            band,
            egui::CornerRadius::same(0),
            Color32::from_white_alpha(6),
        );
    }

    // Gutter line numbers and problem dots.
    for (line, row) in galley.rows.iter().enumerate() {
        let y = origin.y + row.rect.top();
        if y > clip.bottom() {
            break;
        }
        if y + row.rect.height() < clip.top() {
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
            Pos2::new(origin.x - 10.0, y),
            egui::Align2::RIGHT_TOP,
            (line + 1).to_string(),
            FontId::monospace(10.5),
            problem.unwrap_or(theme::MUTED),
        );
        if let Some(color) = problem {
            painter.circle_filled(Pos2::new(origin.x - 44.0, y + 6.0), 2.0, color);
        }
    }

    // Find-match highlights (under the selection, over the gutter).
    for &(start, end) in matches {
        draw_range(
            &painter,
            &galley,
            origin,
            start,
            end,
            Color32::from_rgba_unmultiplied(232, 181, 103, 58),
        );
    }

    // Selections.
    for &(anchor, head) in &state.cursors {
        let (start, end) = ordered(anchor, head);
        if start == end {
            continue;
        }
        draw_range(
            &painter,
            &galley,
            origin,
            start,
            end,
            Color32::from_rgba_unmultiplied(127, 168, 217, 60),
        );
    }

    painter.galley(origin, galley.clone(), Color32::WHITE);

    if response.has_focus() {
        for &(anchor, head) in &state.cursors {
            if anchor != head {
                continue;
            }
            let rect = caret_rect(&galley, head).translate(origin.to_vec2());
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

    let head = state.primary_head();
    let (line, col) = line_col(&text.chars().collect::<Vec<_>>(), head);
    EditorOut {
        changed,
        cursor: (line + 1, col + 1),
        scroll_y: state.scroll.y,
        content_height: content.y,
        viewport_height: viewport.y,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_at_multiple_carets() {
        let mut text = "aa\nbb".to_string();
        let mut state = EditorState::default();
        state.reset(0);
        assert!(state.add_below(&text));
        state.insert(&mut text, "X");
        assert_eq!(text, "Xaa\nXbb");
        assert_eq!(state.cursors.len(), 2);
    }

    #[test]
    fn backspace_at_multiple_carets() {
        let mut text = "aa\nbb".to_string();
        let mut state = EditorState::default();
        state.reset(1);
        assert!(state.add_below(&text));
        state.backspace(&mut text);
        assert_eq!(text, "a\nb");
    }

    #[test]
    fn selection_is_replaced() {
        let mut text = "hello world".to_string();
        let mut state = EditorState::default();
        state.set(0, 5);
        state.insert(&mut text, "hi");
        assert_eq!(text, "hi world");
        assert_eq!(state.primary_head(), 2);
    }

    #[test]
    fn moves_by_line_and_word() {
        let text = "one two\nthree";
        let chars: Vec<char> = text.chars().collect();
        assert_eq!(move_index(&chars, 0, Motion::WordRight), 4);
        // Down keeps the column: col 2 on line 0 -> col 2 on line 1.
        assert_eq!(move_index(&chars, 2, Motion::Down), 10);
        assert_eq!(move_index(&chars, 10, Motion::Up), 2);
        // Already on the last line: Down stays put.
        assert_eq!(move_index(&chars, 8, Motion::Down), 8);
    }

    #[test]
    fn add_below_rejects_duplicates_and_last_line() {
        let text = "a\nb";
        let mut state = EditorState::default();
        state.reset(0);
        assert!(state.add_below(text));
        assert!(!state.add_below(text)); // line 2 is the last line
    }

    #[test]
    fn drag_selects_from_the_anchor() {
        let mut state = EditorState::default();
        state.begin_drag(2);
        // Each drag frame extends from the fixed anchor, not a moving caret.
        state.drag_to(5);
        assert_eq!(state.primary_anchor(), 2);
        assert_eq!(state.primary_head(), 5);
        state.drag_to(1);
        assert_eq!(state.primary_anchor(), 2);
        assert_eq!(state.primary_head(), 1);
        state.end_drag();
        // After the drag, a plain reset clears the anchor.
        state.reset(9);
        assert_eq!(state.primary_anchor(), 9);
        assert_eq!(state.primary_head(), 9);
    }

    #[test]
    fn double_click_selects_the_word() {
        let text = "let value = compute(42);";
        let mut state = EditorState::default();
        state.select_word(text, 5); // inside `value`
        let selected = state.selected_text(text);
        assert_eq!(selected, "value");
        state.select_word(text, 15); // inside `compute`
        assert_eq!(state.selected_text(text), "compute");
        // On punctuation, selects the run of non-word characters.
        state.select_word(text, 11);
        assert_eq!(state.selected_text(text), " = ");
    }

    #[test]
    fn undo_and_redo_a_single_insert() {
        let mut text = String::new();
        let mut state = EditorState::default();
        state.reset(0);
        state.insert(&mut text, "abc");
        assert_eq!(text, "abc");
        assert!(state.undo(&mut text));
        assert_eq!(text, "");
        assert!(state.redo(&mut text));
        assert_eq!(text, "abc");
    }

    #[test]
    fn typing_coalesces_into_one_undo_group() {
        let mut text = String::new();
        let mut state = EditorState::default();
        state.reset(0);
        state.insert(&mut text, "h");
        state.insert(&mut text, "i");
        assert_eq!(text, "hi");
        assert!(state.undo(&mut text));
        assert_eq!(text, "");
    }

    #[test]
    fn motion_breaks_typing_coalescing() {
        let mut text = "ab".to_string();
        let mut state = EditorState::default();
        state.reset(2);
        state.insert(&mut text, "c");
        state.move_all(&text, Motion::Left, false);
        state.insert(&mut text, "d");
        assert_eq!(text, "abdc");
        assert!(state.undo(&mut text));
        assert_eq!(text, "abc");
        assert!(state.undo(&mut text));
        assert_eq!(text, "ab");
    }

    #[test]
    fn multi_caret_edit_is_one_undo_group() {
        let mut text = "aa\nbb".to_string();
        let mut state = EditorState::default();
        state.reset(0);
        assert!(state.add_below(&text));
        state.insert(&mut text, "X");
        assert_eq!(text, "Xaa\nXbb");
        assert!(state.undo(&mut text));
        assert_eq!(text, "aa\nbb");
        assert_eq!(state.cursors.len(), 2);
        assert!(state.redo(&mut text));
        assert_eq!(text, "Xaa\nXbb");
    }

    #[test]
    fn selection_replacement_undoes() {
        let mut text = "hello world".to_string();
        let mut state = EditorState::default();
        state.set(6, 11);
        state.insert(&mut text, "rust");
        assert_eq!(text, "hello rust");
        assert!(state.undo(&mut text));
        assert_eq!(text, "hello world");
    }

    #[test]
    fn selected_text_and_cut() {
        let mut text = "hello world".to_string();
        let mut state = EditorState::default();
        state.set(0, 5);
        assert_eq!(state.selected_text(&text), "hello");
        state.delete_selections(&mut text);
        assert_eq!(text, " world");
        assert!(state.undo(&mut text));
        assert_eq!(text, "hello world");
    }
}
