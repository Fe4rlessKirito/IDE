//! Python declaration scanner.

use super::*;

/// Scan Python (`.py`, `.pyi`). Bodies are found by dedent, not braces.
pub fn scan_python(text: &str, path: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = text.lines().collect();
    let code = python_code_lines(text);
    let mut symbols = Vec::new();
    let mut classes: Vec<(usize, String)> = Vec::new();
    let mut in_triple: Option<&str> = None;

    for (index, raw) in lines.iter().enumerate() {
        let line = raw.trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        // Track triple-quoted blocks so docstrings cannot look like code.
        if in_triple.is_none() && (trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''")) {
            let marker = if trimmed.starts_with("\"\"\"") {
                "\"\"\""
            } else {
                "'''"
            };
            // A one-line `"""doc"""` closes immediately.
            if trimmed.matches(marker).count() == 1 {
                in_triple = Some(marker);
            }
            continue;
        }
        if let Some(marker) = in_triple {
            if trimmed.contains(marker) {
                in_triple = None;
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        while let Some((class_indent, _)) = classes.last() {
            if indent <= *class_indent {
                classes.pop();
            } else {
                break;
            }
        }

        let Some(source) = code.get(index).map(|s| s.trim_start()) else {
            continue;
        };
        let (kind, rest) = if let Some(rest) = source.strip_prefix("async def ") {
            ("fn", rest)
        } else if let Some(rest) = source.strip_prefix("def ") {
            ("fn", rest)
        } else if let Some(rest) = source.strip_prefix("class ") {
            ("class", rest)
        } else {
            continue;
        };
        let Some(name) = rest
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .next()
            .filter(|name| !name.is_empty())
        else {
            continue;
        };

        // The body ends at the first non-blank line at or below our indent.
        let mut end = index;
        for (next_index, next_raw) in lines.iter().enumerate().skip(index + 1) {
            let next = next_raw.trim_end();
            if next.trim().is_empty() {
                continue;
            }
            let next_indent = next.len() - next.trim_start().len();
            if next_indent <= indent {
                break;
            }
            end = next_index;
        }

        let qualified = if kind == "fn" {
            match classes.last() {
                Some((_, class)) => format!("{class}::{name}"),
                None => name.to_string(),
            }
        } else {
            name.to_string()
        };
        let signature: String = tidy(trimmed).chars().take(200).collect();
        symbols.push(Symbol {
            name: name.to_string(),
            qualified: qualified.clone(),
            kind: kind.to_string(),
            signature,
            path: path.to_string(),
            line: index + 1,
            end_line: end + 1,
        });
        if kind == "class" {
            classes.push((indent, name.to_string()));
        }
    }
    symbols
}

/// Per-line Python source with comments removed (used only to detect `def` /
/// `class` keywords; indentation is preserved).
fn python_code_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let mut out = String::new();
            let mut quote: Option<char> = None;
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                match quote {
                    Some(q) => {
                        out.push(c);
                        if c == '\\' {
                            if let Some(next) = chars.next() {
                                out.push(next);
                            }
                        } else if c == q {
                            quote = None;
                        }
                    }
                    None => {
                        if c == '#' {
                            break;
                        }
                        if c == '"' || c == '\'' {
                            quote = Some(c);
                        }
                        out.push(c);
                    }
                }
            }
            out
        })
        .collect()
}
