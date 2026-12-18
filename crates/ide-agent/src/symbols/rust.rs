//! Rust declaration scanner.

use super::*;

/// Scan Rust source for declarations, with their line ranges.
pub fn scan_rust(text: &str, path: &str) -> Vec<Symbol> {
    let code = clean(text);
    let tokens = tokenize(&code);
    let mut items: Vec<RawItem> = Vec::new();

    let mut i = 0usize;
    while i < tokens.len() {
        let Token::Word(word) = &tokens[i].1 else {
            i += 1;
            continue;
        };
        if !ITEM_KEYWORDS.contains(&word.as_str()) {
            i += 1;
            continue;
        }
        // `const fn` is a function, not a constant; `impl` has no simple name.
        if (word == "const" || word == "static")
            && matches!(tokens.get(i + 1), Some((_, Token::Word(w))) if w == "fn")
        {
            i += 1;
            continue;
        }
        if let Some(item) = parse_item(&tokens, i) {
            // `impl` and `mod` bodies contain items of their own, so keep
            // scanning inside them; other declarations are skipped whole.
            let nested = item.kind == "impl" || item.kind == "mod";
            i = if nested {
                i + 1
            } else {
                item.end_tok.max(i + 1)
            };
            items.push(item);
        } else {
            i += 1;
        }
    }

    // `impl` targets, for qualified names.
    let impls: Vec<(String, usize, usize)> = items
        .iter()
        .filter(|item| item.kind == "impl" && !item.name.is_empty())
        .map(|item| (item.name.clone(), item.start_tok, item.end_tok))
        .collect();

    let mut out = Vec::new();
    for item in &items {
        if item.kind == "impl" {
            continue;
        }
        let mut qualified = item.name.clone();
        let mut best_span = usize::MAX;
        for (target, start, end) in &impls {
            if item.start_tok > *start && item.end_tok < *end && end - start < best_span {
                best_span = end - start;
                qualified = format!("{target}::{}", item.name);
            }
        }
        out.push(Symbol {
            name: item.name.clone(),
            qualified,
            kind: item.kind.clone(),
            signature: item.signature.clone(),
            path: path.to_string(),
            line: item.line,
            end_line: item.end_line,
        });
    }
    out
}
