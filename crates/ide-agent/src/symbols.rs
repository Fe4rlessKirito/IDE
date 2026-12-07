//! A lightweight, dependency-free symbol index for Rust sources.
//!
//! The agent gets two read-only tools over it: `search_symbols` (short list of
//! matches) and `read_symbol` (the item's *current* source). Only metadata is
//! cached here; bodies are always read from disk and re-scanned, so the index
//! can never serve stale code. The index is per project root and refreshed
//! lazily (mtime/len check, throttled) and eagerly after agent writes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Files scanned per index build (defensive cap for huge trees).
const MAX_FILES: usize = 4_000;
/// Skip files larger than this; they are almost never useful symbols.
const MAX_FILE_BYTES: u64 = 1_500_000;
/// Directories never worth walking.
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".git",
    "dist",
    "build",
    ".venv",
    "__pycache__",
    ".idea",
    ".vscode",
    "vendor",
    "out",
];
/// Re-stat the tree at most this often.
const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub struct Symbol {
    /// Short name, e.g. `insert`.
    pub name: String,
    /// `Type::name` when nested in an `impl` block, else `name`.
    pub qualified: String,
    /// `fn`, `struct`, `enum`, `trait`, `impl`, `const`, `static`, `type`, `mod`.
    pub kind: String,
    /// Declaration up to `{`/`;`, whitespace-collapsed.
    pub signature: String,
    /// Path relative to the project root, `/`-separated.
    pub path: String,
    /// 1-based first line.
    pub line: usize,
    /// 1-based last line of the body (same as `line` for `;` items).
    pub end_line: usize,
}

impl Symbol {
    /// Stable lookup key used by `read_symbol`.
    pub fn id(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}

struct FileEntry {
    mtime: Option<SystemTime>,
    len: u64,
    symbols: Vec<Symbol>,
}

pub struct SymbolIndex {
    root: PathBuf,
    files: HashMap<String, FileEntry>,
    built: bool,
    last_refresh: Option<Instant>,
}

impl SymbolIndex {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        // Compare canonical paths so symlinked/verbatim paths from `safe_path`
        // strip cleanly.
        let root = root.canonicalize().unwrap_or(root);
        Self {
            root,
            files: HashMap::new(),
            built: false,
            last_refresh: None,
        }
    }

