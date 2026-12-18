//! A custom, multi-cursor code editor surface.
//!
//! Rendering uses an epaint `Galley` (so the existing syntax highlighter still
//! applies); text lives in a rope-backed [`TextBuffer`] and editing goes through
//! a small cursor model that supports several carets/selections. It is the
//! **only** editor.

mod view;

pub use view::show;
#[cfg(test)]
mod tests;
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
