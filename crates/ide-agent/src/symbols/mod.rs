//! A lightweight, dependency-free symbol index for Rust, TypeScript/JavaScript,
//! Python and Go sources.
//!
//! The agent gets two read-only tools over it: `search_symbols` (short list of
//! matches) and `read_symbol` (the item's *current* source). Only metadata is
//! cached here; bodies are always read from disk and re-scanned, so the index
//! can never serve stale code. The index is per project root and refreshed
//! lazily (mtime/len check, throttled) and eagerly after agent writes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

mod go;
mod python;
mod rust;
mod typescript;
pub use go::scan_go;
pub use python::scan_python;
pub use rust::scan_rust;
pub use typescript::scan_typescript;
#[cfg(test)]
mod tests;
use std::time::{Duration, Instant, SystemTime};

const ITEM_KEYWORDS: &[&str] = &[
    "fn", "struct", "enum", "trait", "impl", "const", "static", "type", "mod", "union",
];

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
                    && lang_of_path(&path).is_some()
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
        let Some(lang) = lang_of_path(abs) else {
            return;
        };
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
        let symbols = scan_source(&text, &rel, lang);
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
        let lang = lang_of_path(&abs).ok_or_else(|| {
            format!("{rel} is not an indexed language (Rust, TypeScript/JavaScript, Python, Go)")
        })?;
        let symbols = scan_source(&text, rel, lang);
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
// Language dispatch
// ---------------------------------------------------------------------------

/// Languages the code map understands. All are scanned dependency-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    TypeScript,
    Python,
    Go,
}

impl Lang {
    pub fn name(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::TypeScript => "typescript",
            Lang::Python => "python",
            Lang::Go => "go",
        }
    }
}

/// The language for a path, from its extension.
pub fn lang_of_path(path: &Path) -> Option<Lang> {
    lang_of_ext(path.extension()?.to_str()?)
}

pub fn lang_of_ext(ext: &str) -> Option<Lang> {
    match ext.to_ascii_lowercase().as_str() {
        "rs" => Some(Lang::Rust),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => Some(Lang::TypeScript),
        "py" | "pyi" => Some(Lang::Python),
        "go" => Some(Lang::Go),
        _ => None,
    }
}

/// Scan one file with the right language scanner.
pub fn scan_source(text: &str, path: &str, lang: Lang) -> Vec<Symbol> {
    match lang {
        Lang::Rust => scan_rust(text, path),
        Lang::TypeScript => scan_typescript(text, path),
        Lang::Python => scan_python(text, path),
        Lang::Go => scan_go(text, path),
    }
}

// Rust scanner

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

#[derive(Clone)]
struct RawItem {
    kind: String,
    name: String,
    signature: String,
    line: usize,
    end_line: usize,
    start_tok: usize,
    end_tok: usize,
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

// ---------------------------------------------------------------------------
// TypeScript / JavaScript scanner
// ---------------------------------------------------------------------------

/// Shared cleaner for C-like languages. `backticks` enables JS template / Go raw
/// strings; single quotes are treated as full strings (not Rust chars).
fn clean_c_like(text: &str, backticks: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '/' && chars.get(i + 1) == Some(&'/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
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
        if c == '"' || c == '\'' || (backticks && c == '`') {
            let quote = c;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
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
        out.push(c);
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Python scanner
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Go scanner
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Shared helpers for the language scanners
// ---------------------------------------------------------------------------

/// Join tokens in `[start, stop]` into a tidy one-line signature.
fn tokens_text(tokens: &[(usize, Token)], start: usize, stop: usize) -> String {
    let mut out = String::new();
    let end = stop.min(tokens.len().saturating_sub(1));
    for (_, token) in &tokens[start..=end] {
        match token {
            Token::Word(word) => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(word);
            }
            Token::Punct(c) => out.push(*c),
        }
    }
    tidy(&out).chars().take(200).collect()
}

fn matching_delim(
    tokens: &[(usize, Token)],
    open: usize,
    open_char: char,
    close_char: char,
) -> Option<usize> {
    let mut depth = 0usize;
    let mut cursor = open;
    while let Some((_, token)) = tokens.get(cursor) {
        match token {
            Token::Punct(c) if *c == open_char => depth += 1,
            Token::Punct(c) if *c == close_char => {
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

fn finish_items(items: &[RawItem], path: &str) -> Vec<Symbol> {
    items
        .iter()
        .map(|item| Symbol {
            name: item.name.clone(),
            qualified: item.name.clone(),
            kind: item.kind.clone(),
            signature: item.signature.clone(),
            path: path.to_string(),
            line: item.line,
            end_line: item.end_line,
        })
        .collect()
}