    pub fn len(&self) -> usize {
        self.files.values().map(|f| f.symbols.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.files.values().all(|f| f.symbols.is_empty())
    }

    /// Walk the project once. Later calls are cheap no-ops (search refreshes).
    pub fn build(&mut self) {
        if self.built {
            return;
        }
        self.built = true;
        let root = self.root.clone();
        let mut pending = vec![root.clone()];
        let mut scanned = 0usize;
        while let Some(dir) = pending.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut subdirs = Vec::new();
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.is_dir() {
                    if name.starts_with('.')
                        || SKIP_DIRS
                            .iter()
                            .any(|skip| skip.eq_ignore_ascii_case(&name))
                    {
                        continue;
                    }
                    subdirs.push(path);
                } else if meta.is_file()
                    && path.extension().and_then(|e| e.to_str()) == Some("rs")
                    && meta.len() <= MAX_FILE_BYTES
                    && scanned < MAX_FILES
                {
                    scanned += 1;
                    self.index_file(&path);
                }
            }
            // Deterministic walk order (Vec as a stack reverses, so sort desc).
            subdirs.sort();
            for dir in subdirs.into_iter().rev() {
                pending.push(dir);
            }
        }
        self.last_refresh = Some(Instant::now());
    }

    /// Re-index one file (after an agent write or a save).
    pub fn refresh_file(&mut self, path: &Path) {
        if !self.built {
            return;
        }
        self.index_file(path);
    }

    /// Re-stat indexed files occasionally so out-of-band edits are picked up.
    fn refresh_stale(&mut self) {
        if !self.built {
            return;
        }
        if let Some(at) = self.last_refresh {
            if at.elapsed() < REFRESH_INTERVAL {
                return;
            }
        }
        self.last_refresh = Some(Instant::now());
        let root = self.root.clone();
        let stale: Vec<String> = self
            .files
            .iter()
            .filter(|(rel, entry)| {
                let abs = root.join(rel);
                let Ok(meta) = std::fs::metadata(&abs) else {
                    return true;
                };
                meta.len() != entry.len || meta.modified().ok() != entry.mtime
            })
            .map(|(rel, _)| rel.clone())
            .collect();
        for rel in stale {
            self.index_file(&root.join(&rel));
        }
    }

    fn index_file(&mut self, abs: &Path) {
        // `safe_path` hands over canonical paths, callers may pass plain ones;
        // compare canonical-to-canonical so both strip against `self.root`.
        let canonical = abs.canonicalize().ok();
        let abs = canonical.as_deref().unwrap_or(abs);
        let Ok(rel) = abs.strip_prefix(&self.root) else {
            return;
        };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if abs.extension().and_then(|e| e.to_str()) != Some("rs") {
            return;
        }
        let Ok(meta) = std::fs::metadata(abs) else {
            self.files.remove(&rel);
            return;
        };
        if meta.len() > MAX_FILE_BYTES {
            self.files.remove(&rel);
            return;
        }
        let Ok(text) = std::fs::read_to_string(abs) else {
            return;
        };
        let symbols = scan_rust(&text, &rel);
        self.files.insert(
            rel,
            FileEntry {
                mtime: meta.modified().ok(),
                len: meta.len(),
                symbols,
            },
        );
    }

    pub fn search(
        &mut self,
        query: &str,
        path_filter: Option<&str>,
        kind: Option<&str>,
        limit: usize,
    ) -> Vec<Symbol> {
        self.build();
        self.refresh_stale();
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect();
        let path_filter = path_filter.map(|p| p.replace('\\', "/").to_lowercase());
        let mut matches: Vec<(u8, Symbol)> = Vec::new();
        for (rel, entry) in &self.files {
            if let Some(filter) = &path_filter {
                if !rel.to_lowercase().contains(filter) {
                    continue;
                }
            }
            for symbol in &entry.symbols {
                if let Some(kind) = kind {
                    if !symbol.kind.eq_ignore_ascii_case(kind) {
                        continue;
                    }
                }
                let name = symbol.name.to_lowercase();
                let qualified = symbol.qualified.to_lowercase();
                let haystack = format!("{rel} {qualified} {}", symbol.signature).to_lowercase();
                if !terms.iter().all(|term| haystack.contains(term)) {
                    continue;
                }
                let score = if name == query.trim().to_lowercase() {
                    0
                } else if name.starts_with(&query.trim().to_lowercase()) {
                    1
                } else if qualified.starts_with(&query.trim().to_lowercase()) {
                    2
                } else {
                    3
                };
                matches.push((score, symbol.clone()));
            }
        }
        matches.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.path.cmp(&b.1.path))
                .then_with(|| a.1.line.cmp(&b.1.line))
        });
        matches.into_iter().take(limit).map(|(_, s)| s).collect()
    }

    /// Read the current source of the symbol identified by `path:line`.
    pub fn read(&mut self, id: &str) -> Result<(Symbol, String), String> {
        let (rel, line) = split_id(id)?;
        self.build();
        let abs = self
            .root
            .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let text =
            std::fs::read_to_string(&abs).map_err(|err| format!("cannot read {rel}: {err}"))?;
        let symbols = scan_rust(&text, rel);
        let symbol = symbols
            .iter()
            .find(|symbol| symbol.line == line)
            .or_else(|| {
                symbols
                    .iter()
                    .find(|symbol| symbol.line <= line && line <= symbol.end_line)
            })
            .cloned()
            .ok_or_else(|| {
                format!(
                    "no symbol starts at {rel}:{line} any more (the file changed); \
                     call search_symbols again"
                )
            })?;
        let body: Vec<&str> = text
            .lines()
            .skip(symbol.line - 1)
            .take(symbol.end_line.saturating_sub(symbol.line) + 1)
            .collect();
        let mut code = body.join("\n");
        const MAX_CHARS: usize = 24_000;
        if code.chars().count() > MAX_CHARS {
            code = code.chars().take(MAX_CHARS).collect::<String>();
            code.push_str("\n… [symbol truncated]");
        }
        Ok((symbol, code))
    }
}

fn split_id(id: &str) -> Result<(&str, usize), String> {
    let (path, line) = id
        .rsplit_once(':')
        .ok_or_else(|| format!("id `{id}` must look like `path/to/file.rs:12`"))?;
    let line: usize = line
        .parse()
        .map_err(|_| format!("id `{id}` must look like `path/to/file.rs:12`"))?;
    Ok((path, line))
}

// ---------------------------------------------------------------------------
// Rust scanner
// ---------------------------------------------------------------------------

