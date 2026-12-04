use crate::buffer::TextBuffer;

/// Zero-based line and column, both in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    pub line: usize,
    pub col: usize,
}

impl Cursor {
    pub fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }

    pub fn clamp(&mut self, buffer: &TextBuffer) {
        let last_line = buffer.len_lines().saturating_sub(1);
        self.line = self.line.min(last_line);
        self.col = self.col.min(buffer.line_len(self.line));
    }

    pub fn char_index(&self, buffer: &TextBuffer) -> usize {
        buffer.line_to_char(self.line) + self.col
    }

    pub fn from_char_index(buffer: &TextBuffer, index: usize) -> Self {
        let index = index.min(buffer.len_chars());
        let line = buffer.char_to_line(index);
        let col = index - buffer.line_to_char(line);
        Self { line, col }
    }

    pub fn move_left(&mut self, buffer: &TextBuffer) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.line > 0 {
            self.line -= 1;
            self.col = buffer.line_len(self.line);
        }
    }

    pub fn move_right(&mut self, buffer: &TextBuffer) {
        if self.col < buffer.line_len(self.line) {
            self.col += 1;
        } else if self.line + 1 < buffer.len_lines() {
            self.line += 1;
            self.col = 0;
        }
    }

    pub fn move_up(&mut self, buffer: &TextBuffer) {
        if self.line > 0 {
            self.line -= 1;
            self.clamp(buffer);
        }
    }

    pub fn move_down(&mut self, buffer: &TextBuffer) {
        if self.line + 1 < buffer.len_lines() {
            self.line += 1;
            self.clamp(buffer);
        }
    }

    pub fn move_line_start(&mut self) {
        self.col = 0;
    }

    pub fn move_line_end(&mut self, buffer: &TextBuffer) {
        self.col = buffer.line_len(self.line);
    }
}

/// An anchor plus a moving head. The normalized range is in character indices.
#[derive(Debug, Clone, Copy, Default)]
pub struct Selection {
    pub anchor: Cursor,
    pub head: Cursor,
}

impl Selection {
    pub fn caret(cursor: Cursor) -> Self {
        Self {
            anchor: cursor,
            head: cursor,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    pub fn range(&self, buffer: &TextBuffer) -> (usize, usize) {
        let a = self.anchor.char_index(buffer);
        let b = self.head.char_index(buffer);
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    }
}
