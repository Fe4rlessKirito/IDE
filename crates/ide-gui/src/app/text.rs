//! Text primitives: char<->line/column conversions, find matches, and LSP UTF-16 diff/position helpers.

/// Char index for a 1-based (line, column) cursor.
pub(super) fn char_index(text: &str, (line, column): (usize, usize)) -> usize {
    let mut index = 0;
    for (i, part) in text.split('\n').enumerate() {
        if i + 1 == line {
            return index + (column.saturating_sub(1)).min(part.chars().count());
        }
        index += part.chars().count() + 1;
    }
    text.chars().count()
}

/// Diff `old` → `new` as a single range replacement (common prefix/suffix).
/// `None` when the texts are equal.
pub(super) fn diff_change(old: &str, new: &str) -> Option<crate::lsp::TextChange> {
    if old == new {
        return None;
    }
    let a: Vec<char> = old.chars().collect();
    let b: Vec<char> = new.chars().collect();
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let old_end = a.len() - suffix;
    let new_end = b.len() - suffix;
    let start = position_in(old, prefix);
    let end = position_in(old, old_end);
    let text: String = b[prefix..new_end].iter().collect();
    Some(crate::lsp::TextChange {
        range: ide_lsp::Range { start, end },
        text,
    })
}

/// LSP position (0-based line, UTF-16 character) for a char index.
pub(super) fn position_in(text: &str, index: usize) -> ide_lsp::Position {
    let mut line = 0u32;
    let mut character = 0u32;
    if index == 0 {
        return ide_lsp::Position { line, character };
    }
    for (idx, ch) in text.chars().enumerate() {
        if idx == index {
            break;
        }
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16() as u32;
        }
    }
    ide_lsp::Position { line, character }
}

/// 1-based (line, column) for a char index.
pub(super) fn line_col_from_index(text: &str, char_index: usize) -> (usize, usize) {
    let mut remaining = char_index;
    for (i, part) in text.split('\n').enumerate() {
        let len = part.chars().count();
        if remaining <= len {
            return (i + 1, remaining + 1);
        }
        remaining -= len + 1;
    }
    let line = text.split('\n').count();
    let column = text
        .rsplit('\n')
        .next()
        .map(|part| part.chars().count())
        .unwrap_or(0);
    (line, column + 1)
}

/// Case-insensitive (ASCII/simple-fold) char equality.
pub(super) fn chars_eq(a: char, b: char, case_sensitive: bool) -> bool {
    a == b || (!case_sensitive && a.to_lowercase().eq(b.to_lowercase()))
}

/// All non-overlapping matches of `query` in `text`, as char ranges.
pub(super) fn find_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    let hay: Vec<char> = text.chars().collect();
    let needle: Vec<char> = query.chars().collect();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if (0..needle.len()).all(|k| chars_eq(hay[i + k], needle[k], case_sensitive)) {
            out.push((i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}