/// Blank out comments, strings, chars and raw strings (keeping newlines) so the
/// token scan below cannot mistake their contents for declarations.
fn clean(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // Line comment.
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment (nesting is legal in Rust).
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            let mut depth = 1usize;
            i += 2;
            while i < chars.len() && depth > 0 {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    if chars[i] == '\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }
        // Raw string `r"…"` / `r#"…"#` (also inside `br"…"`).
        if c == 'r' && (i == 0 || !is_ident_char(chars[i - 1])) {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while chars.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if chars.get(j) == Some(&'"') {
                let mut k = j + 1;
                while k < chars.len() {
                    if chars[k] == '"' {
                        let mut n = 1usize;
                        while n <= hashes && chars.get(k + n) == Some(&'#') {
                            n += 1;
                        }
                        if n == hashes + 1 {
                            k += hashes + 1;
                            break;
                        }
                    }
                    if chars[k] == '\n' {
                        out.push('\n');
                    }
                    k += 1;
                }
                out.push(' ');
                i = k;
                continue;
            }
        }
        // Ordinary string.
        if c == '"' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                if chars[i] == '\n' {
                    out.push('\n');
                }
                i += 1;
            }
            out.push(' ');
            continue;
        }
        // Char literal vs lifetime (`'a`).
        if c == '\'' {
            if let Some(&next) = chars.get(i + 1) {
                if next == '\\' {
                    let mut j = i + 2;
                    while j < chars.len() && chars[j] != '\'' && chars[j] != '\n' {
                        j += 1;
                    }
                    if chars.get(j) == Some(&'\'') {
                        i = j + 1;
                        out.push(' ');
                        continue;
                    }
                } else if chars.get(i + 2) == Some(&'\'') {
                    i += 3;
                    out.push(' ');
                    continue;
                }
            }
            out.push(c);
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Punct(char),
}

fn tokenize(code: &str) -> Vec<(usize, Token)> {
    let mut tokens = Vec::new();
    let mut line = 1usize;
    let mut word = String::new();
    for c in code.chars() {
        if c == '\n' {
            if !word.is_empty() {
                tokens.push((line, Token::Word(std::mem::take(&mut word))));
            }
            line += 1;
            continue;
        }
        if is_ident_char(c) {
            word.push(c);
            continue;
        }
        if !word.is_empty() {
            tokens.push((line, Token::Word(std::mem::take(&mut word))));
        }
        if !c.is_whitespace() {
            tokens.push((line, Token::Punct(c)));
        }
    }
    if !word.is_empty() {
        tokens.push((line, Token::Word(word)));
    }
    tokens
}

/// Keywords that start an item we index.
const ITEM_KEYWORDS: &[&str] = &[
    "fn", "struct", "enum", "trait", "impl", "const", "static", "type", "mod", "union",
];

struct RawItem {
    kind: String,
    name: String,
    signature: String,
    line: usize,
    end_line: usize,
    start_tok: usize,
    end_tok: usize,
}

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

fn parse_item(tokens: &[(usize, Token)], at: usize) -> Option<RawItem> {
    let kind = match &tokens.get(at)?.1 {
        Token::Word(word) => word.clone(),
        _ => return None,
    };
    let mut cursor = at + 1;
    // Skip generic parameters after the keyword (`fn foo<T>`, `impl<T>`).
    if matches!(tokens.get(cursor), Some((_, Token::Punct('<')))) {
        cursor = skip_angle(tokens, cursor)?;
    }
    // `impl` target: collect words until `{` / `where` / `;`.
    let name = if kind == "impl" {
        let mut parts: Vec<String> = Vec::new();
        while let Some((_, token)) = tokens.get(cursor) {
            match token {
                Token::Word(w) if w == "where" => break,
                // `impl Trait for Type` -> qualify by `Type`.
                Token::Word(w) if w == "for" => {
                    parts.clear();
                }
                Token::Word(w) => parts.push(w.clone()),
                Token::Punct('<') => {
                    cursor = skip_angle(tokens, cursor)?;
                    continue;
                }
                Token::Punct('{') | Token::Punct(';') => break,
                Token::Punct('&') | Token::Punct('!') => {}
                Token::Punct(_) => {}
            }
            cursor += 1;
        }
        parts.join("")
    } else {
        let mut cursor = cursor;
        if matches!(tokens.get(cursor), Some((_, Token::Word(w))) if w == "mut" || w == "extern") {
            cursor += 1;
            if matches!(tokens.get(cursor), Some((_, Token::Punct('"')))) {
                cursor += 1;
            }
        }
        match tokens.get(cursor) {
            Some((_, Token::Word(name))) => name.clone(),
            _ => return None,
        }
    };
    if name.is_empty() && kind != "impl" {
        return None;
    }

    // Find the end of the declaration: `{` opens a body, `;` ends it, `=` for
    // const/static/type starts an initializer we treat as a one-liner.
    let mut depth_angle = 0usize;
    let mut tuple_depth = 0usize;
    let mut body_start: Option<usize> = None;
    let mut semi: Option<usize> = None;
    let mut cursor = at + 1;
    while let Some((_, token)) = tokens.get(cursor) {
        match token {
            Token::Punct('<') => depth_angle += 1,
            Token::Punct('>') => depth_angle = depth_angle.saturating_sub(1),
            Token::Punct('(') if depth_angle == 0 => tuple_depth += 1,
            Token::Punct(')') if depth_angle == 0 => tuple_depth = tuple_depth.saturating_sub(1),
            Token::Punct('{') if depth_angle == 0 && tuple_depth == 0 => {
                body_start = Some(cursor);
                break;
            }
            Token::Punct(';') if depth_angle == 0 && tuple_depth == 0 => {
                semi = Some(cursor);
                break;
            }
            _ => {}
        }
        cursor += 1;
    }

    let (end_tok, end_line) = match body_start {
        Some(open) => {
            let close = matching_brace(tokens, open)?;
            (close, tokens[close].0)
        }
        None => {
            let end = semi.unwrap_or(at);
            (end, tokens[end].0)
        }
    };

    // Signature: tokens from the keyword (including modifiers like `pub async`)
    // to the body/terminator, collapsed.
    let stop = body_start.or(semi).unwrap_or(at);
    let start = signature_start(tokens, at);
    let mut signature = String::new();
    for (_, token) in &tokens[start..=stop.min(tokens.len() - 1)] {
        match token {
            Token::Word(word) => {
                if !signature.is_empty() && !signature.ends_with(' ') {
                    signature.push(' ');
                }
                signature.push_str(word);
            }
            Token::Punct(c) => signature.push(*c),
        }
    }
    let signature = tidy(&signature);
    let signature: String = signature.chars().take(200).collect();

    Some(RawItem {
        kind,
        name,
        signature,
        line: tokens[at].0,
        end_line,
        start_tok: at,
        end_tok,
    })
}

