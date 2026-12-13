//! Small, dependency-free syntax highlighter for the editor.
//!
//! It is intentionally a tokenizer, not a parser: good enough to make Rust,
//! JSON, TOML and Markdown readable, and cheap enough to run per frame.

use std::path::Path;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId};

use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    Json,
    Toml,
    Markdown,
    Plain,
}

impl Language {
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "rs" => Language::Rust,
            "json" | "jsonc" => Language::Json,
            "toml" => Language::Toml,
            "md" | "markdown" => Language::Markdown,
            _ => Language::Plain,
        }
    }
}

pub fn highlight(text: &str, language: Language) -> LayoutJob {
    let font = FontId::monospace(13.0);
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;

    let mut cursor = 0usize;
    while cursor < text.len() {
        let (mut end, color) = next_token(text, cursor, language);
        end = end.clamp(cursor + 1, text.len());
        while end < text.len() && !text.is_char_boundary(end) {
            end += 1;
        }
        job.append(
            &text[cursor..end],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
        cursor = end;
    }

    job
}

fn next_token(text: &str, i: usize, language: Language) -> (usize, Color32) {
    match language {
        Language::Rust => rust_token(text, i),
        Language::Json => json_token(text, i),
        Language::Toml => toml_token(text, i),
        Language::Markdown => markdown_token(text, i),
        Language::Plain => {
            let end = text[i..]
                .find('\n')
                .map(|offset| i + offset)
                .unwrap_or(text.len());
            (end.max(i + 1), theme::TEXT)
        }
    }
}

fn rust_token(text: &str, i: usize) -> (usize, Color32) {
    let rest = &text[i..];

    if rest.starts_with("//") {
        return (line_end(text, i), theme::SYN_COMMENT);
    }
    if rest.starts_with("/*") {
        let end = text[i + 2..]
            .find("*/")
            .map(|offset| i + 2 + offset + 2)
            .unwrap_or(text.len());
        return (end, theme::SYN_COMMENT);
    }
    if rest.starts_with('"') {
        return (string_end(text, i, b'"'), theme::SYN_STRING);
    }
    if rest.starts_with('\'') {
        // Char literal, not a lifetime (`'a`).
        if let Some(offset) = text[i + 1..].find('\'') {
            if offset <= 4 && !text[i + 1..i + 1 + offset].contains('\n') {
                return (i + 1 + offset + 1, theme::SYN_STRING);
            }
        }
        return (i + 1, theme::TEXT);
    }

    let ch = rest.chars().next().unwrap();
    if ch.is_ascii_digit() {
        return (number_end(text, i), theme::SYN_NUMBER);
    }
    if ch.is_alphabetic() || ch == '_' {
        let end = ident_end(text, i);
        let word = &text[i..end];
        if is_rust_keyword(word) {
            return (end, theme::SYN_KEYWORD);
        }
        if word.chars().next().is_some_and(char::is_uppercase) {
            return (end, theme::SYN_TYPE);
        }
        return (end, theme::TEXT);
    }

    (i + ch.len_utf8(), theme::TEXT)
}

fn json_token(text: &str, i: usize) -> (usize, Color32) {
    let rest = &text[i..];

    if rest.starts_with('"') {
        let end = string_end(text, i, b'"');
        let following = text[end..].trim_start();
        let is_key = following.starts_with(':');
        return (
            end,
            if is_key {
                theme::SYN_KEY
            } else {
                theme::SYN_STRING
            },
        );
    }

    let ch = rest.chars().next().unwrap();
    if ch.is_ascii_digit() || (ch == '-' && rest[1..].starts_with(|c: char| c.is_ascii_digit())) {
        return (number_end(text, i), theme::SYN_NUMBER);
    }
    if ch.is_alphabetic() {
        let end = ident_end(text, i);
        let word = &text[i..end];
        if matches!(word, "true" | "false" | "null") {
            return (end, theme::SYN_KEYWORD);
        }
        return (end, theme::TEXT);
    }

    (i + ch.len_utf8(), theme::TEXT)
}

fn toml_token(text: &str, i: usize) -> (usize, Color32) {
    let rest = &text[i..];

    if rest.starts_with('#') {
        return (line_end(text, i), theme::SYN_COMMENT);
    }
    if rest.starts_with('"') {
        return (string_end(text, i, b'"'), theme::SYN_STRING);
    }
    if rest.starts_with('\'') {
        return (string_end(text, i, b'\''), theme::SYN_STRING);
    }
    if rest.starts_with('[') {
        let end = rest
            .find(']')
            .map(|offset| i + offset + 1)
            .unwrap_or(text.len());
        return (end, theme::SYN_TYPE);
    }

    let ch = rest.chars().next().unwrap();
    if ch.is_ascii_digit() {
        return (number_end(text, i), theme::SYN_NUMBER);
    }
    if ch.is_alphabetic() {
        let end = ident_end(text, i);
        if matches!(&text[i..end], "true" | "false") {
            return (end, theme::SYN_KEYWORD);
        }
        return (end, theme::TEXT);
    }

    (i + ch.len_utf8(), theme::TEXT)
}

fn markdown_token(text: &str, i: usize) -> (usize, Color32) {
    let rest = &text[i..];
    let at_line_start = i == 0 || text.as_bytes()[i - 1] == b'\n';

    if at_line_start && rest.starts_with('#') {
        return (line_end(text, i), theme::SYN_HEADING);
    }
    if rest.starts_with('`') {
        let end = text[i + 1..]
            .find('`')
            .map(|offset| i + 1 + offset + 1)
            .unwrap_or(text.len());
        return (end, theme::SYN_STRING);
    }
    if rest.starts_with("**") {
        let end = text[i + 2..]
            .find("**")
            .map(|offset| i + 2 + offset + 2)
            .unwrap_or(text.len());
        return (end, theme::SYN_KEYWORD);
    }

    (line_end(text, i).max(i + 1), theme::TEXT)
}

fn line_end(text: &str, i: usize) -> usize {
    text[i..]
        .find('\n')
        .map(|offset| i + offset)
        .unwrap_or(text.len())
}

fn ident_end(text: &str, i: usize) -> usize {
    let mut end = i;
    for (offset, ch) in text[i..].char_indices() {
        if ch.is_alphanumeric() || ch == '_' {
            end = i + offset + ch.len_utf8();
        } else {
            break;
        }
    }
    end.max(i + 1)
}

fn number_end(text: &str, i: usize) -> usize {
    let mut end = i;
    for (offset, ch) in text[i..].char_indices() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-') {
            end = i + offset + ch.len_utf8();
        } else {
            break;
        }
    }
    end.max(i + 1)
}

