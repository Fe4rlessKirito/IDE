//! A custom, multi-cursor code editor surface.
//!
//! Rendering uses an epaint `Galley` (so the existing syntax highlighter still
//! applies); text lives in a rope-backed [`TextBuffer`] and editing goes through
//! a small cursor model that supports several carets/selections. It is the
//! **default** editor now; set `RUSH_TEXT_EDIT=1` to fall back to the egui
//! `TextEdit` path.

use std::collections::HashSet;

use egui::epaint::text::cursor::PCursor;
use egui::text::CCursor;
use egui::{Color32, FontId, Pos2, Rect, Sense, Vec2};
use ide_editor::TextBuffer;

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
    /// Cached whole-buffer layout, invalidated when the text, language or zoom
    /// changes — so scrolling/repainting doesn't re-highlight and re-lay out the
    /// entire file every frame.
    galley: Option<CachedGalley>,
    /// The caret seen last frame; reveal only runs when it moves, so scrolling
    /// away from a stationary caret is not snapped back.
    last_head: usize,
}

/// A cached highlight+layout of a line range (see [`EditorState::galley`]).
#[derive(Debug, Clone)]
struct CachedGalley {
    revision: u64,
    language: Language,
    ppp_bits: u32,
    first_line: usize,
    last_line: usize,
    galley: std::sync::Arc<egui::Galley>,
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

