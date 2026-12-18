//! Go declaration scanner.

use super::*;

/// Scan Go (`.go`): `func`, receiver methods, `type` structs/interfaces,
/// `const`/`var`.
pub fn scan_go(text: &str, path: &str) -> Vec<Symbol> {
    let code = clean_go(text);
    let tokens = tokenize(&code);
    let mut items: Vec<RawItem> = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let Token::Word(word) = &tokens[i].1 else {
            i += 1;
            continue;
        };
        match word.as_str() {
            "func" => {
                let mut cursor = i + 1;
                if matches!(tokens.get(cursor), Some((_, Token::Punct('(')))) {
                    let Some(close) = matching_delim(&tokens, cursor, '(', ')') else {
                        i += 1;
                        continue;
                    };
                    cursor = close + 1;
                }
                let Some((_, Token::Word(name))) = tokens.get(cursor) else {
                    i += 1;
                    continue;
                };
                let mut k = cursor + 1;
                // Go generics use square brackets: `func Foo[T any](..)`.
                if matches!(tokens.get(k), Some((_, Token::Punct('[')))) {
                    k = matching_delim(&tokens, k, '[', ']')
                        .map(|x| x + 1)
                        .unwrap_or(k);
                }
                let mut body = None;
                let mut semi = None;
                while let Some((_, token)) = tokens.get(k) {
                    match token {
                        Token::Punct('{') => {
                            body = Some(k);
                            break;
                        }
                        Token::Punct(';') => {
                            semi = Some(k);
                            break;
                        }
                        _ => {}
                    }
                    k += 1;
                }
                let end = body
                    .and_then(|open| matching_delim(&tokens, open, '{', '}'))
                    .or(semi)
                    .unwrap_or(k);
                let stop = body.or(semi).unwrap_or(end);
                items.push(RawItem {
                    kind: "fn".to_string(),
                    name: name.clone(),
                    signature: tokens_text(&tokens, i, stop),
                    line: tokens[i].0,
                    end_line: tokens[end].0,
                    start_tok: i,
                    end_tok: end,
                });
                i = end.max(i + 1);
            }
            "type" => {
                if let Some(mut item) = parse_item(&tokens, i) {
                    item.kind = if item.signature.contains("struct") {
                        "struct".to_string()
                    } else if item.signature.contains("interface") {
                        "interface".to_string()
                    } else {
                        "type".to_string()
                    };
                    i = item.end_tok.max(i + 1);
                    items.push(item);
                } else {
                    i += 1;
                }
            }
            "const" | "var" => {
                if let Some(item) = go_decl(&tokens, i) {
                    i = item.end_tok.max(i + 1);
                    items.push(item);
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }

    // Receiver methods are qualified as `Type::method`.
    items
        .iter()
        .map(|item| {
            let qualified = if item.signature.starts_with("func(") {
                match receiver_type(&item.signature) {
                    Some(recv) => format!("{recv}::{}", item.name),
                    None => item.name.clone(),
                }
            } else {
                item.name.clone()
            };
            Symbol {
                name: item.name.clone(),
                qualified,
                kind: item.kind.clone(),
                signature: item.signature.clone(),
                path: path.to_string(),
                line: item.line,
                end_line: item.end_line,
            }
        })
        .collect()
}

/// A Go `const`/`var` declaration. Go has no semicolons, so stop at the next
/// top-level declaration keyword on a later line instead of over-consuming.
fn go_decl(tokens: &[(usize, Token)], at: usize) -> Option<RawItem> {
    let kind = match &tokens.get(at)?.1 {
        Token::Word(word) => word.clone(),
        _ => return None,
    };
    let name = match tokens.get(at + 1)?.1.clone() {
        Token::Word(name) => name,
        _ => return None,
    };
    let start_line = tokens[at].0;
    let mut depth = 0i32;
    let mut end = at + 1;
    let mut k = at + 2;
    while let Some((line, token)) = tokens.get(k) {
        if *line > start_line && depth == 0 {
            if let Token::Word(word) = token {
                if matches!(
                    word.as_str(),
                    "const" | "var" | "type" | "func" | "import" | "package"
                ) {
                    break;
                }
            }
        }
        match token {
            Token::Punct('{') | Token::Punct('(') | Token::Punct('[') => depth += 1,
            Token::Punct('}') | Token::Punct(')') | Token::Punct(']') => depth -= 1,
            Token::Punct(';') if depth == 0 => {
                end = k;
                break;
            }
            _ => {}
        }
        end = k;
        k += 1;
    }
    Some(RawItem {
        kind,
        name,
        signature: tokens_text(tokens, at, end),
        line: start_line,
        end_line: tokens[end].0,
        start_tok: at,
        end_tok: end,
    })
}

pub(super) fn receiver_type(signature: &str) -> Option<String> {
    let start = signature.find('(')?;
    let end = signature[start..].find(')')? + start;
    signature[start + 1..end]
        .split_whitespace()
        .next_back()
        .map(|name| name.trim_start_matches('*').to_string())
}

/// Go source: comments, strings and raw backtick strings blanked.
fn clean_go(text: &str) -> String {
    clean_c_like(text, true)
}
