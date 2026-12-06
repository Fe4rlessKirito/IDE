//! Property-style test: the rope `TextBuffer` must behave exactly like a plain
//! `String` under a long run of random insert/remove/replace operations. This is
//! the editor's data-integrity check (part of the v1.0 stabilization pass).

use ide_editor::TextBuffer;

/// Tiny deterministic xorshift RNG (no dev-dependency).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map(|(offset, _)| offset)
        .unwrap_or(text.len())
}

fn insert_at(text: &mut String, char_index: usize, with: &str) {
    let at = byte(text, char_index);
    text.insert_str(at, with);
}

fn remove_range(text: &mut String, start: usize, end: usize) {
    let start = byte(text, start);
    let end = byte(text, end);
    text.replace_range(start..end, "");
}

fn replace_range(text: &mut String, start: usize, end: usize, with: &str) {
    let start = byte(text, start);
    let end = byte(text, end);
    text.replace_range(start..end, with);
}

#[test]
fn rope_matches_a_string_under_random_edits() {
    let mut rng = Rng(0x1234_5678_9abc_def0);
    let mut model = String::from("hello world\nsecond line\nthird\n");
    let mut buffer = TextBuffer::from_str(&model);
    let snippets = ["x", "ab", "\n", "héllo", "😀", "    ", "};"];

    for _ in 0..3_000 {
        let len = model.chars().count();
        let start = (rng.next() as usize) % (len + 1);
        match rng.next() % 3 {
            0 => {
                let snippet = snippets[(rng.next() as usize) % snippets.len()];
                insert_at(&mut model, start, snippet);
                buffer.insert(start, snippet);
            }
            1 if start < len => {
                let end = start + 1 + (rng.next() as usize) % (len - start);
                remove_range(&mut model, start, end);
                buffer.remove(start, end);
            }
            _ if start < len => {
                let end = start + 1 + (rng.next() as usize) % (len - start);
                let snippet = snippets[(rng.next() as usize) % snippets.len()];
                replace_range(&mut model, start, end, snippet);
                buffer.replace(start, end, snippet);
            }
            _ => {}
        }

        assert_eq!(buffer.text(), model, "text diverged after edit at {start}");
        assert_eq!(buffer.len_chars(), model.chars().count());
        assert_eq!(
            buffer.len_lines(),
            model.chars().filter(|c| *c == '\n').count() + 1
        );
    }
}

#[test]
fn slice_and_lines_agree_with_the_model() {
    let text = "alpha\nbeta\ngamma";
    let buffer = TextBuffer::from_str(text);
    assert_eq!(buffer.slice(0, 5), "alpha");
    assert_eq!(buffer.slice(6, 10), "beta");
    assert_eq!(buffer.line(0), "alpha");
    assert_eq!(buffer.line(2), "gamma");
    assert_eq!(buffer.char_to_line(buffer.line_to_char(2)), 2);
}

#[test]
fn undo_redo_reverses_edits() {
    let mut buffer = TextBuffer::from_str("one two");
    buffer.replace(4, 7, "three");
    assert_eq!(buffer.text(), "one three");
    assert_eq!(buffer.undo(), Some(7));
    assert_eq!(buffer.text(), "one two");
    assert_eq!(buffer.redo(), Some(9));
    assert_eq!(buffer.text(), "one three");
}
