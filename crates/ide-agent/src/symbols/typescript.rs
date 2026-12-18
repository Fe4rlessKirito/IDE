//! TypeScript/JavaScript declaration scanner.

use super::*;

/// Scan TypeScript / JavaScript (`.ts`, `.tsx`, `.js`, `.jsx`, `.mjs`, `.cjs`).
pub fn scan_typescript(text: &str, path: &str) -> Vec<Symbol> {
    let code = clean_js(text);
    let tokens = tokenize(&code);
    let mut items: Vec<RawItem> = Vec::new();
    let mut classes: Vec<RawItem> = Vec::new();

    let mut i = 0usize;
    while i < tokens.len() {
        let Token::Word(word) = &tokens[i].1 else {
            i += 1;
            continue;
        };
        if !matches!(
            word.as_str(),
            "function" | "class" | "interface" | "enum" | "type" | "const" | "let" | "var"
        ) {
            i += 1;
            continue;
        }
        let Some(mut item) = parse_item(&tokens, i) else {
            i += 1;
            continue;
        };
        // `const handler = (..) => ..` is a function, not a constant.
        if matches!(item.kind.as_str(), "const" | "let" | "var")
            && (item.signature.contains("=>") || item.signature.contains("function"))
        {
            item.kind = "fn".to_string();
        }
        if item.kind == "function" {
            item.kind = "fn".to_string();
        }
        let is_class = item.kind == "class";
        if is_class {
            classes.push(item.clone());
        }
        // Classes keep scanning so methods are discovered; other declarations
        // are skipped whole.
        i = if is_class {
            i + 1
        } else {
            item.end_tok.max(i + 1)
        };
        items.push(item);
    }

    let mut symbols = finish_items(&items, path);
    for class in &classes {
        symbols.extend(ts_class_methods(&tokens, class, path));
    }
    symbols
}

pub(super) fn ts_class_methods(
    tokens: &[(usize, Token)],
    class: &RawItem,
    path: &str,
) -> Vec<Symbol> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut j = class.start_tok;
    while j <= class.end_tok && j < tokens.len() {
        match tokens[j].1 {
            Token::Punct('{') => {
                depth += 1;
                j += 1;
                continue;
            }
            Token::Punct('}') => {
                depth -= 1;
                j += 1;
                continue;
            }
            _ => {}
        }
        if depth == 1 {
            if let Token::Word(name) = &tokens[j].1 {
                if ts_is_method_start(tokens, j) {
                    if let Some(method) = ts_parse_method(tokens, j, &class.name) {
                        j = method.end_tok + 1;
                        out.push(Symbol {
                            name: name.clone(),
                            qualified: format!("{}::{name}", class.name),
                            kind: "fn".to_string(),
                            signature: method.signature,
                            path: path.to_string(),
                            line: method.line,
                            end_line: method.end_line,
                        });
                        continue;
                    }
                }
            }
        }
        j += 1;
    }
    out
}

/// Is the word at `at` a method definition (`name(` / `name<T>(`)?
fn ts_is_method_start(tokens: &[(usize, Token)], at: usize) -> bool {
    let prev_ok = match at.checked_sub(1).and_then(|i| tokens.get(i)) {
        Some((_, Token::Punct(c))) => matches!(c, '{' | '}' | ';' | '*' | ','),
        Some((_, Token::Word(w))) => matches!(
            w.as_str(),
            "public"
                | "private"
                | "protected"
                | "static"
                | "async"
                | "get"
                | "set"
                | "readonly"
                | "override"
                | "abstract"
        ),
        None => true,
    };
    if !prev_ok {
        return false;
    }
    let mut next = at + 1;
    if matches!(tokens.get(next), Some((_, Token::Punct('<')))) {
        let Some(after) = skip_angle(tokens, next) else {
            return false;
        };
        next = after;
    }
    matches!(tokens.get(next), Some((_, Token::Punct('('))))
}

pub(super) fn ts_parse_method(
    tokens: &[(usize, Token)],
    at: usize,
    _class: &str,
) -> Option<RawItem> {
    let mut cursor = at + 1;
    if matches!(tokens.get(cursor), Some((_, Token::Punct('<')))) {
        cursor = skip_angle(tokens, cursor)?;
    }
    if !matches!(tokens.get(cursor), Some((_, Token::Punct('(')))) {
        return None;
    }
    let close = matching_delim(tokens, cursor, '(', ')')?;
    let mut body = None;
    let mut semi = None;
    let mut k = close + 1;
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
        .and_then(|open| matching_delim(tokens, open, '{', '}'))
        .or(semi)?;
    let stop = body.or(semi).unwrap_or(end);
    Some(RawItem {
        kind: "fn".to_string(),
        name: match &tokens[at].1 {
            Token::Word(name) => name.clone(),
            _ => return None,
        },
        signature: tokens_text(tokens, at, stop),
        line: tokens[at].0,
        end_line: tokens[end].0,
        start_tok: at,
        end_tok: end,
    })
}

/// JavaScript-family source: comments, strings (including template literals)
/// blanked, keeping newlines.
fn clean_js(text: &str) -> String {
    clean_c_like(text, true)
}