/// Walk back over visibility/qualifier tokens on the same line so a signature
/// reads `pub async fn …` rather than just `fn …`.
fn signature_start(tokens: &[(usize, Token)], at: usize) -> usize {
    let line = tokens[at].0;
    let mut start = at;
    let mut i = at;
    while i > 0 {
        let prev = i - 1;
        if tokens[prev].0 != line {
            break;
        }
        match &tokens[prev].1 {
            Token::Word(word)
                if matches!(
                    word.as_str(),
                    "pub" | "async" | "unsafe" | "extern" | "default" | "const"
                ) =>
            {
                start = prev;
                i = prev;
            }
            // `pub(crate)` / `pub(super)`.
            Token::Punct(')') => {
                let mut depth = 0usize;
                let mut j = prev;
                let mut open = None;
                loop {
                    match &tokens[j].1 {
                        Token::Punct(')') => depth += 1,
                        Token::Punct('(') => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                open = Some(j);
                                break;
                            }
                        }
                        _ => {}
                    }
                    if j == 0 {
                        break;
                    }
                    j -= 1;
                }
                let Some(open) = open else { break };
                if open > 0 && matches!(&tokens[open - 1].1, Token::Word(w) if w == "pub") {
                    start = open - 1;
                    i = open - 1;
                } else {
                    break;
                }
            }
            _ => break,
        }
    }
    start
}

