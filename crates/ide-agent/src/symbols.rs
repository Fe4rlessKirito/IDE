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

/// Keywords that start an item we index.
const ITEM_KEYWORDS: &[&str] = &[
    "fn", "struct", "enum", "trait", "impl", "const", "static", "type", "mod", "union",
];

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

// ---------------------------------------------------------------------------
// TypeScript / JavaScript scanner
// ---------------------------------------------------------------------------

/// JavaScript-family source: comments, strings (including template literals)
/// blanked, keeping newlines.
fn clean_js(text: &str) -> String {
    clean_c_like(text, true)
}

/// Go source: comments, strings and raw backtick strings blanked.
fn clean_go(text: &str) -> String {
    clean_c_like(text, true)
}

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

fn ts_class_methods(tokens: &[(usize, Token)], class: &RawItem, path: &str) -> Vec<Symbol> {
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

fn ts_parse_method(tokens: &[(usize, Token)], at: usize, _class: &str) -> Option<RawItem> {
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

// ---------------------------------------------------------------------------
// Python scanner
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// Go scanner
// ---------------------------------------------------------------------------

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

fn receiver_type(signature: &str) -> Option<String> {
    let start = signature.find('(')?;
    let end = signature[start..].find(')')? + start;
    signature[start + 1..end]
        .split_whitespace()
        .next_back()
        .map(|name| name.trim_start_matches('*').to_string())
}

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

    const TS_SOURCE: &str = r#"
// function fake() {}
import { thing } from "./thing";

export interface Store {
    name: string;
    put(value: number): void;
}

export class Counter<T> {
    private count = 0;

    constructor(start: number) {
        this.count = start;
    }

    async bump(by: number): Promise<number> {
        this.count += by;
        return this.count;
    }

    get value(): number {
        return this.count;
    }
}

export function helper(value: string): string {
    return value.trim();
}

const arrow = (x: number, y: number) => x + y;

type Pair = { left: number; right: number };
enum Kind { A, B }
"#;

    #[test]
    fn typescript_finds_classes_methods_functions_and_arrows() {
        let symbols = scan_typescript(TS_SOURCE, "src/app.ts");
        let find = |name: &str| symbols.iter().find(|s| s.name == name);
        assert!(find("Store").is_some());
        assert_eq!(find("Store").unwrap().kind, "interface");
        let counter = find("Counter").unwrap();
        assert_eq!(counter.kind, "class");
        let bump = find("bump").unwrap();
        assert_eq!(bump.qualified, "Counter::bump");
        assert_eq!(bump.kind, "fn");
        assert!(bump.signature.contains("bump"), "{}", bump.signature);
        assert!(bump.end_line > bump.line);
        assert_eq!(find("helper").unwrap().kind, "fn");
        assert_eq!(find("arrow").unwrap().kind, "fn");
        assert_eq!(find("Pair").unwrap().kind, "type");
        assert_eq!(find("Kind").unwrap().kind, "enum");
        assert!(
            !symbols.iter().any(|s| s.name == "fake"),
            "comments are ignored"
        );
    }

    #[test]
    fn javascript_files_use_the_same_scanner() {
        assert_eq!(lang_of_path(Path::new("a.jsx")), Some(Lang::TypeScript));
        assert_eq!(lang_of_path(Path::new("a.mts")), Some(Lang::TypeScript));
        let symbols = scan_typescript("function go(a) { return a; }", "src/a.js");
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].name, "go");
    }

    const PY_SOURCE: &str = r#"
import os

"""A module docstring mentioning def fake():
still inside the docstring
"""

class Repo:
    """Docstring."""

    def __init__(self, root):
        self.root = root

    def find(self, name):
        if name:
            return name
        return None

def helper(value):
    return value

async def fetch(url):
    return url
