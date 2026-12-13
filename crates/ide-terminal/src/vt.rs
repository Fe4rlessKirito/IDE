//! A small VT screen: enough of a terminal emulator to render shell output
//! faithfully (text, colours, cursor movement, erasing, scrollback).
//!
//! The parser is hand-written so the crate has no parser dependency. It covers
//! the control sequences real shells and build tools emit: CR/LF/BS/TAB, SGR
//! colours (16/256/true-color), cursor addressing and movement, erase in
//! line/display, and scroll. Unknown sequences are ignored rather than printed.

use std::collections::VecDeque;

const MAX_SCROLLBACK: usize = 5_000;

/// A colour from an SGR sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    /// A palette index (0–255).
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Rendition attributes for a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

impl Style {
    pub fn is_plain(&self) -> bool {
        *self == Style::default()
    }
}

/// One character cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: Style::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

/// The terminal grid plus scrollback.
pub struct Screen {
    cols: usize,
    rows: usize,
    cells: Vec<Cell>,
    row: usize,
    col: usize,
    style: Style,
    wrap_pending: bool,
    cursor_visible: bool,
    scrollback: VecDeque<Vec<Cell>>,

    state: State,
    params: Vec<u16>,
    current: Option<u16>,
    csi_private: bool,
    utf8: Vec<u8>,
    saved: (usize, usize),
    pending_responses: Vec<Vec<u8>>,
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            cells: vec![Cell::default(); cols * rows],
            row: 0,
            col: 0,
            style: Style::default(),
            wrap_pending: false,
            cursor_visible: true,
            scrollback: VecDeque::new(),
            state: State::Ground,
            params: Vec::new(),
            current: None,
            csi_private: false,
            utf8: Vec::new(),
            saved: (0, 0),
            pending_responses: Vec::new(),
        }
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    pub fn total_rows(&self) -> usize {
        self.scrollback.len() + self.rows
    }

    /// Consume any replies the emulator owes the program (cursor-position
    /// reports, device attributes). Windows ConPTY waits on these before it
    /// starts producing real output.
    pub fn take_responses(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_responses)
    }

    /// A padded copy of the row at `abs` (0 = oldest scrollback line).
    pub fn row_cells(&self, abs: usize) -> Vec<Cell> {
        if abs < self.scrollback.len() {
            let mut row = self.scrollback[abs].clone();
            row.resize(self.cols, Cell::default());
            row
        } else {
            let row = abs - self.scrollback.len();
            if row < self.rows {
                self.cells[row * self.cols..(row + 1) * self.cols].to_vec()
            } else {
                vec![Cell::default(); self.cols]
            }
        }
    }

    /// Freeze the current top line into scrollback and shift everything up.
    fn scroll_up(&mut self) {
        let top: Vec<Cell> = self.cells[..self.cols].to_vec();
        self.scrollback.push_back(top);
        while self.scrollback.len() > MAX_SCROLLBACK {
            self.scrollback.pop_front();
        }
        self.cells.drain(..self.cols);
        self.cells.resize(self.cols * self.rows, Cell::default());
    }

    fn blank_row(&mut self, row: usize) {
        let start = row * self.cols;
        for cell in &mut self.cells[start..start + self.cols] {
            *cell = Cell::default();
        }
    }

    fn linefeed(&mut self) {
        if self.row + 1 >= self.rows {
            self.scroll_up();
        } else {
            self.row += 1;
        }
        self.wrap_pending = false;
    }

    fn crlf(&mut self) {
        self.col = 0;
        self.linefeed();
    }

    fn print(&mut self, ch: char) {
        if self.wrap_pending {
            self.crlf();
        }
        if self.col >= self.cols {
            self.crlf();
        }
        let index = self.row * self.cols + self.col;
        self.cells[index] = Cell {
            ch,
            style: self.style,
        };
        if self.col + 1 >= self.cols {
            self.wrap_pending = true;
        } else {
            self.col += 1;
        }
    }

    fn carry_return(&mut self) {
        self.col = 0;
        self.wrap_pending = false;
    }

    fn backspace(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        }
    }

    fn tab(&mut self) {
        let next = (self.col / 8 + 1) * 8;
        self.col = next.min(self.cols - 1);
    }

    fn goto(&mut self, row: usize, col: usize) {
        self.row = row.min(self.rows - 1);
        self.col = col.min(self.cols - 1);
        self.wrap_pending = false;
    }

    fn move_up(&mut self, n: usize) {
        self.row = self.row.saturating_sub(n);
    }

    fn move_down(&mut self, n: usize) {
        self.row = (self.row + n).min(self.rows - 1);
    }

    fn move_left(&mut self, n: usize) {
        self.col = self.col.saturating_sub(n);
        self.wrap_pending = false;
    }

    fn move_right(&mut self, n: usize) {
        self.col = (self.col + n).min(self.cols - 1);
        self.wrap_pending = false;
    }

    fn erase_display(&mut self, mode: u16) {
        match mode {
            0 => {
                for col in self.col..self.cols {
                    self.cells[self.row * self.cols + col] = Cell::default();
                }
                for row in self.row + 1..self.rows {
                    self.blank_row(row);
                }
            }
            1 => {
                for row in 0..self.row {
                    self.blank_row(row);
                }
                for col in 0..=self.col.min(self.cols - 1) {
                    self.cells[self.row * self.cols + col] = Cell::default();
                }
            }
            _ => {
                for row in 0..self.rows {
                    self.blank_row(row);
                }
            }
        }
    }

    fn erase_line(&mut self, mode: u16) {
        let base = self.row * self.cols;
        match mode {
            0 => {
                for col in self.col..self.cols {
                    self.cells[base + col] = Cell::default();
                }
            }
            1 => {
                for col in 0..=self.col.min(self.cols - 1) {
                    self.cells[base + col] = Cell::default();
                }
            }
            _ => self.blank_row(self.row),
        }
    }

    fn erase_chars(&mut self, n: usize) {
        let base = self.row * self.cols;
        let end = (self.col + n).min(self.cols);
        for col in self.col..end {
            self.cells[base + col] = Cell::default();
        }
    }

    fn insert_chars(&mut self, n: usize) {
        let base = self.row * self.cols;
        let n = n.min(self.cols - self.col);
        for col in (self.col..self.cols).rev() {
            let src = if col >= self.col + n {
                self.cells[base + col - n]
            } else {
                Cell::default()
            };
            self.cells[base + col] = src;
        }
    }

    fn delete_chars(&mut self, n: usize) {
        let base = self.row * self.cols;
        let n = n.min(self.cols - self.col);
        for col in self.col..self.cols {
            let src = if col + n < self.cols {
                self.cells[base + col + n]
            } else {
                Cell::default()
            };
            self.cells[base + col] = src;
        }
    }

    fn insert_lines(&mut self, n: usize) {
        let n = n.min(self.rows - self.row);
        if n == 0 {
            return;
        }
        let at = self.row * self.cols;
        for _ in 0..n * self.cols {
            self.cells.insert(at, Cell::default());
        }
        self.cells.truncate(self.cols * self.rows);
    }

    fn delete_lines(&mut self, n: usize) {
        let n = n.min(self.rows - self.row);
        if n == 0 {
            return;
        }
        let at = self.row * self.cols;
        let end = (self.row + n) * self.cols;
        self.cells.drain(at..end);
        self.cells.resize(self.cols * self.rows, Cell::default());
    }

    fn sgr(&mut self, params: &[u16]) {
        if params.is_empty() {
            self.style = Style::default();
            return;
        }
        let mut i = 0;
        while i < params.len() {
            match params[i] {
                0 => self.style = Style::default(),
                1 => self.style.bold = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                22 => self.style.bold = false,
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                30..=37 => self.style.fg = Color::Indexed((params[i] - 30) as u8),
                39 => self.style.fg = Color::Default,
                40..=47 => self.style.bg = Color::Indexed((params[i] - 40) as u8),
                49 => self.style.bg = Color::Default,
                90..=97 => self.style.fg = Color::Indexed((params[i] - 90 + 8) as u8),
                100..=107 => self.style.bg = Color::Indexed((params[i] - 100 + 8) as u8),
                38 | 48 => {
                    let slot = params[i];
                    match params.get(i + 1).copied() {
                        Some(5) => {
                            if let Some(index) = params.get(i + 2).copied() {
                                let color = Color::Indexed(index.min(255) as u8);
                                if slot == 38 {
                                    self.style.fg = color;
                                } else {
                                    self.style.bg = color;
                                }
                            }
                            i += 3;
                            continue;
                        }
                        Some(2) => {
                            if let (Some(r), Some(g), Some(b)) = (
                                params.get(i + 2).copied(),
                                params.get(i + 3).copied(),
                                params.get(i + 4).copied(),
                            ) {
                                let color = Color::Rgb(
                                    r.min(255) as u8,
                                    g.min(255) as u8,
                                    b.min(255) as u8,
                                );
                                if slot == 38 {
                                    self.style.fg = color;
                                } else {
                                    self.style.bg = color;
                                }
                            }
                            i += 5;
                            continue;
                        }
                        _ => {}
                    }
                    i += 1;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn csi(&mut self, final_byte: u8, params: &[u16], private: bool) {
        let p = |i: usize, default: u16| -> usize {
            params
                .get(i)
                .copied()
                .filter(|value| *value != 0)
                .unwrap_or(default)
                .max(1) as usize
        };

        match final_byte {
            b'm' => self.sgr(params),
            b'H' | b'f' => {
                let row = p(0, 1) - 1;
                let col = p(1, 1) - 1;
                self.goto(row, col);
            }
            b'A' => self.move_up(p(0, 1)),
            b'B' => self.move_down(p(0, 1)),
            b'C' => self.move_right(p(0, 1)),
            b'D' => self.move_left(p(0, 1)),
            b'E' => {
                self.move_down(p(0, 1));
                self.col = 0;
            }
            b'F' => {
                self.move_up(p(0, 1));
                self.col = 0;
            }
            b'G' => self.goto(self.row, p(0, 1) - 1),
            b'd' => self.goto(p(0, 1) - 1, self.col),
            b'J' => self.erase_display(params.first().copied().unwrap_or(0)),
            b'K' => self.erase_line(params.first().copied().unwrap_or(0)),
            b'X' => self.erase_chars(p(0, 1)),
            b'@' => self.insert_chars(p(0, 1)),
            b'P' => self.delete_chars(p(0, 1)),
            b'L' => self.insert_lines(p(0, 1)),
            b'M' => self.delete_lines(p(0, 1)),
            b'h' | b'l' => {
                if private && params.first().copied() == Some(25) {
                    self.cursor_visible = final_byte == b'h';
                }
            }
            b's' => self.saved = (self.row, self.col),
            b'u' => {
                let (row, col) = self.saved;
                self.goto(row, col);
            }
            b'n' => match params.first().copied().unwrap_or(0) {
                // Device status report: reply with the cursor position.
                6 => {
                    let report = format!("\x1b[{};{}R", self.row + 1, self.col + 1);
                    self.pending_responses.push(report.into_bytes());
                }
                // Device status: "ready".
                5 => self.pending_responses.push(b"\x1b[0n".to_vec()),
                _ => {}
            },
            // Device attributes: claim a plain VT100 with ANSI colour.
            b'c' => self.pending_responses.push(b"\x1b[?1;2c".to_vec()),
            _ => {}
        }
    }

    fn control(&mut self, byte: u8) {
        match byte {
            0x08 => self.backspace(),
            0x09 => self.tab(),
            0x0a..=0x0c => {
                // LF moves down but (in raw VT) keeps the column; shells send CR
                // as well, so this matches what people see.
                self.linefeed();
            }
            0x0d => self.carry_return(),
            0x07 => {}
            _ => {}
        }
    }

    fn text_byte(&mut self, byte: u8) {
        self.utf8.push(byte);
        match std::str::from_utf8(&self.utf8) {
            Ok(text) => {
                let chars: Vec<char> = text.chars().collect();
                self.utf8.clear();
                for ch in chars {
                    self.print(ch);
                }
            }
            Err(err) if err.error_len().is_none() && self.utf8.len() < 4 => {
                // Incomplete multi-byte sequence: wait for more bytes.
            }
            Err(_) => self.utf8.clear(),
        }
    }

    fn advance(&mut self, byte: u8) {
        match self.state {
            State::Ground => match byte {
                0x1b => self.state = State::Escape,
                0x00..=0x1f => self.control(byte),
                _ => self.text_byte(byte),
            },
            State::Escape => {
                self.state = State::Ground;
                match byte {
                    b'[' => {
                        self.state = State::Csi;
                        self.params.clear();
                        self.current = None;
                        self.csi_private = false;
                    }
                    b']' => self.state = State::Osc,
                    b'P' | b'_' | b'^' => self.state = State::Osc,
                    b'7' => self.saved = (self.row, self.col),
                    b'8' => {
                        let (row, col) = self.saved;
                        self.goto(row, col);
                    }
                    _ => {}
                }
            }
            State::Csi => {
                if byte.is_ascii_digit() {
                    let value = self.current.unwrap_or(0).saturating_mul(10);
                    self.current = Some(value.saturating_add((byte - b'0') as u16));
                } else if byte == b';' {
                    self.params.push(self.current.take().unwrap_or(0));
                } else if byte == b'?' {
                    self.csi_private = true;
                } else if (0x40..=0x7e).contains(&byte) {
                    if let Some(value) = self.current.take() {
                        self.params.push(value);
                    }
                    let params = std::mem::take(&mut self.params);
                    let private = self.csi_private;
                    self.csi(byte, &params, private);
                    self.state = State::Ground;
                } else if (0x20..=0x2f).contains(&byte) {
                    // Intermediate byte: ignored.
                } else {
                    self.state = State::Ground;
                }
            }
            State::Osc => {
                if byte == 0x07 {
                    self.state = State::Ground;
                } else if byte == 0x1b {
                    self.state = State::OscEscape;
                }
            }
            State::OscEscape => {
                self.state = if byte == b'\\' {
                    State::Ground
                } else {
                    State::Osc
                };
            }
        }
    }

    /// Feed raw bytes from the pty.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.advance(byte);
        }
    }

    /// Resize the grid, preserving as much content as fits.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        if cols == self.cols && rows == self.rows {
            return;
        }
        let mut cells = vec![Cell::default(); cols * rows];
        for row in 0..rows.min(self.rows) {
            for col in 0..cols.min(self.cols) {
                cells[row * cols + col] = self.cells[row * self.cols + col];
            }
        }
        for line in self.scrollback.iter_mut() {
            line.resize(cols, Cell::default());
        }
        self.cells = cells;
        self.cols = cols;
        self.rows = rows;
        self.row = self.row.min(rows - 1);
        self.col = self.col.min(cols - 1);
        self.wrap_pending = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(screen: &Screen, row: usize) -> String {
        screen
            .row_cells(screen.scrollback_len() + row)
            .iter()
            .map(|cell| cell.ch)
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn prints_text_and_newlines() {
        let mut screen = Screen::new(20, 3);
        screen.feed(b"hi\r\nyo");
        assert_eq!(text(&screen, 0), "hi");
        assert_eq!(text(&screen, 1), "yo");
    }

    #[test]
    fn wraps_at_the_last_column() {
        let mut screen = Screen::new(5, 3);
        screen.feed(b"abcdef");
        assert_eq!(text(&screen, 0), "abcde");
        assert_eq!(text(&screen, 1), "f");
    }

    #[test]
    fn applies_sgr_colours_and_resets() {
        let mut screen = Screen::new(10, 2);
        screen.feed(b"\x1b[31mred\x1b[0mplain");
        let row = screen.row_cells(0);
        assert_eq!(row[0].ch, 'r');
        assert_eq!(row[0].style.fg, Color::Indexed(1));
        assert_eq!(row[3].style.fg, Color::Default);
    }

    #[test]
    fn supports_256_and_truecolor() {
        let mut screen = Screen::new(10, 2);
        screen.feed(b"\x1b[38;5;196mA\x1b[38;2;10;20;30mB");
        let row = screen.row_cells(0);
        assert_eq!(row[0].style.fg, Color::Indexed(196));
        assert_eq!(row[1].style.fg, Color::Rgb(10, 20, 30));
    }

    #[test]
    fn moves_the_cursor_and_erases() {
        let mut screen = Screen::new(10, 3);
        screen.feed(b"hello\x1b[2K");
        assert_eq!(text(&screen, 0), "");
        screen.feed(b"\x1b[3;4HX");
        assert_eq!(screen.row_cells(2)[3].ch, 'X');
    }

    #[test]
    fn scrolls_into_scrollback() {
        let mut screen = Screen::new(10, 2);
        screen.feed(b"a\r\nb\r\nc");
        assert_eq!(text(&screen, 0), "b");
        assert_eq!(text(&screen, 1), "c");
        assert_eq!(screen.scrollback_len(), 1);
        // Absolute row 0 is the scrolled-off line.
        let abs0: String = screen
            .row_cells(0)
            .iter()
            .map(|c| c.ch)
            .collect::<String>()
            .trim_end()
            .to_string();
        assert_eq!(abs0, "a");
    }

    #[test]
    fn backspace_and_carriage_return() {
        let mut screen = Screen::new(10, 2);
        screen.feed(b"abc\x08X");
        assert_eq!(text(&screen, 0), "abX");
        screen.feed(b"\rZ");
        assert_eq!(text(&screen, 0), "ZbX");
    }

    #[test]
    fn hides_and_shows_cursor() {
        let mut screen = Screen::new(10, 2);
        screen.feed(b"\x1b[?25l");
        assert!(!screen.cursor_visible());
        screen.feed(b"\x1b[?25h");
        assert!(screen.cursor_visible());
    }

    #[test]
    fn resize_preserves_content() {
        let mut screen = Screen::new(10, 2);
        screen.feed(b"hello");
        screen.resize(20, 4);
        assert_eq!(text(&screen, 0), "hello");
        assert_eq!(screen.cols(), 20);
        assert_eq!(screen.rows(), 4);
    }

    #[test]
    fn fuzzed_bytes_never_panic_and_keep_the_grid_valid() {
        // Deterministic xorshift so a failure is reproducible.
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        // A pile of hostile control sequences, including out-of-range params and
        // editing operations at the grid edges.
        let hostile: &[u8] = b"\x1b[999;999H\x1b[999L\x1b[999M\x1b[999X\x1b[999P\x1b[999@\
            \x1b[?25l\x1b[38;5;999;48;2;9;9;9m\x1b[0m\x1bM\x1bD\x1bE\x1b[999A\x1b[999B\
            \x1b[999C\x1b[999D\x1b[2J\x1b[1K\x1b[2K\x1b[0J\x1b[999;1H";
        for round in 0..120 {
            let cols = 1 + (next() % 14) as usize;
            let rows = 1 + (next() % 7) as usize;
            let mut screen = Screen::new(cols, rows);
            let mut bytes = Vec::with_capacity(4096);
            for _ in 0..4000 {
                bytes.push((next() & 0xff) as u8);
            }
            screen.feed(&bytes);
            screen.feed(hostile);
            screen.feed("héllo 布 🌍\r\n".as_bytes());

            assert_eq!(screen.cols(), cols);
            assert_eq!(screen.rows(), rows);
            let (row, col) = screen.cursor();
            assert!(
                row < rows && col < cols,
                "round {round}: cursor {row},{col} out of {rows}x{cols}"
            );
            // Every absolute row must render without panicking, at the requested
            // width.
            for abs in 0..screen.total_rows() {
                assert_eq!(screen.row_cells(abs).len(), cols);
            }
            // Both shrinking and growing are safe.
            screen.resize(1, 1);
            let (row, col) = screen.cursor();
            assert!(row < 1 && col < 1);
            screen.resize(200, 50);
            screen.resize(3, 2);
            let (row, col) = screen.cursor();
            assert!(row < 2 && col < 3);
        }
    }
}