fn skip_angle(tokens: &[(usize, Token)], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut cursor = open;
    while let Some((_, token)) = tokens.get(cursor) {
        match token {
            Token::Punct('<') => depth += 1,
            Token::Punct('>') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(cursor + 1);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn matching_brace(tokens: &[(usize, Token)], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut cursor = open;
    while let Some((_, token)) = tokens.get(cursor) {
        match token {
            Token::Punct('{') => depth += 1,
            Token::Punct('}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(cursor);
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

/// Collapse whitespace and tidy spacing around Rust punctuation.
fn tidy(signature: &str) -> String {
    let mut out = String::with_capacity(signature.len());
    for c in signature.chars() {
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    let mut out = out.trim().to_string();
    for (from, to) in [
        (" ,", ","),
        ("( ", "("),
        (" )", ")"),
        ("[ ", "["),
        (" ]", "]"),
        (" <", "<"),
        (" >", ">"),
        (" :: ", "::"),
        (":: ", "::"),
        (" ->", " ->"),
        (" &", " &"),
        (" ;", ";"),
        (" :", ":"),
    ] {
        out = out.replace(from, to);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
// fn not_an_item() {}
use std::fmt;

pub struct Counter { count: usize }

impl Counter {
    pub fn new() -> Self {
        Self { count: 0 }
    }

    /// Increment. `fn fake_in_comment() {}`
    pub async fn bump(&mut self, by: usize) -> usize {
        let s = "fn fake_in_string() {";
        self.count += by;
        self.count
    }
}

pub fn free_function<T: Clone>(value: T) -> T {
    let ch = '{';
    value
}

const LIMIT: usize = 10;
static NAME: &str = "fn fake() {}";
type Alias = Counter;
"#;

    #[test]
    fn finds_functions_and_skips_comments_and_strings() {
        let symbols = scan_rust(SOURCE, "src/lib.rs");
        let names: Vec<&str> = symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"new"), "{names:?}");
        assert!(names.contains(&"bump"), "{names:?}");
        assert!(names.contains(&"free_function"), "{names:?}");
        assert!(
            !names.contains(&"not_an_item"),
            "comment ignored: {names:?}"
        );
        assert!(
            !names.contains(&"fake_in_string"),
            "string ignored: {names:?}"
        );
        assert!(!names.contains(&"fake_in_comment"));
        assert!(names.contains(&"LIMIT"));
        assert!(names.contains(&"Alias"));
    }

    #[test]
    fn qualified_names_use_the_impl_block() {
        let symbols = scan_rust(SOURCE, "src/lib.rs");
        let bump = symbols.iter().find(|s| s.name == "bump").unwrap();
        assert_eq!(bump.qualified, "Counter::bump");
        assert_eq!(bump.kind, "fn");
        assert!(
            bump.signature.contains("pub async fn bump"),
            "{}",
            bump.signature
        );
        let free = symbols.iter().find(|s| s.name == "free_function").unwrap();
        assert_eq!(free.qualified, "free_function");
    }

    #[test]
    fn line_ranges_cover_the_body() {
        let symbols = scan_rust(SOURCE, "src/lib.rs");
        let bump = symbols.iter().find(|s| s.name == "bump").unwrap();
        assert!(bump.end_line > bump.line);
        let text: Vec<&str> = SOURCE.lines().collect();
        assert!(text[bump.line - 1].contains("fn bump"));
        assert!(text[bump.end_line - 1].trim() == "}");
    }

    #[test]
    fn lifetime_does_not_break_the_scanner() {
        let source = "pub fn borrow<'a>(value: &'a str) -> &'a str { value }\n";
        let symbols = scan_rust(source, "src/lib.rs");
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name, "borrow");
        assert_eq!(symbols[0].line, 1);
    }

    fn temp_project(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rush-symbols-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), SOURCE).unwrap();
        dir
    }

    #[test]
    fn search_and_read_return_current_source() {
        let root = temp_project("read");
        let mut index = SymbolIndex::new(&root);
        let hits = index.search("bump", None, Some("fn"), 10);
        assert_eq!(hits.len(), 1, "found bump");
        let id = hits[0].id();
        let (symbol, code) = index.read(&id).unwrap();
        assert_eq!(symbol.qualified, "Counter::bump");
        assert!(code.contains("self.count += by;"));

        // Edit on disk, then read again: bodies are never stale.
        let path = root.join("src/lib.rs");
        let edited = SOURCE.replace("self.count += by;", "self.count += by * 2;");
        std::fs::write(&path, edited).unwrap();
        index.refresh_file(&path);
        let (_, code) = index.read(&id).unwrap();
        assert!(code.contains("by * 2"), "{code}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_file_sees_new_symbols() {
        let root = temp_project("refresh");
        let mut index = SymbolIndex::new(&root);
        assert!(index.search("brand_new", None, None, 10).is_empty());
        let path = root.join("src/lib.rs");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("\npub fn brand_new() -> u32 { 1 }\n");
        std::fs::write(&path, &text).unwrap();
        index.refresh_file(&path);
        let hits = index.search("brand_new", None, None, 10);
        assert_eq!(hits.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_ignored_directories() {
        let root = temp_project("skip");
        std::fs::create_dir_all(root.join("target")).unwrap();
        std::fs::write(
            root.join("target/gen.rs"),
            "pub fn should_not_appear() {}\n",
        )
        .unwrap();
        let mut index = SymbolIndex::new(&root);
        assert!(index.search("should_not_appear", None, None, 10).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_rejects_a_moved_symbol() {
        let root = temp_project("moved");
        let mut index = SymbolIndex::new(&root);
        let hits = index.search("bump", None, None, 10);
        let id = hits[0].id();
        let path = root.join("src/lib.rs");
        std::fs::write(&path, "pub fn something_else() {}\n").unwrap();
        index.refresh_file(&path);
        let err = index.read(&id).unwrap_err();
        assert!(err.contains("search_symbols"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