    /// Whether any caret has a non-empty selection.
    pub fn has_any_selection(&self) -> bool {
        self.cursors.iter().any(|(anchor, head)| anchor != head)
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
    pub fn select_word(&mut self, text: &TextBuffer, index: usize) {
        let len = text.len_chars();
        let index = index.min(len);
        let word_at = |i: usize| text.char_at(i).is_some_and(is_word);
        let (mut start, mut end) = (index, index);
        if word_at(index) || (index > 0 && word_at(index - 1)) {
            while start > 0 && word_at(start - 1) {
                start -= 1;
            }
            while end < len && word_at(end) {
                end += 1;
            }
        } else {
            while start > 0 && !word_at(start - 1) {
                start -= 1;
            }
            while end < len && !word_at(end) {
                end += 1;
            }
        }
        self.set(start, end);
    }

    /// Select the whole logical line containing `index` (used for triple-click).
    /// The trailing newline is included, so a triple-clicked line behaves like a
    /// line-wise selection in other editors.
    pub fn select_line(&mut self, text: &TextBuffer, index: usize) {
        let line = text.char_to_line(index);
        let start = text.line_to_char(line);
        // `line_to_char` of the next line sits just past this line's newline
        // (including `\r\n`), so use it when it exists; otherwise the buffer end.
        let end = if line + 1 < text.len_lines() {
            text.line_to_char(line + 1)
        } else {
            text.len_chars()
        };
        self.set(start, end);
    }

    pub fn select_all(&mut self, len: usize) {
        self.set(0, len);
    }

    pub fn insert(&mut self, text: &mut TextBuffer, add: &str) {
        let ranges: Vec<Option<(usize, usize)>> = self
            .cursors
            .iter()
            .map(|&(anchor, head)| Some(ordered(anchor, head)))
            .collect();
        self.apply(text, add, ranges);
    }

    pub fn backspace(&mut self, text: &mut TextBuffer) {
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

    pub fn delete(&mut self, text: &mut TextBuffer) {
        let len = text.len_chars();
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

    pub fn move_all(&mut self, text: &TextBuffer, motion: Motion, extend: bool) {
        self.coalesce = false;
        let mut result = Vec::with_capacity(self.cursors.len());
        for &(anchor, head) in &self.cursors {
            let next = move_index(text, head, motion);
            result.push(if extend { (anchor, next) } else { (next, next) });
        }
        let mut seen = HashSet::new();
        result.retain(|(_, head)| seen.insert(*head));
        if !result.is_empty() {
            self.cursors = result;
        }
    }

    pub fn add_below(&mut self, text: &TextBuffer) -> bool {
        self.add_relative(text, true)
    }

    pub fn add_above(&mut self, text: &TextBuffer) -> bool {
        self.add_relative(text, false)
    }

    fn add_relative(&mut self, text: &TextBuffer, below: bool) -> bool {
        self.coalesce = false;
        let Some(extreme) = self.cursors.iter().map(|(_, head)| *head).reduce(|a, b| {
            if below {
                a.max(b)
            } else {
                a.min(b)
            }
        }) else {
            return false;
        };
        let line = text.char_to_line(extreme);
        let col = text.char_to_col(extreme);
        let target_line = if below {
            line + 1
        } else if line > 0 {
            line - 1
        } else {
            return false;
        };
        if target_line >= text.len_lines() {
            return false;
        }
        let index = text.line_to_char(target_line) + col.min(text.line_len(target_line));
        if self.cursors.iter().any(|(_, head)| *head == index) {
            return false;
        }
        self.cursors.push((index, index));
        true
    }

    fn apply(&mut self, text: &mut TextBuffer, add: &str, ranges: Vec<Option<(usize, usize)>>) {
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
            let removed = text.slice(start, end);
            group.push(EditOp {
                start,
                removed,
                inserted: add.to_string(),
            });
        }
        self.record(group);

        for &(start, end) in unique.iter().rev() {
            text.replace(start, end, add);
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
    pub fn undo(&mut self, text: &mut TextBuffer) -> bool {
        let Some(group) = self.undo.pop() else {
            return false;
        };
        // Edits were applied highest-start first; undo them lowest-first so each
        // recorded offset stays valid.
        for op in &group {
            let end = op.start + op.inserted.chars().count();
            text.replace(op.start, end, &op.removed);
        }
        self.restore_carets(&group, false);
        self.redo.push(group);
        self.coalesce = false;
        true
    }

    /// Redo the last undone group; returns true if the text changed.
    pub fn redo(&mut self, text: &mut TextBuffer) -> bool {
        let Some(group) = self.redo.pop() else {
            return false;
        };
        // Re-apply in the original highest-start-first order.
        for op in group.iter().rev() {
            let end = op.start + op.removed.chars().count();
            text.replace(op.start, end, &op.inserted);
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
    pub fn selected_text(&self, text: &TextBuffer) -> String {
        let len = text.len_chars();
        let mut parts = Vec::new();
        for &(anchor, head) in &self.cursors {
            let (start, end) = ordered(anchor, head);
            let end = end.min(len);
            let start = start.min(end);
            if start != end {
                parts.push(text.slice(start, end));
            }
        }
        parts.join("\n")
    }

    /// Delete every non-empty selection (as one undoable edit).
    pub fn delete_selections(&mut self, text: &mut TextBuffer) {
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

fn ordered(a: usize, b: usize) -> (usize, usize) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// The closing char for an auto-close pair, if there is one.
fn matching_close(typed: &str) -> Option<&'static str> {
    match typed {
        "(" => Some(")"),
        "[" => Some("]"),
        "{" => Some("}"),
        "\"" => Some("\""),
        _ => None,
    }
}

fn is_bracket(ch: char) -> bool {
    matches!(ch, '(' | ')' | '[' | ']' | '{' | '}')
}

/// If the caret sits next to a bracket (preferring the char just before it, the
/// one just typed), return `(caret_bracket, matching_bracket)` char indices.
/// Nesting-aware; `None` when there is no bracket or it is unbalanced.
pub(crate) fn bracket_pair(text: &TextBuffer, index: usize) -> Option<(usize, usize)> {
    let len = text.len_chars();
    let at = |i: usize| text.char_at(i).filter(|c| is_bracket(*c));
    let (pos, ch) = if index > 0 {
        match at(index - 1) {
            Some(c) => (index - 1, c),
            None => (index, at(index)?),
        }
    } else {
        (index, at(index)?)
    };
    let (open, close, forward) = match ch {
        '(' => ('(', ')', true),
        '[' => ('[', ']', true),
        '{' => ('{', '}', true),
        ')' => ('(', ')', false),
        ']' => ('[', ']', false),
        '}' => ('{', '}', false),
        _ => return None,
    };
    let mut depth = 0i32;
    if forward {
        for i in pos..len {
            match text.char_at(i) {
                Some(c) if c == open => depth += 1,
                Some(c) if c == close => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((pos, i));
                    }
                }
                _ => {}
            }
        }
    } else {
        for i in (0..=pos).rev() {
            match text.char_at(i) {
                Some(c) if c == close => depth += 1,
                Some(c) if c == open => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((pos, i));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Indentation to apply after Enter at `index`: the current line's leading
/// whitespace, plus one level when the caret follows an opening bracket/colon.
fn auto_indent(text: &TextBuffer, index: usize) -> String {
    let line = text.char_to_line(index);
    let base: String = text
        .line(line)
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .collect();
    let before = if index > 0 {
        text.char_at(index - 1)
    } else {
        None
    };
    match before {
        Some('{') | Some('(') | Some('[') | Some(':') => format!("{base}    "),
        _ => base,
    }
}

/// Map a pointer y on the scrollbar track to a scroll offset, centring the
/// thumb's travel on the pointer. `travel` is track height minus thumb height.
fn scroll_from_track(
    pointer_y: f32,
    track_top: f32,
    thumb_h: f32,
    travel: f32,
    max_scroll: f32,
) -> f32 {
    if travel <= 0.0 {
        0.0
    } else {
        (((pointer_y - track_top - thumb_h * 0.5) / travel).clamp(0.0, 1.0)) * max_scroll
    }
}

/// The thumb's top y for a given scroll offset (inverse of the track mapping).
fn thumb_top(scroll: f32, max_scroll: f32, travel: f32, track_top: f32) -> f32 {
    if travel <= 0.0 || max_scroll <= 0.0 {
        track_top
    } else {
        track_top + (scroll / max_scroll * travel).clamp(0.0, travel)
    }
}

fn move_index(text: &TextBuffer, index: usize, motion: Motion) -> usize {
    let len = text.len_chars();
    let index = index.min(len);
    match motion {
        Motion::Left => index.saturating_sub(1),
        Motion::Right => (index + 1).min(len),
        Motion::Up => {
            let line = text.char_to_line(index);
            if line == 0 {
                index
            } else {
                let col = text.char_to_col(index);
                text.line_to_char(line - 1) + col.min(text.line_len(line - 1))
            }
        }
        Motion::Down => {
            let line = text.char_to_line(index);
            if line + 1 >= text.len_lines() {
                index
            } else {
                let col = text.char_to_col(index);
                text.line_to_char(line + 1) + col.min(text.line_len(line + 1))
            }
        }
        Motion::LineStart => {
            let line = text.char_to_line(index);
            text.line_to_char(line)
        }
        Motion::LineEnd => {
            let line = text.char_to_line(index);
            text.line_to_char(line) + text.line_len(line)
        }
        Motion::WordLeft => {
            let mut i = index;
            while i > 0 && text.char_at(i - 1).is_some_and(|c| !is_word(c)) {
                i -= 1;
            }
            while i > 0 && text.char_at(i - 1).is_some_and(is_word) {
                i -= 1;
            }
            i
        }
        Motion::WordRight => {
            let mut i = index;
            while i < len && text.char_at(i).is_some_and(is_word) {
                i += 1;
            }
            while i < len && text.char_at(i).is_some_and(|c| !is_word(c)) {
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

    // A faint band behind the primary caret's line.
    {
        let y = origin.y + (head_line - first_line) as f32 * line_h;
        let band = Rect::from_min_max(
            Pos2::new(origin.x - 40.0, y),
            Pos2::new(outer.right(), y + line_h),
        );
        painter.rect_filled(
            band,
            egui::CornerRadius::same(0),
            Color32::from_white_alpha(6),
        );
    }

    // Gutter line numbers and problem dots (rows map to `first_line + row`).
    for (row, _) in galley.rows.iter().enumerate() {
        let line = first_line + row;
        let y = origin.y + row as f32 * line_h;
        if y > clip.bottom() {
            break;
        }
        if y + line_h < clip.top() {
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

    fn buffer(text: &str) -> TextBuffer {
        TextBuffer::from_str(text)
    }

    #[test]
    fn inserts_at_multiple_carets() {
        let mut text = buffer("aa\nbb");
        let mut state = EditorState::default();
        state.reset(0);
        assert!(state.add_below(&text));
        state.insert(&mut text, "X");
        assert_eq!(text.text(), "Xaa\nXbb");
        assert_eq!(state.cursors.len(), 2);
    }

    #[test]
    fn backspace_at_multiple_carets() {
        let mut text = buffer("aa\nbb");
        let mut state = EditorState::default();
        state.reset(1);
        assert!(state.add_below(&text));
        state.backspace(&mut text);
        assert_eq!(text.text(), "a\nb");
    }

    #[test]
    fn selection_is_replaced() {
        let mut text = buffer("hello world");
        let mut state = EditorState::default();
        state.set(0, 5);
        state.insert(&mut text, "hi");
        assert_eq!(text.text(), "hi world");
        assert_eq!(state.primary_head(), 2);
    }

    #[test]
    fn moves_by_line_and_word() {
        let text = buffer("one two\nthree");
        assert_eq!(move_index(&text, 0, Motion::WordRight), 4);
        // Down keeps the column: col 2 on line 0 -> col 2 on line 1.
        assert_eq!(move_index(&text, 2, Motion::Down), 10);
        assert_eq!(move_index(&text, 10, Motion::Up), 2);
        // Already on the last line: Down stays put.
        assert_eq!(move_index(&text, 8, Motion::Down), 8);
    }

    #[test]
    fn auto_close_inserts_a_pair_and_sits_between() {
        let mut text = buffer("ab");
        let mut state = EditorState::default();
        state.reset(1);
        if let Some(close) = matching_close("(") {
            state.insert(&mut text, &format!("({close}"));
            state.move_all(&text, Motion::Left, false);
        }
        assert_eq!(text.text(), "a()b");
        assert_eq!(state.primary_head(), 2);
        assert_eq!(matching_close("'"), None);
    }

    #[test]
    fn auto_indent_follows_brackets() {
        let text = buffer("    if x {\n");
        // Right after the `{`.
        assert_eq!(auto_indent(&text, 10), "        ");
        let plain = buffer("    let x = 1;\n");
        assert_eq!(auto_indent(&plain, 14), "    ");
    }

    #[test]
    fn add_below_rejects_duplicates_and_last_line() {
        let text = buffer("a\nb");
        let mut state = EditorState::default();
        state.reset(0);
        assert!(state.add_below(&text));
        assert!(!state.add_below(&text)); // line 2 is the last line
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
        let text = buffer("let value = compute(42);");
        let mut state = EditorState::default();
        state.select_word(&text, 5); // inside `value`
        assert_eq!(state.selected_text(&text), "value");
        state.select_word(&text, 15); // inside `compute`
        assert_eq!(state.selected_text(&text), "compute");
        // On punctuation, selects the run of non-word characters.
        state.select_word(&text, 11);
        assert_eq!(state.selected_text(&text), " = ");
    }

    #[test]
    fn scrollbar_maps_track_to_offset() {
        // Track from y=10 to y=110, thumb 20 -> travel 80, content scrolls 400.
        let (track_top, thumb_h, travel, max_scroll) = (10.0_f32, 20.0, 80.0, 400.0);
        // Pointer at the very top maps to the top.
        assert_eq!(
            scroll_from_track(track_top, track_top, thumb_h, travel, max_scroll),
            0.0
        );
        // Pointer at the very bottom maps to the bottom.
        assert_eq!(
            scroll_from_track(
                track_top + travel + thumb_h,
                track_top,
                thumb_h,
                travel,
                max_scroll
            ),
            max_scroll
        );
        // Pointer at the middle maps to roughly the middle.
        let mid = scroll_from_track(
            track_top + thumb_h * 0.5 + travel * 0.5,
            track_top,
            thumb_h,
            travel,
            max_scroll,
        );
        assert!((mid - max_scroll / 2.0).abs() < 1.0, "{mid}");
        // No travel (content fits) yields zero.
        assert_eq!(scroll_from_track(50.0, 10.0, 20.0, 0.0, 400.0), 0.0);
    }

    #[test]
    fn scrollbar_thumb_tracks_the_offset() {
        // At the top the thumb sits at the track top; at the bottom, at the end.
        assert_eq!(thumb_top(0.0, 400.0, 80.0, 10.0), 10.0);
        assert_eq!(thumb_top(400.0, 400.0, 80.0, 10.0), 90.0);
        // Mid scroll is halfway along the travel.
        assert_eq!(thumb_top(200.0, 400.0, 80.0, 10.0), 50.0);
        // Degenerate cases clamp to the top.
        assert_eq!(thumb_top(100.0, 0.0, 80.0, 10.0), 10.0);
        assert_eq!(thumb_top(100.0, 400.0, 0.0, 10.0), 10.0);
    }

    #[test]
    fn triple_click_selects_the_whole_line() {
        let text = buffer("first\nsecond\") ;\nthird");
        let mut state = EditorState::default();
        state.select_line(&text, 8); // inside `second`
        assert_eq!(state.selected_text(&text), "second\") ;\n");
        state.select_line(&text, 3); // inside `first`
        assert_eq!(state.selected_text(&text), "first\n");
        // The last line has no trailing newline.
        state.select_line(&text, text.len_chars());
        assert_eq!(state.selected_text(&text), "third");
    }

    #[test]
    fn bracket_pairs_are_nesting_aware() {
        let text = buffer("f(a[1](b))");
        // Caret just after the opening `(` -> matches the outer `)`.
        let (a, b) = bracket_pair(&text, 2).unwrap();
        assert_eq!(text.char_at(a), Some('('));
        assert_eq!(b, 9);
        // Caret after the final `)` -> matches backwards to the outer `(`.
        let (a, b) = bracket_pair(&text, 10).unwrap();
        assert_eq!(a, 9);
        assert_eq!(b, 1);
        assert_eq!(text.char_at(b), Some('('));
        // A caret not next to a bracket yields None.
        assert!(bracket_pair(&text, 0).is_none());
        // Unbalanced brackets yield None.
        let broken = buffer("(a");
        assert!(bracket_pair(&broken, 1).is_none());
    }

    #[test]
    fn undo_and_redo_a_single_insert() {
        let mut text = TextBuffer::new();
        let mut state = EditorState::default();
        state.reset(0);
        state.insert(&mut text, "abc");
        assert_eq!(text.text(), "abc");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "");
        assert!(state.redo(&mut text));
        assert_eq!(text.text(), "abc");
    }

    #[test]
    fn typing_coalesces_into_one_undo_group() {
        let mut text = TextBuffer::new();
        let mut state = EditorState::default();
        state.reset(0);
        state.insert(&mut text, "h");
        state.insert(&mut text, "i");
        assert_eq!(text.text(), "hi");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "");
    }

    #[test]
    fn motion_breaks_typing_coalescing() {
        let mut text = buffer("ab");
        let mut state = EditorState::default();
        state.reset(2);
        state.insert(&mut text, "c");
        state.move_all(&text, Motion::Left, false);
        state.insert(&mut text, "d");
        assert_eq!(text.text(), "abdc");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "abc");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "ab");
    }

    #[test]
    fn multi_caret_edit_is_one_undo_group() {
        let mut text = buffer("aa\nbb");
        let mut state = EditorState::default();
        state.reset(0);
        assert!(state.add_below(&text));
        state.insert(&mut text, "X");
        assert_eq!(text.text(), "Xaa\nXbb");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "aa\nbb");
        assert_eq!(state.cursors.len(), 2);
        assert!(state.redo(&mut text));
        assert_eq!(text.text(), "Xaa\nXbb");
    }

    #[test]
    fn selection_replacement_undoes() {
        let mut text = buffer("hello world");
        let mut state = EditorState::default();
        state.set(6, 11);
        state.insert(&mut text, "rust");
        assert_eq!(text.text(), "hello rust");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "hello world");
    }

    #[test]
    fn selected_text_and_cut() {
        let mut text = buffer("hello world");
        let mut state = EditorState::default();
        state.set(0, 5);
        assert_eq!(state.selected_text(&text), "hello");
        state.delete_selections(&mut text);
        assert_eq!(text.text(), " world");
        assert!(state.undo(&mut text));
        assert_eq!(text.text(), "hello world");
    }
}