"#;

    #[test]
    fn python_finds_classes_methods_and_dedents_bodies() {
        let symbols = scan_python(PY_SOURCE, "repo.py");
        let find = |name: &str| symbols.iter().find(|s| s.name == name);
        assert_eq!(find("Repo").unwrap().kind, "class");
        let find_fn = find("find").unwrap();
        assert_eq!(find_fn.qualified, "Repo::find");
        assert_eq!(find_fn.kind, "fn");
        let text: Vec<&str> = PY_SOURCE.lines().collect();
        assert!(text[find_fn.line - 1].trim_start().starts_with("def find"));
        // `return None` is the last line of the method, before `def helper`.
        assert!(text[find_fn.end_line - 1].trim() == "return None");
        assert_eq!(find("helper").unwrap().qualified, "helper");
        assert_eq!(find("fetch").unwrap().kind, "fn");
        assert!(
            !symbols.iter().any(|s| s.name == "fake"),
            "docstrings are ignored"
        );
    }

    const GO_SOURCE: &str = r#"
package store

import "fmt"

// func fake() {}

type Item struct {
    Name string
}

type Reader interface {
    Read() string
}

func New() *Item {
    return &Item{}
}

func (s *Item) Put(name string) string {
    s.Name = name
    return fmt.Sprintf("%s", name)
}

const Limit = 10
var Default = Item{}
"#;

    #[test]
    fn go_finds_functions_methods_and_types() {
        let symbols = scan_go(GO_SOURCE, "store.go");
        let find = |name: &str| symbols.iter().find(|s| s.name == name);
        assert_eq!(find("Item").unwrap().kind, "struct");
        assert_eq!(find("Reader").unwrap().kind, "interface");
        let new = find("New").unwrap();
        assert_eq!(new.qualified, "New");
        assert_eq!(new.kind, "fn");
        let put = find("Put").unwrap();
        assert_eq!(put.qualified, "Item::Put");
        assert!(put.signature.starts_with("func"), "{}", put.signature);
        assert_eq!(find("Limit").unwrap().kind, "const");
        assert_eq!(find("Default").unwrap().kind, "var");
        assert!(!symbols.iter().any(|s| s.name == "fake"));
    }

    #[test]
    fn index_walks_every_supported_language() {
        let root = std::env::temp_dir().join(format!("rush-symbols-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("web")).unwrap();
        std::fs::create_dir_all(root.join("pkg")).unwrap();
        std::fs::write(root.join("web/app.ts"), TS_SOURCE).unwrap();
        std::fs::write(root.join("pkg/repo.py"), PY_SOURCE).unwrap();
        std::fs::write(root.join("pkg/store.go"), GO_SOURCE).unwrap();

        let mut index = SymbolIndex::new(&root);
        let ts = index.search("bump", Some("web"), None, 10);
        assert_eq!(ts.len(), 1, "typescript method found");
        let py = index.search("find", Some("pkg"), Some("fn"), 10);
        assert_eq!(py.len(), 1, "python method found");
        let go = index.search("Put", None, None, 10);
        assert_eq!(go.len(), 1, "go method found");
        let id = go[0].id();
        let (symbol, code) = index.read(&id).unwrap();
        assert_eq!(symbol.qualified, "Item::Put");
        assert!(code.contains("s.Name = name"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fuzzed_source_scans_without_panicking() {
        // Deterministic xorshift; a mix of code-ish tokens and junk so the
        // brace/indent matchers see unbalanced and nested input.
        let mut state = 0xdead_beef_1234_5678u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabet: Vec<char> =
            "fn struct impl {}()[]<>,:=;\n\t \"'#/*`\\abcXYZ._asyncawaitdefclass"
                .chars()
                .collect();
        for lang in [Lang::Rust, Lang::TypeScript, Lang::Python, Lang::Go] {
            for _ in 0..300 {
                let len = (next() % 400) as usize;
                let text: String = (0..len)
                    .map(|_| alphabet[(next() % alphabet.len() as u64) as usize])
                    .collect();
                // Reaching here without a panic is the assertion; the symbol
                // ranges should still look sane.
                let symbols = scan_source(&text, "f.rs", lang);
                for symbol in &symbols {
                    assert!(symbol.line <= text.lines().count() + 1);
                    assert!(symbol.end_line >= symbol.line);
                }
            }
        }
    }
}
