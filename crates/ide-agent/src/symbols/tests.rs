//! Symbol scanner and index tests.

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
    let alphabet: Vec<char> = "fn struct impl {}()[]<>,:=;\n\t \"'#/*`\\abcXYZ._asyncawaitdefclass"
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