fn string_end(text: &str, i: usize, quote: u8) -> usize {
    let bytes = text.as_bytes();
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'\n' => return j,
            byte if byte == quote => return j + 1,
            _ => j += 1,
        }
    }
    text.len()
}

fn is_rust_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "yield"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors(job: &LayoutJob) -> Vec<Color32> {
        job.sections
            .iter()
            .map(|section| section.format.color)
            .collect()
    }

    #[test]
    fn highlights_rust_keywords_and_strings() {
        let job = highlight("fn main() { println!(\"hi\"); }", Language::Rust);
        let colors = colors(&job);
        assert!(colors.contains(&theme::SYN_KEYWORD));
        assert!(colors.contains(&theme::SYN_STRING));
        assert_eq!(job.text, "fn main() { println!(\"hi\"); }");
    }

    #[test]
    fn json_keys_differ_from_values() {
        let job = highlight(r#"{"key": "value"}"#, Language::Json);
        let colors = colors(&job);
        assert!(colors.contains(&theme::SYN_KEY));
        assert!(colors.contains(&theme::SYN_STRING));
    }

    #[test]
    fn language_detection() {
        assert_eq!(Language::from_path(Path::new("a.rs")), Language::Rust);
        assert_eq!(Language::from_path(Path::new("a.json")), Language::Json);
        assert_eq!(Language::from_path(Path::new("a.toml")), Language::Toml);
        assert_eq!(Language::from_path(Path::new("a.md")), Language::Markdown);
        assert_eq!(Language::from_path(Path::new("a.txt")), Language::Plain);
    }

    #[test]
    fn fuzzed_text_highlights_without_panicking() {
        // Deterministic xorshift over a soup of quotes, comments, numbers and
        // multi-byte chars; the tokenizer must never slice mid-character.
        let mut state = 0x0123_4567_89ab_cdefu64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabet: Vec<char> = "fn let // /* */ \"'`0x1F_9aé布中\\\n\t {}[]()<>:=+-*#"
            .chars()
            .collect();
        for language in [
            Language::Rust,
            Language::Json,
            Language::Toml,
            Language::Markdown,
            Language::Plain,
        ] {
            for _ in 0..200 {
                let len = (next() % 300) as usize;
                let text: String = (0..len)
                    .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                    .collect();
                let job = highlight(&text, language);
                // Every section must reference a valid byte range.
                for section in &job.sections {
                    assert!(
                        section.byte_range.start <= section.byte_range.end,
                        "bad section range {:?}",
                        section.byte_range
                    );
                    assert!(section.byte_range.end <= text.len());
                }
            }
        }
    }
}
